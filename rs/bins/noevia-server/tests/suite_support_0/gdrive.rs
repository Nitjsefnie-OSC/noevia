//! Google Drive's token broker and the Connectors writes (sbstndalton/noevia#2190 round 7) through
//! the real front and its real internal store listener. Google is a synthetic server on 127.0.0.1
//! (the loopback overrides GOOGLE_OAUTH_BASE_URL and GOOGLE_DRIVE_*_BASE_URL); the legacy upstream is
//! dead, so a request that fell through to Node would fail. No real account, token or Google endpoint.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]
use super::gdrive_support as support;
use support::*;

use noevia_server::gdrive::Slot;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

const SESSION: &str = "gdrive/session";
const CONNECT: &str = "/api/connectors/gdrive/connect";
const DISCONNECT: &str = "/api/connectors/gdrive/disconnect";
const POLICY: &str = "/api/connectors/gdrive/policy";
const BACKUP_COPY: &str = "/api/connectors/gdrive/backup-copy";

// The golden vector shared with core (server/rust-google-drive.test.cjs): an account's token file
// as Node's gdrive.cjs sealer writes it, with secrets.cjs derive('google-drive-user') of key [7;32].
const NODE_FILE_JSON: &str = r#"{"refreshToken":"synthetic-refresh","email":"ada@example.test","connectedAt":1700000000000,"owner":"aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaaaa"}"#;
const NODE_FILE: &str = "AQIDBAUGBwgJCgsMgIgxgDi+UwWrjb2pgZHTVk5Oe2S+sxp0cQhofG56mOyqJu4MKObbx2YjiOIp95XFlLRpoFsgDgJ1/IeS38BvXz/+MZVPwozLiOOvRCG99kgyZhbaVBN47NmtMEBpqgbKbH3pg0zMV/11xgL0BXiHW9DA/DYPs9ifgguMcyvGCrLfU3M/fg5aQqY2xrOOpQtYrhaJqw43qj4B6g==";

async fn session(
    f: &Front,
    user: &str,
    admin: bool,
    rejected: Option<&str>,
) -> (u16, serde_json::Value) {
    let rej = rejected
        .map(|r| format!(r#","rejected":"{r}""#))
        .unwrap_or_default();
    store(
        f.store,
        SESSION,
        STORE_TOKEN,
        &format!(r#"{{"user":"{user}","admin":{admin}{rej}}}"#),
    )
    .await
}

fn refresh_bodies(up: &Upstream) -> Vec<String> {
    up.seen()
        .into_iter()
        .filter(|s| s.path == "/token" && s.body.contains("grant_type=refresh_token"))
        .map(|s| s.body)
        .collect()
}

#[tokio::test]
async fn a_file_node_sealed_is_read_and_its_refresh_token_never_leaves() {
    let d = tempfile::tempdir().unwrap();
    seed(d.path());
    let up = upstream().await;
    let g = install_oauth(&up, "ada@example.test", Duration::ZERO);
    let f = front(d.path(), &up.base(), &[]).await;
    // Node wrote this file (the vector in core's test decrypts it with secrets.cjs): Rust opens it.
    let dir = d.path().join("google-drive-users");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join(format!("{A}.sealed")), NODE_FILE).unwrap();
    assert_eq!(
        std::str::from_utf8(account_sealer().open(NODE_FILE).unwrap().as_slice()).unwrap(),
        NODE_FILE_JSON
    );

    let (s, first) = session(&f, A, true, None).await;
    assert_eq!(s, 200, "{first}");
    assert_eq!(first["accessToken"], "access-1");
    assert_eq!(first["generation"].as_str().unwrap().len(), 64);
    assert!(first["expiresAt"].as_i64().unwrap() > chrono_now() + 3_000_000);
    let text = first.to_string();
    assert!(
        !text.contains("synthetic-refresh"),
        "a refresh token never reaches Node: {text}"
    );
    let bodies = refresh_bodies(&up);
    assert_eq!(bodies.len(), 1);
    assert!(
        bodies[0].contains("refresh_token=synthetic-refresh")
            && bodies[0].contains("client_id=synthetic-client")
            && bodies[0].contains("client_secret=synthetic-secret")
    );
    // Cached while it lasts: no second refresh, same token and generation.
    let (_, again) = session(&f, A, true, None).await;
    assert_eq!(again, first);
    assert_eq!(g.refreshes.load(Ordering::SeqCst), 1);
    // The state file Node re-reads says A is connected, and carries no secret or email.
    let st = state_file(d.path());
    assert_eq!(st["personal"][A], "connected");
    assert!(!st.to_string().contains("ada@example.test") && !st.to_string().contains("refresh"));
    let mode = std::os::unix::fs::PermissionsExt::mode(
        &std::fs::metadata(d.path().join("gdrive-connections.json"))
            .unwrap()
            .permissions(),
    );
    assert_eq!(mode & 0o777, 0o600);
}

fn chrono_now() -> i64 {
    noevia_server::identity::now_ms()
}

#[tokio::test]
async fn concurrent_sessions_refresh_once_and_a_rejected_token_refreshes_again() {
    let d = tempfile::tempdir().unwrap();
    seed(d.path());
    let up = upstream().await;
    let g = install_oauth(&up, "ada@example.test", Duration::from_millis(400));
    let f = front(d.path(), &up.base(), &[]).await;
    plant_account_file(
        d.path(),
        A,
        r#"{"refreshToken":"r-1","email":null,"connectedAt":5}"#,
    );
    let mut tasks = Vec::new();
    for _ in 0..6 {
        let (addr, token) = (f.store, STORE_TOKEN);
        tasks.push(tokio::spawn(async move {
            store(
                addr,
                SESSION,
                token,
                &format!(r#"{{"user":"{A}","admin":false}}"#),
            )
            .await
        }));
    }
    let mut tokens = std::collections::HashSet::new();
    for t in tasks {
        let (s, body) = t.await.unwrap();
        assert_eq!(s, 200, "{body}");
        tokens.insert(body["accessToken"].as_str().unwrap().to_string());
    }
    assert_eq!(
        tokens.len(),
        1,
        "one refresh served every waiter: {tokens:?}"
    );
    assert_eq!(g.refreshes.load(Ordering::SeqCst), 1);
    // A 401 on the cached token asks for another; a stale "rejected" (some other token) does not.
    let (_, other) = session(&f, A, false, Some("some-other-token")).await;
    assert_eq!(g.refreshes.load(Ordering::SeqCst), 1, "{other}");
    let (s, next) = session(&f, A, false, Some("access-1")).await;
    assert_eq!(s, 200);
    assert_eq!(next["accessToken"], "access-2");
    assert_eq!(g.refreshes.load(Ordering::SeqCst), 2);
    // The second 401 on a fresh token drops that sign-in's cache (by generation); another is left alone.
    let generation = next["generation"].as_str().unwrap();
    let (_, dropped) = store(
        f.store,
        "gdrive/reject",
        STORE_TOKEN,
        &format!(
            r#"{{"user":"{A}","admin":false,"generation":"{}"}}"#,
            "0".repeat(64)
        ),
    )
    .await;
    assert_eq!(dropped["dropped"], false);
    let (_, dropped) = store(
        f.store,
        "gdrive/reject",
        STORE_TOKEN,
        &format!(r#"{{"user":"{A}","admin":false,"generation":"{generation}"}}"#),
    )
    .await;
    assert_eq!(dropped["dropped"], true);
    let (_, fresh) = session(&f, A, false, None).await;
    assert_eq!(fresh["accessToken"], "access-3");
}

#[tokio::test]
async fn the_refusals_are_typed() {
    let d = tempfile::tempdir().unwrap();
    seed(d.path());
    let up = upstream().await;
    install_oauth(&up, "ada@example.test", Duration::ZERO);
    let f = front(d.path(), &up.base(), &[]).await;
    // No connection at all.
    let (s, b) = session(&f, A, false, None).await;
    assert_eq!(
        (s, b["code"].as_str(), b["status"].as_u64()),
        (409, Some("disconnected"), Some(409)),
        "{b}"
    );
    assert_eq!(
        up.count("/token"),
        0,
        "nothing is asked of Google for a disconnected account"
    );
    // A revoked grant.
    plant_account_file(d.path(), A, r#"{"refreshToken":"r-1","connectedAt":5}"#);
    up.set(|r: &Seen| {
        if r.path == "/token" {
            reply("400 Bad Request", r#"{"error":"invalid_grant"}"#)
        } else {
            reply("404 Not Found", "")
        }
    });
    let (s, b) = session(&f, A, false, None).await;
    assert_eq!((s, b["code"].as_str()), (409, Some("reconnect")), "{b}");
    assert!(b["error"].as_str().unwrap().contains("Connect again"));
    // Google down.
    up.set(|_: &Seen| reply("503 Unavailable", ""));
    let (s, b) = session(&f, A, false, None).await;
    assert_eq!((s, b["code"].as_str()), (502, Some("transient")), "{b}");
    // A file no key opens reads as an error state, never as a token.
    std::fs::write(
        d.path()
            .join("google-drive-users")
            .join(format!("{B}.sealed")),
        "bm90IHNlYWxlZA==",
    )
    .unwrap();
    let (s, b) = session(&f, B, false, None).await;
    assert_eq!((s, b["code"].as_str()), (409, Some("reconnect")), "{b}");
    // Bad input.
    assert_eq!(store(f.store, SESSION, "wrong-token", "{}").await.0, 401);
    assert_eq!(
        store(f.store, SESSION, STORE_TOKEN, "not json").await.0,
        400
    );
    assert_eq!(
        store(f.store, SESSION, STORE_TOKEN, r#"{"user":""}"#)
            .await
            .0,
        400
    );
    let (s, b) = session(&f, "../../etc/passwd", false, None).await;
    assert_eq!(s, 502, "{b}");
    assert_eq!(
        store(f.store, "gdrive/nope", STORE_TOKEN, r#"{"user":"x"}"#)
            .await
            .0,
        404
    );
}

#[tokio::test]
async fn the_device_sign_in_through_the_connectors_routes() {
    let d = tempfile::tempdir().unwrap();
    let db = seed(d.path());
    let up = upstream().await;
    let g = install_oauth(&up, "bob@example.test", Duration::ZERO);
    let f = front(d.path(), &up.base(), &[]).await;
    let addr = f.addr;
    // The gate comes first; nothing outbound happens before it.
    assert_eq!(http(addr, "POST", CONNECT, "", "", b"{}").await.status, 401);
    assert_eq!(
        http(addr, "POST", CONNECT, MEMBER, "", b"{}").await.status,
        403,
        "no CSRF header"
    );
    assert!(up.seen().is_empty());

    let r = send(addr, "POST", CONNECT, MEMBER, "").await;
    assert_eq!(r.status, 200, "{}", r.text);
    let v = r.json();
    assert_eq!(
        (
            v["id"].as_str(),
            v["name"].as_str(),
            v["configured"].as_bool(),
            v["state"].as_str()
        ),
        (
            Some("gdrive"),
            Some("Google Drive"),
            Some(true),
            Some("pending")
        )
    );
    assert_eq!(v["userCode"], "ABCD-EFGH");
    assert_eq!(v["verificationUrl"], "https://www.google.com/device");
    assert!(v["expiresAt"].as_i64().unwrap() > chrono_now());
    assert!(v["backup"].is_null());
    assert_eq!(v["email"], serde_json::Value::Null);
    let names: Vec<&str> = v["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        [
            "drive_search_files",
            "drive_read_file",
            "drive_get_metadata",
            "drive_list_recent",
            "drive_create_file",
            "drive_update_file",
            "drive_trash_file"
        ]
    );
    assert_eq!(v["tools"][0]["label"], "Search files");
    assert_eq!(
        (
            v["tools"][0]["write"].as_bool(),
            v["tools"][0]["mode"].as_str()
        ),
        (Some(false), Some("allow"))
    );
    assert_eq!(
        (
            v["tools"][4]["write"].as_bool(),
            v["tools"][4]["mode"].as_str()
        ),
        (Some(true), Some("ask"))
    );
    // A second connect while it is pending gets the same sign-in, without asking Google again.
    let again = send(addr, "POST", CONNECT, MEMBER, "").await.json();
    assert_eq!(again["userCode"], "ABCD-EFGH");
    assert_eq!(up.count("/device/code"), 1);
    let start = &up.seen()[0];
    assert!(
        start.body.contains("client_id=synthetic-client")
            && start.body.contains(
                "scope=https%3A%2F%2Fwww.googleapis.com%2Fauth%2Fdrive.file+openid+email"
            ),
        "{}",
        start.body
    );
    // Not approved yet: still pending, no file.
    assert!(read_account_file(d.path(), B).is_none());

    g.granted.store(1, Ordering::SeqCst);
    let started = Instant::now();
    while read_account_file(d.path(), B).is_none() {
        assert!(
            started.elapsed() < Duration::from_secs(20),
            "the poll never saved the sign-in"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let saved = read_account_file(d.path(), B).unwrap();
    assert_eq!(saved["refreshToken"], "refresh-0");
    assert_eq!(saved["email"], "bob@example.test");
    assert_eq!(saved["owner"], B);
    assert!(saved["connectedAt"].is_number());
    let plain = std::fs::read_to_string(
        d.path()
            .join("google-drive-users")
            .join(format!("{B}.sealed")),
    )
    .unwrap();
    let plain = account_sealer().open(&plain).unwrap();
    let plain = std::str::from_utf8(plain.as_slice()).unwrap();
    assert!(
        plain.starts_with(
            r#"{"refreshToken":"refresh-0","email":"bob@example.test","connectedAt":"#
        ) && plain.ends_with(&format!(r#","owner":"{B}"}}"#)),
        "core's key order: {plain}"
    );
    let raw = std::fs::read_to_string(
        d.path()
            .join("google-drive-users")
            .join(format!("{B}.sealed")),
    )
    .unwrap();
    assert!(!raw.contains("refresh-0") && !raw.contains("bob@example.test"));
    let mode = std::os::unix::fs::PermissionsExt::mode(
        &std::fs::metadata(
            d.path()
                .join("google-drive-users")
                .join(format!("{B}.sealed")),
        )
        .unwrap()
        .permissions(),
    );
    assert_eq!(mode & 0o777, 0o600);
    assert_eq!(state_file(d.path())["personal"][B], "connected");

    let (_, v) = gdrive_view(&f, MEMBER).await;
    assert_eq!(
        (v["state"].as_str(), v["email"].as_str()),
        (Some("connected"), Some("bob@example.test"))
    );
    assert!(v["connectedAt"].is_number());
    // The first access token came with the grant: the broker serves it without a refresh.
    let (_, s1) = session(&f, B, false, None).await;
    assert_eq!(s1["accessToken"], "access-0");
    assert_eq!(g.refreshes.load(Ordering::SeqCst), 0);

    // Disconnect revokes at Google first, then deletes the file; the account's other state is untouched.
    let r = send(addr, "POST", DISCONNECT, MEMBER, "").await;
    assert_eq!(r.status, 200);
    assert_eq!(r.json()["state"], "disconnected");
    assert!(read_account_file(d.path(), B).is_none());
    let revoke = up.seen().into_iter().find(|s| s.path == "/revoke").unwrap();
    assert!(revoke.body.contains("token=refresh-0"));
    assert_eq!(session(&f, B, false, None).await.0, 409);
    assert!(state_file(d.path())["personal"].get(B).is_none());
    drop(db);
}

#[tokio::test]
async fn a_declined_or_expired_code_says_so_and_a_registered_build_is_required() {
    let d = tempfile::tempdir().unwrap();
    seed(d.path());
    let up = upstream().await;
    install_oauth(&up, "x@example.test", Duration::ZERO);
    let f = front(d.path(), &up.base(), &[]).await;
    // Google refuses the grant: the account sees why on its next look.
    let base = up.clone();
    up.set(move |r: &Seen| match r.path.as_str() {
        "/device/code" => reply("200 OK", r#"{"device_code":"d","user_code":"WXYZ","verification_uri":"https://g.example/device","expires_in":1800,"interval":1}"#),
        "/token" => reply("400 Bad Request", r#"{"error":"access_denied"}"#),
        _ => reply("404 Not Found", ""),
    });
    let _ = base;
    let v = send(f.addr, "POST", CONNECT, MEMBER, "").await.json();
    assert_eq!(v["state"], "pending");
    assert_eq!(
        v["verificationUrl"], "https://g.example/device",
        "verification_uri is read too"
    );
    let started = Instant::now();
    loop {
        let (_, v) = gdrive_view(&f, MEMBER).await;
        if v["state"] == "disconnected" {
            assert_eq!(
                v["message"],
                "Access was declined on Google’s page. Connect again to retry."
            );
            break;
        }
        assert!(started.elapsed() < Duration::from_secs(20), "{v}");
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    // A build with no Google client registered.
    let d2 = tempfile::tempdir().unwrap();
    seed(d2.path());
    let f2 = front(
        d2.path(),
        &up.base(),
        &[("GOOGLE_OAUTH_CLIENT_ID", String::new())],
    )
    .await;
    let r = send(f2.addr, "POST", CONNECT, MEMBER, "").await;
    assert_eq!(
        (r.status, r.json()["error"].as_str().map(str::to_owned)),
        (
            409,
            Some("This noevia build has no Google sign-in registered.".into())
        )
    );
    let (_, v) = gdrive_view(&f2, MEMBER).await;
    assert_eq!(
        (v["configured"].as_bool(), v["state"].as_str()),
        (Some(false), Some("not-configured"))
    );
}

#[tokio::test]
async fn a_disconnect_never_waits_for_a_refresh_and_the_refresh_is_not_kept() {
    let d = tempfile::tempdir().unwrap();
    seed(d.path());
    let up = upstream().await;
    let g = install_oauth(&up, "ada@example.test", Duration::from_millis(1500));
    let f = front(d.path(), &up.base(), &[]).await;
    plant_account_file(d.path(), A, r#"{"refreshToken":"r-1","connectedAt":5}"#);
    let (addr, token) = (f.store, STORE_TOKEN);
    let slow = tokio::spawn(async move {
        store(
            addr,
            SESSION,
            token,
            &format!(r#"{{"user":"{A}","admin":false}}"#),
        )
        .await
    });
    up.wait_for("/token", 1).await;
    let started = Instant::now();
    let (s, b) = store(
        f.store,
        "gdrive/disconnect",
        STORE_TOKEN,
        &format!(r#"{{"user":"{A}","admin":false}}"#),
    )
    .await;
    assert_eq!(s, 200, "{b}");
    assert!(
        started.elapsed() < Duration::from_millis(1200),
        "the disconnect waited for the refresh: {:?}",
        started.elapsed()
    );
    assert!(read_account_file(d.path(), A).is_none());
    let (s, b) = slow.await.unwrap();
    assert_eq!(
        (s, b["code"].as_str()),
        (409, Some("disconnected")),
        "the refresh's result is not served: {b}"
    );
    assert_eq!(g.refreshes.load(Ordering::SeqCst), 1);
    assert_eq!(
        session(&f, A, false, None).await.0,
        409,
        "and not cached for the next caller"
    );
}

#[tokio::test]
async fn a_newer_sign_in_during_a_revoke_is_left_alone() {
    let d = tempfile::tempdir().unwrap();
    seed(d.path());
    let up = upstream().await;
    install_oauth(&up, "ada@example.test", Duration::ZERO);
    let f = front(d.path(), &up.base(), &[]).await;
    plant_account_file(d.path(), A, r#"{"refreshToken":"old","connectedAt":5}"#);
    // The revoke is slow; while it is in flight the account signs in again (the file is replaced).
    up.set(|r: &Seen| {
        if r.path == "/revoke" {
            (Duration::from_millis(1200), reply("200 OK", "{}").1)
        } else {
            reply("404 Not Found", "")
        }
    });
    let (addr, token) = (f.store, STORE_TOKEN);
    let revoking = tokio::spawn(async move {
        store(
            addr,
            "gdrive/disconnect",
            token,
            &format!(r#"{{"user":"{A}","admin":false}}"#),
        )
        .await
    });
    up.wait_for("/revoke", 1).await;
    plant_account_file(d.path(), A, r#"{"refreshToken":"new","connectedAt":6}"#);
    assert_eq!(revoking.await.unwrap().0, 200);
    assert_eq!(
        read_account_file(d.path(), A).unwrap()["refreshToken"],
        "new",
        "the newer sign-in survived the older disconnect"
    );
}

#[tokio::test]
async fn a_client_that_leaves_mid_request_strands_nothing() {
    let d = tempfile::tempdir().unwrap();
    seed(d.path());
    let up = upstream().await;
    let g = install_oauth(&up, "bob@example.test", Duration::ZERO);
    let f = front(d.path(), &up.base(), &[]).await;
    // Google is slow to start the sign-in; the browser closes the tab right after sending.
    let slow_up = up.clone();
    slow_up.set(|r: &Seen| match r.path.as_str() {
        "/device/code" => (Duration::from_millis(900), reply("200 OK", r#"{"device_code":"d","user_code":"SLOW-CODE","verification_url":"https://g.example/device","expires_in":1800,"interval":1}"#).1),
        "/token" => reply("428 Precondition Required", r#"{"error":"authorization_pending"}"#),
        _ => reply("404 Not Found", ""),
    });
    {
        use tokio::io::AsyncWriteExt;
        let mut s = tokio::net::TcpStream::connect(f.addr).await.unwrap();
        s.write_all(format!("POST {CONNECT} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\nCookie: {MEMBER}\r\nOrigin: http://{}\r\nX-CSRF-Token: csrf\r\nContent-Length: 0\r\n\r\n", f.addr, f.addr).as_bytes()).await.unwrap();
        up.wait_for("/device/code", 1).await;
        drop(s);
    }
    let started = Instant::now();
    loop {
        let (_, v) = gdrive_view(&f, MEMBER).await;
        if v["state"] == "pending" {
            assert_eq!(v["userCode"], "SLOW-CODE");
            break;
        }
        assert!(
            started.elapsed() < Duration::from_secs(15),
            "the sign-in was stranded: {v}"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    // ... and the poll that follows still completes the sign-in once Google approves.
    let up2 = up.clone();
    let _ = (up2, &g);
    up.set(|r: &Seen| match r.path.as_str() {
        "/token" => reply(
            "200 OK",
            r#"{"access_token":"a","refresh_token":"rr","expires_in":3600}"#,
        ),
        _ => reply("404 Not Found", ""),
    });
    let started = Instant::now();
    while read_account_file(d.path(), B).is_none() {
        assert!(started.elapsed() < Duration::from_secs(20));
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    // A disconnect whose client leaves mid-revoke still deletes the file.
    up.set(|r: &Seen| {
        if r.path == "/revoke" {
            (Duration::from_millis(800), reply("200 OK", "{}").1)
        } else {
            reply("404 Not Found", "")
        }
    });
    {
        use tokio::io::AsyncWriteExt;
        let mut s = tokio::net::TcpStream::connect(f.addr).await.unwrap();
        s.write_all(format!("POST {DISCONNECT} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\nCookie: {MEMBER}\r\nOrigin: http://{}\r\nX-CSRF-Token: csrf\r\nContent-Length: 0\r\n\r\n", f.addr, f.addr).as_bytes()).await.unwrap();
        up.wait_for("/revoke", 1).await;
        drop(s);
    }
    let started = Instant::now();
    while read_account_file(d.path(), B).is_some() {
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "the file outlived the dropped request"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

#[tokio::test]
async fn forgetting_a_deleted_account_revokes_and_removes_only_its_file() {
    let d = tempfile::tempdir().unwrap();
    seed(d.path());
    let up = upstream().await;
    install_oauth(&up, "x@example.test", Duration::ZERO);
    let f = front(d.path(), &up.base(), &[]).await;
    plant_account_file(d.path(), A, r#"{"refreshToken":"ra","connectedAt":5}"#);
    plant_account_file(d.path(), B, r#"{"refreshToken":"rb","connectedAt":5}"#);
    let drive = f.app.drive.as_ref().unwrap();
    drive.forget(A).await;
    assert!(read_account_file(d.path(), A).is_none());
    assert_eq!(
        read_account_file(d.path(), B).unwrap()["refreshToken"],
        "rb"
    );
    assert!(up
        .seen()
        .iter()
        .any(|s| s.path == "/revoke" && s.body.contains("token=ra")));
    // A hostile id touches nothing outside the directory and is not an error.
    std::fs::write(d.path().join("keep.sealed"), "x").unwrap();
    drive.forget("../keep").await;
    assert!(d.path().join("keep.sealed").exists());
    // Forgetting an account that never connected is a no-op.
    drive.forget(C).await;
}

/// noevia#2213: deleting the administrator who owns the backup connection releases the slot: the
/// owner is dropped from the saved record, the connection itself stays (the off-site backup keeps
/// running), and deleting anyone else leaves the owner alone.
#[tokio::test]
async fn forgetting_the_backup_owner_releases_the_backup_slot() {
    let d = tempfile::tempdir().unwrap();
    let root = tempfile::tempdir().unwrap();
    seed(d.path());
    let backups = root.path().join("backups");
    std::fs::create_dir_all(&backups).unwrap();
    let key = root.path().join("backup.key");
    std::fs::write(&key, BACKUP_KEY_HEX).unwrap();
    let up = upstream().await;
    install_oauth(&up, "x@example.test", Duration::ZERO);
    let env = [
        ("OFFSITE_BACKUP_DIR", backups.display().to_string()),
        ("OFFSITE_BACKUP_KEY_FILE", key.display().to_string()),
    ];
    let f = front(d.path(), &up.base(), &env).await;
    let record = format!(
        r#"{{"refreshToken":"legacy","connectedAt":5,"folderId":"remembered","owner":"{A}"}}"#
    );
    let file = d.path().join("google-drive.sealed");
    std::fs::write(
        &file,
        backup_sealer().seal(record.as_bytes(), &[4; 12]).unwrap(),
    )
    .unwrap();
    let read = || -> serde_json::Value {
        let sealed = std::fs::read_to_string(&file).unwrap();
        serde_json::from_slice(&backup_sealer().open(&sealed).unwrap()).unwrap()
    };
    let drive = f.app.drive.as_ref().unwrap();
    // Another account's deletion leaves the owner alone.
    drive.forget(B).await;
    assert_eq!(read()["owner"], A);
    // The owner's own deletion releases the slot, and only the owner field goes.
    drive.forget(A).await;
    let after = read();
    assert!(after.get("owner").is_none(), "{after}");
    assert_eq!(after["refreshToken"], "legacy");
    assert_eq!(after["folderId"], "remembered");
    assert_eq!(after["connectedAt"], 5);
    // The connection was not revoked: the off-site backup keeps using it.
    assert!(!up.seen().iter().any(|s| s.path == "/revoke"));
}

/// Review L5 (#2191 round 9): a personal sign-in that was starting when the front deleted the account
/// (so the front's forget found nothing to remove) must not save a token file once Google approves.
async fn sign_in_while(deleting: bool) -> Option<serde_json::Value> {
    let d = tempfile::tempdir().unwrap();
    let db = seed(d.path());
    let up = upstream().await;
    install_oauth(&up, "bob@example.test", Duration::ZERO);
    let f = front(d.path(), &up.base(), &[]).await;
    // Google is slow to start the sign-in; the code is approved as soon as it is asked about.
    up.set(|r: &Seen| match r.path.as_str() {
        "/device/code" => (Duration::from_millis(900), reply("200 OK", r#"{"device_code":"d","user_code":"WXYZ","verification_uri":"https://g.example/device","expires_in":1800,"interval":1}"#).1),
        "/token" => reply(
            "200 OK",
            r#"{"access_token":"a","refresh_token":"rr","expires_in":3600}"#,
        ),
        _ => reply("404 Not Found", ""),
    });
    let addr = f.addr;
    let connecting = tokio::spawn(async move { send(addr, "POST", CONNECT, MEMBER, "").await });
    up.wait_for("/device/code", 1).await;
    if deleting {
        // The front deletes the account (the row), then forgets its connection: nothing is saved yet.
        db.execute("DELETE FROM users WHERE id=?1", [B]).unwrap();
        f.app.drive.as_ref().unwrap().forget(B).await;
    }
    let _ = connecting.await.unwrap();
    up.wait_for("/token", 1).await;
    // The poll that asked has either saved the file or refused to; give it time to do either.
    tokio::time::sleep(Duration::from_millis(1500)).await;
    read_account_file(d.path(), B)
}

#[tokio::test]
async fn a_sign_in_that_finishes_after_the_account_was_deleted_saves_no_file() {
    // Control: the same sign-in for an account that still exists is saved.
    let kept = sign_in_while(false).await;
    assert_eq!(kept.unwrap()["refreshToken"], "rr");
    assert!(
        sign_in_while(true).await.is_none(),
        "no token file for a deleted account"
    );
}

/// noevia#3563: a front where administrator ADMIN2 has a backup sign-in that Google has not approved
/// yet. Approving is `approve(&up)`.
async fn unapproved_backup_sign_in() -> (tempfile::TempDir, tempfile::TempDir, Front, Upstream) {
    let up = upstream().await;
    let (d, root, f) = backup_front(&up, &[]).await;
    up.set(|r: &Seen| match r.path.as_str() {
        "/device/code" => reply("200 OK", r#"{"device_code":"d","user_code":"WXYZ","verification_uri":"https://g.example/device","expires_in":1800,"interval":1}"#),
        "/token" => reply("428 Precondition Required", r#"{"error":"authorization_pending"}"#),
        _ => reply("404 Not Found", ""),
    });
    start_pending(&f).await;
    (d, root, f, up)
}

fn approve(up: &Upstream) {
    up.set(|r: &Seen| match r.path.as_str() {
        "/token" => reply(
            "200 OK",
            r#"{"access_token":"a","refresh_token":"rr","expires_in":3600}"#,
        ),
        _ => reply("404 Not Found", ""),
    });
}

/// The account id of the ADMIN2 session (the owner of the pending sign-in).
fn pending_owner(f: &Front) -> String {
    let state = f.app.drive.as_ref().unwrap().state(&Slot::Backup);
    state
        .owner
        .expect("a pending backup sign-in names its owner")
}

#[tokio::test]
async fn deleting_an_administrator_ends_their_pending_backup_sign_in() {
    let (d, _root, f, up) = unapproved_backup_sign_in().await;
    let drive = f.app.drive.as_ref().unwrap();
    let owner = pending_owner(&f);
    // Another account\u{2019}s deletion leaves it pending.
    drive.forget(B).await;
    assert_eq!(drive.state(&Slot::Backup).state, "pending");
    drive.forget(&owner).await;
    let after = drive.state(&Slot::Backup);
    assert_eq!(after.state, "disconnected");
    assert!(after.owner.is_none());
    approve(&up);
    tokio::time::sleep(Duration::from_millis(2500)).await;
    assert!(
        !d.path().join("google-drive.sealed").exists(),
        "a late approval saves nothing"
    );
}

/// The commit itself refuses too: the account row is gone but forget has not arrived (or never does).
#[tokio::test]
async fn a_late_approval_never_saves_a_deleted_administrator_as_backup_owner() {
    let (d, _root, f, up) = unapproved_backup_sign_in().await;
    let owner = pending_owner(&f);
    let db = server_store::rusqlite::Connection::open(d.path().join("cowork.db")).unwrap();
    assert_eq!(
        db.execute("DELETE FROM users WHERE id=?1", [&owner])
            .unwrap(),
        1
    );
    let before = up.seen().iter().filter(|s| s.path == "/token").count();
    approve(&up);
    up.wait_for("/token", before + 1).await;
    tokio::time::sleep(Duration::from_millis(1000)).await;
    assert!(!d.path().join("google-drive.sealed").exists());
    let state = f.app.drive.as_ref().unwrap().state(&Slot::Backup);
    assert_eq!(state.state, "disconnected");
    assert!(state.owner.is_none());
}

/// Deleted while Google was still starting the sign-in: forget found nothing pending yet.
#[tokio::test]
async fn a_backup_sign_in_that_starts_after_its_administrator_was_deleted_is_not_kept() {
    let up = upstream().await;
    let (d, _root, f) = backup_front(&up, &[]).await;
    up.set(|r: &Seen| match r.path.as_str() {
        "/device/code" => (Duration::from_millis(900), reply("200 OK", r#"{"device_code":"d","user_code":"WXYZ","verification_uri":"https://g.example/device","expires_in":1800,"interval":1}"#).1),
        "/token" => reply(
            "200 OK",
            r#"{"access_token":"a","refresh_token":"rr","expires_in":3600}"#,
        ),
        _ => reply("404 Not Found", ""),
    });
    let addr = f.addr;
    let connecting = tokio::spawn(async move {
        send(
            addr,
            "POST",
            "/api/admin/offsite-backup/google/connect",
            ADMIN2,
            "",
        )
        .await
    });
    up.wait_for("/device/code", 1).await;
    let db = server_store::rusqlite::Connection::open(d.path().join("cowork.db")).unwrap();
    db.execute("DELETE FROM users WHERE id=?1", [C]).unwrap();
    let drive = f.app.drive.as_ref().unwrap();
    drive.forget(C).await;
    let _ = connecting.await.unwrap();
    assert_eq!(drive.state(&Slot::Backup).state, "disconnected");
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert!(!up.seen().iter().any(|s| s.path == "/token"), "no poll");
    assert!(!d.path().join("google-drive.sealed").exists());
}

#[tokio::test]
async fn tool_permissions_are_the_fronts_single_write() {
    let d = tempfile::tempdir().unwrap();
    let db = seed(d.path());
    let up = upstream().await;
    install_oauth(&up, "x@example.test", Duration::ZERO);
    let f = front(d.path(), &up.base(), &[]).await;
    let put = |body: &str| {
        let body = body.to_string();
        let addr = f.addr;
        async move { send(addr, "PUT", POLICY, MEMBER, &body).await }
    };
    assert_eq!(http(f.addr, "PUT", POLICY, "", "", b"{}").await.status, 401);
    let r = put(r#"{"tools":["drive_search_files","drive_read_file","bogus"],"mode":"ask"}"#).await;
    assert_eq!(r.status, 200, "{}", r.text);
    let v = r.json();
    assert_eq!(v["tools"][0]["mode"], "ask");
    assert_eq!(v["tools"][1]["mode"], "ask");
    assert_eq!(
        v["tools"][2]["mode"], "allow",
        "an untouched read keeps its default"
    );
    let rows: Vec<(String, String)> = db
        .prepare("SELECT tool,mode FROM tool_policies WHERE user_id=?1 ORDER BY tool")
        .unwrap()
        .query_map([B], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert_eq!(
        rows,
        [
            ("drive_read_file".into(), "ask".into()),
            ("drive_search_files".into(), "ask".into())
        ],
        "a name that is not a Drive tool is dropped"
    );
    let (action, actor, target, detail): (String, String, String, String) = db.query_row("SELECT action,actor_user_id,target_user_id,detail FROM audit_events WHERE action='tool.policy'", [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))).unwrap();
    assert_eq!(
        (action.as_str(), actor.as_str(), target.as_str()),
        ("tool.policy", B, B)
    );
    assert_eq!(
        detail, r#"{"tools":["drive_search_files","drive_read_file"],"mode":"ask"}"#,
        "core's audit detail, including every tool the account named"
    );
    // Block, then allow on a read.
    assert_eq!(
        put(r#"{"tools":["drive_list_recent"],"mode":"block"}"#)
            .await
            .json()["tools"][3]["mode"],
        "block"
    );
    assert_eq!(
        put(r#"{"tools":["drive_list_recent"],"mode":"allow"}"#)
            .await
            .json()["tools"][3]["mode"],
        "allow"
    );
    // Writes always ask first; the refusal is core's, and nothing is written.
    let before: i64 = db
        .query_row("SELECT count(*) FROM tool_policies", [], |r| r.get(0))
        .unwrap();
    for (body, message) in [
        (
            r#"{"tools":["drive_create_file"],"mode":"allow"}"#,
            "Writes always ask first, so they cannot be set to Always allow.",
        ),
        (
            r#"{"tools":["drive_search_files","drive_trash_file"],"mode":"allow"}"#,
            "Writes always ask first, so they cannot be set to Always allow.",
        ),
        (
            r#"{"tools":["drive_search_files"],"mode":"sometimes"}"#,
            "Choose allow, ask or block.",
        ),
        (
            r#"{"tools":["drive_search_files"]}"#,
            "Choose allow, ask or block.",
        ),
        (r#"{"tools":["bogus"],"mode":"ask"}"#, "Choose a tool."),
        (r#"{"mode":"ask"}"#, "Choose a tool."),
    ] {
        let r = put(body).await;
        assert_eq!(
            (r.status, r.json()["error"].as_str().map(str::to_owned)),
            (400, Some(message.into())),
            "{body}"
        );
    }
    assert_eq!(
        db.query_row::<i64, _, _>("SELECT count(*) FROM tool_policies", [], |r| r.get(0))
            .unwrap(),
        before
    );
    // A write stored as `allow` before reads back as ask (core: never weaker).
    db.execute(
        "INSERT OR REPLACE INTO tool_policies VALUES(?1,'drive_trash_file','allow',1)",
        [B],
    )
    .unwrap();
    let (_, v) = gdrive_view(&f, MEMBER).await;
    assert_eq!(v["tools"][6]["mode"], "ask");
    // Bodies: not JSON, not an object, too large.
    assert_eq!(put("nope").await.status, 400);
    assert_eq!(put("[1]").await.status, 400);
    assert_eq!(
        put(&format!(r#"{{"x":"{}"}}"#, "a".repeat(1_100_000)))
            .await
            .status,
        413
    );
    // Only an administrator whose Drive holds backups can change the copy setting.
    let r = send(f.addr, "PUT", BACKUP_COPY, MEMBER, r#"{"enabled":false}"#).await;
    assert_eq!(
        (r.status, r.json()["error"].as_str().map(str::to_owned)),
        (
            403,
            Some("Only the administrator whose Drive holds the backups can change this.".into())
        )
    );
    let r = send(f.addr, "PUT", BACKUP_COPY, ADMIN, r#"{"enabled":false}"#).await;
    assert_eq!(
        r.status, 403,
        "the backup folder is not configured, so an administrator's Drive is personal"
    );
}

#[tokio::test]
async fn the_backup_slot_doubles_as_one_administrators_drive() {
    let d = tempfile::tempdir().unwrap();
    let root = tempfile::tempdir().unwrap();
    seed(d.path());
    let backups = root.path().join("backups");
    std::fs::create_dir_all(&backups).unwrap();
    let key = root.path().join("backup.key");
    std::fs::write(&key, format!("{BACKUP_KEY_HEX}\n")).unwrap();
    let up = upstream().await;
    let g = install_oauth(&up, "admin@example.test", Duration::ZERO);
    let env = [
        ("OFFSITE_BACKUP_DIR", backups.display().to_string()),
        ("OFFSITE_BACKUP_KEY_FILE", key.display().to_string()),
        ("NOEVIA_FEATURE_OFFSITE_BACKUP", "1".to_string()),
    ];
    let f = front(d.path(), &up.base(), &env).await;
    // The first administrator to connect from Connectors fills the backup slot.
    let v = send(f.addr, "POST", CONNECT, ADMIN, "").await.json();
    assert_eq!(v["state"], "pending", "{v}");
    assert!(v["backup"].is_object(), "{v}");
    assert_eq!(v["backup"]["enabled"], true);
    assert_eq!(v["backup"]["copyEnabled"], true);
    // While it is pending, another administrator neither sees its code nor shares the slot: theirs is personal.
    let (_, other) = gdrive_view(&f, ADMIN2).await;
    assert_eq!(other["state"], "disconnected", "{other}");
    assert!(other["backup"].is_null());
    assert!(other.get("userCode").is_none());
    g.granted.store(1, Ordering::SeqCst);
    let started = Instant::now();
    while read_backup_file(d.path()).is_none() {
        assert!(
            started.elapsed() < Duration::from_secs(20),
            "no backup slot file"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let saved = read_backup_file(d.path()).unwrap();
    assert_eq!(
        (saved["refreshToken"].as_str(), saved["owner"].as_str()),
        (Some("refresh-0"), Some(A)),
        "sealed under the backup key, owned by the administrator who made it"
    );
    assert!(
        read_account_file(d.path(), A).is_none(),
        "no personal file for A"
    );
    assert_eq!(state_file(d.path())["backup"]["state"], "connected");
    assert_eq!(state_file(d.path())["backup"]["owner"], A);
    // A's chat tools use the backup slot; C's, a second administrator's, do not; a member's neither.
    let (s, tok) = session(&f, A, true, None).await;
    assert_eq!((s, tok["accessToken"].as_str()), (200, Some("access-0")));
    assert_eq!(
        session(&f, C, true, None).await.0,
        409,
        "C has no connection of their own"
    );
    assert_eq!(session(&f, B, false, None).await.0, 409);
    // The connector page shows A the backup block; the backup-copy toggle is A's alone.
    let (_, view) = gdrive_view(&f, ADMIN).await;
    assert_eq!(
        (
            view["state"].as_str(),
            view["backup"]["copyEnabled"].as_bool()
        ),
        (Some("connected"), Some(true))
    );
    let r = send(f.addr, "PUT", BACKUP_COPY, ADMIN, r#"{"enabled":false}"#).await;
    assert_eq!(r.status, 200, "{}", r.text);
    assert_eq!(r.json()["backup"]["copyEnabled"], false);
    assert_eq!(
        send(f.addr, "PUT", BACKUP_COPY, ADMIN2, r#"{"enabled":true}"#)
            .await
            .status,
        403
    );
    // C connecting from Connectors gets a personal connection (the slot is A's).
    let mine = send(f.addr, "POST", CONNECT, ADMIN2, "").await.json();
    assert_eq!(mine["state"], "pending");
    assert!(mine["backup"].is_null());
    // A disconnects from Connectors: the slot file goes (the backup copy to Drive stops).
    let r = send(f.addr, "POST", DISCONNECT, ADMIN, "").await;
    assert_eq!(r.status, 200);
    assert!(read_backup_file(d.path()).is_none());
    assert_eq!(state_file(d.path())["backup"]["state"], "disconnected");
}

/// #3420: while a second administrator's backup sign-in is pending, the pending state gives them the
/// backup slot (`owns_backup`), but the slot still holds the saved connection of the first one. Neither
/// the internal session operation nor the chat tool layer may hand that saved token to the pending
/// administrator: only a connected slot gives a token on an account's behalf.
#[tokio::test]
async fn a_pending_backup_sign_in_is_not_given_the_saved_connections_token() {
    let d = tempfile::tempdir().unwrap();
    let root = tempfile::tempdir().unwrap();
    seed(d.path());
    let backups = root.path().join("backups");
    std::fs::create_dir_all(&backups).unwrap();
    let key = root.path().join("backup.key");
    std::fs::write(&key, format!("{BACKUP_KEY_HEX}\n")).unwrap();
    let up = upstream().await;
    let g = install_oauth(&up, "admin@example.test", Duration::ZERO);
    let env = [
        ("OFFSITE_BACKUP_DIR", backups.display().to_string()),
        ("OFFSITE_BACKUP_KEY_FILE", key.display().to_string()),
        ("NOEVIA_FEATURE_OFFSITE_BACKUP", "1".to_string()),
    ];
    let f = front(d.path(), &up.base(), &env).await;
    // Administrator A connects the backup slot.
    let v = send(f.addr, "POST", CONNECT, ADMIN, "").await.json();
    assert_eq!(v["state"], "pending", "{v}");
    g.granted.store(1, Ordering::SeqCst);
    let started = Instant::now();
    while read_backup_file(d.path()).is_none() {
        assert!(
            started.elapsed() < Duration::from_secs(20),
            "no backup slot file"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let (s, tok) = session(&f, A, true, None).await;
    assert_eq!((s, tok["accessToken"].as_str()), (200, Some("access-0")));
    // Administrator C starts a backup sign-in from the off-site settings while A's is saved.
    g.granted.store(0, Ordering::SeqCst);
    let r = send(
        f.addr,
        "POST",
        "/api/admin/offsite-backup/google/connect",
        ADMIN2,
        "",
    )
    .await;
    assert_eq!(r.status, 200, "{}", r.text);
    assert_eq!(r.json()["state"], "pending", "{}", r.text);
    // C's pending sign-in must not reach A's saved connection through the session operation.
    let (s, t) = session(&f, C, true, None).await;
    assert_eq!(
        (s, t["code"].as_str(), t["accessToken"].is_null()),
        (409, Some("disconnected"), true),
        "{t}"
    );
    assert_eq!(
        read_backup_file(d.path()).unwrap()["owner"],
        A,
        "the saved connection is still A's"
    );
}

#[tokio::test]
async fn a_connection_saved_before_owners_were_recorded_is_no_administrators_drive() {
    let d = tempfile::tempdir().unwrap();
    let root = tempfile::tempdir().unwrap();
    seed(d.path());
    let backups = root.path().join("backups");
    std::fs::create_dir_all(&backups).unwrap();
    let key = root.path().join("backup.key");
    std::fs::write(&key, BACKUP_KEY_HEX).unwrap();
    let up = upstream().await;
    install_oauth(&up, "x@example.test", Duration::ZERO);
    let env = [
        ("OFFSITE_BACKUP_DIR", backups.display().to_string()),
        ("OFFSITE_BACKUP_KEY_FILE", key.display().to_string()),
    ];
    let f = front(d.path(), &up.base(), &env).await;
    std::fs::write(
        d.path().join("google-drive.sealed"),
        backup_sealer()
            .seal(
                br#"{"refreshToken":"legacy","email":"old@example.test","connectedAt":5}"#,
                &[4; 12],
            )
            .unwrap(),
    )
    .unwrap();
    // #2623: no owner is recorded, so no administrator reaches it in chat (it stays the off-site
    // backup's; an administrator claims it by connecting again from the backup settings).
    for admin in [A, C] {
        let (s, t) = session(&f, admin, true, None).await;
        assert_eq!((s, t["code"].as_str()), (409, Some("disconnected")), "{t}");
    }
    let (_, view) = gdrive_view(&f, ADMIN).await;
    assert_eq!(view["state"], "disconnected", "{view}");
    assert_eq!(
        view["backup"],
        serde_json::json!({"unclaimed": true, "unreadable": false}),
        "#867: the administrator is told the slot is unclaimed: {view}"
    );
    assert_eq!(
        session(&f, B, false, None).await.0,
        409,
        "a member never reaches it"
    );
    // A key that does not open the slot reads as an unreadable connection: no owner can be read
    // from it, so it is no administrator's Drive either.
    std::fs::write(&key, "01".repeat(32)).unwrap();
    let d2 = tempfile::tempdir().unwrap();
    seed(d2.path());
    let f2 = front(d2.path(), &up.base(), &env).await;
    std::fs::write(
        d2.path().join("google-drive.sealed"),
        backup_sealer()
            .seal(br#"{"refreshToken":"legacy","connectedAt":5}"#, &[4; 12])
            .unwrap(),
    )
    .unwrap();
    let (_, view) = gdrive_view(&f2, ADMIN).await;
    assert_eq!(view["state"], "disconnected", "{view}");
    assert_eq!(
        view["backup"],
        serde_json::json!({"unclaimed": false, "unreadable": true}),
        "#867: the administrator is told the slot is unreadable: {view}"
    );
}

#[tokio::test]
async fn the_state_file_exists_only_once_there_is_something_to_say() {
    let d = tempfile::tempdir().unwrap();
    seed(d.path());
    let up = upstream().await;
    install_oauth(&up, "x@example.test", Duration::ZERO);
    let f = front(d.path(), &up.base(), &[]).await;
    let drive = std::sync::Arc::clone(f.app.drive.as_ref().unwrap());
    let state = d.path().join("gdrive-connections.json");
    drive.publish_startup();
    assert!(
        !state.exists(),
        "nobody is connected: no file (Node reads a missing file as nobody)"
    );
    // Asking for an unconnected account's Drive makes core's directory, and no state file.
    let (s, v) = gdrive_view(&f, MEMBER).await;
    assert_eq!((s, v["state"].as_str()), (200, Some("disconnected")));
    assert!(d.path().join("google-drive-users").is_dir() && !state.exists());
    let mode = std::os::unix::fs::PermissionsExt::mode(
        &std::fs::metadata(d.path().join("google-drive-users"))
            .unwrap()
            .permissions(),
    );
    assert_eq!(mode & 0o777, 0o700);
    // Disconnecting an account that never connected changes nothing on disk (core wrote nothing either).
    let (s, _) = store(
        f.store,
        "gdrive/disconnect",
        STORE_TOKEN,
        &format!(r#"{{"user":"{B}","admin":false}}"#),
    )
    .await;
    assert_eq!(s, 200);
    assert!(!state.exists());
    // A connection Node saved before (or a stale file): the first publish of a start says so.
    plant_account_file(d.path(), B, r#"{"refreshToken":"r","connectedAt":5}"#);
    drive.publish_startup();
    assert_eq!(state_file(d.path())["personal"][B], "connected");
    // After that every committed change publishes, whatever the start did.
    let (s, _) = store(
        f.store,
        "gdrive/disconnect",
        STORE_TOKEN,
        &format!(r#"{{"user":"{B}","admin":false}}"#),
    )
    .await;
    assert_eq!(s, 200);
    assert!(state_file(d.path())["personal"].get(B).is_none());
}

// ---------------------------------------------------------------------------------------------
// Round 7 review findings: secrets.key rotation through the broker, the retired key, the role
// check, the orphan sweep, the state file and the messages.

/// The sealer of the retired secrets.key [5;32] (an account's file as an older start sealed it).
fn previous_sealer() -> google_token_seal::Sealer {
    let key = google_token_seal::derive_secret_key(&[5; 32], google_token_seal::USER_LABEL);
    google_token_seal::Sealer::new(key.as_slice()).unwrap()
}

fn plant_with(dir: &std::path::Path, user: &str, sealer: &google_token_seal::Sealer, record: &str) {
    let d = dir.join("google-drive-users");
    std::fs::create_dir_all(&d).unwrap();
    std::fs::write(
        d.join(format!("{user}.sealed")),
        sealer.seal(record.as_bytes(), &[3; 12]).unwrap(),
    )
    .unwrap();
}

#[tokio::test]
async fn a_file_sealed_under_the_retired_key_is_read_without_being_rewritten() {
    let d = tempfile::tempdir().unwrap();
    seed(d.path());
    // After a rotation: [7;32] is current, [5;32] the retired key (a file next to it).
    std::fs::write(d.path().join("secrets.key.previous"), [5u8; 32]).unwrap();
    let up = upstream().await;
    install_oauth(&up, "ada@example.test", Duration::ZERO);
    let f = front(d.path(), &up.base(), &[]).await;
    let record = r#"{"refreshToken":"synthetic-old-key-refresh","email":"ada@example.test","connectedAt":5,"owner":"aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaaaa"}"#;
    plant_with(d.path(), B, &previous_sealer(), record);
    let file = d
        .path()
        .join("google-drive-users")
        .join(format!("{B}.sealed"));
    let before = std::fs::read(&file).unwrap();
    // The refresh token under the retired key still signs the account in...
    let (s, v) = session(&f, B, false, None).await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(v["accessToken"], "access-1");
    assert!(
        refresh_bodies(&up)[0].contains("refresh_token=synthetic-old-key-refresh"),
        "the retired key's record was opened"
    );
    let view = gdrive_view(&f, MEMBER).await.1;
    assert_eq!(
        (view["state"].as_str(), view["email"].as_str()),
        (Some("connected"), Some("ada@example.test"))
    );
    // ...and a read never rewrites the file (only the rotation does, and under the fence).
    assert_eq!(std::fs::read(&file).unwrap(), before);
    // A file neither key opens reads as an unreadable connection, never as a disconnected one.
    std::fs::write(
        d.path()
            .join("google-drive-users")
            .join(format!("{C}.sealed")),
        previous_sealer()
            .seal(b"{}", &[1; 12])
            .unwrap()
            .replacen('A', "B", 1)
            + "xx",
    )
    .unwrap();
    let (s, v) = session(&f, C, false, None).await;
    assert_eq!((s, v["code"].as_str()), (409, Some("reconnect")), "{v}");
}

#[tokio::test]
async fn the_rotation_reseals_through_the_fence_and_a_disconnect_in_flight_is_not_undone() {
    let d = tempfile::tempdir().unwrap();
    seed(d.path());
    std::fs::write(d.path().join("secrets.key.previous"), [5u8; 32]).unwrap();
    let up = upstream().await;
    install_oauth(&up, "x@example.test", Duration::ZERO);
    let f = front(d.path(), &up.base(), &[]).await;
    let a_record = r#"{"refreshToken":"ra","connectedAt":5,"folderId":"remembered-folder","owner":"aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaaaa"}"#;
    plant_with(d.path(), A, &previous_sealer(), a_record);
    plant_with(
        d.path(),
        B,
        &previous_sealer(),
        r#"{"refreshToken":"rb","connectedAt":6}"#,
    );
    plant_account_file(d.path(), C, r#"{"refreshToken":"rc","connectedAt":7}"#); // already current
    std::fs::write(
        d.path().join("google-drive-users").join("u-empty.sealed"),
        "",
    )
    .unwrap();
    std::fs::write(
        d.path().join("google-drive-users").join("u-lost.sealed"),
        "AAAAnotasealedfile",
    )
    .unwrap();
    let lost_before = std::fs::read(d.path().join("google-drive-users/u-lost.sealed")).unwrap();

    // A's disconnect is in flight (Google's revoke is slow) when the rotation re-seals every file.
    up.set(|r: &Seen| {
        if r.path == "/revoke" {
            (Duration::from_millis(1200), reply("200 OK", "{}").1)
        } else {
            reply("404 Not Found", "")
        }
    });
    let (addr, token) = (f.store, STORE_TOKEN);
    let disconnect = tokio::spawn(async move {
        store(
            addr,
            "gdrive/disconnect",
            token,
            &format!(r#"{{"user":"{A}","admin":false}}"#),
        )
        .await
    });
    up.wait_for("/revoke", 1).await;
    let (s, report) = store(f.store, "gdrive/reseal", STORE_TOKEN, "{}").await;
    assert_eq!(s, 200, "{report}");
    assert_eq!(
        report,
        serde_json::json!({"current": 1, "rotated": 2, "empty": 1, "failed": 1}),
        "counts only"
    );
    assert_eq!(
        report.as_object().unwrap().len(),
        4,
        "no name, id or token in it"
    );
    assert_eq!(disconnect.await.unwrap().0, 200);
    assert!(
        read_account_file(d.path(), A).is_none(),
        "the disconnect finished after the re-seal and the file stayed deleted"
    );
    // B was re-sealed under the current key, field for field, and C is untouched.
    assert_eq!(
        read_account_file(d.path(), B).unwrap(),
        serde_json::json!({"refreshToken":"rb","connectedAt":6})
    );
    assert!(previous_sealer()
        .open(
            &std::fs::read_to_string(
                d.path()
                    .join("google-drive-users")
                    .join(format!("{B}.sealed"))
            )
            .unwrap()
        )
        .is_err());
    assert_eq!(
        read_account_file(d.path(), C).unwrap()["refreshToken"],
        "rc"
    );
    assert_eq!(
        std::fs::read(d.path().join("google-drive-users/u-lost.sealed")).unwrap(),
        lost_before
    );
    // Idempotent, and a re-seal can never bring a disconnected account back.
    let (_, again) = store(f.store, "gdrive/reseal", STORE_TOKEN, "{}").await;
    assert_eq!(
        again,
        serde_json::json!({"current": 2, "rotated": 0, "empty": 1, "failed": 1})
    );
    assert!(read_account_file(d.path(), A).is_none());
    // The key never leaves: without the store token nothing happens, and the retired key is gone
    // from the answer path (no previous key: a file under it is failed, not guessed).
    assert_eq!(
        store(f.store, "gdrive/reseal", "wrong-token", "{}").await.0,
        401
    );
}

#[tokio::test]
async fn a_claim_of_administrator_is_checked_against_the_users_table() {
    let d = tempfile::tempdir().unwrap();
    let root = tempfile::tempdir().unwrap();
    seed(d.path());
    let backups = root.path().join("backups");
    std::fs::create_dir_all(&backups).unwrap();
    let key = root.path().join("backup.key");
    std::fs::write(&key, BACKUP_KEY_HEX).unwrap();
    let up = upstream().await;
    install_oauth(&up, "x@example.test", Duration::ZERO);
    let env = [
        ("OFFSITE_BACKUP_DIR", backups.display().to_string()),
        ("OFFSITE_BACKUP_KEY_FILE", key.display().to_string()),
    ];
    let f = front(d.path(), &up.base(), &env).await;
    // The backup slot is A's connection.
    std::fs::write(
        d.path().join("google-drive.sealed"),
        backup_sealer()
            .seal(
                br#"{"refreshToken":"legacy","connectedAt":5,"owner":"aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaaaa"}"#,
                &[4; 12],
            )
            .unwrap(),
    )
    .unwrap();
    let (s, v) = session(&f, A, true, None).await;
    assert_eq!(s, 200, "a real administrator reaches it: {v}");
    // A member whom a request calls an administrator does not: the table says member.
    let (s, v) = session(&f, B, true, None).await;
    assert_eq!((s, v["code"].as_str()), (409, Some("disconnected")), "{v}");
    let view = gdrive_view(&f, MEMBER).await.1;
    assert!(view["backup"].is_null(), "{view}");
    // An id the table does not know is a member too.
    let (s, _) = session(&f, "ffffffff-ffff-ffff-ffff-ffffffffffff", true, None).await;
    assert_eq!(s, 409);
}

#[tokio::test]
async fn accounts_deleted_while_the_front_was_down_lose_their_connection_at_start() {
    let d = tempfile::tempdir().unwrap();
    let db = seed(d.path());
    let up = upstream().await;
    install_oauth(&up, "x@example.test", Duration::ZERO);
    let f = front(d.path(), &up.base(), &[]).await;
    let ghost = "dddddddd-dddd-dddd-dddd-dddddddddddd";
    plant_account_file(d.path(), B, r#"{"refreshToken":"rb","connectedAt":5}"#);
    plant_account_file(
        d.path(),
        ghost,
        r#"{"refreshToken":"r-ghost","connectedAt":5}"#,
    );
    let drive = std::sync::Arc::clone(f.app.drive.as_ref().unwrap());
    assert_eq!(drive.sweep_orphans(&f.app).await, 1);
    assert!(read_account_file(d.path(), ghost).is_none());
    assert_eq!(
        read_account_file(d.path(), B).unwrap()["refreshToken"],
        "rb"
    );
    assert!(
        up.seen()
            .iter()
            .any(|s| s.path == "/revoke" && s.body.contains("token=r-ghost")),
        "revoked at Google, not just deleted"
    );
    assert!(!up.seen().iter().any(|s| s.body.contains("token=rb")));
    // An empty users table proves nothing (a database that is not the real one): nothing is swept.
    db.execute("DELETE FROM sessions", []).unwrap();
    db.execute("DELETE FROM users", []).unwrap();
    assert_eq!(drive.sweep_orphans(&f.app).await, 0);
    assert!(read_account_file(d.path(), B).is_some());
}

#[tokio::test]
async fn the_state_file_follows_the_backup_key_file_without_a_request() {
    let d = tempfile::tempdir().unwrap();
    let root = tempfile::tempdir().unwrap();
    seed(d.path());
    let backups = root.path().join("backups");
    std::fs::create_dir_all(&backups).unwrap();
    let key = root.path().join("backup.key");
    std::fs::write(&key, BACKUP_KEY_HEX).unwrap();
    let up = upstream().await;
    install_oauth(&up, "x@example.test", Duration::ZERO);
    let env = [
        ("OFFSITE_BACKUP_DIR", backups.display().to_string()),
        ("OFFSITE_BACKUP_KEY_FILE", key.display().to_string()),
    ];
    let f = front(d.path(), &up.base(), &env).await;
    std::fs::write(
        d.path().join("google-drive.sealed"),
        backup_sealer()
            .seal(br#"{"refreshToken":"legacy","connectedAt":5}"#, &[4; 12])
            .unwrap(),
    )
    .unwrap();
    let drive = std::sync::Arc::clone(f.app.drive.as_ref().unwrap());
    drive.publish_startup();
    let first = state_file(d.path());
    assert_eq!(first["backup"]["usable"], true);
    // Nothing changed: the check writes nothing (the file signal Node watches stays still).
    drive.republish_if_changed();
    assert_eq!(state_file(d.path())["nonce"], first["nonce"]);
    // The key file goes away (an unmounted secret volume): the next check says the slot is unusable.
    std::fs::remove_file(&key).unwrap();
    drive.republish_if_changed();
    let second = state_file(d.path());
    assert_eq!(second["backup"]["usable"], false);
    assert_ne!(second["nonce"], first["nonce"]);
    // Concurrent publishes leave a file that says what the disk says.
    plant_account_file(d.path(), B, r#"{"refreshToken":"rb","connectedAt":5}"#);
    let handles: Vec<_> = (0..8)
        .map(|_| {
            let d2 = std::sync::Arc::clone(&drive);
            std::thread::spawn(move || {
                for _ in 0..20 {
                    d2.publish();
                }
            })
        })
        .collect();
    for h in handles {
        h.join().unwrap();
    }
    assert_eq!(state_file(d.path())["personal"][B], "connected");
}

#[tokio::test]
async fn a_failed_permission_write_does_not_blame_google_drive() {
    let d = tempfile::tempdir().unwrap();
    let db = seed(d.path());
    let up = upstream().await;
    install_oauth(&up, "x@example.test", Duration::ZERO);
    let f = front(d.path(), &up.base(), &[]).await;
    db.execute("DROP TABLE tool_policies", []).unwrap();
    let r = send(
        f.addr,
        "PUT",
        POLICY,
        MEMBER,
        r#"{"tools":["drive_search_files"],"mode":"allow"}"#,
    )
    .await;
    assert_eq!(r.status, 502, "{}", r.text);
    let msg = r.json()["error"].as_str().unwrap().to_owned();
    assert_eq!(msg, "The tool permissions could not be saved.");
}

#[tokio::test]
async fn after_a_rotation_the_front_reads_and_saves_under_the_keys_it_resealed_with() {
    let d = tempfile::tempdir().unwrap();
    seed(d.path());
    let up = upstream().await;
    install_oauth(&up, "x@example.test", Duration::ZERO);
    let f = front(d.path(), &up.base(), &[]).await;
    plant_account_file(d.path(), B, r#"{"refreshToken":"rb","connectedAt":5}"#);
    assert_eq!(
        session(&f, B, false, None).await.0,
        200,
        "the key snapshot is loaded"
    );
    // The operator swaps the key files while the process runs: [8;32] is current, [7;32] retired.
    std::fs::write(d.path().join("secrets.key.previous"), [7u8; 32]).unwrap();
    std::fs::write(d.path().join("secrets.key"), [8u8; 32]).unwrap();
    let (_, report) = store(f.store, "gdrive/reseal", STORE_TOKEN, "{}").await;
    assert_eq!(report["rotated"], 1, "{report}");
    let new_key = google_token_seal::derive_secret_key(&[8; 32], google_token_seal::USER_LABEL);
    let new = google_token_seal::Sealer::new(new_key.as_slice()).unwrap();
    let file = d
        .path()
        .join("google-drive-users")
        .join(format!("{B}.sealed"));
    assert!(new.open(&std::fs::read_to_string(&file).unwrap()).is_ok());
    // What it reads afterwards is what it re-sealed, and what it saves afterwards is under the new key.
    assert_eq!(session(&f, B, false, None).await.0, 200);
    let drive = std::sync::Arc::clone(f.app.drive.as_ref().unwrap());
    assert!(drive.save_patch(
        &noevia_server::gdrive::Slot::User(B.to_owned()),
        vec![("folderId", js_json::JValue::Str("remembered".into()))]
    ));
    let saved = new.open(&std::fs::read_to_string(&file).unwrap()).unwrap();
    assert!(std::str::from_utf8(saved.as_slice())
        .unwrap()
        .contains("remembered"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_reseal_and_a_disconnect_wait_for_the_fence() {
    let d = tempfile::tempdir().unwrap();
    seed(d.path());
    std::fs::write(d.path().join("secrets.key.previous"), [5u8; 32]).unwrap();
    let up = upstream().await;
    install_oauth(&up, "x@example.test", Duration::ZERO);
    up.set(|r: &Seen| {
        if r.path == "/revoke" {
            reply("200 OK", "{}")
        } else {
            reply("404 Not Found", "")
        }
    });
    let f = front(d.path(), &up.base(), &[]).await;
    plant_with(
        d.path(),
        A,
        &previous_sealer(),
        r#"{"refreshToken":"ra","connectedAt":5}"#,
    );
    plant_with(
        d.path(),
        B,
        &previous_sealer(),
        r#"{"refreshToken":"rb","connectedAt":6}"#,
    );
    let drive = std::sync::Arc::clone(f.app.drive.as_ref().unwrap());
    let before_a = std::fs::read(d.path().join(format!("google-drive-users/{A}.sealed"))).unwrap();
    let before_b = std::fs::read(d.path().join(format!("google-drive-users/{B}.sealed"))).unwrap();

    // Hold the fence, as another change to the files would while it reads and rewrites one.
    // (On a thread of its own: a std guard must not be held across an await.)
    let (held_tx, held_rx) = std::sync::mpsc::channel::<()>();
    let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
    let holder = {
        let drive = std::sync::Arc::clone(&drive);
        std::thread::spawn(move || {
            let _fence = drive.hold_fence();
            held_tx.send(()).unwrap();
            let _ = release_rx.recv();
        })
    };
    held_rx.recv().unwrap();
    let (addr, token) = (f.store, STORE_TOKEN);
    let reseal = tokio::spawn(async move { store(addr, "gdrive/reseal", token, "{}").await });
    let disconnect = tokio::spawn(async move {
        store(
            addr,
            "gdrive/disconnect",
            token,
            &format!(r#"{{"user":"{A}","admin":false}}"#),
        )
        .await
    });
    tokio::time::sleep(Duration::from_millis(600)).await;
    assert!(
        !reseal.is_finished(),
        "the re-seal does not run while the fence is held"
    );
    assert!(
        !disconnect.is_finished(),
        "nor does a disconnect (it deletes a file under the fence)"
    );
    assert_eq!(
        std::fs::read(d.path().join(format!("google-drive-users/{A}.sealed"))).unwrap(),
        before_a,
        "A's file is untouched while the fence is held"
    );
    assert_eq!(
        std::fs::read(d.path().join(format!("google-drive-users/{B}.sealed"))).unwrap(),
        before_b,
        "B's file is untouched while the fence is held"
    );
    release_tx.send(()).unwrap();
    holder.join().unwrap();
    let (s, _) = reseal.await.unwrap();
    assert_eq!(s, 200);
    assert_eq!(disconnect.await.unwrap().0, 200);
    // Whichever of the two went first, the end state is the same: A gone and not brought back by
    // the re-seal, B sealed under the current key.
    assert!(read_account_file(d.path(), A).is_none());
    assert_eq!(
        read_account_file(d.path(), B).unwrap()["refreshToken"],
        "rb"
    );
}

#[tokio::test]
async fn an_unreadable_users_table_is_a_503_not_a_member() {
    let d = tempfile::tempdir().unwrap();
    let root = tempfile::tempdir().unwrap();
    let db = seed(d.path());
    let backups = root.path().join("backups");
    std::fs::create_dir_all(&backups).unwrap();
    let key = root.path().join("backup.key");
    std::fs::write(&key, BACKUP_KEY_HEX).unwrap();
    let up = upstream().await;
    install_oauth(&up, "x@example.test", Duration::ZERO);
    let env = [
        ("OFFSITE_BACKUP_DIR", backups.display().to_string()),
        ("OFFSITE_BACKUP_KEY_FILE", key.display().to_string()),
    ];
    let f = front(d.path(), &up.base(), &env).await;
    std::fs::write(
        d.path().join("google-drive.sealed"),
        backup_sealer()
            .seal(
                br#"{"refreshToken":"legacy","connectedAt":5,"owner":"aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaaaa"}"#,
                &[4; 12],
            )
            .unwrap(),
    )
    .unwrap();
    let (s, v) = session(&f, A, true, None).await;
    assert_eq!(
        s, 200,
        "the table answers: the administrator who owns it reaches the backup slot: {v}"
    );
    // Node changed the schema under the front: the table cannot be read now.
    db.execute("INSERT INTO schema_migrations VALUES(99,0)", [])
        .unwrap();
    for op in ["session", "disconnect"] {
        let (s, v) = store(
            f.store,
            &format!("gdrive/{op}"),
            STORE_TOKEN,
            &format!(r#"{{"user":"{A}","admin":true}}"#),
        )
        .await;
        assert_eq!(
            s, 503,
            "{op}: an administrator's claim cannot be checked: {v}"
        );
        assert!(v["accessToken"].is_null(), "{op}");
    }
    assert!(
        d.path().join("google-drive.sealed").exists(),
        "the disconnect did not run against the wrong (or any) slot"
    );
    // A request that makes no claim of being an administrator needs no check of the table.
    let (s, _) = session(&f, B, false, None).await;
    assert_eq!(s, 409, "a member's own Drive is not connected: not a 503");
}

/// A front with a backup folder and key (the off-site backup set up) and a planted backup slot.
async fn front_with_backup_slot(
    d: &std::path::Path,
    root: &std::path::Path,
    up: &Upstream,
    key_hex: &str,
    slot_record: &[u8],
) -> Front {
    seed(d);
    let backups = root.join("backups");
    std::fs::create_dir_all(&backups).unwrap();
    let key = root.join("backup.key");
    std::fs::write(&key, format!("{key_hex}\n")).unwrap();
    let env = [
        ("OFFSITE_BACKUP_DIR", backups.display().to_string()),
        ("OFFSITE_BACKUP_KEY_FILE", key.display().to_string()),
        ("NOEVIA_FEATURE_OFFSITE_BACKUP", "1".to_string()),
    ];
    let f = front(d, &up.base(), &env).await;
    std::fs::write(
        d.join("google-drive.sealed"),
        backup_sealer().seal(slot_record, &[4; 12]).unwrap(),
    )
    .unwrap();
    f
}

/// What the Drive connector answer tells about the slot must carry no secret, email or owner.
fn assert_no_slot_secrets(view: &serde_json::Value) {
    let text = view.to_string();
    for secret in ["legacy-refresh", "old@example.test", "refreshToken", A, C] {
        assert!(!text.contains(secret), "{secret} leaked: {text}");
    }
}

/// #867 (web#189): an ownerless backup slot is no administrator's Drive (#2623), but every
/// administrator is told it is there and unclaimed, so the page offers the reclaim instead of a
/// plain Connect that would make a personal Drive. A member is told nothing. Claiming it is one step:
/// the off-site backup's Google connect, after which the claimer sees the backup block and the flag
/// is gone for everyone.
#[tokio::test]
async fn an_ownerless_backup_slot_is_flagged_unclaimed_to_administrators_only() {
    let d = tempfile::tempdir().unwrap();
    let root = tempfile::tempdir().unwrap();
    let up = upstream().await;
    let g = install_oauth(&up, "admin@example.test", Duration::ZERO);
    let f = front_with_backup_slot(
        d.path(),
        root.path(),
        &up,
        BACKUP_KEY_HEX,
        br#"{"refreshToken":"legacy-refresh","email":"old@example.test","connectedAt":5}"#,
    )
    .await;
    for cookie in [ADMIN, ADMIN2] {
        let (_, view) = gdrive_view(&f, cookie).await;
        assert_eq!(view["state"], "disconnected", "{view}");
        assert_eq!(
            view["backup"],
            serde_json::json!({"unclaimed": true, "unreadable": false}),
            "{view}"
        );
        assert!(view["email"].is_null(), "{view}");
        assert_no_slot_secrets(&view);
    }
    let (_, member) = gdrive_view(&f, MEMBER).await;
    assert!(
        member["backup"].is_null(),
        "a member is told nothing: {member}"
    );
    assert_no_slot_secrets(&member);

    // One-step claim: the off-site backup's Google connect binds the slot to the administrator.
    let r = send(
        f.addr,
        "POST",
        "/api/admin/offsite-backup/google/connect",
        ADMIN,
        "",
    )
    .await;
    assert_eq!(r.status, 200, "{}", r.text);
    assert_eq!(r.json()["state"], "pending", "{}", r.text);
    g.granted.store(1, Ordering::SeqCst);
    let started = Instant::now();
    while read_backup_file(d.path()).is_none_or(|v| v["owner"] != A) {
        assert!(
            started.elapsed() < Duration::from_secs(20),
            "the slot was not claimed"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    // Claimed: the owner sees the backup block without the flags; the other administrator, nothing.
    let (_, mine) = gdrive_view(&f, ADMIN).await;
    assert_eq!(mine["state"], "connected", "{mine}");
    assert_eq!(mine["backup"]["copyEnabled"], true, "{mine}");
    assert!(mine["backup"].get("unclaimed").is_none(), "{mine}");
    assert!(mine["backup"].get("unreadable").is_none(), "{mine}");
    let (_, other) = gdrive_view(&f, ADMIN2).await;
    assert_eq!(other["state"], "disconnected", "{other}");
    assert!(other["backup"].is_null(), "{other}");
    let (_, member) = gdrive_view(&f, MEMBER).await;
    assert!(member["backup"].is_null(), "{member}");
}

/// #867: a backup slot that cannot be opened (the key file was replaced) is reported to every
/// administrator as unreadable rather than as plain "Not connected"; a member is told nothing.
#[tokio::test]
async fn an_unreadable_backup_slot_is_flagged_to_administrators_only() {
    let d = tempfile::tempdir().unwrap();
    let root = tempfile::tempdir().unwrap();
    let up = upstream().await;
    install_oauth(&up, "x@example.test", Duration::ZERO);
    let f = front_with_backup_slot(
        d.path(),
        root.path(),
        &up,
        &"01".repeat(32),
        br#"{"refreshToken":"legacy-refresh","email":"old@example.test","connectedAt":5}"#,
    )
    .await;
    for cookie in [ADMIN, ADMIN2] {
        let (_, view) = gdrive_view(&f, cookie).await;
        assert_eq!(view["state"], "disconnected", "{view}");
        assert_eq!(
            view["backup"],
            serde_json::json!({"unclaimed": false, "unreadable": true}),
            "{view}"
        );
        assert_no_slot_secrets(&view);
    }
    let (_, member) = gdrive_view(&f, MEMBER).await;
    assert!(
        member["backup"].is_null(),
        "a member is told nothing: {member}"
    );
}

/// #867: a slot claimed by one administrator raises no flag for anyone: the owner sees the backup
/// block, another administrator and a member see none.
#[tokio::test]
async fn a_claimed_backup_slot_raises_no_flag() {
    let d = tempfile::tempdir().unwrap();
    let root = tempfile::tempdir().unwrap();
    let up = upstream().await;
    install_oauth(&up, "x@example.test", Duration::ZERO);
    let record = format!(
        r#"{{"refreshToken":"legacy-refresh","email":"old@example.test","connectedAt":5,"owner":"{A}"}}"#
    );
    let f = front_with_backup_slot(
        d.path(),
        root.path(),
        &up,
        BACKUP_KEY_HEX,
        record.as_bytes(),
    )
    .await;
    let (_, mine) = gdrive_view(&f, ADMIN).await;
    assert_eq!(mine["state"], "connected", "{mine}");
    assert!(mine["backup"].is_object(), "{mine}");
    assert!(mine["backup"].get("unclaimed").is_none(), "{mine}");
    assert!(mine["backup"].get("unreadable").is_none(), "{mine}");
    for cookie in [ADMIN2, MEMBER] {
        let (_, view) = gdrive_view(&f, cookie).await;
        assert_eq!(view["state"], "disconnected", "{view}");
        assert!(view["backup"].is_null(), "{view}");
        assert_no_slot_secrets(&view);
    }
}

// ---------------------------------------------------------------------------------------------
// #804: the backup slot's owner, under the slot lock and against a pending sign-in.

fn plant_backup(dir: &std::path::Path, owner: &str, refresh: &str, at: u8) {
    std::fs::write(
        dir.join("google-drive.sealed"),
        backup_sealer()
            .seal(
                format!(r#"{{"refreshToken":"{refresh}","email":null,"connectedAt":{at},"owner":"{owner}"}}"#)
                    .as_bytes(),
                &[at; 12],
            )
            .unwrap(),
    )
    .unwrap();
}

/// A front whose backup slot is usable, over a fresh data directory.
async fn backup_front(
    up: &Upstream,
    more: &[(&str, String)],
) -> (tempfile::TempDir, tempfile::TempDir, Front) {
    let d = tempfile::tempdir().unwrap();
    let root = tempfile::tempdir().unwrap();
    seed(d.path());
    let backups = root.path().join("backups");
    std::fs::create_dir_all(&backups).unwrap();
    let key = root.path().join("backup.key");
    std::fs::write(&key, format!("{BACKUP_KEY_HEX}\n")).unwrap();
    let mut env = vec![
        ("OFFSITE_BACKUP_DIR", backups.display().to_string()),
        ("OFFSITE_BACKUP_KEY_FILE", key.display().to_string()),
        ("NOEVIA_FEATURE_OFFSITE_BACKUP", "1".to_string()),
    ];
    env.extend(more.iter().cloned());
    let f = front(d.path(), &up.base(), &env).await;
    (d, root, f)
}

/// The synthetic Google for the race: a refresh answers after `delay` with an access token named after the
/// refresh token it was given (`r-a` -> `access-a`), and the Drive list answers.
fn slow_google(up: &Upstream, delay: Duration) {
    up.set(move |r: &Seen| {
        let path = r.path.split('?').next().unwrap_or("");
        match (r.method.as_str(), path) {
            ("POST", "/token") if r.body.contains("grant_type=refresh_token") => {
                let who = if r.body.contains("refresh_token=r-c") {
                    "c"
                } else {
                    "a"
                };
                let (_, text) = reply(
                    "200 OK",
                    &format!(r#"{{"access_token":"access-{who}","expires_in":3600}}"#),
                );
                (delay, text)
            }
            ("GET", "/drive/v3/files") => reply("200 OK", r#"{"files":[]}"#),
            ("POST", "/revoke") => reply("200 OK", "{}"),
            _ => reply("404 Not Found", ""),
        }
    });
}

/// R1: A asks for the backup slot's token while another refresh holds the slot lock; meanwhile administrator
/// C's sign-in replaces the saved connection. A's waiter re-reads the record under the lock and must not be
/// given C's token, on the internal session operation or (`tool`) the chat tools' path.
async fn owner_change_while_waiting(tool: bool) -> (u16, serde_json::Value, Upstream) {
    let up = upstream().await;
    slow_google(&up, Duration::from_millis(1500));
    let (d, _root, f) = backup_front(&up, &[("NOEVIA_RUST_DRIVE_TOOLS", "1".to_string())]).await;
    plant_backup(d.path(), A, "r-a", 5);
    let (addr, token) = (f.store, STORE_TOKEN);
    let first = tokio::spawn(async move {
        store(
            addr,
            SESSION,
            token,
            &format!(r#"{{"user":"{A}","admin":true}}"#),
        )
        .await
    });
    up.wait_for("/token", 1).await;
    let second = tokio::spawn(async move {
        if tool {
            store(
                addr,
                "gdrive/tool",
                token,
                &format!(
                    r#"{{"user":"{A}","admin":true,"name":"drive_search_files","arguments":{{"query":"qa"}},"exchangeKey":"ex-804","cap":8000}}"#
                ),
            )
            .await
        } else {
            store(
                addr,
                SESSION,
                token,
                &format!(r#"{{"user":"{A}","admin":true}}"#),
            )
            .await
        }
    });
    // The second request is past its owner check and waits on the slot lock; C's sign-in lands.
    tokio::time::sleep(Duration::from_millis(400)).await;
    plant_backup(d.path(), C, "r-c", 6);
    let (s1, b1) = first.await.unwrap();
    assert_ne!(b1["accessToken"], "access-c", "{s1} {b1}");
    let (s, b) = second.await.unwrap();
    (s, b, up)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_waiter_on_the_backup_slot_lock_is_not_given_the_next_owners_token() {
    let (s, b, _up) = owner_change_while_waiting(false).await;
    assert_eq!(
        (s, b["code"].as_str(), b["accessToken"].is_null()),
        (409, Some("disconnected"), true),
        "{b}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_chat_tool_waiting_on_the_backup_slot_lock_never_sends_the_next_owners_token() {
    let (s, b, up) = owner_change_while_waiting(true).await;
    assert_eq!(s, 200, "{b}");
    assert!(
        !up.seen()
            .iter()
            .any(|r| r.headers.contains("authorization: bearer access-c")),
        "C's token reached Drive for A: {b}"
    );
    assert!(!b.to_string().contains("access-c"), "{b}");
}

/// A front with A's saved backup connection and administrator C's backup sign-in pending over it.
async fn pending_over_saved() -> (tempfile::TempDir, tempfile::TempDir, Front, Upstream) {
    let up = upstream().await;
    install_oauth(&up, "admin2@example.test", Duration::ZERO);
    let (d, root, f) = backup_front(&up, &[("NOEVIA_RUST_DRIVE_TOOLS", "1".to_string())]).await;
    plant_backup(d.path(), A, "r-a", 5);
    start_pending(&f).await;
    (d, root, f, up)
}

async fn start_pending(f: &Front) {
    let r = send(
        f.addr,
        "POST",
        "/api/admin/offsite-backup/google/connect",
        ADMIN2,
        "",
    )
    .await;
    assert_eq!(r.status, 200, "{}", r.text);
    assert_eq!(r.json()["state"], "pending", "{}", r.text);
}

/// R3: C's chat tools during the pending sign-in never reach Drive with A's token.
#[tokio::test]
async fn a_pending_backup_sign_in_gets_no_drive_through_the_chat_tools() {
    let (_d, _root, f, up) = pending_over_saved().await;
    let (s, t) = store(
        f.store,
        "gdrive/tool",
        STORE_TOKEN,
        &format!(
            r#"{{"user":"{C}","admin":true,"name":"drive_search_files","arguments":{{"query":"qa"}},"exchangeKey":"ex-804c","cap":8000}}"#
        ),
    )
    .await;
    assert_eq!(s, 200, "{t}");
    assert_eq!(
        refresh_bodies(&up).len(),
        0,
        "no refresh of A's token for C: {t}"
    );
    assert_eq!(up.count("/drive/"), 0, "nothing reached Drive for C: {t}");
}

/// R2: the backup-copy setting stays the saved owner's while C's sign-in is pending.
#[tokio::test]
async fn a_pending_backup_sign_in_cannot_change_the_backup_copy_setting() {
    let (_d, _root, f, _up) = pending_over_saved().await;
    let r = send(f.addr, "PUT", BACKUP_COPY, ADMIN2, r#"{"enabled":true}"#).await;
    assert_eq!(r.status, 403, "{}", r.text);
}

/// R2: while C's backup sign-in is pending over A's saved connection, C may cancel only their own sign-in: a
/// disconnect (Connectors route, then the internal operation) leaves A's refresh token unrevoked and saved.
#[tokio::test]
async fn a_pending_backup_sign_in_can_only_cancel_itself() {
    let (d, _root, f, up) = pending_over_saved().await;
    let r = send(f.addr, "POST", DISCONNECT, ADMIN2, "").await;
    assert_eq!(r.status, 200, "{}", r.text);
    assert_eq!(up.count("/revoke"), 0, "A's refresh token was revoked by C");
    let saved = read_backup_file(d.path()).expect("A's connection is still saved");
    assert_eq!(
        (&saved["owner"], &saved["refreshToken"]),
        (&j(&format!("\"{A}\"")), &j("\"r-a\""))
    );
    let (s, v) = gdrive_view(&f, ADMIN2).await;
    assert_eq!(s, 200, "{v}");
    assert!(
        !v.to_string().contains("ABCD-EFGH"),
        "C's sign-in was cancelled: {v}"
    );
    // The internal disconnect operation by C, during a new pending sign-in: the same.
    start_pending(&f).await;
    let (s, v) = store(
        f.store,
        "gdrive/disconnect",
        STORE_TOKEN,
        &format!(r#"{{"user":"{C}","admin":true}}"#),
    )
    .await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(up.count("/revoke"), 0, "A's refresh token was revoked by C");
    assert_eq!(read_backup_file(d.path()).expect("still saved")["owner"], A);
    // A, the saved owner, still has the connection and its token.
    let (s, t) = session(&f, A, true, None).await;
    assert_eq!(s, 200, "{t}");
}

/// At start a deleted account's connection is revoked at Google and then forgotten. Under a Diary
/// lock that call would be refused, so the record stays until it can be made.
#[tokio::test]
async fn a_diary_lock_postpones_the_clean_up_instead_of_losing_the_revoke() {
    let ghost = "dddddddd-dddd-dddd-dddd-dddddddddddd";
    for locked in [true, false] {
        let d = tempfile::tempdir().unwrap();
        let _db = seed(d.path());
        if locked {
            diary_lock(d.path(), false);
        }
        let up = upstream().await;
        install_oauth(&up, "x@example.test", Duration::ZERO);
        let scope = [("NOEVIA_DIARY_TAINT_SCOPE", "token".to_string())];
        let f = front(d.path(), &up.base(), &scope).await;
        let record = r#"{"refreshToken":"r-ghost","connectedAt":5}"#;
        plant_account_file(d.path(), ghost, record);
        let drive = std::sync::Arc::clone(f.app.drive.as_ref().unwrap());
        drive.spawn_background(&f.app);
        for _ in 0..40 {
            if read_account_file(d.path(), ghost).is_none() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert_eq!(read_account_file(d.path(), ghost).is_some(), locked);
        let revoked = up.seen().iter().any(|s| s.path == "/revoke");
        assert_eq!(revoked, !locked);
    }
}
