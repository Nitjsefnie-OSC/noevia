//! M3: the front answers sign-in and the account itself: those routes never reach Node, what the
//! route module hands on still does (with its body), and a dot-segment path is routed on its
//! WHATWG pathname like Node. Permanent since sbstndalton/noevia#1071: a leftover value of the
//! retired NOEVIA_RUST_AUTH switch hands none of them back to Node. Synthetic data only.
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
use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::Path;
use std::sync::{Arc, Mutex};
use tokio::net::{TcpListener, TcpStream};

const SCHEMA: &str = include_str!("../../../../crates/server-store/tests/fixtures/node-schema.sql");
const CODE: &str = "synthetic-front-setup-code";

type Hits = Arc<Mutex<Vec<String>>>;

async fn upstream() -> (SocketAddr, Hits) {
    let hits: Hits = Arc::default();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let h = Arc::clone(&hits);
    tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                return;
            };
            let h = Arc::clone(&h);
            tokio::spawn(async move {
                let svc = hyper::service::service_fn(move |r: Request<Incoming>| {
                    let h = Arc::clone(&h);
                    async move {
                        let line = format!("{} {}", r.method(), r.uri().path());
                        let body = r.into_body().collect().await.unwrap().to_bytes();
                        h.lock().unwrap().push(format!("{line} {}", body.len()));
                        Ok::<_, std::convert::Infallible>(
                            Response::builder()
                                .header("x-upstream", "1")
                                .body(Full::new(Bytes::from_static(b"{}")))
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
    (addr, hits)
}

fn seed(dir: &Path) {
    let c = Connection::open(server_store::db_path(dir)).unwrap();
    c.execute_batch(SCHEMA).unwrap();
    c.execute(
        "INSERT INTO settings VALUES('setup_code_hash', ?1)",
        [server_auth::js::digest(CODE)],
    )
    .unwrap();
}

async fn front(up: SocketAddr, data: &Path, extra: &[(&'static str, &str)]) -> SocketAddr {
    let mut env: HashMap<&str, String> = HashMap::new();
    env.insert("NOEVIA_LEGACY_UPSTREAM", format!("http://{up}"));
    env.insert("UI_PORT", "1".into());
    env.insert("UI_DATA_DIR", data.display().to_string());
    env.insert("NOEVIA_WEB_DIST", data.join("dist").display().to_string());
    env.insert("PUBLIC_ORIGIN", "http://127.0.0.1:18021".into());
    for (k, v) in extra {
        env.insert(k, (*v).to_string());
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

async fn call(
    addr: SocketAddr,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: &str,
) -> (u16, HashMap<String, Vec<String>>, String) {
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
            b.body(Full::new(Bytes::from(body.to_string())).boxed())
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

#[tokio::test]
async fn switched_routes_are_answered_by_the_front() {
    let data = tempfile::tempdir().unwrap();
    seed(data.path());
    let (up, hits) = upstream().await;
    let addr = front(up, data.path(), &[]).await;
    let origin = ("origin", "http://127.0.0.1:18021");

    let (s, h, body) = call(addr, "GET", "/api/setup/status", &[], "").await;
    assert_eq!(s, 200, "{body}");
    assert!(!h.contains_key("x-upstream"));
    assert_eq!(
        body,
        r#"{"configured":false,"publicOrigin":"http://127.0.0.1:18021"}"#
    );
    assert_eq!(h["x-noevia-api"], vec!["1"]);
    assert_eq!(h["cache-control"], vec!["no-store"]);

    let setup = format!(
        r#"{{"setupCode":"{CODE}","username":"owner","password":"synthetic front password","diaryEnabled":false}}"#
    );
    let (s, h, body) = call(
        addr,
        "POST",
        "/api/setup/complete",
        &[origin, ("content-type", "application/json")],
        &setup,
    )
    .await;
    assert_eq!(s, 201, "{body}");
    let cookies = &h["set-cookie"];
    assert_eq!(cookies.len(), 2);
    let session = cookies[0].split(';').next().unwrap().to_string();
    let csrf_pair = cookies[1].split(';').next().unwrap().to_string();
    let csrf = csrf_pair.split_once('=').unwrap().1.to_string();
    let jar = format!("{session}; {csrf_pair}");

    let (s, _, body) = call(addr, "GET", "/api/auth/session", &[("cookie", &jar)], "").await;
    assert_eq!(s, 200, "{body}");
    assert!(body.contains(&format!(r#""csrfToken":"{csrf}""#)));
    // Routed on the WHATWG pathname, as Node routes.
    let (s, h, _) = call(
        addr,
        "GET",
        "/api/profile/../auth/session",
        &[("cookie", &jar)],
        "",
    )
    .await;
    assert_eq!(s, 200);
    assert!(!h.contains_key("x-upstream"));
    // A foreign origin is refused before any sign-in work.
    let (s, _, body) = call(
        addr,
        "POST",
        "/api/auth/login/password",
        &[("origin", "https://evil.example.test")],
        "{}",
    )
    .await;
    assert_eq!(
        (s, body.as_str()),
        (403, r#"{"error":"origin not allowed"}"#)
    );
    let w = [
        ("cookie", jar.as_str()),
        ("x-csrf-token", csrf.as_str()),
        origin,
    ];
    // Every app-password DELETE id is the front's: one it never issues is its own 404 (corpus
    // exchange 186), never Node's, which refuses the owned route (sbstndalton/noevia#2182).
    let (s, h, body) = call(
        addr,
        "DELETE",
        "/api/profile/app-passwords/not-an-id",
        &w,
        "{\"x\":1}",
    )
    .await;
    assert_eq!((s, body.as_str()), (404, r#"{"error":"not found"}"#));
    assert!(!h.contains_key("x-upstream"));
    // A path shape the account mount does not answer, and a method a route does not list, get
    // Node's recorded answer from the front's residual (tests/residual_grid.rs); Node never sees them.
    let (s, h, body) = call(
        addr,
        "DELETE",
        "/api/profile/app-passwords/not-an-id/nested",
        &w,
        "{\"x\":1}",
    )
    .await;
    assert_eq!((s, body.as_str()), (404, r#"{"error":"not found"}"#));
    assert!(!h.contains_key("x-upstream"));
    let (s, h, body) = call(addr, "DELETE", "/api/profile/onboarding", &w, "").await;
    assert_eq!((s, body.as_str()), (404, r#"{"error":"not found"}"#));
    assert!(!h.contains_key("x-upstream"));
    let (s, _, _) = call(addr, "POST", "/api/auth/logout", &w, "").await;
    assert_eq!(s, 200);

    // http.cjs readJson: a body over 1 MiB is a 413 with Node's message.
    let big = format!("{{\"username\":\"{}\"}}", "x".repeat(1024 * 1024));
    let (s, _, body) = call(addr, "POST", "/api/auth/login/password", &[origin], &big).await;
    assert_eq!(
        (s, body.as_str()),
        (413, r#"{"error":"Request exceeds size limit"}"#)
    );

    // Nothing above reached Node (the residual answers the shapes and methods the routes leave out).
    let seen = hits.lock().unwrap().clone();
    assert!(seen.is_empty(), "{seen:?}");
    // What Node no longer writes, the front did.
    let c = Connection::open(server_store::db_path(data.path())).unwrap();
    let audits: i64 = c
        .query_row(
            "SELECT count(*) FROM audit_events WHERE action='setup.complete'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(audits, 1);
}

#[tokio::test]
async fn a_leftover_retired_switch_never_hands_them_back_to_node() {
    for value in ["0", "", "true", "1"] {
        let data = tempfile::tempdir().unwrap();
        seed(data.path());
        let (up, hits) = upstream().await;
        let addr = front(up, data.path(), &[("NOEVIA_RUST_AUTH", value)]).await;
        for (m, p) in [
            ("GET", "/api/setup/status"),
            ("POST", "/api/setup/complete"),
            ("POST", "/api/auth/login/password"),
            ("GET", "/api/auth/session"),
            ("POST", "/api/auth/device/token"),
            ("GET", "/api/account/memory"),
        ] {
            let (_, h, _) = call(addr, m, p, &[], "").await;
            assert!(!h.contains_key("x-upstream"), "{value:?}: {m} {p}");
        }
        assert!(hits.lock().unwrap().is_empty(), "{value:?}");
    }
}

const PASSWORD: &str = "synthetic front password";
/// The test's own connection stands for the TLS proxy, this address for the tunnel program before it.
const TUNNEL: &str = "192.0.2.20";
const BOTH: &[(&str, &str)] = &[
    ("TRUST_PROXY", "true"),
    ("NOEVIA_TRUSTED_PROXIES", "127.0.0.1,192.0.2.20"),
];

struct Site {
    data: tempfile::TempDir,
    addr: SocketAddr,
}

impl Site {
    async fn new(env: &[(&'static str, &str)]) -> Self {
        let data = tempfile::tempdir().unwrap();
        seed(data.path());
        let (up, _) = upstream().await;
        let addr = front(up, data.path(), env).await;
        let site = Site { data, addr };
        let setup = format!(
            r#"{{"setupCode":"{CODE}","username":"owner","password":"{PASSWORD}","diaryEnabled":false}}"#
        );
        let (s, body) = site.post("/api/setup/complete", &[], &setup).await;
        assert_eq!(s, 201, "{body}");
        site
    }

    async fn post(&self, path: &str, forwarded: &[&str], body: &str) -> (u16, String) {
        let mut headers = vec![
            ("origin", "http://127.0.0.1:18021"),
            ("content-type", "application/json"),
            ("user-agent", "Synthetic/1 (Test)"),
        ];
        headers.extend(forwarded.iter().map(|f| ("x-forwarded-for", *f)));
        let (s, _, text) = call(self.addr, "POST", path, &headers, body).await;
        (s, text)
    }

    async fn sign_in(&self, forwarded: &[&str], password: &str) -> u16 {
        let body = format!(r#"{{"username":"owner","password":"{password}"}}"#);
        self.post("/api/auth/login/password", forwarded, &body)
            .await
            .0
    }

    /// The newest sign-in's address: with its session, and in the audit log beside the browser line.
    fn newest(&self) -> String {
        let c = Connection::open(server_store::db_path(self.data.path())).unwrap();
        let one = |sql: &str| c.query_row(sql, [], |r| r.get::<_, String>(0)).unwrap();
        let ip = one("SELECT ip FROM sessions ORDER BY rowid DESC LIMIT 1");
        let detail = one(
            "SELECT detail FROM audit_events WHERE action='auth.password' ORDER BY id DESC LIMIT 1",
        );
        assert_eq!(
            detail,
            format!(r#"{{"address":"{ip}","userAgent":"Synthetic/1 (Test)"}}"#)
        );
        ip
    }
}

/// noevia#4561, through the whole front.
#[tokio::test]
async fn a_sign_in_keeps_the_visitors_own_address() {
    let long = format!("{}203.0.113.7, {TUNNEL}", "198.51.100.1, ".repeat(300));
    let site = Site::new(BOTH).await;
    for (sent, want) in [
        (&["203.0.113.7, 192.0.2.20"][..], "203.0.113.7"),
        (
            &["198.51.100.1, 203.0.113.7, 192.0.2.20"],
            "203.0.113.7",
        ),
        (
            &["198.51.100.1", "junk", "203.0.113.7, 192.0.2.20"],
            "203.0.113.7",
        ),
        (&[long.as_str()], "203.0.113.7"),
        (&["2001:db8::7, 192.0.2.20"], "2001:db8::7"),
        // Past the tunnel: still nobody's choice.
        (&["198.51.100.1, 203.0.113.7"], "203.0.113.7"),
        (&["203.0.113.7, junk"], "127.0.0.1"),
        (&[], "127.0.0.1"),
    ] {
        assert_eq!(site.sign_in(sent, PASSWORD).await, 200);
        assert_eq!(site.newest(), want, "{sent:?}");
    }
    // One proxy.
    let one = Site::new(&[
        ("TRUST_PROXY", "true"),
        ("NOEVIA_TRUSTED_PROXIES", "127.0.0.1"),
    ])
    .await;
    assert_eq!(one.sign_in(&["198.51.100.1, 203.0.113.7"], PASSWORD).await, 200);
    assert_eq!(one.newest(), "203.0.113.7");
    // Somebody connects directly, not through the named proxy.
    let direct = Site::new(&[
        ("TRUST_PROXY", "true"),
        ("NOEVIA_TRUSTED_PROXIES", "192.0.2.10"),
    ])
    .await;
    assert_eq!(direct.sign_in(&["198.51.100.1"], PASSWORD).await, 200);
    assert_eq!(direct.newest(), "127.0.0.1");
}

/// Unset, everything stays as it was: the last entry with TRUST_PROXY, the connection without.
#[tokio::test]
async fn without_the_setting_the_address_is_what_it_was() {
    for (env, want) in [
        (&[("TRUST_PROXY", "true")][..], TUNNEL),
        (
            &[("TRUST_PROXY", "true"), ("NOEVIA_TRUSTED_PROXIES", "")],
            TUNNEL,
        ),
        (&[], "127.0.0.1"),
    ] {
        let site = Site::new(env).await;
        assert_eq!(
            site.sign_in(&["203.0.113.7, 192.0.2.20"], PASSWORD).await,
            200
        );
        assert_eq!(site.newest(), want);
    }
}

#[tokio::test]
async fn the_limit_counts_visitors_and_nobody_picks_a_new_address() {
    let site = Site::new(BOTH).await;
    for n in 0..5 {
        let sent = format!("198.51.100.{n}, 203.0.113.7, {TUNNEL}");
        assert_eq!(site.sign_in(&[&sent], "wrong password 0001").await, 401);
    }
    let sent = format!("198.51.100.77, 203.0.113.7, {TUNNEL}");
    assert_eq!(site.sign_in(&[&sent], PASSWORD).await, 429);
    // Everybody else still gets in.
    assert_eq!(
        site.sign_in(&["203.0.113.8, 192.0.2.20"], PASSWORD).await,
        200
    );
    // One IPv6 network is one visitor, however many addresses it has.
    for n in 0..5 {
        let sent = format!("2001:db8:1:2::{n}, {TUNNEL}");
        assert_eq!(site.sign_in(&[&sent], "wrong password 0001").await, 401);
    }
    assert_eq!(
        site.sign_in(&["2001:db8:1:2:ffff::1, 192.0.2.20"], PASSWORD)
            .await,
        429
    );
    assert_eq!(
        site.sign_in(&["2001:db8:1:3::1, 192.0.2.20"], PASSWORD)
            .await,
        200
    );

    // Without the setting all visitors share the tunnel's count.
    let shared = Site::new(&[("TRUST_PROXY", "true")]).await;
    for _ in 0..5 {
        let sent = ["203.0.113.7, 192.0.2.20"];
        assert_eq!(shared.sign_in(&sent, "wrong password 0001").await, 401);
    }
    assert_eq!(
        shared
            .sign_in(&["203.0.113.8, 192.0.2.20"], PASSWORD)
            .await,
        429
    );
}
