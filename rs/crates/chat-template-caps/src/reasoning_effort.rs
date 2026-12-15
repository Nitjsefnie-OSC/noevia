//! Per-model `reasoning_effort` capability parsing and nearest-level mapping.
//!
//! Shared between `noevia-server::gateway_chat` (for `chat_template_kwargs.reasoning_effort`)
//! and `noevia-inference-gate` (for top-level OpenAI `reasoning_effort`).

use serde_json::{Map, Value};
use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Response header reporting the effective `reasoning_effort` applied (or `"dropped"`).
pub const EFFORT_HEADER: &str = "x-noevia-reasoning-effort";

/// Ordered reasoning-effort ladder from lowest to highest.
pub const LADDER: &[&str] = &["none", "minimal", "low", "medium", "high", "xhigh", "max"];

/// Index of `"high"` in [`LADDER`].
const HIGH_IDX: usize = 4;

/// Default TTL for cached `/props?model=` capability lookups.
pub const CACHE_TTL: Duration = Duration::from_secs(600);

/// Bounded prefix of an upstream 400 body scanned for `"supported levels: ..."`.
pub const MAX_ERROR_SNIFF: usize = 4096;

/// Parsed `chat_template_caps` reasoning-effort metadata for one model.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EffortCaps {
    pub supports_reasoning_effort: bool,
    pub levels: Vec<String>,
    pub rejected: Vec<String>,
}

impl EffortCaps {
    /// Parse `chat_template_caps` from a llama-server `GET /props?model=<id>` JSON body.
    pub fn from_props_json(v: &Value) -> Option<Self> {
        let caps = v.get("chat_template_caps")?.as_object()?;
        let supports = caps
            .get("supports_reasoning_effort")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let levels = str_array(caps.get("reasoning_effort_levels"));
        let rejected = str_array(caps.get("reasoning_effort_rejected"));
        Some(Self {
            supports_reasoning_effort: supports,
            levels,
            rejected,
        })
    }

    /// Fallback parser when `/props` could not be read: extracts `supported levels: a, b, c`
    /// from an upstream HTTP 400 error body and marks `rejected_level` as rejected.
    pub fn from_supported_levels_error(body: &[u8], rejected_level: &str) -> Option<Self> {
        let text = String::from_utf8_lossy(body);
        let msg = serde_json::from_slice::<Value>(body)
            .ok()
            .and_then(|v| {
                v.get("error")
                    .and_then(|e| e.get("message"))
                    .and_then(Value::as_str)
                    .map(str::to_owned)
            })
            .unwrap_or_else(|| text.into_owned());

        let lower = msg.to_ascii_lowercase();
        let needle = "supported levels:";
        let pos = lower.find(needle)?;
        let rest = msg.get(pos + needle.len()..)?.trim();
        let line = rest
            .lines()
            .next()
            .unwrap_or(rest)
            .trim_end_matches(['.', '"', '}', ']', ' ']);
        let mut levels = Vec::new();
        for part in line.split(',') {
            let lvl = part
                .trim()
                .trim_matches(['"', '\'', '`'])
                .to_ascii_lowercase();
            if LADDER.contains(&lvl.as_str()) && !levels.contains(&lvl) {
                levels.push(lvl);
            }
        }
        let rej = rejected_level.trim().to_ascii_lowercase();
        let rejected = if rej.is_empty() { vec![] } else { vec![rej] };
        Some(Self {
            supports_reasoning_effort: !levels.is_empty(),
            levels,
            rejected,
        })
    }
}

fn str_array(v: Option<&Value>) -> Vec<String> {
    v.and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(|s| s.trim().to_ascii_lowercase())
                .filter(|s| !s.is_empty())
                .collect()
        })
        .unwrap_or_default()
}

fn ladder_index(level: &str) -> Option<usize> {
    LADDER.iter().position(|&l| l == level)
}

/// Outcome of mapping a requested `reasoning_effort` against a model's [`EffortCaps`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MappedEffort {
    /// Keep the requested level unchanged.
    Keep(String),
    /// Remap to a different level supported by the model (or clamped to `<= high`).
    Remapped(String),
    /// Remove the `reasoning_effort` key (leaving `enable_thinking` and other fields intact).
    Drop,
}

impl MappedEffort {
    pub fn header_value(&self) -> &str {
        match self {
            Self::Keep(s) | Self::Remapped(s) => s.as_str(),
            Self::Drop => "dropped",
        }
    }

    pub fn applied_str(&self) -> Option<&str> {
        match self {
            Self::Keep(s) | Self::Remapped(s) => Some(s.as_str()),
            Self::Drop => None,
        }
    }

    pub fn was_changed(&self) -> bool {
        !matches!(self, Self::Keep(_))
    }
}

/// Map `requested` onto `caps` using [`LADDER`]:
/// - If `!caps.supports_reasoning_effort` or `caps.levels` is empty -> `Drop`.
/// - `"none"` is preserved when not rejected (engine turns thinking off), else `Drop`.
/// - If `requested` is not in `caps.rejected` -> keep `requested` (preserving aliases like `high -> xhigh`).
/// - If `requested` is in `caps.rejected` -> nearest level in `caps.levels` by ladder distance,
///   rounding **down** (lower index) on a tie.
/// - Unless `allow_above_high` is true, clamp any result above `"high"` to at most `"high"`.
pub fn map_effort(requested: &str, caps: &EffortCaps, allow_above_high: bool) -> MappedEffort {
    let req = requested.trim().to_ascii_lowercase();
    if req.is_empty() || !caps.supports_reasoning_effort || caps.levels.is_empty() {
        return MappedEffort::Drop;
    }

    let is_rejected = |lvl: &str| caps.rejected.iter().any(|r| r == lvl);

    if req == "none" {
        return if !is_rejected("none") {
            MappedEffort::Keep("none".to_owned())
        } else {
            MappedEffort::Drop
        };
    }

    let mut chosen = if !is_rejected(&req) && ladder_index(&req).is_some() {
        req.clone()
    } else {
        match nearest_level(&req, &caps.levels, &caps.rejected, None) {
            Some(lvl) => lvl,
            None => return MappedEffort::Drop,
        }
    };

    if !allow_above_high {
        if let Some(idx) = ladder_index(&chosen) {
            if idx > HIGH_IDX {
                if !is_rejected("high") {
                    chosen = "high".to_owned();
                } else if let Some(clamped) =
                    nearest_level("high", &caps.levels, &caps.rejected, Some(HIGH_IDX))
                {
                    chosen = clamped;
                } else {
                    return MappedEffort::Drop;
                }
            }
        }
    }

    if chosen == req {
        MappedEffort::Keep(chosen)
    } else {
        MappedEffort::Remapped(chosen)
    }
}

/// Pick the entry in `levels` (not in `rejected`, and `<= max_idx` if bounded) with minimum
/// ladder distance to `target`. On a tie, pick the lower ladder index.
fn nearest_level(
    target: &str,
    levels: &[String],
    rejected: &[String],
    max_idx: Option<usize>,
) -> Option<String> {
    let target_idx = ladder_index(target)?;
    let mut best: Option<(usize, usize, &str)> = None;
    for lvl in levels {
        if rejected.iter().any(|r| r == lvl) {
            continue;
        }
        let Some(idx) = ladder_index(lvl) else {
            continue;
        };
        if max_idx.is_some_and(|cap| idx > cap) {
            continue;
        }
        let dist = idx.abs_diff(target_idx);
        let better = match best {
            None => true,
            Some((best_dist, best_idx, _)) => {
                dist < best_dist || (dist == best_dist && idx < best_idx)
            }
        };
        if better {
            best = Some((dist, idx, lvl.as_str()));
        }
    }
    best.map(|(_, _, s)| s.to_owned())
}

/// Result of rewriting a JSON request body's effort field.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RewriteResult {
    pub requested: String,
    pub mapped: MappedEffort,
}

/// Rewrite ONLY `chat_template_kwargs.reasoning_effort` in `body`, preserving `enable_thinking`
/// and every other key. Removes `chat_template_kwargs` only if it becomes completely empty.
pub fn rewrite_chat_template_kwargs_effort(
    body: &mut Value,
    caps: &EffortCaps,
    allow_above_high: bool,
) -> Option<RewriteResult> {
    let root = body.as_object_mut()?;
    let kwargs = root.get_mut("chat_template_kwargs")?.as_object_mut()?;
    let requested = kwargs.get("reasoning_effort")?.as_str()?.to_owned();
    let mapped = map_effort(&requested, caps, allow_above_high);
    match &mapped {
        MappedEffort::Keep(_) => {}
        MappedEffort::Remapped(new_lvl) => {
            kwargs.insert(
                "reasoning_effort".to_owned(),
                Value::String(new_lvl.clone()),
            );
        }
        MappedEffort::Drop => {
            kwargs.remove("reasoning_effort");
        }
    }
    if kwargs.is_empty() {
        root.remove("chat_template_kwargs");
    }
    Some(RewriteResult { requested, mapped })
}

/// Rewrite ONLY top-level `reasoning_effort` in `body`, leaving `chat_template_kwargs` untouched.
pub fn rewrite_top_level_effort(
    body: &mut Value,
    caps: &EffortCaps,
    allow_above_high: bool,
) -> Option<RewriteResult> {
    let root = body.as_object_mut()?;
    let requested = root.get("reasoning_effort")?.as_str()?.to_owned();
    let mapped = map_effort(&requested, caps, allow_above_high);
    match &mapped {
        MappedEffort::Keep(_) => {}
        MappedEffort::Remapped(new_lvl) => {
            root.insert(
                "reasoning_effort".to_owned(),
                Value::String(new_lvl.clone()),
            );
        }
        MappedEffort::Drop => {
            root.remove("reasoning_effort");
        }
    }
    Some(RewriteResult { requested, mapped })
}

/// Clamp a caller-supplied `reasoning_effort` value when `/props` is not available yet:
/// if `!allow_above_high` and the value is above `"high"` (`"xhigh"` or `"max"`), clamp to `"high"`.
pub fn clamp_without_caps(requested: &str, allow_above_high: bool) -> MappedEffort {
    let req = requested.trim().to_ascii_lowercase();
    if !allow_above_high {
        if let Some(idx) = ladder_index(&req) {
            if idx > HIGH_IDX {
                return MappedEffort::Remapped("high".to_owned());
            }
        }
    }
    MappedEffort::Keep(req)
}

/// Thread-safe per-model TTL cache for [`EffortCaps`].
#[derive(Debug, Default)]
pub struct EffortCapsCache {
    entries: Mutex<HashMap<String, (Instant, EffortCaps)>>,
}

impl EffortCapsCache {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn get(&self, model: &str) -> Option<EffortCaps> {
        let map = self.entries.lock().ok()?;
        let (at, caps) = map.get(model)?;
        if at.elapsed() < CACHE_TTL {
            Some(caps.clone())
        } else {
            None
        }
    }

    pub fn insert(&self, model: impl Into<String>, caps: EffortCaps) {
        if let Ok(mut map) = self.entries.lock() {
            map.insert(model.into(), (Instant::now(), caps));
        }
    }

    pub fn invalidate(&self, model: &str) {
        if let Ok(mut map) = self.entries.lock() {
            map.remove(model);
        }
    }

    pub fn clear(&self) {
        if let Ok(mut map) = self.entries.lock() {
            map.clear();
        }
    }
}

/// Helper to read `chat_template_kwargs.reasoning_effort` from a JSON object if present.
pub fn extract_kwargs_effort(obj: &Map<String, Value>) -> Option<String> {
    obj.get("chat_template_kwargs")
        .and_then(Value::as_object)
        .and_then(|k| k.get("reasoning_effort"))
        .and_then(Value::as_str)
        .map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn caps(levels: &[&str], rejected: &[&str]) -> EffortCaps {
        EffortCaps {
            supports_reasoning_effort: !levels.is_empty(),
            levels: levels.iter().map(|s| (*s).to_owned()).collect(),
            rejected: rejected.iter().map(|s| (*s).to_owned()).collect(),
        }
    }

    #[test]
    fn medium_maps_to_low_on_tie_for_low_high_xhigh() {
        let c = caps(
            &["low", "high", "xhigh"],
            &["none", "minimal", "medium", "max"],
        );
        assert_eq!(
            map_effort("medium", &c, false),
            MappedEffort::Remapped("low".into())
        );
    }

    #[test]
    fn high_passes_through_when_not_rejected_as_alias() {
        let c = caps(&["low", "medium", "xhigh"], &["minimal", "max"]);
        assert_eq!(
            map_effort("high", &c, false),
            MappedEffort::Keep("high".into())
        );
    }

    #[test]
    fn xhigh_clamps_to_high_without_grant_and_passes_with_grant() {
        let c = caps(&["low", "medium", "xhigh"], &["minimal", "max"]);
        assert_eq!(
            map_effort("xhigh", &c, false),
            MappedEffort::Remapped("high".into())
        );
        assert_eq!(
            map_effort("xhigh", &c, true),
            MappedEffort::Keep("xhigh".into())
        );

        let c2 = caps(&["low", "medium", "high"], &["xhigh", "max"]);
        assert_eq!(
            map_effort("xhigh", &c2, false),
            MappedEffort::Remapped("high".into())
        );
        assert_eq!(
            map_effort("xhigh", &c2, true),
            MappedEffort::Remapped("high".into())
        );
    }

    #[test]
    fn empty_levels_drops_effort_and_keeps_enable_thinking() {
        let c = EffortCaps {
            supports_reasoning_effort: false,
            levels: vec![],
            rejected: vec![],
        };
        let mut body = json!({
            "model": "m",
            "chat_template_kwargs": {
                "enable_thinking": false,
                "reasoning_effort": "medium"
            }
        });
        let res = rewrite_chat_template_kwargs_effort(&mut body, &c, false).unwrap();
        assert_eq!(res.mapped, MappedEffort::Drop);
        assert_eq!(
            body["chat_template_kwargs"],
            json!({"enable_thinking": false})
        );
    }

    #[test]
    fn none_preserved_when_not_rejected_and_dropped_when_rejected() {
        let c_ok = caps(&["low", "medium", "high"], &["minimal"]);
        assert_eq!(
            map_effort("none", &c_ok, false),
            MappedEffort::Keep("none".into())
        );

        let c_rej = caps(&["low", "high", "xhigh"], &["none", "minimal", "medium"]);
        assert_eq!(map_effort("none", &c_rej, false), MappedEffort::Drop);
    }

    #[test]
    fn parses_props_json_and_400_supported_levels_error() {
        let props = json!({
            "chat_template_caps": {
                "supports_reasoning_effort": true,
                "reasoning_effort_levels": ["low", "medium", "xhigh"],
                "reasoning_effort_rejected": ["minimal", "max"]
            }
        });
        let c = EffortCaps::from_props_json(&props).unwrap();
        assert!(c.supports_reasoning_effort);
        assert_eq!(c.levels, vec!["low", "medium", "xhigh"]);
        assert_eq!(c.rejected, vec!["minimal", "max"]);

        let err_400 = br#"{"error":{"code":400,"message":"reasoning_effort \"medium\" is not supported by the chat template, supported levels: low, high, xhigh","type":"invalid_request_error"}}"#;
        let c2 = EffortCaps::from_supported_levels_error(err_400, "medium").unwrap();
        assert_eq!(c2.levels, vec!["low", "high", "xhigh"]);
        assert_eq!(c2.rejected, vec!["medium"]);
        assert_eq!(
            map_effort("medium", &c2, false),
            MappedEffort::Remapped("low".into())
        );
    }

    #[test]
    fn rewrite_top_level_effort_preserves_chat_template_kwargs() {
        let c = caps(&["low", "high", "xhigh"], &["medium"]);
        let mut body = json!({
            "model": "m",
            "reasoning_effort": "medium",
            "chat_template_kwargs": {"enable_thinking": false}
        });
        let res = rewrite_top_level_effort(&mut body, &c, false).unwrap();
        assert_eq!(res.mapped, MappedEffort::Remapped("low".into()));
        assert_eq!(body["reasoning_effort"], "low");
        assert_eq!(
            body["chat_template_kwargs"],
            json!({"enable_thinking": false})
        );
    }
}
