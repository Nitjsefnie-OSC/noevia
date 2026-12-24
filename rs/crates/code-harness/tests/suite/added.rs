//! What this port writes into a question that Node never did (noevia#4607), so that the recordings
//! made from Node stay as they are and everything else in them is still compared byte for byte.
//!
//! - A question of the coding agent has `changes` and `changesTotal`.
//! - The review card (`review_change`) has `filesCut`, when code-harness's review gate made it; the
//!   pipeline's own card has not.
use js_json::JValue;

/// `v` without those fields, wherever a question is in it. A question of the agent that lacks one
/// of them is a failure of its own.
pub fn without_added(v: &JValue) -> JValue {
    match v {
        JValue::Arr(items) => JValue::Arr(items.iter().map(without_added).collect()),
        JValue::Obj(items) => {
            let has = |k: &str| items.iter().any(|(key, _)| key == k);
            let question = ["taskId", "action", "arguments", "diff"]
                .iter()
                .all(|k| has(k));
            let kind = v.get("kind").as_str();
            if question && !matches!(kind, Some("review" | "plan")) {
                assert!(has("changes") && has("changesTotal"), "{v:?}");
            }
            let added: &[&str] = match kind {
                _ if !question => &[],
                Some("review") => &["filesCut"],
                Some("plan") => &[],
                _ => &["changes", "changesTotal"],
            };
            JValue::Obj(
                items
                    .iter()
                    .filter(|(k, _)| !added.contains(&k.as_str()))
                    .map(|(k, x)| (k.clone(), without_added(x)))
                    .collect(),
            )
        }
        other => other.clone(),
    }
}
