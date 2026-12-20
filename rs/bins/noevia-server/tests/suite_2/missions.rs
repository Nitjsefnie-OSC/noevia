//! `/api/missions/*` through the real HTTP front, against a stand-in keeper: who may call it, that
//! the agent's claimed run never reaches the client, and that a reply is delivered once. Synthetic
//! QA accounts only; no engine, so a follow-up run just waits.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]
use super::agents_feed::{call, seed_database, send, start, COOKIE_A, ON};
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
};

const ADMIN: &str = "cowork_session=qa-token-admin; cowork_csrf=csrf";
const ADMIN_ID: &str = "cccccccc-3333-4ccc-8ccc-cccccccccccc";
const FLAG: (&str, &str) = ("NOEVIA_FEATURE_AGENT_MISSIONS", "1");
const OWNER: (&str, &str) = ("NOEVIA_MISSIONS_OWNER", ADMIN_ID);
const SHA: &str = "0123456789abcdef0123456789abcdef01234567";
const LEDGER: &str = "missions-replies.json";
const KEEPER_TOKEN: &str = "synthetic-keeper-token-0123456789abcdef";
const LEGACY: &str = "synthetic-legacy-token-0123456789abcdef";

/// The run the stand-in's letters claim.
#[derive(Clone)]
struct MockKeeper {
    run: String,
    letter_at: i64,
    keeper_now: Option<String>,
}
type Claim = Arc<Mutex<MockKeeper>>;

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64
}

async fn answer(mut stream: TcpStream, claim: Claim) {
    let mut bytes = Vec::new();
    let mut chunk = [0u8; 1024];
    loop {
        let n = stream.read(&mut chunk).await.unwrap_or(0);
        if n == 0 {
            break;
        }
        bytes.extend_from_slice(&chunk[..n]);
        let text = String::from_utf8_lossy(&bytes).to_lowercase();
        let Some((head, body)) = text.split_once("\r\n\r\n") else {
            continue;
        };
        let length = head
            .lines()
            .find_map(|l| l.strip_prefix("content-length:"))
            .and_then(|v| v.trim().parse::<usize>().ok())
            .unwrap_or(0);
        if body.len() >= length {
            break;
        }
    }
    let request = String::from_utf8_lossy(&bytes).into_owned();
    let path = request.split(' ').nth(1).unwrap_or("").to_owned();
    let signed = request.contains(&format!("Bearer {KEEPER_TOKEN}"));
    let state = claim.lock().unwrap().clone();
    let letter = |id: &str| {
        json!({"id": id, "at": state.letter_at, "agent": "Hermes", "tool": "disk-report", "verb": "built",
               "summary": "A short report", "sha": null, "run": state.run})
    };
    let (status, body) = if !signed {
        (401, json!({"error": "no", "code": "unauthorized"}))
    } else if path.starts_with("/api/missions/letters?") {
        (200, json!({"letters": [letter("l1")], "next": null}))
    } else if let Some(id) = path.strip_prefix("/api/missions/letters/") {
        match id {
            "l1" | "l2" => (200, letter(id)),
            _ => (404, json!({"error": "Not found.", "code": "not_found"})),
        }
    } else {
        (409, json!({"error": "Reload.", "code": "head_moved"}))
    };
    let body = body.to_string();
    let clock = match state.keeper_now {
        Some(ref raw) => format!("x-keeper-now-ms: {raw}\r\n"),
        None => String::new(),
    };
    let response = format!(
        "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\n{clock}content-length: {}\r\nconnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = stream.write_all(response.as_bytes()).await;
}

async fn keeper() -> (String, Claim) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let now = now_ms();
    let claim: Claim = Arc::new(Mutex::new(MockKeeper {
        run: "0123456789abcdef0123456789abcdef".to_owned(),
        letter_at: now,
        keeper_now: Some(now.to_string()),
    }));
    let shared = Arc::clone(&claim);
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            tokio::spawn(answer(stream, Arc::clone(&shared)));
        }
    });
    (url, claim)
}

/// When the run began, beside the stand-in's letters (they are stamped 2).
fn mark_started(dir: &std::path::Path, run: &str, at: i64) {
    let db = server_store::rusqlite::Connection::open(dir.join("agents.db")).unwrap();
    db.busy_timeout(std::time::Duration::from_secs(5)).unwrap();
    let changed = db
        .execute(
            "UPDATE runs SET started_at=?1 WHERE id=?2",
            server_store::rusqlite::params![at, run],
        )
        .unwrap();
    assert_eq!(changed, 1);
}

async fn with_bearer(addr: std::net::SocketAddr, token: &str, path: &str) -> u16 {
    let mut s = TcpStream::connect(addr).await.unwrap();
    s.write_all(
        format!("GET {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\nAuthorization: Bearer {token}\r\n\r\n")
            .as_bytes(),
    )
    .await
    .unwrap();
    let mut text = String::new();
    s.read_to_string(&mut text).await.unwrap();
    text.split_whitespace().nth(1).unwrap().parse().unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn only_an_admins_browser_session_reaches_missions_and_a_reply_lands_once() {
    let dir = tempfile::tempdir().unwrap();
    seed_database(dir.path());
    let token_file = dir.path().join("keeper-token");
    std::fs::write(&token_file, KEEPER_TOKEN).unwrap();
    let token_file = token_file.display().to_string();
    let (url, claim) = keeper().await;
    let (addr, _stop) = start(
        dir.path(),
        &[
            ON,
            FLAG,
            OWNER,
            ("NOEVIA_MISSIONS_KEEPER_URL", &url),
            ("NOEVIA_MISSIONS_KEEPER_TOKEN_FILE", &token_file),
            ("UI_AUTH_TOKEN", LEGACY),
            ("LEGACY_AUTH_COMPAT", "true"),
        ],
    )
    .await;
    let letters = "/api/missions/letters?limit=30";

    assert_eq!(call(addr, "GET", letters, "", "").await.0, 401);
    assert_eq!(
        call(addr, "GET", letters, COOKIE_A, "").await.0,
        404,
        "a member"
    );
    assert_eq!(
        with_bearer(addr, LEGACY, letters).await,
        404,
        "no browser session"
    );

    // Before the account may use agents, nothing can be answered.
    let (status, page) = call(addr, "GET", letters, ADMIN, "").await;
    assert_eq!(status, 200, "{page}");
    assert_eq!(page["letters"][0]["canReply"], false);
    assert!(page["letters"][0].get("run").is_none());
    let reply = "/api/missions/letters/l1/reply";
    let first = json!({"text": "Show GB as well", "key": "reply-0001"}).to_string();
    let (status, body) = call(addr, "POST", reply, ADMIN, &first).await;
    assert_eq!(
        (status, body["code"].as_str()),
        (409, Some("not_repliable"))
    );
    let unknown = r#"{"text":"x","key":"reply-0008"}"#;
    let (status, _) = call(
        addr,
        "POST",
        "/api/missions/letters/l9/reply",
        ADMIN,
        unknown,
    )
    .await;
    assert_eq!(
        status, 404,
        "an unknown letter, whatever the account may do"
    );

    let (status, _) = call(
        addr,
        "PUT",
        "/api/admin/agents",
        ADMIN,
        &json!({"enabled": true, "allowedUsers": [ADMIN_ID]}).to_string(),
    )
    .await;
    assert_eq!(status, 200);
    let (_, page) = call(addr, "GET", letters, ADMIN, "").await;
    assert_eq!(page["letters"][0]["canReply"], true);

    let (status, _) = send(addr, "POST", reply, ADMIN, &first, false).await;
    assert_eq!(status, 403, "a reply needs the CSRF token");
    let undo = "/api/missions/tools/disk-report/revert";
    let click = json!({"sha": SHA, "expectHead": SHA, "key": "undo-0001"}).to_string();
    let (status, _) = send(addr, "POST", undo, ADMIN, &click, false).await;
    assert_eq!(status, 403, "an undo needs the CSRF token");
    let (status, body) = call(addr, "POST", undo, ADMIN, &click).await;
    assert_eq!((status, body["code"].as_str()), (409, Some("head_moved")));

    // The claimed run does not exist: the reply becomes one follow-up task, asked again or not.
    let (status, sent) = call(addr, "POST", reply, ADMIN, &first).await;
    assert_eq!(status, 202, "{sent}");
    assert_eq!(sent["delivered"], "task");
    let run = sent["runId"].as_str().unwrap().to_owned();
    let (status, again) = call(addr, "POST", reply, ADMIN, &first).await;
    assert_eq!((status, &again), (202, &sent));
    let (_, runs) = call(addr, "GET", "/api/agents/runs", ADMIN, "").await;
    assert_eq!(runs["runs"].as_array().unwrap().len(), 1, "{runs}");
    let (status, body) = call(
        addr,
        "POST",
        "/api/missions/letters/l2/reply",
        ADMIN,
        &first,
    )
    .await;
    assert_eq!((status, body["code"].as_str()), (400, Some("key_reused")));
    let (status, _) = call(
        addr,
        "POST",
        "/api/missions/letters/l9/reply",
        ADMIN,
        r#"{"text":"x","key":"reply-0009"}"#,
    )
    .await;
    assert_eq!(status, 404);
    assert!(dir.path().join(LEDGER).is_file());

    // The claim names a run of this person's that is not the sandbox agent's: not steered.
    let t_now = now_ms();
    {
        let mut st = claim.lock().unwrap();
        st.run.clone_from(&run);
        st.keeper_now = Some(t_now.to_string());
        st.letter_at = t_now - 2_000;
    }
    mark_started(dir.path(), &run, t_now - 5_000);
    let other = json!({"text": "And by date", "key": "reply-0002"}).to_string();
    let (status, body) = call(addr, "POST", reply, ADMIN, &other).await;
    // It asks for a new task instead, which waits for the one still going.
    assert_eq!(
        (status, body["code"].as_str()),
        (409, Some("busy")),
        "{body}"
    );

    // The sandbox agent's own run, going before the letter, is steered; no new task.
    let spec = dir.path().join("agents-runs").join(&run).join("task.json");
    let mut task: Value = serde_json::from_slice(&std::fs::read(&spec).unwrap()).unwrap();
    task["harness"] = json!("hermes");
    std::fs::write(&spec, task.to_string()).unwrap();

    // A run that began after the letter cannot be the one that wrote it (even with keeper +1h ahead).
    {
        let mut st = claim.lock().unwrap();
        let ahead = t_now + 3_600_000;
        st.keeper_now = Some(ahead.to_string());
        st.letter_at = ahead - 10_000;
    }
    mark_started(dir.path(), &run, t_now - 1_000);
    let late = json!({"text": "Sort by name", "key": "reply-0004"}).to_string();
    let (status, body) = call(addr, "POST", reply, ADMIN, &late).await;
    assert_eq!(
        (status, body["code"].as_str()),
        (409, Some("busy")),
        "{body}"
    );

    // Missing x-keeper-now-ms fails closed (creates follow-up task, not steered).
    {
        let mut st = claim.lock().unwrap();
        st.keeper_now = None;
        st.letter_at = t_now - 1_000;
    }
    mark_started(dir.path(), &run, t_now - 5_000);
    let no_hdr = json!({"text": "Sort without clock", "key": "reply-0005"}).to_string();
    let (status, body) = call(addr, "POST", reply, ADMIN, &no_hdr).await;
    assert_eq!(
        (status, body["code"].as_str()),
        (409, Some("busy")),
        "{body}"
    );

    // Malformed or negative x-keeper-now-ms fails closed (creates follow-up task, not steered).
    for (idx, bad) in ["not-a-number", "-5", ""].into_iter().enumerate() {
        {
            let mut st = claim.lock().unwrap();
            st.keeper_now = Some(bad.to_owned());
            st.letter_at = t_now - 1_000;
        }
        mark_started(dir.path(), &run, t_now - 5_000);
        let body_req =
            json!({"text": "Sort with bad clock", "key": format!("reply-000{}", 6 + idx)})
                .to_string();
        let (status, body) = call(addr, "POST", reply, ADMIN, &body_req).await;
        assert_eq!(
            (status, body["code"].as_str()),
            (409, Some("busy")),
            "bad={bad:?}: {body}"
        );
    }

    // Keeper clock 1h behind: fresh letter (2s old) still steers the active run started 5s ago.
    {
        let mut st = claim.lock().unwrap();
        let behind = t_now - 3_600_000;
        st.keeper_now = Some(behind.to_string());
        st.letter_at = behind - 2_000;
    }
    mark_started(dir.path(), &run, t_now - 5_000);
    let second = json!({"text": "Sort by size", "key": "reply-0003"}).to_string();
    let (status, sent) = call(addr, "POST", reply, ADMIN, &second).await;
    assert_eq!(status, 202, "{sent}");
    assert_eq!(
        (sent["delivered"].as_str(), sent["runId"].as_str()),
        (Some("steered"), Some(run.as_str()))
    );
    let (_, runs): (u16, Value) = call(addr, "GET", "/api/agents/runs", ADMIN, "").await;
    assert_eq!(runs["runs"].as_array().unwrap().len(), 1, "{runs}");
}

/// Every missions route, reads and writes, as this admin with a valid CSRF token.
async fn all_refused(addr: std::net::SocketAddr, why: &str) {
    for path in ["/api/missions/letters", "/api/missions/tools"] {
        assert_eq!(
            call(addr, "GET", path, ADMIN, "").await.0,
            404,
            "{why}: {path}"
        );
    }
    let reply = json!({"text": "Show GB as well", "key": "reply-0001"}).to_string();
    let click = json!({"sha": SHA, "expectHead": SHA, "key": "undo-0001"}).to_string();
    for (path, body) in [
        ("/api/missions/letters/l1/reply", reply),
        ("/api/missions/tools/disk-report/revert", click),
    ] {
        let (status, answer) = call(addr, "POST", path, ADMIN, &body).await;
        assert_eq!(status, 404, "{why}: {path} {answer}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn without_the_switch_or_for_another_account_there_is_no_missions_route() {
    let dir = tempfile::tempdir().unwrap();
    seed_database(dir.path());
    let token_file = dir.path().join("keeper-token");
    std::fs::write(&token_file, KEEPER_TOKEN).unwrap();
    let token_file = token_file.display().to_string();
    let (url, _claim) = keeper().await;
    let near = [
        ON,
        ("NOEVIA_MISSIONS_KEEPER_URL", url.as_str()),
        ("NOEVIA_MISSIONS_KEEPER_TOKEN_FILE", token_file.as_str()),
    ];
    let someone = ("NOEVIA_MISSIONS_OWNER", "someone-else");
    for (why, extra) in [
        ("switch off", vec![OWNER]),
        ("no owner set", vec![FLAG]),
        ("another account's sandbox", vec![FLAG, someone]),
    ] {
        let (addr, _stop) = start(dir.path(), &[near.as_slice(), &extra].concat()).await;
        all_refused(addr, why).await;
    }
    assert!(
        !dir.path().join(LEDGER).exists(),
        "nothing was written down"
    );
}
