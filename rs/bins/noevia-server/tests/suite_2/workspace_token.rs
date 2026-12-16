//! `/app/hermes/` with a `workspace:hermes` token (workspace_token.rs): a phone app's sign-in. The
//! token is minted and revoked through the real admin routes; Hermes is the recording stand-in of
//! workspace_proxy.rs. Synthetic accounts, loopback only.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

use crate::workspace_proxy::{
    call, front_x, hermes_standin, hex, seed, token_file, workspace, ws_open, Reply, Seen, ADMIN,
    B, MEMBER, OWN, TOKEN,
};
use bytes::Bytes;
use http_body_util::{BodyExt, Full};
use hyper::Request;
use server_store::rusqlite::Connection;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

/// The front's `PUBLIC_ORIGIN` (workspace_proxy.rs `front_x`): what an admin's cookie write names.
const PUBLIC: &str = "http://127.0.0.1:18021";
const FOREIGN: (&str, &str) = ("origin", "https://elsewhere.test");
const STATUS: &str = "/app/hermes/api/status";

struct Stand {
    data: tempfile::TempDir,
    front: SocketAddr,
    seen: Seen,
    n8n: Seen,
}

async fn stand(recheck_ms: Option<u64>) -> Stand {
    let data = tempfile::tempdir().unwrap();
    seed(data.path());
    let tf = token_file(data.path());
    let (n8n_at, n8n) = workspace().await;
    let (hermes, seen) = hermes_standin(Arc::default()).await;
    let front = front_x(
        data.path(),
        Some(n8n_at),
        Some(hermes),
        Some(&tf),
        recheck_ms,
    )
    .await;
    Stand {
        data,
        front,
        seen,
        n8n,
    }
}

async fn send(
    addr: SocketAddr,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: &str,
) -> (u16, String) {
    let stream = TcpStream::connect(addr).await.unwrap();
    let (mut tx, conn) =
        hyper::client::conn::http1::handshake(hyper_util::rt::TokioIo::new(stream))
            .await
            .unwrap();
    tokio::spawn(conn);
    let mut b = Request::builder()
        .method(method)
        .uri(path)
        .header("host", "front.test")
        .header("content-type", "application/json");
    for (k, v) in headers {
        b = b.header(*k, *v);
    }
    let res = tx
        .send_request(b.body(Full::new(Bytes::from(body.to_string()))).unwrap())
        .await
        .unwrap();
    let status = res.status().as_u16();
    let text = res.into_body().collect().await.unwrap().to_bytes();
    (status, String::from_utf8_lossy(&text).into_owned())
}

/// A write by the administrator's signed-in browser.
async fn admin(addr: SocketAddr, method: &str, path: &str, body: &str) -> (u16, String) {
    let h = [
        ("cookie", ADMIN),
        ("origin", PUBLIC),
        ("x-csrf-token", "csrf"),
    ];
    send(addr, method, path, &h, body).await
}

/// Mints through the admin route; returns (grant id, token).
async fn mint(addr: SocketAddr, label: &str, scopes: &[&str]) -> (String, String) {
    let body = serde_json::json!({"label": label, "scopes": scopes}).to_string();
    let (status, text) = admin(addr, "POST", "/api/admin/service-tokens", &body).await;
    assert_eq!(status, 201, "{text}");
    let v: serde_json::Value = serde_json::from_str(&text).unwrap();
    (
        v["id"].as_str().unwrap().to_string(),
        v["token"].as_str().unwrap().to_string(),
    )
}

async fn revoke(addr: SocketAddr, id: &str) {
    let path = format!("/api/admin/service-tokens/{id}");
    let (status, text) = admin(addr, "DELETE", &path, "").await;
    assert_eq!(status, 200, "{text}");
}

fn bearer(token: &str) -> String {
    format!("Bearer {token}")
}

async fn get_with(addr: SocketAddr, path: &str, name: &str, value: &str) -> Reply {
    call(addr, "GET", path, &[(name, value)]).await
}

/// Everything Hermes was sent, as one string.
fn upstream(seen: &Seen) -> String {
    format!("{:?}", seen.lock().unwrap())
}

#[tokio::test]
async fn a_workspace_token_opens_hermes_and_nothing_else() {
    let s = stand(None).await;
    let (_, token) = mint(s.front, "phone", &["workspace:hermes"]).await;
    let auth = bearer(&token);
    assert_eq!(
        get_with(s.front, "/app/hermes/sessions", "authorization", &auth)
            .await
            .0,
        200
    );
    for (method, path) in [
        ("GET", "/api/diary/today"),
        ("GET", "/api/profile"),
        ("GET", "/api/projects"),
        ("GET", "/api/settings"),
        ("GET", "/api/auth/devices"),
        ("GET", "/api/brain/pages/Garden"),
        ("GET", "/api/admin/service-tokens"),
        ("POST", "/api/admin/service-tokens"),
        ("POST", "/api/chat"),
        ("POST", "/api/agents/runs"),
        ("GET", "/v1/models"),
        ("POST", "/v1/chat/completions"),
        ("GET", "/app/n8n/rest/settings"),
        ("GET", "/"),
        ("GET", "/app/hermesx"),
    ] {
        let (status, _) = send(s.front, method, path, &[("authorization", &auth)], "{}").await;
        assert_eq!(status, 403, "{method} {path}");
    }
    // Its other carriers mean nothing outside /app/hermes/: whoever sends only those is nobody.
    for (method, path) in [
        ("GET", "/api/admin/service-tokens"),
        ("POST", "/api/admin/service-tokens"),
        ("GET", "/app/n8n/rest/settings"),
    ] {
        for name in ["x-noevia-proxy-token", "x-hermes-session-token"] {
            let (status, _) = send(s.front, method, path, &[(name, &token)], "{}").await;
            assert_eq!(status, 401, "{name} {method} {path}");
        }
    }
    assert!(s.n8n.lock().unwrap().is_empty());
}

#[tokio::test]
async fn only_that_scope_of_an_administrator_opens_hermes() {
    let s = stand(None).await;
    // Broad tokens hold no way in.
    let (_, broad) = mint(
        s.front,
        "broad",
        &["chat", "agent", "brain_read", "inference"],
    )
    .await;
    for name in [
        "authorization",
        "x-noevia-proxy-token",
        "x-hermes-session-token",
    ] {
        let value = if name == "authorization" {
            bearer(&broad)
        } else {
            broad.clone()
        };
        let r = get_with(s.front, "/app/hermes/sessions", name, &value).await;
        assert_eq!(
            (r.0, r.2.as_str()),
            (403, r#"{"error":"forbidden"}"#),
            "{name}"
        );
    }
    // A member's workspace grant (no route mints one; put it in the store) is refused.
    let db = Connection::open(s.data.path().join("cowork.db")).unwrap();
    db.busy_timeout(Duration::from_secs(5)).unwrap();
    let far = noevia_server::identity::now_ms() + 86_400_000;
    db.execute(
        "INSERT INTO device_grants VALUES('g-member',?1,'service:m:workspace:hermes',1,1,?2,'ip','ua')",
        (B, far),
    )
    .unwrap();
    db.execute(
        "INSERT INTO device_tokens VALUES(?1,'g-member','access',1,?2,NULL,NULL)",
        (hex("nvs_member"), far),
    )
    .unwrap();
    let r = get_with(
        s.front,
        "/app/hermes/",
        "authorization",
        "Bearer nvs_member",
    )
    .await;
    assert_eq!(r.0, 403);
    assert!(s.seen.lock().unwrap().is_empty());
}

#[tokio::test]
async fn minting_is_the_administrators_and_the_scope_is_held_alone() {
    let s = stand(None).await;
    let body = r#"{"label":"phone","scopes":["workspace:hermes"]}"#;
    let member = [
        ("cookie", MEMBER),
        ("origin", PUBLIC),
        ("x-csrf-token", "csrf"),
    ];
    let path = "/api/admin/service-tokens";
    assert_eq!(send(s.front, "POST", path, &member, body).await.0, 403);
    assert_eq!(send(s.front, "POST", path, &[], body).await.0, 401);
    let mixed = r#"{"label":"phone","scopes":["workspace:hermes","chat"]}"#;
    let (status, text) = admin(s.front, "POST", path, mixed).await;
    assert_eq!(status, 400, "{text}");
    let (id, token) = mint(s.front, "phone", &["workspace:hermes"]).await;
    let auth = bearer(&token);
    for (method, path) in [
        ("POST", path.to_string()),
        ("DELETE", format!("{path}/{id}")),
    ] {
        let h = [("authorization", auth.as_str())];
        assert_eq!(
            send(s.front, method, &path, &h, body).await.0,
            403,
            "{method}"
        );
    }
    let (_, listed) = admin(s.front, "GET", path, "").await;
    assert!(listed.contains("workspace:hermes") && !listed.contains("nvs_"));
}

#[tokio::test]
async fn each_carrier_works_and_none_reaches_hermes() {
    let s = stand(None).await;
    let (_, token) = mint(s.front, "phone", &["workspace:hermes"]).await;
    let auth = bearer(&token);
    for (name, value) in [
        ("authorization", auth.as_str()),
        ("x-noevia-proxy-token", token.as_str()),
        ("x-hermes-session-token", token.as_str()),
    ] {
        s.seen.lock().unwrap().clear();
        let path = format!("/app/hermes/api/sessions?a=1&token={token}&b=%20");
        let r = call(s.front, "GET", &path, &[(name, value), ("cookie", ADMIN)]).await;
        assert_eq!(r.0, 200, "{name}");
        let all = upstream(&s.seen);
        assert!(!all.contains(&token) && !all.contains("nvs_"), "{all}");
        let seen = s.seen.lock().unwrap();
        let (path, h) = &seen[0];
        assert_eq!(path, "/api/sessions?a=1&b=%20", "{name}");
        assert_eq!(h.get("authorization"), Some(&bearer(TOKEN)), "{name}");
        assert!(!h.contains_key("x-noevia-proxy-token"));
        assert!(!h.contains_key("x-hermes-session-token"));
        assert!(!h.get("cookie").is_some_and(|c| c.contains("cowork_")));
    }
    // A query token alone is no sign-in for a plain request.
    let path = format!("/app/hermes/api/sessions?token={token}");
    assert_eq!(call(s.front, "GET", &path, &[]).await.0, 401);
    // Two different tokens, or one that is not one: refused.
    let two = [
        ("authorization", auth.as_str()),
        ("x-noevia-proxy-token", "nvs_other"),
    ];
    assert_eq!(call(s.front, "GET", "/app/hermes/", &two).await.0, 401);
    let r = get_with(s.front, "/app/hermes/", "x-noevia-proxy-token", "guess").await;
    assert_eq!(r.0, 401);
}

#[tokio::test]
async fn a_token_writes_without_an_origin_but_never_from_another_site() {
    let s = stand(None).await;
    let (_, token) = mint(s.front, "phone", &["workspace:hermes"]).await;
    let app = ("x-hermes-session-token", token.as_str());
    let path = "/app/hermes/api/webapp/socket-ticket";
    assert_eq!(send(s.front, "POST", path, &[app], "{}").await.0, 200);
    assert_eq!(send(s.front, "POST", path, &[app, OWN], "{}").await.0, 200);
    s.seen.lock().unwrap().clear();
    for h in [
        vec![app, FOREIGN],
        vec![app, ("origin", "null")],
        // A cookie beside the token changes nothing: the token's rules.
        vec![app, FOREIGN, ("cookie", ADMIN)],
    ] {
        assert_eq!(send(s.front, "POST", path, &h, "{}").await.0, 403);
        assert_eq!(
            call(s.front, "GET", "/app/hermes/api/sessions", &h).await.0,
            403
        );
    }
    assert!(s.seen.lock().unwrap().is_empty());
    // The browser's rules are the ones it had: a cookie write still needs to say where it came from.
    let r = send(s.front, "POST", path, &[("cookie", ADMIN)], "{}").await;
    assert_eq!(r.0, 403, "{}", r.1);
    let r = send(s.front, "POST", path, &[("cookie", ADMIN), OWN], "{}").await;
    assert_eq!(r.0, 403, "not PUBLIC_ORIGIN: {}", r.1);
}

async fn echoes(sock: &mut TcpStream) {
    sock.write_all(b"hello").await.unwrap();
    let mut got = [0u8; 5];
    tokio::time::timeout(Duration::from_secs(5), sock.read_exact(&mut got))
        .await
        .expect("echo")
        .unwrap();
    assert_eq!(&got, b"HELLO");
}

#[tokio::test]
async fn a_token_opens_websockets_without_an_origin() {
    let s = stand(None).await;
    let (_, token) = mint(s.front, "phone", &["workspace:hermes"]).await;
    let app = ("x-hermes-session-token", token.as_str());

    // Header: Hermes reads none on a handshake, so it is given its own token in the address.
    let (st, head, mut sock) = ws_open(s.front, "/app/hermes/ws", &[app]).await;
    assert_eq!(st, 101, "{head}");
    echoes(&mut sock).await;
    // The app's own way: the token in the address, replaced on the way.
    let path = format!("/app/hermes/ws?token={token}&x=1");
    let (st, head, _sock) = ws_open(s.front, &path, &[]).await;
    assert_eq!(st, 101, "{head}");
    // With a Hermes ticket nothing is added.
    let (st, head, _sock2) = ws_open(s.front, "/app/hermes/ws?ticket=abc", &[app]).await;
    assert_eq!(st, 101, "{head}");
    {
        let seen = s.seen.lock().unwrap();
        let paths: Vec<&str> = seen.iter().map(|(p, _)| p.as_str()).collect();
        assert_eq!(
            paths,
            [
                format!("/ws?token={TOKEN}").as_str(),
                format!("/ws?x=1&token={TOKEN}").as_str(),
                "/ws?ticket=abc"
            ]
        );
        assert!(!format!("{seen:?}").contains(&token));
    }
    s.seen.lock().unwrap().clear();
    let (st, head, _) = ws_open(s.front, "/app/hermes/ws", &[app, FOREIGN]).await;
    assert_eq!(st, 403, "{head}");
    assert_eq!(ws_open(s.front, "/app/hermes/ws", &[]).await.0, 401);
    let bad = "/app/hermes/ws?token=nvs_nope";
    assert_eq!(ws_open(s.front, bad, &[]).await.0, 401);
    // A cookie alone still needs its own Origin.
    let st = ws_open(s.front, "/app/hermes/ws", &[("cookie", ADMIN)])
        .await
        .0;
    assert_eq!(st, 403);
    assert!(s.seen.lock().unwrap().is_empty());
}

#[tokio::test]
async fn revoking_the_token_closes_its_socket_and_ends_its_requests() {
    let s = stand(Some(100)).await;
    let (id, token) = mint(s.front, "phone", &["workspace:hermes"]).await;
    let app = ("x-hermes-session-token", token.as_str());
    let (st, head, mut sock) = ws_open(s.front, "/app/hermes/ws", &[app]).await;
    assert_eq!(st, 101, "{head}");
    tokio::time::sleep(Duration::from_millis(450)).await;
    echoes(&mut sock).await;

    revoke(s.front, &id).await;
    let mut buf = [0u8; 16];
    let closed = tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            match sock.read(&mut buf).await {
                Ok(0) | Err(_) => return,
                Ok(_) => {}
            }
        }
    })
    .await;
    assert!(closed.is_ok(), "closed within the re-check interval");
    let r = get_with(s.front, "/app/hermes/", "x-hermes-session-token", &token).await;
    assert_eq!(r.0, 401, "{}", r.2);
    assert_eq!(ws_open(s.front, "/app/hermes/ws", &[app]).await.0, 401);
}

#[tokio::test]
async fn the_apps_first_question_is_answered_only_while_a_token_exists() {
    let s = stand(None).await;
    // Nobody connected an app: as before.
    assert_eq!(call(s.front, "GET", STATUS, &[]).await.0, 401);
    assert!(s.seen.lock().unwrap().is_empty());

    let (id, token) = mint(s.front, "phone", &["workspace:hermes"]).await;
    let want = serde_json::json!({
        "version": "1.0.4", "auth_required": false, "auth_providers": [], "auth_flows": []
    });
    let tunnel = [("cookie", "__cf_bm=x")];
    for headers in [&[][..], &tunnel[..]] {
        let r = call(s.front, "GET", STATUS, headers).await;
        assert_eq!(r.0, 200, "{}", r.2);
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&r.2).unwrap(),
            want
        );
        assert!(!r.1.contains_key("set-cookie"));
    }
    for (_, h) in s.seen.lock().unwrap().iter() {
        assert!(
            !h.contains_key("authorization") && !h.contains_key("cookie"),
            "{h:?}"
        );
    }
    // Signed in by the token, the app hears the same; the browser hears Hermes's own.
    let r = get_with(s.front, STATUS, "x-hermes-session-token", &token).await;
    assert_eq!(r.0, 200);
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&r.2).unwrap(),
        want
    );
    let r = get_with(s.front, STATUS, "x-hermes-session-token", "nvs_wrong").await;
    assert_eq!(r.0, 401);
    let r = call(s.front, "GET", STATUS, &[("cookie", ADMIN)]).await;
    assert!(r.2.contains("\"auth_required\":true"), "{}", r.2);
    // Only the status, and only reading it.
    for (method, path) in [
        ("GET", "/app/hermes/api/auth/providers"),
        ("GET", "/app/hermes/api/status/x"),
        ("POST", STATUS),
    ] {
        assert_eq!(
            call(s.front, method, path, &[]).await.0,
            401,
            "{method} {path}"
        );
    }
    revoke(s.front, &id).await;
    assert_eq!(call(s.front, "GET", STATUS, &[]).await.0, 401);
}

#[tokio::test]
async fn repeated_bad_tokens_are_slowed_and_a_good_one_is_not() {
    let s = stand(None).await;
    let (_, token) = mint(s.front, "phone", &["workspace:hermes"]).await;
    let mut statuses = Vec::new();
    for n in 0..12 {
        let bad = format!("nvs_guess{n}");
        statuses.push(
            get_with(s.front, "/app/hermes/", "x-noevia-proxy-token", &bad)
                .await
                .0,
        );
    }
    assert_eq!(statuses[..10], [401; 10]);
    assert_eq!(statuses[10..], [429, 429]);
    let r = get_with(s.front, "/app/hermes/", "x-noevia-proxy-token", &token).await;
    assert_eq!(r.0, 200);
}
