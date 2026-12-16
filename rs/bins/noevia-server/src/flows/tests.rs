//! The service with a fake engine: what a model step sends and how a run is kept.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

use super::*;
use crate::agents_runner::{Service as Agents, Timing};
use crate::flows_routes::{handle, Target};
use axum::http::Method as Verb;
use server_workflows::definition::Definition;
use server_workflows::store::Run;

struct Fake {
    loaded: bool,
    reply: Value,
    seen: Arc<Mutex<Vec<Value>>>,
}

/// A reply of this text never arrives.
const HANG: &str = "hang";

impl Engine for Fake {
    fn models(&self) -> crate::agents_runner::BoxFut<'_, Option<Vec<Value>>> {
        let status = if self.loaded { "loaded" } else { "unloaded" };
        Box::pin(async move {
            Some(vec![
                json!({"id": "local-model", "status": {"value": status}}),
            ])
        })
    }
    fn complete(
        &self,
        body: Value,
        _timeout: Duration,
    ) -> crate::agents_runner::BoxFut<'_, Result<Value, ()>> {
        self.seen.lock().unwrap().push(body);
        let reply = self.reply.clone();
        Box::pin(async move {
            if reply == HANG {
                std::future::pending::<()>().await;
            }
            Ok(reply)
        })
    }
}

/// The agents service with no quiet window, so only a request in flight counts as busy.
fn agents(dir: &std::path::Path) -> Arc<Agents> {
    Agents::new(
        Arc::new(server_agents::Store::open(dir).unwrap()),
        None,
        Timing {
            quiet: Duration::ZERO,
            poll: Duration::from_millis(10),
            poll_max: Duration::from_millis(20),
            no_model_notice: Duration::from_secs(5),
            no_model_max: Duration::from_secs(10),
            max_wait: Duration::from_secs(10),
        },
        Arc::new(|| 0),
        None,
    )
}

fn service_with(
    dir: &std::path::Path,
    loaded: bool,
    reply: Value,
    agents: Option<Arc<Agents>>,
) -> (Arc<Service>, Arc<Mutex<Vec<Value>>>) {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let engine = Fake {
        loaded,
        reply,
        seen: Arc::clone(&seen),
    };
    let svc = Service::new(
        Arc::new(Store::open(dir).unwrap()),
        dir,
        Some(Arc::new(engine)),
        Egress::new(false).unwrap(),
        agents,
    );
    (svc, seen)
}

fn service(
    dir: &std::path::Path,
    loaded: bool,
    reply: Value,
) -> (Arc<Service>, Arc<Mutex<Vec<Value>>>) {
    service_with(dir, loaded, reply, Some(agents(dir)))
}

async fn sent(seen: &Mutex<Vec<Value>>, count: usize) {
    for _ in 0..500 {
        if seen.lock().unwrap().len() >= count {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("the model was not asked {count} times");
}

fn begin(svc: &Arc<Service>, workflow: Workflow) -> String {
    svc.start("u1", workflow, "manual", &HashMap::new(), None)
        .unwrap()
}

fn add(svc: &Service, steps: &str) -> Workflow {
    let definition: Definition = serde_json::from_str(&format!(
        r#"{{"name":"T","inputs":[{{"name":"q","default":"hi"}}],"steps":{steps}}}"#
    ))
    .unwrap();
    let id = svc.store.create("u1", &definition, None, 1).unwrap();
    svc.store.get("u1", &id).unwrap().unwrap()
}

async fn finished(svc: &Service, id: &str) -> Run {
    for _ in 0..500 {
        let (run, _) = svc.store.run("u1", id).unwrap().unwrap();
        if run.state != "queued" && run.state != "running" {
            return run;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("run did not finish");
}

const ASK: &str = r#"[{"id":"ask","name":"Ask","kind":"model","system":"Be brief.","prompt":"{{input.q}}","maxTokens":50}]"#;

#[tokio::test]
async fn a_model_step_uses_the_loaded_model_with_thinking_off() {
    let dir = tempfile::tempdir().unwrap();
    let reply = json!({"choices":[{"message":{"content":" Hello. "}}]});
    let (svc, seen) = service(dir.path(), true, reply);
    let workflow = add(&svc, ASK);
    let id = svc
        .start("u1", workflow, "manual", &HashMap::new(), None)
        .unwrap();
    let run = finished(&svc, &id).await;
    assert_eq!(
        (run.state.as_str(), run.output.as_deref()),
        ("succeeded", Some("Hello."))
    );
    let body = seen.lock().unwrap()[0].clone();
    assert_eq!(body["model"], "local-model");
    assert_eq!(body["max_tokens"], 50);
    assert_eq!(body["chat_template_kwargs"]["enable_thinking"], false);
    assert_eq!(
        body["messages"],
        json!([{"role":"system","content":"Be brief."},{"role":"user","content":"hi"}])
    );
    assert!(!svc.cancel("u1", &id), "a finished run cannot be cancelled");
}

#[tokio::test]
async fn without_a_loaded_model_nothing_is_sent_and_the_run_says_why() {
    let dir = tempfile::tempdir().unwrap();
    let (svc, seen) = service(dir.path(), false, json!({}));
    let workflow = add(&svc, ASK);
    let id = svc
        .start("u1", workflow, "manual", &HashMap::new(), None)
        .unwrap();
    let run = finished(&svc, &id).await;
    assert_eq!(run.state, "failed");
    assert!(run.error.unwrap().starts_with("Ask: No model is loaded"));
    assert!(seen.lock().unwrap().is_empty());
}

#[tokio::test]
async fn the_status_check_runs_without_any_model_call() {
    let dir = tempfile::tempdir().unwrap();
    let (svc, seen) = service(dir.path(), true, json!({}));
    let workflow = add(
        &svc,
        r#"[{"id":"s","name":"Status","kind":"system_check"}]"#,
    );
    let id = svc
        .start("u1", workflow, "manual", &HashMap::new(), None)
        .unwrap();
    let run = finished(&svc, &id).await;
    assert_eq!(
        run.output.as_deref(),
        Some("All good\nOK    Noevia web app\nOK    Local model engine (1 models, loaded: local-model)")
    );
    assert!(seen.lock().unwrap().is_empty());
}

#[tokio::test]
async fn cancelling_a_workflow_stops_the_run_it_has_going() {
    let dir = tempfile::tempdir().unwrap();
    let (svc, seen) = service(dir.path(), true, json!(HANG));
    let workflow = add(&svc, ASK);
    let workflow_id = workflow.id.clone();
    let id = svc
        .start("u1", workflow, "manual", &HashMap::new(), None)
        .unwrap();
    for _ in 0..500 {
        if !seen.lock().unwrap().is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    svc.cancel_workflow("u2", &workflow_id);
    assert_eq!(
        svc.store.run("u1", &id).unwrap().unwrap().0.state,
        "running"
    );
    svc.cancel_workflow("u1", &workflow_id);
    assert_eq!(finished(&svc, &id).await.state, "cancelled");
}

#[tokio::test]
async fn a_second_front_leaves_the_first_ones_run_alone_until_it_is_gone() {
    let dir = tempfile::tempdir().unwrap();
    let (old, seen) = service(dir.path(), true, json!(HANG));
    assert!(old.leads());
    let workflow = add(&old, ASK);
    let id = begin(&old, workflow.clone());
    sent(&seen, 1).await;

    let (new, _) = service(dir.path(), true, json!({}));
    assert!(!new.leads());
    assert_eq!(
        new.start("u1", workflow.clone(), "manual", &HashMap::new(), None),
        Err(Refusal::Starting)
    );
    assert!(new.runs_elsewhere("u1", &workflow.id));
    let delete = handle(
        &new,
        "u1",
        &Verb::DELETE,
        Target::One(&workflow.id),
        &HashMap::new(),
        b"",
    );
    assert_eq!(delete.status(), 503);
    assert_eq!(
        new.store.run("u1", &id).unwrap().unwrap().0.state,
        "running"
    );

    // The old front stops, leaving a run it never finished.
    old.cancel("u1", &id);
    finished(&old, &id).await;
    let left = old
        .store
        .create_run("u1", &workflow.id, "manual", "{}", 2)
        .unwrap()
        .unwrap();
    for _ in 0..500 {
        if Arc::strong_count(&old) == 1 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    drop(old);
    assert!(new.leads());
    assert_eq!(
        new.store.run("u1", &left).unwrap().unwrap().0.state,
        "interrupted"
    );
}

#[tokio::test]
async fn deleting_a_workflow_in_mid_run_stops_the_run() {
    let dir = tempfile::tempdir().unwrap();
    let (svc, seen) = service(dir.path(), true, json!(HANG));
    let workflow = add(&svc, ASK);
    begin(&svc, workflow.clone());
    sent(&seen, 1).await;
    let delete = handle(
        &svc,
        "u1",
        &Verb::DELETE,
        Target::One(&workflow.id),
        &HashMap::new(),
        b"",
    );
    assert_eq!(delete.status(), 200);
    for _ in 0..500 {
        if svc.cancels().is_empty() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("the run went on");
}

#[tokio::test]
async fn model_calls_go_one_at_a_time_and_give_way_to_a_chat() {
    let dir = tempfile::tempdir().unwrap();
    let agents = agents(dir.path());
    let (svc, seen) = service_with(dir.path(), true, json!(HANG), Some(Arc::clone(&agents)));

    let chat = agents.interactive_guard();
    let first = begin(&svc, add(&svc, ASK));
    let second = begin(&svc, add(&svc, ASK));
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(
        seen.lock().unwrap().is_empty(),
        "asked while a chat was going"
    );

    drop(chat);
    sent(&seen, 1).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(seen.lock().unwrap().len(), 1, "two calls at once");

    // A chat arrives mid-answer: the call is dropped, then asked again.
    let chat = agents.interactive_guard();
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(seen.lock().unwrap().len(), 1);
    drop(chat);
    sent(&seen, 2).await;
    svc.cancel("u1", &first);
    svc.cancel("u1", &second);
}

#[tokio::test]
async fn an_over_long_prompt_is_never_sent() {
    let dir = tempfile::tempdir().unwrap();
    let (svc, seen) = service(dir.path(), true, json!({}));
    let workflow = add(
        &svc,
        r#"[{"id":"ask","name":"Ask","kind":"model","system":"{{input.q}}","prompt":"{{input.q}}{{input.q}}"}]"#,
    );
    let given = HashMap::from([("q".to_string(), "a".repeat(6000))]);
    let id = svc.start("u1", workflow, "manual", &given, None).unwrap();
    let run = finished(&svc, &id).await;
    assert!(run.error.unwrap().contains("over 16000 characters"));
    assert!(seen.lock().unwrap().is_empty());
}

#[tokio::test]
async fn without_agents_a_model_step_says_so() {
    let dir = tempfile::tempdir().unwrap();
    let (svc, seen) = service_with(dir.path(), true, json!({}), None);
    let id = begin(&svc, add(&svc, ASK));
    let run = finished(&svc, &id).await;
    assert!(run.error.unwrap().contains("need agents"));
    assert!(seen.lock().unwrap().is_empty());
}

#[test]
fn empty_and_cut_off_answers_are_explained() {
    let cut = json!({"choices":[{"message":{"content":""},"finish_reason":"length"}]});
    assert!(answer_text(&cut)
        .unwrap_err()
        .message
        .contains("more tokens"));
    assert!(answer_text(&json!({})).unwrap_err().retryable);
}

#[test]
fn today_follows_the_persons_zone() {
    let just_after_midnight_utc = 1_797_383_100_000; // 2026-12-16T01:05Z
    assert_eq!(
        today(just_after_midnight_utc, None),
        "Wednesday, December 16, 2026"
    );
    assert_eq!(
        today(just_after_midnight_utc, Some("America/New_York")),
        "Tuesday, December 15, 2026"
    );
}
