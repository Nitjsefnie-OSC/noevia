//! What this port writes into a question that Node never did (noevia#4607), so that the recordings
//! made from Node stay as they are and everything else in them is still compared byte for byte.
//!
//! - A question of the coding agent has `changes` and `changesTotal`.
//! - The review card (`review_change`) has `filesCut`, when code-harness's review gate made it; the
//!   pipeline's own card has not.
//! - A finished change's reason says nothing about whose verdict it is (noevia#4702); Node's sentence
//!   is put back in front here.
//! - The row that starts a job, or fails one that never started, has the whole `request` (noevia#4703).
//! - The view of a failed task has a `failure`, and its `error` may be another sentence than Node's.
//! - A failed job's row has a `cause` where its error names the wrong one (noevia#4701).
use js_json::JValue;

const ROW: &[&str] = &["request", "cause"];

const NODES: &str = "The Planner\u{2019}s verdict is advice. ";
const OURS: &str =
    "Accepting records this reviewed head as accepted; nothing is merged automatically.";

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
            // A task's view: one that ended before its first checkpoint had no title in Node.
            let untitled = ["identityHash", "capabilities", "assistantOutput"]
                .iter()
                .all(|k| has(k))
                && v.get("branch") == &JValue::Null;
            // A journal row that starts or fails a job, and in it its data.
            let row =
                matches!(v.get("type").as_str(), Some("job.started" | "job.failed")) && has("seq");
            if question && !matches!(kind, Some("review" | "plan")) {
                assert!(has("changes") && has("changesTotal"), "{v:?}");
            }
            let added: &[&str] = match kind {
                _ if !question => &[],
                Some("review") => &["filesCut"],
                Some("plan") => &[],
                _ => &["changes", "changesTotal"],
            };
            // The one failure whose view the recordings have.
            let paused = v.get("failure").get("id").as_str() == Some("models_changing");
            let failed = has("identityHash") && has("failure");
            JValue::Obj(
                items
                    .iter()
                    .filter(|(k, _)| !(added.contains(&k.as_str()) || failed && k == "failure"))
                    .map(|(k, x)| match (k.as_str(), x.as_str()) {
                        ("error", Some(_)) if failed && paused => (
                            k.clone(),
                            JValue::Str(code_harness::executor::INFERENCE_PAUSED.into()),
                        ),
                        ("reason", Some(OURS)) if question => {
                            (k.clone(), JValue::Str(format!("{NODES}{OURS}")))
                        }
                        ("task", _) if untitled => (k.clone(), JValue::Null),
                        ("data", _) if row => match x {
                            JValue::Obj(data) => (
                                k.clone(),
                                JValue::Obj(
                                    data.iter()
                                        .filter(|(k, _)| !ROW.contains(&k.as_str()))
                                        .cloned()
                                        .collect(),
                                ),
                            ),
                            _ => (k.clone(), x.clone()),
                        },
                        _ => (k.clone(), without_added(x)),
                    })
                    .collect(),
            )
        }
        other => other.clone(),
    }
}
