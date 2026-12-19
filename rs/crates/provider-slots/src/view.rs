//! What reads answer: the admin listing (§1.4), the member redaction and the status view (§1.7).

use crate::validate::{cloud_overflow_usable, lane_clash};
use crate::{
    effective_slot_for, Facts, Lane, Record, Residency, Row, Slot, SlotView, CLOUD_PREFIX,
};
use serde_json::{Map, Value};
use std::collections::BTreeMap;

/// `true` when the provider's known catalogue lists the model, `false` when a known catalogue
/// lacks it, `None` when the catalogue is unknown or the slot is unset.
pub fn model_known(row: &Row, facts: &Facts) -> Option<bool> {
    let model = row.record.model_id.as_deref()?;
    let SlotView::Serves(provider) = effective_slot_for(&row.record, facts) else {
        return None;
    };
    let catalogue = provider.catalogue.as_ref()?;
    Some(catalogue.iter().any(|m| m.id == model))
}

/// The row's problem codes (§1.4) for the account `facts` belong to: a row with any is skipped by
/// routing, never a 500. `rows` is the whole set: `device_conflict` is recomputed on every read, so
/// a clash that appears without a slot write (a seeded slot whose role appears in the defaults,
/// noevia-rs#884 R1) is reported. Another account's private provider reads as `provider_missing`
/// (R4). `cloud_hold` needs the instance cloud-hold default (BE-N2), which does not exist yet.
pub fn problems(row: &Row, rows: &[Row], facts: &Facts) -> Vec<&'static str> {
    let mut out = Vec::new();
    // A stored `cloud:` entry that can no longer serve (a sign-in row, #3977; a row that is gone or off) is skipped.
    let overflow_unavailable = row
        .record
        .policy
        .overflow_order
        .iter()
        .filter_map(|e| e.strip_prefix(CLOUD_PREFIX))
        .any(|pid| !cloud_overflow_usable(pid, facts));
    if row.record.provider_id.is_none() {
        if overflow_unavailable {
            out.push("overflow_unavailable");
        }
        return out;
    }
    match effective_slot_for(&row.record, facts) {
        SlotView::Unset => {
            if overflow_unavailable {
                out.push("overflow_unavailable");
            }
            return out;
        }
        SlotView::Unavailable => out.push("provider_missing"),
        SlotView::Serves(p) if !p.enabled => out.push("provider_disabled"),
        SlotView::Serves(_) => {
            if model_known(row, facts) == Some(false) {
                out.push("model_missing");
            }
        }
    }
    if facts.lane_advertised(row.record.policy.device_pin) == Some(false) {
        out.push("device_unavailable");
    }
    let table: BTreeMap<Slot, Record> = rows.iter().map(|r| (r.slot, r.record.clone())).collect();
    if lane_clash(&table, row.slot, &row.record) {
        out.push("device_conflict");
    }
    if overflow_unavailable {
        out.push("overflow_unavailable");
    }
    out
}

fn opt(s: Option<&str>) -> Value {
    s.map_or(Value::Null, Value::from)
}

/// The admin `GET` body (and every write's `200`). A slot nothing serves for this administrator
/// (another account's private row, a row that is gone) shows neither its provider nor its model
/// (noevia-rs#892 R3), so both cases read the same.
pub fn admin_view(generation: u64, routing_active: bool, rows: &[Row], facts: &Facts) -> Value {
    let slots = rows
        .iter()
        .map(|row| {
            let r = &row.record;
            let view = effective_slot_for(r, facts);
            let driver = match view {
                SlotView::Serves(p) => Some(p.driver.as_str()),
                _ => None,
            };
            let shown =
                |id: &Option<String>| opt(id.as_deref().filter(|_| view != SlotView::Unavailable));
            let mut m = Map::new();
            m.insert("slot".into(), row.slot.as_str().into());
            m.insert("source".into(), row.source.as_str().into());
            m.insert("enabled".into(), (r.enabled && !r.is_unset()).into());
            m.insert("providerId".into(), shown(&r.provider_id));
            m.insert("driver".into(), opt(driver));
            m.insert("modelId".into(), shown(&r.model_id));
            m.insert(
                "modelKnown".into(),
                model_known(row, facts).map_or(Value::Null, Value::from),
            );
            m.insert("policy".into(), r.policy.to_json());
            m.insert(
                "problems".into(),
                Value::Array(
                    problems(row, rows, facts)
                        .into_iter()
                        .map(Value::from)
                        .collect(),
                ),
            );
            Value::Object(m)
        })
        .collect();
    let mut m = Map::new();
    m.insert("generation".into(), generation.into());
    m.insert("routingActive".into(), routing_active.into());
    m.insert("slots".into(), Value::Array(slots));
    Value::Object(m)
}

/// The member `GET` body: who answers each slot, nothing about how it is configured. The model is
/// shown only when it is served by the default row or a shared non-ChatGPT row. A slot nothing
/// serves for this member (another account's private row, a row that is gone) has
/// `answeredBy: null` and no model.
pub fn member_view(rows: &[Row], facts: &Facts) -> Value {
    let slots = rows
        .iter()
        .map(|row| {
            let r = &row.record;
            let provider = match effective_slot_for(r, facts) {
                SlotView::Serves(p) => Some(p),
                _ => None,
            };
            let answered_by = provider.map_or(Value::Null, |p| {
                let mut a = Map::new();
                a.insert(
                    "kind".into(),
                    if p.cloud { "cloud" } else { "local" }.into(),
                );
                a.insert("label".into(), p.driver_label.as_str().into());
                Value::Object(a)
            });
            let model = provider
                .filter(|p| p.member_visible)
                .and(r.model_id.as_deref());
            let mut m = Map::new();
            m.insert("slot".into(), row.slot.as_str().into());
            m.insert("enabled".into(), (r.enabled && !r.is_unset()).into());
            m.insert("answeredBy".into(), answered_by);
            m.insert("modelId".into(), opt(model));
            m.insert("residency".into(), r.policy.residency.as_str().into());
            Value::Object(m)
        })
        .collect();
    let mut m = Map::new();
    m.insert("slots".into(), Value::Array(slots));
    Value::Object(m)
}

/// A slot's state from configuration and engine facts. There is one engine lane today and no
/// per-lane load facts (plan PR5), so a usable resident slot reads `resident` and an on-demand or
/// job slot `idle_unloaded`; `loading`, `evicted` and `job_running` come with the lane router.
fn state(row: &Row, rows: &[Row], facts: &Facts) -> &'static str {
    let r = &row.record;
    if r.is_unset() {
        return "unset";
    }
    let provider = match effective_slot_for(r, facts) {
        SlotView::Serves(p) => Some(p),
        _ => None,
    };
    if r.policy.device_pin == Lane::Cloud || provider.is_some_and(|p| p.cloud) {
        return "cloud";
    }
    if !r.enabled || !problems(row, rows, facts).is_empty() {
        return "unavailable";
    }
    match r.policy.residency {
        Residency::Resident => "resident",
        Residency::OnDemand | Residency::JobOnly => "idle_unloaded",
    }
}

/// The `GET /api/providers/slots/status` body; a member gets `slots[].{slot, state}` only.
pub fn status_view(rows: &[Row], facts: &Facts, checked_at: u64, admin: bool) -> Value {
    let slots = rows
        .iter()
        .map(|row| {
            let mut m = Map::new();
            m.insert("slot".into(), row.slot.as_str().into());
            m.insert("state".into(), state(row, rows, facts).into());
            if admin {
                let lane = (!row.record.is_unset()).then(|| row.record.policy.device_pin.as_str());
                m.insert("lane".into(), opt(lane));
                m.insert("since".into(), Value::Null);
                m.insert("lastServedAt".into(), Value::Null);
                m.insert("busyWith".into(), Value::Null);
            }
            Value::Object(m)
        })
        .collect();
    let mut m = Map::new();
    if !admin {
        m.insert("slots".into(), Value::Array(slots));
        return Value::Object(m);
    }
    let devices = facts
        .devices
        .iter()
        .flatten()
        .map(|d| {
            let loaded = rows
                .iter()
                .find(|row| {
                    row.record.policy.device_pin == d.lane
                        && row.record.policy.residency == Residency::Resident
                        && state(row, rows, facts) == "resident"
                })
                .map(|row| row.slot.as_str());
            let mut x = Map::new();
            x.insert("lane".into(), d.lane.as_str().into());
            x.insert("label".into(), d.label.as_str().into());
            x.insert("loadedSlot".into(), opt(loaded));
            x.insert("vramUsedMiB".into(), Value::Null);
            x.insert(
                "vramCapMiB".into(),
                d.vram_cap_mib.map_or(Value::Null, Value::from),
            );
            x.insert("lease".into(), Value::Null);
            Value::Object(x)
        })
        .collect();
    m.insert("checkedAt".into(), checked_at.into());
    m.insert("slots".into(), Value::Array(slots));
    m.insert("devices".into(), Value::Array(devices));
    Value::Object(m)
}
