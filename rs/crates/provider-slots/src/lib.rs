//! The 9-slot provider configuration behind `/api/providers/slots` (plan
//! `agents/plans/2026-12-03-9slot-autorouter.md` §1): the closed slot set, the stored file, the
//! read-time seed, write validation, the member redaction and the status view.
//!
//! Pure: the caller reads the file, the provider view, the provider status cache, the auto-roles
//! file and the engine facts and passes them in; nothing here touches a file, the network or a
//! clock. Model ids are opaque: nothing here parses, matches or branches on one, and a model's kind
//! comes only from server metadata ([`CatalogueModel::kind`]).
//!
//! # A file at the top of its generation range
//!
//! Every write stores `generation + 1`, and the generation never goes back or wraps. A file whose
//! `generation` is `u64::MAX` (only a hand edit gets there) therefore refuses every write, a
//! confirmed reset-all included, with `500 generation_exhausted`; reads still work. To recover:
//! stop the server, keep a copy of `provider-slots.json`, then either set its `generation` to a
//! small number or remove the file (every slot then reads as seeded, at generation 0), and start
//! the server again. Open settings pages hold the old generation, so their next save is a `409`
//! and they reload.

mod error;
mod schema;
mod validate;
mod view;

pub use error::SlotError;
pub use schema::{
    parse_collection, parse_single, reserved_provider, Damaged, Lane, Need, Patch, Policy, Record,
    Residency, Slot, Stored, Write, BODY_LIMIT, CLOUD_PREFIX, FILE, ID_MAX, RESERVED_PROVIDER_IDS,
    SLOTS, VERSION,
};
pub use validate::{cloud_overflow_usable, validate, validate_table};
pub use view::{admin_view, member_view, model_known, problems, status_view};

use serde_json::Value;
use std::collections::BTreeMap;

/// Where a row's configuration comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    Stored,
    Seeded,
    Unset,
}

impl Source {
    pub const fn as_str(self) -> &'static str {
        match self {
            Source::Stored => "stored",
            Source::Seeded => "seeded",
            Source::Unset => "unset",
        }
    }
}

/// One slot as a read sees it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    pub slot: Slot,
    pub source: Source,
    pub record: Record,
}

/// What the read-time seed draws on (§1.6). Never written back.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Seeds {
    /// The deployment's default provider row id: every seeded slot's provider.
    pub default_provider: String,
    /// `auto-roles.json` `fast`, `smart`, `code`, `creative`.
    pub fast: Option<String>,
    pub smart: Option<String>,
    pub code: Option<String>,
    pub creative: Option<String>,
    /// The decision-settings model.
    pub decision: Option<String>,
    /// The embedding configuration's active model.
    pub embedding: Option<String>,
}

impl Seeds {
    /// Takes the role names out of an `auto-roles.json` document (anything else reads as no role).
    pub fn with_auto_roles(mut self, roles: &Value) -> Seeds {
        let role = |key: &str| {
            roles
                .get(key)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
        };
        self.fast = role("fast");
        self.smart = role("smart");
        self.code = role("code");
        self.creative = role("creative");
        self
    }

    fn model_for(&self, slot: Slot) -> Option<&str> {
        let m = match slot {
            Slot::FastWorker => &self.fast,
            Slot::CodeRag => &self.code,
            Slot::Creative => &self.creative,
            Slot::SotaLocal => &self.smart,
            Slot::SystemOne => &self.decision,
            Slot::Retrieval => &self.embedding,
            Slot::ImageGen | Slot::Design3d | Slot::CloudFrontier => return None,
        };
        m.as_deref().filter(|s| !s.is_empty())
    }

    /// The seed of one slot: the default provider and the role's model, or unset.
    pub fn record(&self, slot: Slot) -> (Source, Record) {
        let mut record = Record::unset(slot);
        match self.model_for(slot) {
            Some(model) if !self.default_provider.is_empty() => {
                record.provider_id = Some(self.default_provider.clone());
                record.model_id = Some(model.to_owned());
                record.enabled = true;
                (Source::Seeded, record)
            }
            _ => (Source::Unset, record),
        }
    }
}

/// The nine rows a read answers with: stored records, then the seed for the rest.
pub fn rows(stored: &BTreeMap<Slot, Record>, seeds: &Seeds) -> Vec<Row> {
    SLOTS
        .iter()
        .map(|&slot| match stored.get(&slot) {
            Some(record) => Row {
                slot,
                source: if record.is_unset() {
                    Source::Unset
                } else {
                    Source::Stored
                },
                record: record.clone(),
            },
            None => {
                let (source, record) = seeds.record(slot);
                Row {
                    slot,
                    source,
                    record,
                }
            }
        })
        .collect()
}

/// Every slot's effective record (stored, else seeded or unset): what validation checks against.
pub fn effective(stored: &BTreeMap<Slot, Record>, seeds: &Seeds) -> BTreeMap<Slot, Record> {
    rows(stored, seeds)
        .into_iter()
        .map(|row| (row.slot, row.record))
        .collect()
}

/// Applies a write's patches over the current rows. A patched slot that was only seeded starts
/// from its seed, so the stored record is the whole row the admin saw plus the change. A patch that
/// names a provider row private to the writer ([`Facts::viewer`]) binds the slot to that account
/// (see [`effective_slot_for`]), and the writer's legacy bindings are recorded as theirs
/// ([`record_owners`]).
pub fn apply(
    stored: &Stored,
    seeds: &Seeds,
    patches: &[(Slot, Patch)],
    facts: &Facts,
) -> BTreeMap<Slot, Record> {
    let mut next = stored.slots.clone();
    for (slot, patch) in patches {
        let mut record = match next.get(slot) {
            Some(r) => r.clone(),
            None => seeds.record(*slot).1,
        };
        patch.apply_to(&mut record);
        if patch.provider_id.is_some() {
            record.provider_owner = record
                .provider_id
                .as_deref()
                .and_then(|pid| facts.provider(pid))
                .filter(|p| p.private)
                .map(|_| facts.viewer.clone());
        }
        next.insert(*slot, record);
    }
    record_owners(&mut next, facts);
    next
}

/// Records the writer as the owner of every binding that has none and names one of the writer's
/// own private rows (noevia-rs#892 R2): bindings written before the owner was recorded (#890).
/// Only the row's owner sees a private row, so the writer is unambiguous; another account's write
/// leaves the binding as it is. Every write runs it, single-slot resets included.
pub fn record_owners(slots: &mut BTreeMap<Slot, Record>, facts: &Facts) {
    for record in slots.values_mut() {
        if record.provider_owner.is_none()
            && record
                .provider_id
                .as_deref()
                .is_some_and(|pid| legacy_claim(pid, facts))
        {
            record.provider_owner = Some(facts.viewer.clone());
        }
    }
}

/// Whether `id` has the shape of a provider row id the server generates,
/// `prov-<ms>-<rand6>` (`<ms>` ASCII digits, `<rand6>` six of `0-9a-z`): unique per row, never
/// fixed and never shared between accounts (noevia-rs#903).
pub fn generated_provider_id(id: &str) -> bool {
    let Some(rest) = id.strip_prefix("prov-") else {
        return false;
    };
    let Some((ms, random)) = rest.split_once('-') else {
        return false;
    };
    (1..=20).contains(&ms.len())
        && ms.bytes().all(|b| b.is_ascii_digit())
        && random.len() == 6
        && random
            .bytes()
            .all(|b| b.is_ascii_digit() || b.is_ascii_lowercase())
}

/// The #892 R2 legacy-owner claim: an ownerless binding names the viewer's own row only when the
/// id is a private row in their view AND a generated per-row id ([`generated_provider_id`]). A
/// fixed or foreign-format id could name a private row of more than one account, so such a
/// binding is claimed by nobody and stays unavailable to everyone (noevia-rs#903). The facts hold
/// one account's view only, so "exactly one account holds this id" rests on the generator.
fn legacy_claim(pid: &str, facts: &Facts) -> bool {
    generated_provider_id(pid) && facts.provider(pid).is_some_and(|p| p.private)
}

/// Who answers one slot for one account.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SlotView<'a> {
    /// No provider is configured.
    Unset,
    /// This provider row (as the account sees it) serves the slot. It may still be disabled or
    /// lack the model: those are [`problems`].
    Serves(&'a ProviderFact),
    /// Nothing serves the slot for this account: routing skips it (overflow or fallback).
    Unavailable,
}

/// The private-provider policy (noevia-rs#884 R4, fail-closed): a slot bound to a provider row
/// that is private to one account serves only that account. Another account's credentials and
/// visibility are never borrowed: for everyone else the slot resolves as [`SlotView::Unavailable`],
/// exactly like a provider id that does not exist, so nothing tells them the row exists.
///
/// `facts` are the account's own: its provider view (the default row, shared rows and its own
/// private rows) and `facts.viewer` its id. A record that names another account as its owner never
/// serves this one. A record without an owner (written before #890) on a private row in this view
/// names this account's own row, which only its owner can see, so it serves them (noevia-rs#892
/// R2) and their next write records them ([`record_owners`]); for anyone else the id is absent
/// from their view and the slot is unavailable. The claim holds only for a generated per-row id
/// ([`generated_provider_id`]); an ownerless binding to any other private id serves nobody (#903).
pub fn effective_slot_for<'a>(record: &Record, facts: &'a Facts) -> SlotView<'a> {
    let Some(pid) = record.provider_id.as_deref() else {
        return SlotView::Unset;
    };
    if record
        .provider_owner
        .as_deref()
        .is_some_and(|owner| owner != facts.viewer)
    {
        return SlotView::Unavailable;
    }
    match facts.provider(pid).filter(|p| p.selectable) {
        // An ownerless binding on a private row serves only through the R2 claim (#903).
        Some(p) if p.private && record.provider_owner.is_none() && !legacy_claim(pid, facts) => {
            SlotView::Unavailable
        }
        Some(p) => SlotView::Serves(p),
        None => SlotView::Unavailable,
    }
}

/// One model of a provider's last known catalogue, with its kind from server metadata.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CatalogueModel {
    pub id: String,
    pub kind: String,
}

/// One provider row as the configuring account sees it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProviderFact {
    pub id: String,
    /// The effective driver id and its display label.
    pub driver: String,
    pub driver_label: String,
    /// A cloud driver (`chatgpt, anthropic, openai, gemini, openrouter`).
    pub cloud: bool,
    pub enabled: bool,
    /// False for a subscription sign-in row (ChatGPT, private or shared; #3977), which no slot or overflow may use.
    pub selectable: bool,
    /// A row private to the account whose view this is (neither the default nor a shared row).
    pub private: bool,
    /// The default or a shared non-ChatGPT row: a member may see which model it serves.
    pub member_visible: bool,
    /// The last `/api/providers/status` models; `None` when unknown (unreachable or never polled).
    pub catalogue: Option<Vec<CatalogueModel>>,
}

/// One lane the engine advertises.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Device {
    pub lane: Lane,
    pub label: String,
    pub vram_cap_mib: Option<u64>,
}

/// One accelerator of the engine machine, as its host facts list it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EngineGpu {
    pub id: String,
    pub vram_mib: Option<u64>,
}

/// The lanes of today's single-container engine: the first card is `gpu0`, the second `gpu1`,
/// two cards make the `both` lane, and the CPU lane always exists. `None` (facts unknown) leaves
/// every pin unchecked. There is no NPU lane until the engine advertises one (plan PR5).
pub fn devices_from_engine(gpus: Option<&[EngineGpu]>) -> Option<Vec<Device>> {
    let gpus = gpus?;
    let mut out = Vec::new();
    for (lane, gpu) in [Lane::Gpu0, Lane::Gpu1].into_iter().zip(gpus.iter()) {
        out.push(Device {
            lane,
            label: format!("{} · {}", lane.as_str().to_uppercase(), gpu.id),
            vram_cap_mib: gpu.vram_mib,
        });
    }
    if let [a, b, ..] = gpus {
        out.push(Device {
            lane: Lane::Both,
            label: "GPU0 + GPU1".into(),
            vram_cap_mib: a.vram_mib.zip(b.vram_mib).map(|(x, y)| x + y),
        });
    }
    out.push(Device {
        lane: Lane::Cpu,
        label: "CPU".into(),
        vram_cap_mib: None,
    });
    Some(out)
}

/// Everything validation and the views read besides the rows. Facts belong to one account: the
/// writing administrator, or the account reading.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Facts {
    /// The account these facts are for.
    pub viewer: String,
    /// That account's provider view.
    pub providers: Vec<ProviderFact>,
    /// The lanes the engine advertises; `None` when the engine facts are unknown.
    pub devices: Option<Vec<Device>>,
}

impl Facts {
    pub fn provider(&self, id: &str) -> Option<&ProviderFact> {
        self.providers.iter().find(|p| p.id == id)
    }

    /// Whether the engine advertises `lane` (`None`: unknown). `cloud` is never an engine lane.
    pub fn lane_advertised(&self, lane: Lane) -> Option<bool> {
        if lane == Lane::Cloud {
            return Some(true);
        }
        self.devices
            .as_ref()
            .map(|d| d.iter().any(|x| x.lane == lane))
    }
}

#[cfg(test)]
mod tests {
    use super::generated_provider_id;

    #[test]
    fn generated_provider_id_accepts_only_the_generator_shape() {
        for ok in [
            "prov-1764720000000-a1b2c3",
            "prov-0-000000",
            "prov-1-zzzzzz",
        ] {
            assert!(generated_provider_id(ok), "{ok}");
        }
        for bad in [
            "",
            "default",
            "prov-private",
            "prov-s",
            "prov-1",
            "prov--abcdef",
            "prov-12-abcde",
            "prov-12-abcdefg",
            "prov-12-ABCDEF",
            "prov-12-abc-ef",
            "prov-1a-abcdef",
            "prov-12-abcdef-x",
            "prov-123456789012345678901-abcdef",
            "Prov-12-abcdef",
            " prov-12-abcdef",
            "cloud:prov-12-abcdef",
        ] {
            assert!(!generated_provider_id(bad), "{bad:?}");
        }
    }
}
