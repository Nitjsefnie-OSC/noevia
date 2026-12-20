//! Integration tests for #3503 Part 2:
//! - Generic provider auth flow routes (`/api/providers/{kind}/auth/{start,poll,cancel,callback}`)
//! - OpenRouter OAuth PKCE start/poll/cancel/callback, CSRF/state checks, cross-user isolation,
//!   SSRF / DNS-spoofing refusal on `openrouter.ai`
//! - `chatgpt-oauth` delegation preserving existing `/api/providers/chatgpt/*` routes
//! - Unsupported/consumer-login refusal (`anthropic`, `google`, `openai`, `openai-compatible`,
//!   `claude-cli`, `codex-cli`, `gemini-cli`, unknown)
//! - Account identity (`account: { label, org? }`) listing, redaction, and stale clearing on PUT
//! - OpenRouter `POST /api/providers/test` canonical-URL and DNS-spoofing enforcement
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    dead_code
)]

use noevia_server::{
    config::Config,
    provider_routes,
    serve::{serve, Limits},
    App,
};
use server_store::rusqlite::Connection;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

const A: &str = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
const B: &str = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb";
const ADMIN: &str = "cowork_session=admin-token; cowork_csrf=csrf";
const MEMBER: &str = "cowork_session=member-token; cowork_csrf=csrf";
const KEY: [u8; 32] = [7; 32];

fn hex(s: &str) -> String {
    Sha256::digest(s.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn seal(plain: &str, n: u8) -> String {
    secret_envelope::seal(&KEY, &[n; 12], plain.as_bytes(), None).unwrap()
}

fn seed(dir: &std::path::Path) -> Connection {
    std::fs::write(dir.join("secrets.key"), KEY).unwrap();
    let db = Connection::open(dir.join("cowork.db")).unwrap();
    db.execute_batch(include_str!(
        "../../../crates/server-store/tests/fixtures/node-schema.sql"
    ))
    .unwrap();
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS chatgpt_oauth_tokens(user_id TEXT PRIMARY KEY, data_enc TEXT NOT NULL,
    state TEXT NOT NULL DEFAULT 'connected', updated_at INTEGER NOT NULL)",
    )
    .unwrap();
    let now = noevia_server::identity::now_ms();
    for (uid, role, t) in [(A, "admin", "admin-token"), (B, "member", "member-token")] {
        db.execute(
            "INSERT INTO users(id,username,username_norm,display_name,role,password_hash,webauthn_user_id,created_at,updated_at) VALUES(?1,?1,?1,'Synthetic',?2,'x',?1,1,1)",
            (uid, role),
        )
        .unwrap();
        db.execute(
            "INSERT INTO sessions VALUES(?1,?2,?3,?4,?4,?5,'ua','127.0.0.1')",
            (hex(t), uid, hex("csrf"), now, now + 86_400_000),
        )
        .unwrap();
        std::fs::create_dir_all(dir.join("users").join(uid)).unwrap();
    }
    db
}

struct Front {
    addr: std::net::SocketAddr,
}

async fn front_with_env(
    dir: &std::path::Path,
    extra: &[(&str, String)],
    with_public_origin: bool,
) -> Front {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let mut env = HashMap::from([
        ("NOEVIA_LEGACY_UPSTREAM", "http://127.0.0.1:9".to_string()),
        ("UI_DATA_DIR", dir.display().to_string()),
        (
            "NOEVIA_START_ID",
            "0123456789abcdef0123456789abcdef".to_string(),
        ),
        (
            "NOEVIA_PROJECT_STORE_TOKEN",
            "synthetic-store-token".to_string(),
        ),
        ("NOEVIA_FEATURE_AI_PROVIDERS", "1".to_string()),
        ("NOEVIA_FEATURE_CHATGPT_OAUTH", "0".to_string()),
    ]);
    if with_public_origin {
        env.insert("PUBLIC_ORIGIN", format!("http://{addr}"));
    }
    for (k, v) in extra {
        env.insert(*k, v.clone());
    }
    let app = App::new(Config::from_lookup(|k| env.get(k).cloned()).unwrap());
    {
        use server_account::feature_context::{
            source_fingerprint, startup, BootFacts, BrowserFact, Cancellation, ChoiceReason,
            ContextSource, Control, Registration, Reply, Snapshot, Uuid,
        };
        let layer = app.feature_context.clone().unwrap();
        let controller = layer.controller();
        let writer = app.writes.writer().unwrap();
        let initial_snapshot = writer
            .read(|r| {
                Ok(Snapshot {
                    decision: source_fingerprint(r, ContextSource::Decision)?,
                    machines: source_fingerprint(r, ContextSource::InferenceMachines)?,
                    choice: Some(ChoiceReason::Unconfigured),
                    system_one_unconfigured: true,
                })
            })
            .unwrap();
        let facts = BootFacts {
            env: server_features::Feature::ALL.map(|f| {
                env.get(server_features::spec(f).env)
                    .and_then(|v| server_features::parse_env(Some(v)).ok().flatten())
            }),
            restart: [false, false],
            browser: BrowserFact::Available,
            code: false,
            trust_proxy: false,
        };
        let cancel = Cancellation::default();
        let control = Control {
            request: Uuid::new_v4(),
            deadline: std::time::Instant::now() + Duration::from_secs(5),
            cancelled: cancel.signal(),
        };
        let reg = Registration {
            boot: Uuid::new_v4(),
            session: Uuid::new_v4(),
            facts: facts.clone(),
            snapshot: initial_snapshot,
        };
        assert!(matches!(
            controller
                .register(&writer, &control, reg, |tx| {
                    startup::initialize(tx, &facts, 1_700_000_000_000)
                })
                .unwrap(),
            Reply::Ready(_)
        ));
    }
    tokio::spawn(serve(
        listener,
        Arc::clone(&app),
        Limits::default(),
        std::future::pending(),
    ));
    Front { addr }
}

async fn call_raw(
    addr: std::net::SocketAddr,
    method: &str,
    path: &str,
    cookie: &str,
    body: &str,
    send_csrf: bool,
) -> (u16, String, String) {
    let csrf = if method == "GET" || method == "HEAD" || !send_csrf {
        String::new()
    } else {
        format!("Origin: http://{addr}\r\nX-CSRF-Token: csrf\r\n")
    };
    let req = format!(
        "{method} {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\nCookie: {cookie}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n{csrf}\r\n{body}",
        body.len()
    );
    let mut s = TcpStream::connect(addr).await.unwrap();
    s.write_all(req.as_bytes()).await.unwrap();
    let mut bytes = Vec::new();
    let _ = tokio::time::timeout(Duration::from_secs(15), s.read_to_end(&mut bytes)).await;
    let text = String::from_utf8_lossy(&bytes).into_owned();
    let (h, b) = text.split_once("\r\n\r\n").unwrap_or((&text, ""));
    let status = h
        .split_whitespace()
        .nth(1)
        .unwrap_or("0")
        .parse()
        .unwrap_or(0);
    (status, h.to_owned(), b.to_owned())
}

async fn call_json(
    addr: std::net::SocketAddr,
    method: &str,
    path: &str,
    cookie: &str,
    body: &str,
) -> (u16, serde_json::Value) {
    let (st, _, raw) = call_raw(addr, method, path, cookie, body, true).await;
    (
        st,
        serde_json::from_str(&raw).unwrap_or(serde_json::Value::Null),
    )
}

fn resolve(dir: &std::path::Path, answers: Vec<(String, Vec<IpAddr>)>) {
    provider_routes::hooks::DISCOVER_RESOLVER
        .lock()
        .unwrap()
        .push((dir.to_path_buf(), answers));
}

async fn counting_stub() -> (std::net::SocketAddr, Arc<AtomicUsize>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let hits = Arc::new(AtomicUsize::new(0));
    let hits_bg = Arc::clone(&hits);
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            hits_bg.fetch_add(1, Ordering::SeqCst);
            let mut buf = [0u8; 4096];
            let _ = stream.read(&mut buf).await;
            let body = r#"{"key":"sk-or-v1-should-never-be-reached"}"#;
            let _ = stream
                .write_all(
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    )
                    .as_bytes(),
                )
                .await;
        }
    });
    (addr, hits)
}

#[tokio::test]
async fn unsupported_and_consumer_subscription_kinds_are_refused() {
    let d = tempfile::tempdir().unwrap();
    let _db = seed(d.path());
    let f = front_with_env(d.path(), &[], true).await;

    for kind in ["anthropic", "google", "openai", "openai-compatible"] {
        for (action, body) in [
            ("start", "{}"),
            ("poll", r#"{"flowId":"abc"}"#),
            ("cancel", r#"{"flowId":"abc"}"#),
        ] {
            let (st, resp) = call_json(
                f.addr,
                "POST",
                &format!("/api/providers/{kind}/auth/{action}"),
                ADMIN,
                body,
            )
            .await;
            assert_eq!(st, 400, "{kind}/{action}: {resp}");
        }
        let (st, _, _) = call_raw(
            f.addr,
            "GET",
            &format!("/api/providers/{kind}/auth/callback?code=c&state=s"),
            ADMIN,
            "",
            false,
        )
        .await;
        assert_eq!(st, 404, "{kind}/callback");
    }

    for kind in ["unknown", "claude-cli", "codex-cli", "gemini-cli"] {
        for (action, body) in [
            ("start", "{}"),
            ("poll", r#"{"flowId":"abc"}"#),
            ("cancel", r#"{"flowId":"abc"}"#),
        ] {
            let (st, resp) = call_json(
                f.addr,
                "POST",
                &format!("/api/providers/{kind}/auth/{action}"),
                ADMIN,
                body,
            )
            .await;
            assert_eq!(st, 404, "{kind}/{action}: {resp}");
        }
    }
}

#[tokio::test]
async fn auth_csrf_methods_and_origin_prerequisite_are_enforced() {
    let d = tempfile::tempdir().unwrap();
    let _db = seed(d.path());
    let f_no_origin = front_with_env(d.path(), &[], false).await;

    // Unauthenticated -> 401.
    let (st, _) = call_json(
        f_no_origin.addr,
        "POST",
        "/api/providers/openrouter/auth/start",
        "",
        "{}",
    )
    .await;
    assert_eq!(st, 401);

    // Missing CSRF on POST -> 403.
    let (st, _, _) = call_raw(
        f_no_origin.addr,
        "POST",
        "/api/providers/openrouter/auth/start",
        ADMIN,
        "{}",
        false,
    )
    .await;
    assert_eq!(st, 403);

    // Wrong method -> 405.
    let (st, _, _) = call_raw(
        f_no_origin.addr,
        "GET",
        "/api/providers/openrouter/auth/start",
        ADMIN,
        "",
        false,
    )
    .await;
    assert_eq!(st, 405);

    // HEAD on state-changing callback is NOT served as GET (get_has_effects = true).
    let (st, _, _) = call_raw(
        f_no_origin.addr,
        "HEAD",
        "/api/providers/openrouter/auth/callback?code=c&state=s",
        ADMIN,
        "",
        false,
    )
    .await;
    assert_ne!(st, 200);
    assert_eq!(st, 405);

    // Member refused when openrouter.ai is not in MEMBER_OUTBOUND_ORIGINS.
    let (st, _) = call_json(
        f_no_origin.addr,
        "POST",
        "/api/providers/openrouter/auth/start",
        MEMBER,
        "{}",
    )
    .await;
    assert_eq!(st, 400);

    // Admin without PUBLIC_ORIGIN -> 409.
    let (st, _) = call_json(
        f_no_origin.addr,
        "POST",
        "/api/providers/openrouter/auth/start",
        ADMIN,
        "{}",
    )
    .await;
    assert_eq!(st, 409);
}

#[tokio::test]
async fn openrouter_pkce_isolation_csrf_cancel_and_ssrf_refusal() {
    let d = tempfile::tempdir().unwrap();
    let _db = seed(d.path());
    let f = front_with_env(d.path(), &[], true).await;
    let (_stub_addr, stub_hits) = counting_stub().await;

    // Start OpenRouter PKCE flow as admin.
    let (st, start) = call_json(
        f.addr,
        "POST",
        "/api/providers/openrouter/auth/start",
        ADMIN,
        "{}",
    )
    .await;
    assert_eq!(st, 200, "{start}");
    let flow_id = start["flowId"].as_str().unwrap().to_owned();
    assert_eq!(start["interaction"]["type"], "browser");
    let auth_url = url::Url::parse(start["interaction"]["url"].as_str().unwrap()).unwrap();
    assert_eq!(auth_url.scheme(), "https");
    assert_eq!(auth_url.host_str(), Some("openrouter.ai"));
    assert_eq!(auth_url.path(), "/auth");
    let params: HashMap<String, String> = auth_url.query_pairs().into_owned().collect();
    assert_eq!(
        params.get("code_challenge_method").map(String::as_str),
        Some("S256")
    );
    assert!(params.get("code_challenge").is_some_and(|c| !c.is_empty()));
    assert_eq!(
        params.get("callback_url").map(String::as_str),
        Some(format!("http://{}/api/providers/openrouter/auth/callback", f.addr).as_str())
    );
    let state = params.get("state").unwrap().clone();

    // Owner sees waiting.
    let (st, poll) = call_json(
        f.addr,
        "POST",
        "/api/providers/openrouter/auth/poll",
        ADMIN,
        &serde_json::json!({"flowId": flow_id}).to_string(),
    )
    .await;
    assert_eq!(st, 200, "{poll}");
    assert_eq!(poll["state"], "waiting");

    // Cross-user poll, cancel, and callback are denied with 403 and do not disturb owner's flow.
    let (st, _) = call_json(
        f.addr,
        "POST",
        "/api/providers/openrouter/auth/poll",
        MEMBER,
        &serde_json::json!({"flowId": flow_id}).to_string(),
    )
    .await;
    assert_eq!(st, 403);
    let (st, _) = call_json(
        f.addr,
        "POST",
        "/api/providers/openrouter/auth/cancel",
        MEMBER,
        &serde_json::json!({"flowId": flow_id}).to_string(),
    )
    .await;
    assert_eq!(st, 403);
    let (st, _, _) = call_raw(
        f.addr,
        "GET",
        &format!("/api/providers/openrouter/auth/callback?code=fake&state={state}"),
        MEMBER,
        "",
        false,
    )
    .await;
    assert_eq!(st, 403);

    // Mismatched state is refused with 400 and does not disturb owner's flow.
    let (st, _, _) = call_raw(
        f.addr,
        "GET",
        "/api/providers/openrouter/auth/callback?code=fake&state=wrong-state",
        ADMIN,
        "",
        false,
    )
    .await;
    assert_eq!(st, 400);

    // Owner's flow is still waiting.
    let (st, poll) = call_json(
        f.addr,
        "POST",
        "/api/providers/openrouter/auth/poll",
        ADMIN,
        &serde_json::json!({"flowId": flow_id}).to_string(),
    )
    .await;
    assert_eq!(st, 200, "{poll}");
    assert_eq!(poll["state"], "waiting");

    // DNS spoofing on openrouter.ai during callback is refused cleanly before connecting.
    resolve(
        d.path(),
        vec![("openrouter.ai".into(), vec!["127.0.0.1".parse().unwrap()])],
    );
    let (st, headers, body) = call_raw(
        f.addr,
        "GET",
        &format!("/api/providers/openrouter/auth/callback?code=synth-code&state={state}"),
        ADMIN,
        "",
        false,
    )
    .await;
    assert_eq!(st, 400, "{body}");
    let headers_lower = headers.to_ascii_lowercase();
    assert!(
        headers_lower.contains("cache-control: no-store"),
        "{headers}"
    );
    assert!(
        headers_lower.contains("referrer-policy: no-referrer"),
        "{headers}"
    );
    assert!(!body.contains("synth-code"));
    assert!(!body.contains(&state));
    assert_eq!(stub_hits.load(Ordering::SeqCst), 0);

    let (st, poll) = call_json(
        f.addr,
        "POST",
        "/api/providers/openrouter/auth/poll",
        ADMIN,
        &serde_json::json!({"flowId": flow_id}).to_string(),
    )
    .await;
    assert_eq!(st, 200, "{poll}");
    assert_eq!(poll["state"], "failed");
    assert_eq!(poll["code"], "exchange_failed");

    // Start + denied callback transitions flow to failed(denied).
    let (st, start2) = call_json(
        f.addr,
        "POST",
        "/api/providers/openrouter/auth/start",
        ADMIN,
        "{}",
    )
    .await;
    assert_eq!(st, 200, "{start2}");
    let flow2 = start2["flowId"].as_str().unwrap().to_owned();
    let url2 = url::Url::parse(start2["interaction"]["url"].as_str().unwrap()).unwrap();
    let state2: String = url2
        .query_pairs()
        .find(|(k, _)| k == "state")
        .unwrap()
        .1
        .into_owned();
    let (st, _, _) = call_raw(
        f.addr,
        "GET",
        &format!("/api/providers/openrouter/auth/callback?error=access_denied&state={state2}"),
        ADMIN,
        "",
        false,
    )
    .await;
    assert_eq!(st, 400);
    let (st, poll2) = call_json(
        f.addr,
        "POST",
        "/api/providers/openrouter/auth/poll",
        ADMIN,
        &serde_json::json!({"flowId": flow2}).to_string(),
    )
    .await;
    assert_eq!(st, 200);
    assert_eq!(poll2["state"], "failed");
    assert_eq!(poll2["code"], "denied");

    // Start + cancel transitions flow to failed(cancelled).
    let (st, start3) = call_json(
        f.addr,
        "POST",
        "/api/providers/openrouter/auth/start",
        ADMIN,
        "{}",
    )
    .await;
    assert_eq!(st, 200, "{start3}");
    let flow3 = start3["flowId"].as_str().unwrap().to_owned();
    let (st, cancel) = call_json(
        f.addr,
        "POST",
        "/api/providers/openrouter/auth/cancel",
        ADMIN,
        &serde_json::json!({"flowId": flow3}).to_string(),
    )
    .await;
    assert_eq!(st, 200, "{cancel}");
    assert_eq!(cancel["ok"], true);
    let (st, poll3) = call_json(
        f.addr,
        "POST",
        "/api/providers/openrouter/auth/poll",
        ADMIN,
        &serde_json::json!({"flowId": flow3}).to_string(),
    )
    .await;
    assert_eq!(st, 200);
    assert_eq!(poll3["state"], "failed");
    assert_eq!(poll3["code"], "cancelled");

    // Test endpoint enforces canonical URL + public-IP-only DNS pinning for OpenRouter.
    for bad_base in [
        "http://openrouter.ai/api/v1",
        "https://openrouter.ai:8443/api/v1",
        "https://evil.example/api/v1",
    ] {
        let (st, resp) = call_json(
            f.addr,
            "POST",
            "/api/providers/test",
            ADMIN,
            &serde_json::json!({"kind": "openrouter", "baseUrl": bad_base, "apiKey": "sk-or-v1-test-1234567890"}).to_string(),
        )
        .await;
        assert_eq!(st, 400, "{bad_base}: {resp}");
    }
    for spoof in [
        "127.0.0.1",
        "10.0.0.1",        // host-hygiene: allow private-ipv4 -- RFC 1918 SSRF test vector
        "169.254.169.254", // host-hygiene: allow link-local-ula -- standard IMDS SSRF test vector
    ] {
        resolve(
            d.path(),
            vec![("openrouter.ai".into(), vec![spoof.parse().unwrap()])],
        );
        let (st, resp) = call_json(
            f.addr,
            "POST",
            "/api/providers/test",
            ADMIN,
            r#"{"kind":"openrouter","apiKey":"sk-or-v1-test-1234567890"}"#,
        )
        .await;
        assert_eq!(st, 400, "{spoof}: {resp}");
    }
    assert_eq!(stub_hits.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn list_emits_sanitized_account_on_private_rows_and_clears_on_key_replace() {
    let d = tempfile::tempdir().unwrap();
    let _db = seed(d.path());
    let f = front_with_env(d.path(), &[], true).await;
    let secret = "sk-or-v1-listing-secret-000011112222";
    let secret_shared = "sk-or-v1-shared-secret-999988887777";

    std::fs::write(
        d.path().join("shared-providers.json"),
        serde_json::json!({"providers":[
            {
                "id":"shared-or",
                "kind":"openrouter",
                "label":"Shared OR",
                "baseUrl":"https://openrouter.ai/api/v1",
                "apiKey":seal(secret_shared, 1),
                "shared":true,
                "account":{"label":"Operator Org","org":"Internal"}
            }
        ]})
        .to_string(),
    )
    .unwrap();
    std::fs::write(
        d.path().join("users").join(B).join("providers.json"),
        serde_json::json!({"providers":[
            {
                "id":"mem-or",
                "kind":"openrouter",
                "label":"Member OR",
                "baseUrl":"https://openrouter.ai/api/v1",
                "apiKey":seal(secret, 2),
                "shared":false,
                "account":{"label":"  Personal\u{0007} Key  ","org":"My\u{202e}Team"}
            },
            {
                "id":"mem-leak",
                "kind":"openrouter",
                "label":"Leaky OR",
                "baseUrl":"https://openrouter.ai/api/v1",
                "apiKey":seal(secret, 3),
                "shared":false,
                "account":{"label":secret}
            }
        ]})
        .to_string(),
    )
    .unwrap();

    // Member sees sanitized account on own row, none on shared/operator row, none when label leaked secret.
    let (st, list) = call_json(f.addr, "GET", "/api/providers", MEMBER, "").await;
    assert_eq!(st, 200, "{list}");
    assert!(!list.to_string().contains(secret));
    assert!(!list.to_string().contains(secret_shared));
    let rows = list["providers"].as_array().unwrap();
    let find = |id: &str| rows.iter().find(|r| r["id"] == id).unwrap();
    assert_eq!(find("mem-or")["account"]["label"], "Personal Key");
    assert_eq!(find("mem-or")["account"]["org"], "MyTeam");
    assert_eq!(find("mem-or")["apiKeyMasked"], "…2222");
    assert!(find("mem-leak").get("account").is_none());
    assert!(find("shared-or").get("account").is_none());

    // Admin sees account on shared row.
    let (st, admin_list) = call_json(f.addr, "GET", "/api/providers", ADMIN, "").await;
    assert_eq!(st, 200, "{admin_list}");
    let shared = admin_list["providers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["id"] == "shared-or")
        .unwrap();
    assert_eq!(shared["account"]["label"], "Operator Org");

    // Replacing API key via PUT clears stale cached account identity.
    let (st, updated) = call_json(
        f.addr,
        "PUT",
        "/api/providers/mem-or",
        MEMBER,
        r#"{"apiKey":"sk-or-v1-replaced-key-444455556666"}"#,
    )
    .await;
    assert_eq!(st, 200, "{updated}");
    assert!(updated.get("account").is_none());
    assert_eq!(updated["apiKeyMasked"], "…6666");
}

#[tokio::test]
async fn chatgpt_oauth_delegates_through_generic_auth_routes_and_keeps_legacy_routes() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let issuer_addr = listener.local_addr().unwrap();
    let poll_count = Arc::new(AtomicUsize::new(0));
    let poll_bg = Arc::clone(&poll_count);
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let poll_bg = Arc::clone(&poll_bg);
            tokio::spawn(async move {
                let mut buf = [0u8; 8192];
                let n = stream.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]).into_owned();
                let first_line = req.lines().next().unwrap_or("");
                let resp = if first_line.contains("/api/accounts/deviceauth/usercode") {
                    (
                        "200 OK",
                        r#"{"device_auth_id":"dev-auth-1","user_code":"ABCD-EFGH","interval":"1"}"#,
                    )
                } else if first_line.contains("/api/accounts/deviceauth/token") {
                    if poll_bg.fetch_add(1, Ordering::SeqCst) == 0 {
                        (
                            "403 Forbidden",
                            r#"{"error":{"code":"deviceauth_authorization_unknown"}}"#,
                        )
                    } else {
                        (
                            "200 OK",
                            r#"{"authorization_code":"auth-code-1","code_verifier":"verifier-1"}"#,
                        )
                    }
                } else if first_line.contains("/oauth/token") {
                    (
                        "200 OK",
                        r#"{"access_token":"header.eyJlbWFpbCI6ICJzeW50aGV0aWNAZXhhbXBsZS50ZXN0IiwgImh0dHBzOi8vYXBpLm9wZW5haS5jb20vYXV0aCI6IHsiY2hhdGdwdF9hY2NvdW50X2lkIjogImFjY3Qtc3ludGhldGljLTEiLCAiY2hhdGdwdF9wbGFuX3R5cGUiOiAicGx1cyJ9fQ.sig","id_token":"header.eyJlbWFpbCI6ICJzeW50aGV0aWNAZXhhbXBsZS50ZXN0IiwgImh0dHBzOi8vYXBpLm9wZW5haS5jb20vYXV0aCI6IHsiY2hhdGdwdF9hY2NvdW50X2lkIjogImFjY3Qtc3ludGhldGljLTEiLCAiY2hhdGdwdF9wbGFuX3R5cGUiOiAicGx1cyJ9fQ.sig","refresh_token":"rt-1","expires_in":3600}"#,
                    )
                } else {
                    ("404 Not Found", r#"{"error":"unexpected"}"#)
                };
                let _ = stream
                    .write_all(
                        format!(
                            "HTTP/1.1 {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                            resp.0,
                            resp.1.len(),
                            resp.1
                        )
                        .as_bytes(),
                    )
                    .await;
            });
        }
    });

    let d = tempfile::tempdir().unwrap();
    let _db = seed(d.path());
    let f = front_with_env(
        d.path(),
        &[
            ("NOEVIA_FEATURE_CHATGPT_OAUTH", "1".to_string()),
            ("NOEVIA_QA_CHATGPT_ISSUER", format!("http://{issuer_addr}")),
        ],
        true,
    )
    .await;

    // Generic start delegates to ChatGPT device flow and maps interaction shape.
    let (st, start) = call_json(
        f.addr,
        "POST",
        "/api/providers/chatgpt-oauth/auth/start",
        ADMIN,
        "{}",
    )
    .await;
    assert_eq!(st, 200, "{start}");
    let flow_id = start["flowId"].as_str().unwrap().to_owned();
    assert_eq!(start["interaction"]["type"], "deviceCode");
    assert_eq!(start["interaction"]["userCode"], "ABCD-EFGH");
    assert_eq!(
        start["interaction"]["url"],
        format!("http://{issuer_addr}/codex/device")
    );
    assert_eq!(start["interaction"]["interval"], 1);

    // Cross-user poll and cancel return 403.
    let (st, _) = call_json(
        f.addr,
        "POST",
        "/api/providers/chatgpt-oauth/auth/poll",
        MEMBER,
        &serde_json::json!({"flowId": flow_id}).to_string(),
    )
    .await;
    assert_eq!(st, 403);
    let (st, _) = call_json(
        f.addr,
        "POST",
        "/api/providers/chatgpt-oauth/auth/cancel",
        MEMBER,
        &serde_json::json!({"flowId": flow_id}).to_string(),
    )
    .await;
    assert_eq!(st, 403);

    // Generic cancel works cleanly.
    let (st, cancel) = call_json(
        f.addr,
        "POST",
        "/api/providers/chatgpt-oauth/auth/cancel",
        ADMIN,
        &serde_json::json!({"flowId": flow_id}).to_string(),
    )
    .await;
    assert_eq!(st, 200, "{cancel}");
    assert_eq!(cancel["ok"], true);

    // A second delegated flow transitions through waiting -> connected with providerId "chatgpt-oauth".
    let (st, start2) = call_json(
        f.addr,
        "POST",
        "/api/providers/chatgpt-oauth/auth/start",
        ADMIN,
        "{}",
    )
    .await;
    assert_eq!(st, 200, "{start2}");
    let flow2 = start2["flowId"].as_str().unwrap().to_owned();
    tokio::time::sleep(Duration::from_millis(1100)).await;
    let (st, p1) = call_json(
        f.addr,
        "POST",
        "/api/providers/chatgpt-oauth/auth/poll",
        ADMIN,
        &serde_json::json!({"flowId": flow2}).to_string(),
    )
    .await;
    assert_eq!(st, 200, "{p1}");
    assert_eq!(p1["state"], "waiting");
    tokio::time::sleep(Duration::from_millis(1100)).await;
    let (st, p2) = call_json(
        f.addr,
        "POST",
        "/api/providers/chatgpt-oauth/auth/poll",
        ADMIN,
        &serde_json::json!({"flowId": flow2}).to_string(),
    )
    .await;
    assert_eq!(st, 200, "{p2}");
    assert_eq!(p2["state"], "connected");
    assert_eq!(p2["providerId"], "chatgpt-oauth");

    // Existing legacy /api/providers/chatgpt route still responds untouched.
    let (st, status) = call_json(f.addr, "GET", "/api/providers/chatgpt", ADMIN, "").await;
    assert_eq!(st, 200, "{status}");
    assert_eq!(status["state"], "connected");
}

#[tokio::test]
async fn stored_openrouter_row_enforces_public_only_scope_and_blocks_spoofed_dns() {
    let d = tempfile::tempdir().unwrap();
    let _db = seed(d.path());
    let f = front_with_env(d.path(), &[], true).await;
    let (_stub_addr, stub_hits) = counting_stub().await;
    let secret = "sk-or-v1-stored-openrouter-never-leak-9999";

    std::fs::write(
        d.path().join("users").join(A).join("providers.json"),
        serde_json::json!({"providers":[
            {"id":"or-ok","kind":"openrouter","label":"OR","baseUrl":"https://openrouter.ai/api/v1","apiKey":seal(secret, 11),"shared":false}
        ]})
        .to_string(),
    )
    .unwrap();

    for spoof in [
        "127.0.0.1",
        "10.0.0.1",        // host-hygiene: allow private-ipv4 -- RFC 1918 SSRF test vector
        "169.254.169.254", // host-hygiene: allow link-local-ula -- standard IMDS SSRF test vector
    ] {
        resolve(
            d.path(),
            vec![("openrouter.ai".into(), vec![spoof.parse().unwrap()])],
        );
        let (st, resp) = call_json(f.addr, "GET", "/api/providers/or-ok/models", ADMIN, "").await;
        assert_eq!(st, 400, "or-ok spoof={spoof}: {resp}");
        assert!(!resp.to_string().contains(secret));
    }
    assert_eq!(stub_hits.load(Ordering::SeqCst), 0);
}
