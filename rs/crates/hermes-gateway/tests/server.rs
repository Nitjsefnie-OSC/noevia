//! The running gateway: a real listener, Noevia's real sign-in gate over a synthetic `cowork.db`,
//! and two stand-in Hermes instances that insist on their own account's key. Synthetic data only.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use bytes::Bytes;
use hermes_gateway::identity::{derive_scope, derive_upstream_key, AccountId, ScopeSecret};
use hermes_gateway::serve::{serve, Body as GatewayBody, Limits, Service};
use hermes_gateway::settings::Settings;
use http_body_util::{BodyExt, Full};
use hyper::body::Incoming;
use hyper::service::service_fn;
use hyper::{Request, Response};
use hyper_util::rt::TokioIo;
use server_store::rusqlite::Connection;
use std::collections::HashMap;
use std::convert::Infallible;
use std::fs;
use std::net::SocketAddr;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, oneshot, Notify};

#[path = "server/phone.rs"]
mod phone;

const SCOPE: &str = "synthetic-scope-secret-0123456789abcdef";
const UPSTREAM: &str = "synthetic-upstream-secret-0123456789abc";
const ORIGIN: &str = "https://qa.noevia.test";
const A: &str = "qa-user-a";
const B: &str = "qa-user-b";
const NOBODY: &str = "qa-user-unprovisioned";
const LEGACY: &str = "synthetic-legacy-token-000000000000";

/// One request as an instance received it.
#[derive(Debug, Clone)]
struct Seen {
    method: String,
    path: String,
    headers: Vec<(String, String)>,
    body: String,
}

impl Seen {
    fn header(&self, name: &str) -> Vec<&str> {
        self.headers
            .iter()
            .filter(|(n, _)| n == name)
            .map(|(_, v)| v.as_str())
            .collect()
    }
}

#[derive(Clone)]
struct Fake {
    /// "a" or "b": ids it hands out carry it.
    tag: &'static str,
    key: String,
    profile: String,
    seen: Arc<Mutex<Vec<Seen>>>,
    /// Lets a stream finish.
    release: Arc<Notify>,
}

impl Fake {
    fn seen(&self) -> Vec<Seen> {
        self.seen.lock().unwrap().clone()
    }
}

fn answer(status: u16, kind: &str, body: String) -> Response<GatewayBody> {
    Response::builder()
        .status(status)
        .header("content-type", kind)
        .header("set-cookie", "cowork_session=planted-by-upstream")
        .header("x-hermes-session-key", "echoed")
        .header("server", "stand-in")
        .body(GatewayBody::Full(Some(Bytes::from(body))))
        .unwrap()
}

fn json(status: u16, body: String) -> Response<GatewayBody> {
    answer(status, "application/json; charset=utf-8", body)
}

/// The message that makes an instance answer without end.
const FLOOD: &str = r#"{"message":"flood"}"#;

async fn instance(fake: Fake, req: Request<Incoming>) -> Result<Response<GatewayBody>, Infallible> {
    let (parts, body) = req.into_parts();
    let body = body.collect().await.unwrap().to_bytes();
    let headers: Vec<(String, String)> = parts
        .headers
        .iter()
        .map(|(n, v)| (n.as_str().to_string(), v.to_str().unwrap().to_string()))
        .collect();
    let path = parts.uri.path().to_string();
    fake.seen.lock().unwrap().push(Seen {
        method: parts.method.to_string(),
        path: path.clone(),
        headers: headers.clone(),
        body: String::from_utf8_lossy(&body).into_owned(),
    });
    let bearer = format!("Bearer {}", fake.key);
    if !headers
        .iter()
        .any(|(n, v)| n == "authorization" && *v == bearer)
    {
        return Ok(json(401, "{}".into()));
    }
    let Some(rest) = path.strip_prefix(&format!("/p/{}", fake.profile)) else {
        return Ok(json(404, "{}".into()));
    };
    let t = fake.tag;
    Ok(match (parts.method.as_str(), rest) {
        ("POST", "/api/sessions") => json(201, format!(r#"{{"session":{{"id":"sess_{t}"}}}}"#)),
        ("GET", "/api/sessions") => json(200, format!(r#"{{"data":[{{"id":"listed_{t}"}}]}}"#)),
        ("POST", "/v1/runs") => json(202, format!(r#"{{"run_id":"run_{t}"}}"#)),
        ("POST", "/v1/responses") => {
            json(200, format!(r#"{{"object":"response","id":"resp_{t}"}}"#))
        }
        ("POST", "/v1/chat/completions") => {
            let mut res = json(200, "{}".into());
            res.headers_mut().insert(
                "x-hermes-session-id",
                format!("completion_{t}").parse().unwrap(),
            );
            res
        }
        // Sent as fast as it is taken; `release` says when nobody takes it any more.
        ("POST", p) if p.ends_with("/chat/stream") && &body[..] == FLOOD.as_bytes() => {
            let (tx, rx) = mpsc::channel(4);
            let release = Arc::clone(&fake.release);
            tokio::spawn(async move {
                let piece = Bytes::from(": qa\n\n".repeat(10_000));
                while tx.send(piece.clone()).await.is_ok() {}
                release.notify_one();
            });
            Response::builder()
                .header("content-type", "text/event-stream")
                .body(GatewayBody::Stream(rx, oneshot::channel().1))
                .unwrap()
        }
        ("POST", p) if p.ends_with("/chat/stream") => {
            let (tx, rx) = mpsc::channel(4);
            let release = Arc::clone(&fake.release);
            tokio::spawn(async move {
                let first = format!(
                    "event: run.started\ndata: {{\"session_id\":\"sess_{t}\",\"run_id\":\"streamrun_{t}\"}}\n\n"
                );
                let _ = tx.send(Bytes::from(first)).await;
                let prompt = format!(
                    "event: approval.request\ndata: {{\"event\":\"approval.request\",\"run_id\":\"streamrun_{t}\",\"request_id\":\"stream_{t}\",\"execution_generation\":1}}\n\n"
                );
                let _ = tx.send(Bytes::from(prompt)).await;
                release.notified().await;
                let _ = tx.send(Bytes::from("event: done\ndata: {}\n\n")).await;
            });
            Response::builder()
                .header("content-type", "text/event-stream")
                .body(GatewayBody::Stream(rx, oneshot::channel().1))
                .unwrap()
        }
        // Approval prompts, in the shapes the pinned Hermes uses for a run's events and status.
        ("GET", p) if p.ends_with("/events") => answer(
            200,
            "text/event-stream",
            ["ev", "late"]
                .map(|id| {
                    let ttl = if id == "late" { 0 } else { 60 };
                    format!(
                        "id: 1\ndata: {{\"event\":\"approval.request\",\"run_id\":\"run_{t}\",\"prompt_id\":\"{id}_{t}\",\"execution_generation\":1,\"command\":\"<write to AGENTS.md>\",\"choices\":[\"once\",\"deny\"],\"timeout_s\":{ttl}}}\n\n"
                    )
                })
                .concat(),
        ),
        ("GET", p) if p.starts_with("/v1/runs/") => json(
            200,
            format!(
                r#"{{"instance":"{t}","pending_controls":[{{"kind":"approval","prompt_id":"polled_{t}","execution_generation":1}}]}}"#
            ),
        ),
        ("GET", "/v1/skills") => answer(200, "text/html", "<script>x()</script>".into()),
        ("GET", "/v1/toolsets") => Response::builder()
            .status(302)
            .header("location", "http://10.0.0.1/")
            .body(GatewayBody::Full(None))
            .unwrap(),
        _ => json(200, format!(r#"{{"instance":"{t}"}}"#)),
    })
}

async fn start_instance(tag: &'static str, account: &str) -> (Fake, SocketAddr) {
    let scope = ScopeSecret::new(SCOPE.as_bytes().to_vec()).unwrap();
    let upstream = ScopeSecret::new(UPSTREAM.as_bytes().to_vec()).unwrap();
    let account = AccountId::new(account).unwrap();
    let fake = Fake {
        tag,
        key: derive_upstream_key(&upstream, &account).to_string(),
        profile: derive_scope(&scope, &account).profile.as_str().to_string(),
        seen: Arc::default(),
        release: Arc::new(Notify::new()),
    };
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let at = listener.local_addr().unwrap();
    let served = fake.clone();
    tokio::spawn(async move {
        loop {
            let (stream, _) = listener.accept().await.unwrap();
            let fake = served.clone();
            tokio::spawn(async move {
                let _ = hyper::server::conn::http1::Builder::new()
                    .serve_connection(
                        TokioIo::new(stream),
                        service_fn(move |req| instance(fake.clone(), req)),
                    )
                    .await;
            });
        }
    });
    (fake, at)
}

fn write_private(path: &PathBuf, body: &str, mode: u32) {
    fs::write(path, body).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
}

/// Users A, B and an unprovisioned one, each with a live browser session `s-<id>` / `c-<id>`.
fn database(dir: &std::path::Path) {
    let db = Connection::open(server_store::db_path(dir)).unwrap();
    db.execute_batch(include_str!(
        "../../server-store/tests/fixtures/node-schema.sql"
    ))
    .unwrap();
    for id in [A, B, NOBODY] {
        db.execute(
            "INSERT INTO users(id,username,username_norm,display_name,role,password_hash,webauthn_user_id,created_at,updated_at)
             VALUES(?1,?1,?1,?1,'admin','x',?1,0,0)",
            [id],
        )
        .unwrap();
        db.execute(
            "INSERT INTO sessions(id_hash,user_id,csrf_hash,created_at,last_seen_at,expires_at,user_agent,ip)
             VALUES(?1,?2,?3,0,?4,?4,'qa','127.0.0.1')",
            (
                server_auth::js::digest(&format!("s-{id}")),
                id,
                server_auth::js::digest(&format!("c-{id}")),
                4_000_000_000_000_i64,
            ),
        )
        .unwrap();
    }
    // A native client of user A.
    db.execute(
        "INSERT INTO device_grants(id,user_id,client_name,created_at,last_used_at,expires_at,ip,user_agent)
         VALUES('g1',?1,'qa phone',0,0,4000000000000,'127.0.0.1','qa')",
        [A],
    )
    .unwrap();
    db.execute(
        "INSERT INTO device_tokens(token_hash,grant_id,kind,created_at,expires_at) VALUES(?1,'g1','access',0,4000000000000)",
        [server_auth::js::digest("nva_synthetic_device_token")],
    )
    .unwrap();
}

struct Rig {
    dir: tempfile::TempDir,
    env: HashMap<String, String>,
    a: Fake,
    b: Fake,
    at: SocketAddr,
}

async fn rig() -> Rig {
    let dir = tempfile::tempdir().unwrap();
    let (a, at_a) = start_instance("a", A).await;
    let (b, at_b) = start_instance("b", B).await;
    let data = dir.path().join("data");
    let state = dir.path().join("state");
    for d in [&data, &state] {
        fs::create_dir(d).unwrap();
        fs::set_permissions(d, fs::Permissions::from_mode(0o700)).unwrap();
    }
    database(&data);
    let scope = dir.path().join("scope.key");
    let upstream = dir.path().join("upstream.key");
    let table = dir.path().join("upstreams.tsv");
    write_private(&scope, &format!("{SCOPE}\n"), 0o600);
    write_private(&upstream, &format!("{UPSTREAM}\n"), 0o600);
    write_private(
        &table,
        &format!("{} {at_a}\n{} {at_b}\n", a.profile, b.profile),
        0o644,
    );
    let text = |p: &PathBuf| p.to_str().unwrap().to_string();
    let env: HashMap<String, String> = [
        ("NOEVIA_HERMES_BIND", "127.0.0.1:1".to_string()),
        ("NOEVIA_HERMES_GATEWAY", "1".to_string()),
        ("PUBLIC_ORIGIN", ORIGIN.to_string()),
        ("UI_DATA_DIR", text(&data)),
        ("NOEVIA_HERMES_SCOPE_SECRET_FILE", text(&scope)),
        ("NOEVIA_HERMES_UPSTREAM_SECRET_FILE", text(&upstream)),
        ("NOEVIA_HERMES_UPSTREAMS_FILE", text(&table)),
        ("NOEVIA_HERMES_UPSTREAM_ADDRS", "127.0.0.1".to_string()),
        ("NOEVIA_HERMES_STATE_DIR", text(&state)),
        ("UI_AUTH_TOKEN", LEGACY.to_string()),
        ("LEGACY_AUTH_COMPAT", "true".to_string()),
        ("TRUST_PROXY", "true".to_string()),
        ("NOEVIA_FEATURE_NATIVE_CLIENT_AUTH", "true".to_string()),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_string(), v))
    .collect();
    let at = start_gateway(&env).await;
    Rig { dir, env, a, b, at }
}

async fn start_gateway(env: &HashMap<String, String>) -> SocketAddr {
    start_gateway_idle(env, Duration::from_secs(20)).await
}

async fn start_gateway_idle(env: &HashMap<String, String>, idle: Duration) -> SocketAddr {
    let settings = Settings::from_lookup(|k| env.get(k).cloned()).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let at = listener.local_addr().unwrap();
    let limits = Limits {
        idle,
        ..Limits::default()
    };
    tokio::spawn(serve(listener, Service::new(settings.live, limits)));
    at
}

async fn send(
    at: SocketAddr,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: &str,
) -> Response<Incoming> {
    let stream = TcpStream::connect(at).await.unwrap();
    let (mut sender, conn) = hyper::client::conn::http1::handshake(TokioIo::new(stream))
        .await
        .unwrap();
    tokio::spawn(conn);
    let mut req = Request::builder()
        .method(method)
        .uri(path)
        .header("host", "qa.noevia.test");
    for (n, v) in headers {
        req = req.header(*n, *v);
    }
    sender
        .send_request(req.body(Full::new(Bytes::from(body.to_string()))).unwrap())
        .await
        .unwrap()
}

/// A browser request from `user`'s signed-in session, with CSRF and Origin as the web app sends them.
async fn browser(
    at: SocketAddr,
    user: &str,
    method: &str,
    path: &str,
    extra: &[(&str, &str)],
    body: &str,
) -> (u16, String) {
    let cookie = format!("cowork_session=s-{user}; cowork_csrf=c-{user}");
    let csrf = format!("c-{user}");
    let mut headers = vec![
        ("cookie", cookie.as_str()),
        ("x-csrf-token", csrf.as_str()),
        ("origin", ORIGIN),
        ("content-type", "application/json"),
    ];
    headers.extend_from_slice(extra);
    let res = send(at, method, path, &headers, body).await;
    let status = res.status().as_u16();
    let body = res.into_body().collect().await.unwrap().to_bytes();
    (status, String::from_utf8_lossy(&body).into_owned())
}

async fn status(res: Response<Incoming>) -> u16 {
    res.status().as_u16()
}

const EVERY_ROUTE: [(&str, &str); 23] = [
    ("GET", "/hermes/v1/models"),
    ("GET", "/hermes/v1/capabilities"),
    ("GET", "/hermes/v1/skills"),
    ("GET", "/hermes/v1/toolsets"),
    ("GET", "/hermes/api/sessions"),
    ("POST", "/hermes/api/sessions"),
    ("GET", "/hermes/api/sessions/sess_a"),
    ("PATCH", "/hermes/api/sessions/sess_a"),
    ("DELETE", "/hermes/api/sessions/sess_a"),
    ("GET", "/hermes/api/sessions/sess_a/messages"),
    ("POST", "/hermes/api/sessions/sess_a/fork"),
    ("POST", "/hermes/api/sessions/sess_a/chat"),
    ("POST", "/hermes/api/sessions/sess_a/chat/stream"),
    ("POST", "/hermes/v1/chat/completions"),
    ("POST", "/hermes/v1/responses"),
    ("GET", "/hermes/v1/responses/resp_a"),
    ("DELETE", "/hermes/v1/responses/resp_a"),
    ("POST", "/hermes/v1/runs"),
    ("GET", "/hermes/v1/runs/run_a"),
    ("GET", "/hermes/v1/runs/run_a/events"),
    ("POST", "/hermes/v1/runs/run_a/approval"),
    ("POST", "/hermes/v1/runs/run_a/steer"),
    ("POST", "/hermes/v1/runs/run_a/stop"),
];

#[tokio::test]
async fn without_a_credential_every_route_is_401_and_nothing_is_forwarded() {
    let rig = rig().await;
    let legacy = format!("Bearer {LEGACY}");
    let key = format!("Bearer {}", rig.a.key);
    for (method, path) in EVERY_ROUTE {
        for headers in [
            vec![],
            vec![("cookie", "cowork_session=forged")],
            vec![("authorization", "Bearer nvh_synthetic_app_key")],
            vec![("authorization", "Bearer nva_wrong")],
            // The legacy admin token is not accepted here, nor is an instance's own key.
            vec![("authorization", legacy.as_str())],
            vec![("authorization", key.as_str())],
        ] {
            let res = send(rig.at, method, path, &headers, "{}").await;
            assert_eq!(status(res).await, 401, "{method} {path} {headers:?}");
        }
    }
    assert!(rig.a.seen().is_empty() && rig.b.seen().is_empty());
    // Health is the gateway's own answer; anything outside the mount or the allowlist is 404.
    assert_eq!(
        status(send(rig.at, "GET", "/hermes/health", &[], "").await).await,
        200
    );
    for path in [
        "/v1/models",
        "/hermesv1/models",
        "/hermes",
        "/hermes/p/default/v1/models",
        "/hermes/api/jobs",
    ] {
        assert_eq!(
            status(send(rig.at, "GET", path, &[], "").await).await,
            404,
            "{path}"
        );
    }
}

#[tokio::test]
async fn the_switch_off_answers_404_and_reads_no_secret() {
    let env: HashMap<String, String> = [
        ("NOEVIA_HERMES_BIND", "127.0.0.1:1"),
        ("NOEVIA_HERMES_SCOPE_SECRET_FILE", "/nonexistent"),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_string(), v.to_string()))
    .collect();
    let at = start_gateway(&env).await;
    for (method, path) in EVERY_ROUTE.into_iter().chain([("GET", "/hermes/health")]) {
        assert_eq!(
            status(send(at, method, path, &[], "").await).await,
            404,
            "{path}"
        );
    }
}

#[tokio::test]
async fn one_account_can_never_read_or_act_on_anothers_session_or_run() {
    let rig = rig().await;
    // A creates a session, a run and a response.
    assert_eq!(
        browser(rig.at, A, "POST", "/hermes/api/sessions", &[], "{}")
            .await
            .0,
        201
    );
    assert_eq!(
        browser(
            rig.at,
            A,
            "POST",
            "/hermes/v1/runs",
            &[],
            r#"{"input":"x"}"#
        )
        .await
        .0,
        202
    );
    assert_eq!(
        browser(
            rig.at,
            A,
            "POST",
            "/hermes/v1/responses",
            &[],
            r#"{"input":"x"}"#
        )
        .await
        .0,
        200
    );
    assert_eq!(
        browser(rig.at, A, "GET", "/hermes/api/sessions/sess_a", &[], "")
            .await
            .0,
        200
    );
    assert_eq!(
        browser(rig.at, A, "GET", "/hermes/v1/runs/run_a", &[], "")
            .await
            .0,
        200
    );
    assert_eq!(
        browser(rig.at, A, "GET", "/hermes/v1/responses/resp_a", &[], "")
            .await
            .0,
        200
    );
    let before = rig.a.seen().len();

    for (method, path) in EVERY_ROUTE {
        if !(path.contains("sess_a") || path.contains("run_a") || path.contains("resp_a")) {
            continue;
        }
        let body = if path.ends_with("approval") {
            r#"{"request_id":"q","execution_generation":1,"choice":"once"}"#
        } else {
            ""
        };
        let (code, _) = browser(rig.at, B, method, path, &[], body).await;
        assert_eq!(code, 404, "B on {method} {path}");
    }
    for (path, body, extra) in [
        (
            "/hermes/v1/chat/completions",
            "{}",
            vec![("x-hermes-session-id", "sess_a")],
        ),
        (
            "/hermes/v1/runs",
            r#"{"input":"x","session_id":"sess_a"}"#,
            vec![],
        ),
        (
            "/hermes/v1/runs",
            r#"{"input":"x","previous_response_id":"resp_a"}"#,
            vec![],
        ),
        (
            "/hermes/v1/responses",
            r#"{"input":"x","previous_response_id":"resp_a"}"#,
            vec![],
        ),
    ] {
        let (code, _) = browser(rig.at, B, "POST", path, &extra, body).await;
        assert_eq!(code, 404, "B on {path} {body}");
    }
    assert_eq!(rig.a.seen().len(), before, "B reached A's instance");
    assert!(
        rig.b.seen().is_empty(),
        "B's refused requests were forwarded"
    );

    // Ownership is saved: a restarted gateway still knows both sides.
    let again = start_gateway(&rig.env).await;
    assert_eq!(
        browser(again, A, "GET", "/hermes/v1/runs/run_a", &[], "")
            .await
            .0,
        200
    );
    assert_eq!(
        browser(again, B, "GET", "/hermes/v1/runs/run_a", &[], "")
            .await
            .0,
        404
    );

    // After A deletes the session, the id is gone.
    assert_eq!(
        browser(again, A, "DELETE", "/hermes/api/sessions/sess_a", &[], "")
            .await
            .0,
        200
    );
    assert_eq!(
        browser(again, A, "GET", "/hermes/api/sessions/sess_a", &[], "")
            .await
            .0,
        404
    );
}

#[tokio::test]
async fn ids_from_a_listing_and_a_completion_header_belong_to_that_account_only() {
    let rig = rig().await;
    assert_eq!(
        browser(rig.at, A, "GET", "/hermes/api/sessions/listed_a", &[], "")
            .await
            .0,
        404
    );
    assert_eq!(
        browser(rig.at, A, "GET", "/hermes/api/sessions", &[], "")
            .await
            .0,
        200
    );
    assert_eq!(
        browser(rig.at, A, "POST", "/hermes/v1/chat/completions", &[], "{}")
            .await
            .0,
        200
    );
    for id in ["listed_a", "completion_a"] {
        let path = format!("/hermes/api/sessions/{id}");
        assert_eq!(
            browser(rig.at, A, "GET", &path, &[], "").await.0,
            200,
            "{id}"
        );
        assert_eq!(
            browser(rig.at, B, "GET", &path, &[], "").await.0,
            404,
            "{id}"
        );
    }
}

#[tokio::test]
async fn the_instance_sees_only_server_derived_identity() {
    let rig = rig().await;
    for header in [
        ("x-hermes-session-key", "nv1.nv-victim.0000"),
        ("x-mcp-scope", "nvs1.victim"),
        ("x_noevia_user", B),
        ("x-noevia-account", B),
    ] {
        let (code, _) = browser(rig.at, A, "GET", "/hermes/v1/models", &[header], "").await;
        assert_eq!(code, 400, "{header:?}");
    }
    assert!(rig.a.seen().is_empty());

    let (code, _) = browser(
        rig.at,
        A,
        "POST",
        "/hermes/v1/runs?profile=default",
        &[
            ("authorization", "Basic planted"),
            ("x-forwarded-for", "10.0.0.9"),
        ],
        r#"{"input":"x"}"#,
    )
    .await;
    assert_eq!(code, 202);
    let seen = rig.a.seen().pop().unwrap();
    assert_eq!(seen.method, "POST");
    assert_eq!(seen.path, format!("/p/{}/v1/runs", rig.a.profile));
    assert_eq!(
        seen.header("authorization"),
        vec![format!("Bearer {}", rig.a.key)]
    );
    let session_key = seen.header("x-hermes-session-key");
    assert_eq!(session_key.len(), 1);
    assert!(session_key[0].starts_with(&format!("nv1.{}.", rig.a.profile)));
    for name in ["cookie", "x-csrf-token", "origin", "x-forwarded-for"] {
        assert!(seen.header(name).is_empty(), "{name} was forwarded");
    }
    assert_eq!(seen.body, r#"{"input":"x"}"#);

    // Response headers: nothing of the instance's cookies or keys comes back.
    let cookie = format!("cowork_session=s-{A}");
    let res = send(
        rig.at,
        "GET",
        "/hermes/v1/models",
        &[("cookie", cookie.as_str())],
        "",
    )
    .await;
    assert_eq!(res.status(), 200);
    for name in ["set-cookie", "x-hermes-session-key", "server"] {
        assert!(res.headers().get(name).is_none(), "{name} came back");
    }
    assert_eq!(
        res.headers().get("x-content-type-options").unwrap(),
        "nosniff"
    );
}

#[tokio::test]
async fn browser_writes_need_csrf_and_this_origin() {
    let rig = rig().await;
    let cookie = format!("cowork_session=s-{A}; cowork_csrf=c-{A}");
    let csrf = format!("c-{A}");
    let other = format!("c-{B}");
    for headers in [
        vec![("origin", ORIGIN)],
        vec![("origin", ORIGIN), ("x-csrf-token", other.as_str())],
        vec![
            ("origin", "https://evil.example"),
            ("x-csrf-token", csrf.as_str()),
        ],
        vec![("x-csrf-token", csrf.as_str())],
        vec![
            ("sec-fetch-site", "cross-site"),
            ("x-csrf-token", csrf.as_str()),
        ],
    ] {
        let mut all = vec![("cookie", cookie.as_str())];
        all.extend(headers);
        let res = send(rig.at, "POST", "/hermes/v1/runs", &all, "{}").await;
        assert_eq!(status(res).await, 403, "{all:?}");
    }
    assert!(rig.a.seen().is_empty());
}

#[tokio::test]
async fn a_device_token_reaches_its_own_instance_but_cannot_grant_for_ever() {
    let rig = rig().await;
    let device = [("authorization", "Bearer nva_synthetic_device_token")];
    let res = send(
        rig.at,
        "POST",
        "/hermes/v1/runs",
        &device,
        r#"{"input":"x"}"#,
    )
    .await;
    assert_eq!(status(res).await, 202);
    let res = send(
        rig.at,
        "POST",
        "/hermes/v1/runs/run_a/approval",
        &device,
        r#"{"request_id":"q","execution_generation":1,"choice":"always"}"#,
    )
    .await;
    assert_eq!(status(res).await, 400);
    assert_eq!(rig.a.seen().len(), 1);
}

#[tokio::test]
async fn disabled_accounts_and_unprovisioned_accounts_get_nothing() {
    let rig = rig().await;
    assert_eq!(
        browser(rig.at, NOBODY, "GET", "/hermes/v1/models", &[], "")
            .await
            .0,
        403
    );
    assert_eq!(
        browser(rig.at, A, "GET", "/hermes/v1/models", &[], "")
            .await
            .0,
        200
    );
    let db = Connection::open(server_store::db_path(&rig.dir.path().join("data"))).unwrap();
    db.execute("UPDATE users SET disabled_at=1 WHERE id=?1", [A])
        .unwrap();
    assert_eq!(
        browser(rig.at, A, "GET", "/hermes/v1/models", &[], "")
            .await
            .0,
        401
    );
    assert_eq!(rig.a.seen().len(), 1);
    assert!(rig.b.seen().is_empty());
}

#[tokio::test]
async fn a_stream_arrives_as_it_is_made_and_its_run_is_already_owned() {
    let rig = rig().await;
    assert_eq!(
        browser(rig.at, A, "POST", "/hermes/api/sessions", &[], "{}")
            .await
            .0,
        201
    );
    let cookie = format!("cowork_session=s-{A}; cowork_csrf=c-{A}");
    let csrf = format!("c-{A}");
    let headers = [
        ("cookie", cookie.as_str()),
        ("x-csrf-token", csrf.as_str()),
        ("origin", ORIGIN),
    ];
    let res = send(
        rig.at,
        "POST",
        "/hermes/api/sessions/sess_a/chat/stream",
        &headers,
        r#"{"message":"hi"}"#,
    )
    .await;
    assert_eq!(res.status(), 200);
    assert_eq!(
        res.headers().get("content-type").unwrap(),
        "text/event-stream"
    );
    assert_eq!(res.headers().get("x-accel-buffering").unwrap(), "no");
    let mut body = res.into_body();
    // The instance is still waiting, so this frame was not held back.
    let first = tokio::time::timeout(Duration::from_secs(10), body.frame())
        .await
        .expect("first frame was buffered")
        .unwrap()
        .unwrap()
        .into_data()
        .unwrap();
    assert!(String::from_utf8_lossy(&first).contains("streamrun_a"));
    assert_eq!(
        browser(
            rig.at,
            A,
            "POST",
            "/hermes/v1/runs/streamrun_a/stop",
            &[],
            ""
        )
        .await
        .0,
        200
    );
    assert_eq!(
        browser(
            rig.at,
            B,
            "POST",
            "/hermes/v1/runs/streamrun_a/stop",
            &[],
            ""
        )
        .await
        .0,
        404
    );
    rig.a.release.notify_one();
    let rest = body.collect().await.unwrap().to_bytes();
    assert!(String::from_utf8_lossy(&rest).contains("event: done"));
}

/// A client that reads slower than the answer comes, until the gateway gives up on it.
#[tokio::test]
async fn an_answer_cut_behind_a_slow_reader_does_not_look_complete() {
    let rig = rig().await;
    let at = start_gateway_idle(&rig.env, Duration::from_secs(2)).await;
    assert_eq!(
        browser(at, A, "POST", "/hermes/api/sessions", &[], "{}")
            .await
            .0,
        201
    );
    let cookie = format!("cowork_session=s-{A}; cowork_csrf=c-{A}");
    let csrf = format!("c-{A}");
    let headers = [
        ("cookie", cookie.as_str()),
        ("x-csrf-token", csrf.as_str()),
        ("origin", ORIGIN),
    ];
    let res = send(
        at,
        "POST",
        "/hermes/api/sessions/sess_a/chat/stream",
        &headers,
        FLOOD,
    )
    .await;
    assert_eq!(res.status(), 200);
    tokio::time::timeout(Duration::from_secs(60), rig.a.release.notified())
        .await
        .expect("the gateway gives up on a client that does not read");
    let mut body = res.into_body();
    let (mut bytes, mut broken) = (0, false);
    while let Some(next) = body.frame().await {
        match next {
            Ok(frame) => bytes += frame.into_data().unwrap().len(),
            Err(_) => {
                broken = true;
                break;
            }
        }
    }
    assert!(bytes > 0);
    assert!(broken, "a cut answer must not look complete");
}

/// What was queued before the cut is still read, then the cut is told, once.
#[tokio::test]
async fn a_cut_is_told_after_everything_that_was_queued() {
    let (tx, rx) = mpsc::channel(2);
    let (cut, was_cut) = oneshot::channel();
    let mut body = GatewayBody::Stream(rx, was_cut);
    for piece in ["one", "two"] {
        tx.try_send(Bytes::from(piece)).unwrap();
    }
    assert!(tx.try_send(Bytes::from("full")).is_err());
    cut.send("response too long").unwrap();
    drop(tx);
    for piece in ["one", "two"] {
        let data = body.frame().await.unwrap().unwrap().into_data().unwrap();
        assert_eq!(data, piece);
    }
    let told = body.frame().await.unwrap().unwrap_err();
    assert_eq!(told.to_string(), "response too long");
    assert!(body.frame().await.is_none());
}

#[tokio::test]
async fn odd_answers_from_an_instance_do_not_reach_the_browser() {
    let rig = rig().await;
    // HTML on the web origin would be script; a redirect would point the browser elsewhere.
    for path in ["/hermes/v1/skills", "/hermes/v1/toolsets"] {
        let (code, body) = browser(rig.at, A, "GET", path, &[], "").await;
        assert_eq!(code, 502, "{path}");
        assert!(!body.contains("script"));
    }
    // A wrong key at the instance (re-keyed, not re-provisioned) is not shown as "signed out".
    let upstream = rig.dir.path().join("upstream.key");
    write_private(&upstream, "another-synthetic-upstream-secret-0123", 0o600);
    let at = start_gateway(&rig.env).await;
    assert_eq!(
        browser(at, A, "GET", "/hermes/v1/models", &[], "").await.0,
        502
    );
}

#[tokio::test]
async fn an_unreachable_instance_a_pause_file_and_a_large_body_fail_closed() {
    let rig = rig().await;
    let big = format!(r#"{{"input":"{}"}}"#, "x".repeat(1024 * 1024));
    assert_eq!(
        browser(rig.at, A, "POST", "/hermes/v1/runs", &[], &big)
            .await
            .0,
        413
    );

    let mut env = rig.env.clone();
    let paused = rig.dir.path().join("PAUSED");
    env.insert(
        "NOEVIA_HERMES_PAUSE_FILE".into(),
        paused.to_str().unwrap().into(),
    );
    let at = start_gateway(&env).await;
    assert_eq!(
        browser(at, A, "GET", "/hermes/v1/models", &[], "").await.0,
        200
    );
    fs::write(&paused, "").unwrap();
    assert_eq!(
        browser(at, A, "GET", "/hermes/v1/models", &[], "").await.0,
        503
    );

    // A listener that is gone: refused connection, and no other address is tried.
    let gone = TcpListener::bind("127.0.0.1:0")
        .await
        .unwrap()
        .local_addr()
        .unwrap();
    let table = rig.dir.path().join("upstreams.tsv");
    write_private(&table, &format!("{} {gone}\n", rig.a.profile), 0o644);
    let at = start_gateway(&rig.env).await;
    assert_eq!(
        browser(at, A, "GET", "/hermes/v1/models", &[], "").await.0,
        502
    );
    assert_eq!(
        browser(at, B, "GET", "/hermes/v1/models", &[], "").await.0,
        403
    );

    // A source address this host does not have (the link is down): nothing is sent.
    let mut env = rig.env.clone();
    env.insert("NOEVIA_HERMES_UPSTREAM_SOURCE".into(), "10.213.77.1".into());
    let at = start_gateway(&env).await;
    assert_eq!(
        browser(at, A, "GET", "/hermes/v1/models", &[], "").await.0,
        502
    );
}

#[test]
fn bad_settings_stop_the_start() {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let rig = runtime.block_on(rig());
    let load = |env: &HashMap<String, String>| {
        Settings::from_lookup(|k| env.get(k).cloned())
            .map(|_| ())
            .err()
    };
    assert_eq!(load(&rig.env), None);
    for (name, value) in [
        ("NOEVIA_HERMES_BIND", "0.0.0.0:8643"),
        ("NOEVIA_HERMES_BIND", "8.8.8.8:8643"),
        ("NOEVIA_HERMES_BIND", "localhost:8643"),
        ("NOEVIA_HERMES_BIND", ""),
        ("PUBLIC_ORIGIN", ""),
        ("UI_DATA_DIR", ""),
        ("NOEVIA_HERMES_SCOPE_SECRET_FILE", ""),
        ("NOEVIA_HERMES_UPSTREAM_SECRET_FILE", "/nonexistent"),
        ("NOEVIA_HERMES_UPSTREAMS_FILE", ""),
        ("NOEVIA_HERMES_UPSTREAM_ADDRS", "10.70.0.2"),
        ("NOEVIA_HERMES_UPSTREAM_ADDRS", "0.0.0.0"),
        ("NOEVIA_HERMES_STATE_DIR", "/nonexistent"),
        ("NOEVIA_HERMES_UPSTREAM_SOURCE", "8.8.8.8"),
        ("NOEVIA_FEATURE_NATIVE_CLIENT_AUTH", "maybe"),
    ] {
        let mut env = rig.env.clone();
        env.insert(name.into(), value.into());
        assert!(load(&env).is_some(), "{name}={value}");
    }
    let mut same = rig.env.clone();
    same.insert(
        "NOEVIA_HERMES_UPSTREAM_SECRET_FILE".into(),
        same["NOEVIA_HERMES_SCOPE_SECRET_FILE"].clone(),
    );
    assert!(load(&same).unwrap().contains("must differ"));

    let scope = rig.dir.path().join("scope.key");
    fs::set_permissions(&scope, fs::Permissions::from_mode(0o644)).unwrap();
    let err = load(&rig.env).unwrap();
    assert!(err.contains("group or others") && !err.contains("synthetic-scope"));
    fs::set_permissions(&scope, fs::Permissions::from_mode(0o600)).unwrap();
    let table = rig.dir.path().join("upstreams.tsv");
    fs::set_permissions(&table, fs::Permissions::from_mode(0o666)).unwrap();
    assert!(load(&rig.env).is_some());
}
