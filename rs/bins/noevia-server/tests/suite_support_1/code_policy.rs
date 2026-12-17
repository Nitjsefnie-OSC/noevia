//! `GET` and `PUT /api/code/policy` over real HTTP (sbstndalton/noevia#4089): each account's own
//! Always / Ask / Never profile, stored in `tool_policies`, with the rules enforced by the server.
#![allow(clippy::unwrap_used, clippy::indexing_slicing, clippy::panic)]
use super::mcp_support as support;
use serde_json::json;
use support::*;

const ROUTE: &str = "/api/code/policy";

struct Rig {
    _dir: tempfile::TempDir,
    db: server_store::rusqlite::Connection,
    front: Front,
}

async fn rig(code_on: bool) -> Rig {
    rig_with(code_on, false).await
}

/// `native`: device tokens exist only with native-client sign-in, which needs TRUST_PROXY.
async fn rig_with(code_on: bool, native: bool) -> Rig {
    let dir = tempfile::tempdir().unwrap();
    let db = seed(dir.path());
    let flag = if code_on { "true" } else { "false" };
    let mut env = vec![("NOEVIA_FEATURE_CODE_HARNESS", flag.to_owned())];
    if native {
        env.push(("NOEVIA_FEATURE_NATIVE_CLIENT_AUTH", "true".to_owned()));
        env.push(("TRUST_PROXY", "true".to_owned()));
    }
    let front = front_env(dir.path(), true, &env).await;
    Rig {
        _dir: dir,
        db,
        front,
    }
}

fn mode_of(rig: &Rig, user: &str, category: &str) -> Option<String> {
    rig.db
        .query_row(
            "SELECT mode FROM tool_policies WHERE user_id=?1 AND tool=?2",
            (user, format!("code:{category}")),
            |r| r.get::<_, String>(0),
        )
        .ok()
}

#[tokio::test]
async fn signed_out_callers_are_refused() {
    let rig = rig(true).await;
    let (status, _) = get(rig.front.addr, ROUTE, "").await;
    assert_eq!(status, 401);
    let (status, _) = write(rig.front.addr, "PUT", ROUTE, "", r#"{"policy":{}}"#).await;
    assert_eq!(status, 401);
}

#[tokio::test]
async fn the_route_is_not_there_while_code_mode_is_off() {
    let rig = rig(false).await;
    assert_eq!(get(rig.front.addr, ROUTE, ADMIN).await.0, 404);
    let put = write(
        rig.front.addr,
        "PUT",
        ROUTE,
        ADMIN,
        r#"{"policy":{"network":"never"}}"#,
    )
    .await;
    assert_eq!(put.0, 404);
    assert!(mode_of(&rig, A, "network").is_none());
}

#[tokio::test]
async fn without_a_saved_profile_the_harness_keeps_what_it_does_today() {
    let rig = rig(true).await;
    let (status, body) = get(rig.front.addr, ROUTE, MEMBER).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(
        body,
        json!({"policy": {
            "read_workspace": "always", "edit_workspace": "ask", "shell": "ask",
            "network": "ask", "read_outside_workspace": "ask", "mcp_tools": "ask",
            "os_actions": "ask"}})
    );
}

#[tokio::test]
async fn a_profile_is_saved_whole_and_unknown_values_are_ask() {
    let rig = rig(true).await;
    let body = r#"{"policy":{"read_workspace":"ask","network":"never","mcp_tools":"never","read_outside_workspace":"banana","shell":3}}"#;
    let (status, saved) = write(rig.front.addr, "PUT", ROUTE, MEMBER, body).await;
    assert_eq!(status, 200, "{saved}");
    assert_eq!(
        saved["policy"],
        json!({"read_workspace": "ask", "edit_workspace": "ask", "shell": "ask",
            "network": "never", "read_outside_workspace": "ask", "mcp_tools": "never",
            "os_actions": "ask"})
    );
    // What is stored is what was answered, in the per-user tool-policy store.
    assert_eq!(mode_of(&rig, B, "network").as_deref(), Some("block"));
    assert_eq!(mode_of(&rig, B, "mcp_tools").as_deref(), Some("block"));
    for category in ["edit_workspace", "shell", "os_actions", "read_workspace"] {
        assert_eq!(
            mode_of(&rig, B, category).as_deref(),
            Some("ask"),
            "{category}"
        );
    }
    let (_, again) = get(rig.front.addr, ROUTE, MEMBER).await;
    assert_eq!(again, saved);
    let audits: i64 = rig
        .db
        .query_row(
            "SELECT COUNT(*) FROM audit_events WHERE action='code.policy' AND actor_user_id=?1",
            [B],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(audits, 1);
}

#[tokio::test]
async fn only_a_read_category_can_be_saved_as_always() {
    let rig = rig(true).await;
    let ok = r#"{"policy":{"read_workspace":"always","read_outside_workspace":"always"}}"#;
    let (status, saved) = write(rig.front.addr, "PUT", ROUTE, ADMIN, ok).await;
    assert_eq!(status, 200, "{saved}");
    assert_eq!(saved["policy"]["read_outside_workspace"], "always");
    for table in ["tool_policies"] {
        rig.db.execute(&format!("DELETE FROM {table}"), []).unwrap();
    }
    for write_category in [
        "edit_workspace",
        "shell",
        "os_actions",
        "network",
        "mcp_tools",
    ] {
        let body = format!(r#"{{"policy":{{"network":"never","{write_category}":"always"}}}}"#);
        let (status, answer) = write(rig.front.addr, "PUT", ROUTE, MEMBER, &body).await;
        assert_eq!(status, 400, "{write_category}: {answer}");
        assert!(
            answer["error"]
                .as_str()
                .unwrap()
                .contains("cannot be set to Always"),
            "{answer}"
        );
    }
    // Nothing was stored by a refused request, not even the category that was fine.
    let rows: i64 = rig
        .db
        .query_row(
            "SELECT COUNT(*) FROM tool_policies WHERE tool LIKE 'code:%'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(rows, 0);
}

#[tokio::test]
async fn a_profile_belongs_to_one_account() {
    let rig = rig(true).await;
    let put = write(
        rig.front.addr,
        "PUT",
        ROUTE,
        MEMBER,
        r#"{"policy":{"network":"never"},"userId":"aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaaaa"}"#,
    )
    .await;
    assert_eq!(put.0, 200);
    assert_eq!(mode_of(&rig, A, "network"), None);
    let (_, admin) = get(rig.front.addr, ROUTE, ADMIN).await;
    assert_eq!(admin["policy"]["network"], "ask");
    let (_, member) = get(rig.front.addr, ROUTE, MEMBER).await;
    assert_eq!(member["policy"]["network"], "never");
}

#[tokio::test]
async fn a_row_written_around_the_rules_reads_back_inside_them() {
    let rig = rig(true).await;
    for (tool, mode) in [
        ("code:shell", "allow"),
        ("code:network", "allow"),
        ("code:mcp_tools", "allow"),
        ("code:read_outside_workspace", "banana"),
        ("code:nope", "block"),
        ("drive_read_file", "block"),
    ] {
        rig.db
            .execute(
                "INSERT INTO tool_policies VALUES(?1,?2,?3,1)",
                (B, tool, mode),
            )
            .unwrap();
    }
    let (status, body) = get(rig.front.addr, ROUTE, MEMBER).await;
    assert_eq!(status, 200);
    assert_eq!(body["policy"]["shell"], "ask");
    assert_eq!(body["policy"]["network"], "ask");
    assert_eq!(body["policy"]["mcp_tools"], "ask");
    assert_eq!(body["policy"]["read_outside_workspace"], "ask");
    assert_eq!(body["policy"]["read_workspace"], "always");
}

#[tokio::test]
async fn a_body_that_is_not_a_profile_changes_nothing() {
    let rig = rig(true).await;
    for bad in [
        "",
        "[]",
        "{}",
        r#"{"policy":[]}"#,
        r#"{"policy":"never"}"#,
        "nope",
    ] {
        let (status, _) = write(rig.front.addr, "PUT", ROUTE, MEMBER, bad).await;
        assert_eq!(status, 400, "{bad}");
    }
    let (status, _) = write(
        rig.front.addr,
        "PUT",
        ROUTE,
        MEMBER,
        &format!(r#"{{"policy":{{"x":"{}"}}}}"#, "a".repeat(9000)),
    )
    .await;
    assert_eq!(status, 413);
    let rows: i64 = rig
        .db
        .query_row(
            "SELECT COUNT(*) FROM tool_policies WHERE tool LIKE 'code:%'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(rows, 0);
}

fn device_token(rig: &Rig) -> String {
    let token = "nva_synthetic-code-policy-device-0001".to_owned();
    let now = noevia_server::identity::now_ms();
    rig.db
        .execute(
            "INSERT INTO device_grants VALUES('g-code-policy',?3,'Synthetic client',?1,?1,?2,'ip','ua')",
            (now, now + 86_400_000, B),
        )
        .unwrap();
    rig.db
        .execute(
            "INSERT INTO device_tokens VALUES(?1,'g-code-policy','access',?2,?3,NULL,NULL)",
            (server_auth::js::digest(&token), now, now + 3_600_000),
        )
        .unwrap();
    token
}

#[tokio::test]
async fn a_device_token_can_read_the_profile_but_not_change_it() {
    let rig = rig_with(true, true).await;
    let token = device_token(&rig);
    let bearer = format!("Authorization: Bearer {token}\r\n");
    let (status, body) = raw(rig.front.addr, "GET", ROUTE, "", &bearer, b"").await;
    assert_eq!(status, 200, "{body}");
    let body = r#"{"policy":{"network":"never"}}"#;
    let (status, answer) = raw(rig.front.addr, "PUT", ROUTE, "", &bearer, body.as_bytes()).await;
    assert_eq!(status, 403, "{answer}");
    assert!(
        answer["error"].as_str().unwrap().contains("signed in to the app"),
        "{answer}"
    );
    assert_eq!(mode_of(&rig, B, "network"), None, "nothing was stored");
}

#[tokio::test]
async fn a_save_without_the_browser_proof_is_refused() {
    let rig = rig(true).await;
    let body = br#"{"policy":{"network":"never"}}"#;
    // The session cookie alone: no Origin, no CSRF token (a cross-site form post).
    let (status, _) = raw(rig.front.addr, "PUT", ROUTE, MEMBER, "", body).await;
    assert_eq!(status, 403);
    // A wrong CSRF token with the right Origin.
    let wrong = format!(
        "Origin: http://{}\r\nX-CSRF-Token: not-it\r\n",
        rig.front.addr
    );
    let (status, _) = raw(rig.front.addr, "PUT", ROUTE, MEMBER, &wrong, body).await;
    assert_eq!(status, 403);
    // A foreign Origin with the right token.
    let foreign = "Origin: https://evil.example\r\nX-CSRF-Token: csrf\r\n";
    let (status, _) = raw(rig.front.addr, "PUT", ROUTE, MEMBER, foreign, body).await;
    assert_eq!(status, 403);
    assert_eq!(mode_of(&rig, B, "network"), None, "nothing was stored");
}
