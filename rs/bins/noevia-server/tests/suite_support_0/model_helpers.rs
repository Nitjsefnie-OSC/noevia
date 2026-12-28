//! End-to-end tests for `GET /api/models/helpers` (admin-only helper models manifest + real
//! reachability checks).
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]
use super::maint_support;
use maint_support::*;
use serde_json::{json, Value};
use std::sync::Arc;

const HELPERS: &str = "/api/models/helpers";

fn value(text: &str) -> Value {
    serde_json::from_str(text).unwrap()
}

fn env_for(ini: &std::path::Path) -> Vec<(String, String)> {
    vec![
        ("MODEL_MANAGER_KIND".into(), "llamacpp".into()),
        (
            "MODEL_MANAGER_BASE_URL".into(),
            "http://127.0.0.1:9/v1".into(),
        ),
        ("LLAMACPP_PRESET_PATH".into(), ini.display().to_string()),
    ]
}

#[tokio::test]
async fn helpers_auth_method_and_absent_404() {
    let dir = tempfile::tempdir().unwrap();
    let _db = seed_database(dir.path());
    let ini = dir.path().join("models.ini");
    std::fs::write(&ini, "").unwrap();
    let (addr, stop) = start(dir.path(), &env_for(&ini)).await;

    // Unauthenticated -> 401
    let (s, _, _) = call(addr, "GET", HELPERS, None, b"").await;
    assert_eq!(s, 401);

    // Member (non-admin) -> 403
    let (s, _, _) = call(addr, "GET", HELPERS, Some(MEMBER), b"").await;
    assert_eq!(s, 403);

    // Non-GET -> 405
    let (s, _, _) = call(addr, "POST", HELPERS, Some(ADMIN), b"{}").await;
    assert_eq!(s, 405);

    // Manifest absent -> 404 ("can't say")
    let (s, _, _) = call(addr, "GET", HELPERS, Some(ADMIN), b"").await;
    assert_eq!(s, 404);

    let _ = stop.send(());
}

#[tokio::test]
async fn helpers_empty_list_live_probes_and_fail_closed_security() {
    let dir = tempfile::tempdir().unwrap();
    let _db = seed_database(dir.path());
    let ini = dir.path().join("models.ini");
    std::fs::write(&ini, "").unwrap();
    let manifest = dir.path().join("models.helpers.json");

    let present_dir = dir.path().join("moss-weights");
    std::fs::create_dir_all(&present_dir).unwrap();
    let missing_dir = dir.path().join("missing-weights");
    let outside = tempfile::tempdir().unwrap();
    let outside_dir = outside.path().join("escaped");
    std::fs::create_dir_all(&outside_dir).unwrap();

    #[cfg(unix)]
    let symlink_dir = {
        let link = dir.path().join("symlink-weights");
        std::os::unix::fs::symlink(&present_dir, &link).unwrap();
        link
    };

    let (ready_port, _) = engine(Arc::new(|r: &Req| {
        if r.target == "/health" {
            Answer::Reply(200, r#"{"ok":true}"#.into())
        } else {
            Answer::Reply(404, "{}".into())
        }
    }))
    .await;
    let (down_port, _) = engine(Arc::new(|_: &Req| Answer::Reply(503, "{}".into()))).await;

    let (addr, stop) = start(dir.path(), &env_for(&ini)).await;

    // 1. Empty list -> 200 {"helpers":[]} ("there is none")
    std::fs::write(&manifest, r#"{"helpers":[]}"#).unwrap();
    let (s, h, body) = call(addr, "GET", HELPERS, Some(ADMIN), b"").await;
    assert_eq!(s, 200, "{body}");
    assert!(h.contains("cache-control: no-store"));
    assert_eq!(value(&body), json!({"helpers": []}));

    // 2. Real probes: ready, waiting (http onDemand), missing (http !onDemand), waiting (confined
    //    disk on_demand), missing (disk absent / outside root / symlink), off, unprobed, fresh
    //    observed, stale observed, and far-future observed.
    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64;
    let mut list = vec![
        json!({
            "name": "s1 auto router",
            "roles": ["router"],
            "where": "AI chip",
            "sizeBytes": 217459735u64,
            "usedBy": ["chat", "novie"],
            "probe": { "mode": "http", "url": format!("http://127.0.0.1:{ready_port}/health") }
        }),
        json!({
            "name": "Parakeet",
            "roles": ["voiceIn"],
            "where": "processor",
            "sizeBytes": 2509516092u64,
            "usedBy": ["chat", "diary", "novie"],
            "probe": { "mode": "http", "url": format!("http://127.0.0.1:{down_port}/health"), "onDemand": true }
        }),
        json!({
            "name": "Down required",
            "roles": ["screen"],
            "probe": { "mode": "http", "url": format!("http://127.0.0.1:{down_port}/health") }
        }),
        json!({
            "name": "MOSS-Music",
            "roles": ["music"],
            "where": "processor",
            "probe": { "mode": "on_demand", "path": present_dir.display().to_string() }
        }),
        json!({
            "name": "Z-Image Turbo",
            "roles": ["draws"],
            "where": "cards",
            "probe": { "mode": "on_demand", "path": missing_dir.display().to_string() }
        }),
        json!({
            "name": "Outside root oracle",
            "roles": ["video"],
            "probe": { "mode": "on_demand", "path": outside_dir.display().to_string() }
        }),
        json!({
            "name": "Kokoro",
            "roles": ["voiceOut"],
            "where": "processor",
            "probe": { "mode": "off" }
        }),
        json!({
            "name": "Unprobed helper",
            "roles": ["notices"],
            "where": "processor"
        }),
        json!({
            "name": "Fresh observed",
            "roles": ["voiceIn"],
            "probe": { "mode": "observed", "state": "ready", "observedAtUnixMs": now_ms }
        }),
        json!({
            "name": "Stale observed",
            "roles": ["voiceOut"],
            "probe": { "mode": "observed", "state": "ready", "observedAtUnixMs": 1_000_000u64 }
        }),
        json!({
            "name": "Future observed",
            "roles": ["space"],
            "probe": { "mode": "observed", "state": "ready", "observedAtUnixMs": now_ms + 120_000 }
        }),
    ];
    #[cfg(unix)]
    list.push(json!({
        "name": "Symlink path",
        "roles": ["makesMusic"],
        "probe": { "mode": "on_demand", "path": symlink_dir.display().to_string() }
    }));

    std::fs::write(&manifest, json!({ "helpers": list }).to_string()).unwrap();

    let (s, _, body) = call(addr, "GET", HELPERS, Some(ADMIN), b"").await;
    assert_eq!(s, 200, "{body}");
    let v = value(&body);
    let helpers = v["helpers"].as_array().unwrap();
    assert_eq!(helpers[0]["state"], "ready");
    assert!(helpers[0].get("probe").is_none(), "probe must never leak");
    assert_eq!(helpers[1]["state"], "waiting");
    assert_eq!(helpers[1]["sizeBytes"], 2509516092u64);
    assert_eq!(helpers[1]["usedBy"], json!(["chat", "diary", "novie"]));
    assert_eq!(helpers[2]["state"], "missing");
    assert_eq!(helpers[3]["state"], "waiting");
    assert_eq!(helpers[4]["state"], "missing");
    assert_eq!(
        helpers[5]["state"], "missing",
        "path outside allowed root must not be revealed as existing"
    );
    assert_eq!(helpers[6]["state"], "off");
    assert!(helpers[7].get("state").is_none());
    assert_eq!(helpers[8]["state"], "ready");
    assert!(helpers[9].get("state").is_none());
    assert!(helpers[10].get("state").is_none());
    #[cfg(unix)]
    assert_eq!(helpers[11]["state"], "missing");

    // 3. Invalid role -> 503
    std::fs::write(
        &manifest,
        r#"{"helpers":[{"name":"Bad","roles":["bogus"]}]}"#,
    )
    .unwrap();
    let (s, _, _) = call(addr, "GET", HELPERS, Some(ADMIN), b"").await;
    assert_eq!(s, 503);

    // 4. Oversized manifest (> 64 KiB) -> 503
    std::fs::write(&manifest, vec![b' '; 70 * 1024]).unwrap();
    let (s, _, _) = call(addr, "GET", HELPERS, Some(ADMIN), b"").await;
    assert_eq!(s, 503);

    // 5. Symlink manifest -> 503
    #[cfg(unix)]
    {
        let real = dir.path().join("real-manifest.json");
        std::fs::write(&real, r#"{"helpers":[]}"#).unwrap();
        std::fs::remove_file(&manifest).unwrap();
        std::os::unix::fs::symlink(&real, &manifest).unwrap();
        let (s, _, _) = call(addr, "GET", HELPERS, Some(ADMIN), b"").await;
        assert_eq!(s, 503);
    }

    let _ = stop.send(());
}
