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
use server_workflows::request::Refusal as Unable;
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
        let asked = {
            let mut seen = self.seen.lock().unwrap();
            seen.push(body);
            seen.len()
        };
        // A list of replies is given out in turn, the last one for good.
        let reply = match &self.reply {
            Value::Array(all) => all[(asked - 1).min(all.len() - 1)].clone(),
            one => one.clone(),
        };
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
        // Only u1 is an active administrator.
        Arc::new(|user: &str| user == "u1"),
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

const NOTE: &str = r#"[{"id":"s","name":"Status","kind":"system_check"}]"#;

/// 2026-12-16T01:05Z
const NOW: i64 = 1_797_383_100_000;

fn scheduled(svc: &Service, user: &str, next: i64) -> Workflow {
    let definition: Definition =
        serde_json::from_str(&format!(r#"{{"name":"T","steps":{NOTE}}}"#)).unwrap();
    let id = svc.store.create(user, &definition, None, 1).unwrap();
    assert!(svc
        .store
        .set_schedule(user, &id, Some(("0 * * * *", "UTC", next)), 1)
        .unwrap());
    svc.store.get(user, &id).unwrap().unwrap()
}

fn runs_of(svc: &Service, user: &str, id: &str) -> Vec<Run> {
    svc.store.runs(user, Some(id), 10).unwrap()
}

fn next_of(svc: &Service, user: &str, id: &str) -> i64 {
    let workflow = svc.store.get(user, id).unwrap().unwrap();
    workflow.schedule.unwrap().next_run_at.unwrap()
}

#[tokio::test]
async fn a_due_schedule_runs_once_and_moves_on() {
    let dir = tempfile::tempdir().unwrap();
    let (svc, _) = service(dir.path(), true, json!({}));
    let workflow = scheduled(&svc, "u1", NOW - 1000);
    svc.tick(NOW);
    svc.tick(NOW);
    let runs = runs_of(&svc, "u1", &workflow.id);
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0].trigger, "schedule");
    assert_eq!(finished(&svc, &runs[0].id).await.state, "succeeded");
    // 02:00Z, the next full hour.
    assert_eq!(next_of(&svc, "u1", &workflow.id), 1_797_386_400_000);
}

#[tokio::test]
async fn missed_switched_off_and_not_allowed_schedules_do_not_run() {
    let dir = tempfile::tempdir().unwrap();
    let (svc, _) = service(dir.path(), true, json!({}));
    let missed = scheduled(&svc, "u1", NOW - LATE_MS - 1000);
    let off = scheduled(&svc, "u1", NOW - 1000);
    assert!(svc.store.set_enabled("u1", &off.id, false, 1).unwrap());
    let demoted = scheduled(&svc, "u2", NOW - 1000);
    let later = scheduled(&svc, "u1", NOW + 60_000);
    svc.tick(NOW);
    for (user, w) in [
        ("u1", &missed),
        ("u1", &off),
        ("u2", &demoted),
        ("u1", &later),
    ] {
        assert!(runs_of(&svc, user, &w.id).is_empty());
    }
    assert!(next_of(&svc, "u1", &missed.id) > NOW);
    assert!(next_of(&svc, "u2", &demoted.id) > NOW);
    assert_eq!(next_of(&svc, "u1", &later.id), NOW + 60_000);
}

#[tokio::test]
async fn a_second_front_starts_nothing_on_a_schedule() {
    let dir = tempfile::tempdir().unwrap();
    let (old, _) = service(dir.path(), true, json!({}));
    assert!(old.leads());
    let (new, _) = service(dir.path(), true, json!({}));
    let workflow = scheduled(&new, "u1", NOW - 1000);
    new.tick(NOW);
    assert!(runs_of(&new, "u1", &workflow.id).is_empty());
    assert_eq!(next_of(&new, "u1", &workflow.id), NOW - 1000);
}

#[tokio::test]
async fn a_webhook_needs_its_secret_and_is_rate_limited() {
    let dir = tempfile::tempdir().unwrap();
    let (svc, _) = service(dir.path(), true, json!({}));
    let mine = add(&svc, NOTE);
    let secret = server_workflows::store::new_secret();
    assert!(secret.starts_with("nwh_") && secret.len() == 68);
    let digest = server_auth::js::digest(&secret);
    assert!(svc
        .store
        .set_hook("u1", &mine.id, Some(&digest), 1)
        .unwrap());

    assert_eq!(svc.check_hook(&mine.id, &secret, NOW), Ok("u1".to_string()));
    for (id, given) in [
        (mine.id.as_str(), "nwh_wrong"),
        (mine.id.as_str(), ""),
        ("0".repeat(32).as_str(), secret.as_str()),
    ] {
        assert_eq!(svc.check_hook(id, given, NOW), Err(HookRefusal::Unknown));
    }
    for _ in 1..HOOK_PER_MINUTE {
        assert!(svc.check_hook(&mine.id, &secret, NOW).is_ok());
    }
    assert_eq!(
        svc.check_hook(&mine.id, &secret, NOW),
        Err(HookRefusal::TooMany)
    );
    assert!(svc.check_hook(&mine.id, &secret, NOW + 61_000).is_ok());

    for _ in 0..HOOK_FAILURES_PER_MINUTE {
        let _ = svc.check_hook(&mine.id, "nwh_wrong", NOW + 200_000);
    }
    assert_eq!(
        svc.check_hook(&mine.id, "nwh_wrong", NOW + 200_000),
        Err(HookRefusal::TooMany)
    );
    // Refused calls never use up the owner's own allowance.
    assert!(svc.check_hook(&mine.id, &secret, NOW + 200_000).is_ok());

    // Another account's secret is worth nothing once it is no longer an administrator.
    let theirs = scheduled(&svc, "u2", NOW);
    assert!(svc
        .store
        .set_hook("u2", &theirs.id, Some(&digest), 1)
        .unwrap());
    assert_eq!(
        svc.check_hook(&theirs.id, &secret, NOW + 400_000),
        Err(HookRefusal::Unknown)
    );
}

#[tokio::test(start_paused = true)]
async fn only_a_few_webhook_secrets_are_checked_at_once() {
    let dir = tempfile::tempdir().unwrap();
    let (svc, _) = service(dir.path(), true, json!({}));
    let mut held = Vec::new();
    for _ in 0..HOOK_CHECKS {
        held.push(svc.hook_slot().await.unwrap());
    }
    assert!(svc.hook_slot().await.is_none());
    drop(held);
    assert!(svc.hook_slot().await.is_some());
}

const DRAFTED: &str = r#"{"definition":{"name":"Page points","steps":[{"id":"fetch","name":"Read","kind":"http","method":"GET","url":"https://news.ycombinator.com/news"},{"id":"points","name":"Points","kind":"model","prompt":"{{steps.fetch}}"},{"id":"note","name":"Note","kind":"notify","title":"Points","body":"{{steps.points}}"}]},"schedule":"0 7 * * *"}"#;

fn said(text: &str) -> Value {
    json!({"choices": [{"message": {"content": text}, "finish_reason": "stop"}]})
}

#[tokio::test]
async fn a_draft_is_checked_lists_where_it_sends_and_saves_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let (svc, seen) = service(dir.path(), true, said(DRAFTED));
    let view = svc
        .draft(
            "u1",
            "Points from https://news.ycombinator.com/news every day at 7",
            Some("Europe/Oslo"),
        )
        .await
        .unwrap();
    assert_eq!(view["definition"]["name"], "Page points");
    assert_eq!(view["schedule"]["cron"], "0 7 * * *");
    assert_eq!(view["schedule"]["timezone"], "Europe/Oslo");
    assert!(view["schedule"]["nextRunAt"].as_i64().unwrap() > 0);
    assert_eq!(view["outbound"].as_array().unwrap().len(), 1);
    assert_eq!(
        view["outbound"][0]["destination"],
        json!({"kind": "host", "host": "news.ycombinator.com"})
    );
    assert_eq!(view["outbound"][0]["blocked"], Value::Null);
    assert_eq!(view["timeDropped"], false);
    // The digest is of exactly this workflow and timetable, for this person.
    let definition: Definition = serde_json::from_value(view["definition"].clone()).unwrap();
    let zone = Some(("0 7 * * *", "Europe/Oslo"));
    let shown = view["digest"].as_str().unwrap();
    assert!(svc.digest_ok(shown, "u1", None, &definition, zone));
    // Not another person's, another workflow's, another timetable's, another server's, or kept
    // past its hour; nor one that was only made to look like one.
    let (elsewhere, _) = service(dir.path(), true, json!({}));
    let mut changed = definition.clone();
    changed.name.push('!');
    assert!(!svc.digest_ok(shown, "u2", None, &definition, zone));
    assert!(!svc.digest_ok(shown, "u1", Some("f1"), &definition, zone));
    assert!(!svc.digest_ok(shown, "u1", None, &definition, None));
    assert!(!svc.digest_ok(shown, "u1", None, &changed, zone));
    assert!(!elsewhere.digest_ok(shown, "u1", None, &definition, zone));
    let (issued, mac) = shown.split_once('.').unwrap();
    assert_eq!(mac.len(), 64);
    let issued: i64 = issued.parse().unwrap();
    let hour = 3_600_000;
    let ok = |at: i64, given: &str| svc.digest_ok_at(at, given, "u1", None, &definition, zone);
    assert!(ok(issued + hour, shown));
    assert!(!ok(issued + hour + 1, shown));
    assert!(!ok(issued - 1, shown));
    // Moving the stamp does not move the proof.
    assert!(!ok(issued + 5, &format!("{}.{mac}", issued + 5)));
    for junk in [
        "",
        ".",
        "x.y",
        mac,
        &format!("{issued}."),
        &format!("{issued}.{}", &mac[1..]),
    ] {
        assert!(!ok(issued, junk), "{junk}");
    }
    // The same of a workflow already saved: its id and its timetable now are part of it.
    let edit = svc.digest("u1", Some("f1"), &definition, zone);
    assert!(svc.digest_ok(&edit, "u1", Some("f1"), &definition, zone));
    assert!(!svc.digest_ok(&edit, "u1", Some("f2"), &definition, zone));
    assert!(!svc.digest_ok(&edit, "u1", Some("f1"), &definition, None));
    assert!(svc.store.list("u1").unwrap().is_empty());
    let sent = seen.lock().unwrap();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0]["response_format"]["type"], "json_object");
    assert_eq!(sent[0]["chat_template_kwargs"]["enable_thinking"], false);
}

#[tokio::test]
async fn a_refused_answer_gets_one_more_try_with_the_reason() {
    let dir = tempfile::tempdir().unwrap();
    let steered = r#"{"name":"N","steps":[{"id":"a","name":"A","kind":"model","prompt":"p"},{"id":"b","name":"B","kind":"http","method":"GET","url":"https://{{steps.a}}/"}]}"#;
    let (svc, seen) = service(dir.path(), true, json!([said(steered), said(DRAFTED)]));
    assert!(svc.draft("u1", "points", None).await.is_ok());
    {
        let sent = seen.lock().unwrap();
        assert_eq!(sent.len(), 2);
        assert!(sent[1]["messages"][1]["content"]
            .as_str()
            .unwrap()
            .contains("fixed host"));
    }

    let (svc, seen) = service(dir.path(), true, said(steered));
    let Err(NoDraft::Unusable(why)) = svc.draft("u1", "points", None).await else {
        panic!("a host decided by a step was accepted");
    };
    assert!(why.contains("fixed host"), "{why}");
    assert_eq!(seen.lock().unwrap().len(), 2);
}

#[tokio::test]
async fn a_draft_says_what_stops_it() {
    let dir = tempfile::tempdir().unwrap();
    let (svc, seen) = service(dir.path(), true, said(r#"{"cannot":"There is no email."}"#));
    for (words, why) in [
        ("email me the points", Unable::Email),
        ("points every 5 minutes", Unable::TooOften),
        ("fetch http://192.168.1.10/admin", Unable::LocalAddress), // host-hygiene: allow private-ipv4 -- made-up test fixture
    ] {
        assert_eq!(
            svc.draft("u1", words, None).await,
            Err(NoDraft::Refused(why)),
            "{words}"
        );
    }
    assert!(seen.lock().unwrap().is_empty(), "the model is not asked");
    assert_eq!(
        svc.draft("u1", "points", None).await,
        Err(NoDraft::Cannot("There is no email.".into()))
    );
    assert_eq!(seen.lock().unwrap().len(), 1);
    assert!(matches!(
        svc.draft("u1", "  ", None).await,
        Err(NoDraft::Invalid(_))
    ));
    assert!(matches!(
        svc.draft("u1", &"x".repeat(2001), None).await,
        Err(NoDraft::Invalid(_))
    ));

    let (svc, seen) = service(dir.path(), false, said(DRAFTED));
    assert!(matches!(
        svc.draft("u1", "points", None).await,
        Err(NoDraft::Unavailable(m)) if m.contains("No model is loaded")
    ));
    assert!(seen.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_draft_never_carries_an_address_the_person_did_not_give() {
    let dir = tempfile::tempdir().unwrap();
    let (svc, _) = service(dir.path(), true, said(DRAFTED));
    let view = svc.draft("u1", "points every day", None).await.unwrap();
    assert_eq!(
        view["outbound"][0]["blocked"],
        json!({"why": "unnamed", "address": "https://news.ycombinator.com/news", "required": true})
    );
    assert_eq!(view["definition"]["steps"][0]["url"], "");
    assert!(!view["definition"].to_string().contains("ycombinator"));
    let definition: Definition = serde_json::from_value(view["definition"].clone()).unwrap();
    assert!(definition.check().is_err());
}

#[tokio::test]
async fn the_words_decide_the_timetable_not_the_model() {
    let dir = tempfile::tempdir().unwrap();
    let (svc, _) = service(dir.path(), true, said(DRAFTED));
    let words = "points from news.ycombinator.com";
    let view = svc.draft("u1", words, None).await.unwrap();
    assert_eq!(view["schedule"], Value::Null);
    assert_eq!(view["timeDropped"], true);
    let view = svc
        .draft("u1", &format!("every weekday at 8, {words}"), None)
        .await
        .unwrap();
    assert_eq!(view["schedule"]["cron"], "0 8 * * 1-5");
    assert_eq!(view["timeDropped"], false);
}

#[tokio::test]
async fn a_condition_that_compares_nothing_is_refused_after_two_tries() {
    let dir = tempfile::tempdir().unwrap();
    let (svc, seen) = service(dir.path(), true, said(DRAFTED));
    assert_eq!(
        svc.draft("u1", "leave a note only if it matters", None)
            .await,
        Err(NoDraft::Refused(Unable::Compare))
    );
    assert_eq!(seen.lock().unwrap().len(), 2);
}

#[tokio::test]
async fn only_one_draft_or_dry_run_at_a_time() {
    let dir = tempfile::tempdir().unwrap();
    let (svc, seen) = service(dir.path(), true, json!(HANG));
    let first = tokio::spawn({
        let svc = Arc::clone(&svc);
        async move { svc.draft("u1", "points", None).await }
    });
    sent(&seen, 1).await;
    assert_eq!(svc.draft("u1", "more", None).await, Err(NoDraft::Busy));
    let definition: Definition = serde_json::from_str(
        r#"{"name":"T","steps":[{"id":"a","name":"A","kind":"system_check"}]}"#,
    )
    .unwrap();
    assert_eq!(
        svc.dry_run("u1", &definition, &HashMap::new(), None).await,
        Err(NoDraft::Busy)
    );
    // Giving up on the first (the browser went away) frees the place.
    first.abort();
    let _ = first.await;
    assert!(svc
        .dry_run("u1", &definition, &HashMap::new(), None)
        .await
        .is_ok());
}

#[tokio::test]
async fn a_dry_run_sends_nothing_posts_nothing_and_keeps_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let agents = agents(dir.path());
    let (svc, seen) = service_with(dir.path(), true, said("Hello."), Some(Arc::clone(&agents)));
    let definition: Definition = serde_json::from_str(
        r#"{"name":"T","inputs":[{"name":"q","default":"hi"}],"steps":[
            {"id":"hello","name":"Hello","kind":"model","prompt":"{{input.q}}"},
            {"id":"post","name":"Post","kind":"http","method":"POST","url":"https://example.com/in","body":"{\"said\":\"{{steps.hello}}\"}"},
            {"id":"sum","name":"Sum","kind":"model","prompt":"Sum up {{steps.post}}"},
            {"id":"note","name":"Note","kind":"notify","title":"T","body":"{{steps.sum}}"},
            {"id":"own","name":"Own","kind":"notify","title":"T","body":"{{steps.hello}}","needs":["hello"]}
        ]}"#,
    )
    .unwrap();
    let view = svc
        .dry_run("u1", &definition, &HashMap::new(), None)
        .await
        .unwrap();
    assert_eq!(view["state"], "succeeded", "{view}");
    let step = |id: &str| {
        view["steps"]
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["stepId"] == id)
            .unwrap()
            .clone()
    };
    assert_eq!(step("hello")["output"], "Hello.");
    assert_eq!(
        step("post")["request"],
        json!({"method": "POST", "url": "https://example.com/in", "body": "{\"said\":\"Hello.\"}"})
    );
    assert_eq!(step("sum")["needsWeb"], true);
    assert_eq!(step("note")["needsWeb"], true);
    assert_eq!(step("own")["output"], "Hello.");
    assert!(!view.to_string().contains("noevia-dry-run"));
    // Only the step that needed nothing from the web asked the model.
    assert_eq!(seen.lock().unwrap().len(), 1);
    assert!(agents.store.feed_since("u1", 0).unwrap().is_empty());
    assert!(svc.store.runs("u1", None, 10).unwrap().is_empty());
}

#[tokio::test]
async fn manual_flow_notify_bypasses_decide_gate_during_quiet_hours_and_when_paused() {
    let dir = tempfile::tempdir().unwrap();
    let agents = agents(dir.path());
    agents.set_decide_speak_v1(true);
    let (svc, _) = service_with(dir.path(), true, said("Unused."), Some(Arc::clone(&agents)));

    let definition: Definition = serde_json::from_str(
        r#"{"name":"NotifyTest","steps":[{"id":"note","name":"Note","kind":"notify","title":"Flow alert","body":"Synthetic update."}]}"#,
    )
    .unwrap();
    let wf_id = svc.store.create("u1", &definition, None, now_ms()).unwrap();
    let wf = svc.store.get("u1", &wf_id).unwrap().unwrap();

    let wait_done = |run_id: String, store: Arc<Store>| async move {
        for _ in 0..100 {
            if let Some((r, _steps)) = store.run("u1", &run_id).unwrap() {
                if r.state == "succeeded" || r.state == "failed" || r.state == "cancelled" {
                    return r;
                }
            }
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
        panic!("flow run {run_id} did not finish in time");
    };

    // Case 1: Active quiet hours covering the current local hour.
    let cur_hour = crate::agents_tick::local_hour_in_tz(now_ms(), agents.owner_tz());
    let mut s = agents.store.settings("u1").unwrap();
    s.paused = false;
    s.quiet_start_hour = cur_hour;
    s.quiet_end_hour = (cur_hour + 2) % 24;
    agents
        .store
        .put_settings_with_quiet("u1", &s, true)
        .unwrap();

    // Scheduled flow is gated by Decide-Then-Speak and suppressed during quiet hours.
    let sched_quiet = svc
        .start("u1", wf.clone(), "schedule", &HashMap::new(), None)
        .unwrap();
    let r_sq = wait_done(sched_quiet, Arc::clone(&svc.store)).await;
    assert_eq!(r_sq.state, "succeeded");
    assert_eq!(
        agents.store.feed_since("u1", 0).unwrap().len(),
        0,
        "scheduled flow notify must be suppressed during quiet hours"
    );

    // Manual (user-clicked) flow MUST bypass Decide-Then-Speak and still post during quiet hours!
    let manual_quiet = svc
        .start("u1", wf.clone(), "manual", &HashMap::new(), None)
        .unwrap();
    let r_mq = wait_done(manual_quiet, Arc::clone(&svc.store)).await;
    assert_eq!(r_mq.state, "succeeded");
    assert_eq!(
        agents.store.feed_since("u1", 0).unwrap().len(),
        1,
        "r3-MED-1: manual flow notify must still post during quiet hours"
    );

    // Case 2: Autonomous agents paused (`paused = true`).
    s.paused = true;
    agents
        .store
        .put_settings_with_quiet("u1", &s, true)
        .unwrap();

    let sched_paused = svc
        .start("u1", wf.clone(), "schedule", &HashMap::new(), None)
        .unwrap();
    let r_sp = wait_done(sched_paused, Arc::clone(&svc.store)).await;
    assert_eq!(
        r_sp.state, "failed",
        "scheduled flow notify must be blocked when autonomous agents are paused"
    );
    assert_eq!(agents.store.feed_since("u1", 0).unwrap().len(), 1);

    // Manual (user-clicked) flow MUST still post even while autonomous agents are paused!
    let manual_paused = svc
        .start("u1", wf, "manual", &HashMap::new(), None)
        .unwrap();
    let r_mp = wait_done(manual_paused, Arc::clone(&svc.store)).await;
    assert_eq!(
        r_mp.state, "succeeded",
        "r3-MED-1: manual flow notify must succeed even when agents are paused"
    );
    assert_eq!(
        agents.store.feed_since("u1", 0).unwrap().len(),
        2,
        "r3-MED-1: manual flow notify must post even when agents are paused"
    );
}

/// Counts the names asked for and answers none: whatever gets this far would have gone out.
#[derive(Default)]
struct Lookups(std::sync::atomic::AtomicUsize);

impl reqwest::dns::Resolve for Lookups {
    fn resolve(&self, _: reqwest::dns::Name) -> reqwest::dns::Resolving {
        self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Box::pin(async { Err("no network in tests".into()) })
    }
}

const LOCAL: &str =
    r#"[{"id":"say","name":"Say","kind":"transform","op":"text","input":"You said {{input.q}}"}]"#;
const OUTSIDE: &str = r#"[{"id":"say","name":"Say","kind":"transform","op":"text","input":"You said {{input.q}}"},
    {"id":"post","name":"Post","kind":"http","method":"POST","url":"https://outside.example.com/in","body":"{{steps.say}}"}]"#;

/// The account whose workflow it is, and another one.
const OWN: Option<&str> = Some("aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa");
const OTHER: Option<&str> = Some("bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb");

/// Calls the webhook of a workflow with these steps, with a Diary lock on one token of `locked` (or on that
/// whole account): the answer, how the run ended, and how many names were looked up for it.
async fn webhook(scope: &str, locked: Option<&str>, steps: &str) -> (u16, Option<Run>, usize) {
    use std::os::unix::fs::PermissionsExt as _;
    let user = OWN.unwrap();
    let dir = tempfile::tempdir().unwrap();
    if let Some(locked) = locked {
        let (now, token) = (now_ms(), "a".repeat(32));
        let lock = json!({"tainted": true, "firstTaintedAtMs": now, "lastReadAtMs": now,
            "minClearAtMs": now, "lastGrantId": null, "clearedAtMs": null});
        let mut one = lock.clone();
        let doc = if scope == "token" {
            one["tokenId"] = json!(token);
            one["labelSnapshot"] = json!("novie");
            one["readCount"] = json!(1);
            json!({"version": 4, "tokens": {token: one}, "sessionLineages": {},
                "accountTaint": {"tainted": false, "firstTaintedAtMs": 0, "lastReadAtMs": 0,
                    "minClearAtMs": 0, "lastGrantId": null, "lastTokenId": null,
                    "clearedAtMs": null, "migratedFromV3": false}})
        } else {
            one["lastTokenId"] = json!(token);
            json!({"version": 3, "taint": one})
        };
        let own = dir.path().join("users").join(locked);
        std::fs::create_dir_all(&own).unwrap();
        let file = own.join("hermes-diary-tainted.json");
        std::fs::write(&file, doc.to_string()).unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
    let dir_s = dir.path().to_string_lossy().to_string();
    let config = crate::config::Config::from_lookup(|k| match k {
        "NOEVIA_LEGACY_UPSTREAM" => Some("http://127.0.0.1:9".to_string()),
        "UI_DATA_DIR" => Some(dir_s.clone()),
        "NOEVIA_DIARY_TAINT_SCOPE" => Some(scope.to_string()),
        _ => None,
    })
    .unwrap();
    let app = crate::App::new(config);
    let lookups = Arc::new(Lookups::default());
    let svc = Service::new(
        Arc::new(Store::open(dir.path()).unwrap()),
        dir.path(),
        None,
        Egress::with_resolver(Arc::clone(&lookups)),
        None,
        Arc::new(|_: &str| true),
    );
    svc.set_egress_source(Arc::clone(&app.egress_source));
    let definition: Definition = serde_json::from_str(&format!(
        r#"{{"name":"T","inputs":[{{"name":"q","default":"hi"}}],"steps":{steps}}}"#
    ))
    .unwrap();
    let id = svc.store.create(user, &definition, None, 1).unwrap();
    let digest = server_auth::js::digest("nwh_synthetic");
    assert!(svc.store.set_hook(user, &id, Some(&digest), 1).unwrap());
    let (parts, ()) = axum::http::Request::post(format!("/api/flows/hooks/{id}"))
        .header("authorization", "Bearer nwh_synthetic")
        .body(())
        .unwrap()
        .into_parts();
    let peer = std::net::IpAddr::from([198, 51, 100, 9]);
    let call = crate::flows_routes::hook(
        &app,
        Arc::clone(&svc),
        peer,
        &parts,
        axum::body::Body::empty(),
        &id,
    );
    let status = crate::egress::scope_app(&app, call).await.status().as_u16();
    let mut run = None;
    if let Some(started) = svc.store.runs(user, Some(&id), 1).unwrap().first() {
        for _ in 0..1000 {
            let now = svc.store.run(user, &started.id).unwrap().unwrap().0;
            if now.state != "queued" && now.state != "running" {
                run = Some(now);
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(run.is_some(), "the run did not finish");
    }
    (
        status,
        run,
        lookups.0.load(std::sync::atomic::Ordering::SeqCst),
    )
}

#[tokio::test]
async fn while_a_token_is_locked_a_webhook_starts_and_only_its_outside_calls_are_refused() {
    for locked in [None, OWN, OTHER] {
        let (status, run, _) = webhook("token", locked, LOCAL).await;
        let run = run.unwrap();
        assert_eq!(
            (status, run.state.as_str()),
            (202, "succeeded"),
            "{locked:?}"
        );
        assert_eq!(run.output.as_deref(), Some("You said hi"));
    }
    // Without the lock the same step gets as far as looking the address up.
    let (status, _, lookups) = webhook("token", None, OUTSIDE).await;
    assert_eq!((status, lookups), (202, 1));
    // The caller may hold another account's locked key and know only this workflow's secret, so a lock there
    // counts as much as one here.
    for (scope, locked) in [("token", OWN), ("token", OTHER), ("account", OTHER)] {
        let (status, run, lookups) = webhook(scope, locked, OUTSIDE).await;
        assert_eq!((status, lookups), (202, 0), "{scope} {locked:?}");
        assert_eq!(run.unwrap().state, "failed", "{scope} {locked:?}");
    }
    // A lock on the workflow's own whole account refuses the call itself, as before.
    let (status, run, _) = webhook("account", OWN, LOCAL).await;
    assert_eq!((status, run.is_none()), (403, true));
}
