//! Write validation (§1.5). The first failure wins and nothing is written on any failure. Checks
//! run slot by slot in listing order, each slot's in the table's order. Provider and model checks
//! apply to the slots the write changes (a provider that went away later is a read `problems[]`
//! entry, never a refusal of an unrelated edit); the cross-slot rules (lane conflicts, the overflow
//! graph) look at the whole set, for every write and every single-slot reset ([`validate_table`],
//! noevia-rs#884 R1).

use crate::{
    effective_slot_for, reserved_provider, Facts, Lane, Record, Residency, Slot, SlotError,
    SlotView, CLOUD_PREFIX, SLOTS,
};
use std::collections::BTreeMap;

const OVERFLOW_MAX: usize = 4;
const TTL_MIN: i64 = 60;
const TTL_MAX: i64 = 86_400;
const COMPLEXITY_MAX: i64 = 100;
const PROMPT_TOKENS_MAX: i64 = 1_000_000;
const SWAP_WAIT_MAX: i64 = 120_000;

fn err(code: &'static str, text: &str, slot: Slot, field: &str) -> SlotError {
    SlotError::new(code, text).at(slot.as_str(), field)
}

/// Validates `next` (the whole set after the write) for the `changed` slots. `force` accepts a pin
/// on a lane the engine does not advertise (pre-provisioning; it reads as a problem).
pub fn validate(
    next: &BTreeMap<Slot, Record>,
    changed: &[Slot],
    facts: &Facts,
    force: bool,
) -> Result<(), SlotError> {
    let mut changed = changed.to_vec();
    changed.sort();
    changed.dedup();
    for slot in changed {
        let Some(record) = next.get(&slot) else {
            continue;
        };
        check_slot(next, slot, record, facts, force)?;
    }
    validate_table(next)
}

/// The cross-slot rules over the whole effective set (noevia-rs#884 R1): no two resident slots on
/// one card lane (`device_conflict`) and no overflow cycle (`overflow_invalid`). A write runs them
/// after its per-slot checks; a single-slot reset runs only these, because the seed it restores is
/// not an administrator's choice (its provider, model and lane facts read as `problems[]`). The
/// first offending slot in listing order is named.
pub fn validate_table(next: &BTreeMap<Slot, Record>) -> Result<(), SlotError> {
    for slot in SLOTS {
        let Some(record) = next.get(&slot) else {
            continue;
        };
        if lane_clash(next, slot, record) {
            return Err(err(
                "device_conflict",
                "another resident slot is pinned to this lane",
                slot,
                "policy.devicePin",
            ));
        }
        if reaches(next, slot, slot) {
            return Err(err(
                "overflow_invalid",
                "overflowOrder is invalid",
                slot,
                "policy.overflowOrder",
            ));
        }
    }
    Ok(())
}

/// The record a slot's overflow or delegate target has, if any is configured for it.
fn residency_of(next: &BTreeMap<Slot, Record>, slot: Slot) -> Residency {
    next.get(&slot)
        .map_or_else(|| slot.default_policy().residency, |r| r.policy.residency)
}

fn check_slot(
    next: &BTreeMap<Slot, Record>,
    slot: Slot,
    record: &Record,
    facts: &Facts,
    force: bool,
) -> Result<(), SlotError> {
    let policy = &record.policy;
    // unknown_provider, provider_disabled, model_missing, kind_mismatch.
    let provider = match (&record.provider_id, &record.model_id) {
        (Some(pid), model) => {
            // Another account's private row is refused exactly like an id that does not exist
            // (R4: nothing says it exists).
            let p = match effective_slot_for(record, facts) {
                SlotView::Serves(p) if !reserved_provider(pid) => p,
                _ => {
                    return Err(err(
                        "unknown_provider",
                        "no such provider",
                        slot,
                        "providerId",
                    ))
                }
            };
            if !p.enabled {
                return Err(err(
                    "provider_disabled",
                    "provider is disabled",
                    slot,
                    "providerId",
                ));
            }
            let model = model
                .as_deref()
                .ok_or_else(|| err("model_missing", "model is not served", slot, "modelId"))?;
            if let Some(catalogue) = &p.catalogue {
                let found = catalogue
                    .iter()
                    .find(|m| m.id == model)
                    .ok_or_else(|| err("model_missing", "model is not served", slot, "modelId"))?;
                if !slot.needs().accepts(&found.kind) {
                    return Err(err(
                        "kind_mismatch",
                        "model kind does not fit this slot",
                        slot,
                        "modelId",
                    ));
                }
            }
            Some(p)
        }
        (None, Some(_)) => {
            return Err(err(
                "unknown_provider",
                "no such provider",
                slot,
                "providerId",
            ))
        }
        (None, None) => None,
    };
    if !slot.residencies().contains(&policy.residency) {
        return Err(err(
            "residency_not_allowed",
            "residency not allowed",
            slot,
            "policy.residency",
        ));
    }
    let pin = policy.device_pin;
    let cloud_mismatch = provider.is_some_and(|p| p.cloud != (pin == Lane::Cloud));
    if !slot.pins().contains(&pin) || cloud_mismatch {
        return Err(err(
            "device_not_allowed",
            "device not allowed",
            slot,
            "policy.devicePin",
        ));
    }
    if lane_clash(next, slot, record) {
        return Err(err(
            "device_conflict",
            "another resident slot is pinned to this lane",
            slot,
            "policy.devicePin",
        ));
    }
    if !force && facts.lane_advertised(pin) == Some(false) {
        return Err(err(
            "device_unavailable",
            "the engine does not advertise this lane",
            slot,
            "policy.devicePin",
        ));
    }
    let ttl_ok = match (policy.residency, policy.idle_ttl_seconds) {
        (Residency::Resident, ttl) => ttl.is_none(),
        (_, Some(ttl)) => (TTL_MIN..=TTL_MAX).contains(&ttl),
        (_, None) => false,
    };
    if !ttl_ok {
        return Err(err(
            "ttl_range",
            "idleTtlSeconds out of range",
            slot,
            "policy.idleTtlSeconds",
        ));
    }
    for (value, max, field) in [
        (
            policy.min_complexity_threshold,
            COMPLEXITY_MAX,
            "policy.minComplexityThreshold",
        ),
        (
            policy.min_prompt_tokens,
            PROMPT_TOKENS_MAX,
            "policy.minPromptTokens",
        ),
        (
            policy.max_swap_wait_ms,
            SWAP_WAIT_MAX,
            "policy.maxSwapWaitMs",
        ),
    ] {
        if !(0..=max).contains(&value) {
            return Err(err("threshold_range", "value out of range", slot, field));
        }
    }
    check_overflow(next, slot, record, facts)?;
    if let Some(delegate) = &policy.planner_delegate_slot {
        let ok = slot.may_delegate()
            && Slot::parse(delegate)
                .is_some_and(|d| d != slot && residency_of(next, d) == Residency::Resident);
        if !ok {
            return Err(err(
                "delegate_invalid",
                "plannerDelegateSlot is invalid",
                slot,
                "policy.plannerDelegateSlot",
            ));
        }
    }
    Ok(())
}

/// Whether `slot` holds a card lane another resident slot of `next` also holds.
pub(crate) fn lane_clash(next: &BTreeMap<Slot, Record>, slot: Slot, record: &Record) -> bool {
    occupies_lane(record)
        && next.iter().any(|(other, r)| {
            *other != slot && occupies_lane(r) && r.policy.device_pin == record.policy.device_pin
        })
}

/// A configured, enabled resident slot on a single-card lane holds that card (one loaded model per
/// lane); `npu`/`cpu` may host several.
fn occupies_lane(r: &Record) -> bool {
    r.enabled
        && !r.is_unset()
        && r.policy.residency == Residency::Resident
        && matches!(r.policy.device_pin, Lane::Gpu0 | Lane::Gpu1)
}

fn check_overflow(
    next: &BTreeMap<Slot, Record>,
    slot: Slot,
    record: &Record,
    facts: &Facts,
) -> Result<(), SlotError> {
    let bad = || {
        err(
            "overflow_invalid",
            "overflowOrder is invalid",
            slot,
            "policy.overflowOrder",
        )
    };
    let order = &record.policy.overflow_order;
    if order.len() > OVERFLOW_MAX {
        return Err(bad());
    }
    for (i, entry) in order.iter().enumerate() {
        if order.iter().take(i).any(|e| e == entry) {
            return Err(bad());
        }
        if let Some(pid) = entry.strip_prefix(CLOUD_PREFIX) {
            if !cloud_overflow_usable(pid, facts) {
                return Err(bad());
            }
            continue;
        }
        let target = Slot::parse(entry).ok_or_else(bad)?;
        if target == slot || residency_of(next, target) == Residency::JobOnly {
            return Err(bad());
        }
    }
    if reaches(next, slot, slot) {
        return Err(bad());
    }
    Ok(())
}

/// Whether a `cloud:<pid>` overflow entry may serve: a selectable (never a sign-in row, #3977), enabled cloud
/// provider row that is not reserved. The one rule for a write (`overflow_invalid`), a read (`overflow_unavailable`)
/// and a router.
pub fn cloud_overflow_usable(pid: &str, facts: &Facts) -> bool {
    !reserved_provider(pid)
        && facts
            .provider(pid)
            .is_some_and(|p| p.selectable && p.enabled && p.cloud)
}

/// Whether following overflow edges from `from`'s targets comes back to `goal`.
fn reaches(next: &BTreeMap<Slot, Record>, from: Slot, goal: Slot) -> bool {
    let mut seen: Vec<Slot> = Vec::new();
    let mut stack = vec![from];
    while let Some(at) = stack.pop() {
        let Some(r) = next.get(&at) else {
            continue;
        };
        for target in r
            .policy
            .overflow_order
            .iter()
            .filter_map(|e| Slot::parse(e))
        {
            if target == goal {
                return true;
            }
            if !seen.contains(&target) {
                seen.push(target);
                stack.push(target);
            }
        }
    }
    false
}
