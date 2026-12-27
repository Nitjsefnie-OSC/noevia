#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]
//! The runner's rules with a mock engine (no network, never the live engine ports).
use super::*;
use std::sync::atomic::AtomicUsize;

const A: &str = "qa-user-a";

/// #3867: both kinds of run request carry the three times in front of the user message, the system message
/// is untouched, and a later step states a fresh processing time. Fixed clock: 2026-12-14T09:21:03Z.
#[test]
fn run_requests_carry_the_three_times() {
    const T: i64 = 1_797_240_063_000;
    let spec: TaskSpec = serde_json::from_value(json!({
        "prompt": "summarise", "harness": "h", "effort": "low", "approval": "never"
    }))
    .unwrap();
    for mut body in [
        request_body("m", &brief::Facts::default()),
        task_request_body("m", &spec, &[], &[]),
    ] {
        let system = body["messages"][0].clone();
        let plain = body["messages"][1]["content"].as_str().unwrap().to_owned();
        stamp_run_body(
            &mut body,
            Some(T - 60_000),
            T,
            T + 2_000,
            "America/New_York",
        );
        assert_eq!(body["messages"][0], system);
        let first = body["messages"][1]["content"].as_str().unwrap().to_owned();
        assert!(first.starts_with("Turn times (America/New_York, UTC-05:00): sent 2026-12-14 04:20:03 -05:00; received 2026-12-14 04:21:03 -05:00; processing started 2026-12-14 04:21:05 -05:00."), "{first}");
        assert!(first.ends_with(&plain));
        let mut again = body.clone();
        again["messages"][1]["content"] = json!(plain);
        stamp_run_body(
            &mut again,
            Some(T - 60_000),
            T,
            T + 62_000,
            "America/New_York",
        );
        assert!(again["messages"][1]["content"]
            .as_str()
            .unwrap()
            .contains("processing started 2026-12-14 04:22:05 -05:00"));
    }
}

/// A mock engine: records every call; `complete` answers `answer` after `delay` (a dropped call is
/// seen through `dropped`).
struct Mock {
    rows: Mutex<Vec<Value>>,
    answer: Mutex<Value>,
    delay: Duration,
    model_calls: AtomicUsize,
    complete_calls: AtomicUsize,
    bodies: Mutex<Vec<Value>>,
    /// The clock (epoch ms) at each completion call.
    complete_at: Mutex<Vec<i64>>,
    dropped: Arc<AtomicUsize>,
    preferred: Option<String>,
    /// Runs at each model listing, with the number of the listing (1 is the first).
    on_models: Mutex<Option<OnModels>>,
    /// The first completion never answers; the later ones answer after `delay`.
    first_never: std::sync::atomic::AtomicBool,
}

type OnModels = Box<dyn FnMut(usize) + Send>;

/// A reply that never comes: the test ends the call. (A reply after a fixed time could come before a busy
/// machine let the test look, noevia#4534.)
const NEVER: Duration = Duration::from_secs(24 * 60 * 60);

struct DropFlag(Arc<AtomicUsize>, bool);
impl Drop for DropFlag {
    fn drop(&mut self) {
        if !self.1 {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }
}

impl Mock {
    fn new(rows: Vec<Value>, answer: Value, delay: Duration) -> Arc<Mock> {
        Arc::new(Mock {
            rows: Mutex::new(rows),
            answer: Mutex::new(answer),
            delay,
            model_calls: AtomicUsize::new(0),
            complete_calls: AtomicUsize::new(0),
            bodies: Mutex::new(Vec::new()),
            complete_at: Mutex::new(Vec::new()),
            dropped: Arc::new(AtomicUsize::new(0)),
            preferred: None,
            on_models: Mutex::new(None),
            first_never: std::sync::atomic::AtomicBool::new(false),
        })
    }
}

impl Engine for Mock {
    fn models(&self) -> BoxFut<'_, Option<Vec<Value>>> {
        let call = self.model_calls.fetch_add(1, Ordering::SeqCst) + 1;
        if let Some(f) = self.on_models.lock().unwrap().as_mut() {
            f(call);
        }
        let rows = self.rows.lock().unwrap().clone();
        Box::pin(async move { Some(rows) })
    }
    fn complete(&self, body: Value, _timeout: Duration) -> BoxFut<'_, Result<Value, ()>> {
        self.complete_calls.fetch_add(1, Ordering::SeqCst);
        self.bodies.lock().unwrap().push(body);
        self.complete_at
            .lock()
            .unwrap()
            .push(crate::identity::now_ms());
        let answer = self.answer.lock().unwrap().clone();
        let delay = if self.first_never.swap(false, Ordering::SeqCst) {
            NEVER
        } else {
            self.delay
        };
        let dropped = Arc::clone(&self.dropped);
        Box::pin(async move {
            let mut flag = DropFlag(dropped, false);
            tokio::time::sleep(delay).await;
            flag.1 = true;
            Ok(answer)
        })
    }
    fn preferred(&self) -> Option<String> {
        self.preferred.clone()
    }
}

fn chat_rows() -> Vec<Value> {
    vec![
        json!({"id": "qa-embedder", "status": {"value": "loaded", "args": ["--embedding"]}}),
        json!({"id": "qa-chat-model", "status": {"value": "loaded", "args": ["-c", "8192"]}}),
        json!({"id": "qa-other-model", "status": {"value": "unloaded"}}),
        json!({"id": "qa-sleeper", "status": {"value": "sleeping"}}),
    ]
}

fn answer(content: &str, model: &str, tin: i64, tout: i64) -> Value {
    json!({"model": model, "choices": [{"message": {"role": "assistant", "content": content}}],
           "usage": {"prompt_tokens": tin, "completion_tokens": tout}})
}

fn good_brief() -> String {
    r#"{"title":"QA morning","points":["Nothing urgent."]}"#.to_owned()
}

fn timing() -> Timing {
    Timing {
        quiet: Duration::from_millis(150),
        poll: Duration::from_millis(10),
        poll_max: Duration::from_millis(40),
        no_model_notice: Duration::from_millis(80),
        no_model_max: Duration::from_secs(30),
        max_wait: Duration::from_secs(30),
    }
}

fn service(engine: Arc<Mock>, held: Arc<AtomicUsize>) -> (tempfile::TempDir, Arc<Service>) {
    service_timed(engine, held, timing())
}

fn service_timed(
    engine: Arc<Mock>,
    held: Arc<AtomicUsize>,
    timing: Timing,
) -> (tempfile::TempDir, Arc<Service>) {
    let d = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open(d.path()).unwrap());
    allow(&store);
    let h = Arc::clone(&held);
    let svc = Service::new(
        store,
        Some(engine as Arc<dyn Engine>),
        timing,
        Arc::new(move || h.load(Ordering::SeqCst)),
        Some(d.path().join(LOCK_FILE)),
    );
    (d, svc)
}

/// The administrator has agents on for the test account.
fn allow(store: &Store) {
    store
        .put_admin(&server_agents::Admin {
            enabled: true,
            allowed_users: vec![A.to_owned()],
            ..server_agents::Admin::default()
        })
        .unwrap();
}

fn start(svc: &Arc<Service>) -> String {
    let id = svc
        .store
        .create_run(
            A,
            "brief",
            "manual",
            BRIEF_CHANNEL,
            "Daily brief",
            crate::identity::now_ms(),
        )
        .unwrap()
        .unwrap();
    svc.spawn(A.into(), id.clone());
    id
}

/// Waits for `f`. The limit only decides how long a test that is about to fail takes to say so: a run writes
/// its steps to disk one by one, and on a busy build machine ten seconds were not enough (noevia#4534).
async fn until(what: &str, mut f: impl FnMut() -> bool) {
    let t = Instant::now();
    while !f() {
        assert!(
            t.elapsed() < Duration::from_secs(60),
            "timed out waiting for {what}"
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

fn state(svc: &Service, id: &str) -> String {
    svc.store.run(A, id).unwrap().unwrap().state
}

#[test]
fn pick_model_takes_only_a_loaded_chat_model() {
    assert_eq!(
        pick_model(&chat_rows(), None).as_deref(),
        Some("qa-chat-model")
    );
    assert_eq!(
        pick_model(&chat_rows(), Some("qa-other-model")).as_deref(),
        Some("qa-chat-model")
    );
    let two = vec![
        json!({"id": "qa-a", "status": {"value": "loaded"}}),
        json!({"id": "qa-b", "status": {"value": "loaded"}}),
    ];
    assert_eq!(pick_model(&two, None), None, "ambiguous: wait, never guess");
    assert_eq!(pick_model(&two, Some("qa-b")).as_deref(), Some("qa-b"));
    let none = vec![
        json!({"id": "qa-sleeper", "status": {"value": "sleeping"}}),
        json!({"id": "qa-x", "status": {"value": "loading"}}),
    ];
    assert_eq!(pick_model(&none, Some("qa-sleeper")), None);
}

#[tokio::test]
async fn the_brief_sends_exactly_the_loaded_model_framed_and_posts_a_briefing() {
    let mock = Mock::new(
        chat_rows(),
        answer(&good_brief(), "qa-chat-model", 300, 40),
        Duration::from_millis(5),
    );
    let (_d, svc) = service(Arc::clone(&mock), Arc::new(AtomicUsize::new(0)));
    let id = start(&svc);
    until("done", || state(&svc, &id) == "done").await;
    let bodies = mock.bodies.lock().unwrap().clone();
    assert_eq!(bodies.len(), 1);
    assert_eq!(bodies[0]["model"], "qa-chat-model");
    assert_eq!(bodies[0]["stream"], false);
    let user = bodies[0]["messages"][1]["content"].as_str().unwrap();
    assert!(
        user.contains("agent-facts"),
        "facts are inside the untrusted frame: {user}"
    );
    assert!(user.contains("finishedRuns"));
    // The engine was only listed and asked once: the trait has no load call at all, and the real
    // engine's one completion path asks the router not to load (see router_engine test).
    assert_eq!(mock.complete_calls.load(Ordering::SeqCst), 1);
    assert!(COMPLETION_PATH.ends_with("?autoload=false"));
    let feed = svc.store.feed(A, None, None, 10).unwrap();
    assert_eq!(feed.len(), 1);
    assert_eq!(feed[0].kind, "briefing");
    assert_eq!(feed[0].title, "QA morning");
    assert_eq!(feed[0].body["source"], "model");
    let run = svc.store.run(A, &id).unwrap().unwrap();
    assert_eq!(run.model.as_deref(), Some("qa-chat-model"));
    assert_eq!((run.tokens_in, run.tokens_out), (300, 40));
    let audit = svc.store.audit_entries(A, None, 50).unwrap();
    assert!(audit.iter().any(|a| a.action == "model.call"
        && a.outcome == "ok"
        && a.target.as_deref() == Some("qa-chat-model")));
    assert!(audit
        .iter()
        .any(|a| a.action == "run.end" && a.outcome == "done"));
}

#[tokio::test]
async fn a_bad_answer_posts_the_facts_not_a_repair() {
    let mock = Mock::new(
        chat_rows(),
        answer("Sure! Here is your brief: ...", "qa-chat-model", 10, 10),
        Duration::from_millis(1),
    );
    let (_d, svc) = service(mock, Arc::new(AtomicUsize::new(0)));
    let id = start(&svc);
    until("done", || state(&svc, &id) == "done").await;
    let feed = svc.store.feed(A, None, None, 10).unwrap();
    assert_eq!(feed[0].body["source"], "facts");
    assert_eq!(feed[0].title, "Daily brief");
}

#[tokio::test]
async fn with_no_model_loaded_it_waits_never_loads_and_says_so_once() {
    let rows = vec![json!({"id": "qa-other-model", "status": {"value": "unloaded"}})];
    let mock = Mock::new(
        rows,
        answer(&good_brief(), "qa-other-model", 1, 1),
        Duration::from_millis(1),
    );
    let (_d, svc) = service(Arc::clone(&mock), Arc::new(AtomicUsize::new(0)));
    let id = start(&svc);
    until("notice", || {
        svc.store.feed(A, None, None, 10).unwrap().len() == 1
    })
    .await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    let run = svc.store.run(A, &id).unwrap().unwrap();
    assert_eq!(
        (run.state.as_str(), run.reason.as_deref()),
        ("queued", Some("no-model"))
    );
    assert_eq!(
        mock.complete_calls.load(Ordering::SeqCst),
        0,
        "no model call, so nothing can load"
    );
    assert_eq!(
        svc.store.feed(A, None, None, 10).unwrap()[0].title,
        "Brief delayed: no model loaded"
    );
    assert_eq!(
        svc.store.feed(A, None, None, 10).unwrap().len(),
        1,
        "one notice only"
    );
    assert_eq!(svc.cancel(A, &id, "user").as_deref(), Some("cancelled"));
}

#[tokio::test]
async fn a_chat_turn_makes_the_run_step_aside_then_resume_when_quiet() {
    let mock = Mock::new(
        chat_rows(),
        answer(&good_brief(), "qa-chat-model", 5, 5),
        Duration::from_millis(5),
    );
    mock.first_never.store(true, Ordering::SeqCst);
    let (_d, svc) = service(Arc::clone(&mock), Arc::new(AtomicUsize::new(0)));
    let id = start(&svc);
    until("completion in flight", || {
        mock.complete_calls.load(Ordering::SeqCst) == 1
    })
    .await;
    // No wall-clock bound on how fast it yields: the in-flight call is dropped (the engine stops
    // the generation when the connection closes), whatever the machine's speed.
    let asked = crate::identity::now_ms();
    svc.note_interactive(asked);
    until("the in-flight call is dropped", || {
        mock.dropped.load(Ordering::SeqCst) == 1
    })
    .await;
    until("yielded", || {
        svc.store
            .events(A, &id)
            .unwrap()
            .iter()
            .any(|e| e.event == "step.yielded")
    })
    .await;
    until("queued again", || state(&svc, &id) == "queued").await;
    // Quiet again after the window: the step runs again and the run finishes.
    until("done", || state(&svc, &id) == "done").await;
    assert_eq!(mock.complete_calls.load(Ordering::SeqCst), 2);
    let at = mock.complete_at.lock().unwrap().clone();
    assert!(
        at[1] >= asked + 150,
        "the second call came {} ms after the chat turn, before the 150 ms quiet window ended",
        at[1] - asked
    );
}

#[tokio::test]
async fn a_held_admission_lease_keeps_the_run_waiting() {
    let held = Arc::new(AtomicUsize::new(1));
    let mock = Mock::new(
        chat_rows(),
        answer(&good_brief(), "qa-chat-model", 5, 5),
        Duration::from_millis(1),
    );
    let (_d, svc) = service(Arc::clone(&mock), Arc::clone(&held));
    let id = start(&svc);
    until("busy", || {
        svc.store.run(A, &id).unwrap().unwrap().reason.as_deref() == Some("busy")
    })
    .await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(mock.complete_calls.load(Ordering::SeqCst), 0);
    held.store(0, Ordering::SeqCst);
    until("done", || state(&svc, &id) == "done").await;
}

#[tokio::test]
async fn the_kill_switch_cancels_the_run_pauses_and_audits() {
    let mock = Mock::new(
        chat_rows(),
        answer(&good_brief(), "qa-chat-model", 5, 5),
        NEVER,
    );
    let (_d, svc) = service(Arc::clone(&mock), Arc::new(AtomicUsize::new(0)));
    let id = start(&svc);
    until("completion in flight", || {
        mock.complete_calls.load(Ordering::SeqCst) == 1
    })
    .await;
    assert_eq!(svc.stop_user(A).unwrap(), 1);
    until("dropped", || mock.dropped.load(Ordering::SeqCst) == 1).await;
    assert_eq!(state(&svc, &id), "cancelled");
    assert!(svc.store.settings(A).unwrap().paused);
    let audit = svc.store.audit_entries(A, None, 50).unwrap();
    assert!(audit
        .iter()
        .any(|a| a.action == "stop" && a.detail_code.as_deref() == Some("cancelled:1")));
    assert!(audit.iter().any(|a| a.action == "run.cancel"));
    // Paused: a new run is refused.
    let now = crate::identity::now_ms();
    assert_eq!(
        svc.store
            .create_run(A, "brief", "manual", BRIEF_CHANNEL, "t", now)
            .unwrap(),
        Err(server_agents::Refusal::Paused)
    );
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(
        svc.store.feed(A, None, None, 10).unwrap().is_empty(),
        "nothing posted after a stop"
    );
}

#[tokio::test]
async fn over_the_run_token_cap_fails_with_cap() {
    let mock = Mock::new(
        chat_rows(),
        answer(&good_brief(), "qa-chat-model", 40_000, 20_000),
        Duration::from_millis(1),
    );
    let (_d, svc) = service(mock, Arc::new(AtomicUsize::new(0)));
    let id = start(&svc);
    until("failed", || state(&svc, &id) == "failed").await;
    let run = svc.store.run(A, &id).unwrap().unwrap();
    assert_eq!(run.error_code.as_deref(), Some("cap"));
    let feed = svc.store.feed(A, None, None, 10).unwrap();
    assert_eq!(feed.len(), 1);
    assert_eq!(feed[0].kind, "update");
}

#[tokio::test]
async fn a_daily_cap_already_used_fails_before_any_model_call() {
    let mock = Mock::new(
        chat_rows(),
        answer(&good_brief(), "qa-chat-model", 1, 1),
        Duration::from_millis(1),
    );
    let (_d, svc) = service(Arc::clone(&mock), Arc::new(AtomicUsize::new(0)));
    let mut s = svc.store.settings(A).unwrap();
    s.daily_token_cap = 100; // below one call's estimate
    svc.store.put_settings(A, &s).unwrap();
    let id = start(&svc);
    until("failed", || state(&svc, &id) == "failed").await;
    assert_eq!(
        svc.store
            .run(A, &id)
            .unwrap()
            .unwrap()
            .error_code
            .as_deref(),
        Some("cap")
    );
    assert_eq!(mock.complete_calls.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn an_answer_from_another_model_is_discarded() {
    let mock = Mock::new(
        chat_rows(),
        answer(&good_brief(), "qa-other-model", 1, 1),
        Duration::from_millis(1),
    );
    let (_d, svc) = service(mock, Arc::new(AtomicUsize::new(0)));
    let id = start(&svc);
    until("failed", || state(&svc, &id) == "failed").await;
    assert_eq!(
        svc.store
            .run(A, &id)
            .unwrap()
            .unwrap()
            .error_code
            .as_deref(),
        Some("model-changed")
    );
    assert!(svc
        .store
        .feed(A, None, None, 10)
        .unwrap()
        .iter()
        .all(|f| f.kind != "briefing"));
}

/// noevia#4754: what a program that is just being started has: a copy of the lock's open file. The lock is free the
/// moment its holder lets go, whatever such a copy does; while it is held, nobody else gets it.
#[test]
fn the_run_lock_is_free_once_let_go_whoever_still_has_a_copy_of_its_file() {
    let d = tempfile::tempdir().unwrap();
    let path = d.path().join(LOCK_FILE);
    let held = open_lock(&path, Duration::ZERO).unwrap();
    let copy = held.0.try_clone().unwrap();
    assert_eq!(
        open_lock(&path, Duration::ZERO).err(),
        Some(Stop::Failed("other-front")),
        "taken while it is held"
    );
    drop(held);
    let again = open_lock(&path, Duration::ZERO).expect("free once let go");
    // The old copy, closed at last, takes nothing from the new holder.
    drop(copy);
    assert_eq!(
        open_lock(&path, Duration::ZERO).err(),
        Some(Stop::Failed("other-front")),
        "the new holder keeps it"
    );
    drop(again);

    // A holder that panics lets go too.
    let held = open_lock(&path, Duration::ZERO).unwrap();
    let copy = held.0.try_clone().unwrap();
    let ended = std::thread::spawn(move || {
        let _held = held;
        panic!("synthetic: a run that breaks");
    })
    .join();
    assert!(ended.is_err());
    assert!(
        open_lock(&path, Duration::ZERO).is_ok(),
        "free after a panic"
    );
    drop(copy);
}

/// A lock somebody else holds is respected, and free once they let go. The other holder has opened the file itself: such
/// a lock belongs to the opened file, so this is the same as another process.
#[test]
fn a_run_lock_somebody_else_holds_is_respected() {
    let d = tempfile::tempdir().unwrap();
    let path = d.path().join(LOCK_FILE);
    let other = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&path)
        .unwrap();
    rustix::fs::flock(&other, rustix::fs::FlockOperation::NonBlockingLockExclusive).unwrap();
    assert_eq!(
        open_lock(&path, Duration::from_millis(100)).err(),
        Some(Stop::Failed("other-front"))
    );
    // Unlocked by hand: a program that another test is just starting may have a copy of the file.
    rustix::fs::flock(&other, rustix::fs::FlockOperation::Unlock).unwrap();
    drop(other);
    assert!(open_lock(&path, Duration::ZERO).is_ok());
}

/// The whole way: a run starts although somebody still has a copy of the file of the lock let go just before.
#[tokio::test]
async fn a_run_starts_while_a_copy_of_the_lock_let_go_is_still_open() {
    let mock = Mock::new(
        chat_rows(),
        answer(&good_brief(), "qa-chat-model", 1, 1),
        Duration::from_millis(1),
    );
    let (d, svc) = service(Arc::clone(&mock), Arc::new(AtomicUsize::new(0)));
    let before = open_lock(&d.path().join(LOCK_FILE), Duration::ZERO).unwrap();
    let copy = before.0.try_clone().unwrap();
    drop(before);
    let id = start(&svc);
    until("ended", || {
        matches!(state(&svc, &id).as_str(), "done" | "failed")
    })
    .await;
    let run = svc.store.run(A, &id).unwrap().unwrap();
    assert_eq!((run.state.as_str(), run.error_code), ("done", None));
    drop(copy);
}

#[tokio::test]
async fn another_front_holding_the_runner_lock_refuses_the_run() {
    let mock = Mock::new(
        chat_rows(),
        answer(&good_brief(), "qa-chat-model", 1, 1),
        Duration::from_millis(1),
    );
    let (d, svc) = service(Arc::clone(&mock), Arc::new(AtomicUsize::new(0)));
    let other = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(d.path().join(LOCK_FILE))
        .unwrap();
    rustix::fs::flock(&other, rustix::fs::FlockOperation::NonBlockingLockExclusive).unwrap();
    let id = start(&svc);
    until("failed", || state(&svc, &id) == "failed").await;
    assert_eq!(
        svc.store
            .run(A, &id)
            .unwrap()
            .unwrap()
            .error_code
            .as_deref(),
        Some("other-front")
    );
    assert_eq!(mock.complete_calls.load(Ordering::SeqCst), 0);
}

/// The real engine against a synthetic router on 127.0.0.1 (an ephemeral port, never a live one):
/// the runner's only calls are `GET /models` and `POST /v1/chat/completions?autoload=false`.
#[tokio::test]
async fn the_router_calls_are_the_listing_and_one_completion_without_autoload() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let seen = Arc::new(Mutex::new(Vec::<String>::new()));
    let seen2 = Arc::clone(&seen);
    tokio::spawn(async move {
        loop {
            let Ok((mut s, _)) = listener.accept().await else {
                return;
            };
            let mut buf = vec![0u8; 65536];
            let mut n = 0;
            while let Ok(k) = s.read(&mut buf[n..]).await {
                if k == 0 {
                    break;
                }
                n += k;
                let text = String::from_utf8_lossy(&buf[..n]).to_string();
                if let Some((head, body)) = text.split_once("\r\n\r\n") {
                    let len = head
                        .lines()
                        .find_map(|l| {
                            l.to_ascii_lowercase()
                                .strip_prefix("content-length:")
                                .map(|v| v.trim().parse::<usize>().unwrap_or(0))
                        })
                        .unwrap_or(0);
                    if body.len() >= len {
                        break;
                    }
                }
            }
            let text = String::from_utf8_lossy(&buf[..n]).to_string();
            let line = text.lines().next().unwrap_or("").to_owned();
            let model_in_body = text
                .split_once("\r\n\r\n")
                .map(|(_, b)| b.to_owned())
                .unwrap_or_default();
            seen2
                .lock()
                .unwrap()
                .push(format!("{line} {model_in_body}"));
            let reply = if line.starts_with("GET /models ") {
                json!({"data": chat_rows()}).to_string()
            } else {
                answer(&good_brief(), "qa-chat-model", 1, 1).to_string()
            };
            let _ = s.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}", reply.len()).as_bytes()).await;
        }
    });
    let router = crate::model_maint::router::Router::new(&format!("http://{addr}"), None).unwrap();
    let rows = router_models(&router).await;
    assert_eq!(pick_model(&rows, None).as_deref(), Some("qa-chat-model"));
    let body = request_body("qa-chat-model", &brief::Facts::default());
    let reply = router
        .send_raw(
            reqwest::Method::POST,
            COMPLETION_PATH,
            Some(&body),
            None,
            &[],
            Duration::from_secs(5),
        )
        .await
        .unwrap();
    assert!(reply.ok);
    let seen = seen.lock().unwrap().clone();
    assert_eq!(seen.len(), 2);
    assert!(seen[0].starts_with("GET /models HTTP/1.1"), "{seen:?}");
    assert!(
        seen[1].starts_with("POST /v1/chat/completions?autoload=false HTTP/1.1"),
        "{seen:?}"
    );
    assert!(seen[1].contains("\"model\":\"qa-chat-model\""));
    assert!(seen
        .iter()
        .all(|s| !s.contains("/models/load") && !s.contains("/load")));
}

async fn router_models(router: &crate::model_maint::router::Router) -> Vec<Value> {
    let reply = router.models(None).await.unwrap();
    crate::model_maint::router::rows(&reply.body)
        .cloned()
        .unwrap()
}

#[test]
fn busy_counts_leases_and_the_quiet_window() {
    let held = Arc::new(AtomicUsize::new(0));
    let mock = Mock::new(vec![], json!({}), Duration::ZERO);
    let (_d, svc) = service(mock, Arc::clone(&held));
    let now = 1_000_000;
    assert!(!svc.busy(now));
    svc.note_interactive(now);
    assert!(svc.busy(now + 100));
    assert!(!svc.busy(now + 151));
    held.store(2, Ordering::SeqCst);
    assert!(svc.busy(now + 10_000));
}

#[tokio::test]
async fn with_no_model_the_model_list_is_asked_with_backoff_then_the_run_fails() {
    let rows = vec![json!({"id": "qa-other-model", "status": {"value": "unloaded"}})];
    let mock = Mock::new(
        rows.clone(),
        answer(&good_brief(), "qa-other-model", 1, 1),
        Duration::from_millis(1),
    );
    let looks = Arc::new(Mutex::new(Vec::<Instant>::new()));
    let seen = Arc::clone(&looks);
    *mock.on_models.lock().unwrap() = Some(Box::new(move |_| {
        seen.lock().unwrap().push(Instant::now());
    }));
    // 10, 20, 40, 40 ms apart at least (a busy machine only makes them longer): a plain 10 ms poll, or no
    // second look at all, fails here. How many looks fit into a fixed time would depend on the machine.
    let (_d, svc) = service(Arc::clone(&mock), Arc::new(AtomicUsize::new(0)));
    let id = start(&svc);
    until("five looks", || {
        let run = svc.store.run(A, &id).unwrap().unwrap();
        assert!(run.active(), "the run ended: {:?}", run.error_code);
        looks.lock().unwrap().len() >= 5
    })
    .await;
    let at = looks.lock().unwrap().clone();
    for (n, least) in [10u64, 20, 40, 40].into_iter().enumerate() {
        let gap = at[n + 1].duration_since(at[n]);
        assert!(
            gap >= Duration::from_millis(least),
            "look {} came {gap:?} after the one before, not {least} ms",
            n + 2
        );
    }
    assert_eq!(svc.cancel(A, &id, "user").as_deref(), Some("cancelled"));

    // A run whose wait for a model has a limit fails at it, and says so.
    let mock = Mock::new(
        rows,
        answer(&good_brief(), "qa-other-model", 1, 1),
        Duration::from_millis(1),
    );
    let (_d, svc) = service_timed(
        Arc::clone(&mock),
        Arc::new(AtomicUsize::new(0)),
        Timing {
            no_model_max: Duration::from_millis(400),
            ..timing()
        },
    );
    let began = Instant::now();
    let id = start(&svc);
    until("failed", || state(&svc, &id) == "failed").await;
    // Looks 10, 20 and then 40 ms apart at least: this many fit into the time it really took, never more.
    let most = began.elapsed().as_millis() / 40 + 3;
    let made = mock.model_calls.load(Ordering::SeqCst);
    assert!(
        made >= 2 && made as u128 <= most,
        "{made} looks at the model list, at most {most} fit"
    );
    let run = svc.store.run(A, &id).unwrap().unwrap();
    assert_eq!(run.error_code.as_deref(), Some("no-model"));
    assert_eq!(mock.complete_calls.load(Ordering::SeqCst), 0);
    let feed = svc.store.feed(A, None, None, 10).unwrap();
    assert!(feed.iter().any(|f| f.title == "The brief did not finish"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_run_waiting_for_a_model_does_not_hold_the_slot() {
    let rows = vec![json!({"id": "qa-other-model", "status": {"value": "unloaded"}})];
    let mock = Mock::new(
        rows,
        answer(&good_brief(), "qa-chat-model", 5, 5),
        Duration::from_millis(1),
    );
    let (_d, svc) = service(Arc::clone(&mock), Arc::new(AtomicUsize::new(0)));
    let first = start(&svc);
    until("waiting for a model", || {
        svc.store.run(A, &first).unwrap().unwrap().reason.as_deref() == Some("no-model")
    })
    .await;
    let second = svc.create(A, "Daily brief").unwrap().unwrap();
    // Only now does a model show up: the superseded run cannot have used it.
    *mock.rows.lock().unwrap() = chat_rows();
    assert_eq!(state(&svc, &first), "cancelled");
    assert_eq!(
        svc.store
            .run(A, &first)
            .unwrap()
            .unwrap()
            .error_code
            .as_deref(),
        Some("superseded")
    );
    until("second done", || state(&svc, &second) == "done").await;
}

#[tokio::test]
async fn a_run_that_is_busy_or_working_still_holds_the_slot() {
    let held = Arc::new(AtomicUsize::new(1));
    let mock = Mock::new(
        chat_rows(),
        answer(&good_brief(), "qa-chat-model", 5, 5),
        Duration::from_millis(1),
    );
    let (_d, svc) = service(Arc::clone(&mock), Arc::clone(&held));
    let first = start(&svc);
    until("busy", || {
        svc.store.run(A, &first).unwrap().unwrap().reason.as_deref() == Some("busy")
    })
    .await;
    assert_eq!(
        svc.create(A, "Daily brief").unwrap(),
        Err(server_agents::Refusal::Busy)
    );
    assert_eq!(state(&svc, &first), "queued");
    held.store(0, Ordering::SeqCst);
    until("done", || state(&svc, &first) == "done").await;
}

#[tokio::test]
async fn a_user_the_administrator_no_longer_allows_is_stopped_before_the_next_step() {
    let held = Arc::new(AtomicUsize::new(1));
    let mock = Mock::new(
        chat_rows(),
        answer(&good_brief(), "qa-chat-model", 5, 5),
        Duration::from_millis(1),
    );
    let (_d, svc) = service(Arc::clone(&mock), Arc::clone(&held));
    let id = start(&svc);
    until("busy", || {
        svc.store.run(A, &id).unwrap().unwrap().reason.as_deref() == Some("busy")
    })
    .await;
    // The administrator takes the account off the list while the run waits.
    svc.store
        .put_admin(&server_agents::Admin {
            enabled: true,
            allowed_users: vec!["qa-someone-else".to_owned()],
            ..server_agents::Admin::default()
        })
        .unwrap();
    held.store(0, Ordering::SeqCst);
    until("cancelled", || state(&svc, &id) == "cancelled").await;
    assert_eq!(mock.complete_calls.load(Ordering::SeqCst), 0);
    assert!(svc.store.feed(A, None, None, 10).unwrap().is_empty());
}

#[tokio::test]
async fn the_admin_stop_cancels_the_runs_and_stays_stopped() {
    let mock = Mock::new(
        chat_rows(),
        answer(&good_brief(), "qa-chat-model", 5, 5),
        NEVER,
    );
    let (_d, svc) = service(Arc::clone(&mock), Arc::new(AtomicUsize::new(0)));
    let id = start(&svc);
    until("completion in flight", || {
        mock.complete_calls.load(Ordering::SeqCst) == 1
    })
    .await;
    assert_eq!(svc.stop_all("qa-admin").unwrap(), 1);
    until("dropped", || mock.dropped.load(Ordering::SeqCst) == 1).await;
    assert_eq!(state(&svc, &id), "cancelled");
    let admin = svc.store.admin().unwrap();
    assert!(!admin.enabled, "the stop persists: agents stay off");
    assert!(!admin.allows(A));
    assert_eq!(admin.allowed_users, vec![A.to_owned()], "the list is kept");
}

#[tokio::test]
async fn a_second_front_starting_does_not_interrupt_the_first_fronts_run() {
    let mock = Mock::new(
        chat_rows(),
        answer(&good_brief(), "qa-chat-model", 5, 5),
        Duration::from_millis(300),
    );
    let (d, svc) = service(Arc::clone(&mock), Arc::new(AtomicUsize::new(0)));
    let id = svc.create(A, "Daily brief").unwrap().unwrap();
    until("completion in flight", || {
        mock.complete_calls.load(Ordering::SeqCst) == 1
    })
    .await;
    // A second front opens the same data directory (a cutover) while the first one's run is live.
    let second = Service::new(
        Arc::new(Store::open(d.path()).unwrap()),
        None,
        timing(),
        Arc::new(|| 0),
        Some(d.path().join(LOCK_FILE)),
    );
    assert_eq!(state(&second, &id), "running", "not marked interrupted");
    until("done", || state(&svc, &id) == "done").await;
    assert_eq!(
        svc.store.feed(A, None, None, 10).unwrap().len(),
        1,
        "the brief was posted"
    );
}

#[tokio::test]
async fn a_front_that_holds_no_run_recovers_the_runs_a_dead_front_left() {
    let d = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open(d.path()).unwrap());
    allow(&store);
    let now = crate::identity::now_ms();
    // One run was working when the process died; one was waiting for a model and never started.
    let working = store
        .create_run(A, "brief", "manual", BRIEF_CHANNEL, "t", now)
        .unwrap()
        .unwrap();
    assert!(store.set_state(A, &working, "running", None, now).unwrap());
    let svc = Service::new(
        Arc::clone(&store),
        None,
        timing(),
        Arc::new(|| 0),
        Some(d.path().join(LOCK_FILE)),
    );
    assert_eq!(state(&svc, &working), "interrupted");
}

#[tokio::test]
async fn a_task_that_was_waiting_for_a_model_runs_again_after_a_restart() {
    let d = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open(d.path()).unwrap());
    allow(&store);
    let id = store
        .create_run(
            A,
            "brief",
            "manual",
            BRIEF_CHANNEL,
            "t",
            crate::identity::now_ms(),
        )
        .unwrap()
        .unwrap();
    let mock = Mock::new(
        chat_rows(),
        answer(&good_brief(), "qa-chat-model", 5, 5),
        Duration::ZERO,
    );
    let svc = Service::new(
        Arc::clone(&store),
        Some(mock as Arc<dyn Engine>),
        timing(),
        Arc::new(|| 0),
        Some(d.path().join(LOCK_FILE)),
    );
    assert_eq!(
        state(&svc, &id),
        "queued",
        "a run that never started is not lost by the restart"
    );
    svc.resume_waiting();
    until("the resumed run finishes", || state(&svc, &id) == "done").await;
}

#[tokio::test]
async fn a_stale_queued_task_from_an_old_backup_is_held_not_resumed() {
    let d = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open(d.path()).unwrap());
    allow(&store);
    let stale_created = crate::identity::now_ms() - server_agents::STALE_RESUME_MAX_AGE_MS - 60_000;
    let id = store
        .create_run(A, "brief", "manual", BRIEF_CHANNEL, "stale", stale_created)
        .unwrap()
        .unwrap();
    let mock = Mock::new(
        chat_rows(),
        answer(&good_brief(), "qa-chat-model", 5, 5),
        Duration::ZERO,
    );
    let svc = Service::new(
        Arc::clone(&store),
        Some(Arc::clone(&mock) as Arc<dyn Engine>),
        timing(),
        Arc::new(|| 0),
        Some(d.path().join(LOCK_FILE)),
    );
    let row = svc.store.run(A, &id).unwrap().unwrap();
    assert_eq!(
        row.state, "interrupted",
        "a stale queued run must not auto-resume on boot"
    );
    assert_eq!(
        row.reason.as_deref(),
        Some(server_agents::STALE_BACKUP_REASON)
    );
    svc.resume_waiting();
    tokio::task::yield_now().await;
    assert_eq!(
        mock.complete_calls.load(Ordering::SeqCst),
        0,
        "stale queued run must never invoke the engine"
    );
}

struct SeqMock {
    store: Arc<Store>,
    users: Vec<&'static str>,
    delay: Duration,
    in_flight: Arc<AtomicUsize>,
    max_in_flight: AtomicUsize,
    complete_calls: AtomicUsize,
    order: Mutex<Vec<(String, String)>>,
}

impl SeqMock {
    fn new(store: Arc<Store>, users: Vec<&'static str>, delay: Duration) -> Arc<Self> {
        Arc::new(Self {
            store,
            users,
            delay,
            in_flight: Arc::new(AtomicUsize::new(0)),
            max_in_flight: AtomicUsize::new(0),
            complete_calls: AtomicUsize::new(0),
            order: Mutex::new(Vec::new()),
        })
    }
}

impl Engine for SeqMock {
    fn models(&self) -> BoxFut<'_, Option<Vec<Value>>> {
        let rows = chat_rows();
        Box::pin(async move { Some(rows) })
    }
    fn complete(&self, _body: Value, _timeout: Duration) -> BoxFut<'_, Result<Value, ()>> {
        let cur = self.in_flight.fetch_add(1, Ordering::SeqCst) + 1;
        self.max_in_flight.fetch_max(cur, Ordering::SeqCst);
        self.complete_calls.fetch_add(1, Ordering::SeqCst);
        let mut active = Vec::new();
        for u in &self.users {
            if let Ok(runs) = self.store.runs(u, Some("running"), Some(false), 10) {
                for r in runs {
                    active.push((r.user_id, r.id));
                }
            }
        }
        assert_eq!(
            active.len(),
            1,
            "single-active-run lock must permit at most one running task at a time: {active:?}"
        );
        self.order.lock().unwrap().push(active.remove(0));
        let delay = self.delay;
        let in_flight = Arc::clone(&self.in_flight);
        Box::pin(async move {
            tokio::time::sleep(delay).await;
            in_flight.fetch_sub(1, Ordering::SeqCst);
            Ok(answer(&good_brief(), "qa-chat-model", 5, 5))
        })
    }
}

fn allow_users(store: &Store, users: &[&str]) {
    store
        .put_admin(&server_agents::Admin {
            enabled: true,
            allowed_users: users.iter().map(|u| (*u).to_owned()).collect(),
            ..server_agents::Admin::default()
        })
        .unwrap();
}

#[tokio::test]
async fn restart_resumes_two_users_queued_tasks_sequentially_in_fifo_order() {
    const B: &str = "qa-user-b";
    let d = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open(d.path()).unwrap());
    allow_users(&store, &[A, B]);
    let now = crate::identity::now_ms();
    let id_a = store
        .create_run(A, "brief", "manual", BRIEF_CHANNEL, "user-a", now - 20_000)
        .unwrap()
        .unwrap();
    let id_b = "000000000000000000000000000000b1".to_owned();
    let db = server_store::rusqlite::Connection::open(d.path().join(server_agents::FILE)).unwrap();
    db.execute(
        "INSERT INTO runs(id,user_id,agent_id,trig,kind,state,channel,title,created_at) \
         VALUES(?1,?2,'default','manual','brief','queued',?3,'user-b',?4)",
        server_store::rusqlite::params![id_b, B, BRIEF_CHANNEL, now - 10_000],
    )
    .unwrap();
    drop(db);

    let mock = SeqMock::new(Arc::clone(&store), vec![A, B], Duration::from_millis(25));
    let svc = Service::new(
        Arc::clone(&store),
        Some(Arc::clone(&mock) as Arc<dyn Engine>),
        timing(),
        Arc::new(|| 0),
        Some(d.path().join(LOCK_FILE)),
    );
    assert_eq!(svc.store.run(A, &id_a).unwrap().unwrap().state, "queued");
    assert_eq!(svc.store.run(B, &id_b).unwrap().unwrap().state, "queued");

    svc.resume_waiting();
    until("both users' resumed runs finish", || {
        svc.store
            .run(A, &id_a)
            .unwrap()
            .is_some_and(|r| r.state == "done")
            && svc
                .store
                .run(B, &id_b)
                .unwrap()
                .is_some_and(|r| r.state == "done")
    })
    .await;

    assert_eq!(mock.complete_calls.load(Ordering::SeqCst), 2);
    assert_eq!(
        mock.max_in_flight.load(Ordering::SeqCst),
        1,
        "resumed runs must never overlap concurrently"
    );
    assert_eq!(
        *mock.order.lock().unwrap(),
        vec![(A.to_owned(), id_a), (B.to_owned(), id_b)],
        "resumed runs must execute sequentially in FIFO created_at order"
    );
}

#[tokio::test]
async fn restart_resumes_two_fresh_users_and_holds_stale_backup_run() {
    const B: &str = "qa-user-b";
    let d = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open(d.path()).unwrap());
    allow_users(&store, &[A, B]);
    let now = crate::identity::now_ms();
    let stale_id = store
        .create_run(
            A,
            "brief",
            "manual",
            BRIEF_CHANNEL,
            "stale",
            now - server_agents::STALE_RESUME_MAX_AGE_MS - 60_000,
        )
        .unwrap()
        .unwrap();
    let fresh_a = "000000000000000000000000000000a2".to_owned();
    let fresh_b = "000000000000000000000000000000b2".to_owned();
    let db = server_store::rusqlite::Connection::open(d.path().join(server_agents::FILE)).unwrap();
    db.execute(
        "INSERT INTO runs(id,user_id,agent_id,trig,kind,state,channel,title,created_at) \
         VALUES(?1,?2,'default','manual','brief','queued',?3,'fresh-a',?4)",
        server_store::rusqlite::params![fresh_a, A, BRIEF_CHANNEL, now - 15_000],
    )
    .unwrap();
    db.execute(
        "INSERT INTO runs(id,user_id,agent_id,trig,kind,state,channel,title,created_at) \
         VALUES(?1,?2,'default','manual','brief','queued',?3,'fresh-b',?4)",
        server_store::rusqlite::params![fresh_b, B, BRIEF_CHANNEL, now - 5_000],
    )
    .unwrap();
    drop(db);

    let mock = SeqMock::new(Arc::clone(&store), vec![A, B], Duration::from_millis(20));
    let svc = Service::new(
        Arc::clone(&store),
        Some(Arc::clone(&mock) as Arc<dyn Engine>),
        timing(),
        Arc::new(|| 0),
        Some(d.path().join(LOCK_FILE)),
    );
    let stale_row = svc.store.run(A, &stale_id).unwrap().unwrap();
    assert_eq!(stale_row.state, "interrupted");
    assert_eq!(
        stale_row.reason.as_deref(),
        Some(server_agents::STALE_BACKUP_REASON)
    );
    assert_eq!(svc.store.run(A, &fresh_a).unwrap().unwrap().state, "queued");
    assert_eq!(svc.store.run(B, &fresh_b).unwrap().unwrap().state, "queued");

    svc.resume_waiting();
    until("both fresh resumed runs finish", || {
        svc.store
            .run(A, &fresh_a)
            .unwrap()
            .is_some_and(|r| r.state == "done")
            && svc
                .store
                .run(B, &fresh_b)
                .unwrap()
                .is_some_and(|r| r.state == "done")
    })
    .await;

    assert_eq!(mock.complete_calls.load(Ordering::SeqCst), 2);
    assert_eq!(mock.max_in_flight.load(Ordering::SeqCst), 1);
    assert_eq!(
        *mock.order.lock().unwrap(),
        vec![(A.to_owned(), fresh_a), (B.to_owned(), fresh_b)]
    );
    let stale_after = svc.store.run(A, &stale_id).unwrap().unwrap();
    assert_eq!(stale_after.state, "interrupted");
    assert_eq!(
        stale_after.reason.as_deref(),
        Some(server_agents::STALE_BACKUP_REASON)
    );
}

fn test_task_spec(prompt: &str) -> TaskSpec {
    serde_json::from_value(json!({
        "prompt": prompt,
        "harness": "h",
        "effort": "low",
        "approval": "never"
    }))
    .unwrap()
}

type OnComplete = Box<dyn FnMut(usize) + Send>;

struct HookSeqMock {
    store: Arc<Store>,
    users: Vec<&'static str>,
    delay: Duration,
    in_flight: Arc<AtomicUsize>,
    max_in_flight: AtomicUsize,
    complete_calls: AtomicUsize,
    order: Mutex<Vec<(String, String)>>,
    on_complete: Mutex<Option<OnComplete>>,
}

impl HookSeqMock {
    fn new(
        store: Arc<Store>,
        users: Vec<&'static str>,
        delay: Duration,
        on_complete: OnComplete,
    ) -> Arc<Self> {
        Arc::new(Self {
            store,
            users,
            delay,
            in_flight: Arc::new(AtomicUsize::new(0)),
            max_in_flight: AtomicUsize::new(0),
            complete_calls: AtomicUsize::new(0),
            order: Mutex::new(Vec::new()),
            on_complete: Mutex::new(Some(on_complete)),
        })
    }
}

impl Engine for HookSeqMock {
    fn models(&self) -> BoxFut<'_, Option<Vec<Value>>> {
        let rows = chat_rows();
        Box::pin(async move { Some(rows) })
    }
    fn complete(&self, _body: Value, _timeout: Duration) -> BoxFut<'_, Result<Value, ()>> {
        let cur = self.in_flight.fetch_add(1, Ordering::SeqCst) + 1;
        self.max_in_flight.fetch_max(cur, Ordering::SeqCst);
        let call_num = self.complete_calls.fetch_add(1, Ordering::SeqCst) + 1;
        let mut active = Vec::new();
        for u in &self.users {
            if let Ok(runs) = self.store.runs(u, Some("running"), Some(false), 10) {
                for r in runs {
                    active.push((r.user_id, r.id));
                }
            }
        }
        assert_eq!(active.len(), 1);
        self.order.lock().unwrap().push(active.remove(0));
        let cb_opt = self.on_complete.lock().unwrap().take();
        if let Some(mut cb) = cb_opt {
            cb(call_num);
            *self.on_complete.lock().unwrap() = Some(cb);
        }
        let delay = self.delay;
        let in_flight = Arc::clone(&self.in_flight);
        Box::pin(async move {
            tokio::time::sleep(delay).await;
            in_flight.fetch_sub(1, Ordering::SeqCst);
            Ok(answer(&good_brief(), "qa-chat-model", 5, 5))
        })
    }
}

#[tokio::test]
async fn restart_resume_holds_lock_across_drain_blocking_live_create() {
    const B: &str = "qa-user-b";
    const C: &str = "qa-user-c";
    let d = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open(d.path()).unwrap());
    allow_users(&store, &[A, B, C]);
    let now = crate::identity::now_ms();
    let id_a = store
        .create_run(A, "brief", "manual", BRIEF_CHANNEL, "user-a", now - 20_000)
        .unwrap()
        .unwrap();
    let id_b = "000000000000000000000000000000c1".to_owned();
    let db = server_store::rusqlite::Connection::open(d.path().join(server_agents::FILE)).unwrap();
    db.execute(
        "INSERT INTO runs(id,user_id,agent_id,trig,kind,state,channel,title,created_at) \
         VALUES(?1,?2,'default','manual','brief','queued',?3,'user-b',?4)",
        server_store::rusqlite::params![id_b, B, BRIEF_CHANNEL, now - 10_000],
    )
    .unwrap();
    drop(db);

    let mock = SeqMock::new(Arc::clone(&store), vec![A, B, C], Duration::from_millis(30));
    let svc = Service::new(
        Arc::clone(&store),
        Some(Arc::clone(&mock) as Arc<dyn Engine>),
        timing(),
        Arc::new(|| 0),
        Some(d.path().join(LOCK_FILE)),
    );

    // Even between Service::new and resume_waiting(), the runner lock stays held so a live
    // create_task_triggered cannot call store.recover(now) and wipe the kept runs.
    let early = svc.create_task_triggered(C, "early", test_task_spec("hi"), "manual");
    assert!(
        matches!(early, Ok(Err(server_agents::Refusal::Busy))),
        "live create before resume_waiting must get Busy, got {early:?}"
    );
    assert_eq!(svc.store.run(A, &id_a).unwrap().unwrap().state, "queued");
    assert_eq!(svc.store.run(B, &id_b).unwrap().unwrap().state, "queued");

    let stop_hammer = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let stop_flag = Arc::clone(&stop_hammer);
    let svc_hammer = Arc::clone(&svc);
    let hammer_a = id_a.clone();
    let hammer_b = id_b.clone();
    let attempts = Arc::new(AtomicUsize::new(0));
    let attempts_bg = Arc::clone(&attempts);
    let hammer = tokio::spawn(async move {
        while !stop_flag.load(Ordering::SeqCst) {
            let s = Arc::clone(&svc_hammer);
            let res = tokio::task::spawn_blocking(move || {
                s.create_task_triggered(C, "during-drain", test_task_spec("hi"), "manual")
            })
            .await
            .unwrap();
            match res {
                Ok(Err(server_agents::Refusal::Busy)) => {
                    attempts_bg.fetch_add(1, Ordering::SeqCst);
                }
                Ok(Ok(extra_id)) => {
                    // Only allowed once the drain loop finished both resumed runs and released
                    // the lock; never allowed to interrupt a queued resumed run.
                    let sa = svc_hammer.store.run(A, &hammer_a).unwrap().unwrap().state;
                    let sb = svc_hammer.store.run(B, &hammer_b).unwrap().unwrap().state;
                    assert_eq!(
                        (sa.as_str(), sb.as_str()),
                        ("done", "done"),
                        "live create slipped in before both resumed runs completed"
                    );
                    let _ = svc_hammer.cancel(C, &extra_id, "test");
                    break;
                }
                other => panic!("unexpected live create result during drain: {other:?}"),
            }
            tokio::task::yield_now().await;
        }
    });

    svc.resume_waiting();
    until(
        "both resumed runs finish under concurrent create load",
        || {
            svc.store
                .run(A, &id_a)
                .unwrap()
                .is_some_and(|r| r.state == "done")
                && svc
                    .store
                    .run(B, &id_b)
                    .unwrap()
                    .is_some_and(|r| r.state == "done")
        },
    )
    .await;
    stop_hammer.store(true, Ordering::SeqCst);
    hammer.await.unwrap();

    assert!(attempts.load(Ordering::SeqCst) > 0);
    assert_eq!(mock.max_in_flight.load(Ordering::SeqCst), 1);
    let order = mock.order.lock().unwrap().clone();
    assert!(
        order.len() >= 2,
        "both resumed runs must execute, got {order:?}"
    );
    assert_eq!(
        &order[..2],
        &[(A.to_owned(), id_a), (B.to_owned(), id_b)],
        "resumed runs must finish in FIFO order before any post-drain live run starts"
    );
    for (u, _) in &order[2..] {
        assert_eq!(u, C);
    }

    // Once the drain finishes, the runner flock must be released cleanly.
    let lock_path = d.path().join(LOCK_FILE);
    until("runner lock released after drain finishes", || {
        open_lock(&lock_path, Duration::ZERO).is_ok()
    })
    .await;
}

#[tokio::test]
async fn restart_resume_skips_run_cancelled_while_waiting_behind_earlier_run() {
    const B: &str = "qa-user-b";
    let d = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open(d.path()).unwrap());
    allow_users(&store, &[A, B]);
    let now = crate::identity::now_ms();
    let id_a = store
        .create_run(A, "brief", "manual", BRIEF_CHANNEL, "user-a", now - 20_000)
        .unwrap()
        .unwrap();
    let id_b = "000000000000000000000000000000c2".to_owned();
    let db = server_store::rusqlite::Connection::open(d.path().join(server_agents::FILE)).unwrap();
    db.execute(
        "INSERT INTO runs(id,user_id,agent_id,trig,kind,state,channel,title,created_at) \
         VALUES(?1,?2,'default','manual','brief','queued',?3,'user-b',?4)",
        server_store::rusqlite::params![id_b, B, BRIEF_CHANNEL, now - 10_000],
    )
    .unwrap();
    drop(db);

    let svc_slot: Arc<Mutex<Option<Arc<Service>>>> = Arc::new(Mutex::new(None));
    let svc_ref = Arc::clone(&svc_slot);
    let cancel_id = id_b.clone();
    let mock = HookSeqMock::new(
        Arc::clone(&store),
        vec![A, B],
        Duration::from_millis(20),
        Box::new(move |call_num| {
            if call_num == 1 {
                if let Some(svc) = svc_ref.lock().unwrap().as_ref() {
                    let _ = svc.cancel(B, &cancel_id, "user");
                }
            }
        }),
    );
    let svc = Service::new(
        Arc::clone(&store),
        Some(Arc::clone(&mock) as Arc<dyn Engine>),
        timing(),
        Arc::new(|| 0),
        Some(d.path().join(LOCK_FILE)),
    );
    *svc_slot.lock().unwrap() = Some(Arc::clone(&svc));

    svc.resume_waiting();
    until("first resumed run finishes", || {
        svc.store
            .run(A, &id_a)
            .unwrap()
            .is_some_and(|r| r.state == "done")
    })
    .await;
    let lock_path = d.path().join(LOCK_FILE);
    until("runner lock released after drain finishes", || {
        open_lock(&lock_path, Duration::ZERO).is_ok()
    })
    .await;

    assert_eq!(mock.complete_calls.load(Ordering::SeqCst), 1);
    let row_b = svc.store.run(B, &id_b).unwrap().unwrap();
    assert_eq!(row_b.state, "cancelled");
    assert_eq!(row_b.error_code.as_deref(), Some("user"));
    assert!(
        svc.store
            .audit_entries(B, None, 10)
            .unwrap()
            .iter()
            .all(|e| { e.run_id.as_deref() != Some(id_b.as_str()) || e.action != "run.resume" }),
        "cancelled waiting run must not be audited as run.resume"
    );
}

#[tokio::test]
async fn restart_resume_continues_and_marks_failed_when_earlier_run_panics() {
    const B: &str = "qa-user-b";
    let d = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open(d.path()).unwrap());
    allow_users(&store, &[A, B]);
    let now = crate::identity::now_ms();
    let id_a = store
        .create_run(A, "brief", "manual", BRIEF_CHANNEL, "panics", now - 20_000)
        .unwrap()
        .unwrap();
    let id_b = "000000000000000000000000000000c3".to_owned();
    let db = server_store::rusqlite::Connection::open(d.path().join(server_agents::FILE)).unwrap();
    db.execute(
        "INSERT INTO runs(id,user_id,agent_id,trig,kind,state,channel,title,created_at) \
         VALUES(?1,?2,'default','manual','brief','queued',?3,'after-panic',?4)",
        server_store::rusqlite::params![id_b, B, BRIEF_CHANNEL, now - 10_000],
    )
    .unwrap();
    drop(db);

    let mock = HookSeqMock::new(
        Arc::clone(&store),
        vec![A, B],
        Duration::from_millis(10),
        Box::new(|call_num| {
            assert!(call_num != 1, "simulated panic in first resumed run");
        }),
    );
    let svc = Service::new(
        Arc::clone(&store),
        Some(Arc::clone(&mock) as Arc<dyn Engine>),
        timing(),
        Arc::new(|| 0),
        Some(d.path().join(LOCK_FILE)),
    );

    svc.resume_waiting();
    until("second resumed run finishes after first panics", || {
        svc.store
            .run(B, &id_b)
            .unwrap()
            .is_some_and(|r| r.state == "done")
    })
    .await;
    let lock_path = d.path().join(LOCK_FILE);
    until("runner lock released after panic recovery drain", || {
        open_lock(&lock_path, Duration::ZERO).is_ok()
    })
    .await;

    let row_a = svc.store.run(A, &id_a).unwrap().unwrap();
    assert_eq!(row_a.state, "failed");
    assert_eq!(row_a.error_code.as_deref(), Some("panic"));
    assert!(
        !svc.cancels.lock().unwrap().contains_key(&id_a),
        "panicked run must be cleaned out of cancels map"
    );
    assert_eq!(mock.complete_calls.load(Ordering::SeqCst), 2);
}

#[test]
fn an_in_flight_request_keeps_the_engine_busy_until_it_ends() {
    let mock = Mock::new(vec![], json!({}), Duration::ZERO);
    let (_d, svc) = service(mock, Arc::new(AtomicUsize::new(0)));
    let long = crate::identity::now_ms() + 10 * 60_000;
    let guard = svc.interactive_guard();
    assert!(svc.busy(long), "a long stream is still being answered");
    drop(guard);
    assert!(
        svc.busy(crate::identity::now_ms()),
        "the quiet window starts at its end"
    );
    assert!(!svc.busy(long), "quiet again later");
    // A refused request (no model work) leaves no quiet window behind.
    let mut refused = svc.interactive_guard();
    refused.set_quiet(false);
    drop(refused);
    assert!(!svc.busy(crate::identity::now_ms() + 10 * 60_000));
}

#[tokio::test]
async fn an_account_taken_off_the_list_while_the_model_answers_stops_the_call() {
    let mock = Mock::new(
        chat_rows(),
        answer(&good_brief(), "qa-chat-model", 5, 5),
        NEVER,
    );
    let (_d, svc) = service(Arc::clone(&mock), Arc::new(AtomicUsize::new(0)));
    let id = start(&svc);
    until("completion in flight", || {
        mock.complete_calls.load(Ordering::SeqCst) == 1
    })
    .await;
    // Another front's admin stop only changes the store: no signal reaches this process.
    svc.store.stop_all(crate::identity::now_ms()).unwrap();
    until("dropped", || mock.dropped.load(Ordering::SeqCst) == 1).await;
    until("ended", || state(&svc, &id) == "cancelled").await;
    assert!(svc.store.feed(A, None, None, 10).unwrap().is_empty());
}

#[tokio::test]
async fn a_refused_ask_does_not_cancel_a_run_that_waits_for_a_model() {
    let rows = vec![json!({"id": "qa-other-model", "status": {"value": "unloaded"}})];
    let mock = Mock::new(
        rows,
        answer(&good_brief(), "qa-chat-model", 5, 5),
        Duration::from_millis(1),
    );
    let (_d, svc) = service(Arc::clone(&mock), Arc::new(AtomicUsize::new(0)));
    let first = start(&svc);
    until("waiting for a model", || {
        svc.store.run(A, &first).unwrap().unwrap().reason.as_deref() == Some("no-model")
    })
    .await;
    svc.store
        .put_admin(&server_agents::Admin {
            enabled: true,
            allowed_users: vec![A.to_owned(), "qa-user-b".to_owned()],
            ..server_agents::Admin::default()
        })
        .unwrap();
    let mut paused = svc.store.settings("qa-user-b").unwrap();
    paused.paused = true;
    svc.store.put_settings("qa-user-b", &paused).unwrap();
    assert_eq!(
        svc.create("qa-user-b", "Daily brief").unwrap(),
        Err(server_agents::Refusal::Paused)
    );
    assert_eq!(
        state(&svc, &first),
        "queued",
        "the waiting run is untouched"
    );
    svc.cancel(A, &first, "user");
}

#[tokio::test]
async fn orphans_a_dead_front_left_are_recovered_when_the_lock_comes_free() {
    let mock = Mock::new(
        chat_rows(),
        answer(&good_brief(), "qa-chat-model", 5, 5),
        Duration::from_millis(1),
    );
    let d = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open(d.path()).unwrap());
    allow(&store);
    let orphan = store
        .create_run(
            A,
            "brief",
            "manual",
            BRIEF_CHANNEL,
            "t",
            crate::identity::now_ms(),
        )
        .unwrap()
        .unwrap();
    // Another front is alive (holds the lock) when this one starts: no recovery, the run stays.
    let other = open_lock(&d.path().join(LOCK_FILE), Duration::ZERO).unwrap();
    let svc = Service::new(
        Arc::clone(&store),
        Some(mock as Arc<dyn Engine>),
        timing(),
        Arc::new(|| 0),
        Some(d.path().join(LOCK_FILE)),
    );
    assert_eq!(state(&svc, &orphan), "queued");
    assert_eq!(
        svc.create(A, "Daily brief").unwrap(),
        Err(server_agents::Refusal::Busy),
        "a live front's run holds the slot"
    );
    // That front dies: the next ask finds the lock free, recovers its run and goes ahead.
    drop(other);
    let id = svc.create(A, "Daily brief").unwrap().unwrap();
    assert_eq!(state(&svc, &orphan), "interrupted");
    until("done", || state(&svc, &id) == "done").await;
}

/// #3869 review: a run with no client time says "not stated" (never a made-up one), and the zone is the
/// requester's, not the server's.
#[test]
fn a_run_without_a_client_time_says_so_and_states_the_requesters_zone() {
    const T: i64 = 1_797_240_063_000;
    let mut body = request_body("m", &brief::Facts::default());
    stamp_run_body(&mut body, None, T, T + 1_000, "Australia/Sydney");
    let text = body["messages"][1]["content"].as_str().unwrap();
    assert!(text.starts_with("Turn times (Australia/Sydney, UTC+11:00): sent not stated (the client sent no time); received 2026-12-14 20:21:03 +11:00;"), "{text}");
    // A client time more than five minutes off is not used either.
    let mut body = request_body("m", &brief::Facts::default());
    stamp_run_body(&mut body, Some(T - 3_600_000), T, T, "UTC");
    assert!(body["messages"][1]["content"]
        .as_str()
        .unwrap()
        .contains("differs from the server's by more than 5 minutes"));
}

/// A task a schedule starts is recorded with the trigger `schedule`; one a person starts stays `manual`.
#[tokio::test]
async fn a_scheduled_task_is_recorded_with_the_schedule_trigger() {
    let mock = Mock::new(
        chat_rows(),
        answer("{}", "qa-chat-model", 1, 1),
        Duration::from_millis(5),
    );
    let (_d, svc) = service(Arc::clone(&mock), Arc::new(AtomicUsize::new(0)));
    let spec = || -> TaskSpec {
        serde_json::from_value(json!({"prompt": "water the plants", "harness": "auto", "effort": "low", "approval": "ask"})).unwrap()
    };
    // Through the scheduler's own start path, as the ticker does it.
    let due = crate::agent_schedules::Due {
        user: A.to_owned(),
        id: "s1".to_owned(),
        kind: "task".to_owned(),
        title: "Scheduled".to_owned(),
        prompt: "water the plants".to_owned(),
        timezone: "America/New_York".to_owned(),
        channel: None,
        channel_id: None,
        due_at_ms: 0,
        slot: String::new(),
    };
    let svc2 = Arc::clone(&svc);
    let result = tokio::task::spawn_blocking(move || start_scheduled(&svc2, &due))
        .await
        .unwrap();
    assert_eq!(result, "started");
    let runs = svc.store.runs(A, None, None, 10).unwrap();
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0].trigger, "schedule");
    let id = runs[0].id.clone();
    until("finished", || {
        state(&svc, &id) != "queued" && state(&svc, &id) != "running"
    })
    .await;
    let by_hand = svc.create_task(A, "By hand", spec()).unwrap().unwrap();
    assert_eq!(
        svc.store.run(A, &by_hand).unwrap().unwrap().trigger,
        "manual"
    );
}

/// The ticker's step: a store that cannot be read moves nothing (the mark stays, nothing is saved, nothing fires), and
/// the failure is logged once per streak.
#[test]
fn a_failed_store_read_keeps_the_ticker_mark_and_is_logged_once_per_streak() {
    use crate::agents_routes::SchedulerState;
    let d = tempfile::tempdir().unwrap();
    let file = d.path().join("agents-schedules.json");
    std::fs::write(&file, b"{not json").unwrap();
    let mut state = SchedulerState {
        fired: Default::default(),
        last_tick_ms: Some(1_000),
        pending: Vec::new(),
    };
    let mut failing = false;
    assert!(schedule_tick(d.path(), &mut state, 5_000_000, &mut failing, |_| false).is_none());
    assert_eq!(state.last_tick_ms, Some(1_000), "the mark did not move");
    assert!(failing);
    assert!(
        crate::agents_routes::load_scheduler_state(d.path())
            .last_tick_ms
            .is_none(),
        "nothing saved"
    );
    assert!(schedule_tick(d.path(), &mut state, 5_030_000, &mut failing, |_| false).is_none());
    assert_eq!(state.last_tick_ms, Some(1_000));
    // The store is back: the mark moves and is saved.
    std::fs::remove_file(&file).unwrap();
    let due = schedule_tick(d.path(), &mut state, 5_060_000, &mut failing, |_| false).unwrap();
    assert!(due.is_empty());
    assert_eq!(state.last_tick_ms, Some(5_060_000));
    assert!(!failing);
    assert_eq!(
        crate::agents_routes::load_scheduler_state(d.path()).last_tick_ms,
        Some(5_060_000)
    );
}

#[test]
fn the_store_failure_log_speaks_once_when_it_starts_and_once_when_it_ends() {
    let mut failing = false;
    assert!(
        streak_log(&mut failing, true).is_none(),
        "working and still working: silent"
    );
    assert!(
        streak_log(&mut failing, false).is_some(),
        "first failure: logged"
    );
    for _ in 0..5 {
        assert!(
            streak_log(&mut failing, false).is_none(),
            "the same streak: silent"
        );
    }
    assert!(
        streak_log(&mut failing, true).is_some(),
        "recovered: logged once"
    );
    assert!(streak_log(&mut failing, true).is_none());
    assert!(
        streak_log(&mut failing, false).is_some(),
        "a new streak is logged again"
    );
}

// ---- noevia#4085: a run a person started warms a model up ----

/// Answers each load from a script (then `Loaded`); a load that succeeds marks the mock's row loaded.
struct StubLoader {
    mock: Arc<Mock>,
    defaults: Mutex<Vec<String>>,
    /// A chat model that turns up `loading` when a load is refused.
    chat_after_refusal: std::sync::atomic::AtomicBool,
    /// Run once, while the runner asks whether the account may load.
    on_may_load: Mutex<Option<Box<dyn FnOnce() + Send>>>,
    script: Mutex<std::collections::VecDeque<LoadResult>>,
    calls: Mutex<Vec<String>>,
    /// Loads never answer.
    hang: bool,
    /// The account may press Load.
    admin: std::sync::atomic::AtomicBool,
}

impl StubLoader {
    fn new(mock: &Arc<Mock>, script: &[LoadResult], hang: bool) -> Arc<StubLoader> {
        Arc::new(StubLoader {
            mock: Arc::clone(mock),
            defaults: Mutex::new(vec!["qa-b".to_owned()]),
            chat_after_refusal: std::sync::atomic::AtomicBool::new(false),
            on_may_load: Mutex::new(None),
            script: Mutex::new(script.iter().copied().collect()),
            calls: Mutex::new(Vec::new()),
            hang,
            admin: std::sync::atomic::AtomicBool::new(true),
        })
    }
    fn calls(&self) -> Vec<String> {
        self.calls.lock().unwrap().clone()
    }
}

impl Loader for StubLoader {
    fn defaults(&self, _user: &str) -> Vec<String> {
        self.defaults.lock().unwrap().clone()
    }
    fn may_load<'a>(&'a self, _user: &'a str) -> BoxFut<'a, bool> {
        if let Some(f) = self.on_may_load.lock().unwrap().take() {
            f();
        }
        let admin = self.admin.load(Ordering::SeqCst);
        Box::pin(async move { admin })
    }
    fn load<'a>(&'a self, model: &'a str) -> BoxFut<'a, LoadResult> {
        self.calls.lock().unwrap().push(model.to_owned());
        Box::pin(async move {
            if self.hang {
                std::future::pending::<()>().await;
            }
            let result = self
                .script
                .lock()
                .unwrap()
                .pop_front()
                .unwrap_or(LoadResult::Loaded);
            if result == LoadResult::Refused && self.chat_after_refusal.load(Ordering::SeqCst) {
                self.mock
                    .rows
                    .lock()
                    .unwrap()
                    .push(json!({"id": "qa-chat", "status": {"value": "loading"}}));
            }
            if result == LoadResult::Loaded {
                for row in self.mock.rows.lock().unwrap().iter_mut() {
                    if row["id"] == model {
                        row["status"]["value"] = json!("loaded");
                    }
                }
            }
            result
        })
    }
}

fn cold_rows() -> Vec<Value> {
    vec![
        json!({"id": "qa-a", "status": {"value": "unloaded"}}),
        json!({"id": "qa-b", "status": {"value": "unloaded"}}),
    ]
}

fn cold_service(
    script: &[LoadResult],
    hang: bool,
) -> (tempfile::TempDir, Arc<Service>, Arc<Mock>, Arc<StubLoader>) {
    cold_service_timed(script, hang, timing())
}

fn cold_service_timed(
    script: &[LoadResult],
    hang: bool,
    timing: Timing,
) -> (tempfile::TempDir, Arc<Service>, Arc<Mock>, Arc<StubLoader>) {
    let mock = Mock::new(
        cold_rows(),
        answer("QA task done.", "qa-b", 1, 1),
        Duration::from_millis(1),
    );
    let (d, svc) = service_timed(Arc::clone(&mock), Arc::new(AtomicUsize::new(0)), timing);
    let loader = StubLoader::new(&mock, script, hang);
    svc.set_loader(Arc::clone(&loader) as Arc<dyn Loader>);
    (d, svc, mock, loader)
}

fn warm_task(svc: &Arc<Service>, trigger: &str) -> String {
    let spec: TaskSpec = serde_json::from_value(json!({
        "prompt": "one plus one", "harness": "auto", "effort": "low", "approval": "ask"
    }))
    .unwrap();
    svc.create_task_triggered(A, "QA sum", spec, trigger)
        .unwrap()
        .unwrap()
}

#[tokio::test]
async fn a_task_started_with_no_model_loaded_warms_one_up() {
    let (_d, svc, mock, loader) = cold_service(&[], false);
    let id = warm_task(&svc, "manual");
    until("done", || state(&svc, &id) == "done").await;
    assert_eq!(loader.calls(), ["qa-b"], "the account's default model");
    assert_eq!(mock.bodies.lock().unwrap()[0]["model"], "qa-b");
}

#[tokio::test]
async fn a_scheduled_task_never_loads_a_model() {
    let (_d, svc, mock, loader) = cold_service(&[], false);
    let id = warm_task(&svc, "schedule");
    until("waiting", || {
        svc.store.run(A, &id).unwrap().unwrap().reason.as_deref() == Some("no-model")
    })
    .await;
    tokio::time::sleep(Duration::from_millis(120)).await;
    assert_eq!(state(&svc, &id), "queued");
    assert!(loader.calls().is_empty());
    assert_eq!(mock.complete_calls.load(Ordering::SeqCst), 0);
    svc.cancel(A, &id, "user");
}

#[tokio::test]
async fn a_task_whose_models_cannot_be_loaded_fails_and_says_why() {
    let (_d, svc, mock, loader) = cold_service(&[LoadResult::Refused], false);
    let id = warm_task(&svc, "manual");
    until("failed", || state(&svc, &id) == "failed").await;
    let run = svc.store.run(A, &id).unwrap().unwrap();
    assert_eq!(run.error_code.as_deref(), Some("load-failed"));
    assert_eq!(loader.calls(), ["qa-b"]);
    assert_eq!(mock.complete_calls.load(Ordering::SeqCst), 0);
    until("feed", || {
        svc.store
            .feed(A, None, None, 10)
            .unwrap()
            .iter()
            .any(|item| {
                item.body
                    .to_string()
                    .contains("a chat model could not be loaded")
            })
    })
    .await;
}

#[tokio::test]
async fn a_busy_engine_is_asked_to_load_again() {
    let (_d, svc, _mock, loader) = cold_service(&[LoadResult::Busy], false);
    let id = warm_task(&svc, "manual");
    until("done", || state(&svc, &id) == "done").await;
    assert_eq!(loader.calls(), ["qa-b", "qa-b"]);
}

#[tokio::test]
async fn cancelling_a_run_while_its_model_loads_frees_the_run_slot() {
    let (_d, svc, _mock, loader) = cold_service(&[], true);
    let id = warm_task(&svc, "manual");
    until("loading", || !loader.calls().is_empty()).await;
    assert_eq!(svc.cancel(A, &id, "user").as_deref(), Some("cancelled"));
    let next = std::cell::RefCell::new(None);
    until("slot", || {
        let spec: TaskSpec = serde_json::from_value(json!({
            "prompt": "again", "harness": "auto", "effort": "low", "approval": "ask"
        }))
        .unwrap();
        match svc.create_task(A, "QA again", spec).unwrap() {
            Ok(id) => {
                *next.borrow_mut() = Some(id);
                true
            }
            Err(_) => false,
        }
    })
    .await;
    svc.cancel(A, next.borrow().as_deref().unwrap(), "user");
}

fn reason(svc: &Service, id: &str) -> Option<String> {
    svc.store.run(A, id).unwrap().unwrap().reason
}

#[tokio::test]
async fn a_scheduled_brief_never_loads_a_model() {
    let (_d, svc, mock, loader) = cold_service(&[], false);
    let due = crate::agent_schedules::Due {
        user: A.into(),
        id: "brief".into(),
        kind: "brief".into(),
        title: "Daily brief".into(),
        prompt: String::new(),
        timezone: "UTC".into(),
        channel: None,
        channel_id: None,
        due_at_ms: 0,
        slot: String::new(),
    };
    assert_eq!(start_scheduled(&svc, &due), "started");
    let run = svc.store.runs(A, None, None, 10).unwrap().remove(0);
    assert_eq!(run.trigger, "schedule");
    until("waiting", || {
        reason(&svc, &run.id).as_deref() == Some("no-model")
    })
    .await;
    tokio::time::sleep(Duration::from_millis(120)).await;
    assert_eq!(state(&svc, &run.id), "queued");
    assert!(loader.calls().is_empty());
    assert_eq!(mock.complete_calls.load(Ordering::SeqCst), 0);
    svc.cancel(A, &run.id, "user");
}

#[tokio::test]
async fn a_run_a_service_token_asked_for_never_loads_a_model() {
    let (_d, svc, _mock, loader) = cold_service(&[], false);
    let id = svc
        .create_triggered(A, "Daily brief", "service")
        .unwrap()
        .unwrap();
    until("waiting", || {
        reason(&svc, &id).as_deref() == Some("no-model")
    })
    .await;
    tokio::time::sleep(Duration::from_millis(120)).await;
    assert!(loader.calls().is_empty());
    assert_eq!(state(&svc, &id), "queued");
    svc.cancel(A, &id, "user");
}

#[tokio::test]
async fn an_account_that_may_not_press_load_only_waits() {
    let (_d, svc, _mock, loader) = cold_service(&[], false);
    loader.admin.store(false, Ordering::SeqCst);
    let id = warm_task(&svc, "manual");
    until("waiting", || {
        reason(&svc, &id).as_deref() == Some("no-model")
    })
    .await;
    tokio::time::sleep(Duration::from_millis(120)).await;
    assert!(loader.calls().is_empty());
    assert_eq!(state(&svc, &id), "queued");
    svc.cancel(A, &id, "user");
}

#[tokio::test]
async fn a_run_loading_its_model_is_not_replaced_by_a_newer_one() {
    let (_d, svc, _mock, _loader) = cold_service(&[], true);
    let id = warm_task(&svc, "manual");
    until("loading", || {
        reason(&svc, &id).as_deref() == Some("loading")
    })
    .await;
    assert_eq!(
        svc.create(A, "Daily brief").unwrap(),
        Err(server_agents::Refusal::Busy)
    );
    assert_eq!(state(&svc, &id), "queued");
    svc.cancel(A, &id, "user");
}

#[tokio::test]
async fn a_run_refused_a_load_for_now_can_be_replaced_again() {
    let (_d, svc, _mock, loader) = cold_service(&[LoadResult::Busy; 500], false);
    let id = warm_task(&svc, "manual");
    // The second refusal is the one that matters: the runner already held `no-model` while the row read `loading`.
    until("asked twice", || loader.calls().len() >= 2).await;
    let mut next = None;
    until("replaced", || match svc.create(A, "Daily brief").unwrap() {
        Ok(new) => {
            next = Some(new);
            true
        }
        Err(_) => false,
    })
    .await;
    assert_eq!(state(&svc, &id), "cancelled");
    svc.cancel(A, &next.unwrap(), "user");
}

#[tokio::test]
async fn a_chat_arriving_while_the_load_hangs_leaves_nothing_more_to_load() {
    let (_d, svc, mock, loader) = cold_service(&[], true);
    let id = warm_task(&svc, "manual");
    until("loading", || !loader.calls().is_empty()).await;
    let guard = svc.interactive_guard();
    until("stepped aside", || {
        reason(&svc, &id).as_deref() == Some("busy")
    })
    .await;
    tokio::time::sleep(Duration::from_millis(120)).await;
    assert_eq!(
        loader.calls(),
        ["qa-b"],
        "no load is asked for while the chat runs"
    );
    // The chat's turn loaded its own model: the task uses that one and loads nothing.
    mock.rows.lock().unwrap()[0]["status"]["value"] = json!("loaded");
    *mock.answer.lock().unwrap() = answer("QA task done.", "qa-a", 1, 1);
    drop(guard);
    until("done", || state(&svc, &id) == "done").await;
    assert_eq!(loader.calls(), ["qa-b"], "no load after the chat either");
    assert_eq!(mock.bodies.lock().unwrap()[0]["model"], "qa-a");
}

#[tokio::test]
async fn a_chat_that_gets_there_during_the_last_listing_stops_the_load() {
    // The engine's lease count rises without telling anyone, inside the listing the warm-up makes
    // just before it loads: only the look right before the load can see it.
    let mock = Mock::new(
        cold_rows(),
        answer("QA task done.", "qa-b", 1, 1),
        Duration::from_millis(1),
    );
    let held = Arc::new(AtomicUsize::new(0));
    let (_d, svc) = service_timed(Arc::clone(&mock), Arc::clone(&held), timing());
    let loader = StubLoader::new(&mock, &[], false);
    svc.set_loader(Arc::clone(&loader) as Arc<dyn Loader>);
    let lease = Arc::clone(&held);
    *mock.on_models.lock().unwrap() = Some(Box::new(move |call| {
        if call == 2 {
            lease.store(1, Ordering::SeqCst);
        }
    }));
    let id = warm_task(&svc, "manual");
    until("stepped aside", || {
        reason(&svc, &id).as_deref() == Some("busy")
    })
    .await;
    assert!(loader.calls().is_empty());
    held.store(0, Ordering::SeqCst);
    until("done", || state(&svc, &id) == "done").await;
    assert_eq!(loader.calls(), ["qa-b"]);
}

#[test]
fn a_live_warm_up_is_never_old_enough_to_be_replaced() {
    let bound = i64::try_from(Timing::default().no_model_max.as_millis()).unwrap();
    assert!(bound < server_agents::STALE_LOADING_MS);
}

#[tokio::test]
async fn a_warm_up_is_dated_in_the_audit() {
    let (_d, svc, _mock, loader) = cold_service(&[], true);
    let id = warm_task(&svc, "manual");
    until("loading", || !loader.calls().is_empty()).await;
    let dated = svc.store.audit_entries(A, None, 20).unwrap();
    assert!(dated.iter().any(|e| {
        e.action == server_agents::WARM_UP_ACTION && e.run_id.as_deref() == Some(id.as_str())
    }));
    svc.cancel(A, &id, "user");
}

#[tokio::test]
async fn a_chat_turn_stops_a_warm_up() {
    let (_d, svc, _mock, loader) = cold_service(&[], true);
    let id = warm_task(&svc, "manual");
    until("loading", || !loader.calls().is_empty()).await;
    let guard = svc.interactive_guard();
    until("stepped aside", || {
        reason(&svc, &id).as_deref() == Some("busy")
    })
    .await;
    assert_eq!(loader.calls(), ["qa-b"]);
    svc.cancel(A, &id, "user");
    drop(guard);
}

#[tokio::test]
async fn a_chat_model_that_shows_up_is_never_loaded_over() {
    let (_d, svc, _mock, loader) = cold_service(&[LoadResult::Refused], false);
    *loader.defaults.lock().unwrap() = vec!["qa-b".to_owned(), "qa-a".to_owned()];
    loader.chat_after_refusal.store(true, Ordering::SeqCst);
    let id = warm_task(&svc, "manual");
    until("waiting", || {
        reason(&svc, &id).as_deref() == Some("no-model")
    })
    .await;
    tokio::time::sleep(Duration::from_millis(120)).await;
    assert_eq!(loader.calls(), ["qa-b"]);
    assert_eq!(state(&svc, &id), "queued");
    svc.cancel(A, &id, "user");
}

/// Ended through the store alone, as another front does: no cancel signal reaches the worker.
#[tokio::test]
async fn a_run_ended_before_its_load_starts_none() {
    let (_d, svc, _mock, loader) = cold_service(&[], false);
    let store = Arc::clone(&svc.store);
    *loader.on_may_load.lock().unwrap() = Some(Box::new(move || {
        let run = store.runs(A, None, None, 10).unwrap().remove(0);
        assert!(store
            .finish(A, &run.id, "cancelled", None, crate::identity::now_ms())
            .unwrap());
    }));
    let id = warm_task(&svc, "manual");
    until("cancelled", || state(&svc, &id) == "cancelled").await;
    tokio::time::sleep(Duration::from_millis(120)).await;
    assert!(loader.calls().is_empty());
}

#[tokio::test]
async fn one_bound_covers_the_whole_warm_up() {
    let (_d, svc, _mock, loader) = cold_service_timed(
        &[],
        true,
        Timing {
            no_model_max: Duration::from_millis(250),
            ..timing()
        },
    );
    let id = warm_task(&svc, "manual");
    until("failed", || state(&svc, &id) == "failed").await;
    let run = svc.store.run(A, &id).unwrap().unwrap();
    assert_eq!(run.error_code.as_deref(), Some("no-model"));
    assert_eq!(loader.calls(), ["qa-b"]);
}

/// Deleting the channel tells the worker: its load is dropped and the run slot comes free. The row is
/// looked at only every 30 s here, so only the signal can end the load in time.
#[tokio::test]
async fn deleting_a_channel_signals_the_worker_of_its_run() {
    let (_d, svc, _mock, loader) = cold_service_timed(
        &[],
        true,
        Timing {
            poll: Duration::from_secs(30),
            poll_max: Duration::from_secs(30),
            ..timing()
        },
    );
    let channel = svc
        .store
        .create_channel_with(A, "ops", "Ops", crate::identity::now_ms())
        .unwrap();
    let spec: TaskSpec = serde_json::from_value(json!({
        "prompt": "check", "harness": "auto", "effort": "low", "approval": "ask", "channel": "ops"
    }))
    .unwrap();
    let id = svc.create_task(A, "QA ops", spec).unwrap().unwrap();
    until("loading", || !loader.calls().is_empty()).await;
    let _ =
        crate::agents_routes::channels_delete(None, Arc::clone(&svc), A.into(), channel.id).await;
    assert_eq!(state(&svc, &id), "cancelled");
    until("slot", || {
        let again: TaskSpec = serde_json::from_value(json!({
            "prompt": "again", "harness": "auto", "effort": "low", "approval": "ask"
        }))
        .unwrap();
        svc.create_task(A, "QA again", again).unwrap().is_ok()
    })
    .await;
}

#[test]
fn warm_candidates_prefer_what_is_cheapest_and_wait_for_a_loading_model() {
    let row = |id: &str, status: &str| json!({"id": id, "status": {"value": status}});
    let defaults = vec!["qa-b".to_owned(), "qa-missing".to_owned()];
    let cold = vec![
        row("qa-a", "unloaded"),
        row("qa-b", "unloaded"),
        row("qa-c", "sleeping"),
    ];
    assert_eq!(
        warm_candidates(&cold, Some("qa-a"), &defaults),
        ["qa-c", "qa-a", "qa-b"]
    );
    for busy in ["loaded", "loading"] {
        let rows = vec![row("qa-a", busy), row("qa-b", "unloaded")];
        assert!(warm_candidates(&rows, None, &defaults).is_empty(), "{busy}");
    }
    let embedder = json!({"id": "qa-e", "status": {"value": "loaded", "args": ["--embedding"]}});
    assert_eq!(
        warm_candidates(&[embedder.clone(), row("qa-a", "unloaded")], None, &[]),
        ["qa-a"],
        "the only chat model"
    );
    assert!(
        warm_candidates(
            &[row("qa-a", "unloaded"), row("qa-d", "unloaded")],
            None,
            &[]
        )
        .is_empty(),
        "no clear choice"
    );
}

#[test]
fn the_load_routes_answer_is_read_as_loaded_busy_or_refused() {
    assert_eq!(load_result(200, r#"{"ok":true}"#), LoadResult::Loaded);
    // The router did not answer, or answered 500: nothing is known about the model.
    assert_eq!(
        load_result(500, r#"{"error":"Internal error"}"#),
        LoadResult::Busy
    );
    assert_eq!(
        load_result(502, r#"{"error":"load failed: 500"}"#),
        LoadResult::Busy
    );
    assert_eq!(
        load_result(502, r#"{"error":"load failed: 502"}"#),
        LoadResult::Refused
    );
    assert_eq!(
        load_result(409, r#"{"error":"model limit reached","retryable":true}"#),
        LoadResult::Busy
    );
    assert_eq!(
        load_result(503, r#"{"error":"Internal error"}"#),
        LoadResult::Busy
    );
    assert_eq!(
        load_result(502, r#"{"error":"load failed: 504"}"#),
        LoadResult::Busy
    );
    assert_eq!(
        load_result(502, r#"{"error":"load failed: 503"}"#),
        LoadResult::Busy
    );
    assert_eq!(
        load_result(502, r#"{"error":"load failed: 409"}"#),
        LoadResult::Refused
    );
    assert_eq!(
        load_result(409, r#"{"error":"x","retryable":false}"#),
        LoadResult::Refused
    );
}

#[tokio::test]
async fn an_aside_answer_uses_the_loaded_model_and_steps_aside_for_a_chat() {
    let schema = json!({"type": "object"});
    let wait = Duration::from_secs(5);
    let held = Arc::new(AtomicUsize::new(0));
    let engine = Mock::new(
        chat_rows(),
        answer("{}", "qa-chat-model", 5, 5),
        Duration::from_millis(5),
    );
    let (_d, svc) = service(Arc::clone(&engine), Arc::clone(&held));
    let got = svc.complete_aside("sys", "user", &schema, 50, wait).await;
    assert_eq!(got.as_deref(), Ok("{}"));
    {
        let bodies = engine.bodies.lock().unwrap();
        assert_eq!(bodies[0]["model"], "qa-chat-model");
        assert_eq!(bodies[0]["max_tokens"], 50);
        assert_eq!(
            bodies[0]["response_format"]["json_schema"]["schema"],
            schema
        );
        assert_eq!(bodies[0]["chat_template_kwargs"]["enable_thinking"], false);
    }

    // A chat in flight, or a held admission lease: the engine is not asked at all.
    let chat = svc.interactive_guard();
    let refused = svc.complete_aside("s", "u", &schema, 50, wait).await;
    assert_eq!(refused, Err(Aside::Busy));
    drop(chat);
    held.store(1, Ordering::SeqCst);
    let refused = svc.complete_aside("s", "u", &schema, 50, wait).await;
    assert_eq!(refused, Err(Aside::Busy));
    held.store(0, Ordering::SeqCst);
    assert_eq!(engine.complete_calls.load(Ordering::SeqCst), 1);

    // Nothing loaded: no answer, and nothing is loaded for it.
    engine.rows.lock().unwrap().clear();
    let none = svc.complete_aside("s", "u", &schema, 50, wait).await;
    assert_eq!(none, Err(Aside::NoModel));
    assert_eq!(engine.complete_calls.load(Ordering::SeqCst), 1);

    // A chat that arrives while the model works ends the request, and the call is dropped.
    let slow = Mock::new(
        chat_rows(),
        answer("{}", "qa-chat-model", 5, 5),
        Duration::from_secs(30),
    );
    let (_d2, svc) = service(Arc::clone(&slow), held);
    let asking = {
        let svc = Arc::clone(&svc);
        tokio::spawn(async move {
            svc.complete_aside("s", "u", &json!({}), 50, Duration::from_secs(60))
                .await
        })
    };
    while slow.complete_calls.load(Ordering::SeqCst) == 0 {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    // A second one is refused and leaves the first alone.
    let before = svc.last_interactive.load(Ordering::SeqCst);
    let second = svc.complete_aside("s", "u", &schema, 50, wait).await;
    assert_eq!(second, Err(Aside::Busy));
    let after = svc.last_interactive.load(Ordering::SeqCst);
    assert_eq!(before, after, "it never counts as a request of its own");
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert!(!asking.is_finished(), "the first goes on");
    let _chat = svc.interactive_guard();
    let ended = tokio::time::timeout(Duration::from_secs(5), asking)
        .await
        .expect("the chat ends it")
        .unwrap();
    assert_eq!(ended, Err(Aside::Busy));
    assert_eq!(slow.dropped.load(Ordering::SeqCst), 1);
}
