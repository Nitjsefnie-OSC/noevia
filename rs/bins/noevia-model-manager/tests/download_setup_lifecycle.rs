//! Deferred setup-record lifecycle: a download with `placement` writes its record under
//! `DATA_DIR/model-setup/` only once every shard for that section completes cleanly, never at
//! queue time and never if cancelled or failed.
#![cfg(all(feature = "native-downloads", feature = "native-download-plan"))]
#![allow(clippy::unwrap_used, clippy::indexing_slicing, clippy::panic)]

use axum::{
    body::Body,
    extract::State,
    http::{header, StatusCode},
    response::IntoResponse,
    routing::get,
    Router,
};
use noevia_model_manager::{
    card::Cards,
    downloads::{Config, Downloads, Planned, Queued, TokenOrigin},
    setup::{self, Setup},
};
use rusqlite::Connection;
use serde_json::Value;
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::sync::Notify;

fn fixed_clock() -> f64 {
    1_798_500_000.0
}

type GateMap = Arc<Mutex<HashMap<String, (Arc<Notify>, Arc<Notify>)>>>;

#[derive(Clone)]
struct FakeServer {
    files: Arc<HashMap<String, Vec<u8>>>,
    fail: Arc<HashMap<String, StatusCode>>,
    gates: GateMap,
}

async fn serve_file(
    method: axum::http::Method,
    State(st): State<FakeServer>,
    axum::extract::Path(name): axum::extract::Path<String>,
) -> impl IntoResponse {
    if method == axum::http::Method::GET {
        let gate = st.gates.lock().unwrap().remove(&name);
        if let Some((arrived, release)) = gate {
            arrived.notify_one();
            release.notified().await;
        }
    }
    if let Some(&status) = st.fail.get(&name) {
        return (status, Body::from("error")).into_response();
    }
    match st.files.get(&name) {
        Some(bytes) => (
            StatusCode::OK,
            [(header::CONTENT_LENGTH, bytes.len().to_string())],
            Body::from(bytes.clone()),
        )
            .into_response(),
        None => (StatusCode::NOT_FOUND, Body::from("missing")).into_response(),
    }
}

async fn start_server(st: FakeServer) -> (String, tokio::task::JoinHandle<()>) {
    let app = Router::new()
        .route("/synthetic/repo/resolve/main/{name}", get(serve_file))
        .with_state(st);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (format!("http://127.0.0.1:{}", addr.port()), handle)
}

fn make_table(models: &std::path::Path, data: &std::path::Path, origin: &str) -> Arc<Downloads> {
    let db = data.join("model_loader.db");
    let conn = Connection::open(&db).unwrap();
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS kv (key TEXT PRIMARY KEY, value TEXT);
         CREATE TABLE IF NOT EXISTS downloads (
             id INTEGER PRIMARY KEY AUTOINCREMENT,
             repo_id TEXT, filename TEXT, dest_path TEXT,
             total_bytes INTEGER, status TEXT, error TEXT,
             started_at REAL, completed_at REAL
         );",
    )
    .unwrap();
    let table = Downloads::new(Config {
        models_dir: models.to_str().unwrap().to_owned(),
        database: db,
        max_concurrent: 4,
        token_origin: TokenOrigin::hub(),
        parallel_min: 1024 * 1024 * 1024,
        unknown_cap: noevia_model_manager::downloads::UNKNOWN_SIZE_CAP,
        clock: fixed_clock,
    })
    .unwrap();
    let cards = Cards::with_origin(data, origin).unwrap();
    table.set_cards(cards).unwrap();
    table
}

fn jobs_snapshot(table: &Downloads) -> Vec<Value> {
    let v: Value = serde_json::from_str(&table.list()).unwrap();
    v["jobs"].as_array().unwrap().clone()
}

async fn wait_settled(table: &Downloads, expected: usize) -> Vec<Value> {
    for _ in 0..200 {
        let jobs = jobs_snapshot(table);
        if jobs.len() >= expected
            && jobs
                .iter()
                .all(|j| matches!(j["status"].as_str(), Some("done" | "error" | "canceled")))
        {
            return jobs;
        }
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    panic!("downloads did not settle: {:?}", jobs_snapshot(table));
}

#[tokio::test]
async fn single_download_defers_setup_until_completion() {
    let arrived = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let mut files = HashMap::new();
    files.insert(
        "Synth-Q4_K_M.gguf".into(),
        b"synthetic-gguf-payload".to_vec(),
    );
    let mut gates = HashMap::new();
    gates.insert(
        "Synth-Q4_K_M.gguf".into(),
        (arrived.clone(), release.clone()),
    );
    let (origin, _srv) = start_server(FakeServer {
        files: Arc::new(files),
        fail: Arc::new(HashMap::new()),
        gates: Arc::new(Mutex::new(gates)),
    })
    .await;

    let models = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let table = make_table(models.path(), data.path(), &origin);
    let cards = table.cards().unwrap();

    let planned = vec![Planned {
        repo_id: "synthetic/repo".into(),
        filename: "Synth-Q4_K_M/Synth-Q4_K_M.gguf".into(),
        url: format!("{origin}/synthetic/repo/resolve/main/Synth-Q4_K_M.gguf"),
        total_bytes: 22,
    }];
    let records = setup::records(&planned, "all-gpus", 100);
    assert_eq!(records.len(), 1);
    assert_eq!(table.queue_with_setups(planned, records), Queued::Done);

    arrived.notified().await;
    // Still downloading: nothing written to DATA_DIR/model-setup yet.
    assert!(cards.setups().list().is_empty());

    release.notify_one();
    let jobs = wait_settled(&table, 1).await;
    assert_eq!(jobs[0]["status"], "done");

    let saved = cards.setups().get("Synth-Q4_K_M").unwrap();
    assert_eq!(saved.mode, "all-gpus");
    assert_eq!(saved.repo, "synthetic/repo");
    assert_eq!(saved.file, "Synth-Q4_K_M.gguf");
    assert_eq!(saved.created_at, 1_798_500_000);
}

#[tokio::test]
async fn cancelled_download_leaves_no_setup_record_and_preserves_existing() {
    let arrived = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let mut files = HashMap::new();
    files.insert("Cancel-Q4.gguf".into(), b"synthetic-bytes".to_vec());
    let mut gates = HashMap::new();
    gates.insert("Cancel-Q4.gguf".into(), (arrived.clone(), release.clone()));
    let (origin, _srv) = start_server(FakeServer {
        files: Arc::new(files),
        fail: Arc::new(HashMap::new()),
        gates: Arc::new(Mutex::new(gates)),
    })
    .await;

    let models = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let table = make_table(models.path(), data.path(), &origin);
    let cards = table.cards().unwrap();

    // Seed an existing record for another model (and verify a cancelled re-download of an existing
    // section also does not clobber it).
    let existing = Setup {
        section: "Cancel-Q4".into(),
        repo: "synthetic/old".into(),
        file: "Cancel-Q4.gguf".into(),
        mode: "single-gpu".into(),
        created_at: 42,
        applied: None,
        card: None,
    };
    assert!(cards.setups().save(&existing));

    let planned = vec![Planned {
        repo_id: "synthetic/repo".into(),
        filename: "Cancel-Q4/Cancel-Q4.gguf".into(),
        url: format!("{origin}/synthetic/repo/resolve/main/Cancel-Q4.gguf"),
        total_bytes: 15,
    }];
    let records = setup::records(&planned, "all-gpus", 100);
    assert_eq!(table.queue_with_setups(planned, records), Queued::Done);

    arrived.notified().await;
    let id = jobs_snapshot(&table)[0]["id"].as_str().unwrap().to_owned();
    assert!(table.cancel(&id));
    release.notify_one();

    let jobs = wait_settled(&table, 1).await;
    assert_eq!(jobs[0]["status"], "canceled");
    // Existing record is untouched; cancelled download never overwrote it.
    assert_eq!(cards.setups().get("Cancel-Q4"), Some(existing));
}

#[tokio::test]
async fn failed_download_writes_no_setup_record() {
    let mut fail = HashMap::new();
    fail.insert("Fail-Q4.gguf".into(), StatusCode::INTERNAL_SERVER_ERROR);
    let (origin, _srv) = start_server(FakeServer {
        files: Arc::new(HashMap::new()),
        fail: Arc::new(fail),
        gates: Arc::new(Mutex::new(HashMap::new())),
    })
    .await;

    let models = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let table = make_table(models.path(), data.path(), &origin);
    let cards = table.cards().unwrap();

    let planned = vec![Planned {
        repo_id: "synthetic/repo".into(),
        filename: "Fail-Q4/Fail-Q4.gguf".into(),
        url: format!("{origin}/synthetic/repo/resolve/main/Fail-Q4.gguf"),
        total_bytes: 15,
    }];
    let records = setup::records(&planned, "single-gpu", 100);
    assert_eq!(table.queue_with_setups(planned, records), Queued::Done);

    let jobs = wait_settled(&table, 1).await;
    assert_eq!(jobs[0]["status"], "error");
    assert!(cards.setups().list().is_empty());
}

#[tokio::test]
async fn sharded_download_waits_for_all_shards_and_aborts_on_partial_failure() {
    let arrived2 = Arc::new(Notify::new());
    let release2 = Arc::new(Notify::new());
    let mut files = HashMap::new();
    files.insert("Split-00001-of-00002.gguf".into(), b"shard-one".to_vec());
    files.insert("Split-00002-of-00002.gguf".into(), b"shard-two".to_vec());
    files.insert("Bad-00001-of-00002.gguf".into(), b"ok-shard-1".to_vec());
    let mut fail = HashMap::new();
    fail.insert("Bad-00002-of-00002.gguf".into(), StatusCode::BAD_GATEWAY);
    let mut gates = HashMap::new();
    gates.insert(
        "Split-00002-of-00002.gguf".into(),
        (arrived2.clone(), release2.clone()),
    );
    let (origin, _srv) = start_server(FakeServer {
        files: Arc::new(files),
        fail: Arc::new(fail),
        gates: Arc::new(Mutex::new(gates)),
    })
    .await;

    let models = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let table = make_table(models.path(), data.path(), &origin);
    let cards = table.cards().unwrap();

    // Case A: 2-shard model where shard 1 finishes while shard 2 is still in flight.
    let ok_plan = vec![
        Planned {
            repo_id: "synthetic/repo".into(),
            filename: "Split/Split-00001-of-00002.gguf".into(),
            url: format!("{origin}/synthetic/repo/resolve/main/Split-00001-of-00002.gguf"),
            total_bytes: 9,
        },
        Planned {
            repo_id: "synthetic/repo".into(),
            filename: "Split/Split-00002-of-00002.gguf".into(),
            url: format!("{origin}/synthetic/repo/resolve/main/Split-00002-of-00002.gguf"),
            total_bytes: 9,
        },
    ];
    let ok_records = setup::records(&ok_plan, "all-gpus", 100);
    assert_eq!(ok_records.len(), 1);
    assert_eq!(table.queue_with_setups(ok_plan, ok_records), Queued::Done);

    arrived2.notified().await;
    // Wait for shard 1 to finish while shard 2 is gated.
    for _ in 0..100 {
        if jobs_snapshot(&table)
            .iter()
            .any(|j| j["filename"] == "Split/Split-00001-of-00002.gguf" && j["status"] == "done")
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    // Shard 1 is done, shard 2 is still running -> setup record MUST NOT exist yet!
    assert_eq!(cards.setups().get("Split"), None);

    release2.notify_one();
    let jobs = wait_settled(&table, 2).await;
    assert!(jobs.iter().all(|j| j["status"] == "done"));
    assert_eq!(cards.setups().get("Split").unwrap().mode, "all-gpus");

    // Case B: 2-shard model where shard 1 succeeds and shard 2 fails -> no setup record written.
    let bad_plan = vec![
        Planned {
            repo_id: "synthetic/repo".into(),
            filename: "Bad/Bad-00001-of-00002.gguf".into(),
            url: format!("{origin}/synthetic/repo/resolve/main/Bad-00001-of-00002.gguf"),
            total_bytes: 10,
        },
        Planned {
            repo_id: "synthetic/repo".into(),
            filename: "Bad/Bad-00002-of-00002.gguf".into(),
            url: format!("{origin}/synthetic/repo/resolve/main/Bad-00002-of-00002.gguf"),
            total_bytes: 10,
        },
    ];
    let bad_records = setup::records(&bad_plan, "all-gpus", 100);
    assert_eq!(bad_records.len(), 1);
    assert_eq!(table.queue_with_setups(bad_plan, bad_records), Queued::Done);

    let jobs = wait_settled(&table, 4).await;
    assert!(jobs
        .iter()
        .any(|j| j["filename"] == "Bad/Bad-00001-of-00002.gguf" && j["status"] == "done"));
    assert!(jobs
        .iter()
        .any(|j| j["filename"] == "Bad/Bad-00002-of-00002.gguf" && j["status"] == "error"));
    assert_eq!(cards.setups().get("Bad"), None);
}
