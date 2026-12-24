//! A run waits for an answer when the account is locked (plain_no.rs): the plain "no" and the stops get through,
//! nothing else does, and the run goes on without the file it asked for.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]
use super::agents_feed::{allow_a, call, seed_database, start_app, COOKIE_A, COOKIE_B, ON, QA_A};
use axum::{
    routing::{get, post},
    Json, Router,
};
use noevia_server::App;
use serde_json::{json, Value};
use server_store::rusqlite::Connection;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

const FILE_TEXT: &str = "QA_FILE_TEXT";
const NO: &str = r#"{"choice":"reject"}"#;

/// What the model was told its tool said.
type Told = Arc<Mutex<Vec<String>>>;

/// A model that asks for one project file and then says it is done.
async fn model(told: Told) -> String {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let at = l.local_addr().unwrap();
    let models = || async {
        Json(json!({"data": [{"id": "qa-chat-model", "status": {"value": "loaded"}}]}))
    };
    let chat = move |Json(body): Json<Value>| async move {
        let said = body["messages"]
            .as_array()
            .and_then(|m| m.iter().find(|m| m["role"] == "tool"))
            .map(|m| m["content"].to_string());
        let (message, why) = if let Some(said) = said {
            told.lock().unwrap().push(said);
            (
                json!({"role": "assistant", "content": "Done without it."}),
                "stop",
            )
        } else {
            let read = json!({"id": "qa-call", "type": "function", "function": {
                "name": "read_project_file",
                "arguments": "{\"projectId\":\"qa-proj\",\"filename\":\"notes.md\"}"}});
            (
                json!({"role": "assistant", "content": null, "tool_calls": [read]}),
                "tool_calls",
            )
        };
        Json(
            json!({"choices": [{"message": message, "finish_reason": why}],
            "usage": {"prompt_tokens": 5, "completion_tokens": 5}}),
        )
    };
    let app = Router::new()
        .route("/models", get(models))
        .route("/v1/chat/completions", post(chat));
    tokio::spawn(async move {
        let _ = axum::serve(l, app).await;
    });
    format!("http://{at}")
}

struct Asked {
    dir: tempfile::TempDir,
    addr: SocketAddr,
    _stop: tokio::sync::oneshot::Sender<()>,
    app: Arc<App>,
    told: Told,
    run: String,
    card: String,
}

/// A run whose question is open.
async fn asked() -> Asked {
    let dir = tempfile::tempdir().unwrap();
    seed_database(dir.path());
    let db = Connection::open(dir.path().join("cowork.db")).unwrap();
    db.execute_batch("CREATE TABLE IF NOT EXISTS tool_policies(user_id TEXT NOT NULL, tool TEXT NOT NULL, mode TEXT NOT NULL, updated_at INTEGER NOT NULL, PRIMARY KEY(user_id, tool));").unwrap();
    db.execute(
        "INSERT INTO tool_policies VALUES(?1,'read_project_file','ask',1)",
        [QA_A],
    )
    .unwrap();
    let home = dir.path().join("users").join(QA_A);
    std::fs::create_dir_all(&home).unwrap();
    let files = json!({"projects": [{"id": "qa-proj", "name": "QA", "files": [{"name": "notes.md", "content": FILE_TEXT}]}]});
    std::fs::write(home.join("projects.json"), files.to_string()).unwrap();
    let told = Told::default();
    let model = model(Arc::clone(&told)).await;
    let env = [
        ON,
        ("MODEL_MANAGER_KIND", "llamacpp"),
        ("MODEL_MANAGER_BASE_URL", model.as_str()),
    ];
    let (addr, stop, app) = start_app(dir.path(), &env).await;
    allow_a(addr).await;
    let body = r#"{"kind":"task","effort":"low","approval":"ask","prompt":"Read notes.md"}"#;
    let (s, v) = call(addr, "POST", "/api/agents/runs", COOKIE_A, body).await;
    assert_eq!(s, 202, "{v}");
    let run = v["runId"].as_str().unwrap().to_owned();
    for _ in 0..200 {
        let (_, feed) = call(addr, "GET", "/api/agents/feed", COOKIE_A, "").await;
        for item in feed["items"].as_array().into_iter().flatten() {
            if item["approval"]["state"] == "open" {
                let card = item["approval"]["id"].as_str().unwrap().to_owned();
                return Asked {
                    dir,
                    addr,
                    _stop: stop,
                    app,
                    told,
                    run,
                    card,
                };
            }
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("the run never asked");
}

impl Asked {
    fn lock(&self) {
        let now = noevia_server::identity::now_ms();
        self.app
            .hermes_diary_bridge
            .test_set_tenant_taint_times_for_verification(
                self.dir.path(),
                QA_A,
                now,
                now + 86_400_000,
            );
    }

    fn waits(&self) -> bool {
        let agents = self.app.agents.as_ref().unwrap();
        agents.approval_kind(QA_A, &self.card).is_some()
    }

    async fn refused(&self, method: &str, path: &str, body: &str) {
        let (s, v) = call(self.addr, method, path, COOKIE_A, body).await;
        assert_eq!(s, 403, "{method} {path} {body}: {v}");
        assert_eq!(v["code"], "diary_tainted_external_refused", "{path} {body}");
    }
}

#[tokio::test]
async fn a_locked_account_may_say_no_to_a_run_and_nothing_else() {
    let a = asked().await;
    a.lock();
    let answer = format!("/api/agents/approvals/{}", a.card);
    for body in [
        r#"{"choice":"approve"}"#,
        r#"{"choice":["reject"]}"#,
        r#"{"choice":"reject","remember":true}"#,
        r#"{"decision":"deny"}"#,
        r#"["reject"]"#,
        r#"{"choice":"reject""#,
        "",
    ] {
        a.refused("POST", &answer, body).await;
    }
    a.refused("PUT", &answer, NO).await;
    a.refused("POST", "/api/agents/runs", NO).await;
    a.refused("POST", "/api/agents/feed/reply", NO).await;
    a.refused("PUT", "/api/agents/settings", NO).await;
    a.refused("GET", &format!("/api/agents/runs/{}", a.run), "")
        .await;
    // Another account gets no word about the question.
    let (s, _) = call(a.addr, "POST", &answer, COOKIE_B, NO).await;
    assert_eq!(s, 404);
    assert!(a.waits());

    let (s, v) = call(a.addr, "POST", &answer, COOKIE_A, NO).await;
    assert_eq!((s, &v["state"]), (200, &json!("rejected")), "{v}");
    for _ in 0..200 {
        if !a.told.lock().unwrap().is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    let told = a.told.lock().unwrap().clone();
    assert!(!told.is_empty(), "the run did not go on");
    assert!(!told.concat().contains(FILE_TEXT), "{told:?}");
}

#[tokio::test]
async fn a_locked_account_may_stop_one_run_and_all_of_them() {
    for all in [false, true] {
        let a = asked().await;
        a.lock();
        assert!(a.waits());
        let path = if all {
            "/api/agents/stop".to_owned()
        } else {
            format!("/api/agents/runs/{}/cancel", a.run)
        };
        let (s, v) = call(a.addr, "POST", &path, COOKIE_A, "{}").await;
        assert_eq!(s, 200, "{path}: {v}");
        for _ in 0..200 {
            if !a.waits() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        assert!(!a.waits(), "{path}: the question is still open");
        assert!(a.told.lock().unwrap().is_empty(), "{path}");
    }
}

#[tokio::test]
async fn unlocked_an_agent_question_is_answered_as_before() {
    let a = asked().await;
    let answer = format!("/api/agents/approvals/{}", a.card);
    for body in [
        r#"{"choice":["reject"]}"#,
        r#"{"choice":"reject","remember":true}"#,
        r#"{"choice":"reject""#,
    ] {
        let (s, v) = call(a.addr, "POST", &answer, COOKIE_A, body).await;
        assert_eq!(s, 400, "{body}: {v}");
    }
    let yes = r#"{"choice":"approve"}"#;
    let (s, v) = call(a.addr, "POST", &answer, COOKIE_A, yes).await;
    assert_eq!((s, &v["state"]), (200, &json!("approved")), "{v}");
}
