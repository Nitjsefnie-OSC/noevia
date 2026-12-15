//! `POST /api/diary/tag-suggestions` through the front: the real gate and a synthetic Diary sidecar
//! that keeps one synthetic file for one synthetic account. Proves the route is signed-in only, needs
//! the Diary add-on, reads only the caller's own Diary (another account's path is "not found" and
//! none of its text comes back), and says plainly when there is nothing to suggest or the Diary
//! cannot be read. The ranking itself is unit-tested in src/diary_tag_suggest.rs.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::{BodyExt, Full};
use hyper::service::service_fn;
use hyper_util::rt::TokioIo;
use noevia_server::{config::Config, diary_routes, serve::Conn, App};
use server_store::rusqlite::Connection;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::convert::Infallible;
use std::sync::{Arc, Mutex};

const SCHEMA: &str = include_str!("../../../crates/server-store/tests/fixtures/node-schema.sql");
const ADA: &str = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
const BEN: &str = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb";
const ADA_SESSION: &str = "synthetic-ada-session-0001";
const BEN_SESSION: &str = "synthetic-ben-session-0001";
const CSRF: &str = "synthetic-tags-csrf";
const ORIGIN: &str = "https://front.example.test";
const STORE_TOKEN: &str = "synthetic-store-token-0123456789abcdef";
const PATH: &str = "/api/diary/tag-suggestions";
const ADA_NOTE: &str = "# Kayaking\nKayaking on the river. The river was calm, so the kayaking was easy.\nSee [[Trips/Lakes]].";

fn hex(s: &str) -> String {
    Sha256::digest(s.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

type Log = Arc<Mutex<Vec<String>>>;
/// `(user header, path, body) -> (status, body)`.
type Answer = Arc<dyn Fn(&str, &str, &str) -> (u16, String) + Send + Sync>;

async fn sidecar(answer: Answer) -> (String, Log) {
    let log: Log = Arc::default();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let seen = Arc::clone(&log);
    tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                return;
            };
            let (seen, answer) = (Arc::clone(&seen), Arc::clone(&answer));
            tokio::spawn(async move {
                let service = service_fn(move |req: hyper::Request<hyper::body::Incoming>| {
                    let (seen, answer) = (Arc::clone(&seen), Arc::clone(&answer));
                    async move {
                        let (parts, body) = req.into_parts();
                        let user = parts
                            .headers
                            .get("x-cowork-user-id")
                            .and_then(|v| v.to_str().ok())
                            .unwrap_or("")
                            .to_owned();
                        let body =
                            String::from_utf8_lossy(&body.collect().await.unwrap().to_bytes())
                                .into_owned();
                        let path = parts.uri.path().to_owned();
                        seen.lock()
                            .unwrap()
                            .push(format!("{user} {} {path}", parts.method));
                        let (status, text) = answer(&user, &path, &body);
                        Ok::<_, Infallible>(
                            hyper::Response::builder()
                                .status(status)
                                .header("content-type", "application/json")
                                .body(Full::new(bytes::Bytes::from(text)))
                                .unwrap(),
                        )
                    }
                });
                let _ = hyper::server::conn::http1::Builder::new()
                    .serve_connection(TokioIo::new(stream), service)
                    .await;
            });
        }
    });
    (base, log)
}

/// Ada keeps `ada.md`; anyone else asking the sidecar for it is told the file is empty, as a real
/// per-account Diary does for a path it does not hold.
fn diary_of_ada() -> Answer {
    Arc::new(|user, path, body| {
        assert_eq!(path, "/api/file");
        let asked: serde_json::Value = serde_json::from_str(body).unwrap();
        let name = asked["path"].as_str().unwrap_or("");
        let content = if user == ADA && name == "ada.md" {
            serde_json::json!(ADA_NOTE)
        } else if user == ADA && name == "blank.md" {
            serde_json::json!("   \n")
        } else {
            serde_json::Value::Null
        };
        (
            200,
            serde_json::json!({ "path": name, "content": content, "version": "v1" }).to_string(),
        )
    })
}

fn seed(dir: &std::path::Path, ada_diary: bool, ben_diary: bool) {
    let db = Connection::open(server_store::db_path(dir)).unwrap();
    db.execute_batch(SCHEMA).unwrap();
    let now = noevia_server::identity::now_ms();
    for (id, name, session, diary) in [
        (ADA, "ada", ADA_SESSION, ada_diary),
        (BEN, "ben", BEN_SESSION, ben_diary),
    ] {
        db.execute(
            "INSERT INTO users(id,username,username_norm,display_name,role,password_hash,webauthn_user_id,created_at,updated_at) VALUES(?1,?2,?2,'Synthetic','member','x',?1,1,1)",
            [id, name],
        )
        .unwrap();
        if diary {
            db.execute(
                "INSERT INTO user_features(user_id,diary_enabled,updated_at) VALUES(?1,1,1)",
                [id],
            )
            .unwrap();
        }
        db.execute(
            "INSERT INTO sessions VALUES(?1,?2,?3,?4,?4,?5,'ua','127.0.0.1')",
            (hex(session), id, hex(CSRF), now, now + 86_400_000),
        )
        .unwrap();
        let marker = dir.join("users").join(id);
        std::fs::create_dir_all(&marker).unwrap();
        std::fs::write(marker.join("migration.json"), "{}").unwrap();
    }
}

fn app(dir: &std::path::Path, diary_base: &str) -> Arc<App> {
    let mut vars = HashMap::<String, String>::new();
    vars.insert("NOEVIA_LEGACY_UPSTREAM".into(), "http://127.0.0.1:9".into());
    vars.insert("NOEVIA_PROJECT_STORE_TOKEN".into(), STORE_TOKEN.into());
    vars.insert("UI_DATA_DIR".into(), dir.display().to_string());
    vars.insert("PUBLIC_ORIGIN".into(), ORIGIN.into());
    vars.insert("DIARY_BASE_URL".into(), diary_base.into());
    vars.insert("DIARY_AUTH_TOKEN".into(), "synthetic-bearer".into());
    vars.insert("DIARY_TENANT_KEY".into(), "synthetic-tenant-key".into());
    App::new(Config::from_lookup(|key| vars.get(key).cloned()).unwrap())
}

async fn call(
    app: &Arc<App>,
    method: &str,
    session: Option<&str>,
    body: &str,
) -> axum::http::Response<Body> {
    let mut req = Request::builder().method(method).uri(PATH);
    if let Some(session) = session {
        req = req
            .header(
                "cookie",
                format!("cowork_session={session}; cowork_csrf={CSRF}"),
            )
            .header("x-csrf-token", CSRF)
            .header("origin", ORIGIN);
    }
    let conn = Conn {
        peer: "127.0.0.1:1".parse().unwrap(),
        local: Some("127.0.0.1:8021".parse().unwrap()),
    };
    diary_routes::serve(
        app,
        conn,
        req.body(Body::from(body.to_owned())).unwrap(),
        PATH.into(),
    )
    .await
}

async fn json(res: axum::http::Response<Body>) -> (StatusCode, String, serde_json::Value) {
    let status = res.status();
    let text =
        String::from_utf8(res.into_body().collect().await.unwrap().to_bytes().to_vec()).unwrap();
    let value = serde_json::from_str(&text).unwrap_or(serde_json::Value::Null);
    (status, text, value)
}

fn tags(value: &serde_json::Value) -> Vec<String> {
    value["suggestions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["tag"].as_str().unwrap().to_owned())
        .collect()
}

#[tokio::test]
async fn it_needs_a_signed_in_account_with_the_diary_and_a_post() {
    let dir = tempfile::tempdir().unwrap();
    seed(dir.path(), true, false);
    let (base, heard) = sidecar(diary_of_ada()).await;
    let app = app(dir.path(), &base);
    let (status, ..) = json(call(&app, "POST", None, r#"{"path":"ada.md"}"#).await).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, text, _) =
        json(call(&app, "POST", Some(BEN_SESSION), r#"{"path":"ada.md"}"#).await).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(text, r#"{"error":"Diary add-on is disabled"}"#);
    let (status, ..) = json(call(&app, "GET", Some(ADA_SESSION), "").await).await;
    assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED);
    assert!(heard.lock().unwrap().is_empty(), "the Diary was not asked");
}

#[tokio::test]
async fn it_suggests_tags_from_the_callers_own_saved_file() {
    let dir = tempfile::tempdir().unwrap();
    seed(dir.path(), true, true);
    let (base, heard) = sidecar(diary_of_ada()).await;
    let app = app(dir.path(), &base);
    let (status, _, value) =
        json(call(&app, "POST", Some(ADA_SESSION), r#"{"path":"ada.md"}"#).await).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(value["path"], "ada.md");
    assert_eq!(value["source"], "saved-text");
    assert_eq!(tags(&value), ["kayaking", "lakes", "trips", "river"]);
    assert_eq!(
        heard.lock().unwrap().as_slice(),
        [format!("{ADA} POST /api/file")]
    );
}

#[tokio::test]
async fn another_accounts_file_is_not_found_and_none_of_its_text_comes_back() {
    let dir = tempfile::tempdir().unwrap();
    seed(dir.path(), true, true);
    let (base, heard) = sidecar(diary_of_ada()).await;
    let app = app(dir.path(), &base);
    let (status, text, _) =
        json(call(&app, "POST", Some(BEN_SESSION), r#"{"path":"ada.md"}"#).await).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    for leaked in ["kayaking", "river", "lakes", "Trips"] {
        assert!(!text.to_lowercase().contains(leaked), "{text}");
    }
    // The Diary was asked as Ben, never as Ada.
    assert_eq!(
        heard.lock().unwrap().as_slice(),
        [format!("{BEN} POST /api/file")]
    );
}

#[tokio::test]
async fn nothing_to_suggest_is_an_empty_list_not_an_error() {
    let dir = tempfile::tempdir().unwrap();
    seed(dir.path(), true, false);
    let (base, _) = sidecar(diary_of_ada()).await;
    let app = app(dir.path(), &base);
    let (status, _, value) =
        json(call(&app, "POST", Some(ADA_SESSION), r#"{"path":"blank.md"}"#).await).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(tags(&value), Vec::<String>::new());
}

#[tokio::test]
async fn a_bad_request_and_a_diary_that_cannot_be_read_say_so() {
    let dir = tempfile::tempdir().unwrap();
    seed(dir.path(), true, false);
    let (base, _) = sidecar(diary_of_ada()).await;
    let app = app(dir.path(), &base);
    for body in ["{}", r#"{"path":""}"#, r#"{"path":7}"#, "[]", "not json"] {
        let (status, ..) = json(call(&app, "POST", Some(ADA_SESSION), body).await).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    }
    let (down, _) = sidecar(Arc::new(|_, _, _| (500, r#"{"error":"boom"}"#.into()))).await;
    let dir2 = tempfile::tempdir().unwrap();
    seed(dir2.path(), true, false);
    let broken = self::app(dir2.path(), &down);
    let (status, text, _) =
        json(call(&broken, "POST", Some(ADA_SESSION), r#"{"path":"ada.md"}"#).await).await;
    assert!(status.is_server_error(), "{status} {text}");
    assert!(!text.contains("suggestions"), "{text}");
}
