//! Prefill-speed opt-in policies (all default-OFF behind environment flags):
//!
//! 1. **Lane slot affinity** (`INFERENCE_GATE_LANE_SLOT_AFFINITY`, `INFERENCE_GATE_LANE_SLOT_MAP`):
//!    pins authenticated lanes to preferred `llama-server` slot ids (`id_slot`) so conversations
//!    keep hitting their warm KV cache instead of colliding on the LRU slot. Respects
//!    `INFERENCE_GATE_RESERVE_USER_SLOT`, degrades to current behavior (omits `id_slot`) when the
//!    target model has `< 2` slots, unknown slot count, or when the preferred slot is busy, and
//!    never lets a non-user lane claim the user's reserved slot (neither via config nor via a
//!    client-supplied `id_slot`).
//!
//! 2. **Cache-stat structured logging** (`INFERENCE_GATE_LOG_CACHE_STATS`):
//!    extracts numeric-only fields (`lane`, `slot_requested`, `slot_served`, `prompt_tokens`,
//!    `cache_n`, `prefill_ms`, `decode_ms`, `cache_hit_ratio`) from upstream JSON or SSE responses
//!    into `gate.done`. Zero strings from request/response bodies or headers are ever logged.
//!
//! 3. **Fail-closed Diary/sealed-session persistence opt-out** (`INFERENCE_GATE_EMIT_NO_PERSIST`):
//!    emits canonical `X-Noevia-No-Persist: 1` upstream whenever a request may carry Diary or
//!    sealed-session context so `MFlashKV` (`--ssd-kv-dir`) never persists those slots. Because no
//!    authenticated positive "non-Diary AND non-sealed" attestation exists in the gate today,
//!    every request resolves to `TaintStatus::Unknown` (or `TaintStatus::Tainted`) and receives
//!    `X-Noevia-No-Persist: 1` when the flag is enabled. Client-supplied `X-Noevia-No-Persist`
//!    values can never remove, override, or spoof the header, and upstream echoes are stripped.

use crate::queue::Lane;
use axum::http::HeaderMap;
use inference_admission::Priority;
use std::collections::BTreeMap;

/// Upstream HTTP header checked by `llama-server` MFlashKV (`server-ssd-kv.h`).
pub(crate) const NO_PERSIST_HEADER: &str = "x-noevia-no-persist";

/// Maximum bounded size of a non-streaming JSON response buffered for numeric cache-stat parsing.
const MAX_STATS_JSON_BYTES: usize = 512 * 1024;
/// Maximum bounded size of a single SSE `data:` line parsed for numeric cache-stat fields.
const MAX_STATS_SSE_LINE: usize = 256 * 1024;
/// Maximum plausible slot id accepted from upstream responses or config.
pub(crate) const MAX_SLOT_ID: usize = crate::MAX_MODEL_TOTAL_SLOTS;

/// Canonical lane identifiers accepted by `INFERENCE_GATE_LANE_SLOT_MAP` and emitted in logs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum AffinityLane {
    /// Authenticated web/interactive user turns (`Lane::User` with `Priority::User`).
    User,
    /// Authenticated Hermes/Novie agent turns (`Lane::HermesAgent`, non-background).
    HermesAgent,
    /// Authenticated general agent turns (`Lane::Agent`, non-background).
    Agent,
    /// Automation client labeled `n8n` (unprivileged; never overrides authenticated lanes).
    N8n,
    /// Unproven callers, explicit `background` priority, or default fallback.
    Background,
}

impl AffinityLane {
    /// Stable log label.
    pub const fn label(self) -> &'static str {
        match self {
            AffinityLane::User => "user",
            AffinityLane::HermesAgent => "hermes-agent",
            AffinityLane::Agent => "agent",
            AffinityLane::N8n => "n8n",
            AffinityLane::Background => "background",
        }
    }

    /// Strict parse for known lane names in `INFERENCE_GATE_LANE_SLOT_MAP`.
    pub fn parse_known(raw: &str) -> Option<Self> {
        match raw {
            "user" => Some(AffinityLane::User),
            "hermes-agent" => Some(AffinityLane::HermesAgent),
            "agent" => Some(AffinityLane::Agent),
            "n8n" => Some(AffinityLane::N8n),
            "background" => Some(AffinityLane::Background),
            _ => None,
        }
    }

    /// Derives the affinity lane from the gate's authenticated `Lane`, effective `Priority`, and
    /// sanitised client label. Unauthenticated `x-noevia-client` headers can NEVER escalate into
    /// `User`, `HermesAgent`, or `Agent`.
    pub(crate) fn from_request(lane: Lane, class: Priority, client: &str) -> Self {
        match lane {
            Lane::User if class == Priority::User => AffinityLane::User,
            Lane::HermesAgent if class != Priority::Background => AffinityLane::HermesAgent,
            Lane::Agent if class != Priority::Background => AffinityLane::Agent,
            Lane::Unproven if client == "n8n" => AffinityLane::N8n,
            _ => AffinityLane::Background,
        }
    }
}

/// Validated `<lane>=<slot>` slot-affinity map.
///
/// Uses `INFERENCE_GATE_LANE_SLOT_MAP` (distinct from `lane_proxy.py`'s `<model>=<slot>`
/// `NV_LANE_SLOT_MAP`). When `INFERENCE_GATE_LANE_SLOT_AFFINITY=1` and no map env var is set,
/// [`LaneSlotMap::default_map`] pins `user=0` and `hermes-agent=1` (matching the preset
/// registry's `slot_pin = 1` for parallel-2 models).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LaneSlotMap {
    entries: BTreeMap<AffinityLane, usize>,
    /// True when parsed from an explicit `INFERENCE_GATE_LANE_SLOT_MAP` value.
    explicit: bool,
}

impl LaneSlotMap {
    /// Empty map (no explicit entries).
    pub fn empty() -> Self {
        Self::default()
    }

    /// Default mapping used when `INFERENCE_GATE_LANE_SLOT_AFFINITY=1` and
    /// `INFERENCE_GATE_LANE_SLOT_MAP` is unset: `user=0, hermes-agent=1`.
    pub fn default_map() -> Self {
        let mut entries = BTreeMap::new();
        entries.insert(AffinityLane::User, 0);
        entries.insert(AffinityLane::HermesAgent, 1);
        Self {
            entries,
            explicit: false,
        }
    }

    /// Parses a strict comma-separated list of `<lane>=<slot>` pairs.
    ///
    /// - Rejects empty items (leading/trailing/consecutive commas).
    /// - Rejects items without exactly one `=`.
    /// - Rejects lane names outside `[a-z0-9_-]{1,32}`.
    /// - Rejects non-digit, negative, signed, overflowing, or out-of-range slot ids
    ///   (`slot >= max_slots`, where `max_slots` is `INFERENCE_GATE_SLOTS` if `> 0`, else
    ///   `MAX_SLOT_ID`).
    /// - Rejects duplicate known lanes.
    /// - Valid-syntax unknown lanes are ignored (their slot range is still validated).
    pub fn parse(raw: &str, configured_slots: usize) -> Result<Self, String> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Ok(Self {
                entries: BTreeMap::new(),
                explicit: true,
            });
        }
        let upper = if configured_slots > 0 {
            configured_slots.min(MAX_SLOT_ID)
        } else {
            MAX_SLOT_ID
        };
        let mut entries = BTreeMap::new();
        for pair in trimmed.split(',') {
            let pair = pair.trim();
            if pair.is_empty() {
                return Err(
                    "INFERENCE_GATE_LANE_SLOT_MAP must not contain empty entries".to_owned(),
                );
            }
            let Some((lane_raw, slot_raw)) = pair.split_once('=') else {
                return Err(
                    "INFERENCE_GATE_LANE_SLOT_MAP entries must have the form <lane>=<slot>"
                        .to_owned(),
                );
            };
            if slot_raw.contains('=') {
                return Err(
                    "INFERENCE_GATE_LANE_SLOT_MAP entries must contain exactly one '='".to_owned(),
                );
            }
            let lane_name = lane_raw.trim();
            let slot_str = slot_raw.trim();
            if lane_name.is_empty()
                || lane_name.len() > 32
                || !lane_name
                    .bytes()
                    .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_'))
            {
                return Err(
                    "INFERENCE_GATE_LANE_SLOT_MAP lane names must be 1 to 32 chars of [a-z0-9_-]"
                        .to_owned(),
                );
            }
            if slot_str.is_empty() || !slot_str.bytes().all(|b| b.is_ascii_digit()) {
                return Err(format!(
                    "INFERENCE_GATE_LANE_SLOT_MAP slot must be a whole number from 0 to {}",
                    upper.saturating_sub(1)
                ));
            }
            let slot: usize = slot_str.parse().map_err(|_| {
                format!(
                    "INFERENCE_GATE_LANE_SLOT_MAP slot must be a whole number from 0 to {}",
                    upper.saturating_sub(1)
                )
            })?;
            if slot >= upper {
                return Err(format!(
                    "INFERENCE_GATE_LANE_SLOT_MAP slot is out of range (must be < {upper})"
                ));
            }
            if let Some(known) = AffinityLane::parse_known(lane_name) {
                if entries.insert(known, slot).is_some() {
                    return Err(format!(
                        "INFERENCE_GATE_LANE_SLOT_MAP has duplicate entry for lane {lane_name}"
                    ));
                }
            }
            // Valid-syntax unknown lanes are intentionally ignored after slot validation.
        }
        Ok(Self {
            entries,
            explicit: true,
        })
    }

    /// Returns the mapped slot for `lane`, if configured.
    pub fn effective_slot(&self, lane: AffinityLane) -> Option<usize> {
        self.entries.get(&lane).copied()
    }

    /// Returns true if the map was explicitly configured via env var.
    pub fn is_explicit(&self) -> bool {
        self.explicit
    }

    /// Checks whether a non-user lane collides with the user's reserved slot when both
    /// `INFERENCE_GATE_RESERVE_USER_SLOT` and `INFERENCE_GATE_LANE_SLOT_AFFINITY` are enabled.
    pub fn validate_no_reserved_collision(&self) -> Result<(), String> {
        let user_slot = self.entries.get(&AffinityLane::User).copied().unwrap_or(0);
        for (&lane, &slot) in &self.entries {
            if lane != AffinityLane::User && slot == user_slot {
                return Err(format!(
                    "INFERENCE_GATE_LANE_SLOT_MAP assigns non-user lane {} to the user's reserved slot {user_slot}",
                    lane.label()
                ));
            }
        }
        Ok(())
    }

    /// Number of active known-lane entries.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether the map has no known-lane entries.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Build a map directly (for tests).
    pub fn from_pairs(pairs: &[(AffinityLane, usize)]) -> Self {
        Self {
            entries: pairs.iter().copied().collect(),
            explicit: true,
        }
    }
}

/// Outcome of slot selection for a single request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SlotDecision {
    /// Slot id to pin via `id_slot`, or `None` to degrade to upstream LRU/default behavior.
    pub assigned: Option<usize>,
    /// User's reserved slot (when `reserve_user_slot` is enabled and `total_slots >= 2`).
    pub reserved_user_slot: Option<usize>,
}

/// Chooses a slot id for `lane` without violating Hybrid A invariants:
///
/// - When `!affinity_enabled` or `total_slots < 2`, never pins (returns `assigned: None`).
/// - When `reserve_user_slot` is true and `total_slots >= 2`, reserves the user lane's slot
///   (if mapped and `< total_slots`, else slot `0`). Non-user lanes can NEVER receive it.
/// - If the preferred slot is out of range for `total_slots` or currently occupied in `busy_slots`,
///   degrades to `assigned: None` (current LRU behavior) instead of blocking or starving.
pub fn choose_slot(
    affinity_enabled: bool,
    map: &LaneSlotMap,
    reserve_user_slot: bool,
    total_slots: Option<usize>,
    lane: AffinityLane,
    busy_slots: &BTreeMap<usize, usize>,
) -> SlotDecision {
    let Some(total) = total_slots.filter(|&n| n >= 2) else {
        return SlotDecision {
            assigned: None,
            reserved_user_slot: None,
        };
    };
    let reserved_user_slot = reserve_user_slot.then(|| {
        map.effective_slot(AffinityLane::User)
            .filter(|&s| s < total)
            .unwrap_or(0)
    });
    if !affinity_enabled {
        return SlotDecision {
            assigned: None,
            reserved_user_slot,
        };
    }
    let Some(preferred) = map.effective_slot(lane) else {
        return SlotDecision {
            assigned: None,
            reserved_user_slot,
        };
    };
    if preferred >= total {
        return SlotDecision {
            assigned: None,
            reserved_user_slot,
        };
    }
    if lane != AffinityLane::User && reserved_user_slot == Some(preferred) {
        return SlotDecision {
            assigned: None,
            reserved_user_slot,
        };
    }
    if busy_slots.get(&preferred).is_some_and(|&count| count > 0) {
        return SlotDecision {
            assigned: None,
            reserved_user_slot,
        };
    }
    SlotDecision {
        assigned: Some(preferred),
        reserved_user_slot,
    }
}

/// Slot-selecting JSON keys stripped recursively when lane slot affinity is enabled.
///
/// Engine audit (`llama-server` `tools/server/`):
/// - `server-context.cpp`: `task.id_slot = json_value(data, "id_slot", -1)`
/// - `server-chat.cpp`: forwards `"id_slot"` from Anthropic-format requests into OpenAI format
/// - `server-common.h`: `json_value` uses `nlohmann::json::get<int>()` (coerces floats/bools)
/// - `server-slot-sched.cpp`: `task.id_slot % slots.size()` (unsigned `size_t` wrap-around)
///
/// `slot_id`, `n_slot`, and `n_slots` are stripped defensively as well so no alias or proxy layer
/// can re-introduce caller-controlled slot selection. Matching is ASCII case-insensitive;
/// `serde_json` decodes unicode escapes (e.g. `\u0069d_slot`) before key removal and collapses
/// duplicate keys before re-serialization.
pub const SLOT_SELECTING_KEYS: &[&str] = &["id_slot", "slot_id", "n_slot", "n_slots"];

fn is_slot_selecting_key(key: &str) -> bool {
    SLOT_SELECTING_KEYS
        .iter()
        .any(|s| key.eq_ignore_ascii_case(s))
}

/// Maximum JSON container nesting depth permitted by the slot-key sanitizer when
/// `INFERENCE_GATE_LANE_SLOT_AFFINITY` is enabled.
///
/// Checked iteratively before `serde_json::from_slice::<Value>` so deep bombs (e.g. 10,000
/// nested containers) are rejected cleanly with `400 invalid_json` in O(n) time and O(1) stack.
/// Matches `serde_json`'s default recursion limit (128).
pub const MAX_JSON_NESTING_DEPTH: usize = 128;

/// Checks JSON container nesting depth iteratively (O(n) time, O(1) stack/heap).
///
/// Returns `true` iff nested `{`/`[` depth never exceeds `max_depth`. Braces and brackets
/// inside JSON string literals are ignored (handling `\"` and `\\` escapes).
pub fn json_nesting_within_limit(bytes: &[u8], max_depth: usize) -> bool {
    let mut depth: usize = 0;
    let mut in_string = false;
    let mut escaped = false;
    for &b in bytes {
        if in_string {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_string = false;
            }
            continue;
        }
        match b {
            b'"' => in_string = true,
            b'{' | b'[' => {
                depth = depth.saturating_add(1);
                if depth > max_depth {
                    return false;
                }
            }
            b'}' | b']' => {
                depth = depth.saturating_sub(1);
            }
            _ => {}
        }
    }
    true
}

/// Error returned when fail-closed JSON sanitization cannot safely rewrite a buffered body.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SlotSanitizeError {
    /// Container nesting depth exceeded [`MAX_JSON_NESTING_DEPTH`].
    DepthLimitExceeded,
    /// Body could not be parsed as valid JSON by `serde_json`.
    InvalidJson,
    /// Sanitized JSON could not be serialized back to bytes.
    SerializeFailed,
}

/// Parses a buffered JSON request body fail-closed for gate-owned slot selection.
///
/// Rejects (`Err`) any body whose container nesting exceeds [`MAX_JSON_NESTING_DEPTH`] or
/// that `serde_json` cannot parse into a `Value`. Because the gate never forwards unparsed bytes
/// when `lane_slot_affinity` is enabled, parser differentials (such as `IgnoredAny` vs `Value`
/// recursion limits) cannot bypass slot-key stripping.
pub fn parse_json_for_slot_sanitization(
    bytes: &[u8],
) -> Result<serde_json::Value, SlotSanitizeError> {
    if !json_nesting_within_limit(bytes, MAX_JSON_NESTING_DEPTH) {
        return Err(SlotSanitizeError::DepthLimitExceeded);
    }
    serde_json::from_slice::<serde_json::Value>(bytes).map_err(|_| SlotSanitizeError::InvalidJson)
}

/// Strips all slot-selecting keys from a non-empty buffered JSON body, failing closed on any
/// depth-limit violation, parse error, or serialization error.
///
/// Whitespace-only (empty) bodies carry no JSON object or slot keys and pass through unchanged.
pub fn sanitize_buffered_json_slot_keys(
    raw_bytes: bytes::Bytes,
) -> Result<bytes::Bytes, SlotSanitizeError> {
    if raw_bytes.iter().all(u8::is_ascii_whitespace) {
        return Ok(raw_bytes);
    }
    let mut val = parse_json_for_slot_sanitization(&raw_bytes)?;
    if strip_slot_keys_recursive(&mut val) {
        crate::body_json::encode(&raw_bytes, &val)
            .map(bytes::Bytes::from)
            .map_err(|_| SlotSanitizeError::SerializeFailed)
    } else {
        Ok(raw_bytes)
    }
}

/// Recursively removes every slot-selecting key from all JSON objects at any nesting depth
/// (including objects inside arrays). Returns `true` if at least one key was removed.
pub fn strip_slot_keys_recursive(val: &mut serde_json::Value) -> bool {
    let mut removed = false;
    match val {
        serde_json::Value::Object(map) => {
            let before = map.len();
            map.retain(|k, _| !is_slot_selecting_key(k));
            if map.len() != before {
                removed = true;
            }
            for child in map.values_mut() {
                if strip_slot_keys_recursive(child) {
                    removed = true;
                }
            }
        }
        serde_json::Value::Array(items) => {
            for item in items.iter_mut() {
                if strip_slot_keys_recursive(item) {
                    removed = true;
                }
            }
        }
        _ => {}
    }
    removed
}

/// Result of [`apply_slot_to_body`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ApplySlotResult {
    /// Gate-assigned `id_slot` written into the body (or the client value when affinity is OFF).
    pub requested_slot: Option<usize>,
    /// `true` when any key was stripped, inserted, or overwritten (so callers MUST re-serialize
    /// `body_val` rather than forwarding raw bytes that may carry duplicate/escaped keys).
    pub mutated: bool,
}

/// Applies a [`SlotDecision`] to a mutable JSON completion body.
///
/// When `affinity_enabled == true`, the gate OWNS slot selection by construction:
/// 1. Every client-supplied slot-selecting key (`id_slot`, `slot_id`, `n_slot`, `n_slots`, case-
///    insensitive, including unicode-escaped and duplicate keys) is stripped at ALL JSON nesting
///    levels regardless of value type (positive/negative wrap-around ints, floats, booleans,
///    strings, `null`, `i64::MAX`, etc.) and regardless of lane.
/// 2. Only when `decision.assigned == Some(slot)` does the gate insert a single top-level integer
///    `id_slot = slot` (validated `< total_slots` by [`choose_slot`]) and set `cache_prompt = true`
///    ONLY if `cache_prompt` is absent (never overrides explicit `cache_prompt: false`).
///
/// When `affinity_enabled == false`, this function never mutates the body and only extracts any
/// numeric top-level `id_slot` for logging.
pub fn apply_slot_to_body(
    body_val: &mut serde_json::Value,
    affinity_enabled: bool,
    decision: SlotDecision,
    _lane: AffinityLane,
) -> ApplySlotResult {
    if !affinity_enabled {
        let requested_slot = body_val
            .as_object()
            .and_then(|obj| obj.get("id_slot"))
            .and_then(serde_json::Value::as_u64)
            .and_then(|n| usize::try_from(n).ok())
            .filter(|&n| n < MAX_SLOT_ID);
        return ApplySlotResult {
            requested_slot,
            mutated: false,
        };
    }
    let mut mutated = strip_slot_keys_recursive(body_val);
    let Some(obj) = body_val.as_object_mut() else {
        return ApplySlotResult {
            requested_slot: None,
            mutated,
        };
    };
    if let Some(slot) = decision.assigned {
        obj.insert("id_slot".to_owned(), serde_json::Value::from(slot as u64));
        mutated = true;
        if !obj.contains_key("cache_prompt") {
            obj.insert("cache_prompt".to_owned(), serde_json::Value::Bool(true));
        }
        return ApplySlotResult {
            requested_slot: Some(slot),
            mutated,
        };
    }
    ApplySlotResult {
        requested_slot: None,
        mutated,
    }
}

/// Diary / sealed-session persistence taint status.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TaintStatus {
    /// Request explicitly carries a Diary / no-persist marker.
    Tainted,
    /// Taint status cannot be positively proven clean (fail closed).
    Unknown,
    /// Positively authenticated as non-Diary AND non-sealed by a trusted internal verifier.
    /// No such verifier exists in `noevia-inference-gate` today, so `classify_taint` never
    /// produces this variant from incoming HTTP requests.
    VerifiedClean,
}

fn is_truthy_marker(raw: &str) -> bool {
    matches!(
        raw.trim().to_ascii_lowercase().as_str(),
        "1" | "true" | "yes"
    )
}

/// Classifies a request's persistence taint status.
///
/// Today, neither `core/server/chat.cjs` nor `lane_proxy.py` sends a signed/token-authenticated
/// positive "non-Diary AND non-sealed" attestation to `noevia-inference-gate`. Therefore:
/// - Any `X-Noevia-No-Persist` header value matching `1|true|yes` (even if paired with a spoofed
///   `0` value) yields [`TaintStatus::Tainted`].
/// - Every other request yields [`TaintStatus::Unknown`] (fail closed). Client headers such as
///   `X-Noevia-No-Persist: 0`, `X-Noevia-Clean: 1`, or `X-Noevia-Diary: 0` are NEVER trusted.
pub(crate) fn classify_taint(_lane: Lane, headers: &HeaderMap) -> TaintStatus {
    let any_truthy = headers
        .get_all(NO_PERSIST_HEADER)
        .iter()
        .any(|v| v.to_str().ok().is_some_and(is_truthy_marker));
    if any_truthy {
        TaintStatus::Tainted
    } else {
        TaintStatus::Unknown
    }
}

/// Pure fail-closed decision for emitting `X-Noevia-No-Persist: 1` upstream.
///
/// - When `flag_on == true`: emit for `Tainted` and `Unknown`; omit ONLY for `VerifiedClean`.
/// - When `flag_on == false`: keep default-OFF behavior unless the request itself explicitly asked
///   to tighten privacy (`Tainted` -> `X-Noevia-No-Persist: 1`).
pub const fn should_emit_no_persist(flag_on: bool, status: TaintStatus) -> bool {
    match (flag_on, status) {
        (true, TaintStatus::VerifiedClean) => false,
        (true, TaintStatus::Tainted | TaintStatus::Unknown) => true,
        (false, TaintStatus::Tainted) => true,
        (false, TaintStatus::Unknown | TaintStatus::VerifiedClean) => false,
    }
}

/// Numeric-only prompt-cache statistics extracted from an upstream engine response.
/// Never stores or logs any text, prompt, completion, or header string.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CacheStats {
    pub slot_served: Option<usize>,
    pub prompt_tokens: Option<u64>,
    pub cache_n: Option<u64>,
    pub prefill_ms: Option<f64>,
    pub decode_ms: Option<f64>,
}

impl CacheStats {
    /// Returns `cache_n / prompt_tokens` clamped to `[0.0, 1.0]` when both are known and
    /// `prompt_tokens > 0`.
    pub fn cache_hit_ratio(&self) -> Option<f64> {
        let prompt = self.prompt_tokens?;
        let cached = self.cache_n?;
        if prompt == 0 {
            return None;
        }
        Some(((cached as f64) / (prompt as f64)).clamp(0.0, 1.0))
    }

    fn merge_json(&mut self, v: &serde_json::Value) {
        if let Some(slot) = v
            .get("id_slot")
            .or_else(|| v.get("slot_id"))
            .and_then(serde_json::Value::as_u64)
            .and_then(|n| usize::try_from(n).ok())
            .filter(|&n| n < MAX_SLOT_ID)
        {
            self.slot_served = Some(slot);
        }
        let mut prompt_n_from_timings: Option<u64> = None;
        if let Some(timings) = v.get("timings").and_then(serde_json::Value::as_object) {
            if let Some(c) = timings.get("cache_n").and_then(serde_json::Value::as_u64) {
                self.cache_n = Some(c);
            }
            if let Some(p) = timings.get("prompt_n").and_then(serde_json::Value::as_u64) {
                prompt_n_from_timings = Some(p);
            }
            if let Some(ms) = timings
                .get("prompt_ms")
                .and_then(serde_json::Value::as_f64)
                .filter(|x| x.is_finite() && *x >= 0.0)
            {
                self.prefill_ms = Some(ms);
            }
            if let Some(ms) = timings
                .get("predicted_ms")
                .and_then(serde_json::Value::as_f64)
                .filter(|x| x.is_finite() && *x >= 0.0)
            {
                self.decode_ms = Some(ms);
            }
        }
        if let Some(usage) = v.get("usage").and_then(serde_json::Value::as_object) {
            if let Some(pt) = usage
                .get("prompt_tokens")
                .and_then(serde_json::Value::as_u64)
            {
                self.prompt_tokens = Some(pt);
            }
            if self.cache_n.is_none() {
                if let Some(cached) = usage
                    .get("prompt_tokens_details")
                    .and_then(|d| d.get("cached_tokens"))
                    .and_then(serde_json::Value::as_u64)
                {
                    self.cache_n = Some(cached);
                }
            }
        }
        if self.prompt_tokens.is_none() {
            if let Some(pn) = prompt_n_from_timings {
                self.prompt_tokens = Some(pn.saturating_add(self.cache_n.unwrap_or(0)));
            }
        }
    }
}

/// Bounded streaming scanner that collects numeric-only [`CacheStats`] from either SSE
/// (`text/event-stream`) or JSON responses without buffering past fixed caps or delaying frames.
pub struct CacheStatsScanner {
    sse: bool,
    buf: Vec<u8>,
    overflow: bool,
    stats: CacheStats,
}

impl CacheStatsScanner {
    /// Creates a scanner for an SSE stream (`sse = true`) or a single JSON body (`sse = false`).
    pub fn new(sse: bool) -> Self {
        Self {
            sse,
            buf: Vec::new(),
            overflow: false,
            stats: CacheStats::default(),
        }
    }

    /// Feeds the next response body frame into the scanner.
    pub fn feed(&mut self, chunk: &[u8]) {
        if self.sse {
            for piece in chunk.split_inclusive(|b| *b == b'\n') {
                let ends = piece.last() == Some(&b'\n');
                if !self.overflow {
                    if self.buf.len().saturating_add(piece.len()) > MAX_STATS_SSE_LINE {
                        self.overflow = true;
                        self.buf.clear();
                    } else {
                        self.buf.extend_from_slice(piece);
                    }
                }
                if !ends {
                    continue;
                }
                let line = std::mem::take(&mut self.buf);
                let overflowed = std::mem::replace(&mut self.overflow, false);
                if overflowed {
                    continue;
                }
                self.parse_sse_line(&line);
            }
        } else if !self.overflow {
            if self.buf.len().saturating_add(chunk.len()) > MAX_STATS_JSON_BYTES {
                self.overflow = true;
                self.buf.clear();
            } else {
                self.buf.extend_from_slice(chunk);
            }
        }
    }

    /// Finalises parsing (for trailing SSE line without newline or non-SSE JSON body) and returns
    /// the extracted numeric stats.
    pub fn finish(&mut self) -> CacheStats {
        if self.sse {
            if !self.overflow && !self.buf.is_empty() {
                let line = std::mem::take(&mut self.buf);
                self.parse_sse_line(&line);
            }
        } else if !self.overflow && !self.buf.is_empty() {
            let body = std::mem::take(&mut self.buf);
            if let Ok(v) = serde_json::from_slice::<serde_json::Value>(&body) {
                self.stats.merge_json(&v);
            }
        }
        self.stats
    }

    fn parse_sse_line(&mut self, raw: &[u8]) {
        let line = raw.strip_suffix(b"\n").unwrap_or(raw);
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        let Some(rest) = line.strip_prefix(b"data:") else {
            return;
        };
        let payload = rest.strip_prefix(b" ").unwrap_or(rest);
        if payload.trim_ascii() == b"[DONE]" {
            return;
        }
        // Pre-filter token-delta SSE chunks so serde_json is only invoked on frames that can
        // carry cache/timing/slot statistics.
        if !has_cache_stats_hint(payload) {
            return;
        }
        if let Ok(v) = serde_json::from_slice::<serde_json::Value>(payload) {
            self.stats.merge_json(&v);
        }
    }
}

fn has_cache_stats_hint(payload: &[u8]) -> bool {
    payload
        .windows(7)
        .any(|w| w == b"timings" || w == b"id_slot" || w == b"slot_id")
        || payload.windows(5).any(|w| w == b"usage")
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use axum::http::HeaderValue;

    #[test]
    fn parse_valid_lane_slot_map_and_ignore_unknown_lanes() {
        let map =
            LaneSlotMap::parse("user=0, hermes-agent=1, custom-lane=2, background=3", 0).unwrap();
        assert_eq!(map.effective_slot(AffinityLane::User), Some(0));
        assert_eq!(map.effective_slot(AffinityLane::HermesAgent), Some(1));
        assert_eq!(map.effective_slot(AffinityLane::Background), Some(3));
        assert_eq!(map.len(), 3, "unknown lane must be ignored");

        let empty = LaneSlotMap::parse("   ", 0).unwrap();
        assert!(empty.is_empty());
        assert!(empty.is_explicit());
    }

    #[test]
    fn parse_rejects_malformed_and_out_of_range_inputs() {
        let long_lane = format!("{}=0", "a".repeat(33));
        let bad: Vec<&str> = vec![
            "user=0,",
            ",user=0",
            "user=0,,agent=1",
            "user",
            "user=",
            "=0",
            "user=0=1",
            "USER=0",
            "bad lane=0",
            "bad.lane=0",
            "user=-1",
            "user=+0",
            "user=0x1",
            "user=abc",
            "user=64",
            "user=999999999999999999999999999",
            "unknown-lane=64",
            "unknown-lane=abc",
            "user=0,user=1",
            &long_lane,
        ];
        for raw in bad {
            assert!(
                LaneSlotMap::parse(raw, 0).is_err(),
                "expected parse error for {raw:?}"
            );
        }
        assert!(LaneSlotMap::parse("user=0,hermes-agent=1", 2).is_ok());
        assert!(LaneSlotMap::parse("user=0,hermes-agent=2", 2).is_err());
        assert!(LaneSlotMap::parse("unknown=2", 2).is_err());
    }

    #[test]
    fn parse_property_check_generated_malformed_inputs() {
        let long = "x".repeat(33);
        for lane in [
            "",
            " ",
            "user",
            "hermes-agent",
            "USER",
            "a/b",
            long.as_str(),
        ] {
            for sep in ["", ":", "==", " = ", "="] {
                for slot in ["", "-1", "+1", "1 ", "1.0", "64", "100", "99999"] {
                    let s = format!("{lane}{sep}{slot}");
                    let lt = lane.trim();
                    let st = slot.trim();
                    let valid = (lt.is_empty() && sep.is_empty() && st.is_empty())
                        || (!lt.is_empty()
                            && lt.len() <= 32
                            && lt
                                .bytes()
                                .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_'))
                            && (sep == "=" || sep == " = ")
                            && !st.is_empty()
                            && st.bytes().all(|b| b.is_ascii_digit())
                            && st.parse::<usize>().is_ok_and(|n| n < MAX_SLOT_ID));
                    let got = LaneSlotMap::parse(&s, 0).is_ok();
                    assert_eq!(got, valid, "input={s:?} got={got} expected={valid}");
                }
            }
        }
    }

    #[test]
    fn effective_lane_never_lets_unauthenticated_client_escalate() {
        assert_eq!(
            AffinityLane::from_request(Lane::Unproven, Priority::Background, "user"),
            AffinityLane::Background
        );
        assert_eq!(
            AffinityLane::from_request(Lane::Unproven, Priority::Background, "hermes-agent"),
            AffinityLane::Background
        );
        assert_eq!(
            AffinityLane::from_request(Lane::Unproven, Priority::Background, "agent"),
            AffinityLane::Background
        );
        assert_eq!(
            AffinityLane::from_request(Lane::Unproven, Priority::Background, "n8n"),
            AffinityLane::N8n
        );
        assert_eq!(
            AffinityLane::from_request(Lane::User, Priority::Background, "relay"),
            AffinityLane::Background
        );
        assert_eq!(
            AffinityLane::from_request(Lane::User, Priority::User, "relay"),
            AffinityLane::User
        );
        assert_eq!(
            AffinityLane::from_request(Lane::HermesAgent, Priority::Agent, "hermes-agent"),
            AffinityLane::HermesAgent
        );
    }

    #[test]
    fn choose_slot_enforces_reserved_slot_and_busy_fallback() {
        let map = LaneSlotMap::default_map();
        let empty = BTreeMap::new();

        assert_eq!(
            choose_slot(false, &map, true, Some(2), AffinityLane::User, &empty).assigned,
            None
        );
        assert_eq!(
            choose_slot(true, &map, true, Some(1), AffinityLane::User, &empty).assigned,
            None
        );
        assert_eq!(
            choose_slot(true, &map, true, None, AffinityLane::HermesAgent, &empty).assigned,
            None
        );
        assert_eq!(
            choose_slot(true, &map, true, Some(2), AffinityLane::User, &empty).assigned,
            Some(0)
        );
        assert_eq!(
            choose_slot(true, &map, true, Some(2), AffinityLane::HermesAgent, &empty).assigned,
            Some(1)
        );
        let mut busy = BTreeMap::new();
        busy.insert(1, 1);
        assert_eq!(
            choose_slot(true, &map, true, Some(2), AffinityLane::HermesAgent, &busy).assigned,
            None
        );
        busy.insert(0, 1);
        assert_eq!(
            choose_slot(true, &map, true, Some(2), AffinityLane::User, &busy).assigned,
            None
        );
        let bad_map = LaneSlotMap::from_pairs(&[
            (AffinityLane::User, 0),
            (AffinityLane::Background, 0),
            (AffinityLane::Agent, 0),
        ]);
        assert!(bad_map.validate_no_reserved_collision().is_err());
        assert_eq!(
            choose_slot(
                true,
                &bad_map,
                true,
                Some(2),
                AffinityLane::Background,
                &empty
            )
            .assigned,
            None
        );
        assert_eq!(
            choose_slot(true, &bad_map, true, Some(2), AffinityLane::Agent, &empty).assigned,
            None
        );
    }

    #[test]
    fn apply_slot_preserves_explicit_cache_prompt_false_and_strips_all_slot_spoofs() {
        let mut body = serde_json::json!({
            "model": "m",
            "messages": [{"role": "user", "content": "hi", "slot_id": 0}],
            "cache_prompt": false,
            "extra": {"n_slot": 0, "ID_SLOT": 0}
        });
        let res = apply_slot_to_body(
            &mut body,
            true,
            SlotDecision {
                assigned: Some(1),
                reserved_user_slot: Some(0),
            },
            AffinityLane::HermesAgent,
        );
        assert_eq!(res.requested_slot, Some(1));
        assert!(res.mutated);
        assert_eq!(body.get("id_slot"), Some(&serde_json::json!(1)));
        assert_eq!(body.get("cache_prompt"), Some(&serde_json::json!(false)));
        assert!(body
            .get("messages")
            .and_then(|m| m.get(0))
            .and_then(|m| m.get("slot_id"))
            .is_none());
        assert!(body.get("extra").and_then(|e| e.get("n_slot")).is_none());
        assert!(body.get("extra").and_then(|e| e.get("ID_SLOT")).is_none());

        for raw_val in [
            serde_json::json!(0),
            serde_json::json!(1),
            serde_json::json!(2),
            serde_json::json!(-2),
            serde_json::json!(0.0),
            serde_json::json!(1.0),
            serde_json::json!(1e0),
            serde_json::json!(i64::MAX),
            serde_json::json!(u64::MAX),
            serde_json::json!(true),
            serde_json::json!("0"),
            serde_json::json!(null),
        ] {
            for key in ["id_slot", "ID_SLOT", "slot_id", "n_slot", "n_slots"] {
                let mut spoof = serde_json::json!({ "model": "m", "messages": [] });
                spoof
                    .as_object_mut()
                    .unwrap()
                    .insert(key.to_owned(), raw_val.clone());
                let res = apply_slot_to_body(
                    &mut spoof,
                    true,
                    SlotDecision {
                        assigned: None,
                        reserved_user_slot: Some(0),
                    },
                    AffinityLane::Background,
                );
                assert_eq!(res.requested_slot, None, "key={key} val={raw_val}");
                assert!(res.mutated, "key={key} val={raw_val}");
                assert!(spoof.get(key).is_none(), "key={key} val={raw_val}");
            }
        }

        // Flags OFF: never mutates body.
        let mut off_body = serde_json::json!({ "model": "m", "id_slot": 2 });
        let off_res = apply_slot_to_body(
            &mut off_body,
            false,
            SlotDecision {
                assigned: None,
                reserved_user_slot: None,
            },
            AffinityLane::Background,
        );
        assert!(!off_res.mutated);
        assert_eq!(off_res.requested_slot, Some(2));
        assert_eq!(off_body.get("id_slot"), Some(&serde_json::json!(2)));
    }

    #[test]
    fn no_persist_decision_fails_closed() {
        assert!(should_emit_no_persist(true, TaintStatus::Tainted));
        assert!(should_emit_no_persist(true, TaintStatus::Unknown));
        assert!(!should_emit_no_persist(true, TaintStatus::VerifiedClean));
        assert!(should_emit_no_persist(false, TaintStatus::Tainted));
        assert!(!should_emit_no_persist(false, TaintStatus::Unknown));
        assert!(!should_emit_no_persist(false, TaintStatus::VerifiedClean));

        let mut h = HeaderMap::new();
        assert_eq!(classify_taint(Lane::User, &h), TaintStatus::Unknown);
        h.insert(NO_PERSIST_HEADER, HeaderValue::from_static("0"));
        assert_eq!(classify_taint(Lane::User, &h), TaintStatus::Unknown);
        h.append(NO_PERSIST_HEADER, HeaderValue::from_static("true"));
        assert_eq!(classify_taint(Lane::User, &h), TaintStatus::Tainted);
        assert!(should_emit_no_persist(
            false,
            classify_taint(Lane::User, &h)
        ));
    }

    #[test]
    fn cache_stats_scanner_parses_sse_and_json_numbers_only() {
        let mut s = CacheStatsScanner::new(false);
        s.feed(br#"{"id_slot":1,"choices":[{"message":{"content":"CANARY_SECRET"}}],"timings":{"cache_n":75,"prompt_n":25,"prompt_ms":12.5,"predicted_ms":40.0},"usage":{"prompt_tokens":100}}"#);
        let st = s.finish();
        assert_eq!(st.slot_served, Some(1));
        assert_eq!(st.prompt_tokens, Some(100));
        assert_eq!(st.cache_n, Some(75));
        assert_eq!(st.prefill_ms, Some(12.5));
        assert_eq!(st.decode_ms, Some(40.0));
        assert!((st.cache_hit_ratio().unwrap() - 0.75).abs() < 1e-9);

        let mut sse = CacheStatsScanner::new(true);
        sse.feed(b"data: {\"choices\":[{\"delta\":{\"content\":\"hi\"}}]}\n\n");
        sse.feed(b"data: {\"slot_id\":0,\"timings\":{\"cache_n\":80,\"prompt_n\":20,\"prompt_ms\":5.0,\"predicted_ms\":10.0}}\n\ndata: [DONE]\n\n");
        let st2 = sse.finish();
        assert_eq!(st2.slot_served, Some(0));
        assert_eq!(st2.prompt_tokens, Some(100));
        assert_eq!(st2.cache_n, Some(80));
        assert!((st2.cache_hit_ratio().unwrap() - 0.80).abs() < 1e-9);
        assert!(!has_cache_stats_hint(
            br#"{"choices":[{"delta":{"content":"hello"}}]}"#
        ));
        assert!(has_cache_stats_hint(br#"{"timings":{"cache_n":1}}"#));
        assert!(has_cache_stats_hint(br#"{"usage":{"prompt_tokens":10}}"#));
        assert!(has_cache_stats_hint(br#"{"id_slot":0}"#));
        assert!(has_cache_stats_hint(br#"{"slot_id":1}"#));
    }

    fn nested_array(inner: &str, total_depth: usize) -> String {
        // Outer `{` is depth 1; `total_depth - 1` array levels around `inner`.
        assert!(total_depth >= 2);
        let k = total_depth - 1;
        format!(
            r#"{{"model":"m","id_slot":0,"x":{}{inner}{}}}"#,
            "[".repeat(k),
            "]".repeat(k)
        )
    }

    fn nested_object(inner: &str, total_depth: usize) -> String {
        // Outer `{` is depth 1; `total_depth - 1` nested objects around `inner`.
        assert!(total_depth >= 2);
        let k = total_depth - 1;
        let mut s = String::from(r#"{"model":"m","id_slot":0,"x":"#);
        for _ in 0..k - 1 {
            s.push_str(r#"{"a":"#);
        }
        s.push_str(&format!(r#"{{"a":{inner}}}"#));
        for _ in 0..k - 1 {
            s.push('}');
        }
        s.push('}');
        s
    }

    fn nested_mixed(inner: &str, total_depth: usize) -> String {
        assert!(total_depth >= 2);
        let k = total_depth - 1;
        let mut s = String::from(r#"{"model":"m","id_slot":0,"x":"#);
        let mut closers = Vec::with_capacity(k);
        for i in 0..k {
            if i % 2 == 0 {
                s.push('[');
                closers.push(']');
            } else {
                s.push_str(r#"{"a":"#);
                closers.push('}');
            }
        }
        s.push_str(inner);
        for c in closers.into_iter().rev() {
            s.push(c);
        }
        s.push('}');
        s
    }

    #[test]
    fn json_nesting_guard_enforces_exact_boundary_and_ignores_strings() {
        for maker in [nested_array, nested_object, nested_mixed] {
            let d127 = maker("1", 127);
            let d128 = maker("1", 128);
            let d129 = maker("1", 129);
            let d130 = maker("1", 130);
            let d10000 = maker("1", 10_000);
            assert!(json_nesting_within_limit(
                d127.as_bytes(),
                MAX_JSON_NESTING_DEPTH
            ));
            assert!(json_nesting_within_limit(
                d128.as_bytes(),
                MAX_JSON_NESTING_DEPTH
            ));
            assert!(!json_nesting_within_limit(
                d129.as_bytes(),
                MAX_JSON_NESTING_DEPTH
            ));
            assert!(!json_nesting_within_limit(
                d130.as_bytes(),
                MAX_JSON_NESTING_DEPTH
            ));
            assert!(!json_nesting_within_limit(
                d10000.as_bytes(),
                MAX_JSON_NESTING_DEPTH
            ));

            assert!(parse_json_for_slot_sanitization(d127.as_bytes()).is_ok());
            assert!(parse_json_for_slot_sanitization(d129.as_bytes()).is_err());
            assert!(parse_json_for_slot_sanitization(d130.as_bytes()).is_err());
            assert!(parse_json_for_slot_sanitization(d10000.as_bytes()).is_err());
        }

        // Braces/brackets inside JSON strings (including escaped quotes and backslashes) do not count.
        let string_with_brackets = format!(
            r#"{{"model":"m","text":"{}\\\"\\\\{}"}}"#,
            "[".repeat(300),
            "{".repeat(300)
        );
        assert!(json_nesting_within_limit(
            string_with_brackets.as_bytes(),
            MAX_JSON_NESTING_DEPTH
        ));
        assert!(parse_json_for_slot_sanitization(string_with_brackets.as_bytes()).is_ok());

        // Truncated JSON, UTF-8 BOM, huge out-of-range numbers fail closed.
        let bom = format!("\u{feff}{}", r#"{"model":"m","id_slot":0}"#);
        let bad_cases: Vec<Vec<u8>> = vec![
            br#"{"model":"m","id_slot":0"#.to_vec(),
            bom.into_bytes(),
            br#"{"model":"m","x":1e400}"#.to_vec(),
        ];
        for raw in bad_cases {
            assert!(
                sanitize_buffered_json_slot_keys(bytes::Bytes::from(raw.clone())).is_err(),
                "expected fail-closed rejection for {:?}",
                String::from_utf8_lossy(&raw)
            );
        }

        // Huge integer larger than u64::MAX is parsed as f64 by serde_json and still stripped.
        let huge_int = bytes::Bytes::from_static(
            br#"{"model":"m","id_slot":99999999999999999999999999999999}"#,
        );
        let huge_sanitized = sanitize_buffered_json_slot_keys(huge_int).unwrap();
        assert!(
            !String::from_utf8_lossy(&huge_sanitized)
                .to_ascii_lowercase()
                .contains("id_slot"),
            "huge_int id_slot must be stripped"
        );

        // Whitespace-only passes through unchanged.
        let ws = bytes::Bytes::from_static(b"  \n\t ");
        assert_eq!(sanitize_buffered_json_slot_keys(ws.clone()).unwrap(), ws);

        // Duplicates, case variants, unicode-escaped keys, floats, huge valid ints, string values.
        let tricky = bytes::Bytes::from_static(
            br#"{"id_slot":0,"id_slot":1,"ID_SLOT":2,"id\u005fslot":3,"\u0069d_slot":4,"slot_id":0,"Slot\u005fId":1,"n_slot":2,"N_SLOTS":3,"f":0.0,"big_u":18446744073709551615,"big_i":9223372036854775807,"msg":"keep \"id_slot\":0"}"#,
        );
        let sanitized = sanitize_buffered_json_slot_keys(tricky).unwrap();
        let text = String::from_utf8(sanitized.to_vec()).unwrap();
        let parsed: serde_json::Value = serde_json::from_str(&text).unwrap();
        let obj = parsed.as_object().unwrap();
        for key in ["id_slot", "slot_id", "n_slot", "n_slots"] {
            assert!(
                !obj.keys().any(|k| k.eq_ignore_ascii_case(key)),
                "key {key} survived in {text}"
            );
        }
        assert_eq!(
            parsed.get("msg"),
            Some(&serde_json::json!(r#"keep "id_slot":0"#))
        );
        assert_eq!(parsed.get("f"), Some(&serde_json::json!(0.0)));
        assert_eq!(
            parsed.get("big_u"),
            Some(&serde_json::json!(18446744073709551615u64))
        );
        assert_eq!(
            parsed.get("big_i"),
            Some(&serde_json::json!(9223372036854775807i64))
        );
    }

    #[test]
    fn json_nesting_guard_escape_then_deep_and_flat_siblings() {
        // LOW-1 (kills R3M05 and R3M07): a string ending with an escaped backslash must clear
        // `escaped` so the following depth-130 array triggers DepthLimitExceeded (not InvalidJson).
        let escaped_then_deep =
            format!(r#"{{"a":"\\","x":{}{}}}"#, "[".repeat(130), "]".repeat(130));
        assert!(!json_nesting_within_limit(
            escaped_then_deep.as_bytes(),
            MAX_JSON_NESTING_DEPTH
        ));
        assert_eq!(
            parse_json_for_slot_sanitization(escaped_then_deep.as_bytes()),
            Err(SlotSanitizeError::DepthLimitExceeded)
        );

        // LOW-1 (kills R3M06): a flat array of 200 sibling objects has max depth 2 and must pass.
        let flat_siblings = format!("[{}]", vec![r#"{"a":1}"#; 200].join(","));
        assert!(json_nesting_within_limit(
            flat_siblings.as_bytes(),
            MAX_JSON_NESTING_DEPTH
        ));
        assert!(parse_json_for_slot_sanitization(flat_siblings.as_bytes()).is_ok());
    }
}
