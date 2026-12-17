//! The definition checks, the runner and the store together, with fake ports. Synthetic only.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

use server_workflows::definition::{Definition, Method};
use server_workflows::runner::{self, BoxFut, Ports, Run, State, StepError, StepReport};
use server_workflows::store::{Error, Store, KEPT_RUNS, MAX_PER_USER};
use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;
use std::time::Duration;
use tokio::sync::watch;

fn def(steps: &str) -> Definition {
    serde_json::from_str(&format!(
        r#"{{"name":"T","inputs":[{{"name":"q","default":"hello"}}],"steps":{steps}}}"#
    ))
    .unwrap()
}

#[derive(Default)]
struct Fake {
    calls: Mutex<Vec<String>>,
    model_failures: AtomicUsize,
    model_hangs: bool,
    page: Option<String>,
}

impl Ports for Fake {
    fn model<'a>(
        &'a self,
        system: &'a str,
        prompt: &'a str,
        max_tokens: u32,
    ) -> BoxFut<'a, Result<String, StepError>> {
        Box::pin(async move {
            self.calls
                .lock()
                .unwrap()
                .push(format!("model {system}|{prompt}|{max_tokens}"));
            if self.model_hangs {
                std::future::pending::<()>().await;
            }
            let failing = self
                .model_failures
                .try_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1))
                .is_ok();
            if failing {
                return Err(StepError::transient("The model is busy."));
            }
            Ok(format!("answer to {prompt}"))
        })
    }
    fn http<'a>(
        &'a self,
        _method: Method,
        url: &'a str,
        _body: &'a str,
    ) -> BoxFut<'a, Result<String, StepError>> {
        Box::pin(async move {
            self.calls.lock().unwrap().push(format!("http {url}"));
            Ok(self.page.clone().unwrap_or("<p>page</p>".to_string()))
        })
    }
    fn system_check(&self) -> BoxFut<'_, Result<String, StepError>> {
        Box::pin(async { Ok("All good".to_string()) })
    }
    fn notify<'a>(&'a self, title: &'a str, body: &'a str) -> BoxFut<'a, Result<(), StepError>> {
        Box::pin(async move {
            self.calls
                .lock()
                .unwrap()
                .push(format!("notify {title}|{body}"));
            Ok(())
        })
    }
}

async fn run(
    definition: &Definition,
    ports: &Fake,
) -> (runner::Outcome, Vec<(String, State, u32)>) {
    let inputs = runner::inputs_for(definition, &HashMap::new()).unwrap();
    let seen = Mutex::new(Vec::new());
    let (_keep, cancel) = watch::channel(false);
    let outcome = runner::execute(
        Run {
            definition,
            inputs: &inputs,
            today: "Tuesday",
        },
        ports,
        cancel,
        &|r: StepReport<'_>| {
            if r.state != State::Running {
                seen.lock()
                    .unwrap()
                    .push((r.step.id.clone(), r.state, r.attempts));
            }
        },
    )
    .await;
    (outcome, seen.into_inner().unwrap())
}

#[test]
fn definitions_are_refused_with_a_reason() {
    let step = r#"{"id":"a","name":"A","kind":"system_check"}"#;
    assert!(def(&format!("[{step}]")).check().is_ok());
    let cases: [(String, &str); 13] = [
        ("[]".into(), "1 to 20 steps"),
        (format!("[{step},{step}]"), "own short id"),
        (
            r#"[{"id":"a","name":"A","kind":"model","prompt":"{{steps.b}}"},{"id":"b","name":"B","kind":"system_check"}]"#.into(),
            "earlier step",
        ),
        (
            r#"[{"id":"a","name":"A","kind":"model","prompt":"{{env.KEY}}"}]"#.into(),
            "does not exist",
        ),
        (
            r#"[{"id":"a","name":"A","kind":"system_check","needs":["b"]},{"id":"b","name":"B","kind":"system_check","needs":["a"]}]"#.into(),
            "circle",
        ),
        (
            r#"[{"id":"a","name":"A","kind":"system_check","needs":["zz"]}]"#.into(),
            "does not exist",
        ),
        (
            r#"[{"id":"a","name":"A","kind":"http","method":"GET","url":"http://example.com/"}]"#.into(),
            "https://",
        ),
        (
            r#"[{"id":"a","name":"A","kind":"http","method":"GET","url":"https://127.0.0.1/"}]"#.into(),
            "public",
        ),
        (
            r#"[{"id":"a","name":"A","kind":"model","prompt":"x"},{"id":"b","name":"B","kind":"http","method":"GET","url":"https://{{steps.a}}/x"}]"#.into(),
            "fixed host",
        ),
        (
            r#"[{"id":"a","name":"A","kind":"model","prompt":"x"},{"id":"b","name":"B","kind":"http","method":"GET","url":"{{steps.a}}"}]"#.into(),
            "fixed host",
        ),
        (
            r#"[{"id":"a","name":"A","kind":"http","method":"GET","url":"https://example.com{{today}}"}]"#.into(),
            "fixed host",
        ),
        (
            r#"[{"id":"a","name":"A","kind":"system_check"},{"id":"b","name":"B","kind":"system_check","when":{"step":"a","is":true}}]"#.into(),
            "condition step",
        ),
        (
            r#"[{"id":"a","name":"A","kind":"model","prompt":"x","maxTokens":100000}]"#.into(),
            "limited",
        ),
    ];
    for (steps, part) in cases {
        let error = def(&steps).check().expect_err(&steps);
        assert!(error.0.contains(part), "{steps}: {error}");
    }
}

#[tokio::test]
async fn needs_orders_the_steps_and_outputs_flow_forward() {
    let definition = def(r#"[
        {"id":"say","name":"Say","kind":"notify","title":"T {{today}}","body":"{{steps.ask}}","needs":["ask"]},
        {"id":"ask","name":"Ask","kind":"model","prompt":"{{input.q}}","needs":[]}
    ]"#);
    let fake = Fake::default();
    let (outcome, steps) = run(&definition, &fake).await;
    assert_eq!(outcome.state, State::Succeeded);
    assert_eq!(outcome.output.as_deref(), Some("answer to hello"));
    assert_eq!(
        steps.iter().map(|s| s.0.as_str()).collect::<Vec<_>>(),
        ["ask", "say"]
    );
    assert_eq!(
        fake.calls.lock().unwrap().as_slice(),
        ["model |hello|600", "notify T Tuesday|answer to hello"]
    );
}

#[tokio::test]
async fn a_condition_skips_its_branch_and_what_waits_for_it() {
    let definition = def(r#"[
        {"id":"c","name":"C","kind":"condition","value":"{{input.q}}","op":"equals","other":"bye"},
        {"id":"yes","name":"Yes","kind":"model","prompt":"a","when":{"step":"c","is":true}},
        {"id":"after","name":"After","kind":"model","prompt":"b"},
        {"id":"no","name":"No","kind":"transform","op":"text","input":"other","needs":["c"],"when":{"step":"c","is":false}}
    ]"#);
    let fake = Fake::default();
    let (outcome, steps) = run(&definition, &fake).await;
    assert_eq!(outcome.state, State::Succeeded);
    assert_eq!(outcome.output.as_deref(), Some("other"));
    assert_eq!(
        steps
            .iter()
            .map(|s| (s.0.as_str(), s.1))
            .collect::<Vec<_>>(),
        [
            ("c", State::Succeeded),
            ("yes", State::Skipped),
            ("after", State::Skipped),
            ("no", State::Succeeded)
        ]
    );
    assert!(fake.calls.lock().unwrap().is_empty());
}

#[tokio::test(start_paused = true)]
async fn retries_transient_failures_then_fails_the_run_and_skips_the_rest() {
    let definition = def(r#"[
        {"id":"ask","name":"Ask","kind":"model","prompt":"x","retries":1},
        {"id":"next","name":"Next","kind":"system_check"}
    ]"#);
    let fake = Fake {
        model_failures: AtomicUsize::new(1),
        ..Fake::default()
    };
    let (outcome, steps) = run(&definition, &fake).await;
    assert_eq!(outcome.state, State::Succeeded);
    assert_eq!(steps[0], ("ask".to_string(), State::Succeeded, 2));

    let fake = Fake {
        model_failures: AtomicUsize::new(5),
        ..Fake::default()
    };
    let (outcome, steps) = run(&definition, &fake).await;
    assert_eq!(outcome.state, State::Failed);
    assert_eq!(outcome.error.as_deref(), Some("Ask: The model is busy."));
    assert_eq!(steps[0], ("ask".to_string(), State::Failed, 2));
    assert_eq!(steps[1].1, State::Skipped);
}

#[tokio::test(start_paused = true)]
async fn a_slow_step_times_out() {
    let definition =
        def(r#"[{"id":"ask","name":"Ask","kind":"model","prompt":"x","timeoutSecs":2}]"#);
    let fake = Fake {
        model_hangs: true,
        ..Fake::default()
    };
    let (outcome, _) = run(&definition, &fake).await;
    assert_eq!(outcome.state, State::Failed);
    assert_eq!(outcome.error.as_deref(), Some("Ask: It took too long."));
}

#[tokio::test]
async fn cancel_stops_the_step_in_flight_and_skips_the_rest() {
    let definition = def(r#"[
        {"id":"ask","name":"Ask","kind":"model","prompt":"x"},
        {"id":"next","name":"Next","kind":"system_check"}
    ]"#);
    let fake = Fake {
        model_hangs: true,
        ..Fake::default()
    };
    let inputs = runner::inputs_for(&definition, &HashMap::new()).unwrap();
    let seen = Mutex::new(Vec::new());
    let (stop, cancel) = watch::channel(false);
    let report = |r: StepReport<'_>| seen.lock().unwrap().push((r.step.id.clone(), r.state));
    let execution = runner::execute(
        Run {
            definition: &definition,
            inputs: &inputs,
            today: "",
        },
        &fake,
        cancel,
        &report,
    );
    let canceller = async {
        tokio::time::sleep(Duration::from_millis(20)).await;
        stop.send(true).unwrap();
    };
    let (outcome, ()) = tokio::join!(execution, canceller);
    assert_eq!(outcome.state, State::Cancelled);
    assert_eq!(
        seen.into_inner().unwrap(),
        [
            ("ask".to_string(), State::Running),
            ("ask".to_string(), State::Cancelled),
            ("next".to_string(), State::Skipped)
        ]
    );
}

#[tokio::test]
async fn a_filled_address_that_is_not_public_https_is_never_requested() {
    let definition =
        def(r#"[{"id":"get","name":"Get","kind":"http","method":"GET","url":"{{input.q}}"}]"#);
    for url in [
        "http://example.com/",
        "https://127.0.0.1/",
        "https://localhost/",
        "https://web/",
        "https://printer.local/", // host-hygiene: allow local-hostname -- synthetic refused-address fixture
        "file:///etc/passwd",
    ] {
        let fake = Fake::default();
        let given = HashMap::from([("q".to_string(), url.to_string())]);
        let inputs = runner::inputs_for(&definition, &given).unwrap();
        let (_keep, cancel) = watch::channel(false);
        let run = Run {
            definition: &definition,
            inputs: &inputs,
            today: "",
        };
        let outcome = runner::execute(run, &fake, cancel, &|_| {}).await;
        assert_eq!(outcome.state, State::Failed, "{url}");
        assert!(fake.calls.lock().unwrap().is_empty(), "{url}");
    }
    let unknown = HashMap::from([("nope".to_string(), "x".to_string())]);
    assert!(runner::inputs_for(&definition, &unknown).is_err());
}

#[test]
fn the_store_scopes_by_user_keeps_step_results_and_recovers() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let definition = def(r#"[{"id":"a","name":"A","kind":"system_check"}]"#);
    let id = store.create("u1", &definition, Some("health"), 10).unwrap();
    assert_eq!(
        store.get("u1", &id).unwrap().unwrap().definition,
        definition
    );
    assert!(store.get("u2", &id).unwrap().is_none());
    assert!(store.list("u2").unwrap().is_empty());
    assert!(!store.update("u2", &id, &definition, 11).unwrap());
    assert!(!store.delete("u2", &id).unwrap());
    assert!(store
        .create_run("u2", &id, "manual", "{}", 11)
        .unwrap()
        .is_none());

    let run = store
        .create_run("u1", &id, "manual", "{}", 12)
        .unwrap()
        .unwrap();
    assert!(
        store
            .create_run("u1", &id, "manual", "{}", 13)
            .unwrap()
            .is_none(),
        "one at a time"
    );
    store.start_run(&run).unwrap();
    let step = &definition.steps[0];
    let report = |state, output| StepReport {
        seq: 0,
        step,
        state,
        attempts: 1,
        output,
        error: None,
    };
    store
        .put_step(&run, &report(State::Running, None), 14)
        .unwrap();
    store
        .put_step(&run, &report(State::Succeeded, Some("All good")), 20)
        .unwrap();
    store
        .finish_run(&run, State::Succeeded, Some("All good"), None, 21)
        .unwrap();
    let (saved, steps) = store.run("u1", &run).unwrap().unwrap();
    assert_eq!(
        (saved.state.as_str(), saved.ended_at),
        ("succeeded", Some(21))
    );
    assert_eq!(steps.len(), 1);
    assert_eq!(
        (steps[0].started_at, steps[0].ended_at),
        (Some(14), Some(20))
    );
    assert_eq!(steps[0].output.as_deref(), Some("All good"));
    assert!(store.run("u2", &run).unwrap().is_none());

    let left = store
        .create_run("u1", &id, "manual", "{}", 30)
        .unwrap()
        .unwrap();
    store.start_run(&left).unwrap();
    store
        .put_step(&left, &report(State::Running, None), 31)
        .unwrap();
    drop(store);
    let store = Store::open(dir.path()).unwrap();
    assert_eq!(store.recover(40).unwrap(), 1);
    let (saved, steps) = store.run("u1", &left).unwrap().unwrap();
    assert_eq!(
        (saved.state.as_str(), steps[0].state.as_str()),
        ("interrupted", "failed")
    );

    assert!(store.delete("u1", &id).unwrap());
    assert!(store.runs("u1", None, 10).unwrap().is_empty());
    assert!(store.run("u1", &run).unwrap().is_none());
}

#[test]
fn the_store_caps_history_and_count_and_refuses_a_newer_file() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let definition = def(r#"[{"id":"a","name":"A","kind":"system_check"}]"#);
    let id = store.create("u1", &definition, None, 1).unwrap();
    for n in 0..KEPT_RUNS + 5 {
        let run = store
            .create_run("u1", &id, "manual", "{}", n)
            .unwrap()
            .unwrap();
        store
            .finish_run(&run, State::Succeeded, None, None, n)
            .unwrap();
    }
    let kept = store.runs("u1", Some(&id), 1000).unwrap().len();
    assert_eq!(kept, usize::try_from(KEPT_RUNS).unwrap());
    for _ in 1..MAX_PER_USER {
        store.create("u1", &definition, None, 2).unwrap();
    }
    assert_eq!(store.create("u1", &definition, None, 3), Err(Error::Full));
    drop(store);
    rusqlite::Connection::open(dir.path().join(server_workflows::FILE))
        .unwrap()
        .pragma_update(None, "user_version", 99)
        .unwrap();
    assert!(matches!(Store::open(dir.path()), Err(Error::SchemaTooNew)));
}

#[test]
fn a_file_from_the_first_version_gains_schedules_and_keeps_its_workflows() {
    let dir = tempfile::tempdir().unwrap_or_else(|e| panic!("{e}"));
    {
        let db = rusqlite::Connection::open(dir.path().join("workflows.db"))
            .unwrap_or_else(|e| panic!("{e}"));
        db.execute_batch(
            "CREATE TABLE workflows(id TEXT PRIMARY KEY, user_id TEXT NOT NULL, definition TEXT NOT NULL,
               enabled INTEGER NOT NULL DEFAULT 1, template_id TEXT,
               created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL);
             INSERT INTO workflows VALUES('a','u1','{\"name\":\"Old\",\"steps\":[{\"id\":\"s\",\"name\":\"S\",\"kind\":\"system_check\"}]}',1,NULL,1,1);
             PRAGMA user_version=1;",
        )
        .unwrap_or_else(|e| panic!("{e}"));
    }
    let store = Store::open(dir.path()).unwrap_or_else(|e| panic!("{e}"));
    let old = store.get("u1", "a").ok().flatten();
    assert_eq!(
        old.map(|w| (w.definition.name, w.schedule, w.has_hook)),
        Some(("Old".to_string(), None, false))
    );
    assert_eq!(store.set_hook("u1", "a", Some("digest"), 2), Ok(true));
    assert_eq!(
        store.hook("a").ok().flatten().map(|h| h.user),
        Some("u1".to_string())
    );
}

/// What an earlier build does with this one's file, after a rollback: it says no and writes nothing.
#[test]
fn a_file_from_a_newer_build_is_refused_and_left_as_it_was() {
    let dir = tempfile::tempdir().unwrap_or_else(|e| panic!("{e}"));
    let file = dir.path().join("workflows.db");
    drop(Store::open(dir.path()).unwrap_or_else(|e| panic!("{e}")));
    rusqlite::Connection::open(&file)
        .and_then(|db| db.pragma_update(None, "user_version", 99))
        .unwrap_or_else(|e| panic!("{e}"));
    let before = std::fs::read(&file).unwrap_or_else(|e| panic!("{e}"));
    assert!(matches!(Store::open(dir.path()), Err(Error::SchemaTooNew)));
    assert_eq!(std::fs::read(&file).ok(), Some(before));
}

#[tokio::test]
async fn page_text_reads_past_a_large_style_block() {
    let definition = def(
        r#"[{"id":"fetch","name":"Fetch","kind":"http","method":"GET","url":"https://example.com/"},
            {"id":"text","name":"Text","kind":"transform","op":"page_text","input":"{{steps.fetch}}","maxChars":200}]"#,
    );
    let ports = Fake {
        page: Some(format!(
            "<html><head><title>Title</title><style>{}</style></head><body><p>The words that matter.</p></body></html>",
            "a{}".repeat(50_000)
        )),
        ..Fake::default()
    };
    let (outcome, _) = run(&definition, &ports).await;
    assert_eq!(outcome.state, State::Succeeded, "{:?}", outcome.error);
    assert_eq!(
        outcome.output.as_deref(),
        Some("Title The words that matter.")
    );
}

/// The ready-made workflows the page offers, as the web test saves them in English.
#[test]
fn the_ready_made_workflows_are_accepted() {
    let file = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../../web/contracts/flow-starters.json"
    );
    let starters: Vec<Definition> =
        serde_json::from_str(&std::fs::read_to_string(file).unwrap()).unwrap();
    assert_eq!(starters.len(), 4);
    for starter in starters {
        if let Err(e) = starter.check() {
            panic!("{}: {e:?}", starter.name);
        }
    }
}
