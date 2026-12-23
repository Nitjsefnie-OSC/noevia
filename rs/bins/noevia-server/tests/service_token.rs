//! The n8n node's service token through the real HTTP front: an administrator issues, lists and
//! revokes it (cookie session only); it is honoured by its own check whatever the nativeClientAuth
//! switch says; it reaches only the operations its scopes name (`chat`: POST /api/chat, `agent`:
//! POST /api/agents/runs, `brain_read`: GET /api/brain/pages/<name>) and gets the same 403 for
//! everything else; and the ordinary session and device paths are untouched. Synthetic data only.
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
}

impl Reply {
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
    start_with_context(dir, switch_on, more, false).await
}

async fn start_with_context(
    dir: &Path,
    switch_on: bool,
    more: &[(&str, &str)],
    with_feature_context: bool,
) -> (SocketAddr, oneshot::Sender<()>) {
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
    if with_feature_context {
        env.insert("NOEVIA_START_ID", "0123456789abcdef0123456789abcdef".into());
    }
    for (k, v) in more {
        env.insert(k, (*v).to_string());
    }
    let app = App::new(Config::from_lookup(|k| env.get(k).cloned()).unwrap());
    if with_feature_context {
        use server_account::feature_context::{
            source_fingerprint, BootFacts, BrowserFact, Cancellation, ContextSource, Control,
            Registration, Reply as FcReply, Snapshot,
        };
        let controller = app.feature_context.as_ref().unwrap().controller();
        let writer = app.writes.writer().unwrap();
        let snapshot = writer
            .read(|r| {
                Ok(Snapshot {
                    decision: source_fingerprint(r, ContextSource::Decision)?,
                    machines: source_fingerprint(r, ContextSource::InferenceMachines)?,
                    choice: None,
                    system_one_unconfigured: true,
                })
            })
            .unwrap();
        let facts = BootFacts {
            env: app.config.feature_context_env,
            restart: [false, false],
            browser: BrowserFact::Available,
            code: false,
            trust_proxy: true,
        };
        let cancel = Cancellation::default();
        let control = Control {
            request: "00000000-0000-4000-8000-000000000003".parse().unwrap(),
            deadline: std::time::Instant::now() + Duration::from_secs(30),
            cancelled: cancel.signal(),
        };
        let res = controller
            .register(
                &writer,
                &control,
                Registration {
                    boot: "00000000-0000-4000-8000-000000000001".parse().unwrap(),
                    session: "00000000-0000-4000-8000-000000000002".parse().unwrap(),
                    facts: facts.clone(),
                    snapshot,
                },
                |tx| server_account::feature_context::startup::initialize(tx, &facts, now()),
            )
            .unwrap();
        assert!(matches!(res, FcReply::Ready(_)));
    }
    let (stop, rx) = oneshot::channel();
    tokio::spawn(serve(listener, app, Limits::default(), async {
        let _ = rx.await;
    }));
    (addr, stop)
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

#[tokio::test]
async fn an_administrator_issues_lists_and_revokes_a_token_that_is_shown_once() {
    let d = tempfile::tempdir().unwrap();
    let db = seed(d.path());
    let (addr, _stop) = start(d.path(), false).await;
    let v = issue(addr, "n8n", &["chat", "agent", "brain_read"]).await;
    let token = token_of(&v);
    let id = v["id"].as_str().unwrap().to_string();
    assert!(token.starts_with("nvs_") && token.len() > 30);
    assert_eq!(v["label"], "n8n");
    assert_eq!(v["scopes"], json!(["agent", "brain_read", "chat"]));
    assert_eq!(v["ownerClass"], json!(false));
    let expires = v["expiresAt"].as_i64().unwrap();
    assert!(
        (expires - (now() + 90 * DAY)).abs() < 60_000,
        "default 90 days"
    );
    assert_eq!(id.len(), 32);

    // Stored like a device token: the digest only, one access token, no refresh token, nothing audited
    // with the token in it.
    let name: String = db
        .query_row(
            "SELECT client_name FROM device_grants WHERE id=?1",
            [&id],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(name, "service:n8n:agent+brain_read+chat");
    let rows: Vec<(String, String)> = db
        .prepare("SELECT token_hash, kind FROM device_tokens WHERE grant_id=?1")
        .unwrap()
        .query_map([&id], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert_eq!(rows, vec![(hex(&token), "access".to_string())]);
    let audit: Vec<String> = db
        .prepare("SELECT action || ' ' || detail FROM audit_events")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert!(audit.iter().any(|a| a.starts_with("service_token.create ")));
    assert!(
        audit
            .iter()
            .all(|a| !a.contains("nvs_") && !a.contains(&token)),
        "{audit:?}"
    );

    // The list never shows the token.
    let list = send(
        addr,
        "GET",
        "/api/admin/service-tokens",
        &cookie(addr, COOKIE_ADMIN),
        "",
    )
    .await;
    assert_eq!(list.status, 200);
    assert!(!list.body.contains(&token) && !list.body.contains("nvs_"));
    let l = list.json();
    let t = &l["tokens"][0];
    assert_eq!(l["tokens"].as_array().unwrap().len(), 1);
    assert_eq!(
        (t["id"].as_str(), t["label"].as_str()),
        (Some(id.as_str()), Some("n8n"))
    );
    assert_eq!(t["scopes"], json!(["agent", "brain_read", "chat"]));
    assert_eq!(t["ownerClass"], json!(false));
    for k in ["createdAt", "lastUsedAt", "expiresAt"] {
        assert!(t[k].is_i64() || t[k].is_u64(), "{k}");
    }
    assert!(t.get("token").is_none());

    // It works, then revoking it makes the next call 401.
    assert!(passed(
        &status(addr, "GET", "/api/brain/pages/Garden", &token, "").await
    ));
    let del = send(
        addr,
        "DELETE",
        &format!("/api/admin/service-tokens/{id}"),
        &cookie(addr, COOKIE_ADMIN),
        "",
    )
    .await;
    assert_eq!((del.status, del.json()), (200, json!({"ok": true})));
    let after = status(addr, "GET", "/api/brain/pages/Garden", &token, "").await;
    assert_eq!(after.status, 401, "{}", after.body);
    let gone: i64 = db
        .query_row(
            "SELECT count(*) FROM device_tokens WHERE grant_id=?1",
            [&id],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(gone, 0, "the grant's tokens are gone with it");
    let list = send(
        addr,
        "GET",
        "/api/admin/service-tokens",
        &cookie(addr, COOKIE_ADMIN),
        "",
    )
    .await;
    assert_eq!(list.json(), json!({"tokens": []}));
    for target in [
        format!("/api/admin/service-tokens/{id}"),
        "/api/admin/service-tokens/nope".to_string(),
    ] {
        let r = send(addr, "DELETE", &target, &cookie(addr, COOKIE_ADMIN), "").await;
        assert_eq!(r.status, 404, "{target}");
    }
}

#[tokio::test]
async fn issuing_checks_label_scopes_days_the_limit_and_duplicates() {
    let d = tempfile::tempdir().unwrap();
    let db = seed(d.path());
    let (addr, _stop) = start(d.path(), false).await;
    let create = |body: Value| {
        let h = cookie(addr, COOKIE_ADMIN);
        async move {
            send(
                addr,
                "POST",
                "/api/admin/service-tokens",
                &h,
                &body.to_string(),
            )
            .await
        }
    };
    let count = || -> i64 {
        db.query_row(
            "SELECT count(*) FROM device_grants WHERE substr(client_name,1,8)='service:'",
            [],
            |r| r.get(0),
        )
        .unwrap()
    };
    for bad in [
        json!({"scopes": ["chat"]}),
        json!({"label": "", "scopes": ["chat"]}),
        json!({"label": "Upper", "scopes": ["chat"]}),
        json!({"label": "under_score", "scopes": ["chat"]}),
        json!({"label": "a b", "scopes": ["chat"]}),
        json!({"label": "x".repeat(33), "scopes": ["chat"]}),
        json!({"label": 7, "scopes": ["chat"]}),
        json!({"label": "ok"}),
        json!({"label": "ok", "scopes": []}),
        json!({"label": "ok", "scopes": "chat"}),
        json!({"label": "ok", "scopes": ["bogus"]}),
        json!({"label": "ok", "scopes": ["chat", "admin"]}),
        json!({"label": "ok", "scopes": ["chat", 5]}),
        json!({"label": "ok", "scopes": ["Chat"]}),
        json!({"label": "ok", "scopes": ["chat"], "days": 0}),
        json!({"label": "ok", "scopes": ["chat"], "days": -3}),
        json!({"label": "ok", "scopes": ["chat"], "days": "ten"}),
    ] {
        let r = create(bad.clone()).await;
        assert_eq!(r.status, 400, "{bad}: {}", r.body);
    }
    assert_eq!(count(), 0, "a refused request makes nothing");

    let days = |v: &Value| (v["expiresAt"].as_i64().unwrap() - now()) as f64 / DAY as f64;
    let r = create(json!({"label": "short", "scopes": ["chat"], "days": 5})).await;
    assert!((days(&r.json()) - 5.0).abs() < 0.01);
    let r = create(json!({"label": "frac", "scopes": ["chat"], "days": 2.7})).await;
    assert!((days(&r.json()) - 2.0).abs() < 0.01, "whole days");
    let r = create(json!({"label": "long", "scopes": ["chat"], "days": 1000})).await;
    assert!((days(&r.json()) - 90.0).abs() < 0.01, "at most 90 days");
    // Scopes are sorted and deduped; the reserved one is accepted.
    let r = create(json!({"label": "gw", "scopes": ["inference", "chat", "chat", "agent"]})).await;
    assert_eq!(
        (r.status, r.json()["scopes"].clone()),
        (201, json!(["agent", "chat", "inference"]))
    );
    // A label is used once; six tokens at most.
    assert_eq!(
        create(json!({"label": "gw", "scopes": ["agent"]}))
            .await
            .status,
        409
    );
    let r = create(json!({"label": "fifth", "scopes": ["chat"]})).await;
    assert_eq!(r.status, 201);
    assert_eq!(count(), 5);
    let sixth = create(json!({"label": "sixth", "scopes": ["chat"]})).await;
    assert_eq!(sixth.status, 201, "{}", sixth.body);
    assert_eq!(count(), 6);
    let seventh = create(json!({"label": "seventh", "scopes": ["chat"]})).await;
    assert_eq!(seventh.status, 409, "{}", seventh.body);
    assert_eq!(
        seventh.json()["error"],
        "at most 6 service tokens: revoke one first"
    );
    assert_eq!(count(), 6);
    let id = sixth.json()["id"].as_str().unwrap().to_string();
    let del = send(
        addr,
        "DELETE",
        &format!("/api/admin/service-tokens/{id}"),
        &cookie(addr, COOKIE_ADMIN),
        "",
    )
    .await;
    assert_eq!(del.status, 200);
    assert_eq!(
        create(json!({"label": "seventh", "scopes": ["chat"]}))
            .await
            .status,
        201
    );
    assert_eq!(count(), 6);
}

#[tokio::test]
async fn only_an_administrators_browser_session_manages_tokens() {
    assert!(server_auth::identity::BROWSER_ONLY.contains(&"/api/admin"));
    for m in ["GET", "POST", "PATCH", "DELETE"] {
        assert!(server_auth::identity::browser_only_path(
            "/api/admin/service-tokens",
            m
        ));
        assert!(server_auth::identity::browser_only_path(
            "/api/admin/service-tokens/x",
            m
        ));
    }
    let d = tempfile::tempdir().unwrap();
    let db = seed(d.path());
    let (addr, _stop) = start(d.path(), true).await;
    let token = token_of(&issue(addr, "n8n", &["chat", "agent", "brain_read", "inference"]).await);
    let held = || -> i64 {
        db.query_row(
            "SELECT count(*) FROM device_grants WHERE substr(client_name,1,8)='service:'",
            [],
            |r| r.get(0),
        )
        .unwrap()
    };
    assert_eq!(held(), 1);
    let body = json!({"label": "more", "scopes": ["chat"]}).to_string();
    let id: String = db
        .query_row(
            "SELECT id FROM device_grants WHERE substr(client_name,1,8)='service:'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let del = format!("/api/admin/service-tokens/{id}");
    for (method, target, b) in [
        ("POST", "/api/admin/service-tokens", body.as_str()),
        ("GET", "/api/admin/service-tokens", ""),
        ("PATCH", del.as_str(), r#"{"days":"never"}"#),
        ("DELETE", del.as_str(), ""),
    ] {
        // A member's session: not an administrator.
        let r = send(addr, method, target, &cookie(addr, COOKIE_MEMBER), b).await;
        assert_eq!(r.status, 403, "member {method} {target}");
        assert!(r.body.contains("administrator required"), "{}", r.body);
        // No credential at all.
        assert_eq!(send(addr, method, target, &[], b).await.status, 401);
        // The administrator's own ordinary device token (the switch is on): browser session only.
        let r = status(addr, method, target, DEVICE, b).await;
        assert_eq!(r.status, 403, "device {method} {target}");
        assert!(r.body.contains("browser_session_required"), "{}", r.body);
        // A service token, even one holding every scope.
        let r = status(addr, method, target, &token, b).await;
        assert!(
            is_forbidden(&r),
            "service {method} {target}: {} {}",
            r.status,
            r.body
        );
    }
    // A write without the CSRF token is refused like any admin write.
    let mut no_csrf = cookie(addr, COOKIE_ADMIN);
    no_csrf.retain(|h| !h.starts_with("X-CSRF-Token"));
    let r = send(addr, "POST", "/api/admin/service-tokens", &no_csrf, &body).await;
    assert_eq!(r.status, 403);
    let r = send(addr, "PATCH", &del, &no_csrf, r#"{"days":"never"}"#).await;
    assert_eq!((r.status, r.body.contains("CSRF")), (403, true));
    // Nor one from another site.
    let mut foreign = cookie(addr, COOKIE_ADMIN);
    foreign.retain(|h| !h.starts_with("Origin"));
    foreign.push("Origin: https://elsewhere.example".into());
    let r = send(addr, "PATCH", &del, &foreign, r#"{"days":"never"}"#).await;
    assert_eq!(r.status, 403);
    assert_eq!(held(), 1, "nothing was made or removed");
    let ends: i64 = db
        .query_row(
            "SELECT expires_at FROM device_grants WHERE id=?1",
            [&id],
            |r| r.get(0),
        )
        .unwrap();
    assert!(ends < now() + 91 * DAY, "and nothing lost its end");
    // The administrator's session still manages them.
    assert_eq!(
        send(
            addr,
            "GET",
            "/api/admin/service-tokens",
            &cookie(addr, COOKIE_ADMIN),
            ""
        )
        .await
        .status,
        200
    );
}

/// Every denied route answers the identical 403, for a token holding every scope and for a bad one.
#[tokio::test]
async fn everything_outside_the_scopes_is_the_same_403_whatever_the_token() {
    let d = tempfile::tempdir().unwrap();
    seed(d.path());
    let (addr, _stop) = start(d.path(), false).await;
    let all = token_of(&issue(addr, "all", &["chat", "agent", "brain_read", "inference"]).await);
    let chat_only = token_of(&issue(addr, "chatty", &["chat"]).await);
    let denied: &[(&str, &str)] = &[
        ("POST", "/api/admin/service-tokens"),
        ("GET", "/api/admin/service-tokens"),
        (
            "PATCH",
            "/api/admin/service-tokens/0123456789abcdef0123456789abcdef",
        ),
        (
            "DELETE",
            "/api/admin/service-tokens/0123456789abcdef0123456789abcdef",
        ),
        ("GET", "/api/admin/users"),
        ("GET", "/api/admin/agents"),
        ("GET", "/api/diary"),
        ("GET", "/api/diary/today"),
        ("POST", "/api/diary/local-exchange"),
        ("GET", "/api/auth/devices"),
        ("GET", "/api/auth/session"),
        ("GET", "/api/profile"),
        ("GET", "/api/projects"),
        ("GET", "/api/settings"),
        ("GET", "/api/models"),
        ("GET", "/api/mcp-keys"),
        ("GET", "/api/providers"),
        ("GET", "/api/x"),
        ("GET", "/api/agents/runs"),
        ("GET", "/api/agents/feed"),
        (
            "POST",
            "/api/agents/runs/0123456789abcdef0123456789abcdef/cancel",
        ),
        ("GET", "/api/brain/status"),
        ("GET", "/api/brain/pages"),
        ("GET", "/api/brain/pages/"),
        ("GET", "/api/brain/pages/../admin"),
        ("GET", "/api/brain/pages/%2e%2e/admin"),
        ("GET", "/api/brain/pages/a%2fb"),
        ("GET", "/api/chat"),
        ("PUT", "/api/chat"),
        ("POST", "/api/chat/"),
        ("POST", "/api/chat/../admin"),
        ("POST", "/api/chat%2f..%2fadmin"),
        ("POST", "/api/chat/stop"),
        ("POST", "//api/admin"),
        ("POST", "//api/chat"),
        ("GET", "//api/admin"),
        ("HEAD", "/api/brain/pages/x"),
        ("POST", "/api/brain/pages/x"),
        ("DELETE", "/api/brain/pages/x"),
        ("GET", "/v1/chat/completions"),
        ("POST", "/v1/chat/completions"),
        ("GET", "/v1/models"),
        ("POST", "/v1/embeddings"),
        ("GET", "/app/n8n/"),
        ("GET", "/"),
        ("GET", "/api"),
    ];
    for token in [
        all.as_str(),
        chat_only.as_str(),
        "nvs_not-a-real-token",
        "nvs_",
    ] {
        for (method, target) in denied {
            let r = status(addr, method, target, token, "{}").await;
            if *method == "HEAD" {
                assert_eq!(r.status, 403, "{method} {target}");
            } else {
                assert!(
                    is_forbidden(&r),
                    "{method} {target}: {} {}",
                    r.status,
                    r.body
                );
            }
        }
    }
}

#[tokio::test]
async fn a_token_reaches_exactly_the_routes_its_scopes_name() {
    let d = tempfile::tempdir().unwrap();
    seed(d.path());
    // The agents feed is on and the account is allowed for agents: the agent run is really answered (202).
    let (addr, _stop) = start_with(d.path(), false, &[("NOEVIA_AGENTS_FEED", "1")]).await;
    allow_agents(addr).await;
    // (scope, method, target, body, the status a let-in request is answered with): a chat turn reaches the relay
    // (dead here: its 502), an agent run is accepted (202), a brain page with no page of that name is the handler's 404.
    // None of these is a 401 or a 403, and the three differ from each other, so none passes by accident.
    let routes = [
        ("chat", "POST", "/api/chat", "{", &[502][..]),
        // 409: one run at a time, so every run after the first is "busy": also the agents handler's own answer.
        (
            "agent",
            "POST",
            "/api/agents/runs",
            r#"{"kind":"brief"}"#,
            &[202, 409][..],
        ),
        (
            "brain_read",
            "GET",
            "/api/brain/pages/Garden",
            "",
            &[404][..],
        ),
        (
            "brain_read",
            "GET",
            "/api/brain/pages/Plants/Tomato%20beds",
            "",
            &[404][..],
        ),
    ];
    let mut tokens = Vec::new();
    for scope in ["chat", "agent", "brain_read", "inference"] {
        tokens.push((
            scope,
            token_of(&issue(addr, &format!("only-{}", scope.replace('_', "-")), &[scope]).await),
        ));
    }
    let all = token_of(&issue(addr, "everything", &["chat", "agent", "brain_read"]).await);
    for (scope, method, target, body, expected) in routes {
        for (held, token) in &tokens {
            let r = status(addr, method, target, token, body).await;
            if *held == scope {
                assert!(
                    expected.contains(&r.status),
                    "{held} {method} {target}: {} {}",
                    r.status,
                    r.body
                );
            } else {
                assert!(
                    is_forbidden(&r),
                    "{held} {method} {target}: {} {}",
                    r.status,
                    r.body
                );
            }
        }
        let r = status(addr, method, target, &all, body).await;
        assert!(
            expected.contains(&r.status),
            "all {method} {target}: {} {}",
            r.status,
            r.body
        );
    }
    // The brain handler answered its page (the let-in chat turn went on to the relay, dead here).
    let page = status(addr, "GET", "/api/brain/pages/Garden", &all, "").await;
    assert_eq!(page.status, 404, "{}", page.body);
    // The reserved inference scope grants nothing on any /v1/* route.
    let inference = &tokens[3].1;
    for (method, target) in [
        ("POST", "/v1/chat/completions"),
        ("GET", "/v1/models"),
        ("POST", "/v1/embeddings"),
    ] {
        let r = status(addr, method, target, inference, "{}").await;
        assert!(
            is_forbidden(&r),
            "{method} {target}: {} {}",
            r.status,
            r.body
        );
    }
}

#[tokio::test]
async fn a_service_chat_never_asks_for_the_diary() {
    let d = tempfile::tempdir().unwrap();
    let db = seed(d.path());
    db.execute(
        "INSERT INTO user_features(user_id,diary_enabled,updated_at) VALUES(?1,1,1)",
        [ADMIN],
    )
    .unwrap();
    let (addr, _stop) = start(d.path(), false).await;
    let token = token_of(&issue(addr, "n8n", &["chat", "agent", "brain_read"]).await);
    for body in [
        json!({"mode": "chat", "spaceId": "diary", "message": "hi"}),
        json!({"mode": "chat", "spaceId": "Diary", "message": "hi"}),
        json!({"mode": "chat", "spaceId": "diary-journal", "message": "hi"}),
        json!({"mode": "chat", "spaceId": "\u{64}iary", "message": "hi"}),
        json!({"mode": "chat", "projectId": "cowork-diary-extras", "message": "hi"}),
        json!({"mode": "chat", "message": "hi", "diaryJournal": {"id": "x"}}),
        json!({"mode": "chat", "message": "hi", "turnToolboxes": ["diary"]}),
        json!({"mode": "chat", "message": "hi", "turnToolboxes": ["web", "Diary"]}),
        json!({"mode": "cowork", "projectId": "p", "message": "hi"}),
    ] {
        let r = status(addr, "POST", "/api/chat", &token, &body.to_string()).await;
        assert!(is_forbidden(&r), "{body}: {} {}", r.status, r.body);
    }
    // An ordinary space, and a message that merely says "diary", are let in (the edge answers 400 for
    // the body it cannot read; a readable one goes on to a turn, which has no engine here).
    for body in [
        json!({"mode": "chat", "spaceId": "chat", "message": "write a diary entry about my day"}),
        json!({"mode": "chat", "message": "hi", "diaryJournal": null}),
    ] {
        let r = tokio::time::timeout(
            Duration::from_secs(60),
            status(addr, "POST", "/api/chat", &token, &body.to_string()),
        )
        .await
        .unwrap();
        assert!(passed(&r), "{body}: {} {}", r.status, r.body);
    }
}

#[tokio::test]
async fn an_expired_unknown_or_revoked_token_is_401_and_a_use_moves_last_used() {
    let d = tempfile::tempdir().unwrap();
    let db = seed(d.path());
    let (addr, _stop) = start(d.path(), false).await;
    let v = issue(addr, "n8n", &["brain_read"]).await;
    let (token, id) = (token_of(&v), v["id"].as_str().unwrap().to_string());
    let page = "/api/brain/pages/Garden";
    // last_used_at moves (at most once a minute).
    let used = || -> i64 {
        db.query_row(
            "SELECT last_used_at FROM device_grants WHERE id=?1",
            [&id],
            |r| r.get(0),
        )
        .unwrap()
    };
    db.execute(
        "UPDATE device_grants SET last_used_at=?1 WHERE id=?2",
        (now() - 600_000, &id),
    )
    .unwrap();
    assert!(passed(&status(addr, "GET", page, &token, "").await));
    assert!(now() - used() < 60_000, "touched by the call");
    // Unknown and malformed tokens.
    for bad in ["nvs_unknown", "nvs_", "nva_unknown", "garbage"] {
        let r = status(addr, "GET", page, bad, "").await;
        assert_eq!(r.status, 401, "{bad}");
        assert!(!r.body.contains(bad) || bad == "nvs_");
    }
    // A session cookie beside the token is ambiguous: nobody.
    let mut both = bearer(&token);
    both.push(format!("Cookie: {COOKIE_ADMIN}"));
    assert_eq!(send(addr, "GET", page, &both, "").await.status, 401);
    // Expired.
    db.execute(
        "UPDATE device_grants SET expires_at=?1 WHERE id=?2",
        (now() - 1, &id),
    )
    .unwrap();
    assert_eq!(status(addr, "GET", page, &token, "").await.status, 401);
    db.execute(
        "UPDATE device_grants SET expires_at=?1 WHERE id=?2",
        (now() + DAY, &id),
    )
    .unwrap();
    db.execute(
        "UPDATE device_tokens SET expires_at=?1 WHERE grant_id=?2",
        (now() - 1, &id),
    )
    .unwrap();
    assert_eq!(status(addr, "GET", page, &token, "").await.status, 401);
    db.execute(
        "UPDATE device_tokens SET expires_at=?1 WHERE grant_id=?2",
        (now() + DAY, &id),
    )
    .unwrap();
    assert!(passed(&status(addr, "GET", page, &token, "").await));
    // A disabled account's token stops working with it.
    db.execute(
        "UPDATE users SET disabled_at=?1 WHERE id=?2",
        (now(), ADMIN),
    )
    .unwrap();
    assert_eq!(status(addr, "GET", page, &token, "").await.status, 401);
}

/// The ordinary session and device paths answer as they did, and the service token does not need the switch.
#[tokio::test]
async fn sessions_and_ordinary_device_tokens_are_unchanged_and_the_switch_does_not_gate_service_tokens(
) {
    for switch_on in [false, true] {
        let d = tempfile::tempdir().unwrap();
        seed(d.path());
        let (addr, _stop) = start(d.path(), switch_on).await;
        let token = token_of(&issue(addr, "n8n", &["brain_read", "chat", "agent"]).await);
        // Cookie sessions reach what they reach.
        let me = send(
            addr,
            "GET",
            "/api/auth/session",
            &cookie(addr, COOKIE_ADMIN),
            "",
        )
        .await;
        assert_eq!(me.status, 200, "{}", me.body);
        let users = send(
            addr,
            "GET",
            "/api/admin/users",
            &cookie(addr, COOKIE_ADMIN),
            "",
        )
        .await;
        assert_eq!(users.status, 200);
        assert_eq!(
            send(
                addr,
                "GET",
                "/api/admin/users",
                &cookie(addr, COOKIE_MEMBER),
                ""
            )
            .await
            .status,
            403
        );
        assert_eq!(
            send(addr, "GET", "/api/auth/session", &[], "").await.status,
            401
        );
        // The ordinary device token: honoured only with the switch on, as before; never a service token.
        let dev = status(addr, "GET", "/api/auth/session", DEVICE, "").await;
        if switch_on {
            assert_eq!(dev.status, 200, "{}", dev.body);
            let users = status(addr, "GET", "/api/admin/users", DEVICE, "").await;
            assert!(
                users.body.contains("browser_session_required"),
                "{}",
                users.body
            );
            // It reaches routes a service token never would.
            let projects = status(addr, "GET", "/api/projects", DEVICE, "").await;
            assert!(passed(&projects), "{} {}", projects.status, projects.body);
        } else {
            assert_eq!(dev.status, 401, "{}", dev.body);
        }
        // The service token works either way, on its routes only.
        assert!(passed(
            &status(addr, "GET", "/api/brain/pages/Garden", &token, "").await
        ));
        assert!(is_forbidden(
            &status(addr, "GET", "/api/auth/session", &token, "").await
        ));
        assert!(is_forbidden(
            &status(addr, "GET", "/api/projects", &token, "").await
        ));
    }
}

/// The token is in the 201 body once and nowhere in what the server logs (stdout, stderr).
#[test]
fn the_token_never_reaches_the_logs() {
    use std::io::Read;
    use std::process::{Command, Stdio};
    let d = tempfile::tempdir().unwrap();
    seed(d.path());
    let port = {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        l.local_addr().unwrap().port()
    };
    let mut child = Command::new(env!("CARGO_BIN_EXE_noevia-server"))
        .env_clear()
        .env("UI_HOST", "127.0.0.1")
        .env("UI_PORT", port.to_string())
        .env("UI_DATA_DIR", d.path())
        .env("NOEVIA_WEB_DIST", d.path().join("dist"))
        .env("NOEVIA_LEGACY_UPSTREAM", "http://127.0.0.1:9")
        .env("PUBLIC_ORIGIN", format!("http://127.0.0.1:{port}"))
        .env("TRUST_PROXY", "true")
        .env("RUST_LOG", "trace")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("start the front");
    let addr: SocketAddr = format!("127.0.0.1:{port}").parse().unwrap();
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let outcome = rt.block_on(async {
        for _ in 0..200 {
            if TcpStream::connect(addr).await.is_ok() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        let v = issue(addr, "n8n", &["chat", "agent", "brain_read"]).await;
        let token = token_of(&v);
        // Use it, wrongly and rightly, and list and revoke it: every path that could log it.
        let _ = status(addr, "GET", "/api/brain/pages/Garden", &token, "").await;
        let _ = status(addr, "GET", "/api/admin/users", &token, "").await;
        let _ = status(addr, "POST", "/api/chat", &token, r#"{"spaceId":"diary"}"#).await;
        let _ = send(
            addr,
            "GET",
            "/api/admin/service-tokens",
            &cookie(addr, COOKIE_ADMIN),
            "",
        )
        .await;
        let id = v["id"].as_str().unwrap().to_string();
        let _ = send(
            addr,
            "DELETE",
            &format!("/api/admin/service-tokens/{id}"),
            &cookie(addr, COOKIE_ADMIN),
            "",
        )
        .await;
        let _ = status(addr, "GET", "/api/brain/pages/Garden", &token, "").await;
        token
    });
    let _ = child.kill();
    let _ = child.wait();
    let mut logs = String::new();
    child
        .stdout
        .take()
        .unwrap()
        .read_to_string(&mut logs)
        .unwrap();
    child
        .stderr
        .take()
        .unwrap()
        .read_to_string(&mut logs)
        .unwrap();
    assert!(
        !logs.is_empty(),
        "the front logged its start, so the capture is real"
    );
    assert!(!logs.contains(&outcome), "the token is in the logs");
    assert!(!logs.contains("nvs_"), "no service token text in the logs");
    assert!(!logs.contains("Bearer"), "no bearer value in the logs");
}

/// The administrator allows the agents feed for the administrator's own account.
async fn allow_agents(addr: SocketAddr) {
    let r = send(
        addr,
        "PUT",
        "/api/admin/agents",
        &cookie(addr, COOKIE_ADMIN),
        &json!({"enabled": true, "allowedUsers": [ADMIN]}).to_string(),
    )
    .await;
    assert_eq!(r.status, 200, "{}", r.body);
}

#[tokio::test]
async fn an_agent_run_without_the_agents_feed_is_a_plain_501_never_a_silent_401() {
    let d = tempfile::tempdir().unwrap();
    seed(d.path());
    // The feed is off (as in production today): Node has no such route, so the front says so itself.
    let (addr, _stop) = start(d.path(), false).await;
    let agent = token_of(&issue(addr, "agents", &["agent"]).await);
    let chat_only = token_of(&issue(addr, "chatty", &["chat"]).await);
    let r = status(
        addr,
        "POST",
        "/api/agents/runs",
        &agent,
        r#"{"kind":"brief"}"#,
    )
    .await;
    assert_eq!(r.status, 501, "{}", r.body);
    assert_eq!(
        r.body,
        r#"{"error":"agent runs are not enabled on this server"}"#
    );
    // A token without the scope is still the same 403. A bad token is not the front's to answer on this route: it goes on
    // to Node, which refuses it 401 (here Node is dead, so 502). The 501 is for a live token that holds `agent`.
    let r = status(addr, "POST", "/api/agents/runs", &chat_only, "{}").await;
    assert!(is_forbidden(&r), "{} {}", r.status, r.body);
    let r = status(
        addr,
        "POST",
        "/api/agents/runs",
        "nvs_not-a-real-token",
        "{}",
    )
    .await;
    assert_eq!(r.status, 502, "{}", r.body);
}

/// Grants and tokens the way a native client's device flow makes them: an access token and a refresh token.
fn device_flow_grant(db: &Connection, id: &str, name: &str, last_used: i64) {
    let n = now();
    db.execute(
        "INSERT INTO device_grants VALUES(?1,?2,?3,?4,?5,?6,'ip','ua')",
        (id, ADMIN, name, n, last_used, n + DAY),
    )
    .unwrap();
    for kind in ["access", "refresh"] {
        db.execute(
            "INSERT INTO device_tokens VALUES(?1,?2,?3,?4,?5,NULL,NULL)",
            (hex(&format!("{id}-{kind}")), id, kind, n, n + DAY),
        )
        .unwrap();
    }
}

#[tokio::test]
async fn a_device_flow_grant_named_service_is_no_service_token_to_the_limit_the_label_check_and_the_list(
) {
    let d = tempfile::tempdir().unwrap();
    let db = seed(d.path());
    // Seven native sign-ins that named themselves like service tokens (one with the label we will ask for), idle for ages.
    for i in 0..6 {
        device_flow_grant(
            &db,
            &format!("fake{i}"),
            &format!("service:fake{i}:chat"),
            1,
        );
    }
    device_flow_grant(&db, "samelabel", "service:n8n:chat", 1);
    let (addr, _stop) = start(d.path(), false).await;
    // They do not count toward the 6-token cap or the label check: a real token is still issued.
    let v = issue(addr, "n8n", &["chat", "agent", "brain_read"]).await;
    let real = v["id"].as_str().unwrap().to_string();
    // They are not listed as service tokens.
    let list = send(
        addr,
        "GET",
        "/api/admin/service-tokens",
        &cookie(addr, COOKIE_ADMIN),
        "",
    )
    .await
    .json();
    let ids: Vec<&str> = list["tokens"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, vec![real.as_str()], "{list}");
}

#[tokio::test]
async fn owner_class_gateway_token_is_admin_only_revocable_and_audited() {
    let d = tempfile::tempdir().unwrap();
    let db = seed(d.path());
    let (addr, _stop) = start(d.path(), true).await;

    // 1. Orphan inference:owner (without inference or inference:local) is rejected with 400.
    let orphan = send(
        addr,
        "POST",
        "/api/admin/service-tokens",
        &cookie(addr, COOKIE_ADMIN),
        &json!({"label": "bad-owner", "scopes": ["inference:owner"]}).to_string(),
    )
    .await;
    assert_eq!(orphan.status, 400, "{}", orphan.body);

    // 2. Member, device token, unauthenticated, and missing-CSRF cannot mint an owner-class token.
    let body = json!({"label": "hermes-owner", "scopes": ["inference:local", "inference:owner"]})
        .to_string();
    assert_eq!(
        send(
            addr,
            "POST",
            "/api/admin/service-tokens",
            &cookie(addr, COOKIE_MEMBER),
            &body,
        )
        .await
        .status,
        403
    );
    assert_eq!(
        status(addr, "POST", "/api/admin/service-tokens", DEVICE, &body)
            .await
            .status,
        403
    );
    assert_eq!(
        send(addr, "POST", "/api/admin/service-tokens", &[], &body)
            .await
            .status,
        401
    );
    let mut no_csrf = cookie(addr, COOKIE_ADMIN);
    no_csrf.retain(|h| !h.starts_with("X-CSRF-Token"));
    assert_eq!(
        send(addr, "POST", "/api/admin/service-tokens", &no_csrf, &body)
            .await
            .status,
        403
    );

    // 3. Admin mints an owner-class gateway token: shown once, stored as digest, audited.
    let v = issue(
        addr,
        "hermes-owner",
        &["inference:local", "inference:owner"],
    )
    .await;
    let token = token_of(&v);
    let id = v["id"].as_str().unwrap().to_string();
    assert_eq!(v["scopes"], json!(["inference:local", "inference:owner"]));
    let list = send(
        addr,
        "GET",
        "/api/admin/service-tokens",
        &cookie(addr, COOKIE_ADMIN),
        "",
    )
    .await;
    assert_eq!(list.status, 200);
    assert!(!list.body.contains(&token) && !list.body.contains("nvs_"));
    assert_eq!(
        list.json()["tokens"][0]["scopes"],
        json!(["inference:local", "inference:owner"])
    );

    // 4. An owner-class gateway token still cannot reach generic /api/* or /api/admin/* routes.
    for (m, p) in [
        ("GET", "/api/admin/service-tokens"),
        ("POST", "/api/admin/service-tokens"),
        ("GET", "/api/diary/today"),
        ("POST", "/api/chat"),
    ] {
        let r = status(addr, m, p, &token, "{}").await;
        assert!(is_forbidden(&r), "{m} {p}: {} {}", r.status, r.body);
    }

    // 5. Revoke and verify both create and revoke audit rows record ownerClass=true and no secret.
    let del = send(
        addr,
        "DELETE",
        &format!("/api/admin/service-tokens/{id}"),
        &cookie(addr, COOKIE_ADMIN),
        "",
    )
    .await;
    assert_eq!(del.status, 200, "{}", del.body);
    let audit: Vec<(String, String)> = db
        .prepare("SELECT action, detail FROM audit_events ORDER BY id ASC")
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    let create_detail: Value = audit
        .iter()
        .find(|(a, _)| a == "service_token.create")
        .map(|(_, d)| serde_json::from_str(d).unwrap())
        .expect("service_token.create audit row");
    assert_eq!(create_detail["ownerClass"], json!(true));
    assert_eq!(
        create_detail["scopes"],
        json!(["inference:local", "inference:owner"])
    );
    let revoke_detail: Value = audit
        .iter()
        .find(|(a, _)| a == "service_token.revoke")
        .map(|(_, d)| serde_json::from_str(d).unwrap())
        .expect("service_token.revoke audit row");
    assert_eq!(revoke_detail["ownerClass"], json!(true));
    assert_eq!(
        revoke_detail["scopes"],
        json!(["inference:local", "inference:owner"])
    );
    assert!(
        audit
            .iter()
            .all(|(_, d)| !d.contains("nvs_") && !d.contains(&token)),
        "{audit:?}"
    );
}

#[tokio::test]
async fn get_service_tokens_lists_scopes_and_owner_class_without_leaking_secrets() {
    let d = tempfile::tempdir().unwrap();
    let _db = seed(d.path());
    let (addr, _stop) = start(d.path(), true).await;

    let ordinary = issue(addr, "qa-ordinary", &["inference:local", "chat"]).await;
    let owner = issue(addr, "qa-owner", &["inference:local", "inference:owner"]).await;
    let ord_tok = token_of(&ordinary);
    let own_tok = token_of(&owner);
    assert_eq!(ordinary["ownerClass"], json!(false));
    assert_eq!(owner["ownerClass"], json!(true));

    let list = send(
        addr,
        "GET",
        "/api/admin/service-tokens",
        &cookie(addr, COOKIE_ADMIN),
        "",
    )
    .await;
    assert_eq!(list.status, 200, "{}", list.body);
    assert!(!list.body.contains(&ord_tok));
    assert!(!list.body.contains(&own_tok));
    assert!(!list.body.contains("nvs_"));

    let tokens = list.json()["tokens"].as_array().cloned().unwrap();
    assert_eq!(tokens.len(), 2);

    let by_label = |label: &str| {
        tokens
            .iter()
            .find(|t| t["label"] == label)
            .cloned()
            .unwrap_or_else(|| panic!("missing token {label}: {tokens:?}"))
    };
    let t_ord = by_label("qa-ordinary");
    assert_eq!(t_ord["scopes"], json!(["chat", "inference:local"]));
    assert_eq!(t_ord["ownerClass"], json!(false));
    assert!(t_ord.get("token").is_none());

    let t_own = by_label("qa-owner");
    assert_eq!(
        t_own["scopes"],
        json!(["inference:local", "inference:owner"])
    );
    assert_eq!(t_own["ownerClass"], json!(true));
    assert!(t_own.get("token").is_none());
}

/// A key in use keeps working when it stops ending, and one without an end is refused the moment it is revoked.
#[tokio::test]
async fn a_token_in_use_loses_its_end_and_is_still_revoked_at_once() {
    let d = tempfile::tempdir().unwrap();
    let db = seed(d.path());
    let (addr, _stop) = start(d.path(), false).await;
    let v = issue(addr, "garden", &["brain_read"]).await;
    let (token, id) = (token_of(&v), v["id"].as_str().unwrap().to_string());
    let page = "/api/brain/pages/Garden";
    let target = format!("/api/admin/service-tokens/{id}");
    let admin = cookie(addr, COOKIE_ADMIN);
    assert!(passed(&status(addr, "GET", page, &token, "").await));

    let r = send(addr, "PATCH", &target, &admin, r#"{"days":"never"}"#).await;
    assert_eq!(
        (r.status, r.json()),
        (200, json!({"id": id, "expiresAt": null, "never": true}))
    );
    assert!(!r.body.contains("nvs_"));
    let list = send(addr, "GET", "/api/admin/service-tokens", &admin, "").await;
    assert_eq!(list.json()["tokens"][0]["never"], json!(true));
    assert_eq!(list.json()["tokens"][0]["scopes"], json!(["brain_read"]));
    assert!(
        passed(&status(addr, "GET", page, &token, "").await),
        "the same token still works"
    );

    let r = send(addr, "PATCH", &target, &admin, r#"{"days":2}"#).await;
    assert!((r.json()["expiresAt"].as_i64().unwrap() - now() - 2 * DAY).abs() < 60_000);
    assert!(passed(&status(addr, "GET", page, &token, "").await));
    assert_eq!(
        send(addr, "PATCH", &target, &admin, r#"{"days":"never"}"#)
            .await
            .status,
        200
    );

    assert_eq!(send(addr, "DELETE", &target, &admin, "").await.status, 200);
    assert_eq!(status(addr, "GET", page, &token, "").await.status, 401);
    assert_eq!(
        send(addr, "PATCH", &target, &admin, r#"{"days":"never"}"#)
            .await
            .status,
        404
    );
    assert_eq!(status(addr, "GET", page, &token, "").await.status, 401);

    // One that has ended: the switch does not wake it.
    let v = issue(addr, "ended", &["brain_read"]).await;
    let (token, id) = (token_of(&v), v["id"].as_str().unwrap().to_string());
    for sql in [
        "UPDATE device_grants SET expires_at=?1 WHERE id=?2",
        "UPDATE device_tokens SET expires_at=?1 WHERE grant_id=?2",
    ] {
        db.execute(sql, (now() - 1000, &id)).unwrap();
    }
    let target = format!("/api/admin/service-tokens/{id}");
    assert_eq!(
        send(addr, "PATCH", &target, &admin, r#"{"days":"never"}"#)
            .await
            .status,
        409
    );
    assert_eq!(status(addr, "GET", page, &token, "").await.status, 401);
}

#[tokio::test]
async fn never_expire_service_token_lifecycle() {
    const LEGACY_TOKEN: &str = "synthetic-legacy-token-never-expire-0123456789";
    let d = tempfile::tempdir().unwrap();
    let db = seed(d.path());
    let (addr, _stop) = start_with_context(
        d.path(),
        true,
        &[
            ("UI_AUTH_TOKEN", LEGACY_TOKEN),
            ("LEGACY_AUTH_COMPAT", "true"),
        ],
        true,
    )
    .await;

    // Non-admin member cannot mint a never-expire token (403).
    let member_res = send(
        addr,
        "POST",
        "/api/admin/service-tokens",
        &cookie(addr, COOKIE_MEMBER),
        &json!({"label": "member-never", "scopes": ["chat"], "days": "never"}).to_string(),
    )
    .await;
    assert_eq!(member_res.status, 403, "{}", member_res.body);

    // Non-browser device token cannot mint a never-expire token (403).
    let dev_res = status(
        addr,
        "POST",
        "/api/admin/service-tokens",
        DEVICE,
        &json!({"label": "dev-never", "scopes": ["chat"], "days": "never"}).to_string(),
    )
    .await;
    assert_eq!(dev_res.status, 403, "{}", dev_res.body);

    // Legacy shared token (Credential::Legacy) cannot mint a never-expire token (403); wrong token is 401.
    let never_body =
        json!({"label": "legacy-never", "scopes": ["chat"], "days": "never"}).to_string();
    let bad_legacy = status(
        addr,
        "POST",
        "/api/admin/service-tokens",
        "not-the-legacy-token",
        &never_body,
    )
    .await;
    assert_eq!(bad_legacy.status, 401, "{}", bad_legacy.body);
    let legacy_res = status(
        addr,
        "POST",
        "/api/admin/service-tokens",
        LEGACY_TOKEN,
        &never_body,
    )
    .await;
    assert_eq!(legacy_res.status, 403, "{}", legacy_res.body);
    assert!(!legacy_res.body.contains("nvs_"), "{}", legacy_res.body);

    // Missing CSRF, invalid CSRF, and cross-site Origin are refused on days: "never" (403).
    let mut no_csrf = cookie(addr, COOKIE_ADMIN);
    no_csrf.retain(|h| !h.starts_with("X-CSRF-Token"));
    let no_csrf_res = send(
        addr,
        "POST",
        "/api/admin/service-tokens",
        &no_csrf,
        &json!({"label": "no-csrf-never", "scopes": ["chat"], "days": "never"}).to_string(),
    )
    .await;
    assert_eq!(no_csrf_res.status, 403, "{}", no_csrf_res.body);

    let bad_csrf: Vec<String> = cookie(addr, COOKIE_ADMIN)
        .into_iter()
        .map(|h| {
            if h.starts_with("X-CSRF-Token") {
                "X-CSRF-Token: wrong".into()
            } else {
                h
            }
        })
        .collect();
    let bad_csrf_res = send(
        addr,
        "POST",
        "/api/admin/service-tokens",
        &bad_csrf,
        &json!({"label": "bad-csrf-never", "scopes": ["chat"], "days": "never"}).to_string(),
    )
    .await;
    assert_eq!(bad_csrf_res.status, 403, "{}", bad_csrf_res.body);

    let evil_origin: Vec<String> = cookie(addr, COOKIE_ADMIN)
        .into_iter()
        .map(|h| {
            if h.starts_with("Origin:") {
                "Origin: http://evil.example".into()
            } else {
                h
            }
        })
        .collect();
    let evil_origin_res = send(
        addr,
        "POST",
        "/api/admin/service-tokens",
        &evil_origin,
        &json!({"label": "evil-origin-never", "scopes": ["chat"], "days": "never"}).to_string(),
    )
    .await;
    assert_eq!(evil_origin_res.status, 403, "{}", evil_origin_res.body);

    // Non-exact strings are rejected with 400.
    for bad in ["Never", "never ", "forever", "0"] {
        let r = send(
            addr,
            "POST",
            "/api/admin/service-tokens",
            &cookie(addr, COOKIE_ADMIN),
            &json!({"label": "bad-str", "scopes": ["chat"], "days": bad}).to_string(),
        )
        .await;
        assert_eq!(r.status, 400, "{bad}: {}", r.body);
    }

    // Admin mints a never-expire token.
    let create = send(
        addr,
        "POST",
        "/api/admin/service-tokens",
        &cookie(addr, COOKIE_ADMIN),
        &json!({"label": "novie-ops", "scopes": ["brain_read", "chat"], "days": "never"})
            .to_string(),
    )
    .await;
    assert_eq!(create.status, 201, "{}", create.body);
    let created = create.json();
    let id = created["id"].as_str().unwrap().to_string();
    let token = token_of(&created);
    assert_eq!(created["expiresAt"], Value::Null);
    assert_eq!(created["never"], json!(true));
    assert_eq!(created["scopes"], json!(["brain_read", "chat"]));

    // Stored with the far-future sentinel in both device_grants and device_tokens.
    let grant_exp: i64 = db
        .query_row(
            "SELECT expires_at FROM device_grants WHERE id=?1",
            [&id],
            |r| r.get(0),
        )
        .unwrap();
    let token_exp: i64 = db
        .query_row(
            "SELECT expires_at FROM device_tokens WHERE grant_id=?1",
            [&id],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(grant_exp, server_auth::service::NEVER_EXPIRES_AT);
    assert_eq!(token_exp, server_auth::service::NEVER_EXPIRES_AT);

    // Listing marks it with expiresAt: null, never: true, shows lastUsedAt, and never leaks token.
    let list = send(
        addr,
        "GET",
        "/api/admin/service-tokens",
        &cookie(addr, COOKIE_ADMIN),
        "",
    )
    .await;
    assert_eq!(list.status, 200, "{}", list.body);
    assert!(!list.body.contains(&token) && !list.body.contains("nvs_"));
    let items = list.json()["tokens"].as_array().cloned().unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0]["id"], id);
    assert_eq!(items[0]["expiresAt"], Value::Null);
    assert_eq!(items[0]["never"], json!(true));
    assert!(items[0]["lastUsedAt"].is_i64() || items[0]["lastUsedAt"].is_u64());

    // Insert an already-expired service token and verify the list sweep removes only the expired one.
    db.execute(
        "INSERT INTO device_grants(id,user_id,client_name,created_at,last_used_at,expires_at,ip,user_agent) VALUES('aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa',?1,'service:expired-tok:chat',1,1,2,'127.0.0.1','Synthetic')",
        [ADMIN],
    )
    .unwrap();
    db.execute(
        "INSERT INTO device_tokens(token_hash,grant_id,kind,created_at,expires_at) VALUES(?1,'aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa','access',1,2)",
        [hex("nvs_expired_tok")],
    )
    .unwrap();
    let after_sweep = send(
        addr,
        "GET",
        "/api/admin/service-tokens",
        &cookie(addr, COOKIE_ADMIN),
        "",
    )
    .await;
    assert_eq!(after_sweep.status, 200, "{}", after_sweep.body);
    let swept_items = after_sweep.json()["tokens"].as_array().cloned().unwrap();
    assert_eq!(swept_items.len(), 1);
    assert_eq!(swept_items[0]["id"], id);

    // Auth path accepts the never-expire token on its scoped route, denies outside scopes.
    assert!(passed(
        &status(addr, "GET", "/api/brain/pages/Garden", &token, "").await
    ));
    assert!(is_forbidden(
        &status(addr, "GET", "/api/admin/users", &token, "").await
    ));

    // Privilege persistence denied: the never-expire nvs_ token itself cannot mint another token (403).
    let self_mint = status(
        addr,
        "POST",
        "/api/admin/service-tokens",
        &token,
        &json!({"label": "self-mint-never", "scopes": ["chat"], "days": "never"}).to_string(),
    )
    .await;
    assert_eq!(self_mint.status, 403, "{}", self_mint.body);
    assert!(!self_mint.body.contains("nvs_"), "{}", self_mint.body);

    // GET /api/auth/devices excludes real service tokens and never leaks the 8640000000000000 sentinel.
    let devices = send(
        addr,
        "GET",
        "/api/auth/devices",
        &cookie(addr, COOKIE_ADMIN),
        "",
    )
    .await;
    assert_eq!(devices.status, 200, "{}", devices.body);
    assert!(
        !devices.body.contains("8640000000000000"),
        "{}",
        devices.body
    );
    assert!(!devices.body.contains(&id), "{}", devices.body);
    assert!(devices.body.contains("qa-device-grant"), "{}", devices.body);

    // DELETE /api/auth/devices/<service-id> refuses with a pointer to /api/admin/service-tokens
    // and leaves the service token live without recording device.revoke.
    let del_via_devices = send(
        addr,
        "DELETE",
        &format!("/api/auth/devices/{id}"),
        &cookie(addr, COOKIE_ADMIN),
        "",
    )
    .await;
    assert_eq!(del_via_devices.status, 400, "{}", del_via_devices.body);
    assert!(
        del_via_devices.body.contains("/api/admin/service-tokens"),
        "{}",
        del_via_devices.body
    );
    assert!(passed(
        &status(addr, "GET", "/api/brain/pages/Garden", &token, "").await
    ));
    let device_revoke_audits: i64 = db
        .query_row(
            "SELECT count(*) FROM audit_events WHERE action='device.revoke'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(device_revoke_audits, 0);

    // Also verify workspace:hermes supports days: "never".
    let hermes_create = send(
        addr,
        "POST",
        "/api/admin/service-tokens",
        &cookie(addr, COOKIE_ADMIN),
        &json!({"label": "hermes-never", "scopes": ["workspace:hermes"], "days": "never"})
            .to_string(),
    )
    .await;
    assert_eq!(hermes_create.status, 201, "{}", hermes_create.body);
    assert_eq!(hermes_create.json()["expiresAt"], Value::Null);
    assert_eq!(hermes_create.json()["never"], json!(true));

    // Revoking takes effect immediately: next request gets 401.
    let del = send(
        addr,
        "DELETE",
        &format!("/api/admin/service-tokens/{id}"),
        &cookie(addr, COOKIE_ADMIN),
        "",
    )
    .await;
    assert_eq!((del.status, del.json()), (200, json!({"ok": true})));
    let after = status(addr, "GET", "/api/brain/pages/Garden", &token, "").await;
    assert_eq!(after.status, 401, "{}", after.body);

    // Audit records never=true and days="never" without the token secret.
    let audit: Vec<String> = db
        .prepare("SELECT detail FROM audit_events WHERE action='service_token.create'")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert!(audit.iter().any(|a| a.contains("novie-ops")
        && a.contains(r#""days":"never""#)
        && a.contains(r#""never":true"#)));
    assert!(audit
        .iter()
        .all(|a| !a.contains(&token) && !a.contains("nvs_")));
}
