//! Agents schedules (L38 PR 6) through the real HTTP front: list, parse, make, edit, pause and delete, the old
//! briefing API that still works beside them, and who may see what. Synthetic QA accounts only; no engine is
//! configured, so a phrase the fixed rules cannot read is refused and no model is ever asked.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]
use super::agents_feed::{allow_a, call, seed_database, start, COOKIE_A, COOKIE_B, ON, QA_A, QA_B};
use serde_json::{json, Value};

const SCHEDULES: &str = "/api/agents/schedules";

async fn json_ok(addr: std::net::SocketAddr, method: &str, path: &str, body: Value) -> Value {
    let (s, v) = call(addr, method, path, COOKIE_A, &body.to_string()).await;
    assert!((200..300).contains(&s), "{method} {path} -> {s}: {v}");
    v
}

#[tokio::test]
async fn a_phrase_is_read_for_confirmation_and_nothing_is_saved() {
    let d = tempfile::tempdir().unwrap();
    seed_database(d.path());
    let (addr, stop) = start(d.path(), &[ON]).await;
    allow_a(addr).await;

    let v = json_ok(
        addr,
        "POST",
        "/api/agents/schedules/parse",
        json!({"text": "brief me every day at 7am", "timezone": "America/New_York"}),
    )
    .await;
    let p = &v["parsed"];
    assert_eq!(v["ok"], true);
    assert_eq!(
        (p["kind"].as_str(), p["rule"].as_str()),
        (Some("brief"), Some("0 7 * * *"))
    );
    assert_eq!(
        p["timezone"], "America/New_York",
        "the zone it was asked in is the zone it is read in"
    );
    assert_eq!(p["description"], "Every day at 07:00");
    assert_eq!(p["needsConfirmation"], true);
    assert_eq!(p["method"], "rules");
    // The next run is worded in that zone, 07:00 whatever the season.
    assert!(p["nextRun"].as_str().unwrap().contains("07:00 E"), "{p}");
    assert!(
        p["nextRunLocal"].as_str().unwrap().contains("T07:00:00-0"),
        "{p}"
    );
    assert!(p["nextRunAt"].as_i64().unwrap() > noevia_server::identity::now_ms());
    assert!(p["confirmation"]
        .as_str()
        .unwrap()
        .starts_with("Every day at 07:00 (America/New_York): your daily brief."));

    let list = json_ok(addr, "GET", SCHEDULES, json!({})).await;
    assert_eq!(
        list["schedules"],
        json!([]),
        "reading a phrase saves nothing"
    );
    let _ = stop.send(());
}

#[tokio::test]
async fn an_ambiguous_phrase_is_refused_with_what_would_settle_it() {
    let d = tempfile::tempdir().unwrap();
    seed_database(d.path());
    let (addr, stop) = start(d.path(), &[ON]).await;
    allow_a(addr).await;

    for (text, code) in [
        ("every day at 6", "ambiguous"),
        ("every morning", "ambiguous"),
        ("on Friday at 5pm", "ambiguous"),
        ("tomorrow at 9", "unsupported"),
        ("every 5 minutes", "too_frequent"),
        ("hello there", "unparsed"),
    ] {
        let (s, v) = call(
            addr,
            "POST",
            "/api/agents/schedules/parse",
            COOKIE_A,
            &json!({"text": text, "timezone": "UTC"}).to_string(),
        )
        .await;
        assert_eq!(s, 422, "{text}: {v}");
        assert_eq!(v["code"], code, "{text}: {v}");
        assert!(
            v["error"].as_str().is_some_and(|e| !e.is_empty()),
            "{text}: {v}"
        );
    }
    let (_, v) = call(
        addr,
        "POST",
        "/api/agents/schedules/parse",
        COOKIE_A,
        r#"{"text":"every day at 6","timezone":"UTC"}"#,
    )
    .await;
    assert_eq!(v["suggestions"], json!(["at 6am", "at 6pm"]));
    // A phrase with no zone, or a zone nobody has, is not read.
    for body in [
        r#"{"text":"every day at 8am"}"#,
        r#"{"text":"every day at 8am","timezone":"Mars/Olympus"}"#,
        r#"{"timezone":"UTC"}"#,
        r#"{"text":"x","timezone":"UTC","extra":1}"#,
    ] {
        let (s, v) = call(addr, "POST", "/api/agents/schedules/parse", COOKIE_A, body).await;
        assert_eq!(s, 400, "{body}: {v}");
    }
    // useModel is a strict boolean; with or without it (and no model loaded) an unreadable phrase is simply refused.
    for body in [
        r#"{"text":"hello there","timezone":"UTC","useModel":true}"#,
        r#"{"text":"hello there","timezone":"UTC"}"#,
    ] {
        let (s, v) = call(addr, "POST", "/api/agents/schedules/parse", COOKIE_A, body).await;
        assert_eq!(
            (s, v["code"].as_str()),
            (422, Some("unparsed")),
            "{body}: {v}"
        );
    }
    let (s, v) = call(
        addr,
        "POST",
        "/api/agents/schedules/parse",
        COOKIE_A,
        r#"{"text":"hello there","timezone":"UTC","useModel":"yes"}"#,
    )
    .await;
    assert_eq!((s, v["code"].as_str()), (400, Some("bad_body")), "{v}");
    let _ = stop.send(());
}

#[tokio::test]
async fn a_confirmed_phrase_becomes_a_schedule_shown_in_local_time() {
    let d = tempfile::tempdir().unwrap();
    seed_database(d.path());
    let (addr, stop) = start(d.path(), &[ON]).await;
    allow_a(addr).await;

    // Without `confirm` the answer is the reading, and nothing is saved.
    let v = json_ok(
        addr,
        "POST",
        SCHEDULES,
        json!({"text": "remind me to water the plants every weekday at 8", "timezone": "Europe/London"}),
    )
    .await;
    assert_eq!(
        (v["created"].clone(), v["needsConfirmation"].clone()),
        (json!(false), json!(true))
    );
    assert_eq!(v["parsed"]["rule"], "0 8 * * 1-5");
    assert_eq!(
        json_ok(addr, "GET", SCHEDULES, json!({})).await["schedules"],
        json!([])
    );

    // With it, it is saved: 08:00 in the zone it was made in.
    let (s, v) = call(
        addr,
        "POST",
        SCHEDULES,
        COOKIE_A,
        &json!({"text": "remind me to water the plants every weekday at 8", "timezone": "Europe/London", "confirm": true}).to_string(),
    )
    .await;
    assert_eq!(s, 201, "{v}");
    let sched = &v["schedule"];
    assert_eq!(v["created"], true);
    assert_eq!(sched["kind"], "task");
    assert_eq!(sched["prompt"], "remind me to water the plants");
    assert_eq!(
        (sched["rule"].as_str(), sched["timezone"].as_str()),
        (Some("0 8 * * 1-5"), Some("Europe/London"))
    );
    assert_eq!(sched["description"], "Every weekday at 08:00");
    assert_eq!(sched["origin"], "phrase");
    assert!(
        sched["nextRun"].as_str().unwrap().contains("08:00 "),
        "{sched}"
    );
    assert_eq!(sched["enabled"], true);

    let list = json_ok(addr, "GET", SCHEDULES, json!({})).await;
    assert_eq!(list["schedules"].as_array().unwrap().len(), 1);
    assert_eq!(list["schedules"][0]["id"], sched["id"]);
    let _ = stop.send(());
}

#[tokio::test]
async fn schedules_are_made_edited_paused_resumed_and_deleted_and_belong_to_their_owner() {
    let d = tempfile::tempdir().unwrap();
    seed_database(d.path());
    let (addr, stop) = start(d.path(), &[ON]).await;
    allow_a(addr).await;

    let (s, made) = call(
        addr,
        "POST",
        SCHEDULES,
        COOKIE_A,
        &json!({"rule": "30 9 * * 1", "timezone": "Australia/Sydney", "prompt": "Weekly review", "title": "Review"}).to_string(),
    )
    .await;
    assert_eq!(s, 201, "{made}");
    let id = made["schedule"]["id"].as_str().unwrap().to_owned();
    assert_eq!(made["schedule"]["description"], "Every Monday at 09:30");
    assert_eq!(made["schedule"]["origin"], "api");
    let path = format!("{SCHEDULES}/{id}");

    // Edit.
    let v = json_ok(
        addr,
        "PUT",
        &path,
        json!({"rule": "0 18 * * 5", "timezone": "Pacific/Auckland", "title": "Friday wrap"}),
    )
    .await;
    assert_eq!(v["schedule"]["description"], "Every Friday at 18:00");
    assert_eq!(v["schedule"]["timezone"], "Pacific/Auckland");
    assert_eq!(v["schedule"]["title"], "Friday wrap");

    // Pause: no next run. Resume: one again.
    let v = json_ok(addr, "POST", &format!("{path}/pause"), json!({})).await;
    assert_eq!(
        (
            v["schedule"]["enabled"].clone(),
            v["schedule"]["nextRun"].clone()
        ),
        (json!(false), Value::Null)
    );
    let v = json_ok(addr, "POST", &format!("{path}/resume"), json!({})).await;
    assert_eq!(v["schedule"]["enabled"], true);
    assert!(v["schedule"]["nextRun"]
        .as_str()
        .unwrap()
        .contains("18:00 "));

    // Another person sees none of it and can change none of it.
    let (s, _) = call(addr, "GET", SCHEDULES, COOKIE_B, "").await;
    assert_eq!(
        s, 403,
        "a person the administrator has not allowed gets nothing"
    );
    for (m, p) in [
        ("PUT", path.clone()),
        ("DELETE", path.clone()),
        ("POST", format!("{path}/pause")),
    ] {
        let (s, _) = call(addr, m, &p, COOKIE_B, "{}").await;
        assert_eq!(s, 403, "{m} {p}");
    }

    // Delete.
    json_ok(addr, "DELETE", &path, json!({})).await;
    let (s, _) = call(addr, "DELETE", &path, COOKIE_A, "").await;
    assert_eq!(s, 404);
    assert_eq!(
        json_ok(addr, "GET", SCHEDULES, json!({})).await["schedules"],
        json!([])
    );
    let _ = stop.send(());
}

#[tokio::test]
async fn a_bad_schedule_is_refused_with_a_code_and_nothing_is_saved() {
    let d = tempfile::tempdir().unwrap();
    seed_database(d.path());
    let (addr, stop) = start(d.path(), &[ON]).await;
    allow_a(addr).await;

    for (body, code) in [
        (json!({"rule": "0 8 * * *", "prompt": "x"}), "bad_timezone"),
        (
            json!({"rule": "0 8 * * *", "prompt": "x", "timezone": "Mars/Olympus"}),
            "bad_timezone",
        ),
        (
            json!({"rule": "nope", "prompt": "x", "timezone": "UTC"}),
            "bad_rule",
        ),
        (
            json!({"rule": "* * * * *", "prompt": "x", "timezone": "UTC"}),
            "bad_rule",
        ),
        (
            json!({"rule": "0 8 * * *", "timezone": "UTC"}),
            "bad_prompt",
        ),
        (
            json!({"rule": "0 8 * * *", "prompt": "  ", "timezone": "UTC"}),
            "bad_prompt",
        ),
        (
            json!({"rule": "0 8 * * *", "prompt": "x", "timezone": "UTC", "kind": "robot"}),
            "bad_kind",
        ),
        (
            json!({"rule": "0 8 * * *", "prompt": "x", "timezone": "UTC", "extra": 1}),
            "bad_field",
        ),
        (json!({"prompt": "x", "timezone": "UTC"}), "bad_body"),
        (
            json!({"rule": "0 8 * * *", "text": "every day at 8", "prompt": "x", "timezone": "UTC"}),
            "bad_body",
        ),
        (
            json!({"rule": "0 8 * * *", "prompt": "x", "timezone": "UTC", "enabled": "yes"}),
            "bad_body",
        ),
    ] {
        let (s, v) = call(addr, "POST", SCHEDULES, COOKIE_A, &body.to_string()).await;
        assert_eq!(s, 400, "{body}: {v}");
        assert_eq!(v["code"], code, "{body}: {v}");
    }
    // An ambiguous phrase sent to create is refused, never guessed.
    let (s, v) = call(
        addr,
        "POST",
        SCHEDULES,
        COOKIE_A,
        r#"{"text":"every day at 6","timezone":"UTC","confirm":true}"#,
    )
    .await;
    assert_eq!((s, v["code"].as_str()), (422, Some("ambiguous")));
    assert_eq!(
        json_ok(addr, "GET", SCHEDULES, json!({})).await["schedules"],
        json!([])
    );
    // Editing: the same checks, and a schedule that is not there.
    let (s, made) = call(
        addr,
        "POST",
        SCHEDULES,
        COOKIE_A,
        r#"{"rule":"0 8 * * *","prompt":"x","timezone":"UTC"}"#,
    )
    .await;
    assert_eq!(s, 201);
    let path = format!("{SCHEDULES}/{}", made["schedule"]["id"].as_str().unwrap());
    for (body, code) in [
        (json!({"rule": "bad"}), "bad_rule"),
        (json!({"timezone": "Mars/Olympus"}), "bad_timezone"),
        (json!({"prompt": ""}), "bad_prompt"),
    ] {
        let (s, v) = call(addr, "PUT", &path, COOKIE_A, &body.to_string()).await;
        assert_eq!((s, v["code"].as_str()), (400, Some(code)), "{body}: {v}");
    }
    let (s, _) = call(
        addr,
        "PUT",
        &format!("{SCHEDULES}/doesnotexist"),
        COOKIE_A,
        r#"{"enabled":false}"#,
    )
    .await;
    assert_eq!(s, 404);
    let (s, _) = call(
        addr,
        "PUT",
        &format!("{SCHEDULES}/..%2f..%2fx"),
        COOKIE_A,
        r#"{"enabled":false}"#,
    )
    .await;
    assert!(s == 404 || s == 400, "{s}");
    let _ = stop.send(());
}

/// A saved briefing row from before this change is in the list, at the same local time, with its note; the old
/// endpoints still read and edit it, and what they save shows in the list.
#[tokio::test]
async fn the_old_briefing_schedule_is_in_the_list_and_the_old_api_still_works() {
    let d = tempfile::tempdir().unwrap();
    seed_database(d.path());
    // What the old form left behind: it said UTC and saved the browser's zone.
    std::fs::write(
        d.path().join("agents-briefing-schedules.json"),
        json!({QA_A: {"enabled": true, "hour": 8, "minute": 0, "days": [1,2,3,4,5], "timezone": "America/New_York"}}).to_string(),
    )
    .unwrap();
    let (addr, stop) = start(d.path(), &[ON]).await;
    allow_a(addr).await;

    let list = json_ok(addr, "GET", SCHEDULES, json!({})).await;
    let brief = &list["schedules"][0];
    assert_eq!(brief["id"], "brief");
    assert_eq!(brief["kind"], "brief");
    assert_eq!(brief["description"], "Every weekday at 08:00");
    assert_eq!(
        brief["timezone"], "America/New_York",
        "it keeps running where it ran"
    );
    assert_eq!(brief["origin"], "migrated_briefing");
    assert!(brief["note"].as_str().unwrap().contains("UTC"));
    assert!(brief["nextRun"].as_str().unwrap().contains("08:00 E"));

    // The old GET shows the same row, and says it is saved.
    let old = json_ok(addr, "GET", "/api/agents/briefing/schedule", json!({})).await;
    assert_eq!(old["saved"], true);
    assert_eq!(
        old["schedule"],
        json!({"enabled": true, "hour": 8, "minute": 0, "days": [1,2,3,4,5], "timezone": "America/New_York"})
    );
    // The old PUT edits it; the list shows the edit.
    let put = json_ok(
        addr,
        "PUT",
        "/api/agents/briefing/schedule",
        json!({"hour": 7, "minute": 30, "timezone": "Europe/Paris", "timezoneExplicit": true}),
    )
    .await;
    assert_eq!(put["schedule"]["hour"], 7);
    let list = json_ok(addr, "GET", SCHEDULES, json!({})).await;
    assert_eq!(
        list["schedules"].as_array().unwrap().len(),
        1,
        "it edited the brief, it did not add one"
    );
    assert_eq!(list["schedules"][0]["rule"], "30 7 * * 1-5");
    assert_eq!(list["schedules"][0]["timezone"], "Europe/Paris");
    assert_eq!(
        list["schedules"][0]["note"],
        Value::Null,
        "an edit clears the note"
    );
    // And a bad old PUT is still refused as before.
    let (s, v) = call(
        addr,
        "PUT",
        "/api/agents/briefing/schedule",
        COOKIE_A,
        r#"{"hour":24}"#,
    )
    .await;
    assert_eq!((s, v["code"].as_str()), (400, Some("bad_body")));
    let _ = stop.send(());
}

#[tokio::test]
async fn the_old_get_says_when_nothing_is_saved_and_the_old_put_makes_the_brief() {
    let d = tempfile::tempdir().unwrap();
    seed_database(d.path());
    let (addr, stop) = start(d.path(), &[ON]).await;
    allow_a(addr).await;

    let old = json_ok(addr, "GET", "/api/agents/briefing/schedule", json!({})).await;
    assert_eq!(
        old["saved"], false,
        "the defaults it shows are not a saved schedule"
    );
    assert_eq!(
        json_ok(addr, "GET", SCHEDULES, json!({})).await["schedules"],
        json!([])
    );
    json_ok(
        addr,
        "PUT",
        "/api/agents/briefing/schedule",
        json!({"timezone": "Asia/Tokyo", "timezoneExplicit": true}),
    )
    .await;
    let list = json_ok(addr, "GET", SCHEDULES, json!({})).await;
    assert_eq!(list["schedules"][0]["id"], "brief");
    assert_eq!(list["schedules"][0]["timezone"], "Asia/Tokyo");
    assert_eq!(
        json_ok(addr, "GET", "/api/agents/briefing/schedule", json!({})).await["saved"],
        true
    );
    // The brief is one per person.
    let (s, v) = call(
        addr,
        "POST",
        SCHEDULES,
        COOKIE_A,
        r#"{"rule":"0 7 * * *","kind":"brief","timezone":"UTC"}"#,
    )
    .await;
    assert_eq!((s, v["code"].as_str()), (409, Some("brief_exists")));
    let _ = stop.send(());
}

#[tokio::test]
async fn schedules_need_an_allowed_account_the_csrf_token_and_a_session() {
    let d = tempfile::tempdir().unwrap();
    seed_database(d.path());
    let (addr, stop) = start(d.path(), &[ON]).await;
    allow_a(addr).await;
    // Signed out.
    let (s, _) = super::agents_feed::send(addr, "GET", SCHEDULES, "", "", true).await;
    assert_eq!(s, 401);
    // Not allowed (B): refused as the briefing schedule is.
    for (m, p) in [
        ("GET", SCHEDULES.to_owned()),
        ("POST", SCHEDULES.to_owned()),
        ("POST", format!("{SCHEDULES}/parse")),
    ] {
        let (s, _) = call(
            addr,
            m,
            &p,
            COOKIE_B,
            r#"{"text":"every day at 8am","timezone":"UTC"}"#,
        )
        .await;
        assert_eq!(s, 403, "{m} {p}");
    }
    // A write without the CSRF token.
    let (s, _) = super::agents_feed::send(
        addr,
        "POST",
        SCHEDULES,
        COOKIE_A,
        r#"{"rule":"0 8 * * *","prompt":"x","timezone":"UTC"}"#,
        false,
    )
    .await;
    assert_eq!(s, 403);
    assert_eq!(
        json_ok(addr, "GET", SCHEDULES, json!({})).await["schedules"],
        json!([])
    );
    let _ = stop.send(());
}

// ── the agent tool's private route (/v1/agent-schedules) ────────────────────────────────────────────────

mod tool {
    use super::*;
    use axum::body::Body;
    use axum::http::Request;
    use axum::Router;
    use http_body_util::BodyExt;
    use noevia_server::project_store::{self, Store, TOKEN_HEADER};
    use noevia_server::{config::Config, App};
    use std::collections::HashMap;
    use tower::ServiceExt;

    pub const TOKEN: &str = "synthetic-agent-schedule-store-secret-00";
    const START: &str = "0123456789abcdef0123456789abcdef";

    /// The store listener's routes over the same data directory the HTTP front runs on.
    pub fn router(dir: &std::path::Path) -> Router {
        let env: HashMap<&str, String> = HashMap::from([
            ("NOEVIA_LEGACY_UPSTREAM", "http://127.0.0.1:9".into()),
            ("UI_DATA_DIR", dir.display().to_string()),
            ("MODEL_MANAGER_BASE_URL", "http://127.0.0.1:9".into()),
            ("NOEVIA_PROJECT_STORE_TOKEN", TOKEN.into()),
            ("NOEVIA_START_ID", START.into()),
            (ON.0, ON.1.into()),
        ]);
        let app = App::new(Config::from_lookup(|k| env.get(k).cloned()).unwrap());
        let store = Store {
            data_dir: dir.to_path_buf(),
            token: TOKEN.into(),
            switch: server_store::RustProjects::owned(),
            start_id: START.into(),
        };
        project_store::router_with_app(store, None, Some(app))
    }

    pub async fn ask(r: &Router, token: Option<&str>, body: Value) -> (u16, Value) {
        let mut req = Request::builder().method("POST").uri("/v1/agent-schedules");
        if let Some(t) = token {
            req = req.header(TOKEN_HEADER, t);
        }
        let res = r
            .clone()
            .oneshot(req.body(Body::from(body.to_string())).unwrap())
            .await
            .unwrap();
        let status = res.status().as_u16();
        let bytes = res.into_body().collect().await.unwrap().to_bytes();
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }

    pub async fn tool(r: &Router, body: Value) -> Value {
        let (s, v) = ask(r, Some(TOKEN), body).await;
        assert_eq!(s, 200, "{v}");
        v
    }
}

#[tokio::test]
async fn the_agent_tool_previews_without_saving_then_creates_after_approval() {
    let d = tempfile::tempdir().unwrap();
    seed_database(d.path());
    let (addr, stop) = start(d.path(), &[ON]).await;
    allow_a(addr).await;
    let r = tool::router(d.path());

    let p = tool::tool(&r, json!({"user": QA_A, "op": "preview", "when": "every weekday at 8", "task": "water the plants", "timeZone": "America/New_York"})).await;
    assert_eq!(p["ok"], true, "{p}");
    assert_eq!(p["created"], false);
    assert_eq!(p["parsed"]["rule"], "0 8 * * 1-5");
    assert_eq!(p["parsed"]["task"], "water the plants");
    assert!(
        p["parsed"]["nextRun"].as_str().unwrap().contains("08:00 E"),
        "{p}"
    );
    let list = json_ok(addr, "GET", SCHEDULES, json!({})).await;
    assert_eq!(list["schedules"], json!([]), "a preview saves nothing");

    let c = tool::tool(&r, json!({"user": QA_A, "op": "create", "when": "every weekday at 8", "task": "water the plants", "timeZone": "America/New_York"})).await;
    assert_eq!(c["ok"], true, "{c}");
    assert_eq!(c["created"], true);
    let s = &c["schedule"];
    assert_eq!(
        (
            s["rule"].as_str(),
            s["timezone"].as_str(),
            s["origin"].as_str()
        ),
        (Some("0 8 * * 1-5"), Some("America/New_York"), Some("agent"))
    );
    assert_eq!(s["prompt"], "water the plants");
    let list = json_ok(addr, "GET", SCHEDULES, json!({})).await;
    assert_eq!(list["schedules"].as_array().unwrap().len(), 1, "{list}");
    assert_eq!(
        list["schedules"][0]["id"], s["id"],
        "it shows on the Agents page's list"
    );
    let _ = stop.send(());
}

#[tokio::test]
async fn the_agent_tool_never_guesses_a_phrase_a_zone_or_a_task() {
    let d = tempfile::tempdir().unwrap();
    seed_database(d.path());
    let (addr, stop) = start(d.path(), &[ON]).await;
    allow_a(addr).await;
    let r = tool::router(d.path());

    let v = tool::tool(&r, json!({"user": QA_A, "op": "create", "when": "every day at 6", "task": "stretch", "timeZone": "UTC"})).await;
    assert_eq!(
        (v["ok"].clone(), v["code"].as_str()),
        (json!(false), Some("ambiguous")),
        "{v}"
    );
    assert!(
        v["suggestions"]
            .as_array()
            .unwrap()
            .iter()
            .any(|s| s == "at 6am"),
        "{v}"
    );
    // No zone given and none known yet: asked, not assumed.
    let v = tool::tool(
        &r,
        json!({"user": QA_A, "op": "create", "when": "every day at 7am", "task": "stretch"}),
    )
    .await;
    assert_eq!(
        (v["ok"].clone(), v["code"].as_str()),
        (json!(false), Some("timezone_required")),
        "{v}"
    );
    // A bad zone is refused with the API's own reason.
    let v = tool::tool(&r, json!({"user": QA_A, "op": "create", "when": "every day at 7am", "task": "stretch", "timeZone": "Mars/Base"})).await;
    assert_eq!(
        (v["ok"].clone(), v["code"].as_str()),
        (json!(false), Some("bad_timezone")),
        "{v}"
    );
    // A task schedule needs its task.
    let v = tool::tool(
        &r,
        json!({"user": QA_A, "op": "create", "when": "every weekday at 8", "timeZone": "UTC"}),
    )
    .await;
    assert_eq!(
        (v["ok"].clone(), v["code"].as_str()),
        (json!(false), Some("task_required")),
        "{v}"
    );
    let list = json_ok(addr, "GET", SCHEDULES, json!({})).await;
    assert_eq!(list["schedules"], json!([]), "none of those saved anything");

    // Even with schedules already saved (here a brief in UTC, as a migrated one can be), a missing zone is asked
    // for, never borrowed from them: that is how a task landed hours off.
    tool::tool(&r, json!({"user": QA_A, "op": "create", "when": "brief me every day at 7am", "timeZone": "UTC"})).await;
    tool::tool(&r, json!({"user": QA_A, "op": "create", "when": "every Monday 9:30", "task": "plan the week", "timeZone": "Europe/London"})).await;
    for op in ["create", "preview"] {
        let v = tool::tool(
            &r,
            json!({"user": QA_A, "op": op, "when": "every Friday at 5pm", "task": "wrap up"}),
        )
        .await;
        assert_eq!(
            (v["ok"].clone(), v["code"].as_str()),
            (json!(false), Some("timezone_required")),
            "{op}: {v}"
        );
    }
    let list = json_ok(addr, "GET", SCHEDULES, json!({})).await;
    assert_eq!(
        list["schedules"].as_array().unwrap().len(),
        2,
        "the refused ones saved nothing: {list}"
    );
    let _ = stop.send(());
}

#[tokio::test]
async fn the_agent_tool_sets_the_daily_brief_instead_of_adding_a_second_one() {
    let d = tempfile::tempdir().unwrap();
    seed_database(d.path());
    let (addr, stop) = start(d.path(), &[ON]).await;
    allow_a(addr).await;
    let r = tool::router(d.path());

    let a = tool::tool(&r, json!({"user": QA_A, "op": "create", "when": "brief me every day at 7am", "timeZone": "America/New_York"})).await;
    assert_eq!(
        (
            a["schedule"]["kind"].as_str(),
            a["schedule"]["rule"].as_str()
        ),
        (Some("brief"), Some("0 7 * * *")),
        "{a}"
    );
    let b = tool::tool(&r, json!({"user": QA_A, "op": "create", "when": "brief me every weekday at 6:30am", "timeZone": "America/New_York"})).await;
    assert_eq!(b["schedule"]["rule"], "30 6 * * 1-5", "{b}");
    assert_eq!(
        b["schedule"]["id"], a["schedule"]["id"],
        "the same brief, moved"
    );
    let list = json_ok(addr, "GET", SCHEDULES, json!({})).await;
    assert_eq!(list["schedules"].as_array().unwrap().len(), 1, "{list}");
    // The old briefing API sees the change too.
    let old = json_ok(addr, "GET", "/api/agents/briefing/schedule", json!({})).await;
    assert_eq!(
        (
            old["schedule"]["hour"].clone(),
            old["schedule"]["minute"].clone()
        ),
        (json!(6), json!(30)),
        "{old}"
    );
    let _ = stop.send(());
}

#[tokio::test]
async fn the_agent_tool_route_checks_the_store_token_and_the_agents_allow_list() {
    let d = tempfile::tempdir().unwrap();
    seed_database(d.path());
    let (addr, stop) = start(d.path(), &[ON]).await;
    allow_a(addr).await;
    let r = tool::router(d.path());
    let body =
        json!({"user": QA_A, "op": "preview", "when": "every day at 7am", "timeZone": "UTC"});

    assert_eq!(tool::ask(&r, None, body.clone()).await.0, 401, "no token");
    assert_eq!(
        tool::ask(
            &r,
            Some("not-the-token-not-the-token-not-the-token"),
            body.clone()
        )
        .await
        .0,
        401,
        "wrong token"
    );
    // QA_B is not on the administrator's allow list: the tool saves nothing for them.
    let v = tool::tool(&r, json!({"user": QA_B, "op": "create", "when": "every day at 7am", "task": "x", "timeZone": "UTC"})).await;
    assert_eq!(
        (v["ok"].clone(), v["code"].as_str()),
        (json!(false), Some("not_allowed")),
        "{v}"
    );
    // A bad body is a 400, an unknown op too.
    assert_eq!(
        tool::ask(&r, Some(tool::TOKEN), json!({"op": "preview"}))
            .await
            .0,
        400
    );
    assert_eq!(
        tool::ask(
            &r,
            Some(tool::TOKEN),
            json!({"user": QA_A, "op": "delete", "when": "every day at 7am", "timeZone": "UTC"})
        )
        .await
        .0,
        400
    );
    let list = json_ok(addr, "GET", SCHEDULES, json!({})).await;
    assert_eq!(list["schedules"], json!([]));
    let _ = stop.send(());
}

/// The live bug (audit B-V): the stored brief is 08:00 in UTC; the old card swaps in the browser's zone on load while
/// still saying "Hour (UTC)", so any save, even an unchanged one, used to move the brief by the browser's offset.
#[tokio::test]
async fn a_stored_utc_brief_stays_utc_whatever_zone_the_old_form_sends() {
    let d = tempfile::tempdir().unwrap();
    seed_database(d.path());
    std::fs::write(
        d.path().join("agents-briefing-schedules.json"),
        json!({QA_A: {"enabled": true, "hour": 8, "minute": 0, "days": [0,1,2,3,4,5,6], "timezone": "UTC"}}).to_string(),
    )
    .unwrap();
    let (addr, stop) = start(d.path(), &[ON]).await;
    allow_a(addr).await;

    // Migrated exactly as stored.
    let list = json_ok(addr, "GET", SCHEDULES, json!({})).await;
    let b = &list["schedules"][0];
    assert_eq!(
        (b["rule"].as_str(), b["timezone"].as_str()),
        (Some("0 8 * * *"), Some("UTC")),
        "{b}"
    );
    assert!(b["nextRun"].as_str().unwrap().contains("08:00 UTC"), "{b}");

    // The old card's unchanged save: same hour and minute, the browser's zone, no explicit flag.
    let put = json_ok(
        addr,
        "PUT",
        "/api/agents/briefing/schedule",
        json!({"enabled": true, "hour": 8, "minute": 0, "days": [0,1,2,3,4,5,6], "timezone": "America/New_York"}),
    )
    .await;
    assert_eq!(put["schedule"]["timezone"], "UTC", "{put}");
    let list = json_ok(addr, "GET", SCHEDULES, json!({})).await;
    let b = &list["schedules"][0];
    assert_eq!(
        (b["rule"].as_str(), b["timezone"].as_str()),
        (Some("0 8 * * *"), Some("UTC")),
        "{b}"
    );
    assert!(
        b["nextRun"].as_str().unwrap().contains("08:00 UTC"),
        "08:00 UTC is still 08:00 UTC, not 13:00: {b}"
    );
    // And an hour change from that form is an hour in UTC, as its label says.
    let put = json_ok(
        addr,
        "PUT",
        "/api/agents/briefing/schedule",
        json!({"hour": 9, "timezone": "America/New_York"}),
    )
    .await;
    assert_eq!(
        (
            put["schedule"]["hour"].clone(),
            put["schedule"]["timezone"].clone()
        ),
        (json!(9), json!("UTC")),
        "{put}"
    );

    // The new API leaves the zone alone unless the edit names one.
    let v = json_ok(
        addr,
        "PUT",
        "/api/agents/schedules/brief",
        json!({"rule": "0 7 * * *"}),
    )
    .await;
    assert_eq!(v["schedule"]["timezone"], "UTC", "{v}");

    // A person who means to change it says so.
    let put = json_ok(
        addr,
        "PUT",
        "/api/agents/briefing/schedule",
        json!({"timezone": "America/New_York", "timezoneExplicit": true}),
    )
    .await;
    assert_eq!(put["schedule"]["timezone"], "America/New_York");
    let (s, v) = call(
        addr,
        "PUT",
        "/api/agents/briefing/schedule",
        COOKIE_A,
        r#"{"timezoneExplicit":"yes"}"#,
    )
    .await;
    assert_eq!((s, v["code"].as_str()), (400, Some("bad_body")));
    let _ = stop.send(());
}

/// A brief saved for the first time through the old form (no stored zone to keep) is saved in UTC, the zone its
/// label names, not in whatever zone the browser sent.
#[tokio::test]
async fn a_first_save_through_the_old_form_is_in_the_zone_its_label_says() {
    let d = tempfile::tempdir().unwrap();
    seed_database(d.path());
    let (addr, stop) = start(d.path(), &[ON]).await;
    allow_a(addr).await;
    let put = json_ok(
        addr,
        "PUT",
        "/api/agents/briefing/schedule",
        json!({"hour": 8, "minute": 0, "timezone": "America/New_York"}),
    )
    .await;
    assert_eq!(put["schedule"]["timezone"], "UTC", "{put}");
    let _ = stop.send(());
}

/// `/parse`, unconfirmed create, and the internal preview route all strip RLO, ZWSP and Unicode tag
/// characters from `parsed.task` and `parsed.confirmation`, and an all-tag task is rejected with `bad_prompt`.
#[tokio::test]
async fn schedule_parse_preview_and_create_strip_hidden_and_tag_characters() {
    let d = tempfile::tempdir().unwrap();
    seed_database(d.path());
    let (addr, stop) = start(d.path(), &[ON]).await;
    allow_a(addr).await;

    let tag_ignore = "\u{E0049}\u{E0047}\u{E004E}\u{E004F}\u{E0052}\u{E0045}";
    let dirty_task = format!("pay \u{202E}gnp.exe\u{202C}\u{200B}{tag_ignore}");

    // 1. /api/agents/schedules/parse strips hidden chars from phrase task and confirmation.
    let parsed = json_ok(
        addr,
        "POST",
        "/api/agents/schedules/parse",
        json!({"text": format!("every day at 8am {dirty_task}"), "timezone": "UTC"}),
    )
    .await;
    assert_eq!(parsed["parsed"]["task"], "pay gnp.exe", "{parsed}");
    let parse_confirm = parsed["parsed"]["confirmation"].as_str().unwrap();
    for bad in ['\u{202E}', '\u{200B}', '\u{E0049}'] {
        assert!(
            !parse_confirm.contains(bad),
            "parse confirmation leaked {bad:?}: {parse_confirm}"
        );
    }

    // 2. Unconfirmed POST /api/agents/schedules (confirm: false) strips explicit prompt too.
    let unconfirmed = json_ok(
        addr,
        "POST",
        "/api/agents/schedules",
        json!({"text": "every day at 8am", "prompt": dirty_task, "timezone": "UTC", "confirm": false}),
    )
    .await;
    assert_eq!(
        unconfirmed["parsed"]["task"], "pay gnp.exe",
        "{unconfirmed}"
    );
    assert!(!unconfirmed["parsed"]["confirmation"]
        .as_str()
        .unwrap()
        .contains('\u{202E}'));

    // 3. Confirmed create with an all-tag prompt returns 400 bad_prompt.
    let (status, err) = call(
        addr,
        "POST",
        "/api/agents/schedules",
        COOKIE_A,
        &json!({"rule": "0 8 * * *", "prompt": tag_ignore, "timezone": "UTC"}).to_string(),
    )
    .await;
    assert_eq!(
        (status, err["code"].as_str()),
        (400, Some("bad_prompt")),
        "{err}"
    );

    let _ = stop.send(());
}

#[tokio::test]
async fn schedule_frequency_gap_and_daily_cap_are_enforced_over_http_3972() {
    let d = tempfile::tempdir().unwrap();
    seed_database(d.path());
    let (addr, stop) = start(d.path(), &[ON]).await;
    allow_a(addr).await;

    // Parse refuses burst and midnight-wrap burst rules with 422 and suggestions.
    for text in ["0-23 8 * * *", "15,45 0,23 * * *", "0,30 8 * * *"] {
        let (s, v) = call(
            addr,
            "POST",
            "/api/agents/schedules/parse",
            COOKIE_A,
            &json!({"text": text, "timezone": "UTC"}).to_string(),
        )
        .await;
        assert_eq!(
            (s, v["code"].as_str()),
            (422, Some("too_frequent")),
            "{text}: {v}"
        );
        assert!(
            v["suggestions"].as_array().is_some_and(|a| !a.is_empty()),
            "{text}: {v}"
        );
    }

    // Create refuses burst rules with 400 bad_rule.
    for rule in ["0-23 8 * * *", "0,30 8 * * *", "15,45 0,23 * * *"] {
        let (s, v) = call(
            addr,
            "POST",
            SCHEDULES,
            COOKIE_A,
            &json!({"rule": rule, "prompt": "x", "timezone": "UTC"}).to_string(),
        )
        .await;
        assert_eq!(
            (s, v["code"].as_str()),
            (400, Some("bad_rule")),
            "{rule}: {v}"
        );
        assert!(
            v["error"].as_str().is_some_and(|e| e.contains("60")),
            "{rule}: {v}"
        );
    }

    // 4 enabled hourly schedules = 96 runs/day (allowed).
    for n in 0..4 {
        let (s, v) = call(
            addr,
            "POST",
            SCHEDULES,
            COOKIE_A,
            &json!({"rule": "0 * * * *", "prompt": format!("h{n}"), "timezone": "UTC"}).to_string(),
        )
        .await;
        assert_eq!(s, 201, "{v}");
    }

    // 5th enabled schedule is refused with 409 daily_limit.
    let (s, v) = call(
        addr,
        "POST",
        SCHEDULES,
        COOKIE_A,
        &json!({"rule": "0 8 * * *", "prompt": "extra", "timezone": "UTC"}).to_string(),
    )
    .await;
    assert_eq!((s, v["code"].as_str()), (409, Some("daily_limit")), "{v}");

    // Creating paused succeeds, enabling it returns 409 daily_limit.
    let (s, v) = call(
        addr,
        "POST",
        SCHEDULES,
        COOKIE_A,
        &json!({"rule": "0 8 * * *", "prompt": "paused", "timezone": "UTC", "enabled": false})
            .to_string(),
    )
    .await;
    assert_eq!(s, 201, "{v}");
    let id = v["schedule"]["id"].as_str().unwrap();
    let (s, v) = call(
        addr,
        "PUT",
        &format!("{SCHEDULES}/{id}"),
        COOKIE_A,
        r#"{"enabled":true}"#,
    )
    .await;
    assert_eq!((s, v["code"].as_str()), (409, Some("daily_limit")), "{v}");

    let _ = stop.send(());
}
