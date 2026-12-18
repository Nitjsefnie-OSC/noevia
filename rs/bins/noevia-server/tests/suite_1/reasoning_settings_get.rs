#![cfg(feature = "rust-reasoning-settings")]
//! Track R12: `GET /api/reasoning-settings` through the real HTTP front (always native; the retired
//! NOEVIA_RUST_SETTINGS_ROUTES is left set in the replay to show a leftover value changes nothing),
//! replayed on the cases recorded from core's own route
//! (crates/server-reasoning-settings/tests/fixtures/node-reasoning-get.v1.json): the same environment, settings
//! row, query, projects and provider files give Node's reply. A dead legacy upstream makes any proxied request
//! answer 502, so no GET may reach it. An environment the front refuses to start with
//! (the Lemonade manager kind, an engine address it cannot use) is skipped here; the crate's replay covers it.
#![allow(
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
use serde_json::Value;
use server_store::rusqlite::Connection;
use sha2::{Digest, Sha256};
use std::{collections::HashMap, path::Path, sync::Arc};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::oneshot,
};

const FIXTURE: &str = include_str!(
    "../../../../crates/server-reasoning-settings/tests/fixtures/node-reasoning-get.v1.json"
);
const COOKIE: &str = "cowork_session=qa-token; cowork_csrf=csrf";
const SWITCH: (&str, &str) = ("NOEVIA_RUST_SETTINGS_ROUTES", "1");

fn hex(s: &str) -> String {
    Sha256::digest(s.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

async fn call(
    addr: std::net::SocketAddr,
    method: &str,
    target: &str,
    cookie: &str,
) -> (u16, String) {
    let mut s = TcpStream::connect(addr).await.unwrap();
    s.write_all(
        format!(
            "{method} {target} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\nCookie: {cookie}\r\nX-CSRF-Token: csrf\r\nOrigin: http://{addr}\r\nContent-Length: 0\r\n\r\n"
        )
        .as_bytes(),
    )
    .await
    .unwrap();
    let mut bytes = Vec::new();
    tokio::time::timeout(
        std::time::Duration::from_secs(20),
        s.read_to_end(&mut bytes),
    )
    .await
    .unwrap()
    .unwrap();
    let text = String::from_utf8(bytes).unwrap();
    let (h, b) = text.split_once("\r\n\r\n").unwrap();
    (
        h.split_whitespace().nth(1).unwrap().parse().unwrap(),
        b.to_string(),
    )
}

fn seed_database(dir: &Path, user: &str, role: &str, setting: Option<&str>) {
    let db = Connection::open(dir.join("cowork.db")).unwrap();
    db.execute_batch(include_str!(
        "../../../../crates/server-store/tests/fixtures/node-schema.sql"
    ))
    .unwrap();
    let now = noevia_server::identity::now_ms();
    db.execute("INSERT INTO users(id,username,username_norm,display_name,role,password_hash,webauthn_user_id,created_at,updated_at) VALUES(?1,?1,?1,'Synthetic QA',?2,'x',?1,1,1)", (user, role)).unwrap();
    db.execute(
        "INSERT INTO sessions VALUES(?1,?2,?3,?4,?4,?5,'ua','127.0.0.1')",
        (hex("qa-token"), user, hex("csrf"), now, now + 86400000),
    )
    .unwrap();
    if let Some(v) = setting {
        db.execute(
            "INSERT INTO settings(key,value) VALUES('reasoning_effort_default',?1)",
            [v],
        )
        .unwrap();
    }
}

async fn start(
    dir: &Path,
    extra: &[(&str, &str)],
) -> Option<(std::net::SocketAddr, oneshot::Sender<()>)> {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let origin = format!("http://{addr}");
    let mut env: HashMap<&str, String> = HashMap::from([
        ("NOEVIA_LEGACY_UPSTREAM", "http://127.0.0.1:9".into()),
        ("UI_DATA_DIR", dir.display().to_string()),
        ("TRUST_PROXY", "true".into()),
        ("NOEVIA_FEATURE_NATIVE_CLIENT_AUTH", "1".into()),
        ("PUBLIC_ORIGIN", origin),
    ]);
    for (k, v) in extra {
        env.insert(k, (*v).to_string());
    }
    let config = Config::from_lookup(|k| env.get(k).cloned()).ok()?;
    let app = App::new(config);
    let (stop, rx) = oneshot::channel();
    tokio::spawn(serve(
        listener,
        Arc::clone(&app),
        Limits::default(),
        async {
            let _ = rx.await;
        },
    ));
    Some((addr, stop))
}

#[tokio::test]
async fn recorded_node_cases_through_the_front() {
    let fixture: Value = serde_json::from_str(FIXTURE).unwrap();
    let user = fixture["user"].as_str().unwrap();
    let (mut ran, mut skipped) = (0, Vec::new());
    for case in fixture["cases"].as_array().unwrap() {
        let name = case["name"].as_str().unwrap();
        let input = &case["input"];
        let d = tempfile::tempdir().unwrap();
        seed_database(
            d.path(),
            user,
            input["role"].as_str().unwrap_or("member"),
            input["setting"].as_str(),
        );
        let tenant = d.path().join("users").join(user);
        std::fs::create_dir_all(&tenant).unwrap();
        for (key, path) in [
            ("projects", tenant.join("projects.json")),
            ("private", tenant.join("providers.json")),
            ("shared", d.path().join("shared-providers.json")),
        ] {
            if let Some(text) = input[key].as_str() {
                std::fs::write(path, text).unwrap();
            }
        }
        let mut env: Vec<(&str, &str)> = vec![SWITCH];
        if let Some(vars) = input["env"].as_object() {
            env.extend(vars.iter().map(|(k, v)| (k.as_str(), v.as_str().unwrap())));
        }
        let Some((addr, stop)) = start(d.path(), &env).await else {
            skipped.push(name.to_string());
            continue;
        };
        let target = format!(
            "/api/reasoning-settings{}",
            input["query"].as_str().unwrap()
        );
        let (status, reply) = call(addr, "GET", &target, COOKIE).await;
        let _ = stop.send(());
        ran += 1;
        if case["difference"] == "unholdable-providers" {
            assert_eq!(status, 503, "{name}: fails closed");
            continue;
        }
        let expected = &case["expected"];
        if !expected["threw"].is_null() {
            // Node's request handler answers a thrown TypeError with this 500.
            assert_eq!(
                (status, reply.as_str()),
                (500, r#"{"error":"Internal error"}"#),
                "{name}"
            );
            continue;
        }
        assert_eq!(
            u64::from(status),
            expected["status"].as_u64().unwrap(),
            "{name}: {reply}"
        );
        let mut got_v: serde_json::Value = serde_json::from_str(&reply).unwrap();
        if status == 200 {
            assert_eq!(
                got_v.as_object_mut().and_then(|o| o.remove("maxEffort")),
                Some(serde_json::json!("high")),
                "{name}: default maxEffort is high"
            );
        }
        let exp_v: serde_json::Value =
            serde_json::from_str(expected["reply"].as_str().unwrap()).unwrap();
        assert_eq!(got_v, exp_v, "{name}");
    }
    // Only environments the front refuses at startup are skipped (in production it never runs with them).
    assert!(ran >= 100, "ran {ran}, skipped {skipped:?}");
    for name in &skipped {
        assert!(
            [
                "local-lemonade-kind",
                "local-kind-unset-lemonade-url",
                "local-inference-unset",
                "local-inference-invalid"
            ]
            .contains(&name.as_str()),
            "{name} was skipped"
        );
    }
}

#[tokio::test]
async fn the_get_is_always_the_fronts_and_the_gate_comes_first() {
    let user = "dddddddd-4444-4ddd-8ddd-dddddddddddd";
    let d = tempfile::tempdir().unwrap();
    seed_database(d.path(), user, "member", Some("high"));
    let want = (
        200,
        r#"{"default":"high","effort":"high","mode":"hint","admin":false,"maxEffort":"high"}"#
            .to_string(),
    );
    // NOEVIA_RUST_SETTINGS_ROUTES is retired: unset or any leftover value, the front answers.
    for extra in [
        &[][..],
        &[("NOEVIA_RUST_SETTINGS_ROUTES", "yes")][..],
        &[SWITCH][..],
    ] {
        let (addr, stop) = start(d.path(), extra).await.unwrap();
        assert_eq!(
            call(addr, "GET", "/api/reasoning-settings", "").await.0,
            401
        );
        assert_eq!(
            call(addr, "GET", "/api/reasoning-settings", COOKIE).await,
            want
        );
        // Other methods never reach Node either: POST is Node's old 405, PUT the native admin
        // route (403 for a member).
        assert_eq!(
            call(addr, "POST", "/api/reasoning-settings", COOKIE).await,
            (405, r#"{"error":"Method not allowed"}"#.to_string())
        );
        assert_eq!(
            call(addr, "PUT", "/api/reasoning-settings", COOKIE).await.0,
            403
        );
        let _ = stop.send(());
    }
}

#[tokio::test]
async fn admin_max_effort_caps_member_and_refuses_member_writes_4202() {
    use std::net::SocketAddr;
    let admin_id = "aaaaaaaa-4444-4aaa-8aaa-aaaaaaaaaaaa";
    let member_id = "bbbbbbbb-4444-4bbb-8bbb-bbbbbbbbbbbb";
    let d = tempfile::tempdir().unwrap();
    let db = Connection::open(d.path().join("cowork.db")).unwrap();
    db.execute_batch(include_str!(
        "../../../../crates/server-store/tests/fixtures/node-schema.sql"
    ))
    .unwrap();
    let now = noevia_server::identity::now_ms();
    for (uid, uname, role, tok) in [
        (admin_id, "qa-admin", "admin", "admin-tok"),
        (member_id, "qa-member", "member", "member-tok"),
    ] {
        db.execute(
            "INSERT INTO users(id,username,username_norm,display_name,role,password_hash,webauthn_user_id,created_at,updated_at) VALUES(?1,?2,?2,'Synthetic QA',?3,'x',?1,1,1)",
            (uid, uname, role),
        )
        .unwrap();
        db.execute(
            "INSERT INTO sessions VALUES(?1,?2,?3,?4,?4,?5,'ua','127.0.0.1')",
            (hex(tok), uid, hex("csrf"), now, now + 86_400_000),
        )
        .unwrap();
    }
    db.execute(
        "INSERT INTO settings(key,value) VALUES('reasoning_effort_default','high')",
        [],
    )
    .unwrap();
    drop(db);

    let (addr, stop) = start(d.path(), &[]).await.unwrap();
    let admin_cookie = "cowork_session=admin-tok; cowork_csrf=csrf";
    let member_cookie = "cowork_session=member-tok; cowork_csrf=csrf";

    async fn put_json(addr: SocketAddr, cookie: &str, body: &str) -> (u16, serde_json::Value) {
        let mut s = TcpStream::connect(addr).await.unwrap();
        let req = format!(
            "PUT /api/reasoning-settings HTTP/1.1\r\nHost: {addr}\r\nOrigin: http://{addr}\r\nCookie: {cookie}\r\nX-CSRF-Token: csrf\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        s.write_all(req.as_bytes()).await.unwrap();
        let mut raw = Vec::new();
        s.read_to_end(&mut raw).await.unwrap();
        let text = String::from_utf8_lossy(&raw);
        let (head, b) = text.split_once("\r\n\r\n").unwrap();
        let status = head.split_whitespace().nth(1).unwrap().parse().unwrap();
        (status, serde_json::from_str(b).unwrap())
    }

    // Member cannot change maxEffort -> 403
    let (st, _) = put_json(addr, member_cookie, r#"{"maxEffort":"high"}"#).await;
    assert_eq!(st, 403);

    // Admin invalid maxEffort -> 400
    let (st, _) = put_json(addr, admin_cookie, r#"{"maxEffort":"ultra"}"#).await;
    assert_eq!(st, 400);

    // Admin sets maxEffort = "default" (Auto)
    let (st, body) = put_json(addr, admin_cookie, r#"{"maxEffort":"default"}"#).await;
    assert_eq!(st, 200);
    assert_eq!(
        body,
        serde_json::json!({"default": "high", "maxEffort": "default"})
    );

    // Member GET sees maxEffort="default" and resolved effort capped from high -> default
    let (st, raw) = call(addr, "GET", "/api/reasoning-settings", member_cookie).await;
    assert_eq!(st, 200);
    let v: serde_json::Value = serde_json::from_str(&raw).unwrap();
    assert_eq!(v["maxEffort"], "default");
    assert_eq!(v["effort"], "default");
    assert_eq!(v["admin"], false);

    // Admin GET still sees their uncapped effort="high" and maxEffort="default"
    let (st, raw) = call(addr, "GET", "/api/reasoning-settings", admin_cookie).await;
    assert_eq!(st, 200);
    let v: serde_json::Value = serde_json::from_str(&raw).unwrap();
    assert_eq!(v["maxEffort"], "default");
    assert_eq!(v["effort"], "high");
    assert_eq!(v["admin"], true);

    // Admin tightens maxEffort = "low"
    let (st, body) = put_json(addr, admin_cookie, r#"{"maxEffort":"low"}"#).await;
    assert_eq!(st, 200);
    assert_eq!(
        body,
        serde_json::json!({"default": "high", "maxEffort": "low"})
    );
    let (st, raw) = call(addr, "GET", "/api/reasoning-settings", member_cookie).await;
    assert_eq!(st, 200);
    let v: serde_json::Value = serde_json::from_str(&raw).unwrap();
    assert_eq!(v["effort"], "low");
    assert_eq!(v["maxEffort"], "low");

    let _ = stop.send(());
}

fn seed_admin_and_member(
    dir: &Path,
    default_effort: &str,
    max_effort: Option<&str>,
) -> (&'static str, &'static str) {
    let admin_id = "aaaaaaaa-4444-4aaa-8aaa-aaaaaaaaaaaa";
    let member_id = "bbbbbbbb-4444-4bbb-8bbb-bbbbbbbbbbbb";
    let db = Connection::open(dir.join("cowork.db")).unwrap();
    db.execute_batch(include_str!(
        "../../../../crates/server-store/tests/fixtures/node-schema.sql"
    ))
    .unwrap();
    let now = noevia_server::identity::now_ms();
    for (uid, uname, role, tok) in [
        (admin_id, "qa-admin", "admin", "admin-tok"),
        (member_id, "qa-member", "member", "member-tok"),
    ] {
        db.execute(
            "INSERT INTO users(id,username,username_norm,display_name,role,password_hash,webauthn_user_id,created_at,updated_at) VALUES(?1,?2,?2,'Synthetic QA',?3,'x',?1,1,1)",
            (uid, uname, role),
        )
        .unwrap();
        db.execute(
            "INSERT INTO sessions VALUES(?1,?2,?3,?4,?4,?5,'ua','127.0.0.1')",
            (hex(tok), uid, hex("csrf"), now, now + 86_400_000),
        )
        .unwrap();
    }
    db.execute(
        "INSERT INTO settings(key,value) VALUES('reasoning_effort_default',?1)",
        [default_effort],
    )
    .unwrap();
    if let Some(m) = max_effort {
        db.execute(
            "INSERT INTO settings(key,value) VALUES('reasoning_effort_max',?1)",
            [m],
        )
        .unwrap();
    }
    (admin_id, member_id)
}

async fn http_json(
    addr: std::net::SocketAddr,
    method: &str,
    path: &str,
    cookie: &str,
    body: &str,
) -> (u16, String) {
    let mut s = TcpStream::connect(addr).await.unwrap();
    let req = format!(
        "{method} {path} HTTP/1.1\r\nHost: {addr}\r\nOrigin: http://{addr}\r\nCookie: {cookie}\r\nX-CSRF-Token: csrf\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    s.write_all(req.as_bytes()).await.unwrap();
    let mut raw = Vec::new();
    tokio::time::timeout(std::time::Duration::from_secs(20), s.read_to_end(&mut raw))
        .await
        .unwrap()
        .unwrap();
    let text = String::from_utf8_lossy(&raw).into_owned();
    let (head, b) = text.split_once("\r\n\r\n").unwrap();
    let status = head.split_whitespace().nth(1).unwrap().parse().unwrap();
    (status, b.to_owned())
}

/// #4202 MED-1, LOW-2, LOW-1: real HTTP `POST /api/cli-providers/claude/turn` through the front
/// against a stub Unix-socket runner. Fails if the call site in `cli_provider_routes.rs` is deleted.
#[tokio::test]
async fn cli_turn_route_caps_member_omitted_and_overcap_effort_4202() {
    use std::sync::Mutex;
    use tokio::io::{AsyncBufReadExt, BufReader};
    use tokio::net::UnixListener;

    let d = tempfile::tempdir().unwrap();
    seed_admin_and_member(d.path(), "default", Some("low"));

    let sock = d.path().join("runner.sock");
    let key_file = d.path().join("runner.key");
    std::fs::write(&key_file, [7u8; 32]).unwrap();

    let seen: Arc<Mutex<Vec<Option<String>>>> = Arc::new(Mutex::new(Vec::new()));
    let listener = UnixListener::bind(&sock).unwrap();
    let seen_bg = Arc::clone(&seen);
    let runner_task = tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let seen_c = Arc::clone(&seen_bg);
            tokio::spawn(async move {
                let (r, mut w) = stream.into_split();
                let mut lines = BufReader::new(r).lines();
                if let Ok(Some(line)) = lines.next_line().await {
                    if let Ok(v) = serde_json::from_str::<Value>(&line) {
                        if v.get("turn").is_some() {
                            let eff = v
                                .pointer("/turn/effort")
                                .and_then(Value::as_str)
                                .map(str::to_owned);
                            seen_c.lock().unwrap().push(eff);
                        }
                    }
                    let _ = w
                        .write_all(b"{\"ok\":true,\"turn_id\":1}\n{\"t\":\"end\"}\n")
                        .await;
                    let _ = w.flush().await;
                }
            });
        }
    });

    let sock_s = sock.display().to_string();
    let key_s = key_file.display().to_string();
    let (addr, stop) = start(
        d.path(),
        &[
            ("NOEVIA_FEATURE_CLI_SIGN_IN", "1"),
            ("NOEVIA_FEATURE_CLI_TURNS", "1"),
            ("NOEVIA_CLI_RUNNER_SOCKET", &sock_s),
            ("NOEVIA_CLI_RUNNER_KEY_FILE", &key_s),
        ],
    )
    .await
    .unwrap();
    let admin_cookie = "cowork_session=admin-tok; cowork_csrf=csrf";
    let member_cookie = "cowork_session=member-tok; cowork_csrf=csrf";

    // 1. Cap = low: member omits effort -> runner MUST receive Some("low") (MED-1)
    let (st, _) = http_json(
        addr,
        "POST",
        "/api/cli-providers/claude/turn",
        member_cookie,
        r#"{"prompt":"hi"}"#,
    )
    .await;
    assert_eq!(st, 200);

    // 2. Cap = low: member sends effort = "high" -> runner MUST receive Some("low")
    let (st, _) = http_json(
        addr,
        "POST",
        "/api/cli-providers/claude/turn",
        member_cookie,
        r#"{"prompt":"hi","effort":"high"}"#,
    )
    .await;
    assert_eq!(st, 200);

    // 3. Cap = low: admin sends effort = "high" -> uncapped Some("high")
    let (st, _) = http_json(
        addr,
        "POST",
        "/api/cli-providers/claude/turn",
        admin_cookie,
        r#"{"prompt":"hi","effort":"high"}"#,
    )
    .await;
    assert_eq!(st, 200);

    // 4. Raise cap to "default" (Auto) via admin PUT: member omitted & "xhigh" -> explicit Some("medium") (LOW-2)
    let (st, _) = http_json(
        addr,
        "PUT",
        "/api/reasoning-settings",
        admin_cookie,
        r#"{"maxEffort":"default"}"#,
    )
    .await;
    assert_eq!(st, 200);

    let (st, _) = http_json(
        addr,
        "POST",
        "/api/cli-providers/claude/turn",
        member_cookie,
        r#"{"prompt":"hi"}"#,
    )
    .await;
    assert_eq!(st, 200);

    let (st, _) = http_json(
        addr,
        "POST",
        "/api/cli-providers/claude/turn",
        member_cookie,
        r#"{"prompt":"hi","effort":"xhigh"}"#,
    )
    .await;
    assert_eq!(st, 200);

    let got = seen.lock().unwrap().clone();
    assert_eq!(
        got,
        vec![
            Some("low".to_owned()),
            Some("low".to_owned()),
            Some("high".to_owned()),
            Some("medium".to_owned()),
            Some("medium".to_owned()),
        ],
        "CLI runner must receive capped efforts (MED-1, LOW-2)"
    );

    runner_task.abort();
    let _ = stop.send(());
}

/// #4202 MED-2, LOW-1: real HTTP `POST /api/agents/runs` and `POST /api/agents/feed/reply`
/// through the front against a stub engine recording `/v1/chat/completions` `reasoning_effort`.
/// Fails if the cap call sites in `agents_routes.rs` are deleted.
#[tokio::test]
async fn agents_routes_cap_member_task_and_reply_effort_4202() {
    use bytes::Bytes;
    use http_body_util::{BodyExt, Full};
    use hyper::body::Incoming;
    use hyper::{Request as HReq, Response as HRes};
    use std::sync::Mutex;

    let d = tempfile::tempdir().unwrap();
    let (admin_id, member_id) = seed_admin_and_member(d.path(), "default", Some("low"));

    // Stub inference engine: answers /models and records /v1/chat/completions `reasoning_effort`.
    let seen_efforts: Arc<Mutex<Vec<Option<String>>>> = Arc::new(Mutex::new(Vec::new()));
    let eng_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let eng_addr = eng_listener.local_addr().unwrap();
    let seen_bg = Arc::clone(&seen_efforts);
    let eng_task = tokio::spawn(async move {
        while let Ok((stream, _)) = eng_listener.accept().await {
            let seen_c = Arc::clone(&seen_bg);
            tokio::spawn(async move {
                let svc = hyper::service::service_fn(move |req: HReq<Incoming>| {
                    let seen_c = Arc::clone(&seen_c);
                    async move {
                        let path = req.uri().path().to_owned();
                        let bytes = req
                            .into_body()
                            .collect()
                            .await
                            .map(|b| b.to_bytes())
                            .unwrap_or_default();
                        let body = if path == "/models" || path == "/v1/models" {
                            r#"{"data":[{"id":"good","status":{"value":"loaded","args":["llama-server","-c","16384"]}}]}"#.to_owned()
                        } else if path == "/v1/chat/completions" {
                            if let Ok(v) = serde_json::from_slice::<Value>(&bytes) {
                                let eff = v
                                    .get("reasoning_effort")
                                    .and_then(Value::as_str)
                                    .map(str::to_owned);
                                seen_c.lock().unwrap().push(eff);
                            }
                            r#"{"id":"cmpl-1","object":"chat.completion","choices":[{"index":0,"message":{"role":"assistant","content":"Done."},"finish_reason":"stop"}],"usage":{"prompt_tokens":10,"completion_tokens":5}}"#.to_owned()
                        } else {
                            "{}".to_owned()
                        };
                        Ok::<_, std::io::Error>(
                            HRes::builder()
                                .status(200)
                                .header("content-type", "application/json")
                                .body(Full::new(Bytes::from(body)))
                                .unwrap(),
                        )
                    }
                });
                let _ = hyper::server::conn::http1::Builder::new()
                    .serve_connection(hyper_util::rt::TokioIo::new(stream), svc)
                    .await;
            });
        }
    });

    let eng_url = format!("http://{eng_addr}");
    let (addr, stop) = start(
        d.path(),
        &[
            ("NOEVIA_AGENTS_FEED", "1"),
            ("MODEL_MANAGER_KIND", "llamacpp"),
            ("INFERENCE_BASE_URL", &eng_url),
        ],
    )
    .await
    .unwrap();
    let admin_cookie = "cowork_session=admin-tok; cowork_csrf=csrf";
    let member_cookie = "cowork_session=member-tok; cowork_csrf=csrf";

    // Enable agents for both admin and member
    let enable_body = serde_json::json!({
        "enabled": true,
        "allowedUsers": [admin_id, member_id],
    })
    .to_string();
    let (st, raw) = http_json(addr, "PUT", "/api/admin/agents", admin_cookie, &enable_body).await;
    assert_eq!(st, 200, "enable agents: {raw}");

    async fn wait_for_count(seen: &Arc<Mutex<Vec<Option<String>>>>, want: usize) {
        for _ in 0..100 {
            if seen.lock().unwrap().len() >= want {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        panic!(
            "timed out waiting for {want} engine calls; got {:?}",
            seen.lock().unwrap()
        );
    }

    async fn wait_run_done(addr: std::net::SocketAddr, cookie: &str, run_id: &str) {
        for _ in 0..100 {
            let (st, raw) = call(addr, "GET", &format!("/api/agents/runs/{run_id}"), cookie).await;
            if st == 200 {
                if let Ok(v) = serde_json::from_str::<Value>(&raw) {
                    if matches!(
                        v.pointer("/run/state").and_then(Value::as_str),
                        Some("done" | "failed" | "cancelled")
                    ) {
                        return;
                    }
                }
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
    }

    // 1. Member POST /api/agents/runs with effort="high" under cap="low" -> engine gets "low"
    let (st, raw) = http_json(
        addr,
        "POST",
        "/api/agents/runs",
        member_cookie,
        r#"{"kind":"task","prompt":"synth check 1","effort":"high"}"#,
    )
    .await;
    assert_eq!(st, 202, "member runs high: {raw}");
    let run1 = serde_json::from_str::<Value>(&raw).unwrap()["runId"]
        .as_str()
        .unwrap()
        .to_owned();
    wait_for_count(&seen_efforts, 1).await;
    wait_run_done(addr, member_cookie, &run1).await;

    // 2. Member POST /api/agents/feed/reply with effort="high" under cap="low" -> engine gets "low"
    let (st, raw) = http_json(
        addr,
        "POST",
        "/api/agents/feed/reply",
        member_cookie,
        r#"{"text":"synth feed task","effort":"high"}"#,
    )
    .await;
    assert_eq!(st, 202, "member feed reply high: {raw}");
    let run2 = serde_json::from_str::<Value>(&raw).unwrap()["runId"]
        .as_str()
        .unwrap()
        .to_owned();
    wait_for_count(&seen_efforts, 2).await;
    wait_run_done(addr, member_cookie, &run2).await;

    // 3. Admin POST /api/agents/runs with effort="high" under cap="low" -> engine gets "high"
    let (st, raw) = http_json(
        addr,
        "POST",
        "/api/agents/runs",
        admin_cookie,
        r#"{"kind":"task","prompt":"admin check","effort":"high"}"#,
    )
    .await;
    assert_eq!(st, 202, "admin runs high: {raw}");
    wait_for_count(&seen_efforts, 3).await;

    let got = seen_efforts.lock().unwrap().clone();
    assert_eq!(
        got,
        vec![
            Some("low".to_owned()),
            Some("low".to_owned()),
            Some("high".to_owned()),
        ],
        "agents routes must clamp member task & feed-reply effort to reasoning_effort_max (MED-2)"
    );

    eng_task.abort();
    let _ = stop.send(());
}

/// #4202 LOW-1: real HTTP `POST /api/chat` through native prepare (`chat_prepare_native.rs:3386`)
/// against a stub local llama.cpp engine recording `/v1/chat/completions` request bodies.
/// Fails if the `enforce_effort_cap` call at `chat_prepare_native.rs:3386` is deleted.
#[tokio::test]
async fn native_chat_route_caps_member_effort_4202() {
    use bytes::Bytes;
    use http_body_util::{BodyExt, Full};
    use hyper::body::Incoming;
    use hyper::{Request as HReq, Response as HRes};
    use std::sync::Mutex;

    let d = tempfile::tempdir().unwrap();
    let (admin_id, member_id) = seed_admin_and_member(d.path(), "default", Some("low"));

    let seen_bodies: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
    let up_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let up_addr = up_listener.local_addr().unwrap();
    let seen_bg = Arc::clone(&seen_bodies);
    let up_task = tokio::spawn(async move {
        while let Ok((stream, _)) = up_listener.accept().await {
            let seen_c = Arc::clone(&seen_bg);
            tokio::spawn(async move {
                let svc = hyper::service::service_fn(move |req: HReq<Incoming>| {
                    let seen_c = Arc::clone(&seen_c);
                    async move {
                        let path = req.uri().path().to_owned();
                        let bytes = req
                            .into_body()
                            .collect()
                            .await
                            .map(|b| b.to_bytes())
                            .unwrap_or_default();
                        if path == "/internal/chat/native/turn-fence" {
                            return Ok::<_, std::io::Error>(
                                HRes::builder()
                                    .status(200)
                                    .header("content-type", "application/json")
                                    .body(Full::new(Bytes::from(
                                        r#"{"token":"0f0e0d0c0b0a09080706050403020100"}"#,
                                    )))
                                    .unwrap(),
                            );
                        }
                        if path == "/v1/chat/completions" {
                            if let Ok(v) = serde_json::from_slice::<Value>(&bytes) {
                                seen_c.lock().unwrap().push(v);
                            }
                            let sse = "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"ok\"}}]}\n\ndata: {\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n";
                            return Ok::<_, std::io::Error>(
                                HRes::builder()
                                    .status(200)
                                    .header("content-type", "text/event-stream")
                                    .body(Full::new(Bytes::from(sse)))
                                    .unwrap(),
                            );
                        }
                        if path == "/models" || path == "/v1/models" {
                            return Ok::<_, std::io::Error>(
                                HRes::builder()
                                    .status(200)
                                    .header("content-type", "application/json")
                                    .body(Full::new(Bytes::from(
                                        r#"{"object":"list","data":[{"id":"good","status":{"value":"loaded","args":["llama-server","-c","16384"]}}]}"#,
                                    )))
                                    .unwrap(),
                            );
                        }
                        if path == "/props" {
                            return Ok::<_, std::io::Error>(
                                HRes::builder()
                                    .status(200)
                                    .header("content-type", "application/json")
                                    .body(Full::new(Bytes::from(
                                        r#"{"n_ctx":16384,"default_generation_settings":{"n_ctx":16384},"total_slots":2,"build_info":"qa-stub"}"#,
                                    )))
                                    .unwrap(),
                            );
                        }
                        if path == "/models/load" {
                            return Ok::<_, std::io::Error>(
                                HRes::builder()
                                    .status(200)
                                    .header("content-type", "application/json")
                                    .body(Full::new(Bytes::from(r#"{"success":true}"#)))
                                    .unwrap(),
                            );
                        }
                        if path.starts_with("/gate/") {
                            return Ok::<_, std::io::Error>(
                                HRes::builder()
                                    .status(404)
                                    .header("content-type", "application/json")
                                    .body(Full::new(Bytes::from("{}")))
                                    .unwrap(),
                            );
                        }
                        Ok::<_, std::io::Error>(
                            HRes::builder()
                                .status(503)
                                .header("content-type", "application/json")
                                .body(Full::new(Bytes::from(format!(
                                    r#"{{"error":"unexpected legacy call","path":"{path}"}}"#
                                ))))
                                .unwrap(),
                        )
                    }
                });
                let _ = hyper::server::conn::http1::Builder::new()
                    .serve_connection(hyper_util::rt::TokioIo::new(stream), svc)
                    .await;
            });
        }
    });

    for uid in [admin_id, member_id] {
        let udir = server_projects::store::user_dir(d.path(), uid).unwrap();
        std::fs::create_dir_all(&udir).unwrap();
    }
    let ini = d.path().join("models.ini");
    std::fs::write(
        &ini,
        "[good]\nmodel = /nonexistent/good.gguf\nctx-size = 16384\n",
    )
    .unwrap();

    let up_root = format!("http://{up_addr}");
    let ini_s = ini.display().to_string();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let origin = format!("http://{addr}");
    let env: HashMap<&str, String> = HashMap::from([
        ("NOEVIA_LEGACY_UPSTREAM", up_root.clone()),
        ("UI_DATA_DIR", d.path().display().to_string()),
        ("TRUST_PROXY", "true".into()),
        ("NOEVIA_FEATURE_NATIVE_CLIENT_AUTH", "1".into()),
        ("PUBLIC_ORIGIN", origin),
        ("NOEVIA_START_ID", "0123456789abcdef0123456789abcdef".into()),
        (
            "NOEVIA_PROJECT_STORE_TOKEN",
            "synthetic-store-token-0123456789abcdef".into(),
        ),
        ("MODEL_MANAGER_KIND", "llamacpp".into()),
        ("INFERENCE_BASE_URL", up_root),
        ("LLAMACPP_PRESETS_PATH", ini_s),
        ("NOEVIA_CHAT_EXECUTOR", "native".into()),
        ("NOEVIA_RUST_CHAT_PREPARE", "1".into()),
        ("NOEVIA_RUST_ADMISSION_LATCH", "rust".into()),
        ("NOEVIA_RUST_LOAD_REFUSAL", "rust".into()),
        ("NOEVIA_RUST_INFERENCE_BUDGET", "1".into()),
        ("NOEVIA_FEATURE_PER_CHAT_MODEL", "1".into()),
        ("NOEVIA_RUST_CHAT_SAVES", "1".into()),
        ("NOEVIA_RUST_USAGE_WRITES", "1".into()),
    ]);
    let app = App::new(Config::from_lookup(|k| env.get(k).cloned()).unwrap());
    let _ = noevia_server::model_maint::admission_latch::install(
        &app.config.maint,
        app.config.autotune.as_ref(),
        false,
    );
    let (stop, rx) = oneshot::channel();
    tokio::spawn(serve(
        listener,
        Arc::clone(&app),
        Limits::default(),
        async {
            let _ = rx.await;
        },
    ));

    let admin_cookie = "cowork_session=admin-tok; cowork_csrf=csrf";
    let member_cookie = "cowork_session=member-tok; cowork_csrf=csrf";

    // Member POST /api/chat with effort="high" while max="low" -> upstream receives Low effort hint & 512 cap
    let mem_body = serde_json::json!({
        "chatId": "c-mem-4202",
        "message": "Explain this.",
        "history": [],
        "model": "good",
        "routing": "manual",
        "effort": "high"
    })
    .to_string();
    let (st, sse) = http_json(addr, "POST", "/api/chat", member_cookie, &mem_body).await;
    assert_eq!(st, 200, "member chat: {sse}");

    // Admin POST /api/chat with effort="high" while max="low" -> upstream receives High effort hint (uncapped)
    let adm_body = serde_json::json!({
        "chatId": "c-adm-4202",
        "message": "Explain this.",
        "history": [],
        "model": "good",
        "routing": "manual",
        "effort": "high"
    })
    .to_string();
    let (st, sse) = http_json(addr, "POST", "/api/chat", admin_cookie, &adm_body).await;
    assert_eq!(st, 200, "admin chat: {sse}");

    let bodies: Vec<Value> = seen_bodies
        .lock()
        .unwrap()
        .iter()
        .filter(|b| b.get("stream") == Some(&Value::Bool(true)))
        .cloned()
        .collect();
    assert_eq!(
        bodies.len(),
        2,
        "expected 2 streamed chat completion calls, got {bodies:?}"
    );
    let mem_sys = bodies[0]["messages"][0]["content"].as_str().unwrap_or("");
    let adm_sys = bodies[1]["messages"][0]["content"].as_str().unwrap_or("");
    assert_eq!(
        mem_sys,
        chat_turn::effort::HINT_LOW,
        "member POST /api/chat effort=high must be clamped to low (got body={:?})",
        bodies[0]
    );
    assert_eq!(
        adm_sys,
        chat_turn::effort::HINT_HIGH,
        "admin POST /api/chat effort=high must stay uncapped (got body={:?})",
        bodies[1]
    );

    up_task.abort();
    let _ = stop.send(());
}

/// #4202 LOW-A: real `POST /v1/cli/turn` (`cli_provider_routes::internal_turn`) through the
/// internal store router against a stub Unix-socket runner. Fails if the `cap_cli_effort`
/// call site at `cli_provider_routes.rs` (`internal_turn`) is removed.
#[tokio::test]
async fn internal_cli_turn_route_caps_member_omitted_and_overcap_effort_4202() {
    use http_body_util::BodyExt;
    use std::collections::HashMap;
    use std::sync::Mutex;
    use tokio::io::{AsyncBufReadExt, BufReader};
    use tokio::net::UnixListener;
    use tower::ServiceExt;

    const STORE_TOKEN: &str = "synthetic-store-token-4202-0123456789ab";

    let d = tempfile::tempdir().unwrap();
    let (admin_id, member_id) = seed_admin_and_member(d.path(), "default", Some("low"));

    let sock = d.path().join("internal-runner.sock");
    let key_file = d.path().join("internal-runner.key");
    std::fs::write(&key_file, [9u8; 32]).unwrap();

    let seen: Arc<Mutex<Vec<Option<String>>>> = Arc::new(Mutex::new(Vec::new()));
    let listener = UnixListener::bind(&sock).unwrap();
    let seen_bg = Arc::clone(&seen);
    let runner_task = tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let seen_c = Arc::clone(&seen_bg);
            tokio::spawn(async move {
                let (r, mut w) = stream.into_split();
                let mut lines = BufReader::new(r).lines();
                if let Ok(Some(line)) = lines.next_line().await {
                    if let Ok(v) = serde_json::from_str::<Value>(&line) {
                        if v.get("turn").is_some() {
                            let eff = v
                                .pointer("/turn/effort")
                                .and_then(Value::as_str)
                                .map(str::to_owned);
                            seen_c.lock().unwrap().push(eff);
                        }
                    }
                    let _ = w
                        .write_all(b"{\"ok\":true,\"turn_id\":1}\n{\"t\":\"end\"}\n")
                        .await;
                    let _ = w.flush().await;
                }
            });
        }
    });

    let env = HashMap::from([
        ("NOEVIA_LEGACY_UPSTREAM", "http://127.0.0.1:9".to_owned()),
        ("UI_DATA_DIR", d.path().display().to_string()),
        (
            "NOEVIA_START_ID",
            "0123456789abcdef0123456789abcdef".to_owned(),
        ),
        ("NOEVIA_PROJECT_STORE_TOKEN", STORE_TOKEN.to_owned()),
        ("NOEVIA_FEATURE_CLI_SIGN_IN", "1".to_owned()),
        ("NOEVIA_FEATURE_CLI_TURNS", "1".to_owned()),
        ("NOEVIA_CLI_RUNNER_SOCKET", sock.display().to_string()),
        ("NOEVIA_CLI_RUNNER_KEY_FILE", key_file.display().to_string()),
    ]);
    let app = App::new(Config::from_lookup(|k| env.get(k).cloned()).unwrap());
    let store = noevia_server::project_store::Store {
        data_dir: d.path().to_path_buf(),
        token: STORE_TOKEN.into(),
        switch: server_store::RustProjects::owned(),
        start_id: "0123456789abcdef0123456789abcdef".into(),
    };
    let router = noevia_server::project_store::router_with_app(store, None, Some(Arc::clone(&app)));

    async fn post_internal(router: &axum::Router, cookie: &str, body: &str) -> (u16, String) {
        let req = axum::http::Request::builder()
            .method("POST")
            .uri("/v1/cli/turn")
            .header("content-type", "application/json")
            .header(noevia_server::project_store::TOKEN_HEADER, STORE_TOKEN)
            .header("cookie", cookie)
            .body(axum::body::Body::from(body.to_owned()))
            .unwrap();
        let res = router.clone().oneshot(req).await.unwrap();
        let status = res.status().as_u16();
        let bytes = tokio::time::timeout(
            std::time::Duration::from_secs(20),
            res.into_body().collect(),
        )
        .await
        .unwrap()
        .unwrap()
        .to_bytes();
        (status, String::from_utf8_lossy(&bytes).into_owned())
    }

    let member_cookie = "cowork_session=member-tok";
    let admin_cookie = "cowork_session=admin-tok";

    // 1. Cap = low: member omits effort (exactly as Node chat.cjs calls internal_turn) -> Some("low")
    let body_member_omitted = serde_json::json!({
        "userId": member_id,
        "prompt": "hi",
        "cli": "claude"
    })
    .to_string();
    let (st, raw) = post_internal(&router, member_cookie, &body_member_omitted).await;
    assert_eq!(st, 200, "internal_turn member omitted: {raw}");

    // 2. Cap = low: member sends effort="high" -> Some("low")
    let body_member_high = serde_json::json!({
        "userId": member_id,
        "prompt": "hi",
        "cli": "claude",
        "effort": "high"
    })
    .to_string();
    let (st, raw) = post_internal(&router, member_cookie, &body_member_high).await;
    assert_eq!(st, 200, "internal_turn member high: {raw}");

    // 3. Cap = low: admin sends effort="high" -> uncapped Some("high")
    let body_admin_high = serde_json::json!({
        "userId": admin_id,
        "prompt": "hi",
        "cli": "claude",
        "effort": "high"
    })
    .to_string();
    let (st, raw) = post_internal(&router, admin_cookie, &body_admin_high).await;
    assert_eq!(st, 200, "internal_turn admin high: {raw}");

    // 4. Cap = default: member omits effort -> explicit Some("medium")
    {
        let db = Connection::open(d.path().join("cowork.db")).unwrap();
        db.execute(
            "INSERT OR REPLACE INTO settings(key, value) VALUES('reasoning_effort_max', 'default')",
            [],
        )
        .unwrap();
    }
    let (st, raw) = post_internal(&router, member_cookie, &body_member_omitted).await;
    assert_eq!(st, 200, "internal_turn member default cap: {raw}");

    let got = seen.lock().unwrap().clone();
    assert_eq!(
        got,
        vec![
            Some("low".to_owned()),
            Some("low".to_owned()),
            Some("high".to_owned()),
            Some("medium".to_owned()),
        ],
        "internal_turn must enforce cap_cli_effort for members while keeping admins uncapped (LOW-A)"
    );

    runner_task.abort();
}

/// #4202 MED-A, NIT-A: end-to-end `App::new` wiring of `agents.set_effort_cap` against a stub
/// engine verifying member briefings receive the capped `reasoning_effort` while admin briefings
/// remain uncapped. Fails if `set_effort_cap` wiring in `lib.rs` is removed.
#[tokio::test]
async fn agents_briefing_respects_member_effort_cap_e2e_4202() {
    use bytes::Bytes;
    use http_body_util::{BodyExt, Full};
    use hyper::body::Incoming;
    use hyper::{Request as HReq, Response as HRes};
    use std::sync::Mutex;

    let d = tempfile::tempdir().unwrap();
    let (admin_id, member_id) = seed_admin_and_member(d.path(), "default", Some("low"));

    let seen_efforts: Arc<Mutex<Vec<Option<String>>>> = Arc::new(Mutex::new(Vec::new()));
    let eng_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let eng_addr = eng_listener.local_addr().unwrap();
    let seen_bg = Arc::clone(&seen_efforts);
    let eng_task = tokio::spawn(async move {
        while let Ok((stream, _)) = eng_listener.accept().await {
            let seen_c = Arc::clone(&seen_bg);
            tokio::spawn(async move {
                let svc = hyper::service::service_fn(move |req: HReq<Incoming>| {
                    let seen_c = Arc::clone(&seen_c);
                    async move {
                        let path = req.uri().path().to_owned();
                        let bytes = req
                            .into_body()
                            .collect()
                            .await
                            .map(|b| b.to_bytes())
                            .unwrap_or_default();
                        let body = if path == "/models" || path == "/v1/models" {
                            r#"{"data":[{"id":"good","status":{"value":"loaded","args":["llama-server","-c","16384"]}}]}"#.to_owned()
                        } else if path == "/v1/chat/completions" {
                            if let Ok(v) = serde_json::from_slice::<Value>(&bytes) {
                                let eff = v
                                    .get("reasoning_effort")
                                    .and_then(Value::as_str)
                                    .map(str::to_owned);
                                seen_c.lock().unwrap().push(eff);
                            }
                            r#"{"id":"cmpl-1","object":"chat.completion","choices":[{"index":0,"message":{"role":"assistant","content":"{\"title\":\"Daily\",\"points\":[\"All clear.\"],\"links\":[]}"},"finish_reason":"stop"}],"usage":{"prompt_tokens":10,"completion_tokens":5}}"#.to_owned()
                        } else {
                            "{}".to_owned()
                        };
                        Ok::<_, std::io::Error>(
                            HRes::builder()
                                .status(200)
                                .header("content-type", "application/json")
                                .body(Full::new(Bytes::from(body)))
                                .unwrap(),
                        )
                    }
                });
                let _ = hyper::server::conn::http1::Builder::new()
                    .serve_connection(hyper_util::rt::TokioIo::new(stream), svc)
                    .await;
            });
        }
    });

    let eng_url = format!("http://{eng_addr}");
    let (addr, stop) = start(
        d.path(),
        &[
            ("NOEVIA_AGENTS_FEED", "1"),
            ("MODEL_MANAGER_KIND", "llamacpp"),
            ("INFERENCE_BASE_URL", &eng_url),
        ],
    )
    .await
    .unwrap();
    let admin_cookie = "cowork_session=admin-tok; cowork_csrf=csrf";
    let member_cookie = "cowork_session=member-tok; cowork_csrf=csrf";

    let enable_body = serde_json::json!({
        "enabled": true,
        "allowedUsers": [admin_id, member_id],
    })
    .to_string();
    let (st, raw) = http_json(addr, "PUT", "/api/admin/agents", admin_cookie, &enable_body).await;
    assert_eq!(st, 200, "enable agents: {raw}");

    // Member briefing under cap="low" -> engine receives reasoning_effort="low"
    let (st, raw) = http_json(
        addr,
        "POST",
        "/api/agents/runs",
        member_cookie,
        r#"{"kind":"brief"}"#,
    )
    .await;
    assert_eq!(st, 202, "member brief: {raw}");
    for _ in 0..100 {
        if !seen_efforts.lock().unwrap().is_empty() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }

    // Admin briefing under cap="low" -> engine receives no reasoning_effort (uncapped)
    let (st, raw) = http_json(
        addr,
        "POST",
        "/api/agents/runs",
        admin_cookie,
        r#"{"kind":"brief"}"#,
    )
    .await;
    assert_eq!(st, 202, "admin brief: {raw}");
    for _ in 0..100 {
        if seen_efforts.lock().unwrap().len() >= 2 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }

    let got = seen_efforts.lock().unwrap().clone();
    assert_eq!(
        got,
        vec![Some("low".to_owned()), None],
        "member brief must send capped effort while admin brief stays uncapped (NIT-A + lib.rs wiring)"
    );

    eng_task.abort();
    let _ = stop.send(());
}

/// #4202 fail-closed: when the SQLite store errors after a member queues a `"high"` task (e.g.,
/// `settings` table missing/unreadable) or `App` is dropped, dispatch fails closed to `"low"`.
#[tokio::test]
async fn agents_store_error_queued_high_fails_closed_to_low_4202() {
    use bytes::Bytes;
    use http_body_util::{BodyExt, Full};
    use hyper::body::Incoming;
    use hyper::{Request as HReq, Response as HRes};
    use std::sync::{
        atomic::{AtomicBool, Ordering},
        Mutex,
    };

    let d = tempfile::tempdir().unwrap();
    let (admin_id, member_id) = seed_admin_and_member(d.path(), "default", Some("high"));

    let eng_ready = Arc::new(AtomicBool::new(false));
    let seen_efforts: Arc<Mutex<Vec<Option<String>>>> = Arc::new(Mutex::new(Vec::new()));
    let eng_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let eng_addr = eng_listener.local_addr().unwrap();
    let ready_bg = Arc::clone(&eng_ready);
    let seen_bg = Arc::clone(&seen_efforts);
    let eng_task = tokio::spawn(async move {
        while let Ok((stream, _)) = eng_listener.accept().await {
            let ready_c = Arc::clone(&ready_bg);
            let seen_c = Arc::clone(&seen_bg);
            tokio::spawn(async move {
                let svc = hyper::service::service_fn(move |req: HReq<Incoming>| {
                    let ready_c = Arc::clone(&ready_c);
                    let seen_c = Arc::clone(&seen_c);
                    async move {
                        let path = req.uri().path().to_owned();
                        let bytes = req
                            .into_body()
                            .collect()
                            .await
                            .map(|b| b.to_bytes())
                            .unwrap_or_default();
                        let body = if path == "/models" || path == "/v1/models" {
                            if ready_c.load(Ordering::SeqCst) {
                                r#"{"data":[{"id":"good","status":{"value":"loaded","args":["llama-server","-c","16384"]}}]}"#.to_owned()
                            } else {
                                r#"{"data":[]}"#.to_owned()
                            }
                        } else if path == "/v1/chat/completions" {
                            if let Ok(v) = serde_json::from_slice::<Value>(&bytes) {
                                let eff = v
                                    .get("reasoning_effort")
                                    .and_then(Value::as_str)
                                    .map(str::to_owned);
                                seen_c.lock().unwrap().push(eff);
                            }
                            r#"{"id":"cmpl-1","object":"chat.completion","choices":[{"index":0,"message":{"role":"assistant","content":"Done."},"finish_reason":"stop"}],"usage":{"prompt_tokens":10,"completion_tokens":5}}"#.to_owned()
                        } else {
                            "{}".to_owned()
                        };
                        Ok::<_, std::io::Error>(
                            HRes::builder()
                                .status(200)
                                .header("content-type", "application/json")
                                .body(Full::new(Bytes::from(body)))
                                .unwrap(),
                        )
                    }
                });
                let _ = hyper::server::conn::http1::Builder::new()
                    .serve_connection(hyper_util::rt::TokioIo::new(stream), svc)
                    .await;
            });
        }
    });

    let eng_url = format!("http://{eng_addr}");
    let (addr, stop) = start(
        d.path(),
        &[
            ("NOEVIA_AGENTS_FEED", "1"),
            ("MODEL_MANAGER_KIND", "llamacpp"),
            ("INFERENCE_BASE_URL", &eng_url),
        ],
    )
    .await
    .unwrap();
    let admin_cookie = "cowork_session=admin-tok; cowork_csrf=csrf";
    let member_cookie = "cowork_session=member-tok; cowork_csrf=csrf";

    let enable_body = serde_json::json!({
        "enabled": true,
        "allowedUsers": [admin_id, member_id],
    })
    .to_string();
    let (st, raw) = http_json(addr, "PUT", "/api/admin/agents", admin_cookie, &enable_body).await;
    assert_eq!(st, 200, "enable agents: {raw}");

    // Member queues a "high" task while cap is "high" and engine is not yet ready.
    let (st, raw) = http_json(
        addr,
        "POST",
        "/api/agents/runs",
        member_cookie,
        r#"{"kind":"task","prompt":"Run high task under later store error","effort":"high"}"#,
    )
    .await;
    assert_eq!(st, 202, "queue member high task: {raw}");

    // Break the settings table in SQLite so read_member_max_effort hits a real store error.
    let conn = Connection::open(d.path().join("cowork.db")).unwrap();
    conn.execute("DROP TABLE settings", []).unwrap();
    drop(conn);

    // Release the engine; dispatch must fail closed and clamp the queued "high" task to "low".
    eng_ready.store(true, Ordering::SeqCst);
    for _ in 0..200 {
        if !seen_efforts.lock().unwrap().is_empty() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }

    let got = seen_efforts.lock().unwrap().clone();
    assert_eq!(
        got,
        vec![Some("low".to_owned())],
        "store error on queued high member task must fail closed to low"
    );

    let _ = stop.send(());
    eng_task.abort();
}
