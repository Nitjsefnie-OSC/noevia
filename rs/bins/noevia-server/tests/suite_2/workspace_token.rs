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
    call, front_env, front_x, hermes_standin, hex, seed, token_file, workspace, ws_open, Reply,
    Seen, A, ADMIN, B, MEMBER, OWN, TOKEN,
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
    stand_env(recheck_ms, &[]).await
}

async fn stand_env(recheck_ms: Option<u64>, more: &[(&'static str, &str)]) -> Stand {
    let data = tempfile::tempdir().unwrap();
    seed(data.path());
    let tf = token_file(data.path());
    let (n8n_at, n8n) = workspace().await;
    let (hermes, seen) = hermes_standin(Arc::default()).await;
    let front = front_env(
        data.path(),
        Some(n8n_at),
        Some(hermes),
        Some(&tf),
        recheck_ms,
        more,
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
    let path = "/app/hermes/api/sessions";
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

/// A Diary lock of the administrator's account: on these keys, or on all of it.
fn diary_lock(dir: &std::path::Path, keys: &[&str], whole_account: bool) {
    use std::os::unix::fs::PermissionsExt as _;
    let now = noevia_server::identity::now_ms();
    let times = |tainted: bool, at: i64| {
        serde_json::json!({ "tainted": tainted, "firstTaintedAtMs": at, "lastReadAtMs": at,
            "minClearAtMs": at, "lastGrantId": null, "clearedAtMs": null })
    };
    let mut account = times(whole_account, if whole_account { now } else { 0 });
    account["lastTokenId"] = serde_json::Value::Null;
    account["migratedFromV3"] = false.into();
    let mut tokens = serde_json::Map::new();
    for key in keys {
        let mut lock = times(true, now);
        lock["tokenId"] = (*key).into();
        lock["labelSnapshot"] = "qa".into();
        lock["readCount"] = 1.into();
        tokens.insert((*key).to_owned(), lock);
    }
    let user = dir.join("users").join(A);
    std::fs::create_dir_all(&user).unwrap();
    let file = user.join("hermes-diary-tainted.json");
    let doc = serde_json::json!({ "version": 4, "accountTaint": account,
        "tokens": tokens, "sessionLineages": {} });
    std::fs::write(&file, doc.to_string()).unwrap();
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600)).unwrap();
}

const PER_KEY: &[(&str, &str)] = &[("NOEVIA_DIARY_TAINT_SCOPE", "token")];
const LOCKED: &str = "diary_tainted_external_refused";

/// Another key has read the Diary and is locked. The phone app keeps working, in every way it may carry its own key.
#[tokio::test]
async fn the_phone_app_works_while_another_key_has_the_diary_lock() {
    let s = stand_env(None, PER_KEY).await;
    let (_, phone) = mint(s.front, "phone", &["workspace:hermes"]).await;
    let (reader, _) = mint(s.front, "reader", &["workspace:hermes"]).await;
    diary_lock(s.data.path(), &[&reader], false);
    // The lock is on: who says nothing about itself is refused elsewhere.
    let r = call(s.front, "GET", "/app/n8n/", &[]).await;
    assert!(r.0 == 403 && r.2.contains(LOCKED), "{} {}", r.0, r.2);

    // The app's first question, before it shows its key.
    let r = call(s.front, "GET", STATUS, &[]).await;
    assert_eq!(r.0, 200, "{}", r.2);
    let said: serde_json::Value = serde_json::from_str(&r.2).unwrap();
    let nothing_more =
        serde_json::json!({"auth_required": false, "auth_providers": [], "auth_flows": []});
    assert_eq!(said, nothing_more);
    assert!(s.seen.lock().unwrap().is_empty(), "Hermes was not asked");

    let auth = bearer(&phone);
    for app in [
        ("x-noevia-proxy-token", phone.as_str()),
        ("x-hermes-session-token", phone.as_str()),
        ("authorization", auth.as_str()),
    ] {
        let r = call(s.front, "GET", STATUS, &[app]).await;
        assert_eq!(r.0, 200, "{app:?} {}", r.2);
        let sessions = "/app/hermes/api/sessions";
        assert_eq!(call(s.front, "GET", sessions, &[app]).await.0, 200);
        assert_eq!(send(s.front, "POST", sessions, &[app], "{}").await.0, 200);
        let (st, head, mut sock) = ws_open(s.front, "/app/hermes/api/ws", &[app]).await;
        assert_eq!(st, 101, "{head}");
        echoes(&mut sock).await;
    }
    let path = format!("/app/hermes/api/ws?token={phone}");
    assert_eq!(ws_open(s.front, &path, &[]).await.0, 101);
    // The signed-in browser too; nobody and a wrong key hear that they are not signed in.
    assert_eq!(
        get_with(s.front, "/app/hermes/", "cookie", ADMIN).await.0,
        200
    );
    assert_eq!(call(s.front, "GET", "/app/hermes/", &[]).await.0, 401);
    let r = get_with(s.front, STATUS, "x-noevia-proxy-token", "nvs_wrong").await;
    assert_eq!(r.0, 401);
}

/// The lock's own promise: a locked key gets nowhere, whatever it brings along.
#[tokio::test]
async fn a_key_with_the_diary_lock_never_reaches_hermes() {
    let s = stand_env(None, PER_KEY).await;
    let (_, phone) = mint(s.front, "phone", &["workspace:hermes"]).await;
    let (id, reader) = mint(s.front, "reader", &["workspace:hermes"]).await;
    diary_lock(s.data.path(), &[&id], false);
    let auth = bearer(&reader);
    for key in [
        ("x-noevia-proxy-token", reader.as_str()),
        ("x-hermes-session-token", reader.as_str()),
        ("authorization", auth.as_str()),
    ] {
        for with in [vec![key], vec![key, ("cookie", ADMIN)]] {
            for path in [STATUS, "/app/hermes/", "/app/hermes/api/sessions"] {
                let r = call(s.front, "GET", path, &with).await;
                assert!(
                    r.0 == 403 && r.2.contains(LOCKED),
                    "{with:?} {path}: {} {}",
                    r.0,
                    r.2
                );
            }
            let r = send(s.front, "POST", "/app/hermes/api/sessions", &with, "{}").await;
            assert_eq!(r.0, 403, "{with:?}");
            assert_eq!(ws_open(s.front, "/app/hermes/api/ws", &with).await.0, 403);
        }
    }
    let path = format!("/app/hermes/api/ws?token={reader}");
    for with in [&[][..], &[("cookie", ADMIN)][..]] {
        assert_eq!(ws_open(s.front, &path, with).await.0, 403);
    }
    // Beside a free key it is one of two, and neither counts.
    let two = [
        ("x-noevia-proxy-token", phone.as_str()),
        ("authorization", auth.as_str()),
    ];
    assert_eq!(call(s.front, "GET", "/app/hermes/", &two).await.0, 401);
    // An address below /app/hermes/ that means another one is not let past the lock.
    for path in [
        "/app/hermes/../../api/web/search",
        "/app/hermes/%2e%2e/%2e%2e/api/chat",
        "/app/hermes/../n8n/",
        "/app/hermesx",
    ] {
        let r = call(s.front, "GET", path, &[]).await;
        assert!(
            r.0 == 403 && r.2.contains(LOCKED),
            "{path}: {} {}",
            r.0,
            r.2
        );
    }
    // A lock on the whole account holds the phone and the browser as well.
    diary_lock(s.data.path(), &[], true);
    for app in [("x-noevia-proxy-token", phone.as_str()), ("cookie", ADMIN)] {
        let r = call(s.front, "GET", "/app/hermes/api/sessions", &[app]).await;
        assert!(
            r.0 == 403 && r.2.contains(LOCKED),
            "{app:?}: {} {}",
            r.0,
            r.2
        );
    }
    assert!(s.seen.lock().unwrap().is_empty(), "Hermes was never asked");
}

/// The owner may let jobs without a caller go on beside a lock. The locked key stays shut all the same, also beside the
/// cookie of another account; and a free key works beside that cookie.
#[tokio::test]
async fn another_accounts_cookie_never_hides_whose_key_it_is() {
    let s = stand_env(None, PER_KEY).await;
    let (_, phone) = mint(s.front, "phone", &["workspace:hermes"]).await;
    let (id, reader) = mint(s.front, "reader", &["workspace:hermes"]).await;
    let sessions = "/app/hermes/api/sessions";
    diary_lock(s.data.path(), &[&id], false);
    let free = [
        ("x-noevia-proxy-token", phone.as_str()),
        ("cookie", MEMBER),
    ];
    let r = call(s.front, "GET", sessions, &free).await;
    assert_eq!(r.0, 200, "{}", r.2);
    s.seen.lock().unwrap().clear();

    let file = s
        .data
        .path()
        .join("users")
        .join(A)
        .join("hermes-diary-tainted.json");
    let mut lock: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    lock["tokens"][&id]["jobsReleasedAtMs"] = noevia_server::identity::now_ms().into();
    std::fs::write(&file, lock.to_string()).unwrap();
    for cookie in [None, Some(ADMIN), Some(MEMBER)] {
        let mut with = vec![("x-noevia-proxy-token", reader.as_str())];
        with.extend(cookie.map(|c| ("cookie", c)));
        let r = call(s.front, "GET", sessions, &with).await;
        assert!(
            r.0 == 403 && r.2.contains(LOCKED),
            "{cookie:?}: {} {}",
            r.0,
            r.2
        );
        let r = ws_open(s.front, "/app/hermes/api/ws", &with).await;
        assert_eq!(r.0, 403, "{cookie:?}");
    }
    assert!(s.seen.lock().unwrap().is_empty(), "Hermes was never asked");
}

/// A key that gets the lock while its chat is open loses the chat.
#[tokio::test]
async fn an_open_chat_closes_when_its_key_gets_the_diary_lock() {
    let s = stand_env(Some(100), PER_KEY).await;
    let (id, token) = mint(s.front, "phone", &["workspace:hermes"]).await;
    let app = [("x-noevia-proxy-token", token.as_str())];
    let (st, head, mut sock) = ws_open(s.front, "/app/hermes/api/ws", &app).await;
    assert_eq!(st, 101, "{head}");
    tokio::time::sleep(Duration::from_millis(400)).await;
    echoes(&mut sock).await;
    diary_lock(s.data.path(), &[&id], false);
    let mut rest = Vec::new();
    tokio::time::timeout(Duration::from_secs(5), sock.read_to_end(&mut rest))
        .await
        .expect("the chat is closed")
        .ok();
}

#[tokio::test]
async fn a_token_opens_the_gateway_socket_with_a_one_use_ticket() {
    let s = stand(None).await;
    let (_, token) = mint(s.front, "phone", &["workspace:hermes"]).await;
    let app = ("x-hermes-session-token", token.as_str());
    let ticket = "/api/webapp/socket-ticket?socket=gateway";

    // Header carrier, and the app's own way: the token in the address, removed on the way.
    let in_address = format!("/app/hermes/api/ws?token={token}&profile=a");
    for (path, headers, asked, opened) in [
        (
            "/app/hermes/api/ws",
            &[app][..],
            ticket.to_string(),
            "/api/ws?ticket=tkt-1",
        ),
        (
            in_address.as_str(),
            &[][..],
            format!("{ticket}&profile=a"),
            "/api/ws?profile=a&ticket=tkt-1",
        ),
    ] {
        s.seen.lock().unwrap().clear();
        let (st, head, mut sock) = ws_open(s.front, path, headers).await;
        assert_eq!(st, 101, "{head}");
        echoes(&mut sock).await;
        let seen = s.seen.lock().unwrap();
        let paths: Vec<&str> = seen.iter().map(|(p, _)| p.as_str()).collect();
        assert_eq!(paths, [asked.as_str(), opened]);
        // Hermes's token is in the ticket request's header and in no address.
        assert_eq!(seen[0].1.get("authorization"), Some(&bearer(TOKEN)));
        assert!(!paths.join(" ").contains(TOKEN));
        assert!(!format!("{seen:?}").contains(&token));
    }

    // The ticket request carries nothing else of the caller's.
    s.seen.lock().unwrap().clear();
    let extra = [app, ("user-agent", "phone/1"), ("x-marker", "1")];
    assert_eq!(ws_open(s.front, "/app/hermes/api/ws", &extra).await.0, 101);
    let mut names: Vec<String> = s.seen.lock().unwrap()[0].1.keys().cloned().collect();
    names.sort();
    names.retain(|n| n != "content-length");
    // The front's own header, not the caller's: plain Hermes requests close their upstream
    // connection (noevia#3870).
    let connection = s.seen.lock().unwrap()[0].1.get("connection").cloned();
    assert_eq!(connection.as_deref(), Some("close"));
    assert_eq!(
        names,
        [
            "authorization",
            "connection",
            "host",
            "x-forwarded-for",
            "x-forwarded-host",
            "x-forwarded-prefix",
            "x-forwarded-proto"
        ]
    );

    // With the app's own ticket nothing is asked.
    s.seen.lock().unwrap().clear();
    let (st, head, _sock) = ws_open(s.front, "/app/hermes/api/ws?ticket=abc", &[app]).await;
    assert_eq!(st, 101, "{head}");
    assert_eq!(s.seen.lock().unwrap().len(), 1);
    assert_eq!(s.seen.lock().unwrap()[0].0, "/api/ws?ticket=abc");

    // No other socket is opened for a token, bare or with a ticket: Hermes is not even asked.
    for path in [
        "/app/hermes/ws?x=1",
        "/app/hermes/api/host-terminal",
        "/app/hermes/api/host-terminal?ticket=abc",
        "/app/hermes/api/audio/speak?ticket=abc",
        "/app/hermes/api/plugins/p/ws",
        "/app/hermes/api/ws/",
    ] {
        s.seen.lock().unwrap().clear();
        let (st, head, _) = ws_open(s.front, path, &[app]).await;
        assert_eq!(st, 403, "{path}: {head}");
        assert!(s.seen.lock().unwrap().is_empty(), "{path}");
    }

    // No ticket, no socket: 502, and nothing is opened.
    for profile in ["missing", "junk"] {
        s.seen.lock().unwrap().clear();
        let path = format!("/app/hermes/api/ws?profile={profile}");
        let (st, head, _) = ws_open(s.front, &path, &[app]).await;
        assert_eq!(st, 502, "{profile}: {head}");
        assert_eq!(s.seen.lock().unwrap().len(), 1, "{profile}");
    }

    s.seen.lock().unwrap().clear();
    let (st, head, _) = ws_open(s.front, "/app/hermes/api/ws", &[app, FOREIGN]).await;
    assert_eq!(st, 403, "{head}");
    assert_eq!(ws_open(s.front, "/app/hermes/api/ws", &[]).await.0, 401);
    let bad = "/app/hermes/api/ws?token=nvs_nope";
    assert_eq!(ws_open(s.front, bad, &[]).await.0, 401);
    // A cookie alone still needs its own Origin.
    let st = ws_open(s.front, "/app/hermes/api/ws", &[("cookie", ADMIN)])
        .await
        .0;
    assert_eq!(st, 403);
    assert!(s.seen.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_token_may_ask_for_a_gateway_ticket_and_no_other() {
    let s = stand(None).await;
    let (_, token) = mint(s.front, "phone", &["workspace:hermes"]).await;
    let app = [("x-hermes-session-token", token.as_str())];
    let ticket = "/app/hermes/api/webapp/socket-ticket";

    let (st, text) = send(
        s.front,
        "POST",
        &format!("{ticket}?socket=gateway"),
        &app,
        "",
    )
    .await;
    assert_eq!((st, text.contains("tkt-1")), (200, true), "{text}");
    assert_eq!(s.seen.lock().unwrap().len(), 1);

    // Every other way to a terminal, voice, relay, plugin or window ticket is refused, and Hermes
    // (which would mint them for the deployment token) is never asked.
    s.seen.lock().unwrap().clear();
    let batch = r#"{"sockets":["host-terminal"]}"#;
    for (method, path, body) in [
        ("POST", format!("{ticket}?socket=host-terminal"), ""),
        ("POST", format!("{ticket}?socket=speak-stream"), ""),
        (
            "POST",
            format!("{ticket}?socket=gateway&socket=host-terminal"),
            "",
        ),
        ("POST", format!("{ticket}?socket=gateway&plugin=p"), ""),
        ("POST", format!("{ticket}?socket=gateway"), batch),
        ("POST", ticket.to_string(), batch),
        ("GET", format!("{ticket}?socket=gateway"), ""),
        ("POST", format!("{ticket}/?socket=gateway"), ""),
        (
            "POST",
            "/app/hermes/api/webapp/window-ticket".to_string(),
            "",
        ),
        ("POST", "/app/hermes/webapp/window-session".to_string(), ""),
        // The same, spelled with percent-escapes that Hermes would decode.
        (
            "POST",
            "/app/hermes/api/w%65bapp/socket-ticket?socket=host-terminal".to_string(),
            "",
        ),
        (
            "POST",
            "/app/hermes/%61pi/webapp/socket-ticket?socket=host-terminal".to_string(),
            "",
        ),
        (
            "POST",
            "/app/hermes/w%65bapp/window-session".to_string(),
            "",
        ),
        ("GET", "/app/hermes/api/%73essions".to_string(), ""),
    ] {
        let (st, text) = send(s.front, method, &path, &app, body).await;
        assert_eq!(st, 403, "{method} {path}: {text}");
    }
    assert!(s.seen.lock().unwrap().is_empty(), "{:?}", s.seen);

    // The administrator's own browser keeps what it had.
    let cookie = [
        ("cookie", ADMIN),
        ("origin", PUBLIC),
        ("x-csrf-token", "csrf"),
    ];
    let path = format!("{ticket}?socket=host-terminal");
    let (st, text) = send(s.front, "POST", &path, &cookie, "").await;
    assert_eq!(st, 200, "{text}");
}

/// #4169: Hermes Desktop dials the gateway socket from a `file://` page, and its `Origin` cannot be removed.
#[tokio::test]
async fn hermes_desktop_opens_the_gateway_socket_from_a_file_page_and_nothing_else() {
    let s = stand(None).await;
    let (_, token) = mint(s.front, "desktop", &["workspace:hermes"]).await;
    let app = ("x-hermes-session-token", token.as_str());
    let socket = "/app/hermes/api/ws";
    let in_address = format!("{socket}?token={token}");

    // The desktop's origin, with the token in a header or in the address: the socket opens.
    {
        let origin = "file://";
        for (path, carrier) in [(socket, &[app][..]), (in_address.as_str(), &[][..])] {
            let mut headers = carrier.to_vec();
            headers.push(("origin", origin));
            let (st, head, _sock) = ws_open(s.front, path, &headers).await;
            assert_eq!(st, 101, "{origin} {path}: {head}");
        }
    }
    // The phone app sends none.
    assert_eq!(ws_open(s.front, socket, &[app]).await.0, 101);

    // Without a token the origin buys nothing: no sign-in, and a cookie alone needs its own site's origin.
    s.seen.lock().unwrap().clear();
    for origin in ["file://", "null"] {
        assert_eq!(
            ws_open(s.front, socket, &[("origin", origin)]).await.0,
            401,
            "{origin}"
        );
        let cookie = [("cookie", ADMIN), ("origin", origin)];
        assert_eq!(
            ws_open(s.front, socket, &cookie).await.0,
            403,
            "cookie {origin}"
        );
    }
    // Any other origin stays foreign, with a token too: other sites, other file addresses, two origins,
    // look-alikes.
    for origin in [
        "https://elsewhere.test",
        "https://evil.example",
        "http://front.test.evil.example",
        "file:///",
        "file:///etc/passwd",
        "FILE://",
        "null",
        "Null",
        "app://hermes",
    ] {
        let (st, head, _) = ws_open(s.front, socket, &[app, ("origin", origin)]).await;
        assert_eq!(st, 403, "{origin}: {head}");
    }
    let two = [
        app,
        ("origin", "file://"),
        ("origin", "https://evil.example"),
    ];
    assert_eq!(ws_open(s.front, socket, &two).await.0, 403, "two origins");
    assert!(s.seen.lock().unwrap().is_empty(), "{:?}", s.seen);

    // Odd spellings of the same address are not the gateway socket either.
    let desktop = [app, ("origin", "file://")];
    for path in [
        "/app/hermes//api/ws",
        "/app/hermes/api/w%73",
        "/app/hermes/api/./ws",
        "/app/hermes/api/../api/ws",
        "/app/hermes/api/ws%2F",
        "/app/hermes/%2e%2e/api/ws",
    ] {
        let (st, head, _) = ws_open(s.front, path, &desktop).await;
        assert!((400..500).contains(&st), "{path}: {st} {head}");
    }
    assert!(s.seen.lock().unwrap().is_empty(), "{:?}", s.seen);

    // The allowance is for that one handshake: no other route, method or socket takes the desktop origin.
    for path in [
        "/app/hermes/api/host-terminal",
        "/app/hermes/ws",
        "/app/hermes/api/ws/",
        "/app/hermes/api/webapp/socket-ticket",
    ] {
        let (st, head, _) = ws_open(s.front, path, &desktop).await;
        assert_eq!(st, 403, "{path}: {head}");
    }
    for (method, path) in [
        ("GET", "/app/hermes/api/sessions"),
        ("GET", STATUS),
        (
            "POST",
            "/app/hermes/api/webapp/socket-ticket?socket=gateway",
        ),
        ("POST", "/app/hermes/api/sessions"),
    ] {
        let (st, text) = send(s.front, method, path, &desktop, "").await;
        assert_eq!(st, 403, "{method} {path}: {text}");
    }
    assert!(s.seen.lock().unwrap().is_empty(), "{:?}", s.seen);
}

/// The desktop origin is only an exception to the origin rule: the token is still looked up, throttled and revoked.
#[tokio::test]
async fn the_desktop_origin_still_needs_a_good_token() {
    let s = stand(None).await;
    let (id, token) = mint(s.front, "desktop", &["workspace:hermes"]).await;
    let socket = "/app/hermes/api/ws";
    let file = ("origin", "file://");
    let bearer_value = bearer(&token);

    // Each carrier the app may use opens the socket.
    for carrier in [
        ("x-hermes-session-token", token.as_str()),
        ("x-noevia-proxy-token", token.as_str()),
        ("authorization", bearer_value.as_str()),
    ] {
        let (st, head, _sock) = ws_open(s.front, socket, &[carrier, file]).await;
        assert_eq!(st, 101, "{}: {head}", carrier.0);
    }
    let in_address = format!("{socket}?token={token}");
    assert_eq!(ws_open(s.front, &in_address, &[file]).await.0, 101);

    // A token that was never made is refused, in every carrier.
    s.seen.lock().unwrap().clear();
    let random = "nvs_0123456789abcdefghijklmnopqrstuvwxyzABCDEF";
    let random_address = format!("{socket}?token={random}");
    for (path, carrier) in [
        (socket, ("x-hermes-session-token", random)),
        (socket, ("x-noevia-proxy-token", random)),
        (
            socket,
            (
                "authorization",
                "Bearer nvs_0123456789abcdefghijklmnopqrstuvwxyzABCDEF",
            ),
        ),
        (random_address.as_str(), ("x-unrelated", "1")),
    ] {
        let (st, head, _) = ws_open(s.front, path, &[carrier, file]).await;
        assert_eq!(st, 401, "{}: {head}", carrier.0);
    }

    // Revoked, it is refused too.
    revoke(s.front, &id).await;
    for (path, headers) in [
        (
            socket,
            vec![("x-hermes-session-token", token.as_str()), file],
        ),
        (socket, vec![("x-noevia-proxy-token", token.as_str()), file]),
        (socket, vec![("authorization", bearer_value.as_str()), file]),
        (in_address.as_str(), vec![file]),
    ] {
        let (st, head, _) = ws_open(s.front, path, &headers).await;
        assert_eq!(st, 401, "{path}: {head}");
    }
    assert!(s.seen.lock().unwrap().is_empty(), "{:?}", s.seen);
}

/// ...and the failures count: ten bad tokens with the desktop origin close the address for the minute.
#[tokio::test]
async fn bad_tokens_with_the_desktop_origin_are_counted_and_then_refused() {
    let s = stand(None).await;
    let (_, token) = mint(s.front, "desktop", &["workspace:hermes"]).await;
    let socket = "/app/hermes/api/ws";
    let file = ("origin", "file://");
    let mut statuses = Vec::new();
    for n in 0..12 {
        let bad = format!("nvs_guess{n}");
        let (st, _, _) = ws_open(s.front, socket, &[("x-hermes-session-token", &bad), file]).await;
        statuses.push(st);
    }
    assert_eq!(statuses[..10], [401; 10]);
    assert_eq!(statuses[10..], [429; 2]);
    // Now even the good token waits out the minute, with the desktop origin as without.
    s.seen.lock().unwrap().clear();
    let good = ("x-hermes-session-token", token.as_str());
    assert_eq!(ws_open(s.front, socket, &[good, file]).await.0, 429);
    assert_eq!(ws_open(s.front, socket, &[good]).await.0, 429);
    assert!(s.seen.lock().unwrap().is_empty(), "{:?}", s.seen);
}

#[tokio::test]
async fn revoking_the_token_closes_its_socket_and_ends_its_requests() {
    let s = stand(Some(100)).await;
    let (id, token) = mint(s.front, "phone", &["workspace:hermes"]).await;
    let app = ("x-hermes-session-token", token.as_str());
    let (st, head, mut sock) = ws_open(s.front, "/app/hermes/api/ws", &[app]).await;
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
    assert_eq!(ws_open(s.front, "/app/hermes/api/ws", &[app]).await.0, 401);
}

#[tokio::test]
async fn the_apps_first_question_is_answered_only_while_a_token_exists() {
    let s = stand(None).await;
    // Nobody connected an app: as before.
    assert_eq!(call(s.front, "GET", STATUS, &[]).await.0, 401);
    assert!(s.seen.lock().unwrap().is_empty());

    let (id, token) = mint(s.front, "phone", &["workspace:hermes"]).await;
    let want = serde_json::json!({
        "auth_required": false, "auth_providers": [], "auth_flows": []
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
    // Hermes is not asked: a stranger reaches nothing.
    assert!(s.seen.lock().unwrap().is_empty());
    // Signed in by the token, the app also hears the version (and active_agents defaulting to 0
    // when omitted upstream); the browser hears Hermes's own.
    let full = serde_json::json!({
        "version": "1.0.4", "active_agents": 0, "auth_required": false, "auth_providers": [], "auth_flows": []
    });
    let r = get_with(s.front, STATUS, "x-hermes-session-token", &token).await;
    assert_eq!(r.0, 200);
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&r.2).unwrap(),
        full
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
async fn an_address_that_guesses_is_refused_before_any_token_is_looked_up() {
    let s = stand(None).await;
    let (_, token) = mint(s.front, "phone", &["workspace:hermes"]).await;
    let good = [("x-noevia-proxy-token", token.as_str())];
    let mut statuses = Vec::new();
    for n in 0..10 {
        let bad = format!("nvs_guess{n}");
        statuses.push(
            get_with(s.front, "/app/hermes/", "x-noevia-proxy-token", &bad)
                .await
                .0,
        );
    }
    assert_eq!(statuses, [401; 10]);
    // Ten are allowed; a good token still works.
    assert_eq!(call(s.front, "GET", "/app/hermes/", &good).await.0, 200);
    for n in 10..12 {
        let bad = format!("nvs_guess{n}");
        let r = get_with(s.front, "/app/hermes/", "x-noevia-proxy-token", &bad).await;
        assert_eq!(r.0, 429, "{n}");
    }
    s.seen.lock().unwrap().clear();
    let r = call(s.front, "GET", "/app/hermes/", &good).await;
    assert_eq!(r.0, 429);
    assert_eq!(r.1.get("retry-after").unwrap(), &["60"]);
    assert!(s.seen.lock().unwrap().is_empty());
    // The browser is not held back.
    let r = call(s.front, "GET", "/app/hermes/", &[("cookie", ADMIN)]).await;
    assert_eq!(r.0, 200);
}

#[tokio::test]
async fn first_questions_are_counted_whether_or_not_a_token_exists() {
    let s = stand(None).await;
    for n in 0..60 {
        assert_eq!(call(s.front, "GET", STATUS, &[]).await.0, 401, "{n}");
    }
    assert_eq!(call(s.front, "GET", STATUS, &[]).await.0, 429);
}

#[tokio::test]
async fn a_hermes_token_lives_thirty_days_at_most() {
    let s = stand(None).await;
    const DAY: i64 = 86_400_000;
    let path = "/api/admin/service-tokens";
    for (label, scope, days, want) in [
        ("phone", "workspace:hermes", None, 30),
        ("long", "workspace:hermes", Some(365), 30),
        ("week", "workspace:hermes", Some(7), 7),
        ("node", "chat", None, 90),
    ] {
        let mut body = serde_json::json!({"label": label, "scopes": [scope]});
        if let Some(days) = days {
            body["days"] = days.into();
        }
        let before = noevia_server::identity::now_ms();
        let (status, text) = admin(s.front, "POST", path, &body.to_string()).await;
        assert_eq!(status, 201, "{text}");
        let v: serde_json::Value = serde_json::from_str(&text).unwrap();
        let lives = v["expiresAt"].as_i64().unwrap() - before;
        assert!(
            (want * DAY..want * DAY + 60_000).contains(&lives),
            "{label}: {lives}"
        );
    }
}

/// One masked text frame from the client (RFC 6455 §5).
async fn ws_say(sock: &mut TcpStream, text: &str) {
    const MASK: [u8; 4] = [7, 11, 13, 17];
    let body = text.as_bytes();
    let mut frame = vec![0x81];
    if body.len() < 126 {
        frame.push(0x80 | body.len() as u8);
    } else {
        frame.push(0x80 | 126);
        frame.extend_from_slice(&u16::try_from(body.len()).unwrap().to_be_bytes());
    }
    frame.extend_from_slice(&MASK);
    frame.extend(body.iter().enumerate().map(|(i, b)| b ^ MASK[i % 4]));
    sock.write_all(&frame).await.unwrap();
}

/// Reads the server's JSON messages until `wanted` takes one. Frames of a test's size only.
async fn ws_hear(
    sock: &mut TcpStream,
    wanted: impl Fn(&serde_json::Value) -> bool,
) -> serde_json::Value {
    let mut message = Vec::new();
    let read = async {
        loop {
            let mut head = [0u8; 2];
            sock.read_exact(&mut head).await.unwrap();
            let len = match head[1] & 0x7f {
                126 => usize::from(sock.read_u16().await.unwrap()),
                127 => usize::try_from(sock.read_u64().await.unwrap()).unwrap(),
                n => usize::from(n),
            };
            assert!(len < 4 * 1024 * 1024, "frame of {len} bytes");
            let mut body = vec![0u8; len];
            sock.read_exact(&mut body).await.unwrap();
            match head[0] & 0x0f {
                0x8 => panic!("closed by Hermes: {:?}", String::from_utf8_lossy(&body)),
                0x9 | 0xa => continue,
                _ => message.extend_from_slice(&body),
            }
            if head[0] & 0x80 == 0 {
                continue;
            }
            let value: serde_json::Value = serde_json::from_slice(&message).unwrap();
            message.clear();
            if wanted(&value) {
                return value;
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(120), read)
        .await
        .expect("Hermes answered in time")
}

/// The phone app's path against the real image with sign-in required.
#[tokio::test]
#[ignore = "needs a running Hermes: scripts/test-hermes-phone-path.sh"]
async fn the_real_hermes_serves_the_phone_path() {
    // A service name, as in production: Noevia takes no other non-loopback address.
    let name = std::env::var("NOEVIA_IT_HERMES").unwrap();
    let hermes = tokio::net::lookup_host(name.as_str())
        .await
        .unwrap()
        .next()
        .unwrap();
    let token_file =
        std::path::PathBuf::from(std::env::var("NOEVIA_IT_HERMES_TOKEN_FILE").unwrap());
    // Hermes itself is behind its sign-in gate, so nothing below passes by accident.
    let direct = call(hermes, "GET", "/api/status", &[]).await;
    assert!(direct.2.contains("\"auth_required\":true"), "{}", direct.2);
    assert_eq!(call(hermes, "GET", "/api/sessions", &[]).await.0, 401);

    let data = tempfile::tempdir().unwrap();
    seed(data.path());
    let front = front_x(data.path(), None, Some(&name), Some(&token_file), None).await;
    let (_, token) = mint(front, "phone", &["workspace:hermes"]).await;
    let app = ("x-hermes-session-token", token.as_str());

    let probe = call(front, "GET", STATUS, &[]).await;
    assert_eq!(
        (probe.0, probe.2.as_str()),
        (
            200,
            r#"{"auth_flows":[],"auth_providers":[],"auth_required":false}"#
        )
    );
    let status = call(front, "GET", STATUS, &[app]).await;
    assert_eq!(status.0, 200, "{}", status.2);
    let status: serde_json::Value = serde_json::from_str(&status.2).unwrap();
    assert!(
        status["version"].as_str().unwrap().starts_with("1.0."),
        "{status}"
    );
    let sessions = call(front, "GET", "/app/hermes/api/sessions", &[app]).await;
    assert_eq!(sessions.0, 200, "{}", sessions.2);

    // Both ways the app can carry the token on a socket, each with a whole chat turn.
    let in_address = format!("/app/hermes/api/ws?token={token}");
    for (path, headers) in [
        (in_address.as_str(), &[][..]),
        ("/app/hermes/api/ws", &[app][..]),
    ] {
        let (st, head, mut sock) = ws_open(front, path, headers).await;
        assert_eq!(st, 101, "{head}");
        ws_hear(&mut sock, |m| m["params"]["type"] == "gateway.ready").await;
        ws_say(
            &mut sock,
            r#"{"jsonrpc":"2.0","id":1,"method":"session.create","params":{}}"#,
        )
        .await;
        let made = ws_hear(&mut sock, |m| m["id"] == 1).await;
        let sid = made["result"]["session_id"]
            .as_str()
            .expect("a session")
            .to_string();
        let ask = serde_json::json!({"jsonrpc": "2.0", "id": 2, "method": "prompt.submit",
            "params": {"session_id": sid, "text": "Say the synthetic words.",
                "submission_id": format!("it-{sid}")}});
        ws_say(&mut sock, &ask.to_string()).await;
        let done = ws_hear(&mut sock, |m| {
            assert!(m.get("error").is_none(), "{m}");
            m["params"]["type"] == "message.complete"
        })
        .await;
        let text = done["params"]["payload"]["text"]
            .as_str()
            .unwrap_or_default();
        assert!(text.contains("SYNTHETIC-REPLY"), "{done}");
        println!(
            "chat turn over {} carrier: ok",
            if headers.is_empty() {
                "address"
            } else {
                "header"
            }
        );
    }

    // The phone token cannot reach the host terminal. Hermes would mint that ticket for the deployment
    // token Noevia adds, so it is Noevia that must refuse: the ticket, and the socket itself.
    let ticket = "/app/hermes/api/webapp/socket-ticket";
    for socket in [
        "host-terminal",
        "speak-stream",
        "transcribe-stream",
        "relay",
        "plugin",
    ] {
        let path = format!("{ticket}?socket={socket}");
        let (st, text) = send(front, "POST", &path, &[app], "").await;
        assert_eq!(st, 403, "{socket}: {text}");
    }
    let batch = r#"{"sockets":["host-terminal"]}"#;
    let (st, text) = send(
        front,
        "POST",
        &format!("{ticket}?socket=gateway"),
        &[app],
        batch,
    )
    .await;
    assert_eq!(st, 403, "{text}");
    // And with the path percent-encoded: Hermes decodes it, so Noevia must not let it through.
    for path in [
        "/app/hermes/api/w%65bapp/socket-ticket?socket=host-terminal",
        "/app/hermes/%61pi/webapp/socket-ticket?socket=host-terminal",
        "/app/hermes/w%65bapp/window-session",
        "/app/hermes/api/webapp/w%69ndow-ticket",
    ] {
        let (st, text) = send(front, "POST", path, &[app], "").await;
        assert_eq!(st, 403, "{path}: {text}");
    }
    let (st, head, _) = ws_open(front, "/app/hermes/api/host%2Dterminal", &[app]).await;
    assert_eq!(st, 403, "{head}");
    let by_address = format!("/app/hermes/api/host-terminal?token={token}");
    for (path, headers) in [
        ("/app/hermes/api/host-terminal", &[app][..]),
        ("/app/hermes/api/host-terminal?ticket=abc", &[app][..]),
        (by_address.as_str(), &[][..]),
    ] {
        let (st, head, _) = ws_open(front, path, headers).await;
        assert_eq!(st, 403, "{path}: {head}");
    }
    // The control: asked straight, with the deployment token, Hermes itself would mint the ticket.
    let deployment = std::fs::read_to_string(&token_file).unwrap();
    let bearer = format!("Bearer {}", deployment.trim());
    let direct = send(
        hermes,
        "POST",
        "/api/webapp/socket-ticket?socket=host-terminal",
        &[("authorization", bearer.as_str())],
        "",
    )
    .await;
    println!(
        "control: Hermes itself answers a host-terminal ticket with {}",
        direct.0
    );
    // ...and decodes an escaped path, which is why Noevia refuses any `%` in a token's path.
    let encoded = send(
        hermes,
        "POST",
        "/api/w%65bapp/socket-ticket?socket=host-terminal",
        &[("authorization", bearer.as_str())],
        "",
    )
    .await;
    println!(
        "control: Hermes itself answers the escaped path with {}",
        encoded.0
    );
    println!("host terminal refused for the phone token: ok");

    // The Noevia token means nothing to Hermes itself, and a bare handshake opens nothing.
    for path in [format!("/api/ws?token={token}"), "/api/ws".to_string()] {
        assert_ne!(ws_open(hermes, &path, &[]).await.0, 101);
    }
}
