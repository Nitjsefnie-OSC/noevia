//! `GET /api/code/harnesses` over real HTTP (the harness registry, plan 2026-12-03-9slot-autorouter
//! §3.1): the compiled-in list, the harness this deployment runs, and no sign-in state without a
//! CLI runner. The runner-backed `signedIn` is in `suite_3/cli_providers.rs`.
use super::mcp_support as support;
use serde_json::{json, Value};
use support::*;

const ROUTE: &str = "/api/code/harnesses";

struct Rig {
    _dir: tempfile::TempDir,
    db: server_store::rusqlite::Connection,
    front: Front,
}

async fn rig(code_on: bool, extra: &[(&str, &str)]) -> Rig {
    let dir = tempfile::tempdir().unwrap();
    let db = seed(dir.path());
    let flag = if code_on { "true" } else { "false" };
    let mut env = vec![
        ("NOEVIA_FEATURE_CODE_HARNESS", flag.to_owned()),
        ("NOEVIA_FEATURE_NATIVE_CLIENT_AUTH", "true".to_owned()),
        ("TRUST_PROXY", "true".to_owned()),
    ];
    env.extend(extra.iter().map(|(k, v)| (*k, (*v).to_owned())));
    let front = front_env(dir.path(), true, &env).await;
    Rig {
        _dir: dir,
        db,
        front,
    }
}

fn row(body: &Value, id: &str) -> Value {
    body["harnesses"]
        .as_array()
        .unwrap()
        .iter()
        .find(|h| h["id"] == id)
        .unwrap_or_else(|| panic!("no {id} in {body}"))
        .clone()
}

#[tokio::test]
async fn signed_out_callers_are_refused() {
    let rig = rig(true, &[]).await;
    assert_eq!(get(rig.front.addr, ROUTE, "").await.0, 401);
}

#[tokio::test]
async fn the_route_is_not_there_while_code_mode_is_off() {
    let rig = rig(false, &[]).await;
    assert_eq!(get(rig.front.addr, ROUTE, ADMIN).await.0, 404);
    assert_eq!(get(rig.front.addr, ROUTE, MEMBER).await.0, 404);
    // Signed out is still the gate's answer, not a hint that the route exists.
    assert_eq!(get(rig.front.addr, ROUTE, "").await.0, 401);
}

#[tokio::test]
async fn it_lists_the_registry_and_the_one_harness_this_server_runs() {
    let rig = rig(
        true,
        &[
            ("CODE_HARNESS_NAME", "qwen-code"),
            ("CODE_HARNESS_VERSION", "0.24.3"),
        ],
    )
    .await;
    let (status, body) = get(rig.front.addr, ROUTE, ADMIN).await;
    assert_eq!(status, 200, "{body}");
    let ids: Vec<&str> = body["harnesses"]
        .as_array()
        .unwrap()
        .iter()
        .map(|h| h["id"].as_str().unwrap())
        .collect();
    assert_eq!(
        ids,
        [
            "opencode",
            "claude-code",
            "qwen-code",
            "pi",
            "deepseek",
            "codex"
        ]
    );
    assert_eq!(
        row(&body, "qwen-code"),
        json!({"id": "qwen-code", "label": "Qwen Code", "available": true, "reason": null,
            "authModes": ["api_key", "local"], "signedIn": false, "localEndpoint": true,
            "version": "0.24.3"})
    );
    let other = row(&body, "opencode");
    assert_eq!(other["available"], false);
    assert_eq!(other["reason"], "not_installed");
    assert_eq!(other["version"], "");
    let codex = row(&body, "codex");
    assert_eq!(codex["available"], false);
    assert_eq!(codex["reason"], "cannot_pin");
}

#[tokio::test]
async fn the_default_harness_is_opencode_and_codex_stays_cannot_pin_even_when_configured() {
    let rig = rig(true, &[]).await;
    let (_, body) = get(rig.front.addr, ROUTE, MEMBER).await;
    assert_eq!(row(&body, "opencode")["available"], true);
    let rig = self::rig(true, &[("CODE_HARNESS_NAME", "codex")]).await;
    let (_, body) = get(rig.front.addr, ROUTE, MEMBER).await;
    let codex = row(&body, "codex");
    assert_eq!(
        (codex["available"].clone(), codex["reason"].clone()),
        (json!(false), json!("cannot_pin"))
    );
    assert!(body["harnesses"]
        .as_array()
        .unwrap()
        .iter()
        .all(|h| h["available"] == false));
}

#[tokio::test]
async fn a_member_and_an_administrator_read_the_same_list() {
    let rig = rig(true, &[]).await;
    let (a, admin) = get(rig.front.addr, ROUTE, ADMIN).await;
    let (m, member) = get(rig.front.addr, ROUTE, MEMBER).await;
    assert_eq!((a, m), (200, 200));
    assert_eq!(admin, member);
}

#[tokio::test]
async fn without_a_cli_runner_nobody_is_signed_in_and_nothing_private_is_in_the_answer() {
    let rig = rig(true, &[]).await;
    let (status, headers, text) = raw_text(rig.front.addr, "GET", ROUTE, ADMIN, "", b"").await;
    assert_eq!(status, 200);
    assert!(
        headers.contains("cache-control: private, no-store"),
        "{headers}"
    );
    let body: Value = serde_json::from_str(&text).unwrap();
    assert!(body["harnesses"]
        .as_array()
        .unwrap()
        .iter()
        .all(|h| h["signedIn"] == false));
    let lower = text.to_lowercase();
    for private in [
        "token",
        "/home",
        "/srv",
        "secret",
        "@",
        concat!("auth", ".json"),
    ] {
        assert!(!lower.contains(private), "{private}: {text}");
    }
}

#[tokio::test]
async fn the_route_reads_and_writes_nothing() {
    let rig = rig(true, &[]).await;
    let before: i64 = rig
        .db
        .query_row("SELECT COUNT(*) FROM audit_events", [], |r| r.get(0))
        .unwrap();
    assert_eq!(get(rig.front.addr, ROUTE, MEMBER).await.0, 200);
    for method in ["POST", "PUT", "DELETE", "PATCH"] {
        // The route is GET only, and the front says so itself: the other methods are pinned to it in
        // routes.toml, so none falls through to the legacy upstream (down in this rig, where it would be a 502).
        for who in [ADMIN, MEMBER] {
            let (status, body) = write(rig.front.addr, method, ROUTE, who, "{}").await;
            assert_eq!(status, 405, "{method}: {body}");
            assert!(body.get("harnesses").is_none(), "{method}: {body}");
        }
        // Signed out is still the gate's answer.
        assert_eq!(
            write(rig.front.addr, method, ROUTE, "", "{}").await.0,
            401,
            "{method}"
        );
    }
    let after: i64 = rig
        .db
        .query_row("SELECT COUNT(*) FROM audit_events", [], |r| r.get(0))
        .unwrap();
    assert_eq!(before, after);
}

#[tokio::test]
async fn a_device_token_reads_the_list() {
    let rig = rig(true, &[]).await;
    let token = "nva_synthetic-code-harnesses-device-1";
    let now = noevia_server::identity::now_ms();
    rig.db
        .execute(
            "INSERT INTO device_grants VALUES('g-code-harnesses',?3,'Synthetic client',?1,?1,?2,'ip','ua')",
            (now, now + 86_400_000, B),
        )
        .unwrap();
    rig.db
        .execute(
            "INSERT INTO device_tokens VALUES(?1,'g-code-harnesses','access',?2,?3,NULL,NULL)",
            (server_auth::js::digest(token), now, now + 3_600_000),
        )
        .unwrap();
    let bearer = format!("Authorization: Bearer {token}\r\n");
    let (status, body) = raw(rig.front.addr, "GET", ROUTE, "", &bearer, b"").await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(row(&body, "opencode")["available"], true);
}

/// A stand-in for the CLI runner's socket: it counts every connection the front makes and then holds
/// it open without ever answering (`hold`), or closes it at once. The capability key sits beside it, as
/// the front reads it before it connects.
struct FakeRunner {
    connections: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    socket: std::path::PathBuf,
}

fn fake_runner(dir: &std::path::Path, hold: bool) -> FakeRunner {
    let socket = dir.join("runner.sock");
    std::fs::write(dir.join("cap.key"), [7u8; 32]).unwrap();
    let listener = tokio::net::UnixListener::bind(&socket).unwrap();
    let connections = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let count = connections.clone();
    tokio::spawn(async move {
        let mut held = Vec::new();
        while let Ok((stream, _)) = listener.accept().await {
            count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            if hold {
                held.push(stream);
            }
        }
    });
    FakeRunner {
        connections,
        socket,
    }
}

async fn rig_with_runner(hold: bool) -> (Rig, FakeRunner) {
    let dir = tempfile::tempdir().unwrap();
    let runner = fake_runner(dir.path(), hold);
    let db = seed(dir.path());
    let env = vec![
        ("NOEVIA_FEATURE_CODE_HARNESS", "true".to_owned()),
        ("NOEVIA_FEATURE_NATIVE_CLIENT_AUTH", "true".to_owned()),
        ("NOEVIA_FEATURE_CLI_SIGN_IN", "1".to_owned()),
        (
            "NOEVIA_CLI_RUNNER_SOCKET",
            runner.socket.display().to_string(),
        ),
        ("TRUST_PROXY", "true".to_owned()),
    ];
    let front = front_env(dir.path(), true, &env).await;
    (
        Rig {
            _dir: dir,
            db,
            front,
        },
        runner,
    )
}

#[tokio::test]
async fn a_device_token_reads_every_row_signed_out_and_the_runner_is_not_asked() {
    let (rig, runner) = rig_with_runner(false).await;
    let seen = || runner.connections.load(std::sync::atomic::Ordering::SeqCst);
    // A person at a browser makes the front ask the runner (so the stand-in is really wired in).
    assert_eq!(get(rig.front.addr, ROUTE, MEMBER).await.0, 200);
    assert!(seen() >= 1, "a session asks the runner");
    let asked = seen();
    let token = "nva_synthetic-code-harnesses-device-2";
    let now = noevia_server::identity::now_ms();
    rig.db
        .execute(
            "INSERT INTO device_grants VALUES('g-code-harnesses-2',?3,'Synthetic client',?1,?1,?2,'ip','ua')",
            (now, now + 86_400_000, B),
        )
        .unwrap();
    rig.db
        .execute(
            "INSERT INTO device_tokens VALUES(?1,'g-code-harnesses-2','access',?2,?3,NULL,NULL)",
            (server_auth::js::digest(token), now, now + 3_600_000),
        )
        .unwrap();
    let bearer = format!("Authorization: Bearer {token}\r\n");
    let (status, body) = raw(rig.front.addr, "GET", ROUTE, "", &bearer, b"").await;
    assert_eq!(status, 200, "{body}");
    let rows = body["harnesses"].as_array().unwrap();
    assert_eq!(rows.len(), 6, "{body}");
    assert!(rows.iter().all(|h| h["signedIn"] == false), "{body}");
    // The rest of the rows are as readable as they are in a browser.
    assert_eq!(row(&body, "opencode")["available"], true);
    assert_eq!(seen(), asked, "a device token never reaches the runner");
}

#[tokio::test]
async fn a_slow_runner_is_not_signed_in_after_the_three_second_wait() {
    let (rig, runner) = rig_with_runner(true).await;
    let started = std::time::Instant::now();
    let (status, body) = get(rig.front.addr, ROUTE, MEMBER).await;
    let took = started.elapsed();
    assert_eq!(status, 200, "{body}");
    assert!(
        runner.connections.load(std::sync::atomic::Ordering::SeqCst) >= 1,
        "the front did ask the runner"
    );
    assert!(
        body["harnesses"]
            .as_array()
            .unwrap()
            .iter()
            .all(|h| h["signedIn"] == false),
        "{body}"
    );
    assert!(
        took >= std::time::Duration::from_millis(2900) && took < std::time::Duration::from_secs(8),
        "waited the listing timeout, not forever: {took:?}"
    );
}
