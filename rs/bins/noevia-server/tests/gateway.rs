//! The inbound OpenAI-compatible gateway through the real HTTP front (step B: key, errors, rate, /v1/models).
//! Synthetic data only.
#![allow(
    dead_code,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]
use noevia_server::{
    config::Config,
    serve::{serve, Limits},
    App,
};
use serde_json::{json, Value};
use server_store::rusqlite::Connection;
use sha2::{Digest, Sha256};
use std::{collections::HashMap, net::SocketAddr, path::Path, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::oneshot,
};

const ADMIN: &str = "cccccccc-3333-4ccc-8ccc-cccccccccccc";
const MEMBER: &str = "aaaaaaaa-1111-4aaa-8aaa-aaaaaaaaaaaa";
const COOKIE_ADMIN: &str = "cowork_session=qa-token-admin; cowork_csrf=csrf";
const COOKIE_MEMBER: &str = "cowork_session=qa-token-member; cowork_csrf=csrf";
const DEVICE: &str = "nva_qa-device-token-0001";
const FORBIDDEN: &str = r#"{"error":"forbidden"}"#;
const DAY: i64 = 86_400_000;

fn hex(s: &str) -> String {
    Sha256::digest(s.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn now() -> i64 {
    noevia_server::identity::now_ms()
}

struct Reply {
    status: u16,
    body: String,
    head: String,
}

impl Reply {
    /// A response header's value (name compared without case).
    fn header(&self, name: &str) -> Option<String> {
        self.head.lines().skip(1).find_map(|l| {
            let (k, v) = l.split_once(':')?;
            k.trim()
                .eq_ignore_ascii_case(name)
                .then(|| v.trim().to_owned())
        })
    }

    fn json(&self) -> Value {
        serde_json::from_str(&self.body).unwrap_or(Value::Null)
    }
}

/// One raw HTTP/1.1 request: `target` goes on the wire exactly as given.
async fn send(
    addr: SocketAddr,
    method: &str,
    target: &str,
    headers: &[String],
    body: &str,
) -> Reply {
    let mut s = TcpStream::connect(addr).await.unwrap();
    let mut head = format!("{method} {target} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n");
    for h in headers {
        head.push_str(h);
        head.push_str("\r\n");
    }
    head.push_str(&format!("Content-Length: {}\r\n\r\n{body}", body.len()));
    s.write_all(head.as_bytes()).await.unwrap();
    let mut bytes = Vec::new();
    tokio::time::timeout(Duration::from_secs(30), s.read_to_end(&mut bytes))
        .await
        .unwrap()
        .unwrap();
    let text = String::from_utf8_lossy(&bytes).into_owned();
    let (h, b) = text.split_once("\r\n\r\n").unwrap();
    Reply {
        status: h.split_whitespace().nth(1).unwrap().parse().unwrap(),
        body: b.to_string(),
        head: h.to_string(),
    }
}

fn bearer(token: &str) -> Vec<String> {
    vec![
        format!("Authorization: Bearer {token}"),
        "Content-Type: application/json".into(),
    ]
}

fn cookie(addr: SocketAddr, cookie: &str) -> Vec<String> {
    vec![
        format!("Cookie: {cookie}"),
        "X-CSRF-Token: csrf".into(),
        format!("Origin: http://{addr}"),
        "Content-Type: application/json".into(),
    ]
}

fn seed(dir: &Path) -> Connection {
    let db = Connection::open(dir.join("cowork.db")).unwrap();
    db.execute_batch(include_str!(
        "../../../crates/server-store/tests/fixtures/node-schema.sql"
    ))
    .unwrap();
    let n = now();
    for (user, token, role) in [
        (MEMBER, "qa-token-member", "member"),
        (ADMIN, "qa-token-admin", "admin"),
    ] {
        db.execute("INSERT INTO users(id,username,username_norm,display_name,role,password_hash,webauthn_user_id,created_at,updated_at) VALUES(?1,?1,?1,'Synthetic QA',?2,'x',?1,1,1)", [user, role]).unwrap();
        db.execute(
            "INSERT INTO sessions VALUES(?1,?2,?3,?4,?4,?5,'ua','127.0.0.1')",
            (hex(token), user, hex("csrf"), n, n + DAY),
        )
        .unwrap();
    }
    db.execute(
        "INSERT INTO device_grants VALUES('qa-device-grant',?1,'Mac',?2,?2,?3,'ip','ua')",
        (ADMIN, n, n + DAY),
    )
    .unwrap();
    db.execute(
        "INSERT INTO device_tokens VALUES(?1,'qa-device-grant','access',?2,?3,NULL,NULL)",
        (hex(DEVICE), n, n + DAY),
    )
    .unwrap();
    db
}

async fn start(dir: &Path, switch_on: bool) -> (SocketAddr, oneshot::Sender<()>) {
    start_with(dir, switch_on, &[]).await
}

async fn start_with(
    dir: &Path,
    switch_on: bool,
    more: &[(&str, &str)],
) -> (SocketAddr, oneshot::Sender<()>) {
    let (addr, stop, _app) = start_with_app(dir, switch_on, more).await;
    (addr, stop)
}

async fn start_with_app(
    dir: &Path,
    switch_on: bool,
    more: &[(&str, &str)],
) -> (SocketAddr, oneshot::Sender<()>, std::sync::Arc<App>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let mut env: HashMap<&str, String> = HashMap::from([
        ("NOEVIA_LEGACY_UPSTREAM", "http://127.0.0.1:9".into()),
        ("UI_DATA_DIR", dir.display().to_string()),
        ("TRUST_PROXY", "true".into()),
        ("PUBLIC_ORIGIN", format!("http://{addr}")),
        ("MODEL_MANAGER_BASE_URL", "http://127.0.0.1:9".into()),
    ]);
    if switch_on {
        env.insert("NOEVIA_FEATURE_NATIVE_CLIENT_AUTH", "1".into());
    }
    for (k, v) in more {
        env.insert(k, (*v).to_string());
    }
    // A gateway that is on needs the gate and the agent lane's secret to start.
    if env.get("NOEVIA_GATEWAY").is_some_and(|v| v == "1")
        && !env.contains_key("MODEL_MANAGER_KIND")
    {
        env.insert("MODEL_MANAGER_KIND", "llamacpp".into());
        env.insert("INFERENCE_GATE_AGENT_TOKEN", "qa-agent-lane-secret".into());
    }
    let app = App::new(Config::from_lookup(|k| env.get(k).cloned()).unwrap());
    let (stop, rx) = oneshot::channel();
    tokio::spawn(serve(listener, app.clone(), Limits::default(), async {
        let _ = rx.await;
    }));
    (addr, stop, app)
}

/// The administrator issues a token; returns the 201's JSON.
async fn issue(addr: SocketAddr, label: &str, scopes: &[&str]) -> Value {
    let r = send(
        addr,
        "POST",
        "/api/admin/service-tokens",
        &cookie(addr, COOKIE_ADMIN),
        &json!({"label": label, "scopes": scopes}).to_string(),
    )
    .await;
    assert_eq!(r.status, 201, "{}", r.body);
    r.json()
}

fn token_of(v: &Value) -> String {
    v["token"].as_str().unwrap().to_string()
}

async fn status(addr: SocketAddr, method: &str, target: &str, token: &str, body: &str) -> Reply {
    send(addr, method, target, &bearer(token), body).await
}

fn is_forbidden(r: &Reply) -> bool {
    r.status == 403 && r.body == FORBIDDEN
}

/// The request got past the scope check to a handler or to Node (dead here, so a 502).
fn passed(r: &Reply) -> bool {
    r.status != 401 && !is_forbidden(r)
}

fn write_roles(dir: &Path, roles: &Value) {
    let user = dir.join("users").join(ADMIN);
    std::fs::create_dir_all(&user).unwrap();
    std::fs::write(user.join("auto-roles.json"), roles.to_string()).unwrap();
}

fn is_openai_error(r: &Reply, status: u16, code: &str) -> bool {
    let v = r.json();
    r.status == status
        && v["error"]["code"] == code
        && v["error"]["message"].is_string()
        && v["error"]["type"].is_string()
}

#[tokio::test]
async fn off_by_default_the_v1_paths_are_not_the_gateways() {
    let dir = tempfile::tempdir().unwrap();
    let _db = seed(dir.path());
    let (addr, _stop) = start(dir.path(), true).await;
    let token = token_of(&issue(addr, "gw", &["inference"]).await);
    let r = status(addr, "GET", "/v1/models", &token, "").await;
    assert!(r.json()["object"] != "list", "{} {}", r.status, r.body);
    assert_ne!(r.status, 200);
}

#[tokio::test]
async fn the_key_decides_before_anything_else() {
    let dir = tempfile::tempdir().unwrap();
    let _db = seed(dir.path());
    let (addr, _stop) = start_with(dir.path(), true, &[("NOEVIA_GATEWAY", "1")]).await;
    let chat_only = token_of(&issue(addr, "chat", &["chat"]).await);
    let inference = token_of(&issue(addr, "gw", &["inference"]).await);
    // No key, a bad key, a session cookie: 401 in the OpenAI shape.
    let none = send(addr, "GET", "/v1/models", &[], "").await;
    assert!(
        is_openai_error(&none, 401, "invalid_api_key"),
        "{}",
        none.body
    );
    let bad = status(addr, "GET", "/v1/models", "nvs_not-a-token", "").await;
    assert!(
        is_openai_error(&bad, 401, "invalid_api_key"),
        "{}",
        bad.body
    );
    let cookie_only = send(addr, "GET", "/v1/models", &cookie(addr, COOKIE_ADMIN), "").await;
    assert!(is_openai_error(&cookie_only, 401, "invalid_api_key"));
    // A token without the scope: 403, whatever the path (even one that does not exist).
    for path in ["/v1/models", "/v1/chat/completions", "/v1/nothing"] {
        let r = status(addr, "GET", path, &chat_only, "").await;
        assert!(
            is_openai_error(&r, 403, "permission_denied"),
            "{path}: {}",
            r.body
        );
    }
    // And the inference token reaches nothing outside /v1: the generic 403.
    for (method, path) in [
        ("POST", "/api/chat"),
        ("GET", "/api/brain/pages/x"),
        ("GET", "/api/auth/session"),
    ] {
        let r = status(addr, method, path, &inference, "").await;
        assert!(is_forbidden(&r), "{method} {path}: {} {}", r.status, r.body);
    }
}

#[tokio::test]
async fn models_lists_auto_and_the_configured_roles_and_no_model_name() {
    let dir = tempfile::tempdir().unwrap();
    let _db = seed(dir.path());
    write_roles(
        dir.path(),
        &json!({"fast": "qa-secret-fast.gguf", "vision": "qa-secret-vision", "smart": ""}),
    );
    let (addr, _stop) = start_with(dir.path(), true, &[("NOEVIA_GATEWAY", "1")]).await;
    let token = token_of(&issue(addr, "gw", &["inference"]).await);
    let r = status(addr, "GET", "/v1/models", &token, "").await;
    assert_eq!(r.status, 200, "{}", r.body);
    let ids: Vec<String> = r.json()["data"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["id"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(ids, ["auto", "fast", "vision"]);
    assert!(
        !r.body.contains("qa-secret") && !r.body.contains(".gguf"),
        "{}",
        r.body
    );
    // One model by id; an unknown one is a model_not_found 404.
    let one = status(addr, "GET", "/v1/models/fast", &token, "").await;
    assert_eq!(one.status, 200);
    assert_eq!(one.json()["id"], "fast");
    let missing = status(addr, "GET", "/v1/models/smart", &token, "").await;
    assert!(
        is_openai_error(&missing, 404, "model_not_found"),
        "{}",
        missing.body
    );
}

#[tokio::test]
async fn unknown_paths_wrong_methods_and_unbuilt_endpoints_answer_in_the_openai_shape() {
    let dir = tempfile::tempdir().unwrap();
    let _db = seed(dir.path());
    let (addr, _stop) = start_with(dir.path(), true, &[("NOEVIA_GATEWAY", "1")]).await;
    let token = token_of(&issue(addr, "gw", &["inference"]).await);
    let r = status(addr, "GET", "/v1/files", &token, "").await;
    assert!(is_openai_error(&r, 404, "not_found"), "{}", r.body);
    let r = status(addr, "POST", "/v1/models", &token, "{}").await;
    assert!(is_openai_error(&r, 405, "method_not_allowed"), "{}", r.body);
    let r = status(addr, "GET", "/v1/chat/completions", &token, "").await;
    assert!(is_openai_error(&r, 405, "method_not_allowed"), "{}", r.body);
    let r = status(addr, "POST", "/v1/embeddings", &token, "{}").await;
    assert!(is_openai_error(&r, 400, "missing_model"), "{}", r.body);
}

#[tokio::test]
async fn a_token_over_its_rate_gets_a_429_and_another_token_does_not() {
    let dir = tempfile::tempdir().unwrap();
    let _db = seed(dir.path());
    let (addr, _stop) = start_with(
        dir.path(),
        true,
        &[("NOEVIA_GATEWAY", "1"), ("NOEVIA_GATEWAY_RPM", "2")],
    )
    .await;
    let a = token_of(&issue(addr, "a", &["inference"]).await);
    let b = token_of(&issue(addr, "b", &["inference"]).await);
    for _ in 0..2 {
        assert_eq!(status(addr, "GET", "/v1/models", &a, "").await.status, 200);
    }
    let r = status(addr, "GET", "/v1/models", &a, "").await;
    assert!(
        is_openai_error(&r, 429, "rate_limit_exceeded"),
        "{}",
        r.body
    );
    assert_eq!(status(addr, "GET", "/v1/models", &b, "").await.status, 200);
}

#[tokio::test]
async fn a_bad_switch_value_refuses_startup() {
    let dir = tempfile::tempdir().unwrap();
    let env: HashMap<&str, String> = HashMap::from([
        ("UI_DATA_DIR", dir.path().display().to_string()),
        ("NOEVIA_GATEWAY", "true".into()),
    ]);
    assert!(Config::from_lookup(|k| env.get(k).cloned()).is_err());
}

#[tokio::test]
async fn the_code_network_guard_comes_before_the_gateway() {
    let dir = tempfile::tempdir().unwrap();
    let _db = seed(dir.path());
    // A front that is not guarded issues the token; a second one on the same data, whose own address is the
    // guarded one, must refuse even a good key.
    let (open, _s1) = start_with(dir.path(), true, &[("NOEVIA_GATEWAY", "1")]).await;
    let token = token_of(&issue(open, "gw", &["inference"]).await);
    assert_eq!(
        status(open, "GET", "/v1/models", &token, "").await.status,
        200
    );
    let (guarded, _s2) = start_with(
        dir.path(),
        true,
        &[
            ("NOEVIA_GATEWAY", "1"),
            ("COWORK_CODE_NET_ADDR", "127.0.0.1"),
        ],
    )
    .await;
    for path in ["/v1/models", "/v1/chat/completions", "/v1/nothing"] {
        let r = status(guarded, "GET", path, &token, "").await;
        assert_eq!(r.status, 403, "{path}: {}", r.body);
        assert!(!r.body.contains("\"object\""), "{}", r.body);
    }
}

#[test]
fn the_rate_is_read_only_when_the_gateway_is_on() {
    let env = |gateway: &str, rpm: &str| -> HashMap<&'static str, String> {
        HashMap::from([
            ("NOEVIA_LEGACY_UPSTREAM", "http://127.0.0.1:9".to_string()),
            ("UI_DATA_DIR", "/data".to_string()),
            ("NOEVIA_GATEWAY", gateway.to_string()),
            ("NOEVIA_GATEWAY_RPM", rpm.to_string()),
            ("MODEL_MANAGER_KIND", "llamacpp".to_string()),
            ("MODEL_MANAGER_BASE_URL", "http://127.0.0.1:9".to_string()),
            (
                "INFERENCE_GATE_AGENT_TOKEN",
                "qa-agent-lane-secret".to_string(),
            ),
        ])
    };
    // Off: a bad rate does not stop the front.
    for rpm in ["0", "abc", "-5"] {
        let e = env("0", rpm);
        let c = Config::from_lookup(|k| e.get(k).cloned()).unwrap();
        assert!(!c.gateway);
    }
    // On: it does.
    for rpm in ["0", "abc", "100001"] {
        let e = env("1", rpm);
        let err = Config::from_lookup(|k| e.get(k).cloned()).unwrap_err();
        assert!(err.contains("NOEVIA_GATEWAY_RPM"), "{err}");
    }
    let e = env("1", "30");
    assert_eq!(
        Config::from_lookup(|k| e.get(k).cloned())
            .unwrap()
            .gateway_rpm,
        30
    );
}

// ---- step C: POST /v1/chat/completions through the gate, on the agent lane ----

#[derive(Default)]
struct Seen {
    /// (lowercased headers text, body) per request the stub engine got.
    reqs: Vec<(String, String)>,
}

/// A stub engine: records each request, then answers as `mode` says. `mode`: "json", "sse", "busy", "slow".
/// `delay_ms` is waited before the first byte (a swap or a queue).
async fn stub_engine(
    mode: &'static str,
    delay_ms: u64,
) -> (SocketAddr, std::sync::Arc<std::sync::Mutex<Seen>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let seen = std::sync::Arc::new(std::sync::Mutex::new(Seen::default()));
    let log = seen.clone();
    tokio::spawn(async move {
        while let Ok((mut s, _)) = listener.accept().await {
            let log = log.clone();
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let mut chunk = [0u8; 4096];
                let (head, body) = loop {
                    let n = s.read(&mut chunk).await.unwrap_or(0);
                    if n == 0 {
                        return;
                    }
                    buf.extend_from_slice(&chunk[..n]);
                    let text = String::from_utf8_lossy(&buf).into_owned();
                    if let Some((h, b)) = text.split_once("\r\n\r\n") {
                        let want = h
                            .lines()
                            .find_map(|l| {
                                l.to_lowercase()
                                    .strip_prefix("content-length:")
                                    .map(|v| v.trim().parse::<usize>().unwrap_or(0))
                            })
                            .unwrap_or(0);
                        if b.len() >= want {
                            break (h.to_lowercase(), b.to_owned());
                        }
                    }
                };
                let is_lease = head.starts_with("post /gate/v1/leases");
                let is_listing =
                    head.starts_with("get /models") || head.starts_with("get /v1/models");
                log.lock().unwrap().reqs.push((head, body));
                if is_lease {
                    let resp = if mode == "lease503" {
                        "HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_owned()
                    } else if mode == "lease_model_not_found" {
                        let b = r#"{"error":{"type":"gate_error","code":"model_not_found","message":"No such model.","retryable":false}}"#;
                        format!(
                            "HTTP/1.1 404 Not Found\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{b}",
                            b.len()
                        )
                    } else {
                        "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                            .to_owned()
                    };
                    let _ = s.write_all(resp.as_bytes()).await;
                    let _ = s.shutdown().await;
                    return;
                }
                if is_listing {
                    let state = if mode == "mload" {
                        "loaded"
                    } else {
                        "unloaded"
                    };
                    let v = json!({"data":[{"id":"qa-local-a","status":{"value": state,
                        "args":["--model","/srv/qa/qa-local-a.gguf"]}}]});
                    let b = v.to_string();
                    let _ = s.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{b}", b.len()).as_bytes()).await;
                    let _ = s.shutdown().await;
                    return;
                }
                tokio::time::sleep(Duration::from_millis(delay_ms)).await;
                if mode == "stall" || mode == "drip" {
                    let _ = s.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n").await;
                    let c = json!({"model":"qa-smart-real","choices":[{"delta":{"content":"x"}}]});
                    let _ = s.write_all(format!("data: {c}\n\n").as_bytes()).await;
                    if mode == "stall" {
                        tokio::time::sleep(Duration::from_secs(30)).await;
                    } else {
                        for _ in 0..200 {
                            tokio::time::sleep(Duration::from_millis(300)).await;
                            if s.write_all(format!("data: {c}\n\n").as_bytes())
                                .await
                                .is_err()
                            {
                                break;
                            }
                        }
                    }
                    return;
                }
                let reply = match mode {
                    "busy" => "HTTP/1.1 503 Service Unavailable\r\nContent-Type: text/plain\r\nConnection: close\r\n\r\nqa-engine-secret-detail".to_owned(),
                    "embed" | "embed_mixed" => {
                        let n = serde_json::from_str::<Value>(
                            log.lock().unwrap().reqs.last().map(|r| r.1.as_str()).unwrap_or("{}"),
                        )
                        .ok()
                        .and_then(|v| match &v["input"] {
                            Value::Array(a) => Some(a.len()),
                            Value::String(_) => Some(1),
                            _ => None,
                        })
                        .unwrap_or(0);
                        let rows: Vec<Value> = (0..n)
                            .map(|i| {
                                if mode == "embed_mixed" && i == 1 {
                                    json!({"index": i, "embedding": [0.5]})
                                } else {
                                    json!({"index": i, "embedding": [0.5, i as f64]})
                                }
                            })
                            .collect();
                        let b = json!({"data": rows, "model": "qa-embed-real"}).to_string();
                        format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{b}", b.len())
                    }
                    "sse_error" => "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\nevent: error\ndata: {\"error\":{\"message\":\"qa-engine-secret-detail\"}}\n\ndata: qa-engine-secret-plain\n\ndata: [DONE]\n\n".to_owned(),
                    "sse" => {
                        let c1 = json!({"model":"qa-smart-real","choices":[{"delta":{"reasoning_content":"hmm","content":"Hel"}}]});
                        let c2 = json!({"model":"qa-smart-real","choices":[{"delta":{"content":"lo"}}],"usage":{"prompt_tokens":4,"completion_tokens":2},"timings":{"cache_n":3}});
                        format!("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\ndata: {c1}\n\ndata: {c2}\n\ndata: [DONE]\n\n")
                    }
                    _ => {
                        let v = json!({"id":"x","model":"qa-smart-real","timings":{"cache_n":1},
                            "choices":[{"message":{"role":"assistant","content":"Hello","reasoning_content":"hmm"}}],
                            "usage":{"prompt_tokens":4,"completion_tokens":2}});
                        let b = v.to_string();
                        format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{b}", b.len())
                    }
                };
                let _ = s.write_all(reply.as_bytes()).await;
                let _ = s.shutdown().await;
            });
        }
    });
    (addr, seen)
}

fn chat_env(engine: SocketAddr) -> Vec<(&'static str, String)> {
    vec![
        ("NOEVIA_GATEWAY", "1".into()),
        ("MODEL_MANAGER_KIND", "llamacpp".into()),
        ("MODEL_MANAGER_BASE_URL", format!("http://{engine}")),
        ("MODEL_MANAGER_API_KEY", "qa-engine-key".into()),
        ("INFERENCE_GATE_USER_TOKEN", "qa-user-lane-secret".into()),
        ("INFERENCE_GATE_AGENT_TOKEN", "qa-agent-lane-secret".into()),
    ]
}

async fn chat_app(
    dir: &Path,
    engine: SocketAddr,
    extra: &[(&str, &str)],
) -> (SocketAddr, oneshot::Sender<()>, String) {
    write_roles(
        dir,
        &json!({"smart": "qa-smart-real", "fast": "qa-fast-real"}),
    );
    let owned = chat_env(engine);
    let mut more: Vec<(&str, &str)> = owned.iter().map(|(k, v)| (*k, v.as_str())).collect();
    more.extend_from_slice(extra);
    let (addr, stop) = start_with(dir, true, &more).await;
    let token = token_of(&issue(addr, "gw", &["inference"]).await);
    (addr, stop, token)
}

fn ask(model: &str, stream: bool) -> String {
    json!({"model": model, "stream": stream, "user": "someone", "n": 1,
        "messages": [{"role":"user","content":"hi"}],
        "tools": [{"type":"function","function":{"name":"qa_tool"}}]})
    .to_string()
}

#[tokio::test]
async fn chat_goes_on_the_agent_lane_and_the_answer_shows_only_the_callers_model() {
    let dir = tempfile::tempdir().unwrap();
    let _db = seed(dir.path());
    let (engine, seen) = stub_engine("json", 0).await;
    let (addr, _stop, token) = chat_app(dir.path(), engine, &[]).await;
    let r = status(
        addr,
        "POST",
        "/v1/chat/completions",
        &token,
        &ask("auto", false),
    )
    .await;
    assert_eq!(r.status, 200, "{}", r.body);
    let v = r.json();
    assert_eq!(v["model"], "auto");
    assert_eq!(v["choices"][0]["message"]["content"], "Hello");
    assert!(
        !r.body.contains("qa-smart-real")
            && !r.body.contains("reasoning")
            && !r.body.contains("timings"),
        "{}",
        r.body
    );
    let reqs = seen.lock().unwrap().reqs.clone();
    assert_eq!(reqs.len(), 1);
    let (head, body) = &reqs[0];
    assert!(head.contains("x-noevia-class: agent"), "{head}");
    assert!(
        head.contains("x-noevia-class-token: qa-agent-lane-secret"),
        "{head}"
    );
    assert!(
        !head.contains("qa-user-lane-secret") && !head.contains("x-noevia-class: user"),
        "{head}"
    );
    assert!(head.contains("x-noevia-ticket: q"), "{head}");
    assert!(
        head.contains("authorization: bearer qa-engine-key"),
        "{head}"
    );
    // The caller's own key never goes upstream.
    assert!(!head.contains(&token.to_lowercase()), "{head}");
    let sent: Value = serde_json::from_str(body).unwrap();
    assert_eq!(sent["model"], "qa-smart-real");
    assert!(sent["tools"][0]["function"]["name"] == "qa_tool");
    assert!(sent.get("user").is_none() && sent.get("n").is_none());
    // A role is its own id.
    let r = status(
        addr,
        "POST",
        "/v1/chat/completions",
        &token,
        &ask("fast", false),
    )
    .await;
    assert_eq!(r.json()["model"], "fast");
    let reqs = seen.lock().unwrap().reqs.clone();
    assert_eq!(
        serde_json::from_str::<Value>(&reqs[1].1).unwrap()["model"],
        "qa-fast-real"
    );
}

#[tokio::test]
async fn chat_refuses_bad_requests_before_the_engine() {
    let dir = tempfile::tempdir().unwrap();
    let _db = seed(dir.path());
    let (engine, seen) = stub_engine("json", 0).await;
    let (addr, _stop, token) = chat_app(dir.path(), engine, &[]).await;
    let m = json!([{"role":"user","content":"x"}]);
    let go = |b: Value| {
        let t = token.clone();
        async move { status(addr, "POST", "/v1/chat/completions", &t, &b.to_string()).await }
    };
    assert!(is_openai_error(
        &go(json!({"messages": m})).await,
        400,
        "missing_model"
    ));
    assert!(is_openai_error(
        &go(json!({"model":"auto","messages":[]})).await,
        400,
        "invalid_messages"
    ));
    assert!(is_openai_error(
        &go(json!({"model":"qa-smart-real","messages": m})).await,
        404,
        "model_not_found"
    ));
    assert!(is_openai_error(
        &go(json!({"model":"code","messages": m})).await,
        404,
        "model_not_found"
    ));
    let r = status(addr, "POST", "/v1/chat/completions", &token, "not json").await;
    assert!(is_openai_error(&r, 400, "invalid_json"), "{}", r.body);
    // No key: refused before the body is read.
    let r = send(
        addr,
        "POST",
        "/v1/chat/completions",
        &["Content-Type: application/json".to_string()],
        &m.to_string(),
    )
    .await;
    assert_eq!(r.status, 401);
    assert!(seen.lock().unwrap().reqs.is_empty());
}

#[tokio::test]
async fn a_stream_keeps_alive_while_it_waits_and_never_names_the_real_model() {
    let dir = tempfile::tempdir().unwrap();
    let _db = seed(dir.path());
    let (engine, _seen) = stub_engine("sse", 2500).await;
    let (addr, _stop, token) = chat_app(
        dir.path(),
        engine,
        &[("NOEVIA_GATEWAY_KEEPALIVE_MS", "1000")],
    )
    .await;
    let r = status(
        addr,
        "POST",
        "/v1/chat/completions",
        &token,
        &ask("smart", true),
    )
    .await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(
        r.header("content-type").as_deref(),
        Some("text/event-stream")
    );
    assert!(r.body.contains(": keep-alive"), "{}", r.body);
    assert!(r.body.contains(r#""model":"smart""#), "{}", r.body);
    // The body is chunked on the wire: the last event is in it, ahead of the terminating chunk.
    assert!(r.body.contains("data: [DONE]"), "{}", r.body);
    assert!(
        !r.body.contains("qa-smart-real")
            && !r.body.contains("reasoning")
            && !r.body.contains("timings"),
        "{}",
        r.body
    );
    assert!(
        r.body.contains("\"content\":\"Hel\"") && r.body.contains("\"content\":\"lo\""),
        "{}",
        r.body
    );
}

#[tokio::test]
async fn waiting_past_the_limit_is_a_503_with_retry_after() {
    let dir = tempfile::tempdir().unwrap();
    let _db = seed(dir.path());
    let (engine, _seen) = stub_engine("json", 6000).await;
    let (addr, _stop, token) =
        chat_app(dir.path(), engine, &[("NOEVIA_GATEWAY_MAX_WAIT_S", "1")]).await;
    let r = status(
        addr,
        "POST",
        "/v1/chat/completions",
        &token,
        &ask("auto", false),
    )
    .await;
    assert!(
        is_openai_error(&r, 503, "model_busy"),
        "{} {}",
        r.status,
        r.body
    );
    assert!(r.header("retry-after").is_some());
    // A stream tells it in an event (its 200 has already gone out).
    let r = status(
        addr,
        "POST",
        "/v1/chat/completions",
        &token,
        &ask("auto", true),
    )
    .await;
    assert!(
        r.body.contains("model_busy") && r.body.contains("[DONE]"),
        "{}",
        r.body
    );
}

#[tokio::test]
async fn an_engine_that_refuses_is_a_busy_503_without_its_words() {
    let dir = tempfile::tempdir().unwrap();
    let _db = seed(dir.path());
    let (engine, _seen) = stub_engine("busy", 0).await;
    let (addr, _stop, token) = chat_app(dir.path(), engine, &[]).await;
    let r = status(
        addr,
        "POST",
        "/v1/chat/completions",
        &token,
        &ask("auto", false),
    )
    .await;
    assert!(
        is_openai_error(&r, 503, "model_busy"),
        "{} {}",
        r.status,
        r.body
    );
    assert!(r.header("retry-after").is_some());
    assert!(!r.body.contains("qa-engine-secret"), "{}", r.body);
}

#[tokio::test]
async fn an_account_has_its_own_rate_and_a_cap_on_running_requests() {
    let dir = tempfile::tempdir().unwrap();
    let _db = seed(dir.path());
    let (engine, _seen) = stub_engine("json", 1500).await;
    let (addr, _stop, token) = chat_app(
        dir.path(),
        engine,
        &[
            ("NOEVIA_GATEWAY_STREAMS", "1"),
            ("NOEVIA_GATEWAY_ACCOUNT_RPM", "3"),
        ],
    )
    .await;
    // A second token of the same account shares the cap: one runs, the next is refused at once.
    let token2 = token_of(&issue(addr, "gw2", &["inference"]).await);
    let first = {
        let t = token.clone();
        tokio::spawn(async move {
            status(
                addr,
                "POST",
                "/v1/chat/completions",
                &t,
                &ask("auto", false),
            )
            .await
        })
    };
    tokio::time::sleep(Duration::from_millis(400)).await;
    let r = status(
        addr,
        "POST",
        "/v1/chat/completions",
        &token2,
        &ask("auto", false),
    )
    .await;
    assert!(
        is_openai_error(&r, 429, "rate_limit_exceeded"),
        "{} {}",
        r.status,
        r.body
    );
    assert_eq!(first.await.unwrap().status, 200);
    // The slot is free again; the third request of the minute still passes, the fourth does not.
    let r = status(
        addr,
        "POST",
        "/v1/chat/completions",
        &token,
        &ask("auto", false),
    )
    .await;
    assert_eq!(r.status, 200, "{}", r.body);
    let r = status(
        addr,
        "POST",
        "/v1/chat/completions",
        &token2,
        &ask("auto", false),
    )
    .await;
    assert_eq!(r.status, 429, "{}", r.body);
    assert!(r.header("retry-after").is_some());
}

#[tokio::test]
async fn a_media_url_is_refused_so_the_engine_never_fetches_it() {
    let dir = tempfile::tempdir().unwrap();
    let _db = seed(dir.path());
    let (engine, seen) = stub_engine("json", 0).await;
    let (addr, _stop, token) = chat_app(dir.path(), engine, &[]).await;
    for url in [
        "http://10.0.0.5/secret",
        "https://example.com/x.png",
        "file:///etc/passwd",
    ] {
        let b = json!({"model":"auto","messages":[{"role":"user","content":[
            {"type":"image_url","image_url":{"url": url}}]}]})
        .to_string();
        let r = status(addr, "POST", "/v1/chat/completions", &token, &b).await;
        assert!(
            is_openai_error(&r, 400, "unsupported_media_url"),
            "{url}: {} {}",
            r.status,
            r.body
        );
    }
    let ok = json!({"model":"auto","messages":[{"role":"user","content":[
        {"type":"image_url","image_url":{"url":"data:image/png;base64,AAAA"}}]}]})
    .to_string();
    assert_eq!(
        status(addr, "POST", "/v1/chat/completions", &token, &ok)
            .await
            .status,
        200
    );
    assert_eq!(seen.lock().unwrap().reqs.len(), 1);
}

#[test]
fn a_gateway_that_is_on_will_not_start_without_the_gate_and_the_agent_secret() {
    let dir = tempfile::tempdir().unwrap();
    let base = |extra: &[(&str, &str)]| {
        let mut env: HashMap<String, String> = HashMap::from([
            ("NOEVIA_LEGACY_UPSTREAM".into(), "http://127.0.0.1:9".into()),
            ("UI_DATA_DIR".into(), dir.path().display().to_string()),
            ("PUBLIC_ORIGIN".into(), "http://127.0.0.1:1".into()),
            ("MODEL_MANAGER_BASE_URL".into(), "http://127.0.0.1:9".into()),
            ("NOEVIA_GATEWAY".into(), "1".into()),
        ]);
        for (k, v) in extra {
            env.insert((*k).into(), (*v).into());
        }
        Config::from_lookup(|k| env.get(k).cloned())
    };
    // No gate (engine kind none), then a gate without the agent secret, then a blank secret: all refused.
    assert!(base(&[]).is_err());
    assert!(base(&[("MODEL_MANAGER_KIND", "llamacpp")]).is_err());
    assert!(base(&[
        ("MODEL_MANAGER_KIND", "llamacpp"),
        ("INFERENCE_GATE_AGENT_TOKEN", "  ")
    ])
    .is_err());
    assert!(base(&[
        ("MODEL_MANAGER_KIND", "llamacpp"),
        ("INFERENCE_GATE_AGENT_TOKEN", "s")
    ])
    .is_ok());
}

#[tokio::test]
async fn a_busy_gate_during_a_stream_is_the_busy_event_and_engine_words_never_pass() {
    let dir = tempfile::tempdir().unwrap();
    let _db = seed(dir.path());
    let (engine, _seen) = stub_engine("busy", 0).await;
    let (addr, _stop, token) = chat_app(dir.path(), engine, &[]).await;
    let r = status(
        addr,
        "POST",
        "/v1/chat/completions",
        &token,
        &ask("auto", true),
    )
    .await;
    assert_eq!(r.status, 200);
    assert!(
        r.body.contains("model_busy")
            && r.body.contains("retry_after")
            && r.body.contains("[DONE]"),
        "{}",
        r.body
    );
    assert!(!r.body.contains("qa-engine-secret"), "{}", r.body);
}

#[tokio::test]
async fn a_stream_with_engine_errors_in_its_body_shows_none_of_it() {
    let dir = tempfile::tempdir().unwrap();
    let _db = seed(dir.path());
    let (engine, _seen) = stub_engine("sse_error", 0).await;
    let (addr, _stop, token) = chat_app(dir.path(), engine, &[]).await;
    let r = status(
        addr,
        "POST",
        "/v1/chat/completions",
        &token,
        &ask("auto", true),
    )
    .await;
    assert_eq!(r.status, 200);
    assert!(
        !r.body.contains("qa-engine-secret") && !r.body.contains("event:"),
        "{}",
        r.body
    );
    assert!(
        r.body.contains("upstream_error") && r.body.contains("[DONE]"),
        "{}",
        r.body
    );
}

#[tokio::test]
async fn a_stream_that_goes_quiet_or_runs_too_long_is_ended_and_gives_its_slot_back() {
    let dir = tempfile::tempdir().unwrap();
    let _db = seed(dir.path());
    // Quiet: the engine sends one chunk, then nothing. Idle limit 1 s; one running request allowed.
    let (engine, _seen) = stub_engine("stall", 0).await;
    let (addr, _stop, token) = chat_app(
        dir.path(),
        engine,
        &[
            ("NOEVIA_GATEWAY_IDLE_S", "1"),
            ("NOEVIA_GATEWAY_STREAMS", "1"),
            ("NOEVIA_GATEWAY_KEEPALIVE_MS", "1000"),
        ],
    )
    .await;
    let r = status(
        addr,
        "POST",
        "/v1/chat/completions",
        &token,
        &ask("auto", true),
    )
    .await;
    assert!(
        r.body.contains("upstream_timeout") && r.body.contains("[DONE]"),
        "{}",
        r.body
    );
    // The slot is free again: the next request is not a 429.
    let r = status(
        addr,
        "POST",
        "/v1/chat/completions",
        &token,
        &ask("auto", true),
    )
    .await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert!(r.body.contains("upstream_timeout"), "{}", r.body);
    // Long: the engine never stops talking; the total limit (2 s) ends it.
    let dir2 = tempfile::tempdir().unwrap();
    let _db2 = seed(dir2.path());
    let (engine, _seen) = stub_engine("drip", 0).await;
    let (addr, _stop2, token) = chat_app(
        dir2.path(),
        engine,
        &[
            ("NOEVIA_GATEWAY_TOTAL_S", "2"),
            ("NOEVIA_GATEWAY_IDLE_S", "30"),
        ],
    )
    .await;
    let started = std::time::Instant::now();
    let r = status(
        addr,
        "POST",
        "/v1/chat/completions",
        &token,
        &ask("auto", true),
    )
    .await;
    assert!(
        r.body.contains("upstream_timeout") && r.body.contains("[DONE]"),
        "{}",
        r.body
    );
    assert!(started.elapsed() < Duration::from_secs(15));
}

#[tokio::test]
async fn a_local_only_token_uses_the_gateway_and_a_local_id_pins_the_model() {
    let dir = tempfile::tempdir().unwrap();
    let _db = seed(dir.path());
    let (engine, seen) = stub_engine("json", 0).await;
    let (addr, _stop, _full) = chat_app(dir.path(), engine, &[]).await;
    let token = token_of(&issue(addr, "gw-local", &["inference:local"]).await);
    let r = status(addr, "GET", "/v1/models", &token, "").await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert!(!r.body.contains("provider:"), "{}", r.body);
    let r = status(
        addr,
        "POST",
        "/v1/chat/completions",
        &token,
        &ask("auto", false),
    )
    .await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(seen.lock().unwrap().reqs.len(), 1);
    // A provider id is simply unknown to this token.
    let r = status(
        addr,
        "POST",
        "/v1/chat/completions",
        &token,
        &ask("provider:x/y", false),
    )
    .await;
    assert!(
        is_openai_error(&r, 404, "model_not_found"),
        "{} {}",
        r.status,
        r.body
    );
    // A token with neither scope is still refused.
    let other = token_of(&issue(addr, "gw-chat", &["chat"]).await);
    assert!(
        is_forbidden(&status(addr, "GET", "/v1/models", &other, "").await)
            || status(addr, "GET", "/v1/models", &other, "").await.status == 403
    );
}

fn publish_catalogue(dir: &Path, names: &[&str]) {
    let rows: Vec<Value> = names
        .iter()
        .map(|n| json!({"name": n, "missingFile": false}))
        .collect();
    let body = json!({"version": 1, "kind": "auto-roles", "writtenAt": now(), "everyMs": 600_000,
        "catalogue": rows, "machineRoles": [], "machineModels": []});
    std::fs::write(dir.join("auto-roles-snapshot.json"), body.to_string()).unwrap();
}

#[tokio::test]
async fn a_local_pin_needs_a_loaded_model_unless_the_token_may_swap() {
    for (mode, loaded) in [("midle", false), ("mload", true)] {
        let dir = tempfile::tempdir().unwrap();
        let _db = seed(dir.path());
        publish_catalogue(dir.path(), &["qa-local-a", "qa-local-b"]);
        let (engine, seen) = stub_engine(mode, 0).await;
        let (addr, _stop, token) = chat_app(dir.path(), engine, &[]).await;
        let list = status(addr, "GET", "/v1/models", &token, "").await;
        assert!(
            list.body.contains("local:qa-local-a") && list.body.contains("local:qa-local-b"),
            "{}",
            list.body
        );
        assert!(
            !list.body.contains(".gguf") && !list.body.contains("/srv/"),
            "{}",
            list.body
        );
        let ask_pin = ask("local:qa-local-a", false);
        let r = status(addr, "POST", "/v1/chat/completions", &token, &ask_pin).await;
        if loaded {
            assert_eq!(r.status, 200, "{}", r.body);
            let sent = seen
                .lock()
                .unwrap()
                .reqs
                .iter()
                .rev()
                .find(|(h, _)| h.starts_with("post"))
                .cloned()
                .unwrap();
            assert_eq!(
                serde_json::from_str::<Value>(&sent.1).unwrap()["model"],
                "qa-local-a"
            );
        } else {
            assert!(
                is_openai_error(&r, 503, "model_not_loaded"),
                "{} {}",
                r.status,
                r.body
            );
            assert!(r.header("retry-after").is_some());
            assert_eq!(r.json()["error"]["loaded"], json!([]));
            assert!(
                !seen
                    .lock()
                    .unwrap()
                    .reqs
                    .iter()
                    .any(|(h, _)| h.starts_with("post")),
                "no request may reach the engine"
            );
            // The same pin with the allow-swap grant goes through.
            let swap = token_of(&issue(addr, "gw-swap", &["inference", "inference:swap"]).await);
            let r = status(addr, "POST", "/v1/chat/completions", &swap, &ask_pin).await;
            assert_eq!(r.status, 200, "{}", r.body);
        }
        // A role never needs the check.
        let r = status(
            addr,
            "POST",
            "/v1/chat/completions",
            &token,
            &ask("auto", false),
        )
        .await;
        assert_eq!(r.status, 200, "{}", r.body);
    }
}

#[tokio::test]
async fn provider_ids_and_the_models_list_make_no_outbound_call() {
    let dir = tempfile::tempdir().unwrap();
    let _db = seed(dir.path());
    // A provider row whose address is a listener that must never be reached.
    let trap = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let trap_addr = trap.local_addr().unwrap();
    let hits = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let h = hits.clone();
    tokio::spawn(async move {
        while trap.accept().await.is_ok() {
            h.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }
    });
    std::fs::write(
        dir.path().join("shared-providers.json"),
        json!([{"id": "qa-row", "label": "QA", "kind": "openai", "baseUrl": format!("http://{trap_addr}/v1"),
            "enabled": true, "shared": true}])
        .to_string(),
    )
    .unwrap();
    let (engine, _seen) = stub_engine("json", 0).await;
    let (addr, _stop, token) =
        chat_app(dir.path(), engine, &[("NOEVIA_FEATURE_AI_PROVIDERS", "1")]).await;
    let r = status(addr, "GET", "/v1/models", &token, "").await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert!(!r.body.contains(&trap_addr.to_string()), "{}", r.body);
    for (id, want) in [
        ("provider:qa-row/some-model", 404),
        ("provider:", 400),
        ("provider:../x/y", 400),
    ] {
        let r = status(
            addr,
            "POST",
            "/v1/chat/completions",
            &token,
            &ask(id, false),
        )
        .await;
        assert_eq!(r.status, want, "{id}: {} {}", r.status, r.body);
    }
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(
        hits.load(std::sync::atomic::Ordering::SeqCst),
        0,
        "a gateway request must never probe a provider"
    );
}

fn write_embedding_config(dir: &Path, base: SocketAddr) {
    std::fs::write(
        dir.join("embedding-config.json"),
        json!({"version": 1, "active": {"model": "qa-embed-real", "profile": "embeddinggemma-2",
            "baseUrl": format!("http://{base}")}})
        .to_string(),
    )
    .unwrap();
}

#[tokio::test]
async fn embeddings_answer_in_the_openai_shape_and_name_only_embed() {
    let dir = tempfile::tempdir().unwrap();
    let _db = seed(dir.path());
    // Shared engine (same origin as gate): embedding acquires an agent-lane gate lease first.
    let (shared_engine, seen) = stub_engine("embed", 0).await;
    let chat_seen = seen.clone();
    write_embedding_config(dir.path(), shared_engine);
    let (addr, _stop, token) = chat_app(dir.path(), shared_engine, &[]).await;
    let list = status(addr, "GET", "/v1/models", &token, "").await;
    assert!(
        list.body.contains(r#""id":"embed""#) && list.body.contains("embeddings"),
        "{}",
        list.body
    );
    let b =
        json!({"model": "embed", "input": ["alpha", "beta"], "input_type": "query"}).to_string();
    let r = status(addr, "POST", "/v1/embeddings", &token, &b).await;
    assert_eq!(r.status, 200, "{}", r.body);
    let v = r.json();
    assert_eq!(v["object"], "list");
    assert_eq!(v["model"], "embed");
    assert_eq!(v["data"].as_array().unwrap().len(), 2);
    assert_eq!(v["data"][1]["index"], 1);
    assert_eq!(v["data"][1]["embedding"], json!([0.5, 1.0]));
    assert!(!r.body.contains("qa-embed-real"), "{}", r.body);
    // The profile's own framing was applied to what the engine saw.
    let sent = seen.lock().unwrap().reqs.last().unwrap().1.clone();
    let sent: Value = serde_json::from_str(&sent).unwrap();
    assert_eq!(sent["input"][0], "task: search result | query: alpha");
    assert_eq!(sent["input"][1], "task: search result | query: beta");
    // It asked the gate for its place on the AGENT lane first (never the user lane), with its own ticket.
    let lease = chat_seen
        .lock()
        .unwrap()
        .reqs
        .iter()
        .find(|(h, _)| h.starts_with("post /gate/v1/leases"))
        .cloned()
        .expect("an embedding asks the gate for a place");
    assert!(lease.0.contains("x-noevia-class: agent"), "{}", lease.0);
    assert!(
        lease
            .0
            .contains("x-noevia-class-token: qa-agent-lane-secret"),
        "{}",
        lease.0
    );
    assert!(
        !lease.0.contains("qa-user-lane-secret") && !lease.0.contains("x-noevia-class: user"),
        "{}",
        lease.0
    );
    assert!(lease.0.contains("x-noevia-ticket: q"), "{}", lease.0);
    // base64 floats.
    let b = json!({"model": "embed", "input": "x", "encoding_format": "base64"}).to_string();
    let r = status(addr, "POST", "/v1/embeddings", &token, &b).await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert!(r.json()["data"][0]["embedding"].is_string());
    // Bad requests never reach the engine.
    let before = seen.lock().unwrap().reqs.len();
    for bad in [
        json!({"model": "embed"}),
        json!({"model": "embed", "input": [1, 2]}),
        json!({"model": "embed", "input": "x", "dimensions": 8}),
    ] {
        let r = status(addr, "POST", "/v1/embeddings", &token, &bad.to_string()).await;
        assert_eq!(r.status, 400, "{}", r.body);
    }
    let r = status(
        addr,
        "POST",
        "/v1/embeddings",
        &token,
        &json!({"model": "fast", "input": "x"}).to_string(),
    )
    .await;
    assert!(is_openai_error(&r, 404, "model_not_found"), "{}", r.body);
    assert_eq!(seen.lock().unwrap().reqs.len(), before);
    // No key: refused.
    let r = send(
        addr,
        "POST",
        "/v1/embeddings",
        &["Content-Type: application/json".to_string()],
        "{}",
    )
    .await;
    assert_eq!(r.status, 401);
}

#[tokio::test]
async fn without_an_embedding_model_embed_is_not_listed_and_the_call_is_a_busy_503() {
    let dir = tempfile::tempdir().unwrap();
    let _db = seed(dir.path());
    let (engine, _s) = stub_engine("json", 0).await;
    let (addr, _stop, token) = chat_app(dir.path(), engine, &[]).await;
    let list = status(addr, "GET", "/v1/models", &token, "").await;
    assert!(!list.body.contains(r#""id":"embed""#), "{}", list.body);
    let b = json!({"model": "embed", "input": "x"}).to_string();
    let r = status(addr, "POST", "/v1/embeddings", &token, &b).await;
    assert!(
        is_openai_error(&r, 503, "embedding_unavailable"),
        "{} {}",
        r.status,
        r.body
    );
    assert!(r.header("retry-after").is_some());
}

#[tokio::test]
async fn a_gate_that_refuses_the_place_is_a_busy_503_and_the_engine_is_never_asked() {
    let dir = tempfile::tempdir().unwrap();
    let _db = seed(dir.path());
    // Shared engine behind a refusing gate: 503 embedding_unavailable and /v1/embeddings is never called.
    let (gate, seen) = stub_engine("lease503", 0).await;
    write_embedding_config(dir.path(), gate);
    let (addr, _stop, token) = chat_app(dir.path(), gate, &[]).await;
    let b = json!({"model": "embed", "input": "x"}).to_string();
    let r = status(addr, "POST", "/v1/embeddings", &token, &b).await;
    assert!(
        is_openai_error(&r, 503, "embedding_unavailable"),
        "{} {}",
        r.status,
        r.body
    );
    assert!(r.header("retry-after").is_some());
    assert!(
        seen.lock()
            .unwrap()
            .reqs
            .iter()
            .all(|(h, _)| !h.starts_with("post /v1/embeddings")),
        "refused gate lease must never call /v1/embeddings: {:?}",
        seen.lock().unwrap().reqs
    );
}

#[tokio::test]
async fn a_batch_with_mixed_vector_lengths_is_refused_whole() {
    let dir = tempfile::tempdir().unwrap();
    let _db = seed(dir.path());
    let (gate, _g) = stub_engine("json", 0).await;
    let (embed_engine, _seen) = stub_engine("embed_mixed", 0).await;
    write_embedding_config(dir.path(), embed_engine);
    let (addr, _stop, token) = chat_app(dir.path(), gate, &[]).await;
    let b = json!({"model": "embed", "input": ["a", "b"]}).to_string();
    let r = status(addr, "POST", "/v1/embeddings", &token, &b).await;
    assert!(
        is_openai_error(&r, 502, "upstream_error"),
        "{} {}",
        r.status,
        r.body
    );
    assert!(!r.body.contains("embedding\":"), "{}", r.body);
}

fn stable_headers(r: &Reply) -> Vec<String> {
    r.head
        .lines()
        .filter(|l| !l.to_ascii_lowercase().starts_with("date:"))
        .map(str::to_owned)
        .collect()
}

#[tokio::test]
async fn missing_garbage_unknown_and_revoked_tokens_return_identical_401() {
    let dir = tempfile::tempdir().unwrap();
    let _db = seed(dir.path());
    let (addr, _stop) = start_with(dir.path(), true, &[("NOEVIA_GATEWAY", "1")]).await;
    // Issue a real token, prove it works, then revoke it via the admin route.
    let issued = issue(addr, "gw-rev", &["inference"]).await;
    let revoked_tok = token_of(&issued);
    let id = issued["id"].as_str().unwrap();
    assert_eq!(
        status(addr, "GET", "/v1/models", &revoked_tok, "")
            .await
            .status,
        200
    );
    let del = send(
        addr,
        "DELETE",
        &format!("/api/admin/service-tokens/{id}"),
        &cookie(addr, COOKIE_ADMIN),
        "",
    )
    .await;
    assert!(
        del.status == 200 || del.status == 204,
        "{} {}",
        del.status,
        del.body
    );

    let missing = send(addr, "GET", "/v1/models", &[], "").await;
    let empty_bearer = send(
        addr,
        "GET",
        "/v1/models",
        &["Authorization: Bearer ".into()],
        "",
    )
    .await;
    let garbage = status(addr, "GET", "/v1/models", "not-a-service-token", "").await;
    let bad_space = status(addr, "GET", "/v1/models", "nvs_bad space", "").await;
    let unknown = status(
        addr,
        "GET",
        "/v1/models",
        &format!("nvs_{}", "x".repeat(40)),
        "",
    )
    .await;
    let revoked = status(addr, "GET", "/v1/models", &revoked_tok, "").await;
    // Also a token belonging to a disabled account (ServiceTokenDenied::Revoked).
    let disabled_user_tok = {
        let tok = format!("nvs_{}", "d".repeat(40));
        let n = now();
        _db.execute(
            "INSERT INTO users(id,username,username_norm,display_name,role,password_hash,webauthn_user_id,created_at,updated_at,disabled_at) VALUES('dddddddd-4444-4ddd-8ddd-dddddddddddd','disabled','disabled','Disabled','member','x','dddddddd-4444-4ddd-8ddd-dddddddddddd',1,1,?1)",
            [n],
        ).unwrap();
        _db.execute(
            "INSERT INTO device_grants VALUES('qa-disabled-grant','dddddddd-4444-4ddd-8ddd-dddddddddddd','service:dis:inference',1,?1,?2,'ip','ua')",
            (n, n + DAY),
        ).unwrap();
        _db.execute(
            "INSERT INTO device_tokens VALUES(?1,'qa-disabled-grant','access',?2,?3,NULL,NULL)",
            (hex(&tok), n, n + DAY),
        )
        .unwrap();
        tok
    };
    let disabled_acct = status(addr, "GET", "/v1/models", &disabled_user_tok, "").await;
    let cookie_only = send(addr, "GET", "/v1/models", &cookie(addr, COOKIE_ADMIN), "").await;

    assert!(
        is_openai_error(&missing, 401, "invalid_api_key"),
        "{} {}",
        missing.status,
        missing.body
    );
    let expected_headers = stable_headers(&missing);
    for (label, r) in [
        ("empty_bearer", empty_bearer),
        ("garbage", garbage),
        ("bad_space", bad_space),
        ("unknown", unknown),
        ("revoked", revoked),
        ("disabled_acct", disabled_acct),
        ("cookie_only", cookie_only),
    ] {
        assert_eq!(r.status, 401, "{label}: {}", r.body);
        assert_eq!(
            r.body.as_bytes(),
            missing.body.as_bytes(),
            "{label} body differed from missing: got={} want={}",
            r.body,
            missing.body
        );
        assert_eq!(
            stable_headers(&r),
            expected_headers,
            "{label} headers differed from missing"
        );
    }
}

#[tokio::test]
async fn local_only_token_hides_provider_ids_with_404_and_makes_no_outbound_call() {
    let dir = tempfile::tempdir().unwrap();
    let _db = seed(dir.path());
    // Both a provider trap and a chat-engine trap fail the test if ANY outbound connection lands.
    let provider_trap = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let provider_addr = provider_trap.local_addr().unwrap();
    let (fail_tx, mut fail_rx) = tokio::sync::mpsc::unbounded_channel::<&'static str>();
    let tx1 = fail_tx.clone();
    tokio::spawn(async move {
        while provider_trap.accept().await.is_ok() {
            let _ = tx1.send("unexpected outbound connection to provider mock");
        }
    });
    let engine_trap = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let engine_addr = engine_trap.local_addr().unwrap();
    let tx2 = fail_tx.clone();
    tokio::spawn(async move {
        while engine_trap.accept().await.is_ok() {
            let _ = tx2.send("unexpected outbound connection to chat engine mock");
        }
    });
    std::fs::write(
        dir.path().join("shared-providers.json"),
        json!([{
            "id": "qa-row",
            "label": "QA",
            "kind": "openai",
            "baseUrl": format!("http://{provider_addr}/v1"),
            "enabled": true,
            "shared": true
        }])
        .to_string(),
    )
    .unwrap();
    let (addr, _stop, _full) = chat_app(
        dir.path(),
        engine_addr,
        &[("NOEVIA_FEATURE_AI_PROVIDERS", "1")],
    )
    .await;
    let local_tok = token_of(&issue(addr, "gw-local-only", &["inference:local"]).await);

    // /v1/models hides all provider ids for inference:local.
    let list = status(addr, "GET", "/v1/models", &local_tok, "").await;
    assert_eq!(list.status, 200, "{}", list.body);
    assert!(!list.body.contains("provider:"), "{}", list.body);
    assert!(
        !list.body.contains(&provider_addr.to_string()),
        "{}",
        list.body
    );

    // Reference unknown model 404.
    let unknown = status(
        addr,
        "POST",
        "/v1/chat/completions",
        &local_tok,
        &ask("no-such-model", false),
    )
    .await;
    assert!(
        is_openai_error(&unknown, 404, "model_not_found"),
        "{}",
        unknown.body
    );

    // Every provider:* request returns 404 model_not_found (consistent with /v1/models hiding them).
    for id in [
        "provider:none/none",
        "provider:qa-row/qa-model",
        "provider:",
        "provider:../x/y",
    ] {
        let r = status(
            addr,
            "POST",
            "/v1/chat/completions",
            &local_tok,
            &ask(id, false),
        )
        .await;
        assert!(
            is_openai_error(&r, 404, "model_not_found"),
            "{id}: got status={} body={}",
            r.status,
            r.body
        );
        assert_eq!(
            r.body.as_bytes(),
            unknown.body.as_bytes(),
            "{id}: body differed from unknown model"
        );
    }
    let get_one = status(
        addr,
        "GET",
        "/v1/models/provider:qa-row/qa-model",
        &local_tok,
        "",
    )
    .await;
    assert!(
        is_openai_error(&get_one, 404, "model_not_found"),
        "{}",
        get_one.body
    );

    tokio::time::sleep(Duration::from_millis(150)).await;
    if let Ok(reason) = fail_rx.try_recv() {
        panic!("{reason}");
    }
}

#[tokio::test]
async fn embeddings_resolve_active_model_from_config_on_dedicated_embed_service_without_chat_gate_lease(
) {
    let dir = tempfile::tempdir().unwrap();
    let _db = seed(dir.path());
    // Chat gate refuses unknown (non-chat) models with real gate_error 404 model_not_found.
    let (chat_gate, chat_seen) = stub_engine("lease_model_not_found", 0).await;
    let (embed_service, embed_seen) = stub_engine("embed", 0).await;
    std::fs::write(
        dir.path().join("embedding-config.json"),
        json!({
            "version": 1,
            "active": {
                "model": "qa-configured-embed-v1",
                "profile": "embeddinggemma-2",
                "baseUrl": format!("http://{embed_service}/v1")
            }
        })
        .to_string(),
    )
    .unwrap();
    let dedicated_url = format!("http://{embed_service}");
    let (addr, _stop, token) = chat_app(
        dir.path(),
        chat_gate,
        &[("EMBEDDING_SERVICE_URL", dedicated_url.as_str())],
    )
    .await;

    let list = status(addr, "GET", "/v1/models", &token, "").await;
    assert!(list.body.contains(r#""id":"embed""#), "{}", list.body);

    let b = json!({"model": "embed", "input": ["canary one", "canary two"]}).to_string();
    let r = status(addr, "POST", "/v1/embeddings", &token, &b).await;
    assert_eq!(r.status, 200, "{}", r.body);
    let v = r.json();
    assert_eq!(v["model"], "embed");
    assert_eq!(v["data"].as_array().unwrap().len(), 2);
    assert!(v["usage"]["total_tokens"].as_u64().unwrap_or(0) > 0);
    assert!(!r.body.contains("qa-configured-embed-v1"), "{}", r.body);
    // Dedicated embed service received the config-resolved model id; chat gate was never asked for a lease.
    let sent: Value =
        serde_json::from_str(&embed_seen.lock().unwrap().reqs.last().unwrap().1).unwrap();
    assert_eq!(sent["model"], "qa-configured-embed-v1");
    assert_eq!(sent["input"][0], "title: none | text: canary one");
    assert!(
        chat_seen
            .lock()
            .unwrap()
            .reqs
            .iter()
            .all(|(h, _)| !h.starts_with("post /gate/v1/leases")),
        "dedicated embed service must not request a chat-gate lease: {:?}",
        chat_seen.lock().unwrap().reqs
    );

    // Changing embedding-config.json resolves the new active model dynamically (no hard-coded names).
    std::fs::write(
        dir.path().join("embedding-config.json"),
        json!({
            "version": 1,
            "active": {
                "model": "qa-configured-embed-v2",
                "profile": "nomic-v1",
                "baseUrl": format!("http://{embed_service}/v1")
            }
        })
        .to_string(),
    )
    .unwrap();
    let r2 = status(addr, "POST", "/v1/embeddings", &token, &b).await;
    assert_eq!(r2.status, 200, "{}", r2.body);
    let sent2: Value =
        serde_json::from_str(&embed_seen.lock().unwrap().reqs.last().unwrap().1).unwrap();
    assert_eq!(sent2["model"], "qa-configured-embed-v2");
    assert_eq!(sent2["input"][0], "canary one");
}

#[tokio::test]
async fn embeddings_loopback_aliases_require_chat_gate_lease() {
    for alias_host in ["localhost", "[::1]"] {
        let dir = tempfile::tempdir().unwrap();
        let _db = seed(dir.path());
        let (chat_gate, chat_seen) = stub_engine("lease503", 0).await;
        std::fs::write(
            dir.path().join("embedding-config.json"),
            json!({
                "version": 1,
                "active": {
                    "model": "qa-embed-real",
                    "profile": "embeddinggemma-2",
                    "baseUrl": format!("http://{alias_host}:{}/v1", chat_gate.port())
                }
            })
            .to_string(),
        )
        .unwrap();
        // Even if EMBEDDING_SERVICE_URL were misconfigured to the gate's loopback alias, fail closed.
        let misconfigured = format!("http://{alias_host}:{}", chat_gate.port());
        let (addr, _stop, token) = chat_app(
            dir.path(),
            chat_gate,
            &[("EMBEDDING_SERVICE_URL", misconfigured.as_str())],
        )
        .await;
        let b = json!({"model": "embed", "input": "alias check"}).to_string();
        let r = status(addr, "POST", "/v1/embeddings", &token, &b).await;
        assert!(
            is_openai_error(&r, 503, "embedding_unavailable"),
            "{alias_host}: {} {}",
            r.status,
            r.body
        );
        let reqs = chat_seen.lock().unwrap().reqs.clone();
        assert!(
            reqs.iter()
                .any(|(h, _)| h.starts_with("post /gate/v1/leases")),
            "{alias_host} must request a chat-gate lease; saw: {reqs:?}"
        );
        assert!(
            reqs.iter()
                .all(|(h, _)| !h.starts_with("post /v1/embeddings")),
            "{alias_host} must not bypass refused gate lease; saw: {reqs:?}"
        );
    }
}

#[tokio::test]
async fn embeddings_lan_ip_and_non_dedicated_second_port_require_chat_gate_lease() {
    // 1. Distinct LAN/non-loopback IP on the same port as the gate (not matching EMBEDDING_SERVICE_URL)
    // must fail closed through the gate lease.
    {
        let dir = tempfile::tempdir().unwrap();
        let _db = seed(dir.path());
        let (chat_gate, chat_seen) = stub_engine("lease503", 0).await;
        std::fs::write(
            dir.path().join("embedding-config.json"),
            json!({
                "version": 1,
                "active": {
                    "model": "qa-embed-real",
                    "profile": "embeddinggemma-2",
                    "baseUrl": format!("http://192.0.2.10:{}/v1", chat_gate.port())
                }
            })
            .to_string(),
        )
        .unwrap();
        let (addr, _stop, token) = chat_app(dir.path(), chat_gate, &[]).await;
        let b = json!({"model": "embed", "input": "lan check"}).to_string();
        let r = status(addr, "POST", "/v1/embeddings", &token, &b).await;
        assert!(
            is_openai_error(&r, 503, "embedding_unavailable"),
            "lan-ip: {} {}",
            r.status,
            r.body
        );
        let reqs = chat_seen.lock().unwrap().reqs.clone();
        assert!(
            reqs.iter()
                .any(|(h, _)| h.starts_with("post /gate/v1/leases")),
            "lan-ip/same-port must request a chat-gate lease; saw: {reqs:?}"
        );
    }

    // 2. A second port that does NOT match operator-configured EMBEDDING_SERVICE_URL must fail closed
    // through the gate lease and never call that second port directly when the gate refuses.
    {
        let dir = tempfile::tempdir().unwrap();
        let _db = seed(dir.path());
        let (chat_gate, chat_seen) = stub_engine("lease503", 0).await;
        let (second_port, second_seen) = stub_engine("embed", 0).await;
        let (other_dedicated, _other_seen) = stub_engine("embed", 0).await;
        std::fs::write(
            dir.path().join("embedding-config.json"),
            json!({
                "version": 1,
                "active": {
                    "model": "qa-embed-real",
                    "profile": "embeddinggemma-2",
                    "baseUrl": format!("http://{second_port}/v1")
                }
            })
            .to_string(),
        )
        .unwrap();
        let dedicated_env = format!("http://{other_dedicated}");
        let (addr, _stop, token) = chat_app(
            dir.path(),
            chat_gate,
            &[("EMBEDDING_SERVICE_URL", dedicated_env.as_str())],
        )
        .await;
        let b = json!({"model": "embed", "input": "second port check"}).to_string();
        let r = status(addr, "POST", "/v1/embeddings", &token, &b).await;
        assert!(
            is_openai_error(&r, 503, "embedding_unavailable"),
            "second-port: {} {}",
            r.status,
            r.body
        );
        assert!(
            chat_seen
                .lock()
                .unwrap()
                .reqs
                .iter()
                .any(|(h, _)| h.starts_with("post /gate/v1/leases")),
            "second port not matching EMBEDDING_SERVICE_URL must request chat-gate lease"
        );
        assert!(
            second_seen.lock().unwrap().reqs.is_empty(),
            "second port must never be called when gate lease is refused"
        );
    }

    // 3. Same second port with EMBEDDING_SERVICE_URL unset also fails closed through the gate lease.
    {
        let dir = tempfile::tempdir().unwrap();
        let _db = seed(dir.path());
        let (chat_gate, chat_seen) = stub_engine("lease503", 0).await;
        let (second_port, second_seen) = stub_engine("embed", 0).await;
        std::fs::write(
            dir.path().join("embedding-config.json"),
            json!({
                "version": 1,
                "active": {
                    "model": "qa-embed-real",
                    "profile": "embeddinggemma-2",
                    "baseUrl": format!("http://{second_port}/v1")
                }
            })
            .to_string(),
        )
        .unwrap();
        let (addr, _stop, token) = chat_app(dir.path(), chat_gate, &[]).await;
        let b = json!({"model": "embed", "input": "unset dedicated check"}).to_string();
        let r = status(addr, "POST", "/v1/embeddings", &token, &b).await;
        assert!(
            is_openai_error(&r, 503, "embedding_unavailable"),
            "second-port unset: {} {}",
            r.status,
            r.body
        );
        assert!(
            chat_seen
                .lock()
                .unwrap()
                .reqs
                .iter()
                .any(|(h, _)| h.starts_with("post /gate/v1/leases")),
            "second port with unset EMBEDDING_SERVICE_URL must request chat-gate lease"
        );
        assert!(
            second_seen.lock().unwrap().reqs.is_empty(),
            "second port must never be called when gate lease is refused"
        );
    }
}

#[tokio::test]
async fn local_only_token_blocks_provider_roles_variants_embeddings_and_cached_status() {
    let dir = tempfile::tempdir().unwrap();
    let _db = seed(dir.path());
    let provider_trap = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let provider_addr = provider_trap.local_addr().unwrap();
    let (fail_tx, mut fail_rx) = tokio::sync::mpsc::unbounded_channel::<&'static str>();
    let tx1 = fail_tx.clone();
    tokio::spawn(async move {
        while provider_trap.accept().await.is_ok() {
            let _ = tx1.send("unexpected outbound connection to provider mock");
        }
    });
    let engine_trap = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let engine_addr = engine_trap.local_addr().unwrap();
    let tx2 = fail_tx.clone();
    tokio::spawn(async move {
        while engine_trap.accept().await.is_ok() {
            let _ = tx2.send("unexpected outbound connection to chat engine mock");
        }
    });
    std::fs::write(
        dir.path().join("shared-providers.json"),
        json!({"providers": [{
            "id": "qa-row",
            "label": "QA",
            "kind": "openai",
            "baseUrl": format!("http://{provider_addr}/v1"),
            "enabled": true,
            "shared": true
        }]})
        .to_string(),
    )
    .unwrap();
    write_roles(
        dir.path(),
        &json!({
            "smart": "provider:qa-row/qa-model",
            "fast": "  PROVIDER:qa-row/vendor/model  ",
            "code": "qa-local-code"
        }),
    );
    let owned = chat_env(engine_addr);
    let mut more: Vec<(&str, &str)> = owned.iter().map(|(k, v)| (*k, v.as_str())).collect();
    more.push(("NOEVIA_FEATURE_AI_PROVIDERS", "1"));
    let (addr, _stop, app) = start_with_app(dir.path(), true, &more).await;

    // (e) Populate a live ready provider_status cache entry so catalog.providers is non-empty for full tokens.
    app.provider_status.insert(
        None,
        "qa-row",
        noevia_server::provider_status::CachedStatus {
            id: "qa-row".into(),
            status: "ready",
            reason: None,
            checked_at: 1,
            version: None,
            models: vec![
                noevia_server::provider_status::ModelStatus {
                    id: "qa-model".into(),
                    kind: "chat",
                    failed_reason: None,
                },
                noevia_server::provider_status::ModelStatus {
                    id: "vendor/model".into(),
                    kind: "chat",
                    failed_reason: None,
                },
            ],
            error: None,
        },
    );

    let full_tok = token_of(&issue(addr, "gw-full-prov", &["inference"]).await);
    let local_tok = token_of(&issue(addr, "gw-local-prov", &["inference:local"]).await);

    // Full token sees the populated cached provider ids (proving the cache is live) and never forwards
    // provider-backed roles to the chat engine trap.
    let full_list = status(addr, "GET", "/v1/models", &full_tok, "").await;
    assert_eq!(full_list.status, 200, "{}", full_list.body);
    assert!(
        full_list.body.contains("provider:qa-row/qa-model")
            && full_list.body.contains("provider:qa-row/vendor/model"),
        "expected cached provider models for full token: {}",
        full_list.body
    );
    for role_id in ["smart", "auto", "fast"] {
        let r = status(
            addr,
            "POST",
            "/v1/chat/completions",
            &full_tok,
            &ask(role_id, false),
        )
        .await;
        assert!(
            is_openai_error(&r, 501, "provider_not_served"),
            "full token {role_id}: got status={} body={}",
            r.status,
            r.body
        );
    }

    // Local-only token: /v1/models hides cached provider ids AND hides roles resolving to provider:*.
    let local_list = status(addr, "GET", "/v1/models", &local_tok, "").await;
    assert_eq!(local_list.status, 200, "{}", local_list.body);
    let local_json = local_list.json();
    let local_ids: Vec<&str> = local_json["data"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["id"].as_str().unwrap())
        .collect();
    assert!(
        !local_list.body.contains("provider:"),
        "{}",
        local_list.body
    );
    assert!(!local_ids.contains(&"smart"), "{local_ids:?}");
    assert!(!local_ids.contains(&"fast"), "{local_ids:?}");
    assert!(!local_ids.contains(&"auto"), "{local_ids:?}");
    assert!(local_ids.contains(&"code"), "{local_ids:?}");

    for hidden_get in [
        "/v1/models/smart",
        "/v1/models/fast",
        "/v1/models/auto",
        "/v1/models/provider:qa-row/qa-model",
        "/v1/models/provider:qa-row/vendor/model",
    ] {
        let r = status(addr, "GET", hidden_get, &local_tok, "").await;
        assert!(
            is_openai_error(&r, 404, "model_not_found"),
            "GET {hidden_get}: {} {}",
            r.status,
            r.body
        );
    }

    let unknown = status(
        addr,
        "POST",
        "/v1/chat/completions",
        &local_tok,
        &ask("no-such-model", false),
    )
    .await;
    assert!(is_openai_error(&unknown, 404, "model_not_found"));

    // (a) role/auto resolving to provider:*, (b) case/whitespace variants, (c) slash ids, (e) cached ready provider id.
    for id in [
        "smart",
        "auto",
        "fast",
        "provider:qa-row/qa-model",
        "PROVIDER:qa-row/qa-model",
        " provider:qa-row/qa-model",
        "provider:qa-row/qa-model ",
        "provider: qa-row/qa-model",
        "provider:qa-row/vendor/model",
    ] {
        let r = status(
            addr,
            "POST",
            "/v1/chat/completions",
            &local_tok,
            &ask(id, false),
        )
        .await;
        assert!(
            is_openai_error(&r, 404, "model_not_found"),
            "{id:?}: got status={} body={}",
            r.status,
            r.body
        );
        assert_eq!(
            r.body.as_bytes(),
            unknown.body.as_bytes(),
            "{id:?}: body differed from unknown model"
        );
    }

    // (d) POST /v1/embeddings with provider:* variants fails closed with 404 model_not_found and 0 outbound calls.
    for id in [
        "provider:qa-row/qa-model",
        "PROVIDER:qa-row/qa-model",
        " provider:qa-row/qa-model",
        "provider:qa-row/vendor/model",
    ] {
        let b = json!({"model": id, "input": "x"}).to_string();
        let r = status(addr, "POST", "/v1/embeddings", &local_tok, &b).await;
        assert!(
            is_openai_error(&r, 404, "model_not_found"),
            "embeddings {id:?}: got status={} body={}",
            r.status,
            r.body
        );
    }

    tokio::time::sleep(Duration::from_millis(150)).await;
    if let Ok(reason) = fail_rx.try_recv() {
        panic!("{reason}");
    }
}

#[tokio::test]
async fn chat_forwards_allowlisted_chat_template_kwargs_and_drops_junk() {
    let dir = tempfile::tempdir().unwrap();
    let _db = seed(dir.path());
    let (engine, seen) = stub_engine("json", 0).await;
    let (addr, _stop, token) = chat_app(dir.path(), engine, &[]).await;

    // 1. enable_thinking: false and valid reasoning_effort reach mock llama; unknown & nested junk are dropped;
    //    reasoning_content remains scrubbed from the response.
    let body_mixed = json!({
        "model": "smart",
        "stream": false,
        "messages": [{"role": "user", "content": "hi"}],
        "chat_template_kwargs": {
            "enable_thinking": false,
            "reasoning_effort": "none",
            "unknown_flag": true,
            "nested_junk": {"enable_thinking": true, "deep": [1, 2, 3]},
            "override_prompt": "ignored"
        }
    })
    .to_string();
    let r1 = status(addr, "POST", "/v1/chat/completions", &token, &body_mixed).await;
    assert_eq!(r1.status, 200, "{}", r1.body);
    assert!(
        !r1.body.contains("reasoning"),
        "reasoning_content must stay scrubbed: {}",
        r1.body
    );

    // 2. Only junk / wrong-typed values -> chat_template_kwargs omitted completely upstream.
    let body_junk = json!({
        "model": "smart",
        "stream": false,
        "messages": [{"role": "user", "content": "hi"}],
        "chat_template_kwargs": {
            "enable_thinking": "false",
            "reasoning_effort": "INVALID",
            "nested": {"a": [1, 2]}
        }
    })
    .to_string();
    let r2 = status(addr, "POST", "/v1/chat/completions", &token, &body_junk).await;
    assert_eq!(r2.status, 200, "{}", r2.body);

    // 3. Non-object chat_template_kwargs -> omitted completely upstream.
    let body_arr = json!({
        "model": "smart",
        "stream": false,
        "messages": [{"role": "user", "content": "hi"}],
        "chat_template_kwargs": ["enable_thinking"]
    })
    .to_string();
    let r3 = status(addr, "POST", "/v1/chat/completions", &token, &body_arr).await;
    assert_eq!(r3.status, 200, "{}", r3.body);

    let reqs: Vec<_> = seen
        .lock()
        .unwrap()
        .reqs
        .iter()
        .filter(|(h, _)| h.starts_with("post /v1/chat/completions"))
        .cloned()
        .collect();
    assert_eq!(reqs.len(), 3);
    let sent1: Value = serde_json::from_str(&reqs[0].1).unwrap();
    assert_eq!(
        sent1["chat_template_kwargs"],
        json!({"enable_thinking": false, "reasoning_effort": "none"})
    );
    let sent2: Value = serde_json::from_str(&reqs[1].1).unwrap();
    assert!(sent2.get("chat_template_kwargs").is_none(), "{sent2}");
    let sent3: Value = serde_json::from_str(&reqs[2].1).unwrap();
    assert!(sent3.get("chat_template_kwargs").is_none(), "{sent3}");
}

#[tokio::test]
async fn owner_token_gets_user_class_end_to_end_against_mock_gate() {
    let dir = tempfile::tempdir().unwrap();
    let _db = seed(dir.path());
    let (engine, seen) = stub_engine("json", 0).await;
    let (addr, _stop, _agent_token) = chat_app(dir.path(), engine, &[]).await;

    let owner_full = token_of(&issue(addr, "hermes-full", &["inference", "inference:owner"]).await);
    let owner_local = token_of(
        &issue(
            addr,
            "hermes-local",
            &["inference:local", "inference:owner"],
        )
        .await,
    );

    // 1. Non-streaming with full owner token -> user class + user lane secret.
    let r = status(
        addr,
        "POST",
        "/v1/chat/completions",
        &owner_full,
        &ask("auto", false),
    )
    .await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(r.json()["model"], "auto");

    // 2. Non-streaming with local-only owner token -> user class + user lane secret.
    let r2 = status(
        addr,
        "POST",
        "/v1/chat/completions",
        &owner_local,
        &ask("fast", false),
    )
    .await;
    assert_eq!(r2.status, 200, "{}", r2.body);
    assert_eq!(r2.json()["model"], "fast");

    // 3. inference:local+inference:owner still refuses cloud provider ids (0 upstream calls).
    let prov = status(
        addr,
        "POST",
        "/v1/chat/completions",
        &owner_local,
        &ask("provider:row/model", false),
    )
    .await;
    assert_eq!(prov.status, 404, "{}", prov.body);

    let reqs = seen.lock().unwrap().reqs.clone();
    assert_eq!(reqs.len(), 2, "provider refusal must not call the gate");
    for (head, _) in &reqs {
        assert!(head.contains("x-noevia-class: user"), "{head}");
        assert!(
            head.contains("x-noevia-class-token: qa-user-lane-secret"),
            "{head}"
        );
        assert!(
            !head.contains("x-noevia-class: agent") && !head.contains("qa-agent-lane-secret"),
            "{head}"
        );
        assert!(head.contains("x-noevia-ticket: q"), "{head}");
    }

    // 4. Streaming with owner token also uses user class + user lane secret.
    let (sse_engine, sse_seen) = stub_engine("sse", 0).await;
    let dir_sse = tempfile::tempdir().unwrap();
    let _db_sse = seed(dir_sse.path());
    let (addr_sse, _stop_sse, _) = chat_app(dir_sse.path(), sse_engine, &[]).await;
    let sse_owner =
        token_of(&issue(addr_sse, "hermes-sse", &["inference", "inference:owner"]).await);
    let r_sse = status(
        addr_sse,
        "POST",
        "/v1/chat/completions",
        &sse_owner,
        &ask("auto", true),
    )
    .await;
    assert_eq!(r_sse.status, 200, "{}", r_sse.body);
    assert!(
        !r_sse.body.contains("event: error")
            && !r_sse.body.contains("qa-smart-real")
            && !r_sse.body.contains("reasoning")
            && !r_sse.body.contains("timings"),
        "{}",
        r_sse.body
    );
    let mut rebuilt = String::new();
    let mut saw_done = false;
    for line in r_sse.body.lines() {
        let Some(data) = line.strip_prefix("data:") else {
            continue;
        };
        let payload = data.trim();
        if payload == "[DONE]" {
            saw_done = true;
            continue;
        }
        let chunk: Value = serde_json::from_str(payload)
            .unwrap_or_else(|e| panic!("non-JSON SSE data line `{payload}`: {e}"));
        assert!(
            chunk.get("error").is_none(),
            "unexpected SSE error event: {chunk}"
        );
        assert_eq!(chunk["model"], "auto", "{chunk}");
        if let Some(piece) = chunk["choices"][0]["delta"]["content"].as_str() {
            rebuilt.push_str(piece);
        }
    }
    assert!(saw_done, "missing data: [DONE] in {}", r_sse.body);
    assert_eq!(rebuilt, "Hello", "rebuilt SSE deltas: {}", r_sse.body);
    let sse_reqs = sse_seen.lock().unwrap().reqs.clone();
    assert_eq!(sse_reqs.len(), 1);
    assert!(
        sse_reqs[0].0.contains("x-noevia-class: user"),
        "{}",
        sse_reqs[0].0
    );
    assert!(
        sse_reqs[0]
            .0
            .contains("x-noevia-class-token: qa-user-lane-secret"),
        "{}",
        sse_reqs[0].0
    );
    assert!(
        !sse_reqs[0].0.contains("qa-agent-lane-secret"),
        "{}",
        sse_reqs[0].0
    );

    // 5. Missing INFERENCE_GATE_USER_TOKEN fails closed (503 gateway_not_configured, 0 gate calls)
    // while an ordinary inference token still works on the agent lane.
    let dir_nouser = tempfile::tempdir().unwrap();
    let _db_nouser = seed(dir_nouser.path());
    let (eng_nouser, seen_nouser) = stub_engine("json", 0).await;
    write_roles(dir_nouser.path(), &json!({"smart": "qa-smart-real"}));
    let (addr_nouser, _stop_nouser) = start_with(
        dir_nouser.path(),
        true,
        &[
            ("NOEVIA_GATEWAY", "1"),
            ("MODEL_MANAGER_KIND", "llamacpp"),
            ("MODEL_MANAGER_BASE_URL", &format!("http://{eng_nouser}")),
            ("INFERENCE_GATE_AGENT_TOKEN", "qa-agent-lane-secret"),
        ],
    )
    .await;
    let tok_owner = token_of(
        &issue(
            addr_nouser,
            "owner-no-secret",
            &["inference", "inference:owner"],
        )
        .await,
    );
    let tok_normal = token_of(&issue(addr_nouser, "agent-ok", &["inference"]).await);
    let fail = status(
        addr_nouser,
        "POST",
        "/v1/chat/completions",
        &tok_owner,
        &ask("auto", false),
    )
    .await;
    assert_eq!(fail.status, 503, "{}", fail.body);
    assert_eq!(fail.json()["error"]["code"], "gateway_not_configured");
    assert_eq!(seen_nouser.lock().unwrap().reqs.len(), 0);
    let ok = status(
        addr_nouser,
        "POST",
        "/v1/chat/completions",
        &tok_normal,
        &ask("auto", false),
    )
    .await;
    assert_eq!(ok.status, 200, "{}", ok.body);
    assert_eq!(seen_nouser.lock().unwrap().reqs.len(), 1);
    assert!(seen_nouser.lock().unwrap().reqs[0]
        .0
        .contains("x-noevia-class: agent"));
}

#[tokio::test]
async fn normal_token_gets_agent_class_and_forged_class_headers_are_ignored() {
    let dir = tempfile::tempdir().unwrap();
    let _db = seed(dir.path());
    let (engine, seen) = stub_engine("json", 0).await;
    let (addr, _stop, normal_token) = chat_app(dir.path(), engine, &[]).await;
    let owner_token = token_of(&issue(addr, "owner-hdr", &["inference", "inference:owner"]).await);

    // 1. Normal token sending forged user-class headers + forged body fields -> still agent class.
    let mut forged_headers = bearer(&normal_token);
    forged_headers.extend([
        "X-Noevia-Class: user".to_string(),
        "X-Noevia-Class-Token: qa-user-lane-secret".to_string(),
        "X-Noevia-Owner: true".to_string(),
        "X-Noevia-Ticket: forged-ticket".to_string(),
    ]);
    let forged_body = json!({
        "model": "auto",
        "stream": false,
        "class": "user",
        "priority": "user",
        "x-noevia-class": "user",
        "messages": [{"role": "user", "content": "hi"}]
    })
    .to_string();
    let r = send(
        addr,
        "POST",
        "/v1/chat/completions",
        &forged_headers,
        &forged_body,
    )
    .await;
    assert_eq!(r.status, 200, "{}", r.body);

    // 2. Owner token sending forged downgrade headers -> still user class from token record.
    let mut downgrade_headers = bearer(&owner_token);
    downgrade_headers.extend([
        "X-Noevia-Class: background".to_string(),
        "X-Noevia-Class-Token: qa-agent-lane-secret".to_string(),
    ]);
    let r_owner = send(
        addr,
        "POST",
        "/v1/chat/completions",
        &downgrade_headers,
        &ask("auto", false),
    )
    .await;
    assert_eq!(r_owner.status, 200, "{}", r_owner.body);

    let reqs = seen.lock().unwrap().reqs.clone();
    assert_eq!(reqs.len(), 2);
    // Normal token request: strictly agent + agent secret, forged headers & body fields stripped.
    let (head_normal, body_normal) = &reqs[0];
    assert!(
        head_normal.contains("x-noevia-class: agent"),
        "{head_normal}"
    );
    assert!(
        head_normal.contains("x-noevia-class-token: qa-agent-lane-secret"),
        "{head_normal}"
    );
    assert!(
        !head_normal.contains("x-noevia-class: user")
            && !head_normal.contains("qa-user-lane-secret")
            && !head_normal.contains("forged-ticket"),
        "{head_normal}"
    );
    let sent_normal: Value = serde_json::from_str(body_normal).unwrap();
    assert!(
        sent_normal.get("class").is_none()
            && sent_normal.get("priority").is_none()
            && sent_normal.get("x-noevia-class").is_none(),
        "{sent_normal}"
    );

    // Owner token request: strictly user + user secret despite downgrade headers.
    let (head_owner, _) = &reqs[1];
    assert!(head_owner.contains("x-noevia-class: user"), "{head_owner}");
    assert!(
        head_owner.contains("x-noevia-class-token: qa-user-lane-secret"),
        "{head_owner}"
    );
    assert!(
        !head_owner.contains("x-noevia-class: background")
            && !head_owner.contains("qa-agent-lane-secret"),
        "{head_owner}"
    );
}

#[tokio::test]
async fn revoked_owner_token_and_demoted_admin_owner_token_are_refused() {
    let dir = tempfile::tempdir().unwrap();
    let db = seed(dir.path());
    let (engine, seen) = stub_engine("json", 0).await;
    let (addr, _stop, _) = chat_app(dir.path(), engine, &[]).await;

    let issued1 = issue(addr, "owner-revoke", &["inference", "inference:owner"]).await;
    let tok1 = token_of(&issued1);
    let id1 = issued1["id"].as_str().unwrap().to_string();
    let issued2 = issue(addr, "owner-demote", &["inference", "inference:owner"]).await;
    let tok2 = token_of(&issued2);

    // Works before revocation.
    assert_eq!(
        status(
            addr,
            "POST",
            "/v1/chat/completions",
            &tok1,
            &ask("auto", false)
        )
        .await
        .status,
        200
    );
    assert_eq!(seen.lock().unwrap().reqs.len(), 1);

    // Revoke tok1 via admin endpoint -> next call returns 401 invalid_api_key (identical to missing)
    // and never contacts the gate.
    let del = send(
        addr,
        "DELETE",
        &format!("/api/admin/service-tokens/{id1}"),
        &cookie(addr, COOKIE_ADMIN),
        "",
    )
    .await;
    assert_eq!(del.status, 200, "{}", del.body);
    let missing = send(
        addr,
        "POST",
        "/v1/chat/completions",
        &[],
        &ask("auto", false),
    )
    .await;
    let revoked = status(
        addr,
        "POST",
        "/v1/chat/completions",
        &tok1,
        &ask("auto", false),
    )
    .await;
    assert_eq!(revoked.status, 401, "{}", revoked.body);
    assert_eq!(revoked.body, missing.body);
    assert_eq!(seen.lock().unwrap().reqs.len(), 1);

    // Demote admin to member -> owner token tok2 fails closed with 403 permission_denied and never
    // contacts the gate.
    db.execute("UPDATE users SET role='member' WHERE id=?1", [ADMIN])
        .unwrap();
    let demoted = status(
        addr,
        "POST",
        "/v1/chat/completions",
        &tok2,
        &ask("auto", false),
    )
    .await;
    assert_eq!(demoted.status, 403, "{}", demoted.body);
    assert_eq!(demoted.json()["error"]["code"], "permission_denied");
    assert_eq!(seen.lock().unwrap().reqs.len(), 1);
}

#[tokio::test]
async fn contract_gateway_and_web_class_headers_activate_real_gate_owner_hold() {
    // 1. Minimal mock llama router serving /models and /v1/chat/completions.
    let router_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let router_addr = router_listener.local_addr().unwrap();
    let router_hits = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let router_hits_srv = std::sync::Arc::clone(&router_hits);
    tokio::spawn(async move {
        while let Ok((mut s, _)) = router_listener.accept().await {
            let hits = std::sync::Arc::clone(&router_hits_srv);
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let mut chunk = [0u8; 4096];
                let mut need: Option<usize> = None;
                let mut head_end = 0usize;
                loop {
                    let Ok(n) = s.read(&mut chunk).await else {
                        return;
                    };
                    if n == 0 {
                        break;
                    }
                    buf.extend_from_slice(&chunk[..n]);
                    if need.is_none() {
                        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                            head_end = pos + 4;
                            let head = String::from_utf8_lossy(&buf[..pos]);
                            let cl = head
                                .lines()
                                .find_map(|l| {
                                    let (k, v) = l.split_once(':')?;
                                    k.eq_ignore_ascii_case("content-length")
                                        .then(|| v.trim().parse::<usize>().ok())
                                        .flatten()
                                })
                                .unwrap_or(0);
                            need = Some(cl);
                        }
                    }
                    if let Some(cl) = need {
                        if buf.len() >= head_end + cl {
                            break;
                        }
                    }
                }
                let head = String::from_utf8_lossy(&buf[..head_end]);
                let first = head.lines().next().unwrap_or("");
                let body = if first.starts_with("GET /models") {
                    json!({
                        "data": [{"id": "qa-smart-real", "status": {"value": "loaded"}}]
                    })
                    .to_string()
                } else {
                    hits.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    json!({
                        "id": "cmpl-contract",
                        "model": "qa-smart-real",
                        "choices": [{"message": {"role": "assistant", "content": "ok"}}],
                        "usage": {"prompt_tokens": 3, "completion_tokens": 1}
                    })
                    .to_string()
                };
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = s.write_all(resp.as_bytes()).await;
                let _ = s.shutdown().await;
            });
        }
    });

    // 2. Real noevia-inference-gate with sticky owner hold (#3790) enabled.
    let gate_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let gate_addr = gate_listener.local_addr().unwrap();
    let gate_logs: std::sync::Arc<std::sync::Mutex<Vec<Value>>> =
        std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let gate_logs_sink = std::sync::Arc::clone(&gate_logs);
    let mut cfg =
        noevia_inference_gate::GateConfig::defaults(gate_addr, format!("http://{router_addr}"));
    cfg.admin_token = Some("qa-gate-admin".into());
    cfg.user_token = Some("qa-user-lane-secret".into());
    cfg.agent_token = Some("qa-agent-lane-secret".into());
    cfg.admission.owner_hold_ms = 5_000;
    cfg.tick = Duration::from_millis(50);
    cfg.listing_idle_interval = Duration::from_millis(200);
    cfg.listing_busy_interval = Duration::from_millis(100);
    cfg.log_sink = Some(std::sync::Arc::new(move |ev: &Value| {
        gate_logs_sink.lock().unwrap().push(ev.clone());
    }));
    let (gate_stop, gate_stopped) = oneshot::channel::<()>();
    tokio::spawn(async move {
        let _ = noevia_inference_gate::run(gate_listener, cfg, async move {
            let _ = gate_stopped.await;
        })
        .await;
    });

    // Wait until the real gate has loaded the router's listing.
    for _ in 0..100 {
        let r = send(gate_addr, "GET", "/gate/v1/status", &[], "").await;
        if r.status == 200 && r.json()["scheduler"]["router_down"] == json!(false) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    // 3. Real noevia-server with NOEVIA_GATEWAY=1 pointing at the real gate.
    let dir = tempfile::tempdir().unwrap();
    let _db = seed(dir.path());
    write_roles(dir.path(), &json!({"smart": "qa-smart-real"}));
    let (addr, _stop, app) = start_with_app(
        dir.path(),
        true,
        &[
            ("NOEVIA_GATEWAY", "1"),
            ("NOEVIA_GATEWAY_MAX_WAIT_S", "1"),
            ("MODEL_MANAGER_KIND", "llamacpp"),
            ("MODEL_MANAGER_BASE_URL", &format!("http://{gate_addr}")),
            ("INFERENCE_GATE_ADMIN_TOKEN", "qa-gate-admin"),
            ("INFERENCE_GATE_USER_TOKEN", "qa-user-lane-secret"),
            ("INFERENCE_GATE_AGENT_TOKEN", "qa-agent-lane-secret"),
        ],
    )
    .await;

    let normal_tok = token_of(&issue(addr, "gw-agent", &["inference"]).await);
    let owner_tok = token_of(&issue(addr, "gw-owner", &["inference", "inference:owner"]).await);

    let gate_status = || async {
        send(gate_addr, "GET", "/gate/v1/status", &[], "")
            .await
            .json()
    };
    let gate_queue = || async {
        send(
            gate_addr,
            "GET",
            "/internal/queue",
            &["X-Noevia-Gate-Admin: qa-gate-admin".to_string()],
            "",
        )
        .await
        .json()
    };

    // A. Ordinary inference token -> agent class -> does NOT activate sticky owner hold.
    let r_agent = status(
        addr,
        "POST",
        "/v1/chat/completions",
        &normal_tok,
        &ask("auto", false),
    )
    .await;
    assert_eq!(r_agent.status, 200, "{}", r_agent.body);
    let st_after_agent = gate_status().await;
    assert_eq!(
        st_after_agent["scheduler"]["owner_hold"],
        json!(false),
        "{st_after_agent}"
    );

    // B. Ordinary inference token with forged user-class headers -> STILL agent class, no hold.
    let mut forged = bearer(&normal_tok);
    forged.extend([
        "X-Noevia-Class: user".to_string(),
        "X-Noevia-Class-Token: qa-user-lane-secret".to_string(),
    ]);
    let r_forged = send(
        addr,
        "POST",
        "/v1/chat/completions",
        &forged,
        &ask("auto", false),
    )
    .await;
    assert_eq!(r_forged.status, 200, "{}", r_forged.body);
    let st_after_forged = gate_status().await;
    assert_eq!(
        st_after_forged["scheduler"]["owner_hold"],
        json!(false),
        "{st_after_forged}"
    );

    // C. Owner token -> user class -> activates the real gate's sticky owner hold (#3790).
    let r_owner = status(
        addr,
        "POST",
        "/v1/chat/completions",
        &owner_tok,
        &ask("auto", false),
    )
    .await;
    assert_eq!(r_owner.status, 200, "{}", r_owner.body);
    let st_after_owner = gate_status().await;
    assert_eq!(
        st_after_owner["scheduler"]["owner_hold"],
        json!(true),
        "{st_after_owner}"
    );
    let q_after_owner = gate_queue().await;
    assert_eq!(q_after_owner["ownerHold"], json!(true), "{q_after_owner}");

    // D. While the sticky owner hold is active:
    //    - A second owner-token request passes IMMEDIATELY (user class rides the hold).
    //    - An ordinary inference token is HELD by the sticky owner hold (hits 1 s max_wait -> 503).
    let hits_before_hold_check = router_hits.load(std::sync::atomic::Ordering::SeqCst);
    let r_owner2 = status(
        addr,
        "POST",
        "/v1/chat/completions",
        &owner_tok,
        &ask("auto", false),
    )
    .await;
    assert_eq!(r_owner2.status, 200, "{}", r_owner2.body);
    assert_eq!(
        router_hits.load(std::sync::atomic::Ordering::SeqCst),
        hits_before_hold_check + 1
    );

    let started_agent = std::time::Instant::now();
    let agent_tok_cloned = normal_tok.clone();
    let agent_req = tokio::spawn(async move {
        status(
            addr,
            "POST",
            "/v1/chat/completions",
            &agent_tok_cloned,
            &ask("auto", false),
        )
        .await
    });
    // Observe the agent request actually queued in the real gate while the sticky owner hold is
    // active, and prove it stays pending (distinguishing queue hold from an immediate 429/503).
    let mut observed_queued = false;
    for _ in 0..50 {
        let q = gate_queue().await;
        if q["ownerHold"] == json!(true)
            && q["waiting"].as_u64().unwrap_or(0) >= 1
            && q["userWaiting"] == json!(0)
        {
            assert!(
                !agent_req.is_finished(),
                "agent request finished before the 1 s max_wait deadline while queued"
            );
            observed_queued = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(
        observed_queued,
        "expected agent request to be observed queued in /internal/queue while ownerHold=true"
    );
    // Confirm the request stays pending past an immediate-error window (400 ms < 1 s deadline).
    let still_pending_target = Duration::from_millis(400);
    if let Some(rem) = still_pending_target.checked_sub(started_agent.elapsed()) {
        tokio::time::sleep(rem).await;
    }
    assert!(
        !agent_req.is_finished(),
        "agent request returned early at {:?} instead of waiting for the 1 s deadline",
        started_agent.elapsed()
    );

    let r_held_agent = tokio::time::timeout(Duration::from_secs(4), agent_req)
        .await
        .expect("agent request must time out within the bounded deadline")
        .unwrap();
    let held_elapsed = started_agent.elapsed();
    assert!(
        held_elapsed >= Duration::from_millis(900) && held_elapsed < Duration::from_secs(3),
        "expected ~1 s queue timeout under 5 s owner hold, got {held_elapsed:?}"
    );
    assert_eq!(r_held_agent.status, 503, "{}", r_held_agent.body);
    assert_eq!(r_held_agent.json()["error"]["code"], "model_busy");
    assert_eq!(
        router_hits.load(std::sync::atomic::Ordering::SeqCst),
        hits_before_hold_check + 1,
        "agent request must not reach the router during owner hold"
    );
    // Dropping the timed-out request releases its waiter from the gate queue cleanly.
    let mut queue_drained = false;
    for _ in 0..25 {
        if gate_queue().await["waiting"] == json!(0) {
            queue_drained = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(
        queue_drained,
        "timed-out agent request should leave the gate queue"
    );

    // E. Web interactive chat's Gate::lease(Lane::User) uses the exact same header contract and is
    //    logged as class="user" by the real gate.
    let gate_client = app.config.maint.gate.as_ref().unwrap();
    let queued = noevia_server::inference_queue::Queued {
        lane: noevia_server::inference_queue::Lane::User,
        ticket: noevia_server::inference_queue::new_ticket(),
    };
    let lease = noevia_server::inference_queue::QUEUED
        .scope(queued, gate_client.lease("qa-smart-real"))
        .await
        .unwrap()
        .unwrap();
    drop(lease);
    let saw_user_lease = gate_logs
        .lock()
        .unwrap()
        .iter()
        .any(|e| e["event"] == "gate.lease" && e["class"] == "user");
    assert!(
        saw_user_lease,
        "expected gate.lease class=user in {:?}",
        gate_logs.lock().unwrap()
    );

    let _ = gate_stop.send(());
}

#[tokio::test]
async fn local_catalogue_uses_native_listing_when_auto_roles_native_enabled() {
    let dir = tempfile::tempdir().unwrap();
    let _db = seed(dir.path());
    // Intentionally do NOT write auto-roles-snapshot.json: under NOEVIA_RUST_AUTO_ROLES_NATIVE=1
    // the /v1 gateway must read the native listing directly instead of an aged-out Node snapshot.
    let (engine, _seen) = stub_engine("mload", 0).await;
    let (addr, _stop, _full) = chat_app(
        dir.path(),
        engine,
        &[("NOEVIA_RUST_AUTO_ROLES_NATIVE", "1")],
    )
    .await;
    let local_tok = token_of(&issue(addr, "gw-local-native", &["inference:local"]).await);
    let list = status(addr, "GET", "/v1/models", &local_tok, "").await;
    assert_eq!(list.status, 200, "{}", list.body);
    assert!(
        list.body.contains("local:qa-local-a"),
        "expected local:qa-local-a from native listing without snapshot file: {}",
        list.body
    );
    let r = status(
        addr,
        "POST",
        "/v1/chat/completions",
        &local_tok,
        &ask("local:qa-local-a", false),
    )
    .await;
    assert_eq!(r.status, 200, "{}", r.body);
}

#[tokio::test]
async fn local_catalogue_wakes_stale_snapshot_via_demand_marker() {
    let dir = tempfile::tempdir().unwrap();
    let _db = seed(dir.path());
    // Write an expired auto-roles-snapshot.json (> 2 * everyMs old) as happens after UI idle > 60 s.
    let stale_body = json!({
        "version": 1,
        "kind": "auto-roles",
        "writtenAt": now().saturating_sub(3_600_000),
        "everyMs": 60_000,
        "catalogue": [{"name": "qa-stale-only", "missingFile": false}],
        "machineRoles": [],
        "machineModels": []
    });
    std::fs::write(
        dir.path().join("auto-roles-snapshot.json"),
        stale_body.to_string(),
    )
    .unwrap();

    // Simulate Node's demand-driven publisher: once snapshot-demand appears, publish fresh catalogue.
    let watch_dir = dir.path().to_path_buf();
    let publisher = tokio::spawn(async move {
        let marker = watch_dir.join("snapshot-demand");
        for _ in 0..80 {
            if marker.exists() {
                publish_catalogue(&watch_dir, &["qa-local-a", "qa-local-b"]);
                return true;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        false
    });

    let (engine, _seen) = stub_engine("mload", 0).await;
    let (addr, _stop, _full) = chat_app(dir.path(), engine, &[]).await;
    let local_tok = token_of(&issue(addr, "gw-local-demand", &["inference:local"]).await);
    let list = status(addr, "GET", "/v1/models", &local_tok, "").await;
    assert_eq!(list.status, 200, "{}", list.body);
    assert!(
        publisher.await.unwrap(),
        "gateway GET /v1/models must touch snapshot-demand to wake the publisher"
    );
    assert!(
        list.body.contains("local:qa-local-a") && list.body.contains("local:qa-local-b"),
        "expected fresh local catalogue after demand wake: {}",
        list.body
    );
    let r = status(
        addr,
        "POST",
        "/v1/chat/completions",
        &local_tok,
        &ask("local:qa-local-a", false),
    )
    .await;
    assert_eq!(r.status, 200, "{}", r.body);
}

#[tokio::test]
async fn local_catalogue_bounded_wait_when_publisher_never_refreshes() {
    let dir = tempfile::tempdir().unwrap();
    let _db = seed(dir.path());
    // Stale snapshot on disk and NO publisher running: GET /v1/models must touch snapshot-demand
    // and return cleanly within a bounded wait instead of hanging.
    let stale_body = json!({
        "version": 1,
        "kind": "auto-roles",
        "writtenAt": now().saturating_sub(3_600_000),
        "everyMs": 60_000,
        "catalogue": [{"name": "qa-stale-only", "missingFile": false}],
        "machineRoles": [],
        "machineModels": []
    });
    std::fs::write(
        dir.path().join("auto-roles-snapshot.json"),
        stale_body.to_string(),
    )
    .unwrap();

    let (engine, _seen) = stub_engine("mload", 0).await;
    let (addr, _stop, _full) = chat_app(dir.path(), engine, &[]).await;
    let local_tok = token_of(&issue(addr, "gw-local-timeout", &["inference:local"]).await);
    let t0 = std::time::Instant::now();
    let list = tokio::time::timeout(
        Duration::from_secs(5),
        status(addr, "GET", "/v1/models", &local_tok, ""),
    )
    .await
    .unwrap();
    let elapsed = t0.elapsed();
    assert_eq!(list.status, 200, "{}", list.body);
    assert!(
        dir.path().join("snapshot-demand").exists(),
        "snapshot-demand marker must be touched"
    );
    assert!(
        elapsed < Duration::from_secs(4),
        "expected bounded demand wait, took {elapsed:?}"
    );
    assert!(
        !list.body.contains("local:qa-stale-only"),
        "stale local entries must not be served: {}",
        list.body
    );
    assert!(
        list.body.contains("\"auto\""),
        "configured roles must still be served: {}",
        list.body
    );
}

fn write_stale_auto_roles_snapshot(dir: &Path) {
    let body = json!({
        "version": 1,
        "kind": "auto-roles",
        "writtenAt": now().saturating_sub(3_600_000),
        "everyMs": 60_000,
        "catalogue": [{"name": "qa-stale-only", "missingFile": false}],
        "machineRoles": [],
        "machineModels": []
    });
    std::fs::write(dir.join("auto-roles-snapshot.json"), body.to_string()).unwrap();
}

/// Role-routed chat and non-local `/v1/models/<id>` must not touch `snapshot-demand` or wait.
#[tokio::test]
async fn t2_p1_role_chat_and_non_local_model_get_skip_the_local_lookup() {
    let dir = tempfile::tempdir().unwrap();
    let _db = seed(dir.path());
    write_stale_auto_roles_snapshot(dir.path());
    let (engine, _seen) = stub_engine("mload", 0).await;
    let (addr, _stop, token) = chat_app(dir.path(), engine, &[]).await;
    let t0 = std::time::Instant::now();
    let r = status(
        addr,
        "POST",
        "/v1/chat/completions",
        &token,
        &ask("auto", false),
    )
    .await;
    let chat_ms = t0.elapsed().as_millis();
    assert_eq!(r.status, 200, "{}", r.body);
    let t1 = std::time::Instant::now();
    let g = status(addr, "GET", "/v1/models/fast", &token, "").await;
    let get_ms = t1.elapsed().as_millis();
    assert_eq!(g.status, 200, "{}", g.body);
    assert!(
        !dir.path().join("snapshot-demand").exists(),
        "role chat / non-local GET must not touch snapshot-demand"
    );
    assert!(
        chat_ms < 1500 && get_ms < 1500,
        "no bounded wait on role paths (chat={chat_ms}ms, get={get_ms}ms)"
    );
}

/// Single-model `GET /v1/models/local:<id>` wakes the demand-driven publisher after idle.
#[tokio::test]
async fn t2_p2_get_local_model_by_id_wakes_publisher() {
    let dir = tempfile::tempdir().unwrap();
    let _db = seed(dir.path());
    write_stale_auto_roles_snapshot(dir.path());
    let watch = dir.path().to_path_buf();
    let publisher = tokio::spawn(async move {
        for _ in 0..80 {
            if watch.join("snapshot-demand").exists() {
                publish_catalogue(&watch, &["qa-local-a"]);
                return true;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        false
    });
    let (engine, _seen) = stub_engine("mload", 0).await;
    let (addr, _stop, token) = chat_app(dir.path(), engine, &[]).await;
    let g = status(addr, "GET", "/v1/models/local:qa-local-a", &token, "").await;
    assert!(publisher.await.unwrap());
    assert_eq!(g.status, 200, "{}", g.body);
}

/// Concurrent native `/v1/models` calls coalesce to one engine listing via single-flight cache.
#[tokio::test]
async fn native_models_listing_coalesces_concurrent_requests_single_flight() {
    let dir = tempfile::tempdir().unwrap();
    let _db = seed(dir.path());
    let (engine, seen) = stub_engine("mload", 0).await;
    let (addr, _stop, _full) = chat_app(
        dir.path(),
        engine,
        &[("NOEVIA_RUST_AUTO_ROLES_NATIVE", "1")],
    )
    .await;
    let token = token_of(&issue(addr, "gw-native-sf", &["inference:local"]).await);
    let before = seen.lock().unwrap().reqs.len();

    let mut handles = Vec::new();
    for _ in 0..20 {
        let tok = token.clone();
        handles.push(tokio::spawn(async move {
            status(addr, "GET", "/v1/models", &tok, "").await
        }));
    }
    for h in handles {
        let r = h.await.unwrap();
        assert_eq!(r.status, 200, "{}", r.body);
        assert!(r.body.contains("local:qa-local-a"), "{}", r.body);
    }

    let reqs: Vec<String> = seen.lock().unwrap().reqs[before..]
        .iter()
        .map(|(h, _)| h.lines().next().unwrap_or("").to_owned())
        .collect();
    let listing_hits = reqs
        .iter()
        .filter(|r| r.starts_with("get /models") || r.starts_with("get /v1/models"))
        .count();
    assert_eq!(
        listing_hits, 1,
        "20 concurrent native /v1/models calls must coalesce into 1 engine listing, got {reqs:?}"
    );
    assert!(
        !reqs
            .iter()
            .any(|r| r.starts_with("post") || r.contains("load") || r.contains("swap")),
        "models listing must never load, unload, or swap: {reqs:?}"
    );

    // Follow-up local:<id> chat turn within the TTL reuses the cached catalogue (only 1 listing for loaded_models).
    let before_chat = seen.lock().unwrap().reqs.len();
    let r = status(
        addr,
        "POST",
        "/v1/chat/completions",
        &token,
        &ask("local:qa-local-a", false),
    )
    .await;
    assert_eq!(r.status, 200, "{}", r.body);
    let chat_listing_hits = seen.lock().unwrap().reqs[before_chat..]
        .iter()
        .map(|(h, _)| h.lines().next().unwrap_or(""))
        .filter(|r| r.starts_with("get /models") || r.starts_with("get /v1/models"))
        .count();
    assert_eq!(
        chat_listing_hits, 1,
        "pinned local chat within TTL should only query loaded_models, not re-list the catalogue"
    );
}

/// A failed native engine listing (`catalogue: None`) must not be cached for the TTL window:
/// the next request immediately recovers once the engine answers, and that healthy read is cached.
#[tokio::test]
async fn native_models_listing_does_not_cache_transient_engine_errors() {
    let dir = tempfile::tempdir().unwrap();
    let _db = seed(dir.path());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let engine = listener.local_addr().unwrap();
    let fail_listing = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
    let listing_calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let fl = fail_listing.clone();
    let lc = listing_calls.clone();
    tokio::spawn(async move {
        while let Ok((mut s, _)) = listener.accept().await {
            let fl = fl.clone();
            let lc = lc.clone();
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let mut chunk = [0u8; 4096];
                loop {
                    let n = s.read(&mut chunk).await.unwrap_or(0);
                    if n == 0 {
                        return;
                    }
                    buf.extend_from_slice(&chunk[..n]);
                    if String::from_utf8_lossy(&buf).contains("\r\n\r\n") {
                        break;
                    }
                }
                let head = String::from_utf8_lossy(&buf).to_lowercase();
                let resp = if head.starts_with("get /models") || head.starts_with("get /v1/models")
                {
                    lc.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    if fl.load(std::sync::atomic::Ordering::SeqCst) {
                        "HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                            .to_owned()
                    } else {
                        let b = json!({"data":[{"id":"qa-local-a","status":{"value":"loaded",
                            "args":["--model","/srv/qa/qa-local-a.gguf"]}}]})
                        .to_string();
                        format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{b}",
                            b.len()
                        )
                    }
                } else {
                    "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                        .to_owned()
                };
                let _ = s.write_all(resp.as_bytes()).await;
                let _ = s.shutdown().await;
            });
        }
    });

    let (addr, _stop, _full) = chat_app(
        dir.path(),
        engine,
        &[("NOEVIA_RUST_AUTO_ROLES_NATIVE", "1")],
    )
    .await;
    let token = token_of(&issue(addr, "gw-native-err", &["inference:local"]).await);

    let first = status(addr, "GET", "/v1/models", &token, "").await;
    assert_eq!(first.status, 200, "{}", first.body);
    assert!(
        !first.body.contains("local:qa-local-a"),
        "503 engine listing must fail closed with no local models: {}",
        first.body
    );
    assert_eq!(listing_calls.load(std::sync::atomic::Ordering::SeqCst), 1);

    // Engine recovers immediately (well within the 3 s TTL): next call must not see a cached error.
    fail_listing.store(false, std::sync::atomic::Ordering::SeqCst);
    let second = status(addr, "GET", "/v1/models", &token, "").await;
    assert_eq!(second.status, 200, "{}", second.body);
    assert!(
        second.body.contains("local:qa-local-a"),
        "transient engine error must not be cached: {}",
        second.body
    );
    assert_eq!(listing_calls.load(std::sync::atomic::Ordering::SeqCst), 2);

    // Subsequent call within TTL reuses the healthy cached listing.
    let third = status(addr, "GET", "/v1/models", &token, "").await;
    assert_eq!(third.status, 200, "{}", third.body);
    assert!(third.body.contains("local:qa-local-a"), "{}", third.body);
    assert_eq!(listing_calls.load(std::sync::atomic::Ordering::SeqCst), 2);
}

#[tokio::test]
async fn chat_maps_effort_and_preserves_enable_thinking_on_retry_and_clamp() {
    use std::sync::{Arc, Mutex};

    let dir = tempfile::tempdir().unwrap();
    let _db = seed(dir.path());

    let seen: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
    let seen_srv = Arc::clone(&seen);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let engine_addr = listener.local_addr().unwrap();

    tokio::spawn(async move {
        loop {
            let Ok((mut s, _)) = listener.accept().await else {
                break;
            };
            let seen_c = Arc::clone(&seen_srv);
            tokio::spawn(async move {
                let mut buf = vec![0u8; 65536];
                let n = s.read(&mut buf).await.unwrap_or(0);
                let text = String::from_utf8_lossy(&buf[..n]);
                let first_line = text.lines().next().unwrap_or("");
                let target = first_line.split_whitespace().nth(1).unwrap_or("/");
                let body_str = text.split_once("\r\n\r\n").map(|(_, b)| b).unwrap_or("");

                let resp = if target == "/models" || target == "/v1/models" {
                    let b = r#"{"data":[{"id":"qa-smart-real","status":{"value":"loaded"}}]}"#;
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{b}",
                        b.len()
                    )
                } else if target.starts_with("/props") {
                    let b = r#"{"error":"not found"}"#;
                    format!(
                        "HTTP/1.1 404 Not Found\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{b}",
                        b.len()
                    )
                } else {
                    let parsed: Value = serde_json::from_str(body_str).unwrap_or(Value::Null);
                    let is_stream = parsed
                        .get("stream")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    let effort = parsed
                        .get("chat_template_kwargs")
                        .and_then(|k| k.get("reasoning_effort"))
                        .and_then(Value::as_str)
                        .map(str::to_owned);
                    let msg = parsed
                        .get("messages")
                        .and_then(|m| m.get(0))
                        .and_then(|m| m.get("content"))
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned();
                    seen_c.lock().unwrap().push(parsed);

                    if msg == "trigger-unrelated-400" {
                        let b = r#"{"error":{"code":400,"message":"context length exceeded","type":"invalid_request_error"}}"#;
                        format!(
                            "HTTP/1.1 400 Bad Request\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{b}",
                            b.len()
                        )
                    } else if effort.as_deref() == Some("medium") {
                        let b = r#"{"error":{"code":400,"message":"reasoning_effort \"medium\" is not supported by the chat template, supported levels: low, high, xhigh","type":"invalid_request_error"}}"#;
                        format!(
                            "HTTP/1.1 400 Bad Request\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{b}",
                            b.len()
                        )
                    } else if is_stream {
                        let b = "data: {\"id\":\"c1\",\"model\":\"qa-smart-real\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"ok-stream\"}}]}\n\ndata: [DONE]\n\n";
                        format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{b}",
                            b.len()
                        )
                    } else {
                        let b = r#"{"id":"c1","model\":\"qa-smart-real","choices":[{"index":0,"message":{"role":"assistant","content":"ok-json"}}]}"#;
                        let b = b.replace("\\\"", "\"");
                        format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{b}",
                            b.len()
                        )
                    }
                };
                let _ = s.write_all(resp.as_bytes()).await;
            });
        }
    });

    let (addr, _stop, token) = chat_app(dir.path(), engine_addr, &[]).await;

    // 1. Non-owner xhigh is clamped to high (even before /props is known) and reported via header.
    let body_xhigh = json!({
        "model": "smart",
        "stream": false,
        "messages": [{"role": "user", "content": "hi"}],
        "chat_template_kwargs": {"enable_thinking": false, "reasoning_effort": "xhigh"}
    })
    .to_string();
    let r_clamp = status(addr, "POST", "/v1/chat/completions", &token, &body_xhigh).await;
    assert_eq!(r_clamp.status, 200, "{}", r_clamp.body);
    assert_eq!(
        r_clamp.header("x-noevia-reasoning-effort").as_deref(),
        Some("high")
    );

    // 2. Fallback 400 supported levels: remaps medium -> low and PRESERVES enable_thinking: false.
    let body_med = json!({
        "model": "smart",
        "stream": false,
        "messages": [{"role": "user", "content": "hi"}],
        "chat_template_kwargs": {"enable_thinking": false, "reasoning_effort": "medium"}
    })
    .to_string();
    let r_med = status(addr, "POST", "/v1/chat/completions", &token, &body_med).await;
    assert_eq!(r_med.status, 200, "{}", r_med.body);
    assert_eq!(
        r_med.header("x-noevia-reasoning-effort").as_deref(),
        Some("low")
    );

    // 3. Cached caps from (2) now remap streaming medium -> low on the first try, keeping enable_thinking: false.
    let body_stream = json!({
        "model": "smart",
        "stream": true,
        "messages": [{"role": "user", "content": "hi"}],
        "chat_template_kwargs": {"enable_thinking": false, "reasoning_effort": "medium"}
    })
    .to_string();
    let r_stream = status(addr, "POST", "/v1/chat/completions", &token, &body_stream).await;
    assert_eq!(r_stream.status, 200, "{}", r_stream.body);
    assert!(r_stream.body.contains("ok-stream"), "{}", r_stream.body);
    assert_eq!(
        r_stream.header("x-noevia-reasoning-effort").as_deref(),
        Some("low")
    );

    // 4. Unrelated 400 does NOT retry and never leaks engine words.
    let body_unrelated = json!({
        "model": "smart",
        "stream": false,
        "messages": [{"role": "user", "content": "trigger-unrelated-400"}],
        "chat_template_kwargs": {"reasoning_effort": "low"}
    })
    .to_string();
    let r_bad = status(
        addr,
        "POST",
        "/v1/chat/completions",
        &token,
        &body_unrelated,
    )
    .await;
    assert_eq!(r_bad.status, 400, "{}", r_bad.body);
    assert!(!r_bad.body.contains("context length"), "{}", r_bad.body);

    let reqs = seen.lock().unwrap();
    // 1 (clamped xhigh->high) + 2 (med 400 -> retry low) + 1 (cached stream low) + 1 (unrelated 400) = 5.
    assert_eq!(reqs.len(), 5, "unexpected upstream calls: {:?}", *reqs);
    assert_eq!(
        reqs[0]["chat_template_kwargs"],
        json!({"enable_thinking": false, "reasoning_effort": "high"})
    );
    assert_eq!(
        reqs[1]["chat_template_kwargs"],
        json!({"enable_thinking": false, "reasoning_effort": "medium"})
    );
    assert_eq!(
        reqs[2]["chat_template_kwargs"],
        json!({"enable_thinking": false, "reasoning_effort": "low"})
    );
    assert_eq!(
        reqs[3]["chat_template_kwargs"],
        json!({"enable_thinking": false, "reasoning_effort": "low"})
    );
}

#[tokio::test]
async fn chat_props_probe_uses_autoload_false_maps_effort_and_honors_owner_grant() {
    use std::sync::{Arc, Mutex};

    let dir = tempfile::tempdir().unwrap();
    let _db = seed(dir.path());

    let props_seen: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let chats_seen: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
    let props_srv = Arc::clone(&props_seen);
    let chats_srv = Arc::clone(&chats_seen);

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let engine_addr = listener.local_addr().unwrap();

    tokio::spawn(async move {
        loop {
            let Ok((mut s, _)) = listener.accept().await else {
                break;
            };
            let p_c = Arc::clone(&props_srv);
            let c_c = Arc::clone(&chats_srv);
            tokio::spawn(async move {
                let mut buf = vec![0u8; 65536];
                let n = s.read(&mut buf).await.unwrap_or(0);
                let text = String::from_utf8_lossy(&buf[..n]);
                let first_line = text.lines().next().unwrap_or("");
                let target = first_line.split_whitespace().nth(1).unwrap_or("/");
                let body_str = text.split_once("\r\n\r\n").map(|(_, b)| b).unwrap_or("");

                let resp = if target == "/models" || target == "/v1/models" {
                    let b = r#"{"data":[{"id":"qa-smart-real","status":{"value":"loaded"}},{"id":"qa-fast-real","status":{"value":"unloaded"}}]}"#;
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{b}",
                        b.len()
                    )
                } else if target.starts_with("/props") {
                    assert!(
                        target.contains("autoload=false"),
                        "gateway /props probe must carry autoload=false: {target}"
                    );
                    p_c.lock().unwrap().push(target.to_owned());
                    let b = r#"{"chat_template_caps":{"supports_reasoning_effort":true,"reasoning_effort_levels":["low","high","xhigh"],"reasoning_effort_rejected":["none","minimal","medium","max"]}}"#;
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{b}",
                        b.len()
                    )
                } else {
                    let parsed: Value = serde_json::from_str(body_str).unwrap_or(Value::Null);
                    c_c.lock().unwrap().push(parsed);
                    let b = r#"{"id":"c1","model":"qa-smart-real","choices":[{"index":0,"message":{"role":"assistant","content":"ok"}}]}"#;
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{b}",
                        b.len()
                    )
                };
                let _ = s.write_all(resp.as_bytes()).await;
            });
        }
    });

    let (addr, _stop, agent_token) = chat_app(
        dir.path(),
        engine_addr,
        &[("INFERENCE_GATE_USER_TOKEN", "qa-user-secret-0123456789")],
    )
    .await;
    let owner_token = issue(addr, "owner-effort", &["inference", "inference:owner"]).await["token"]
        .as_str()
        .unwrap()
        .to_owned();

    // 1. Loaded model: /props?model=qa-smart-real&autoload=false remaps medium -> low in 1 call,
    //    preserving enable_thinking: false (kills M7).
    let r1 = status(
        addr,
        "POST",
        "/v1/chat/completions",
        &agent_token,
        &json!({
            "model": "smart",
            "stream": false,
            "messages": [{"role": "user", "content": "hi"}],
            "chat_template_kwargs": {"enable_thinking": false, "reasoning_effort": "medium"}
        })
        .to_string(),
    )
    .await;
    assert_eq!(r1.status, 200, "{}", r1.body);
    assert_eq!(
        r1.header("x-noevia-reasoning-effort").as_deref(),
        Some("low")
    );

    // 2. Owner-scope token keeps xhigh (kills M13b).
    let r2 = status(
        addr,
        "POST",
        "/v1/chat/completions",
        &owner_token,
        &json!({
            "model": "smart",
            "stream": false,
            "messages": [{"role": "user", "content": "hi"}],
            "chat_template_kwargs": {"reasoning_effort": "xhigh"}
        })
        .to_string(),
    )
    .await;
    assert_eq!(r2.status, 200, "{}", r2.body);
    assert_eq!(
        r2.header("x-noevia-reasoning-effort").as_deref(),
        Some("xhigh")
    );

    // 3. Unloaded model (fast -> qa-fast-real) gets NO /props call (kills M4b).
    let r3 = status(
        addr,
        "POST",
        "/v1/chat/completions",
        &agent_token,
        &json!({
            "model": "fast",
            "stream": false,
            "messages": [{"role": "user", "content": "hi"}],
            "chat_template_kwargs": {"reasoning_effort": "medium"}
        })
        .to_string(),
    )
    .await;
    assert_eq!(r3.status, 200, "{}", r3.body);

    let props = props_seen.lock().unwrap();
    assert_eq!(
        props.len(),
        1,
        "expected only 1 /props for loaded model: {:?}",
        *props
    );
    assert!(props[0].contains("qa-smart-real") && props[0].contains("autoload=false"));

    let chats = chats_seen.lock().unwrap();
    assert_eq!(chats.len(), 3);
    assert_eq!(
        chats[0]["chat_template_kwargs"],
        json!({"enable_thinking": false, "reasoning_effort": "low"})
    );
    assert_eq!(
        chats[1]["chat_template_kwargs"],
        json!({"reasoning_effort": "xhigh"})
    );
}

#[tokio::test]
async fn chat_stream_fallback_retries_once_and_double_400_stops_at_two_calls() {
    use std::sync::{Arc, Mutex};

    // Part A: fresh uncached streaming request hitting 400 triggers stream fallback retry (kills M6).
    let dir_a = tempfile::tempdir().unwrap();
    let _db_a = seed(dir_a.path());
    let seen_a: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
    let seen_a_srv = Arc::clone(&seen_a);
    let listener_a = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let engine_a = listener_a.local_addr().unwrap();

    tokio::spawn(async move {
        loop {
            let Ok((mut s, _)) = listener_a.accept().await else {
                break;
            };
            let sc = Arc::clone(&seen_a_srv);
            tokio::spawn(async move {
                let mut buf = vec![0u8; 65536];
                let n = s.read(&mut buf).await.unwrap_or(0);
                let text = String::from_utf8_lossy(&buf[..n]);
                let target = text
                    .lines()
                    .next()
                    .unwrap_or("")
                    .split_whitespace()
                    .nth(1)
                    .unwrap_or("/");
                let body_str = text.split_once("\r\n\r\n").map(|(_, b)| b).unwrap_or("");
                let resp = if target == "/models" || target == "/v1/models" {
                    let b = r#"{"data":[{"id":"qa-smart-real","status":{"value":"loaded"}}]}"#;
                    format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{b}", b.len())
                } else if target.starts_with("/props") {
                    "HTTP/1.1 404 Not Found\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}"
                        .to_owned()
                } else {
                    let parsed: Value = serde_json::from_str(body_str).unwrap_or(Value::Null);
                    let effort = parsed
                        .get("chat_template_kwargs")
                        .and_then(|k| k.get("reasoning_effort"))
                        .and_then(Value::as_str)
                        .map(str::to_owned);
                    sc.lock().unwrap().push(parsed);
                    if effort.as_deref() == Some("medium") {
                        let b = r#"{"error":{"code":400,"message":"reasoning_effort \"medium\" is not supported by the chat template, supported levels: low, high, xhigh","type":"invalid_request_error"}}"#;
                        format!("HTTP/1.1 400 Bad Request\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{b}", b.len())
                    } else {
                        let b = "data: {\"id\":\"c1\",\"model\":\"qa-smart-real\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"ok-stream-fallback\"}}]}\n\ndata: [DONE]\n\n";
                        format!("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{b}", b.len())
                    }
                };
                let _ = s.write_all(resp.as_bytes()).await;
            });
        }
    });

    let (addr_a, _stop_a, token_a) = chat_app(dir_a.path(), engine_a, &[]).await;
    let r_stream = status(
        addr_a,
        "POST",
        "/v1/chat/completions",
        &token_a,
        &json!({
            "model": "smart",
            "stream": true,
            "messages": [{"role": "user", "content": "hi"}],
            "chat_template_kwargs": {"enable_thinking": false, "reasoning_effort": "medium"}
        })
        .to_string(),
    )
    .await;
    assert_eq!(r_stream.status, 200, "{}", r_stream.body);
    assert!(
        r_stream.body.contains("ok-stream-fallback"),
        "{}",
        r_stream.body
    );
    {
        let sa = seen_a.lock().unwrap();
        assert_eq!(sa.len(), 2, "stream fallback must retry once: {:?}", *sa);
        assert_eq!(
            sa[1]["chat_template_kwargs"],
            json!({"enable_thinking": false, "reasoning_effort": "low"})
        );
    }

    // Part B: double-400 (retry also returns 400) stops at exactly 2 upstream calls and returns 400 (kills M5b).
    let dir_b = tempfile::tempdir().unwrap();
    let _db_b = seed(dir_b.path());
    let seen_b: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
    let seen_b_srv = Arc::clone(&seen_b);
    let listener_b = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let engine_b = listener_b.local_addr().unwrap();

    tokio::spawn(async move {
        loop {
            let Ok((mut s, _)) = listener_b.accept().await else {
                break;
            };
            let sc = Arc::clone(&seen_b_srv);
            tokio::spawn(async move {
                let mut buf = vec![0u8; 65536];
                let n = s.read(&mut buf).await.unwrap_or(0);
                let text = String::from_utf8_lossy(&buf[..n]);
                let target = text
                    .lines()
                    .next()
                    .unwrap_or("")
                    .split_whitespace()
                    .nth(1)
                    .unwrap_or("/");
                let body_str = text.split_once("\r\n\r\n").map(|(_, b)| b).unwrap_or("");
                let resp = if target == "/models" || target == "/v1/models" {
                    let b = r#"{"data":[{"id":"qa-smart-real","status":{"value":"loaded"}}]}"#;
                    format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{b}", b.len())
                } else if target.starts_with("/props") {
                    "HTTP/1.1 404 Not Found\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}"
                        .to_owned()
                } else {
                    let parsed: Value = serde_json::from_str(body_str).unwrap_or(Value::Null);
                    sc.lock().unwrap().push(parsed);
                    let b = r#"{"error":{"code":400,"message":"reasoning_effort \"medium\" is not supported by the chat template, supported levels: low, high, xhigh","type":"invalid_request_error"}}"#;
                    format!("HTTP/1.1 400 Bad Request\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{b}", b.len())
                };
                let _ = s.write_all(resp.as_bytes()).await;
            });
        }
    });

    let (addr_b, _stop_b, token_b) = chat_app(dir_b.path(), engine_b, &[]).await;
    let r_dbl = status(
        addr_b,
        "POST",
        "/v1/chat/completions",
        &token_b,
        &json!({
            "model": "smart",
            "stream": false,
            "messages": [{"role": "user", "content": "hi"}],
            "chat_template_kwargs": {"reasoning_effort": "medium"}
        })
        .to_string(),
    )
    .await;
    assert_eq!(r_dbl.status, 400, "{}", r_dbl.body);
    let sb = seen_b.lock().unwrap();
    assert_eq!(
        sb.len(),
        2,
        "double 400 must stop at exactly 2 calls: {:?}",
        *sb
    );
}

#[tokio::test]
async fn chat_effort_negative_cache_and_partial_merge() {
    use std::sync::{Arc, Mutex};

    // Part A: negative cache suppresses repeated failed /props probes within 60s (kills N2b).
    let dir_a = tempfile::tempdir().unwrap();
    let _db_a = seed(dir_a.path());
    let props_a: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let props_a_srv = Arc::clone(&props_a);
    let listener_a = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let engine_a = listener_a.local_addr().unwrap();

    tokio::spawn(async move {
        loop {
            let Ok((mut s, _)) = listener_a.accept().await else {
                break;
            };
            let pc = Arc::clone(&props_a_srv);
            tokio::spawn(async move {
                let mut buf = vec![0u8; 65536];
                let n = s.read(&mut buf).await.unwrap_or(0);
                let text = String::from_utf8_lossy(&buf[..n]);
                let target = text
                    .lines()
                    .next()
                    .unwrap_or("")
                    .split_whitespace()
                    .nth(1)
                    .unwrap_or("/");
                let resp = if target == "/models" || target == "/v1/models" {
                    let b = r#"{"data":[{"id":"qa-smart-real","status":{"value":"loaded"}}]}"#;
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{b}",
                        b.len()
                    )
                } else if target.starts_with("/props") {
                    pc.lock().unwrap().push(target.to_owned());
                    "HTTP/1.1 404 Not Found\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}"
                        .to_owned()
                } else {
                    let b = r#"{"id":"c1","choices":[{"index":0,"message":{"role":"assistant","content":"ok"}}]}"#;
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{b}",
                        b.len()
                    )
                };
                let _ = s.write_all(resp.as_bytes()).await;
            });
        }
    });

    let (addr_a, _stop_a, token_a) = chat_app(dir_a.path(), engine_a, &[]).await;
    for _ in 0..2 {
        let r = status(
            addr_a,
            "POST",
            "/v1/chat/completions",
            &token_a,
            &json!({
                "model": "smart",
                "stream": false,
                "messages": [{"role": "user", "content": "hi"}],
                "chat_template_kwargs": {"reasoning_effort": "low"}
            })
            .to_string(),
        )
        .await;
        assert_eq!(r.status, 200, "{}", r.body);
    }
    {
        let pa = props_a.lock().unwrap();
        assert_eq!(
            pa.len(),
            1,
            "expected 1 /props probe due to negative cache: {:?}",
            *pa
        );
        assert!(
            pa[0].contains("autoload=false"),
            "missing autoload=false: {:?}",
            *pa
        );
    }

    // Part B: partial 400-derived caps allow retrying a second rejected level and merge it (kills N4b).
    let dir_b = tempfile::tempdir().unwrap();
    let _db_b = seed(dir_b.path());
    let chats_b: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
    let chats_b_srv = Arc::clone(&chats_b);
    let listener_b = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let engine_b = listener_b.local_addr().unwrap();

    tokio::spawn(async move {
        loop {
            let Ok((mut s, _)) = listener_b.accept().await else {
                break;
            };
            let cc = Arc::clone(&chats_b_srv);
            tokio::spawn(async move {
                let mut buf = vec![0u8; 65536];
                let n = s.read(&mut buf).await.unwrap_or(0);
                let text = String::from_utf8_lossy(&buf[..n]);
                let target = text
                    .lines()
                    .next()
                    .unwrap_or("")
                    .split_whitespace()
                    .nth(1)
                    .unwrap_or("/");
                let body_str = text.split_once("\r\n\r\n").map(|(_, b)| b).unwrap_or("");
                let resp = if target == "/models" || target == "/v1/models" {
                    let b = r#"{"data":[{"id":"qa-smart-real","status":{"value":"loaded"}}]}"#;
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{b}",
                        b.len()
                    )
                } else if target.starts_with("/props") {
                    "HTTP/1.1 404 Not Found\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}"
                        .to_owned()
                } else {
                    let parsed: Value = serde_json::from_str(body_str).unwrap_or(Value::Null);
                    let effort = parsed
                        .get("chat_template_kwargs")
                        .and_then(|k| k.get("reasoning_effort"))
                        .and_then(Value::as_str)
                        .map(str::to_owned);
                    cc.lock().unwrap().push(parsed);
                    if matches!(effort.as_deref(), Some("medium") | Some("minimal")) {
                        let rej = effort.as_deref().unwrap_or("medium");
                        let b = format!(
                            r#"{{"error":{{"code":400,"message":"reasoning_effort \"{rej}\" is not supported by the chat template, supported levels: low, high, xhigh","type":"invalid_request_error"}}}}"#
                        );
                        format!(
                            "HTTP/1.1 400 Bad Request\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{b}",
                            b.len()
                        )
                    } else {
                        let b = r#"{"id":"c1","choices":[{"index":0,"message":{"role":"assistant","content":"ok"}}]}"#;
                        format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{b}",
                            b.len()
                        )
                    }
                };
                let _ = s.write_all(resp.as_bytes()).await;
            });
        }
    });

    let (addr_b, _stop_b, token_b) = chat_app(dir_b.path(), engine_b, &[]).await;
    for lvl in ["medium", "minimal", "minimal"] {
        let r = status(
            addr_b,
            "POST",
            "/v1/chat/completions",
            &token_b,
            &json!({
                "model": "smart",
                "stream": false,
                "messages": [{"role": "user", "content": "hi"}],
                "chat_template_kwargs": {"reasoning_effort": lvl}
            })
            .to_string(),
        )
        .await;
        assert_eq!(r.status, 200, "lvl={lvl} body={}", r.body);
    }
    let cb = chats_b.lock().unwrap();
    // 1st "medium" (400 + retry low) + 2nd "minimal" (400 + retry low) + 3rd "minimal" (cached -> low directly) = 5 calls
    assert_eq!(
        cb.len(),
        5,
        "expected 5 upstream calls with partial merge: {:?}",
        *cb
    );
    assert_eq!(cb[4]["chat_template_kwargs"]["reasoning_effort"], "low");
}

/// An inference gate that says the owner is not using the models.
async fn idle_gate() -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((mut s, _)) = listener.accept().await {
            tokio::spawn(async move {
                let mut chunk = [0u8; 2048];
                let _ = s.read(&mut chunk).await;
                let b = r#"{"userActive":false}"#;
                let _ = s
                    .write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{b}", b.len()).as_bytes())
                    .await;
                let _ = s.shutdown().await;
            });
        }
    });
    addr
}

/// The proxy holding `token`, once it has heard from both the gate and the gateway.
async fn proxy_with(gateway: SocketAddr, gate: SocketAddr, token: &str) -> (SocketAddr, Reply) {
    let mut cfg = sandbox_model_proxy::Config::new(
        gateway.to_string(),
        token.to_owned(),
        gate.to_string(),
        "qa-agent-lane-secret".to_owned(),
    );
    cfg.poll = Duration::from_millis(20);
    cfg.cloud_check = Duration::from_millis(50);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(sandbox_model_proxy::serve(listener, cfg));
    let headers = vec!["Content-Type: application/json".to_owned()];
    for _ in 0..250 {
        let body = ask("auto", false);
        let r = send(addr, "POST", "/v1/chat/completions", &headers, &body).await;
        if r.status != 503 {
            return (addr, r);
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("the proxy never became ready");
}

#[tokio::test]
async fn the_sandbox_proxy_serves_only_a_token_the_real_gateway_reports_as_local_only() {
    let dir = tempfile::tempdir().unwrap();
    let _db = seed(dir.path());
    let (engine, seen) = stub_engine("json", 0).await;
    let (addr, _stop, full) = chat_app(dir.path(), engine, &[]).await;
    let local = token_of(&issue(addr, "sbx-local", &["inference:local"]).await);
    let owner = token_of(&issue(addr, "sbx-owner", &["inference:local", "inference:owner"]).await);

    let r = status(addr, "GET", "/v1/token", &local, "").await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(
        r.json(),
        json!({"object": "token", "scopes": ["inference:local"]})
    );
    let r = status(addr, "GET", "/v1/token", &full, "").await;
    assert_eq!(r.json()["scopes"], json!(["inference"]));
    assert_eq!(
        status(addr, "POST", "/v1/token", &local, "{}").await.status,
        405
    );
    assert_eq!(
        status(addr, "GET", "/v1/token", "nva_qa-not-a-token", "")
            .await
            .status,
        401
    );

    let gate = idle_gate().await;
    for token in [&full, &owner] {
        let before = seen.lock().unwrap().reqs.len();
        let (_proxy, r) = proxy_with(addr, gate, token).await;
        assert_eq!(r.status, 403, "{}", r.body);
        assert!(r.body.contains("token_too_broad"), "{}", r.body);
        assert_eq!(
            seen.lock().unwrap().reqs.len(),
            before,
            "nothing reached a model"
        );
    }
    let (_proxy, r) = proxy_with(addr, gate, &local).await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert!(r.body.contains("Hello"), "{}", r.body);
}
