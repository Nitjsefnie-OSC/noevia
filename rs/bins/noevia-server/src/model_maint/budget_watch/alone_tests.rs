//! p24-4: the bridge with `NOEVIA_RUST_INFERENCE_BUDGET` (crate::inference_budget): the budget read here,
//! and a front alone (no core address or secret) that owns its budget: nothing core holds, the quarantine
//! kept on the journal's fence, which this front's own loads read until the budget changes.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]
use super::*;
use crate::inference_budget::{Mode as BudgetMode, Reader, Rows};
use model_writes::budget::Stored;

/// The settings row, as a test sets it.
struct Row(Arc<Mutex<Stored>>);
impl Rows for Row {
    fn read(&self) -> Stored {
        self.0.lock().unwrap().clone()
    }
}

struct Rig {
    dir: PathBuf,
    row: Arc<Mutex<Stored>>,
    logs: Arc<Mutex<Vec<String>>>,
    reader: Arc<Reader>,
}

impl Drop for Rig {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn rig(saved: Option<f64>) -> Rig {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static N: AtomicUsize = AtomicUsize::new(0);
    let dir = std::env::temp_dir().join(format!(
        "qa-budget-alone-{}-{}",
        std::process::id(),
        N.fetch_add(1, Ordering::SeqCst)
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let meminfo = dir.join("meminfo");
    std::fs::write(&meminfo, "MemTotal:       67108864 kB\n").unwrap();
    let row = Arc::new(Mutex::new(match saved {
        Some(n) => Stored::Text(format!(r#"{{"budgetGib":{n}}}"#).into_bytes()),
        None => Stored::Missing,
    }));
    let logs = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&logs);
    let reader = Arc::new(
        Reader::new(Box::new(Row(Arc::clone(&row))), &|_: &str| None)
            .with_meminfo(&meminfo)
            .with_log(Arc::new(move |l: &str| {
                sink.lock().unwrap().push(l.to_owned())
            })),
    );
    Rig {
        dir,
        row,
        logs,
        reader,
    }
}

fn entry(model: &str, budget_gib: f64) -> journal::Entry {
    journal::Entry {
        model: model.to_owned(),
        revision: None,
        budget_gib,
        at: 1.0,
        recorded: false,
    }
}

/// A loopback address nothing listens on.
fn closed_base() -> String {
    test_ports::closed_base()
}

#[tokio::test]
async fn off_is_todays_bridge() {
    let alone = NodeBridge::new(None, None).unwrap();
    assert!(alone.alone());
    assert!(!alone.owns_budget_alone());
    assert_eq!(alone.budget().await, None);
    assert_eq!(alone.held().await, None);
    assert_eq!(alone.quarantine(&entry("qa-model", 8.0)).await, None);
}

#[tokio::test]
async fn native_alone_reads_its_own_budget_and_answers_for_the_absent_core() {
    let r = rig(Some(12.0));
    let bridge = NodeBridge::new(None, None)
        .unwrap()
        .with_budget_source(Some((BudgetMode::Native, Arc::clone(&r.reader))));
    assert!(bridge.owns_budget_alone());
    assert_eq!(bridge.budget().await, Some(12.0));
    // The next read sees a saved change at once (core's every-use read).
    *r.row.lock().unwrap() = Stored::Missing;
    assert_eq!(bridge.budget().await, Some(16.0));
    assert_eq!(bridge.held().await, Some(false));
    assert_eq!(
        bridge.quarantine(&entry("qa-model", 16.0)).await,
        Some(false)
    );
    // An address without the secret is a misconfigured pair, not a front alone: core's hold stays unknown.
    let half = NodeBridge::new(Some(&closed_base()), None)
        .unwrap()
        .with_budget_source(Some((BudgetMode::Native, Arc::clone(&r.reader))));
    assert!(half.alone());
    assert!(!half.owns_budget_alone());
    assert_eq!(half.held().await, None);
    assert_eq!(half.quarantine(&entry("qa-model", 16.0)).await, None);
    assert_eq!(half.budget().await, Some(16.0));
}

#[tokio::test]
async fn native_beside_core_still_asks_core_for_the_hold_and_the_quarantine() {
    let r = rig(Some(20.0));
    let bridge = NodeBridge::new(Some(&closed_base()), Some("qa-token"))
        .unwrap()
        .with_budget_source(Some((BudgetMode::Native, Arc::clone(&r.reader))));
    assert!(!bridge.alone());
    assert!(!bridge.owns_budget_alone());
    assert_eq!(bridge.budget().await, Some(20.0));
    // Core does not answer: unknown, as today (no baseline, the quarantine retried).
    assert_eq!(bridge.held().await, None);
    assert_eq!(bridge.quarantine(&entry("qa-model", 20.0)).await, None);
}

#[tokio::test]
async fn shadow_keeps_cores_answer_and_logs_field_names_only() {
    let r = rig(Some(20.0));
    let bridge = NodeBridge::new(None, None)
        .unwrap()
        .with_budget_source(Some((BudgetMode::Shadow, Arc::clone(&r.reader))));
    assert!(!bridge.owns_budget_alone(), "shadow never owns the budget");
    // No core: no budget, exactly as with the switch off.
    assert_eq!(bridge.budget().await, None);
    assert_eq!(bridge.held().await, None);
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while r.logs.lock().unwrap().is_empty() && tokio::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(
        r.logs.lock().unwrap().as_slice(),
        ["[inference-budget] native budget differs from core's in core"]
    );
}

/// The quarantine a front alone keeps refuses this front's own load of the model until the budget changes.
#[tokio::test]
async fn a_quarantine_kept_alone_fences_this_fronts_loads_until_the_budget_changes() {
    let r = rig(Some(12.0));
    let fence = r.dir.join("budget-watch-qa");
    let bridge = NodeBridge::new(None, None)
        .unwrap()
        .with_budget_source(Some((BudgetMode::Native, Arc::clone(&r.reader))));
    // What `unload` then `acknowledge` leave behind alone: the entry, recorded here.
    let mut e = entry("qa-model", 12.0);
    assert_eq!(bridge.quarantine(&e).await, Some(false));
    e.recorded = true;
    journal::save(&fence, &e).unwrap();
    let engine = closed_base();
    let router = Router::new(&engine, None).unwrap().with_budget_fence(
        Some(fence.clone()),
        None,
        bridge.clone(),
    );
    let load = serde_json::json!({ "model": "qa-model" });
    let reply = router
        .request(
            reqwest::Method::POST,
            "/models/load",
            Some(&load),
            None,
            Duration::from_secs(2),
        )
        .await
        .expect("refused before the engine is asked");
    assert_eq!((reply.ok, reply.status), (false, 409));
    assert_eq!(
        reply
            .body
            .as_ref()
            .and_then(|b| b.get("code"))
            .and_then(Value::as_str),
        Some("inference_budget_unloaded")
    );
    // Another model is not fenced: it goes to the engine (nothing listens: a transport fault).
    let other = serde_json::json!({ "model": "qa-other" });
    assert!(router
        .request(
            reqwest::Method::POST,
            "/models/load",
            Some(&other),
            None,
            Duration::from_secs(2)
        )
        .await
        .is_err());
    // The administrator saves another budget: the fence clears and the load reaches the engine.
    *r.row.lock().unwrap() = Stored::Text(br#"{"budgetGib":14}"#.to_vec());
    assert!(router
        .request(
            reqwest::Method::POST,
            "/models/load",
            Some(&load),
            None,
            Duration::from_secs(2)
        )
        .await
        .is_err());
    assert!(!journal::fenced(&fence, "qa-model"));
}

#[tokio::test]
async fn watchdog_unload_authenticates_without_elevating_an_idle_unload() {
    use axum::extract::Request;
    let r = rig(None);
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let app = axum::Router::new().fallback(move |request: Request| {
        let tx = tx.clone();
        async move {
            let (parts, body) = request.into_parts();
            let bytes = axum::body::to_bytes(body, 1024).await.unwrap();
            tx.send((parts, serde_json::from_slice::<Value>(&bytes).unwrap()))
                .unwrap();
            "{}"
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let server =
        crate::egress::spawn_in_context(async move { axum::serve(listener, app).await.unwrap() });
    for (admin, lane, force) in [
        (None, None, false),
        (None, Some("synthetic-agent"), false),
        (Some("synthetic-admin"), Some("synthetic-agent"), true),
    ] {
        let get = |key: &str| match key {
            "MODEL_MANAGER_KIND" => Some("llamacpp".to_owned()),
            "MODEL_MANAGER_BASE_URL" => Some(base.clone()),
            "UI_DATA_DIR" => Some(r.dir.to_string_lossy().into_owned()),
            "INFERENCE_GATE_ADMIN_TOKEN" => admin.map(str::to_owned),
            "INFERENCE_GATE_AGENT_TOKEN" => lane.map(str::to_owned),
            _ => None,
        };
        let engine = Arc::new(server_stats::Engine::from_lookup(&get).unwrap());
        let sizing = Arc::new(crate::model_sizing::Sizing::from_lookup(
            engine.kind(),
            Arc::clone(&engine),
            &get,
        ));
        let maint = Arc::new(Maint::from_lookup(engine.kind(), &engine, sizing, &get).unwrap());
        let watchdog = NativeIo::from_lookup(maint, &get, &r.dir).unwrap().unwrap();
        assert_eq!(
            watchdog.unload(&serde_json::json!("qa-model"), 8.0).await,
            Some(true)
        );
        let (parts, body) = rx.try_recv().unwrap();
        assert_eq!(parts.uri.path(), "/models/unload");
        assert_eq!(body["model"], "qa-model");
        assert_eq!(body["force"].as_bool(), force.then_some(true));
        assert_eq!(
            parts
                .headers
                .get("x-noevia-gate-admin")
                .and_then(|v| v.to_str().ok()),
            admin
        );
        assert_eq!(
            parts
                .headers
                .get("x-noevia-class-token")
                .and_then(|v| v.to_str().ok()),
            if force { None } else { lane }
        );
    }
    server.abort();
}
