//! `/app/n8n/*` (workspace_proxy.rs): the owner-only same-origin proxy to the n8n workspace,
//! against a recording stand-in upstream. Synthetic accounts, loopback only.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

use bytes::Bytes;
use http_body_util::{BodyExt, Full};
use hyper::body::Incoming;
use hyper::{Request, Response};
use noevia_server::config::Config;
use noevia_server::serve::{serve, Limits};
use server_store::rusqlite::Connection;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::Path;
use std::sync::{Arc, Mutex};
use tokio::net::{TcpListener, TcpStream};

pub(crate) const A: &str = "aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaaaa";
pub(crate) const B: &str = "bbbbbbbb-bbbb-bbbb-bbbb-bbbbbbbbbbbb";
pub(crate) const ADMIN: &str = "cowork_session=admin-token; cowork_csrf=csrf; n8n-auth=wk";
pub(crate) const MEMBER: &str = "cowork_session=member-token; cowork_csrf=csrf";
const SCHEMA: &str = include_str!("../../../../crates/server-store/tests/fixtures/node-schema.sql");

pub(crate) type Seen = Arc<Mutex<Vec<(String, HashMap<String, String>)>>>;

pub(crate) fn hex(s: &str) -> String {
    Sha256::digest(s.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

pub(crate) fn seed(dir: &Path) {
    std::fs::write(dir.join("secrets.key"), [7u8; 32]).unwrap();
    let db = Connection::open(dir.join("cowork.db")).unwrap();
    db.execute_batch(SCHEMA).unwrap();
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
}

/// A stand-in n8n: records each request's path and headers, answers by path.
pub(crate) async fn workspace() -> (SocketAddr, Seen) {
    let seen: Seen = Arc::default();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let s = Arc::clone(&seen);
    tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                return;
            };
            let s = Arc::clone(&s);
            tokio::spawn(async move {
                let svc = hyper::service::service_fn(move |r: Request<Incoming>| {
                    let s = Arc::clone(&s);
                    async move {
                        let path = r.uri().path_and_query().unwrap().as_str().to_string();
                        let headers: HashMap<String, String> = r
                            .headers()
                            .iter()
                            .map(|(k, v)| (k.to_string(), v.to_str().unwrap_or("").to_string()))
                            .collect();
                        let _ = r.into_body().collect().await;
                        s.lock().unwrap().push((path.clone(), headers));
                        let mut res = Response::builder()
                            .header("x-powered-by", "stand-in")
                            .header("access-control-allow-origin", "*")
                            .header("content-security-policy", "default-src *")
                            .header("x-frame-options", "ALLOWALL");
                        if path.starts_with("/rest/login") {
                            res = res
                                .header(
                                    "set-cookie",
                                    "n8n-auth=tok; Path=/; Domain=example.org; SameSite=Lax; HttpOnly",
                                )
                                .header("set-cookie", "cowork_session=evil; Path=/");
                        }
                        if path.starts_with("/assets/") {
                            res = res.header("content-type", "text/css");
                        }
                        if path.starts_with("/static/") {
                            res = res.header("content-type", "text/javascript");
                        }
                        if path.starts_with("/redir") {
                            res = res.status(302).header("location", "/signin");
                        }
                        if path.starts_with("/leave") {
                            res = res.status(302).header("location", "https://evil.test/x");
                        }
                        Ok::<_, std::convert::Infallible>(
                            res.body(Full::new(Bytes::from_static(b"ok"))).unwrap(),
                        )
                    }
                });
                let _ = hyper::server::conn::http1::Builder::new()
                    .serve_connection(hyper_util::rt::TokioIo::new(stream), svc)
                    .await;
            });
        }
    });
    (addr, seen)
}

async fn front(data: &Path, upstream: Option<SocketAddr>) -> SocketAddr {
    front_with(data, upstream, None).await
}

async fn front_with(
    data: &Path,
    upstream: Option<SocketAddr>,
    hermes: Option<SocketAddr>,
) -> SocketAddr {
    front_full(data, upstream, hermes, None).await
}

pub(crate) async fn front_full(
    data: &Path,
    upstream: Option<SocketAddr>,
    hermes: Option<SocketAddr>,
    hermes_token_file: Option<&Path>,
) -> SocketAddr {
    front_x(data, upstream, hermes, hermes_token_file, None).await
}

/// `recheck_ms` shortens how often an open Hermes websocket re-checks its session (tests only).
pub(crate) async fn front_x(
    data: &Path,
    upstream: Option<SocketAddr>,
    hermes: Option<impl std::fmt::Display>,
    hermes_token_file: Option<&Path>,
    recheck_ms: Option<u64>,
) -> SocketAddr {
    front_env(data, upstream, hermes, hermes_token_file, recheck_ms, &[]).await
}

/// [`front_x`] with settings of the test's own.
pub(crate) async fn front_env(
    data: &Path,
    upstream: Option<SocketAddr>,
    hermes: Option<impl std::fmt::Display>,
    hermes_token_file: Option<&Path>,
    recheck_ms: Option<u64>,
    more: &[(&'static str, &str)],
) -> SocketAddr {
    let mut env: HashMap<&str, String> = HashMap::new();
    for (name, value) in more {
        env.insert(name, (*value).to_owned());
    }
    if let Some(ms) = recheck_ms {
        env.insert("NOEVIA_WORKSPACE_HERMES_WS_RECHECK_MS", ms.to_string());
    }
    if let Some(p) = hermes_token_file {
        env.insert(
            "NOEVIA_WORKSPACE_HERMES_TOKEN_FILE",
            p.display().to_string(),
        );
    }
    env.insert("NOEVIA_LEGACY_UPSTREAM", "http://127.0.0.1:9".into());
    env.insert("UI_PORT", "1".into());
    env.insert("UI_DATA_DIR", data.display().to_string());
    env.insert("NOEVIA_WEB_DIST", data.join("dist").display().to_string());
    env.insert("PUBLIC_ORIGIN", "http://127.0.0.1:18021".into());
    if let Some(up) = upstream {
        env.insert("NOEVIA_WORKSPACE_N8N_UPSTREAM", format!("http://{up}"));
    }
    if let Some(up) = hermes {
        env.insert("NOEVIA_WORKSPACE_HERMES_UPSTREAM", format!("http://{up}"));
    }
    let app = noevia_server::App::new(Config::from_lookup(|k| env.get(k).cloned()).unwrap());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(serve(
        listener,
        app,
        Limits::default(),
        std::future::pending(),
    ));
    addr
}

pub(crate) type Reply = (u16, HashMap<String, Vec<String>>, String);

pub(crate) async fn call(
    addr: SocketAddr,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
) -> Reply {
    let stream = TcpStream::connect(addr).await.unwrap();
    let (mut send, conn) =
        hyper::client::conn::http1::handshake(hyper_util::rt::TokioIo::new(stream))
            .await
            .unwrap();
    tokio::spawn(conn);
    let mut b = Request::builder()
        .method(method)
        .uri(path)
        .header("host", "front.test");
    for (k, v) in headers {
        b = b.header(*k, *v);
    }
    let res = send
        .send_request(b.body(Full::new(Bytes::new()).boxed()).unwrap())
        .await
        .unwrap();
    let status = res.status().as_u16();
    let mut h: HashMap<String, Vec<String>> = HashMap::new();
    for (k, v) in res.headers() {
        h.entry(k.to_string())
            .or_default()
            .push(v.to_str().unwrap().to_string());
    }
    let text =
        String::from_utf8(res.into_body().collect().await.unwrap().to_bytes().to_vec()).unwrap();
    (status, h, text)
}

const WORKSPACE_CSP_EXPECTED: &str = "default-src 'self'; script-src 'self' 'unsafe-inline' 'unsafe-eval'; \
style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; font-src 'self' data:; connect-src 'self'; \
media-src 'self' blob:; worker-src 'self' blob:; frame-src 'self'; object-src 'none'; base-uri 'self'; \
form-action 'self'; frame-ancestors 'self'";
const HERMES_CSP_EXPECTED: &str = "default-src 'self'; script-src 'self' 'unsafe-inline' 'unsafe-eval'; \
style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; font-src 'self' data:; \
connect-src 'self' https://nousresearch.github.io; \
media-src 'self' blob:; worker-src 'self' blob:; frame-src 'self'; object-src 'none'; base-uri 'self'; \
form-action 'self'; frame-ancestors 'self'";

pub(crate) fn first<'a>(r: &'a Reply, name: &str) -> &'a str {
    r.1.get(name)
        .and_then(|v| v.first())
        .map_or("", String::as_str)
}

#[tokio::test]
async fn only_a_signed_in_administrator_reaches_the_workspace() {
    let data = tempfile::tempdir().unwrap();
    seed(data.path());
    let (up, seen) = workspace().await;
    let front = front(data.path(), Some(up)).await;

    let anon = call(front, "GET", "/app/n8n/", &[]).await;
    assert_eq!(anon.0, 401, "no session");
    let member = call(front, "GET", "/app/n8n/", &[("cookie", MEMBER)]).await;
    assert_eq!(member.0, 403, "a member is refused");
    assert!(
        seen.lock().unwrap().is_empty(),
        "nothing reached the workspace"
    );

    let ok = call(front, "GET", "/app/n8n/rest/settings", &[("cookie", ADMIN)]).await;
    assert_eq!((ok.0, ok.2.as_str()), (200, "ok"));
    assert_eq!(seen.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn the_workspace_never_sees_a_noevia_credential() {
    let data = tempfile::tempdir().unwrap();
    seed(data.path());
    let (up, seen) = workspace().await;
    let front = front(data.path(), Some(up)).await;
    call(
        front,
        "GET",
        "/app/n8n/rest/settings?x=1",
        &[
            ("cookie", ADMIN),
            ("authorization", "Bearer secret"),
            ("x-csrf-token", "csrf"),
            ("x-noevia-client-ip", "1.2.3.4"),
            ("x-forwarded-for", "9.9.9.9"),
        ],
    )
    .await;
    let seen = seen.lock().unwrap();
    let (path, h) = &seen[0];
    assert_eq!(
        path, "/rest/settings?x=1",
        "the prefix is stripped, the query kept"
    );
    assert_eq!(h.get("cookie").map(String::as_str), Some("n8n-auth=wk"));
    for gone in ["authorization", "x-csrf-token", "x-noevia-client-ip"] {
        assert!(!h.contains_key(gone), "{gone} must not be forwarded");
    }
    assert_eq!(
        h.get("x-forwarded-host").map(String::as_str),
        Some("front.test")
    );
    assert_ne!(
        h.get("x-forwarded-for").map(String::as_str),
        Some("9.9.9.9")
    );
}

#[tokio::test]
async fn its_cookies_stay_on_the_subpath_and_its_headers_are_replaced() {
    let data = tempfile::tempdir().unwrap();
    seed(data.path());
    let (up, _) = workspace().await;
    let front = front(data.path(), Some(up)).await;
    let r = call(
        front,
        "POST",
        "/app/n8n/rest/login",
        &[
            ("cookie", ADMIN),
            ("origin", "http://127.0.0.1:18021"),
            ("sec-fetch-site", "same-origin"),
        ],
    )
    .await;
    assert_eq!(r.0, 200);
    let cookies = r.1.get("set-cookie").unwrap();
    assert_eq!(
        cookies.len(),
        1,
        "a cowork_* cookie from the workspace is dropped: {cookies:?}"
    );
    let c = &cookies[0];
    assert!(c.starts_with("n8n-auth=tok"));
    assert!(
        c.contains("Path=/app/n8n/") && c.contains("SameSite=Strict") && c.contains("HttpOnly")
    );
    assert!(!c.contains("Domain") && !c.contains("Lax"));
    assert!(first(&r, "content-security-policy").contains("frame-ancestors 'self'"));
    assert!(!first(&r, "content-security-policy").contains("default-src *"));
    assert_eq!(first(&r, "x-frame-options"), "SAMEORIGIN");
    assert_eq!(first(&r, "x-content-type-options"), "nosniff");
    for gone in ["x-powered-by", "access-control-allow-origin"] {
        assert!(!r.1.contains_key(gone), "{gone}");
    }
}

#[tokio::test]
async fn a_cross_site_request_and_a_write_without_origin_are_refused() {
    let data = tempfile::tempdir().unwrap();
    seed(data.path());
    let (up, seen) = workspace().await;
    let front = front(data.path(), Some(up)).await;
    let cross = call(
        front,
        "GET",
        "/app/n8n/",
        &[("cookie", ADMIN), ("sec-fetch-site", "cross-site")],
    )
    .await;
    assert_eq!(cross.0, 403);
    let same_site = call(
        front,
        "GET",
        "/app/n8n/",
        &[("cookie", ADMIN), ("sec-fetch-site", "same-site")],
    )
    .await;
    assert_eq!(same_site.0, 403);
    let bare_write = call(front, "POST", "/app/n8n/rest/login", &[("cookie", ADMIN)]).await;
    assert_eq!(
        bare_write.0, 403,
        "a write that says nothing about where it came from"
    );
    let foreign = call(
        front,
        "POST",
        "/app/n8n/rest/login",
        &[("cookie", ADMIN), ("origin", "http://evil.test")],
    )
    .await;
    assert_eq!(foreign.0, 403, "a write from another origin");
    assert!(seen.lock().unwrap().is_empty());
    let nav = call(
        front,
        "GET",
        "/app/n8n/",
        &[("cookie", ADMIN), ("sec-fetch-site", "none")],
    )
    .await;
    assert_eq!(nav.0, 200, "a typed address or bookmark");
}

#[tokio::test]
async fn a_path_that_climbs_or_upgrades_never_reaches_the_workspace() {
    let data = tempfile::tempdir().unwrap();
    seed(data.path());
    let (up, seen) = workspace().await;
    let front = front(data.path(), Some(up)).await;
    for bad in [
        "/app/n8n/%2e%2e/api/auth/session",
        "/app/n8n/a%2fb",
        "/app/n8n//x",
        "/app/n8n/a%5cb",
    ] {
        let r = call(front, "GET", bad, &[("cookie", ADMIN)]).await;
        assert_eq!(r.0, 400, "{bad}");
    }
    let ws = call(
        front,
        "GET",
        "/app/n8n/push",
        &[
            ("cookie", ADMIN),
            ("connection", "Upgrade"),
            ("upgrade", "websocket"),
        ],
    )
    .await;
    assert_eq!(ws.0, 501);
    assert!(seen.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_redirect_stays_inside_the_subpath_and_the_bare_path_gets_a_slash() {
    let data = tempfile::tempdir().unwrap();
    seed(data.path());
    let (up, _) = workspace().await;
    let front = front(data.path(), Some(up)).await;
    let r = call(front, "GET", "/app/n8n/leave", &[("cookie", ADMIN)]).await;
    assert_eq!((r.0, first(&r, "location")), (302, "/app/n8n/"));
    let bare = call(front, "GET", "/app/n8n", &[("cookie", ADMIN)]).await;
    assert_eq!((bare.0, first(&bare, "location")), (308, "/app/n8n/"));
}

#[tokio::test]
async fn unset_the_subpath_is_not_a_proxy_and_a_bad_value_refuses_startup() {
    let data = tempfile::tempdir().unwrap();
    seed(data.path());
    let (_, seen) = workspace().await;
    let front = front(data.path(), None).await;
    let r = call(front, "GET", "/app/n8n/rest/settings", &[("cookie", ADMIN)]).await;
    assert_ne!(first(&r, "x-powered-by"), "stand-in");
    assert!(seen.lock().unwrap().is_empty());
    let env: HashMap<&str, String> = HashMap::from([
        ("NOEVIA_LEGACY_UPSTREAM", "http://127.0.0.1:9".to_string()),
        ("UI_DATA_DIR", data.path().display().to_string()),
        ("PUBLIC_ORIGIN", "http://127.0.0.1:18021".into()),
        (
            "NOEVIA_WORKSPACE_N8N_UPSTREAM",
            "http://example.com:5678".into(),
        ),
    ]);
    assert!(Config::from_lookup(|k| env.get(k).cloned()).is_err());
}

#[tokio::test]
async fn workflow_built_pages_are_sandboxed_and_the_editor_keeps_its_policy() {
    let data = tempfile::tempdir().unwrap();
    seed(data.path());
    let (up, _) = workspace().await;
    let front = front(data.path(), Some(up)).await;
    for path in [
        "/app/n8n/webhook/abc",
        "/app/n8n/form/abc",
        "/app/n8n/webhook-waiting/1",
        "/app/n8n/form-test/x",
    ] {
        let r = call(front, "GET", path, &[("cookie", ADMIN)]).await;
        assert_eq!(r.0, 200, "{path}");
        assert_eq!(
            first(&r, "content-security-policy"),
            "sandbox allow-forms allow-scripts",
            "{path}"
        );
        assert!(!first(&r, "content-security-policy").contains("allow-same-origin"));
    }
    let r = call(
        front,
        "GET",
        "/app/n8n/home/workflows",
        &[("cookie", ADMIN)],
    )
    .await;
    assert!(first(&r, "content-security-policy").contains("frame-ancestors 'self'"));
}

#[tokio::test]
async fn hop_by_hop_request_headers_are_not_forwarded() {
    let data = tempfile::tempdir().unwrap();
    seed(data.path());
    let (up, seen) = workspace().await;
    let front = front(data.path(), Some(up)).await;
    let r = call(
        front,
        "GET",
        "/app/n8n/rest/settings",
        &[
            ("cookie", ADMIN),
            ("connection", "x-extra"),
            ("x-extra", "1"),
            ("keep-alive", "timeout=5"),
            ("proxy-authorization", "Basic abc"),
            ("te", "trailers"),
        ],
    )
    .await;
    assert_eq!(r.0, 200);
    let seen = seen.lock().unwrap();
    let (_, h) = &seen[0];
    for gone in ["x-extra", "keep-alive", "proxy-authorization", "te"] {
        assert!(!h.contains_key(gone), "{gone} must not be forwarded");
    }
}

#[tokio::test]
async fn the_health_probe_reaches_the_workspace_under_the_same_rules() {
    let data = tempfile::tempdir().unwrap();
    seed(data.path());
    let (up, seen) = workspace().await;
    let front = front(data.path(), Some(up)).await;

    assert_eq!(
        call(front, "GET", "/app/n8n/healthz", &[]).await.0,
        401,
        "no session"
    );
    assert_eq!(
        call(front, "GET", "/app/n8n/healthz", &[("cookie", MEMBER)])
            .await
            .0,
        403,
        "a member is refused"
    );
    assert!(
        seen.lock().unwrap().is_empty(),
        "nothing reached the workspace"
    );

    let ok = call(front, "GET", "/app/n8n/healthz", &[("cookie", ADMIN)]).await;
    assert_eq!(ok.0, 200);
    let ready = call(
        front,
        "GET",
        "/app/n8n/healthz/readiness",
        &[("cookie", ADMIN)],
    )
    .await;
    assert_eq!(ready.0, 200);
    let other = call(front, "GET", "/app/n8n/rest/settings", &[("cookie", ADMIN)]).await;
    assert_eq!(other.0, 200);
    let paths: Vec<String> = seen
        .lock()
        .unwrap()
        .iter()
        .map(|(p, _)| p.clone())
        .collect();
    assert_eq!(paths, ["/healthz", "/healthz/readiness", "/rest/settings"]);
}

#[tokio::test]
async fn the_upstream_is_asked_without_the_prefix_and_its_redirects_come_back_inside_it() {
    let data = tempfile::tempdir().unwrap();
    seed(data.path());
    let (up, seen) = workspace().await;
    let front = front(data.path(), Some(up)).await;
    // The same owner gate first.
    assert_eq!(
        call(front, "GET", "/app/n8n/assets/x.css", &[]).await.0,
        401
    );
    assert_eq!(
        call(front, "GET", "/app/n8n/assets/x.css", &[("cookie", MEMBER)])
            .await
            .0,
        403
    );
    assert!(seen.lock().unwrap().is_empty());
    for path in [
        "/app/n8n/",
        "/app/n8n/assets/x.css?v=1",
        "/app/n8n/static/base-path.js",
        "/app/n8n/rest/push?pushRef=a",
        "/app/n8n/webhook-test/abc",
        "/app/n8n/webhook/abc",
    ] {
        assert_eq!(
            call(front, "GET", path, &[("cookie", ADMIN)]).await.0,
            200,
            "{path}"
        );
    }
    let paths: Vec<String> = seen
        .lock()
        .unwrap()
        .iter()
        .map(|(p, _)| p.clone())
        .collect();
    assert_eq!(
        paths,
        [
            "/",
            "/assets/x.css?v=1",
            "/static/base-path.js",
            "/rest/push?pushRef=a",
            "/webhook-test/abc",
            "/webhook/abc"
        ]
    );
    // A root-relative redirect from n8n is sent back under the prefix.
    let r = call(front, "GET", "/app/n8n/redir", &[("cookie", ADMIN)]).await;
    assert_eq!(r.0, 302);
    assert_eq!(first(&r, "location"), "/app/n8n/signin");
    // Climbing or hiding a separator never reaches the upstream.
    let before = seen.lock().unwrap().len();
    for path in [
        "/app/n8n/../x",
        "/app/n8n/assets/../../x",
        "/app/n8n/%2e%2e/x",
        "/app/n8n/assets%2f..%2fx",
        "/app/n8n//evil.test/x",
    ] {
        assert_eq!(
            call(front, "GET", path, &[("cookie", ADMIN)]).await.0,
            400,
            "{path}"
        );
    }
    assert_eq!(seen.lock().unwrap().len(), before);
}

#[tokio::test]
async fn an_asset_comes_back_with_the_upstream_body_and_content_type() {
    let data = tempfile::tempdir().unwrap();
    seed(data.path());
    let (up, _seen) = workspace().await;
    let front = front(data.path(), Some(up)).await;
    for (path, ct) in [
        ("/app/n8n/assets/app-1.css", "text/css"),
        ("/app/n8n/static/base-path.js", "text/javascript"),
    ] {
        let r = call(front, "GET", path, &[("cookie", ADMIN)]).await;
        assert_eq!((r.0, r.2.as_str()), (200, "ok"), "{path}");
        assert_eq!(first(&r, "content-type"), ct, "{path}");
    }
}

#[tokio::test]
async fn hermes_unset_is_not_a_proxy_even_with_n8n_on() {
    let data = tempfile::tempdir().unwrap();
    seed(data.path());
    let (n8n, n8n_seen) = workspace().await;
    let front = front_with(data.path(), Some(n8n), None).await;
    for path in ["/app/hermes/", "/app/hermes", "/app/hermes/api/x"] {
        let r = call(front, "GET", path, &[("cookie", ADMIN)]).await;
        assert_ne!(first(&r, "x-powered-by"), "stand-in", "{path}");
    }
    assert!(n8n_seen.lock().unwrap().is_empty());
}

#[tokio::test]
async fn hermes_has_the_same_gate_prefix_stripping_and_isolation_as_n8n() {
    let data = tempfile::tempdir().unwrap();
    seed(data.path());
    let (n8n, n8n_seen) = workspace().await;
    let (hermes, seen) = workspace().await;
    let front = front_with(data.path(), Some(n8n), Some(hermes)).await;

    // The same owner gate, before anything reaches the upstream.
    assert_eq!(call(front, "GET", "/app/hermes/", &[]).await.0, 401);
    assert_eq!(
        call(front, "GET", "/app/hermes/", &[("cookie", MEMBER)])
            .await
            .0,
        403
    );
    assert!(seen.lock().unwrap().is_empty());

    // The bare path gets a slash, inside its own subpath.
    let bare = call(front, "GET", "/app/hermes", &[("cookie", ADMIN)]).await;
    assert_eq!(bare.0, 308);
    assert_eq!(first(&bare, "location"), "/app/hermes/");

    // Prefix stripped, query kept; Noevia credentials never reach it; its own cookie does.
    let ok = call(
        front,
        "GET",
        "/app/hermes/assets/x.css?v=1",
        &[
            ("cookie", ADMIN),
            ("authorization", "Bearer synthetic"),
            ("x-noevia-user", "a"),
        ],
    )
    .await;
    assert_eq!(ok.0, 200);
    // Hermes alone may fetch its Market catalog; every other workspace keeps the shared policy, byte for byte.
    assert_eq!(first(&ok, "content-security-policy"), HERMES_CSP_EXPECTED);
    assert_eq!(first(&ok, "x-frame-options"), "SAMEORIGIN");
    assert_eq!(first(&ok, "x-powered-by"), "");
    {
        let seen = seen.lock().unwrap();
        let (path, headers) = &seen[0];
        assert_eq!(path, "/assets/x.css?v=1");
        assert_eq!(
            headers.get("cookie").map(String::as_str),
            Some("n8n-auth=wk")
        );
        assert!(!headers.contains_key("authorization"));
        assert!(!headers.contains_key("x-noevia-user"));
    }

    // Its cookies stay on its own subpath, and a Noevia cookie name is dropped.
    let login = call(front, "GET", "/app/hermes/rest/login", &[("cookie", ADMIN)]).await;
    let cookies = login.1.get("set-cookie").cloned().unwrap_or_default();
    assert_eq!(cookies.len(), 1, "{cookies:?}");
    assert!(cookies[0].contains("Path=/app/hermes/"), "{cookies:?}");
    assert!(cookies[0].contains("HttpOnly") && cookies[0].contains("SameSite=Strict"));
    assert!(!cookies[0].contains("Domain"));

    // Redirects stay inside the subpath; a cross-origin one goes to the subpath root.
    let redir = call(front, "GET", "/app/hermes/redir", &[("cookie", ADMIN)]).await;
    assert_eq!(first(&redir, "location"), "/app/hermes/signin");
    let leave = call(front, "GET", "/app/hermes/leave", &[("cookie", ADMIN)]).await;
    assert_eq!(first(&leave, "location"), "/app/hermes/");

    // Climbing paths, upgrades and cross-site requests never reach it.
    let before = seen.lock().unwrap().len();
    for path in [
        "/app/hermes/../api/x",
        "/app/hermes/%2e%2e/x",
        "/app/hermes//x",
    ] {
        assert_eq!(
            call(front, "GET", path, &[("cookie", ADMIN)]).await.0,
            400,
            "{path}"
        );
    }
    let up = call(
        front,
        "GET",
        "/app/hermes/ws",
        &[
            ("cookie", ADMIN),
            ("connection", "upgrade"),
            ("upgrade", "websocket"),
        ],
    )
    .await;
    assert_eq!(up.0, 501);
    let cross = call(
        front,
        "GET",
        "/app/hermes/x",
        &[("cookie", ADMIN), ("sec-fetch-site", "cross-site")],
    )
    .await;
    assert_eq!(cross.0, 403);
    assert_eq!(seen.lock().unwrap().len(), before);

    // The two workspaces never see each other's requests.
    let n8n_paths: Vec<String> = n8n_seen
        .lock()
        .unwrap()
        .iter()
        .map(|(p, _)| p.clone())
        .collect();
    assert!(n8n_paths.is_empty(), "{n8n_paths:?}");
    let n8n_page = call(front, "GET", "/app/n8n/rest/settings", &[("cookie", ADMIN)]).await;
    assert_eq!(n8n_seen.lock().unwrap().len(), 1);
    // ...and n8n keeps the shared policy byte for byte: the Market catalog origin is Hermes's alone.
    assert_eq!(
        first(&n8n_page, "content-security-policy"),
        WORKSPACE_CSP_EXPECTED
    );
    assert_eq!(seen.lock().unwrap().len(), before);
}

#[tokio::test]
async fn a_bad_hermes_upstream_refuses_startup_naming_its_variable() {
    let data = tempfile::tempdir().unwrap();
    let base = [
        ("NOEVIA_LEGACY_UPSTREAM", "http://127.0.0.1:9".to_string()),
        ("UI_DATA_DIR", data.path().display().to_string()),
        ("PUBLIC_ORIGIN", "http://127.0.0.1:18021".into()),
    ];
    for bad in [
        "http://example.com:8642",
        "https://hermes:8642",
        "http://hermes",
        "hermes:8642",
    ] {
        let mut env: HashMap<&str, String> = HashMap::from(base.clone());
        env.insert("NOEVIA_WORKSPACE_HERMES_UPSTREAM", bad.into());
        let err = Config::from_lookup(|k| env.get(k).cloned()).err().unwrap();
        assert!(
            err.contains("NOEVIA_WORKSPACE_HERMES_UPSTREAM"),
            "{bad}: {err}"
        );
    }
    // Blank is off, as unset.
    let mut env: HashMap<&str, String> = HashMap::from(base);
    env.insert("NOEVIA_WORKSPACE_HERMES_UPSTREAM", "  ".into());
    assert!(Config::from_lookup(|k| env.get(k).cloned())
        .unwrap()
        .workspace_hermes
        .is_none());
}

// ---- Hermes: prefix header, bearer, WebSocket relay, SSE, 502 ----

pub(crate) const TOKEN: &str = "t0ken-0123456789-0123456789-0123456789-abcdef";

pub(crate) fn token_file(dir: &Path) -> std::path::PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let p = dir.join("hermes.token");
    std::fs::write(&p, format!("{TOKEN}\n")).unwrap();
    std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o600)).unwrap();
    p
}

type BodyOut = http_body_util::combinators::BoxBody<Bytes, std::convert::Infallible>;

/// A stand-in Hermes dashboard: records every request; `/sse` streams one event, waits for `release`,
/// then a second; `/ws` and `/api/ws` complete a WebSocket handshake and echo the bytes upper-cased;
/// `/ws-denied` answers an upgrade with 401; the socket-ticket route answers the deployment token with
/// a ticket (`profile=missing` and `profile=junk` make it fail).
pub(crate) async fn hermes_standin(release: Arc<tokio::sync::Notify>) -> (SocketAddr, Seen) {
    let seen: Seen = Arc::default();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let s = Arc::clone(&seen);
    tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                return;
            };
            let (s, release) = (Arc::clone(&s), Arc::clone(&release));
            tokio::spawn(async move {
                let svc = hyper::service::service_fn(move |mut r: Request<Incoming>| {
                    let (s, release) = (Arc::clone(&s), Arc::clone(&release));
                    async move {
                        let path = r.uri().path_and_query().unwrap().as_str().to_string();
                        let headers: HashMap<String, String> = r
                            .headers()
                            .iter()
                            .map(|(k, v)| (k.to_string(), v.to_str().unwrap_or("").to_string()))
                            .collect();
                        s.lock().unwrap().push((path.clone(), headers));
                        let res: Response<BodyOut> = if path == "/sse" {
                            let (mut tx, body) = http_body_util::channel::Channel::<Bytes>::new(4);
                            tokio::spawn(async move {
                                let _ = tx.send_data(Bytes::from_static(b"data: one\n\n")).await;
                                release.notified().await;
                                let _ = tx.send_data(Bytes::from_static(b"data: two\n\n")).await;
                            });
                            Response::builder()
                                .header("content-type", "text/event-stream")
                                .body(body.boxed())
                                .unwrap()
                        } else if path.starts_with("/api/webapp/socket-ticket?") {
                            let signed = r
                                .headers()
                                .get("authorization")
                                .is_some_and(|v| v == format!("Bearer {TOKEN}").as_str());
                            let (status, body): (u16, &[u8]) = if !signed {
                                (401, b"no")
                            } else if path.contains("profile=missing") {
                                (404, br#"{"ticket":"tkt-on-a-404"}"#)
                            } else if path.contains("profile=junk") {
                                (200, b"<html>")
                            } else {
                                (200, br#"{"ticket":"tkt-1","ttl_seconds":30}"#)
                            };
                            Response::builder()
                                .status(status)
                                .body(Full::new(Bytes::from_static(body)).boxed())
                                .unwrap()
                        } else if ["/ws", "/api/ws"]
                            .iter()
                            .any(|p| path == *p || path.starts_with(&format!("{p}?")))
                        {
                            let on = hyper::upgrade::on(&mut r);
                            tokio::spawn(async move {
                                use tokio::io::{AsyncReadExt, AsyncWriteExt};
                                let Ok(up) = on.await else { return };
                                let mut io = hyper_util::rt::TokioIo::new(up);
                                let mut buf = [0u8; 256];
                                while let Ok(n) = io.read(&mut buf).await {
                                    if n == 0 {
                                        return;
                                    }
                                    let up = buf[..n].to_ascii_uppercase();
                                    if io.write_all(&up).await.is_err() {
                                        return;
                                    }
                                }
                            });
                            Response::builder()
                                .status(101)
                                .header("connection", "upgrade")
                                .header("upgrade", "websocket")
                                .header("sec-websocket-accept", "stand-in-accept")
                                .body(Full::new(Bytes::new()).boxed())
                                .unwrap()
                        } else if path == "/api/status" {
                            Response::builder()
                                .header("content-type", "application/json")
                                .header("set-cookie", "hermes_session_at=x; Path=/")
                                .body(
                                    Full::new(Bytes::from_static(
                                        br#"{"auth_required":true,"auth_providers":["session-token"],"auth_flows":["cookie"],"version":"1.0.4","components":{"dashboard":"up"}}"#,
                                    ))
                                    .boxed(),
                                )
                                .unwrap()
                        } else if path == "/ws-denied" {
                            Response::builder()
                                .status(401)
                                .body(Full::new(Bytes::from_static(b"no")).boxed())
                                .unwrap()
                        } else {
                            Response::builder()
                                .body(Full::new(Bytes::from_static(b"ok")).boxed())
                                .unwrap()
                        };
                        Ok::<_, std::convert::Infallible>(res)
                    }
                });
                let _ = hyper::server::conn::http1::Builder::new()
                    .serve_connection(hyper_util::rt::TokioIo::new(stream), svc)
                    .with_upgrades()
                    .await;
            });
        }
    });
    (addr, seen)
}

/// A WebSocket handshake over a raw socket; returns the status, the response head and the socket.
pub(crate) async fn ws_open(
    addr: SocketAddr,
    path: &str,
    extra: &[(&str, &str)],
) -> (u16, String, TcpStream) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut s = TcpStream::connect(addr).await.unwrap();
    let mut req = format!(
        "GET {path} HTTP/1.1\r\nhost: front.test\r\nconnection: Upgrade\r\nupgrade: websocket\r\n\
         sec-websocket-key: dGhlIHNhbXBsZSBub25jZQ==\r\nsec-websocket-version: 13\r\n"
    );
    for (k, v) in extra {
        req.push_str(&format!("{k}: {v}\r\n"));
    }
    req.push_str("\r\n");
    s.write_all(req.as_bytes()).await.unwrap();
    let mut head = Vec::new();
    let mut b = [0u8; 1];
    while !head.ends_with(b"\r\n\r\n") {
        let n = tokio::time::timeout(std::time::Duration::from_secs(5), s.read(&mut b))
            .await
            .expect("handshake answer")
            .unwrap();
        assert_eq!(n, 1, "closed before the head ended: {head:?}");
        head.push(b[0]);
    }
    let head = String::from_utf8(head).unwrap().to_ascii_lowercase();
    let status = head.split(' ').nth(1).unwrap().parse().unwrap();
    (status, head, s)
}

pub(crate) const OWN: (&str, &str) = ("origin", "http://front.test");

#[tokio::test]
async fn hermes_is_told_its_prefix_and_given_its_own_token_and_nothing_of_noevia() {
    let data = tempfile::tempdir().unwrap();
    seed(data.path());
    let tf = token_file(data.path());
    let (n8n, n8n_seen) = workspace().await;
    let (hermes, seen) = hermes_standin(Arc::default()).await;
    let front = front_full(data.path(), Some(n8n), Some(hermes), Some(&tf)).await;

    // Refused callers never cause a request, so the token never leaves the front for them.
    assert_eq!(call(front, "GET", "/app/hermes/", &[]).await.0, 401);
    assert_eq!(
        call(front, "GET", "/app/hermes/", &[("cookie", MEMBER)])
            .await
            .0,
        403
    );
    assert!(seen.lock().unwrap().is_empty());

    let ok = call(
        front,
        "GET",
        "/app/hermes/sessions",
        &[
            ("cookie", ADMIN),
            ("authorization", "Bearer from-the-browser"),
            ("x-forwarded-prefix", "/evil"),
        ],
    )
    .await;
    assert_eq!(ok.0, 200);
    {
        let seen = seen.lock().unwrap();
        let (path, h) = &seen[0];
        assert_eq!(path, "/sessions");
        assert_eq!(
            h.get("authorization").map(String::as_str),
            Some(&*format!("Bearer {TOKEN}"))
        );
        assert_eq!(
            h.get("x-forwarded-prefix").map(String::as_str),
            Some("/app/hermes")
        );
        assert!(
            !h.get("cookie").is_some_and(|c| c.contains("cowork_")),
            "{h:?}"
        );
        assert!(!h.keys().any(|k| k.starts_with("x-noevia-")));
    }
    // Nothing of it comes back to the browser, and n8n gets neither the token nor the prefix.
    let blob = format!("{:?} {}", ok.1, ok.2);
    assert!(!blob.contains(TOKEN), "the token reached the browser");
    let _ = call(front, "GET", "/app/n8n/rest/settings", &[("cookie", ADMIN)]).await;
    let n8n_seen = n8n_seen.lock().unwrap();
    assert!(!n8n_seen[0].1.contains_key("x-forwarded-prefix"));
    assert!(!n8n_seen[0].1.contains_key("authorization"));
}

#[tokio::test]
async fn a_hermes_that_is_down_is_a_502_for_the_owner_and_never_leaks_to_others() {
    let data = tempfile::tempdir().unwrap();
    seed(data.path());
    let dead = {
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        l.local_addr().unwrap()
    }; // closed again: nothing listens there
    let front = front_with(data.path(), None, Some(dead)).await;
    assert_eq!(call(front, "GET", "/app/hermes/", &[]).await.0, 401);
    assert_eq!(
        call(front, "GET", "/app/hermes/", &[("cookie", MEMBER)])
            .await
            .0,
        403
    );
    let down = call(front, "GET", "/app/hermes/", &[("cookie", ADMIN)]).await;
    assert_eq!(down.0, 502);
    assert!(down.2.contains("not answering"), "{}", down.2);
    // A websocket to a Hermes that is down is a 502 too, and frees its slot.
    for _ in 0..(8 + 2) {
        let (st, _, _) = ws_open(front, "/app/hermes/ws", &[("cookie", ADMIN), OWN]).await;
        assert_eq!(st, 502);
    }
}

#[tokio::test]
async fn server_sent_events_arrive_event_by_event() {
    let data = tempfile::tempdir().unwrap();
    seed(data.path());
    let release = Arc::new(tokio::sync::Notify::new());
    let (hermes, _) = hermes_standin(Arc::clone(&release)).await;
    let front = front_with(data.path(), None, Some(hermes)).await;

    let stream = TcpStream::connect(front).await.unwrap();
    let (mut send, conn) =
        hyper::client::conn::http1::handshake(hyper_util::rt::TokioIo::new(stream))
            .await
            .unwrap();
    tokio::spawn(conn);
    let req = Request::builder()
        .uri("/app/hermes/sse")
        .header("host", "front.test")
        .header("cookie", ADMIN)
        .body(Full::new(Bytes::new()).boxed())
        .unwrap();
    let mut res = send.send_request(req).await.unwrap();
    assert_eq!(res.status(), 200);
    assert_eq!(
        res.headers().get("content-type").unwrap(),
        "text/event-stream"
    );
    let wait = std::time::Duration::from_secs(5);
    // The first event reaches the browser while the upstream is still holding the second back.
    let one = tokio::time::timeout(wait, res.body_mut().frame())
        .await
        .expect("first event before the stream ends")
        .unwrap()
        .unwrap();
    assert_eq!(
        one.into_data().unwrap(),
        Bytes::from_static(b"data: one\n\n")
    );
    release.notify_one();
    let two = tokio::time::timeout(wait, res.body_mut().frame())
        .await
        .expect("second event")
        .unwrap()
        .unwrap();
    assert_eq!(
        two.into_data().unwrap(),
        Bytes::from_static(b"data: two\n\n")
    );
}

#[tokio::test]
async fn the_owner_gets_a_hermes_websocket_and_nobody_else_does() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let data = tempfile::tempdir().unwrap();
    seed(data.path());
    let tf = token_file(data.path());
    let (n8n, n8n_seen) = workspace().await;
    let (hermes, seen) = hermes_standin(Arc::default()).await;
    let front = front_full(data.path(), Some(n8n), Some(hermes), Some(&tf)).await;

    // No session: 401. A member: 403. Neither reaches Hermes.
    assert_eq!(ws_open(front, "/app/hermes/ws", &[OWN]).await.0, 401);
    assert_eq!(
        ws_open(front, "/app/hermes/ws", &[("cookie", MEMBER), OWN])
            .await
            .0,
        403
    );
    // The owner's session from another site, or without an Origin, or with a foreign one: 403.
    for extra in [
        vec![("cookie", ADMIN)],
        vec![("cookie", ADMIN), ("origin", "https://evil.test")],
        vec![("cookie", ADMIN), ("origin", "http://front.test.evil.test")],
        vec![("cookie", ADMIN), OWN, ("sec-fetch-site", "cross-site")],
    ] {
        let (st, _, _) = ws_open(front, "/app/hermes/ws", &extra).await;
        assert_eq!(st, 403, "{extra:?}");
    }
    assert!(seen.lock().unwrap().is_empty(), "nothing reached Hermes");

    // The owner, from this site: a 101, and bytes pass both ways.
    let (st, head, mut sock) = ws_open(
        front,
        "/app/hermes/ws",
        &[("cookie", ADMIN), OWN, ("sec-fetch-site", "same-origin")],
    )
    .await;
    assert_eq!(st, 101, "{head}");
    assert!(
        head.contains("sec-websocket-accept: stand-in-accept"),
        "{head}"
    );
    sock.write_all(b"hello").await.unwrap();
    let mut got = [0u8; 5];
    tokio::time::timeout(std::time::Duration::from_secs(5), sock.read_exact(&mut got))
        .await
        .expect("echo")
        .unwrap();
    assert_eq!(&got, b"HELLO");
    {
        let seen = seen.lock().unwrap();
        assert_eq!(seen.len(), 1);
        let (path, h) = &seen[0];
        assert_eq!(path, "/ws");
        assert_eq!(h.get("upgrade").map(String::as_str), Some("websocket"));
        assert_eq!(
            h.get("origin").map(String::as_str),
            Some("http://front.test")
        );
        assert_eq!(
            h.get("authorization").map(String::as_str),
            Some(&*format!("Bearer {TOKEN}"))
        );
        assert_eq!(
            h.get("x-forwarded-prefix").map(String::as_str),
            Some("/app/hermes")
        );
        assert_eq!(
            h.get("cookie").map(String::as_str),
            Some("n8n-auth=wk"),
            "no cowork_* cookie"
        );
    }
    drop(sock);

    // Hermes refusing the upgrade is its own answer, not a 101.
    let (st, _, _) = ws_open(front, "/app/hermes/ws-denied", &[("cookie", ADMIN), OWN]).await;
    assert_eq!(st, 401);
    // Not a complete handshake (no key), and the n8n workspace, stay plain HTTP only.
    let up = call(
        front,
        "GET",
        "/app/hermes/ws",
        &[
            ("cookie", ADMIN),
            ("connection", "upgrade"),
            ("upgrade", "websocket"),
            OWN,
        ],
    )
    .await;
    assert_eq!(up.0, 501);
    let (st, _, _) = ws_open(front, "/app/n8n/rest/push", &[("cookie", ADMIN), OWN]).await;
    assert_eq!(st, 501);
    assert!(n8n_seen.lock().unwrap().is_empty());
}

#[tokio::test]
async fn the_hermes_token_file_needs_its_upstream_and_a_private_file() {
    use std::os::unix::fs::PermissionsExt;
    let data = tempfile::tempdir().unwrap();
    let tf = token_file(data.path());
    let base = |extra: &[(&'static str, String)]| {
        let mut env: HashMap<&str, String> = HashMap::from([
            ("NOEVIA_LEGACY_UPSTREAM", "http://127.0.0.1:9".to_string()),
            ("UI_DATA_DIR", data.path().display().to_string()),
            ("PUBLIC_ORIGIN", "http://127.0.0.1:18021".to_string()),
        ]);
        for (k, v) in extra {
            env.insert(k, v.clone());
        }
        Config::from_lookup(|k| env.get(k).cloned())
    };
    let file = tf.display().to_string();
    let up = (
        "NOEVIA_WORKSPACE_HERMES_UPSTREAM",
        "http://hermes:9119".to_string(),
    );
    let tok = ("NOEVIA_WORKSPACE_HERMES_TOKEN_FILE", file.clone());
    assert!(base(&[up.clone(), tok.clone()]).is_ok());
    // A token without a Hermes to send it to.
    let err = base(std::slice::from_ref(&tok)).err().unwrap();
    assert!(err.contains("NOEVIA_WORKSPACE_HERMES_TOKEN_FILE"), "{err}");
    // A file others can read.
    std::fs::set_permissions(&tf, std::fs::Permissions::from_mode(0o644)).unwrap();
    let err = base(&[up, tok]).err().unwrap();
    assert!(
        err.contains("NOEVIA_WORKSPACE_HERMES_TOKEN_FILE") && !err.contains(TOKEN),
        "{err}"
    );
}

#[tokio::test]
async fn an_open_hermes_websocket_closes_when_the_owner_session_is_revoked() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let data = tempfile::tempdir().unwrap();
    seed(data.path());
    let tf = token_file(data.path());
    let (hermes, _seen) = hermes_standin(Arc::default()).await;
    // Re-check every 100 ms instead of every 60 s.
    let front = front_x(data.path(), None, Some(hermes), Some(&tf), Some(100)).await;
    let extra = [("cookie", ADMIN), OWN, ("sec-fetch-site", "same-origin")];
    let (st, head, mut sock) = ws_open(front, "/app/hermes/ws", &extra).await;
    assert_eq!(st, 101, "{head}");

    // While the session is valid the socket outlives several re-checks and still carries bytes.
    tokio::time::sleep(std::time::Duration::from_millis(450)).await;
    sock.write_all(b"hello").await.unwrap();
    let mut got = [0u8; 5];
    tokio::time::timeout(std::time::Duration::from_secs(5), sock.read_exact(&mut got))
        .await
        .expect("echo after several re-checks")
        .unwrap();
    assert_eq!(&got, b"HELLO");

    // Revoke the owner's session (as sign-out or an admin revoke does): the socket must close on its own.
    let db = Connection::open(data.path().join("cowork.db")).unwrap();
    db.busy_timeout(std::time::Duration::from_secs(5)).unwrap();
    let gone = db
        .execute(
            "DELETE FROM sessions WHERE id_hash=?1",
            [hex("admin-token")],
        )
        .unwrap();
    assert_eq!(gone, 1, "the owner's session row was revoked");
    let mut buf = [0u8; 16];
    let closed = tokio::time::timeout(std::time::Duration::from_secs(3), async {
        loop {
            match sock.read(&mut buf).await {
                Ok(0) | Err(_) => return,
                Ok(_) => {}
            }
        }
    })
    .await;
    assert!(
        closed.is_ok(),
        "the socket closed within the re-check interval"
    );
    // A new socket with the revoked session is refused at the gate too.
    assert_eq!(ws_open(front, "/app/hermes/ws", &extra).await.0, 401);
}

#[tokio::test]
async fn the_websocket_recheck_interval_must_be_sane() {
    let data = tempfile::tempdir().unwrap();
    let base = |ms: &str| -> HashMap<&'static str, String> {
        [
            ("NOEVIA_LEGACY_UPSTREAM", "http://127.0.0.1:9".to_string()),
            ("UI_PORT", "1".to_string()),
            ("UI_DATA_DIR", data.path().display().to_string()),
            (
                "NOEVIA_WEB_DIST",
                data.path().join("dist").display().to_string(),
            ),
            ("PUBLIC_ORIGIN", "http://127.0.0.1:18021".to_string()),
            ("NOEVIA_WORKSPACE_HERMES_WS_RECHECK_MS", ms.to_string()),
        ]
        .into_iter()
        .collect()
    };
    for bad in ["1", "9", "3600001", "soon"] {
        let env = base(bad);
        let err = Config::from_lookup(|k| env.get(k).cloned())
            .err()
            .unwrap_or_else(|| panic!("{bad} is refused"));
        assert!(
            err.contains("NOEVIA_WORKSPACE_HERMES_WS_RECHECK_MS"),
            "{bad}: {err}"
        );
    }
    for good in ["10", "100", "3600000"] {
        let env = base(good);
        let cfg = Config::from_lookup(|k| env.get(k).cloned()).unwrap();
        assert_eq!(
            cfg.workspace_ws_recheck,
            std::time::Duration::from_millis(good.parse().unwrap())
        );
    }
}

const N8N_EMAIL: &str = "owner@example.test";
const N8N_PASS: &str = "ServerOnly-Random-Owner-Pass-9876";

fn n8n_login_file(dir: &Path, email: &str, password: &str) -> std::path::PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let p = dir.join("n8n-owner-login.json");
    let body = serde_json::json!({ "email": email, "password": password }).to_string();
    std::fs::write(&p, body).unwrap();
    std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o600)).unwrap();
    p
}

async fn front_n8n_login(data: &Path, upstream: SocketAddr, login_file: &Path) -> SocketAddr {
    let mut env: HashMap<&str, String> = HashMap::new();
    env.insert("NOEVIA_LEGACY_UPSTREAM", "http://127.0.0.1:9".into());
    env.insert("UI_PORT", "1".into());
    env.insert("UI_DATA_DIR", data.display().to_string());
    env.insert("NOEVIA_WEB_DIST", data.join("dist").display().to_string());
    env.insert("PUBLIC_ORIGIN", "http://127.0.0.1:18021".into());
    env.insert(
        "NOEVIA_WORKSPACE_N8N_UPSTREAM",
        format!("http://{upstream}"),
    );
    env.insert(
        "NOEVIA_WORKSPACE_N8N_LOGIN_FILE",
        login_file.display().to_string(),
    );
    let app = noevia_server::App::new(Config::from_lookup(|k| env.get(k).cloned()).unwrap());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(serve(
        listener,
        app,
        Limits::default(),
        std::future::pending(),
    ));
    addr
}

struct MockN8nState {
    expected_email: String,
    expected_pass: String,
    valid_token: String,
    next_seq: u32,
    login_posts: u32,
    login_saw_browser_id: bool,
    seen_cookies: Vec<(String, Option<String>)>,
    emit_refresh_on_next: Option<String>,
}

async fn auth_n8n(
    expected_email: &str,
    expected_pass: &str,
) -> (SocketAddr, Arc<Mutex<MockN8nState>>) {
    let state = Arc::new(Mutex::new(MockN8nState {
        expected_email: expected_email.to_string(),
        expected_pass: expected_pass.to_string(),
        valid_token: String::new(),
        next_seq: 0,
        login_posts: 0,
        login_saw_browser_id: false,
        seen_cookies: Vec::new(),
        emit_refresh_on_next: None,
    }));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let st = Arc::clone(&state);
    tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                return;
            };
            let st = Arc::clone(&st);
            tokio::spawn(async move {
                let svc = hyper::service::service_fn(move |r: Request<Incoming>| {
                    let st = Arc::clone(&st);
                    async move {
                        let method = r.method().clone();
                        let path = r.uri().path_and_query().unwrap().as_str().to_string();
                        let cookie_hdr = r
                            .headers()
                            .get("cookie")
                            .and_then(|v| v.to_str().ok())
                            .map(str::to_string);
                        let has_browser_id = r.headers().contains_key("browser-id");
                        let body = r.into_body().collect().await.unwrap().to_bytes();

                        if method == hyper::Method::POST
                            && (path == "/rest/login" || path == "/rest/login/")
                        {
                            let mut g = st.lock().unwrap();
                            g.login_posts += 1;
                            if path == "/rest/login/" {
                                g.seen_cookies.push((path.clone(), cookie_hdr.clone()));
                            }
                            if has_browser_id {
                                g.login_saw_browser_id = true;
                            }
                            let parsed: serde_json::Value =
                                serde_json::from_slice(&body).unwrap_or_default();
                            let email_ok =
                                parsed.get("emailOrLdapLoginId").and_then(|v| v.as_str())
                                    == Some(g.expected_email.as_str());
                            let pass_ok = parsed.get("password").and_then(|v| v.as_str())
                                == Some(g.expected_pass.as_str());
                            if email_ok && pass_ok {
                                g.next_seq += 1;
                                let tok = format!("jwt-tok-{}", g.next_seq);
                                g.valid_token = tok.clone();
                                let res = Response::builder()
                                    .status(200)
                                    .header(
                                        "set-cookie",
                                        format!(
                                            "n8n-auth={tok}; Max-Age=604800; Path=/; HttpOnly; Secure; SameSite=Strict"
                                        ),
                                    )
                                    .body(Full::new(Bytes::from_static(b"{\"data\":{\"id\":\"owner\"}}")))
                                    .unwrap();
                                return Ok::<_, std::convert::Infallible>(res);
                            }
                            let res = Response::builder()
                                .status(401)
                                .body(Full::new(Bytes::from_static(
                                    b"{\"message\":\"Wrong username or password\"}",
                                )))
                                .unwrap();
                            return Ok(res);
                        }

                        let mut g = st.lock().unwrap();
                        g.seen_cookies.push((path.clone(), cookie_hdr.clone()));
                        if path == "/healthz"
                            || path == "/healthz/"
                            || path == "/%68ealthz"
                            || path.starts_with("/webhook/")
                            || path.starts_with("/%77ebhook/")
                        {
                            let res = Response::builder()
                                .status(200)
                                .body(Full::new(Bytes::from_static(b"{\"status\":\"ok\"}")))
                                .unwrap();
                            return Ok(res);
                        }
                        if path == "/rest/always-401" {
                            let res = Response::builder()
                                .status(401)
                                .header(
                                    "set-cookie",
                                    "n8n-auth=; Path=/; Expires=Thu, 01 Jan 1970 00:00:00 GMT",
                                )
                                .body(Full::new(Bytes::from_static(
                                    b"{\"message\":\"Unauthorized\"}",
                                )))
                                .unwrap();
                            return Ok(res);
                        }
                        let want = format!("n8n-auth={}", g.valid_token);
                        let authed = !g.valid_token.is_empty()
                            && cookie_hdr
                                .as_deref()
                                .is_some_and(|c| c.split(';').any(|p| p.trim() == want));
                        if !authed {
                            let res = Response::builder()
                                .status(401)
                                .header(
                                    "set-cookie",
                                    "n8n-auth=; Path=/; Expires=Thu, 01 Jan 1970 00:00:00 GMT",
                                )
                                .body(Full::new(Bytes::from_static(
                                    b"{\"message\":\"Unauthorized\"}",
                                )))
                                .unwrap();
                            return Ok(res);
                        }
                        let mut b = Response::builder()
                            .status(200)
                            .header("set-cookie", "n8n-ui=dark; Path=/");
                        if let Some(refreshed) = g.emit_refresh_on_next.take() {
                            g.valid_token = refreshed.clone();
                            b = b.header(
                                "set-cookie",
                                format!("n8n-auth={refreshed}; Max-Age=604800; Path=/; HttpOnly; Secure"),
                            );
                        }
                        let body_out = format!("authed:{}", g.valid_token);
                        Ok(b.body(Full::new(Bytes::from(body_out))).unwrap())
                    }
                });
                let _ = hyper::server::conn::http1::Builder::new()
                    .serve_connection(hyper_util::rt::TokioIo::new(stream), svc)
                    .await;
            });
        }
    });
    (addr, state)
}

async fn call_with_body(
    addr: SocketAddr,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: &str,
) -> Reply {
    let stream = TcpStream::connect(addr).await.unwrap();
    let (mut send, conn) =
        hyper::client::conn::http1::handshake(hyper_util::rt::TokioIo::new(stream))
            .await
            .unwrap();
    tokio::spawn(conn);
    let mut b = Request::builder()
        .method(method)
        .uri(path)
        .header("host", "front.test");
    for (k, v) in headers {
        b = b.header(*k, *v);
    }
    let res = send
        .send_request(
            b.body(Full::new(Bytes::from(body.to_owned())).boxed())
                .unwrap(),
        )
        .await
        .unwrap();
    let status = res.status().as_u16();
    let mut h: HashMap<String, Vec<String>> = HashMap::new();
    for (k, v) in res.headers() {
        h.entry(k.to_string())
            .or_default()
            .push(v.to_str().unwrap().to_string());
    }
    let text =
        String::from_utf8(res.into_body().collect().await.unwrap().to_bytes().to_vec()).unwrap();
    (status, h, text)
}

#[test]
fn n8n_login_file_needs_its_upstream_and_a_private_file() {
    use std::os::unix::fs::PermissionsExt;
    let data = tempfile::tempdir().unwrap();
    let lf = n8n_login_file(data.path(), N8N_EMAIL, N8N_PASS);
    let base = |extra: &[(&'static str, String)]| {
        let mut env: HashMap<&str, String> = HashMap::from([
            ("NOEVIA_LEGACY_UPSTREAM", "http://127.0.0.1:9".to_string()),
            ("UI_DATA_DIR", data.path().display().to_string()),
            ("PUBLIC_ORIGIN", "http://127.0.0.1:18021".to_string()),
        ]);
        for (k, v) in extra {
            env.insert(k, v.clone());
        }
        Config::from_lookup(|k| env.get(k).cloned())
    };
    let file = lf.display().to_string();
    let up = (
        "NOEVIA_WORKSPACE_N8N_UPSTREAM",
        "http://n8n:5678".to_string(),
    );
    let login = ("NOEVIA_WORKSPACE_N8N_LOGIN_FILE", file);
    assert!(base(&[up.clone(), login.clone()]).is_ok());
    // Login file without n8n upstream is refused.
    let err = base(std::slice::from_ref(&login)).err().unwrap();
    assert!(err.contains("NOEVIA_WORKSPACE_N8N_LOGIN_FILE"), "{err}");
    // Group/world-readable login file is refused without leaking secret.
    std::fs::set_permissions(&lf, std::fs::Permissions::from_mode(0o644)).unwrap();
    let err = base(&[up, login]).err().unwrap();
    assert!(
        err.contains("NOEVIA_WORKSPACE_N8N_LOGIN_FILE")
            && !err.contains(N8N_PASS)
            && !err.contains(N8N_EMAIL),
        "{err}"
    );
}

#[tokio::test]
async fn n8n_auto_login_signs_in_owner_caches_cookie_and_never_exposes_it() {
    let data = tempfile::tempdir().unwrap();
    seed(data.path());
    let lf = n8n_login_file(data.path(), N8N_EMAIL, N8N_PASS);
    let (up, st) = auth_n8n(N8N_EMAIL, N8N_PASS).await;
    let front = front_n8n_login(data.path(), up, &lf).await;

    // Anonymous and member requests are refused before touching n8n or the login bridge.
    assert_eq!(call(front, "GET", "/app/n8n/rest/login", &[]).await.0, 401);
    assert_eq!(
        call(front, "GET", "/app/n8n/rest/login", &[("cookie", MEMBER)])
            .await
            .0,
        403
    );
    {
        let g = st.lock().unwrap();
        assert_eq!(g.login_posts, 0, "no login attempted for anon/member");
        assert!(g.seen_cookies.is_empty());
    }

    // Owner request (even carrying a stale n8n-auth cookie from an old browser session) lands signed in.
    let r1 = call(
        front,
        "GET",
        "/app/n8n/rest/login",
        &[
            (
                "cookie",
                "cowork_session=admin-token; n8n-auth=stale-old; n8n-browserId=b1",
            ),
            ("browser-id", "tab-123"),
        ],
    )
    .await;
    assert_eq!((r1.0, r1.2.as_str()), (200, "authed:jwt-tok-1"));
    // n8n-auth must never reach the browser; non-auth cookies still get pinned.
    let set_cookies = r1.1.get("set-cookie").cloned().unwrap_or_default();
    assert!(
        !set_cookies
            .iter()
            .any(|c| c.to_ascii_lowercase().contains("n8n-auth")),
        "n8n-auth must not leak to browser: {set_cookies:?}"
    );
    assert!(
        set_cookies
            .iter()
            .any(|c| c.starts_with("n8n-ui=dark;") && c.contains("Path=/app/n8n/")),
        "non-auth cookies stay pinned: {set_cookies:?}"
    );

    // Subsequent requests reuse the cached session (no extra POST /rest/login).
    let r2 = call(
        front,
        "GET",
        "/app/n8n/rest/workflows",
        &[("cookie", "cowork_session=admin-token")],
    )
    .await;
    assert_eq!((r2.0, r2.2.as_str()), (200, "authed:jwt-tok-1"));
    {
        let g = st.lock().unwrap();
        assert_eq!(g.login_posts, 1, "cached after first login");
        assert!(!g.login_saw_browser_id, "bridge login must omit browser-id");
        let first_cookie = g.seen_cookies[0].1.as_deref().unwrap_or("");
        assert!(!first_cookie.contains("stale-old"), "stale cookie stripped");
        assert!(first_cookie.contains("n8n-browserId=b1"));
        assert!(first_cookie.contains("n8n-auth=jwt-tok-1"));
    }

    // Concurrent cold-start requests perform single-flight login (1 POST /rest/login).
    let (up2, st2) = auth_n8n(N8N_EMAIL, N8N_PASS).await;
    let front2 = front_n8n_login(data.path(), up2, &lf).await;
    let mut handles = Vec::new();
    for _ in 0..5 {
        handles.push(tokio::spawn(async move {
            call(
                front2,
                "GET",
                "/app/n8n/rest/workflows",
                &[("cookie", "cowork_session=admin-token")],
            )
            .await
        }));
    }
    for h in handles {
        let r = h.await.unwrap();
        assert_eq!(r.0, 200);
    }
    assert_eq!(st2.lock().unwrap().login_posts, 1, "single-flight login");
}

#[tokio::test]
async fn n8n_auto_login_recovers_from_401_and_adopts_refreshed_cookie() {
    tokio::time::pause();
    let data = tempfile::tempdir().unwrap();
    seed(data.path());
    let lf = n8n_login_file(data.path(), N8N_EMAIL, N8N_PASS);
    let (up, st) = auth_n8n(N8N_EMAIL, N8N_PASS).await;
    let front = front_n8n_login(data.path(), up, &lf).await;

    let r1 = call(
        front,
        "GET",
        "/app/n8n/rest/login",
        &[("cookie", "cowork_session=admin-token")],
    )
    .await;
    assert_eq!((r1.0, r1.2.as_str()), (200, "authed:jwt-tok-1"));

    // Advance past N8N_MIN_RELOGIN_INTERVAL (15s), then simulate upstream invalidating the
    // current JWT (e.g. n8n restart): next GET gets 401 on jwt-tok-1, bridge re-logs in once
    // and retries seamlessly.
    tokio::time::advance(std::time::Duration::from_secs(16)).await;
    st.lock().unwrap().valid_token = "invalidated".to_string();
    let r2 = call(
        front,
        "GET",
        "/app/n8n/rest/workflows",
        &[("cookie", "cowork_session=admin-token")],
    )
    .await;
    assert_eq!((r2.0, r2.2.as_str()), (200, "authed:jwt-tok-2"));
    assert_eq!(st.lock().unwrap().login_posts, 2);

    // Simulate n8n rotating the JWT via Set-Cookie on a normal 200 response:
    // proxy adopts it and strips n8n-auth from the browser response.
    st.lock().unwrap().emit_refresh_on_next = Some("jwt-refreshed-99".to_string());
    let r3 = call(
        front,
        "GET",
        "/app/n8n/rest/workflows",
        &[("cookie", "cowork_session=admin-token")],
    )
    .await;
    assert_eq!((r3.0, r3.2.as_str()), (200, "authed:jwt-refreshed-99"));
    assert!(
        !r3.1
            .get("set-cookie")
            .cloned()
            .unwrap_or_default()
            .iter()
            .any(|c| c.to_ascii_lowercase().contains("n8n-auth")),
        "refreshed n8n-auth stays server-side"
    );
    let r4 = call(
        front,
        "GET",
        "/app/n8n/rest/workflows",
        &[("cookie", "cowork_session=admin-token")],
    )
    .await;
    assert_eq!((r4.0, r4.2.as_str()), (200, "authed:jwt-refreshed-99"));
    assert_eq!(
        st.lock().unwrap().login_posts,
        2,
        "no extra login needed after refresh"
    );
}

#[tokio::test]
async fn n8n_auto_login_skips_workflow_pages_healthz_and_explicit_login_post() {
    let data = tempfile::tempdir().unwrap();
    seed(data.path());
    let lf = n8n_login_file(data.path(), N8N_EMAIL, N8N_PASS);
    let (up, st) = auth_n8n(N8N_EMAIL, N8N_PASS).await;
    let front = front_n8n_login(data.path(), up, &lf).await;

    let h = call(
        front,
        "GET",
        "/app/n8n/healthz",
        &[("cookie", "cowork_session=admin-token")],
    )
    .await;
    assert_eq!(h.0, 200);

    let wh = call(
        front,
        "GET",
        "/app/n8n/webhook/demo",
        &[(
            "cookie",
            "cowork_session=admin-token; n8n-auth=client-stale",
        )],
    )
    .await;
    assert_eq!(wh.0, 200);
    assert_eq!(
        first(&wh, "content-security-policy"),
        "sandbox allow-forms allow-scripts"
    );

    {
        let g = st.lock().unwrap();
        assert_eq!(
            g.login_posts, 0,
            "healthz and webhooks do not trigger auto-login"
        );
        let wh_cookie = g
            .seen_cookies
            .iter()
            .find(|(p, _)| p == "/webhook/demo")
            .and_then(|(_, c)| c.as_deref());
        assert!(
            wh_cookie.is_none(),
            "n8n-auth stripped from workflow pages: {wh_cookie:?}"
        );
    }

    // Explicit POST /app/n8n/rest/login with a wrong/old password is not bypassed and returns 401.
    let bad_login = call_with_body(
        front,
        "POST",
        "/app/n8n/rest/login",
        &[
            ("cookie", "cowork_session=admin-token"),
            ("origin", "http://127.0.0.1:18021"),
            ("sec-fetch-site", "same-origin"),
            ("content-type", "application/json"),
        ],
        r#"{"emailOrLdapLoginId":"owner@example.test","password":"old-password-should-fail"}"#,
    )
    .await;
    assert_eq!(bad_login.0, 401);
    assert_eq!(
        st.lock().unwrap().login_posts,
        1,
        "only the explicit POST hit /rest/login"
    );
}

#[tokio::test]
async fn n8n_auto_login_wrong_password_fails_closed_with_backoff() {
    let data = tempfile::tempdir().unwrap();
    seed(data.path());
    let lf = n8n_login_file(data.path(), N8N_EMAIL, "Wrong-Password-Not-Matching-N8n");
    let (up, st) = auth_n8n(N8N_EMAIL, N8N_PASS).await;
    let front = front_n8n_login(data.path(), up, &lf).await;

    let r1 = call(
        front,
        "GET",
        "/app/n8n/rest/login",
        &[("cookie", "cowork_session=admin-token")],
    )
    .await;
    assert_eq!(r1.0, 401);
    let r2 = call(
        front,
        "GET",
        "/app/n8n/rest/login",
        &[("cookie", "cowork_session=admin-token")],
    )
    .await;
    assert_eq!(r2.0, 401);
    assert_eq!(
        st.lock().unwrap().login_posts,
        1,
        "failed login backs off instead of hammering /rest/login"
    );
}

#[tokio::test]
async fn n8n_auto_login_repeated_and_parallel_401s_never_storm() {
    let data = tempfile::tempdir().unwrap();
    seed(data.path());
    let lf = n8n_login_file(data.path(), N8N_EMAIL, N8N_PASS);
    let (up, st) = auth_n8n(N8N_EMAIL, N8N_PASS).await;
    let front = front_n8n_login(data.path(), up, &lf).await;

    // 8 parallel GETs to a 401-returning endpoint must fire at most 1 POST /rest/login.
    let mut handles = Vec::new();
    for _ in 0..8 {
        handles.push(tokio::spawn(async move {
            call(
                front,
                "GET",
                "/app/n8n/rest/always-401",
                &[("cookie", "cowork_session=admin-token")],
            )
            .await
        }));
    }
    for h in handles {
        assert_eq!(h.await.unwrap().0, 401);
    }
    assert_eq!(
        st.lock().unwrap().login_posts,
        1,
        "parallel 401s must produce at most 1 login per interval"
    );

    // 6 sequential GETs to the same 401 endpoint inside the cooldown interval: still 1 login.
    for _ in 0..6 {
        let r = call(
            front,
            "GET",
            "/app/n8n/rest/always-401",
            &[("cookie", "cowork_session=admin-token")],
        )
        .await;
        assert_eq!(r.0, 401);
    }
    assert_eq!(
        st.lock().unwrap().login_posts,
        1,
        "repeated GET 401s must not bypass cooldown via acquire()"
    );

    // 6 sequential POSTs to the same 401 endpoint inside the cooldown interval: still 1 login.
    for _ in 0..6 {
        let r = call_with_body(
            front,
            "POST",
            "/app/n8n/rest/always-401",
            &[
                ("cookie", "cowork_session=admin-token"),
                ("origin", "http://127.0.0.1:18021"),
                ("sec-fetch-site", "same-origin"),
                ("content-type", "application/json"),
            ],
            "{}",
        )
        .await;
        assert_eq!(r.0, 401);
    }
    assert_eq!(
        st.lock().unwrap().login_posts,
        1,
        "repeated POST 401s must not bypass cooldown via acquire()"
    );
}

#[tokio::test]
async fn n8n_auto_login_skips_trailing_slash_login_and_percent_encoded_exclusions() {
    let data = tempfile::tempdir().unwrap();
    seed(data.path());
    let lf = n8n_login_file(data.path(), N8N_EMAIL, N8N_PASS);
    let (up, st) = auth_n8n(N8N_EMAIL, N8N_PASS).await;
    let front = front_n8n_login(data.path(), up, &lf).await;

    // L3: percent-encoded webhook and healthz paths skip auto-login and keep workflow sandbox CSP.
    let enc_wh = call(
        front,
        "GET",
        "/app/n8n/%77ebhook/demo",
        &[(
            "cookie",
            "cowork_session=admin-token; n8n-auth=client-stale",
        )],
    )
    .await;
    assert_eq!(enc_wh.0, 200);
    assert_eq!(
        first(&enc_wh, "content-security-policy"),
        "sandbox allow-forms allow-scripts"
    );

    let enc_hz = call(
        front,
        "GET",
        "/app/n8n/%68ealthz",
        &[("cookie", "cowork_session=admin-token")],
    )
    .await;
    assert_eq!(enc_hz.0, 200);

    let slash_hz = call(
        front,
        "GET",
        "/app/n8n/healthz/",
        &[("cookie", "cowork_session=admin-token")],
    )
    .await;
    assert_eq!(slash_hz.0, 200);

    {
        let g = st.lock().unwrap();
        assert_eq!(
            g.login_posts, 0,
            "encoded webhook/healthz must not trigger auto-login"
        );
        for (path, cookie) in &g.seen_cookies {
            assert!(
                cookie.is_none(),
                "n8n-auth must not reach excluded path {path}: {cookie:?}"
            );
        }
    }

    // M2: POST /app/n8n/rest/login/ (trailing slash) must skip injection and return n8n's 401.
    let trailing_bad = call_with_body(
        front,
        "POST",
        "/app/n8n/rest/login/",
        &[
            (
                "cookie",
                "cowork_session=admin-token; n8n-auth=client-stale",
            ),
            ("origin", "http://127.0.0.1:18021"),
            ("sec-fetch-site", "same-origin"),
            ("content-type", "application/json"),
        ],
        r#"{"emailOrLdapLoginId":"owner@example.test","password":"old-password-should-fail"}"#,
    )
    .await;
    assert_eq!(trailing_bad.0, 401);
    {
        let g = st.lock().unwrap();
        assert_eq!(
            g.login_posts, 1,
            "only the explicit POST /rest/login/ hit upstream; bridge did not auto-login"
        );
        let login_cookie = g
            .seen_cookies
            .iter()
            .find(|(p, _)| p == "/rest/login/")
            .and_then(|(_, c)| c.as_deref());
        assert!(
            login_cookie.is_none(),
            "explicit POST /rest/login/ must not carry injected or client n8n-auth: {login_cookie:?}"
        );
    }
}

#[tokio::test]
async fn hermes_html_strips_google_fonts_without_loosening_csp() {
    let data = tempfile::tempdir().unwrap();
    seed(data.path());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let hermes_addr = listener.local_addr().unwrap();
    let saw_accept_encoding: Arc<Mutex<Option<String>>> = Arc::default();
    let saw_ae = Arc::clone(&saw_accept_encoding);
    tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                return;
            };
            let saw_ae = Arc::clone(&saw_ae);
            tokio::spawn(async move {
                let svc = hyper::service::service_fn(move |r: Request<Incoming>| {
                    let saw_ae = Arc::clone(&saw_ae);
                    async move {
                        *saw_ae.lock().unwrap() = r
                            .headers()
                            .get("accept-encoding")
                            .and_then(|v| v.to_str().ok())
                            .map(str::to_string);
                        let req_path = r.uri().path().to_string();
                        let has_inm = r.headers().contains_key("if-none-match");
                        let has_range = r.headers().contains_key("range");
                        let has_cond_or_range =
                            has_inm || r.headers().contains_key("if-modified-since") || has_range;
                        let _ = r.into_body().collect().await;
                        if req_path.ends_with(".mp4") {
                            let status = if has_range { 206 } else { 200 };
                            return Ok::<_, std::convert::Infallible>(
                                Response::builder()
                                    .status(status)
                                    .header("content-type", "video/mp4")
                                    .header("accept-ranges", "bytes")
                                    .body(Full::new(Bytes::from_static(b"MP4!")))
                                    .unwrap(),
                            );
                        }
                        if req_path.ends_with(".js") || req_path.ends_with(".png") {
                            let status = if has_inm { 304 } else { 200 };
                            let ct = if req_path.ends_with(".js") {
                                "text/javascript; charset=utf-8"
                            } else {
                                "image/png"
                            };
                            let body = if status == 304 {
                                Bytes::new()
                            } else {
                                Bytes::from_static(
                                    b"const a=`x \"https://fonts.googleapis.com/x\" + `;const b=`y`;",
                                )
                            };
                            return Ok::<_, std::convert::Infallible>(
                                Response::builder()
                                    .status(status)
                                    .header("content-type", ct)
                                    .header("etag", "\"asset-v1\"")
                                    .body(Full::new(body))
                                    .unwrap(),
                            );
                        }
                        if has_cond_or_range {
                            return Ok::<_, std::convert::Infallible>(
                                Response::builder()
                                    .status(304)
                                    .body(Full::new(Bytes::new()))
                                    .unwrap(),
                            );
                        }
                        let html = concat!(
                            "<!doctype html><html><head>",
                            "<link rel=\"preconnect\" href=\"https://fonts.googleapis.com\">",
                            "<link rel=\"preconnect\" href=\"https://fonts.gstatic.com\" crossorigin>",
                            "<link href=\"https://fonts.googleapis.com/css2?family=Courier+Prime:wght@400;700&display=swap\" rel=\"stylesheet\">",
                            "<link rel=\"stylesheet\" href=\"/app/hermes/assets/index.css\">",
                            "</head><body><div id=\"root\">Hermes</div></body></html>"
                        );
                        if req_path.contains("gzipped") {
                            use std::io::Write;
                            let mut enc = flate2::write::GzEncoder::new(
                                Vec::new(),
                                flate2::Compression::default(),
                            );
                            enc.write_all(html.as_bytes()).unwrap();
                            let gz = enc.finish().unwrap();
                            return Ok::<_, std::convert::Infallible>(
                                Response::builder()
                                    .status(200)
                                    .header("content-type", "text/html; charset=utf-8")
                                    .header("content-encoding", "gzip")
                                    .header("content-length", gz.len().to_string())
                                    .body(Full::new(Bytes::from(gz)))
                                    .unwrap(),
                            );
                        }
                        if req_path.contains("unknown-enc") {
                            return Ok::<_, std::convert::Infallible>(
                                Response::builder()
                                    .status(200)
                                    .header("content-type", "text/html; charset=utf-8")
                                    .header("content-encoding", "zstd")
                                    .body(Full::new(Bytes::from_static(html.as_bytes())))
                                    .unwrap(),
                            );
                        }
                        Ok::<_, std::convert::Infallible>(
                            Response::builder()
                                .status(200)
                                .header("content-type", "text/html; charset=utf-8")
                                .header("etag", "\"html-v1\"")
                                .header("last-modified", "Mon, 14 Dec 2026 12:36:48 GMT")
                                .header("expires", "Tue, 14 Dec 2027 12:36:48 GMT")
                                .header("accept-ranges", "bytes")
                                .header("cache-control", "public, max-age=31536000, immutable")
                                .header("content-length", html.len().to_string())
                                .body(Full::new(Bytes::from_static(html.as_bytes())))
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

    let front = front_with(data.path(), None, Some(hermes_addr)).await;
    let r = call(
        front,
        "GET",
        "/app/hermes/",
        &[
            ("cookie", ADMIN),
            ("accept-encoding", "gzip, br"),
            ("if-none-match", "\"html-v1\""),
            ("if-modified-since", "Mon, 14 Dec 2026 12:36:48 GMT"),
            ("range", "bytes=0-100"),
        ],
    )
    .await;
    assert_eq!(r.0, 200);
    assert_eq!(
        first(&r, "content-security-policy"),
        HERMES_CSP_EXPECTED,
        "CSP must never be loosened"
    );
    assert_eq!(
        first(&r, "cache-control"),
        "private, no-cache",
        "rewritten HTML must not keep upstream immutable caching"
    );
    assert!(
        first(&r, "etag").is_empty()
            && first(&r, "last-modified").is_empty()
            && first(&r, "expires").is_empty()
            && first(&r, "accept-ranges").is_empty(),
        "rewritten HTML must drop stale validators, expires, and accept-ranges"
    );
    assert!(!r.2.contains("fonts.googleapis.com"), "{}", r.2);
    assert!(!r.2.contains("fonts.gstatic.com"), "{}", r.2);
    assert!(r.2.contains("/app/hermes/assets/index.css"), "{}", r.2);
    assert!(r.2.contains("<div id=\"root\">Hermes</div>"));
    assert_eq!(
        saw_accept_encoding.lock().unwrap().as_deref(),
        Some("identity"),
        "upstream HTML request must explicitly send Accept-Encoding: identity"
    );

    // Gzipped HTML is decompressed and stripped; unsupported encoding fails closed with 502.
    let gz_html = call(
        front,
        "GET",
        "/app/hermes/gzipped.html",
        &[("cookie", ADMIN), ("accept-encoding", "gzip, br")],
    )
    .await;
    assert_eq!(gz_html.0, 200);
    assert!(first(&gz_html, "content-encoding").is_empty());
    assert!(!gz_html.2.contains("fonts.googleapis.com"), "{}", gz_html.2);
    assert!(gz_html.2.contains("<div id=\"root\">Hermes</div>"));

    let bad_enc = call(
        front,
        "GET",
        "/app/hermes/unknown-enc.html",
        &[("cookie", ADMIN)],
    )
    .await;
    assert_eq!(
        bad_enc.0, 502,
        "unsupported Content-Encoding on Hermes HTML must fail closed"
    );

    // HEAD on HTML drops stale validators and Content-Length.
    let head_html = call(front, "HEAD", "/app/hermes/", &[("cookie", ADMIN)]).await;
    assert_eq!(head_html.0, 200);
    assert_eq!(first(&head_html, "cache-control"), "private, no-cache");
    assert!(
        first(&head_html, "etag").is_empty()
            && first(&head_html, "last-modified").is_empty()
            && first(&head_html, "expires").is_empty()
            && first(&head_html, "accept-ranges").is_empty()
    );

    // JS bundles are NOT rewritten (zero syntax-corruption risk) and keep 304 + Accept-Encoding.
    let js_get = call(
        front,
        "GET",
        "/app/hermes/assets/backend-sync-BKTnd3Tq.js",
        &[("cookie", ADMIN), ("accept-encoding", "gzip, br")],
    )
    .await;
    assert_eq!(js_get.0, 200);
    assert_eq!(
        js_get.2,
        "const a=`x \"https://fonts.googleapis.com/x\" + `;const b=`y`;"
    );
    assert_eq!(
        saw_accept_encoding.lock().unwrap().as_deref(),
        Some("gzip, br")
    );
    let js_304 = call(
        front,
        "GET",
        "/app/hermes/assets/backend-sync-BKTnd3Tq.js",
        &[("cookie", ADMIN), ("if-none-match", "\"asset-v1\"")],
    )
    .await;
    assert_eq!(js_304.0, 304, "JS 304 revalidation must stay intact");

    // Media Range (206) and static image 304 caching stay intact.
    let mp4_res = call(
        front,
        "GET",
        "/app/hermes/assets/clip.mp4",
        &[
            ("cookie", ADMIN),
            ("range", "bytes=0-3"),
            ("accept-encoding", "gzip, br"),
        ],
    )
    .await;
    assert_eq!(
        mp4_res.0, 206,
        "media Range requests must reach upstream intact"
    );

    let png_res = call(
        front,
        "GET",
        "/app/hermes/assets/logo.png",
        &[("cookie", ADMIN), ("if-none-match", "\"asset-v1\"")],
    )
    .await;
    assert_eq!(
        png_res.0, 304,
        "static asset 304 revalidation must stay intact"
    );
}

#[tokio::test]
async fn hermes_parallel_chunk_burst_respects_relay_cap_without_502() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    const RELAY_CAP: usize = 32;
    const BURST: usize = 48;

    let active_conn = Arc::new(AtomicUsize::new(0));
    let in_flight = Arc::new(AtomicUsize::new(0));
    let peak_in_flight = Arc::new(AtomicUsize::new(0));
    let rejected = Arc::new(AtomicUsize::new(0));
    let saw_conn_close = Arc::new(AtomicUsize::new(0));

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let upstream = listener.local_addr().unwrap();

    let (active_s, in_flight_s, peak_s, rejected_s, close_s) = (
        Arc::clone(&active_conn),
        Arc::clone(&in_flight),
        Arc::clone(&peak_in_flight),
        Arc::clone(&rejected),
        Arc::clone(&saw_conn_close),
    );
    tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                return;
            };
            let now_active = active_s.fetch_add(1, Ordering::SeqCst) + 1;
            if now_active > RELAY_CAP {
                active_s.fetch_sub(1, Ordering::SeqCst);
                rejected_s.fetch_add(1, Ordering::SeqCst);
                drop(stream);
                continue;
            }
            let active_c = Arc::clone(&active_s);
            let in_flight_c = Arc::clone(&in_flight_s);
            let peak_c = Arc::clone(&peak_s);
            let close_c = Arc::clone(&close_s);
            tokio::spawn(async move {
                struct Dec(Arc<AtomicUsize>);
                impl Drop for Dec {
                    fn drop(&mut self) {
                        self.0.fetch_sub(1, Ordering::SeqCst);
                    }
                }
                let _conn_dec = Dec(active_c);
                let svc = hyper::service::service_fn(move |r: Request<Incoming>| {
                    let in_flight_c = Arc::clone(&in_flight_c);
                    let peak_c = Arc::clone(&peak_c);
                    let close_c = Arc::clone(&close_c);
                    async move {
                        let path = r.uri().path().to_string();
                        if r.headers()
                            .get("connection")
                            .and_then(|v| v.to_str().ok())
                            .is_some_and(|v| v.eq_ignore_ascii_case("close"))
                        {
                            close_c.fetch_add(1, Ordering::SeqCst);
                        }
                        let _ = r.into_body().collect().await;
                        // Decrement `in_flight` BEFORE returning the response so the proxy cannot
                        // release its HTTP slot before the stub decrements its active count.
                        let now_in_flight = in_flight_c.fetch_add(1, Ordering::SeqCst) + 1;
                        peak_c.fetch_max(now_in_flight, Ordering::SeqCst);
                        let req_dec = Dec(in_flight_c);
                        tokio::time::sleep(Duration::from_millis(25)).await;
                        drop(req_dec);
                        Ok::<_, std::convert::Infallible>(
                            Response::builder()
                                .status(200)
                                .header("content-type", "text/javascript; charset=utf-8")
                                .body(Full::new(Bytes::from(path)))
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

    let data = tempfile::tempdir().unwrap();
    seed(data.path());
    let front = front_with(data.path(), None, Some(upstream)).await;

    // Member access remains refused.
    let member = call(
        front,
        "GET",
        "/app/hermes/assets/chunk-0.js",
        &[("cookie", MEMBER)],
    )
    .await;
    assert_eq!(member.0, 403);

    // Burst of 48 parallel lazy-loaded asset requests as admin must produce zero 502s.
    let tasks: Vec<_> = (0..BURST)
        .map(|i| {
            tokio::spawn(async move {
                let path = format!("/app/hermes/assets/chunk-{i}.js");
                let res = call(front, "GET", &path, &[("cookie", ADMIN)]).await;
                (i, res)
            })
        })
        .collect();

    let mut statuses = Vec::with_capacity(BURST);
    for t in tasks {
        let (i, (status, _, body)) = t.await.unwrap();
        statuses.push(status);
        assert_eq!(status, 200, "chunk {i} returned status {status}: {body}");
        assert_eq!(body, format!("/assets/chunk-{i}.js"));
    }

    assert_eq!(statuses.len(), BURST);
    assert_eq!(
        rejected.load(Ordering::SeqCst),
        0,
        "stub relay must never reject a connection"
    );
    assert!(
        peak_in_flight.load(Ordering::SeqCst) <= 8,
        "peak concurrent in-flight upstream requests exceeded bound: {}",
        peak_in_flight.load(Ordering::SeqCst)
    );
    assert_eq!(
        saw_conn_close.load(Ordering::SeqCst),
        BURST,
        "non-WS Hermes HTTP requests must send Connection: close"
    );
}

#[tokio::test]
async fn hermes_saturated_slots_do_not_block_auth_or_ws_and_free_on_idle_timeout() {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::time::Duration;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::sync::Notify;

    const SLOTS: usize = 8;

    let stalled_started = Arc::new(AtomicUsize::new(0));
    let all_stalled = Arc::new(Notify::new());
    let ws_saw_upgrade = Arc::new(AtomicBool::new(false));

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let upstream = listener.local_addr().unwrap();

    let (started_s, notify_s, ws_flag_s) = (
        Arc::clone(&stalled_started),
        Arc::clone(&all_stalled),
        Arc::clone(&ws_saw_upgrade),
    );
    tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                return;
            };
            let started_c = Arc::clone(&started_s);
            let notify_c = Arc::clone(&notify_s);
            let ws_flag_c = Arc::clone(&ws_flag_s);
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let mut b = [0u8; 1];
                while !buf.ends_with(b"\r\n\r\n") {
                    match stream.read(&mut b).await {
                        Ok(1) => buf.push(b[0]),
                        _ => return,
                    }
                    if buf.len() > 16 * 1024 {
                        return;
                    }
                }
                let head = String::from_utf8_lossy(&buf).to_ascii_lowercase();
                let first_line = head.lines().next().unwrap_or("");
                let path = first_line.split_whitespace().nth(1).unwrap_or("");

                if path.starts_with("/assets/stall-") {
                    let resp = "HTTP/1.1 200 OK\r\ncontent-type: text/javascript\r\ntransfer-encoding: chunked\r\n\r\n1\r\na\r\n";
                    if stream.write_all(resp.as_bytes()).await.is_err() {
                        return;
                    }
                    let _ = stream.flush().await;
                    if started_c.fetch_add(1, Ordering::SeqCst) + 1 == SLOTS {
                        notify_c.notify_waiters();
                    }
                    // Hold the socket open until the proxy's body-idle timeout closes it.
                    let mut drain = [0u8; 64];
                    loop {
                        match stream.read(&mut drain).await {
                            Ok(0) | Err(_) => return,
                            Ok(_) => {}
                        }
                    }
                } else if path == "/api/ws" {
                    let has_upgrade = head.contains("upgrade: websocket")
                        && head
                            .lines()
                            .any(|l| l.starts_with("connection:") && l.contains("upgrade"));
                    ws_flag_c.store(has_upgrade, Ordering::SeqCst);
                    let resp = "HTTP/1.1 101 Switching Protocols\r\nupgrade: websocket\r\nconnection: Upgrade\r\nsec-websocket-accept: s3pPLMBiTxaQ9kYGzzhZRbK+xOo=\r\n\r\n";
                    let _ = stream.write_all(resp.as_bytes()).await;
                    let _ = stream.flush().await;
                    let mut drain = [0u8; 64];
                    while let Ok(n) = stream.read(&mut drain).await {
                        if n == 0 {
                            break;
                        }
                    }
                } else {
                    let resp = "HTTP/1.1 200 OK\r\ncontent-type: text/javascript\r\ncontent-length: 2\r\nconnection: close\r\n\r\nok";
                    let _ = stream.write_all(resp.as_bytes()).await;
                    let _ = stream.flush().await;
                }
            });
        }
    });

    let data = tempfile::tempdir().unwrap();
    seed(data.path());

    let mut env: HashMap<&str, String> = HashMap::new();
    env.insert("NOEVIA_LEGACY_UPSTREAM", "http://127.0.0.1:9".into());
    env.insert("UI_PORT", "1".into());
    env.insert("UI_DATA_DIR", data.path().display().to_string());
    env.insert(
        "NOEVIA_WEB_DIST",
        data.path().join("dist").display().to_string(),
    );
    env.insert("PUBLIC_ORIGIN", "http://127.0.0.1:18021".into());
    env.insert(
        "NOEVIA_WORKSPACE_HERMES_UPSTREAM",
        format!("http://{upstream}"),
    );
    env.insert("NOEVIA_WORKSPACE_HERMES_BODY_IDLE_MS", "600".into());

    let app = noevia_server::App::new(Config::from_lookup(|k| env.get(k).cloned()).unwrap());
    let front_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let front = front_listener.local_addr().unwrap();
    tokio::spawn(serve(
        front_listener,
        app,
        Limits::default(),
        std::future::pending(),
    ));

    // Saturate all 8 Hermes HTTP slots with stalled chunked upstream responses.
    let mut stall_tasks = Vec::with_capacity(SLOTS);
    for i in 0..SLOTS {
        stall_tasks.push(tokio::spawn(async move {
            let path = format!("/app/hermes/assets/stall-{i}.js");
            let mut s = TcpStream::connect(front).await.unwrap();
            let req = format!(
                "GET {path} HTTP/1.1\r\nhost: front.test\r\ncookie: {ADMIN}\r\nconnection: close\r\n\r\n"
            );
            let _ = s.write_all(req.as_bytes()).await;
            let mut out = Vec::new();
            let _ = s.read_to_end(&mut out).await;
            out
        }));
    }

    tokio::time::timeout(Duration::from_secs(5), all_stalled.notified())
        .await
        .expect("all 8 stalled upstream requests must enter the stub");

    // While all 8 HTTP slots are occupied, unauthenticated (401) and member (403) requests
    // must be rejected immediately without queueing.
    let anon = tokio::time::timeout(
        Duration::from_millis(400),
        call(front, "GET", "/app/hermes/assets/ok.js", &[]),
    )
    .await
    .expect("unauthenticated request must not queue behind saturated slots");
    assert_eq!(anon.0, 401);

    let member = tokio::time::timeout(
        Duration::from_millis(400),
        call(
            front,
            "GET",
            "/app/hermes/assets/ok.js",
            &[("cookie", MEMBER)],
        ),
    )
    .await
    .expect("member request must not queue behind saturated slots");
    assert_eq!(member.0, 403);

    // WebSocket upgrades must bypass `hermes_http_slots` and still send Connection: upgrade.
    let (ws_status, _, ws_sock) = tokio::time::timeout(
        Duration::from_millis(400),
        ws_open(front, "/app/hermes/api/ws", &[("cookie", ADMIN), OWN]),
    )
    .await
    .expect("ws upgrade must bypass saturated HTTP slots");
    assert_eq!(ws_status, 101);
    assert!(
        ws_saw_upgrade.load(Ordering::SeqCst),
        "ws upgrade must forward Connection: upgrade and Upgrade: websocket"
    );
    drop(ws_sock);

    // Wait for the body-idle timeout to terminate the 8 stalled responses and free their slots.
    for t in stall_tasks {
        let _ = tokio::time::timeout(Duration::from_secs(5), t)
            .await
            .expect("stalled request must be terminated by body-idle timeout");
    }

    // After the stalled slots are freed, a normal admin request succeeds.
    let ok = tokio::time::timeout(
        Duration::from_secs(5),
        call(
            front,
            "GET",
            "/app/hermes/assets/ok.js",
            &[("cookie", ADMIN)],
        ),
    )
    .await
    .expect("post-timeout request must succeed");
    assert_eq!(ok.0, 200);
    assert_eq!(ok.2, "ok");
}

#[tokio::test]
async fn hermes_sse_stream_is_exempt_from_body_idle_timeout() {
    use std::time::Duration;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let upstream = listener.local_addr().unwrap();

    tokio::spawn(async move {
        let Ok((mut stream, _)) = listener.accept().await else {
            return;
        };
        let mut buf = Vec::new();
        let mut b = [0u8; 1];
        while !buf.ends_with(b"\r\n\r\n") {
            match stream.read(&mut b).await {
                Ok(1) => buf.push(b[0]),
                _ => return,
            }
        }
        let head = "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream; charset=utf-8\r\ntransfer-encoding: chunked\r\n\r\n";
        let _ = stream.write_all(head.as_bytes()).await;
        let first = b"data: one\n\n";
        let _ = stream
            .write_all(format!("{:x}\r\n", first.len()).as_bytes())
            .await;
        let _ = stream.write_all(first).await;
        let _ = stream.write_all(b"\r\n").await;
        let _ = stream.flush().await;

        // Pause longer than the 200 ms body-idle timeout to confirm SSE is exempt.
        tokio::time::sleep(Duration::from_millis(450)).await;

        let second = b"data: two\n\n";
        let _ = stream
            .write_all(format!("{:x}\r\n", second.len()).as_bytes())
            .await;
        let _ = stream.write_all(second).await;
        let _ = stream.write_all(b"\r\n0\r\n\r\n").await;
        let _ = stream.flush().await;
    });

    let data = tempfile::tempdir().unwrap();
    seed(data.path());

    let mut env: HashMap<&str, String> = HashMap::new();
    env.insert("NOEVIA_LEGACY_UPSTREAM", "http://127.0.0.1:9".into());
    env.insert("UI_PORT", "1".into());
    env.insert("UI_DATA_DIR", data.path().display().to_string());
    env.insert(
        "NOEVIA_WEB_DIST",
        data.path().join("dist").display().to_string(),
    );
    env.insert("PUBLIC_ORIGIN", "http://127.0.0.1:18021".into());
    env.insert(
        "NOEVIA_WORKSPACE_HERMES_UPSTREAM",
        format!("http://{upstream}"),
    );
    env.insert("NOEVIA_WORKSPACE_HERMES_BODY_IDLE_MS", "200".into());

    let app = noevia_server::App::new(Config::from_lookup(|k| env.get(k).cloned()).unwrap());
    let front_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let front = front_listener.local_addr().unwrap();
    tokio::spawn(serve(
        front_listener,
        app,
        Limits::default(),
        std::future::pending(),
    ));

    let (status, _, body) = tokio::time::timeout(
        Duration::from_secs(5),
        call(front, "GET", "/app/hermes/api/events", &[("cookie", ADMIN)]),
    )
    .await
    .expect("SSE stream must complete cleanly");
    assert_eq!(status, 200);
    assert!(body.contains("data: one"), "missing first event: {body:?}");
    assert!(body.contains("data: two"), "missing second event: {body:?}");
}
