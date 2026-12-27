//! #2304: actual native identity/dispatch; cache and loader are independent synthetic upstreams.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]
use super::mcp_support as support;
use serde_json::json;
use support::*;
const PATH: &str = "/api/model-manager/models";
const CACHE: &str = "/internal/model-manager-scan/";
fn oracle(name: &str) -> serde_json::Value {
    let fixture: serde_json::Value =
        serde_json::from_str(include_str!("../fixtures/model-manager-scan-node.json")).unwrap();
    fixture["rows"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["spec"]["name"] == name)
        .unwrap()
        .clone()
}
async fn rig(configured: bool) -> (tempfile::TempDir, Front, Upstream, Upstream) {
    let d = tempfile::tempdir().unwrap();
    seed(d.path());
    let cache = upstream().await;
    let loader = upstream().await;
    cache.set(|r| {
        reply(
            "200 OK",
            &if r.path.ends_with("/snapshot") {
                json!({"token":"a".repeat(64),"entryToken":"b".repeat(64),"now":10000,"hit":null})
            } else {
                json!({"applied":true})
            }
            .to_string(),
        )
    });
    loader.set(|_| reply("200 OK", r#"{"models":["synthetic"],"unregistered":[]}"#));
    let mut env = vec![
        ("NOEVIA_LEGACY_UPSTREAM", cache.base()),
        ("NOEVIA_PROJECT_STORE_TOKEN", STORE_TOKEN.into()),
        // Other methods are Node's only under the explicit rollback (unset now means the front's).
        ("NOEVIA_RUST_MODEL_MANAGER", "node".into()),
    ];
    if configured {
        env.push(("MODEL_LOADER_URL", loader.base()));
        env.push(("MODEL_LOADER_TOKEN", "synthetic-loader-key".into()));
    }
    let f = front_env(d.path(), true, &env).await;
    (d, f, cache, loader)
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cold_native_read_fetches_fixed_loader_and_conditionally_publishes_raw_data() {
    let (_d, f, cache, loader) = rig(true).await;
    let (s, v) = get(f.addr, PATH, ADMIN).await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(v, oracle("cold")["result"]["body"]);
    assert_eq!(cache.count(&format!("{CACHE}snapshot")), 1);
    let seen = cache.seen();
    let publish = seen.iter().find(|r| r.path.ends_with("/publish")).unwrap();
    let ask = j(&publish.body);
    assert_eq!(ask["token"], "a".repeat(64));
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(ask["bodyJson"].as_str().unwrap()).unwrap(),
        v
    );
    let seen = loader.seen();
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].path, "/api/v1/models");
    assert_eq!(
        seen[0].header("x-model-loader-token").as_deref(),
        Some("synthetic-loader-key")
    );
    assert_eq!(seen[0].header("cookie"), None);
    assert_eq!(seen[0].header("x-noevia-client-ip"), None);
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn queried_reads_preserve_query_and_bypass_every_cache_operation() {
    let (_d, f, cache, loader) = rig(true).await;
    assert_eq!(
        get(f.addr, &format!("{PATH}?filter=a%2Fb&x=1"), ADMIN)
            .await
            .0,
        200
    );
    assert!(cache.seen().is_empty());
    assert_eq!(loader.seen()[0].path, "/api/v1/models?filter=a%2Fb&x=1");
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cached_read_uses_existing_entry_and_refreshes_only_when_older_than_five_seconds() {
    let (_d, f, cache, loader) = rig(true).await;
    for (at, wanted) in [(5000, 0), (4999, 1)] {
        cache.set(move|r|reply("200 OK",&if r.path.ends_with("/snapshot"){json!({"token":"a".repeat(64),"entryToken":"b".repeat(64),"now":10000,"hit":{"at":at,"body":{"models":["cached"]}}})}else{json!({"applied":false})}.to_string()));
        let (s, h, b) = raw_text(f.addr, "GET", PATH, ADMIN, "", b"").await;
        assert_eq!(s, 200);
        assert!(h.contains("x-model-scan: cached"));
        assert!(h.contains("cache-control: no-store"));
        assert_eq!(j(&b)["models"], json!(["cached"]));
        if wanted > 0 {
            cache.wait_for(&format!("{CACHE}refresh"), wanted).await;
        } else {
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
        assert_eq!(cache.count(&format!("{CACHE}refresh")), wanted);
    }
    assert!(loader.seen().is_empty());
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn session_role_and_missing_configuration_precede_cache_and_loader() {
    let (_d, f, cache, loader) = rig(true).await;
    assert_eq!(get(f.addr, PATH, "").await.0, 401);
    assert_eq!(get(f.addr, PATH, MEMBER).await.0, 403);
    assert!(cache.seen().is_empty());
    assert!(loader.seen().is_empty());
    let (_d, f, cache, loader) = rig(false).await;
    assert_eq!(get(f.addr, PATH, ADMIN).await.0, 404);
    assert!(cache.seen().is_empty());
    assert!(loader.seen().is_empty());
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn only_exact_get_is_owned_head_other_methods_and_other_paths_stay_nodes() {
    let (_d, f, cache, loader) = rig(true).await;
    // #2398: HEAD is GET's (tests/head_mirrors_get.rs).
    for (method, path) in [
        ("POST", PATH),
        ("GET", "/api/model-manager/models/"),
        ("GET", "/api/model-manager/models/delete"),
        ("GET", "/api/model-manager"),
    ] {
        let _ = write(f.addr, method, path, ADMIN, "{bad").await;
    }
    assert_eq!(loader.seen().len(), 0);
    assert_eq!(cache.count(&format!("{CACHE}snapshot")), 0);
    assert!(noevia_server::FEATURES.contains(&"rust-model-manager-scan"));
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn upstream_errors_and_nonobject_json_have_the_original_public_shape() {
    let (_d, f, cache, loader) = rig(true).await;
    loader.set(|_| {
        reply(
            "409 Conflict",
            r#"{"detail":"loader-refusal","private":"not-a-public-error-field"}"#,
        )
    });
    let (s, v) = get(f.addr, PATH, ADMIN).await;
    assert_eq!(s, 409);
    assert_eq!(v, oracle("loader refusal")["result"]["body"]);
    loader.set(|_| reply("200 OK", "not-json"));
    assert_eq!(
        get(f.addr, PATH, ADMIN).await.1,
        json!({"error":"not-json"})
    );
    assert_eq!(cache.count(&format!("{CACHE}publish")), 1);
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn restarted_owner_publication_refusal_is_not_retried_or_allowed_to_retarget() {
    let (_d, f, cache, _loader) = rig(true).await;
    cache.set(|r| {
        reply(
            "200 OK",
            &if r.path.ends_with("/snapshot") {
                json!({"token":"a".repeat(64),"entryToken":"b".repeat(64),"now":10000,"hit":null})
            } else {
                json!({"applied":false})
            }
            .to_string(),
        )
    });
    assert_eq!(get(f.addr, PATH, ADMIN).await.0, 200);
    assert_eq!(cache.count(&format!("{CACHE}snapshot")), 1);
    assert_eq!(cache.count(&format!("{CACHE}publish")), 1);
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn oversized_success_fails_closed_without_caching_a_false_success() {
    let (_d, f, cache, loader) = rig(true).await;
    loader.set(|_| reply("200 OK", &format!("\"{}\"", "x".repeat(8 * 1024 * 1024))));
    assert_eq!(get(f.addr, PATH, ADMIN).await.0, 502);
    assert_eq!(cache.count(&format!("{CACHE}publish")), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn lone_surrogate_data_survives_public_response_and_opaque_cache_publication() {
    let (_d, f, cache, loader) = rig(true).await;
    loader.set(|_| reply("200 OK", r#"{"models":["m\ud800"]}"#));
    let (s, _, body) = raw_text(f.addr, "GET", PATH, ADMIN, "", b"").await;
    assert_eq!(s, 200);
    assert!(body.contains(r#"m\ud800"#));
    let seen = cache.seen();
    let publish = seen.iter().find(|r| r.path.ends_with("/publish")).unwrap();
    assert!(j(&publish.body)["bodyJson"]
        .as_str()
        .unwrap()
        .contains(r#"m\ud800"#));
}

async fn rig_native(
    native: Option<&str>,
    configured: bool,
    node_off: bool,
) -> (tempfile::TempDir, Front, Upstream, Upstream) {
    let d = tempfile::tempdir().unwrap();
    seed(d.path());
    let node = upstream().await;
    let loader = upstream().await;
    if node_off {
        node.set(|_| {
            reply(
                "503 Service Unavailable",
                r#"{"error":"qa node off","code":"QA_NODE_OFF"}"#,
            )
        });
    } else {
        node.set(|r| {
            reply(
                "200 OK",
                &if r.path.ends_with("/snapshot") {
                    json!({"token":"a".repeat(64),"entryToken":"b".repeat(64),"now":10000,"hit":null})
                } else if r.path.ends_with("/clear") {
                    json!({"cleared":true})
                } else {
                    json!({"applied":true})
                }
                .to_string(),
            )
        });
    }
    loader.set(|_| reply("200 OK", r#"{"models":["synthetic"],"unregistered":[]}"#));
    let mut env = vec![
        ("NOEVIA_LEGACY_UPSTREAM", node.base()),
        ("NOEVIA_PROJECT_STORE_TOKEN", STORE_TOKEN.into()),
    ];
    if let Some(v) = native {
        env.push((noevia_server::model_manager_scan::SWITCH, v.into()));
        // The scan switch refuses startup unless auto-roles is native too (config.rs).
        env.push((noevia_server::auto_roles_routes::NATIVE_SWITCH, "1".into()));
    }
    if configured {
        env.push(("MODEL_LOADER_URL", loader.base()));
        env.push(("MODEL_LOADER_TOKEN", "synthetic-loader-key".into()));
    }
    let f = front_env(d.path(), true, &env).await;
    (d, f, node, loader)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn native_scan_serves_cold_cached_queried_and_non_get_methods_with_node_off_503() {
    let (_d, f, node, loader) = rig_native(Some("1"), true, true).await;

    // Session & role checks precede cache and loader.
    assert_eq!(get(f.addr, PATH, "").await.0, 401);
    assert_eq!(get(f.addr, PATH, MEMBER).await.0, 403);
    assert!(node.seen().is_empty());
    assert!(loader.seen().is_empty());

    // Cold GET: 200, no X-Model-Scan header, Cache-Control: no-store, loader called once.
    let (s, h, b) = raw_text(f.addr, "GET", PATH, ADMIN, "", b"").await;
    assert_eq!(s, 200, "{b}");
    assert!(h.contains("cache-control: no-store"), "{h}");
    assert!(!h.contains("x-model-scan:"), "{h}");
    assert_eq!(j(&b), oracle("cold")["result"]["body"]);
    assert_eq!(loader.seen().len(), 1);
    assert_eq!(loader.seen()[0].path, "/api/v1/models");
    assert_eq!(
        loader.seen()[0].header("x-model-loader-token").as_deref(),
        Some("synthetic-loader-key")
    );
    assert_eq!(loader.seen()[0].header("cookie"), None);
    assert_eq!(loader.seen()[0].header("x-noevia-client-ip"), None);
    assert!(node.seen().is_empty(), "Node saw: {:?}", node.seen());

    // Warm GET: served from native ScanCache with X-Model-Scan: cached, 0 extra loader hits.
    let (s, h, b) = raw_text(f.addr, "GET", PATH, ADMIN, "", b"").await;
    assert_eq!(s, 200, "{b}");
    assert!(h.contains("x-model-scan: cached"), "{h}");
    assert!(h.contains("cache-control: no-store"), "{h}");
    assert_eq!(j(&b), oracle("cold")["result"]["body"]);
    assert_eq!(loader.seen().len(), 1);

    // Bare '?' uses cache (WHATWG URL.search == "").
    let (s, h, _) = raw_text(f.addr, "GET", &format!("{PATH}?"), ADMIN, "", b"").await;
    assert_eq!(s, 200);
    assert!(h.contains("x-model-scan: cached"), "{h}");
    assert_eq!(loader.seen().len(), 1);

    // Nonempty query bypasses native cache and preserves query string.
    let (s, h, _) = raw_text(
        f.addr,
        "GET",
        &format!("{PATH}?filter=a%2Fb&x=1"),
        ADMIN,
        "",
        b"",
    )
    .await;
    assert_eq!(s, 200);
    assert!(!h.contains("x-model-scan:"), "{h}");
    assert_eq!(loader.seen().len(), 2);
    assert_eq!(loader.seen()[1].path, "/api/v1/models?filter=a%2Fb&x=1");

    // #2398: HEAD is GET's (tests/head_mirrors_get.rs): the cached scan's headers, no body, no loader call, and the cache kept.
    let (s, h, b) = raw_text(f.addr, "HEAD", PATH, ADMIN, "", b"").await;
    assert_eq!((s, b.as_str()), (200, ""));
    assert!(h.contains("x-model-scan: cached"), "{h}");
    assert_eq!(loader.seen().len(), 2);

    // Non-GET write/other methods on /api/model-manager/models clear native cache and skip
    // /internal/auto-roles/invalidate and /internal/model-manager-scan/clear.
    for method in ["POST", "PUT", "PATCH", "DELETE", "OPTIONS"] {
        // Ensure cache is populated before each method.
        let (s, _, _) = raw_text(f.addr, "GET", PATH, ADMIN, "", b"").await;
        assert_eq!(s, 200);
        let (s, v) = write(f.addr, method, PATH, ADMIN, "{}").await;
        assert_eq!(s, 200, "{method} failed: {v}");
        let (s, h, _) = raw_text(f.addr, "GET", PATH, ADMIN, "", b"").await;
        assert_eq!(s, 200);
        assert!(
            !h.contains("x-model-scan:"),
            "{method} must have cleared native scan cache: {h}"
        );
    }

    // model_manager_scan::clear() clears native scan cache with zero Node hits.
    let (s, h, _) = raw_text(f.addr, "GET", PATH, ADMIN, "", b"").await;
    assert_eq!(s, 200);
    assert!(h.contains("x-model-scan: cached"), "{h}");
    assert!(noevia_server::model_manager_scan::clear(&f.app).await);
    let (s, h, _) = raw_text(f.addr, "GET", PATH, ADMIN, "", b"").await;
    assert_eq!(s, 200);
    assert!(!h.contains("x-model-scan:"), "{h}");

    // Read-only proxy paths under /api/model-manager/* also work with Node off.
    assert_eq!(
        get(f.addr, "/api/model-manager/benchmark/progress", ADMIN)
            .await
            .0,
        200
    );
    assert_eq!(
        get(f.addr, "/api/model-manager/sections", ADMIN).await.0,
        200
    );

    assert!(
        node.seen().is_empty(),
        "NOEVIA_RUST_MODEL_MANAGER_SCAN=1 must never hit Node: {:?}",
        node.seen()
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn native_scan_off_keeps_node_bridge_and_reproduces_node_off_503() {
    for off in [None, Some("0")] {
        let (_d, f, node, loader) = rig_native(off, true, true).await;
        let (s, v) = get(f.addr, PATH, ADMIN).await;
        assert_eq!(
            s, 503,
            "off={off:?} expected 503 under node-off, got {s} {v}"
        );
        assert_eq!(node.count(&format!("{CACHE}snapshot")), 1);
        assert!(loader.seen().is_empty());
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn native_scan_handles_unconfigured_errors_nonobject_oversized_and_lone_surrogates() {
    let (_d, f, node, loader) = rig_native(Some("1"), false, true).await;
    assert_eq!(get(f.addr, PATH, ADMIN).await.0, 404);
    assert!(node.seen().is_empty());
    assert!(loader.seen().is_empty());

    let (_d, f, node, loader) = rig_native(Some("1"), true, true).await;
    // Loader 409 error envelope is not cached.
    loader.set(|_| {
        reply(
            "409 Conflict",
            r#"{"detail":"loader-refusal","private":"not-a-public-error-field"}"#,
        )
    });
    let (s, v) = get(f.addr, PATH, ADMIN).await;
    assert_eq!(s, 409);
    assert_eq!(v, oracle("loader refusal")["result"]["body"]);
    assert!(f.app.model_scan_cache.snapshot().hit.is_none());

    // Non-JSON 200 text is wrapped as {"error":"not-json"} and cached.
    loader.set(|_| reply("200 OK", "not-json"));
    assert_eq!(
        get(f.addr, PATH, ADMIN).await.1,
        json!({"error":"not-json"})
    );
    let (s, h, b) = raw_text(f.addr, "GET", PATH, ADMIN, "", b"").await;
    assert_eq!(s, 200);
    assert!(h.contains("x-model-scan: cached"), "{h}");
    assert_eq!(j(&b), json!({"error":"not-json"}));

    // Oversized (>8 MiB) fails closed with 502 without caching a false success.
    f.app.model_scan_cache.clear();
    loader.set(|_| reply("200 OK", &format!("\"{}\"", "x".repeat(8 * 1024 * 1024))));
    assert_eq!(get(f.addr, PATH, ADMIN).await.0, 502);
    assert!(f.app.model_scan_cache.snapshot().hit.is_none());

    // Lone surrogates survive both cold response and native cached hit.
    loader.set(|_| reply("200 OK", r#"{"models":["m\ud800"]}"#));
    let (s, h, body) = raw_text(f.addr, "GET", PATH, ADMIN, "", b"").await;
    assert_eq!(s, 200);
    assert!(!h.contains("x-model-scan:"), "{h}");
    assert!(body.contains(r#"m\ud800"#), "{body}");
    let (s, h, body) = raw_text(f.addr, "GET", PATH, ADMIN, "", b"").await;
    assert_eq!(s, 200);
    assert!(h.contains("x-model-scan: cached"), "{h}");
    assert!(body.contains(r#"m\ud800"#), "{body}");

    assert!(node.seen().is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn native_scan_staleness_threshold_and_single_flight_background_refresh() {
    // A hang must fail fast (#701), not stall the whole gate.
    tokio::time::timeout(
        std::time::Duration::from_secs(45),
        native_scan_staleness_threshold_and_single_flight_background_refresh_body(),
    )
    .await
    .expect("test hung for 45 s");
}

async fn native_scan_staleness_threshold_and_single_flight_background_refresh_body() {
    let (_d, f, node, loader) = rig_native(Some("1"), true, true).await;
    let cached = js_json::wtf16::parse(r#"{"models":["cached"]}"#).unwrap();

    // Age == 5000 ms (or younger): no background refresh triggered. The entry is 4 s old; a read that ended
    // after it had turned 5 s old (a busy machine) says nothing, so it is done again with a new entry.
    let mut judged = false;
    for _ in 0..20 {
        f.app.model_scan_cache.clear();
        let generation = f.app.model_scan_cache.generation();
        let at = noevia_server::identity::now_ms() - 4000;
        assert!(f
            .app
            .model_scan_cache
            .publish_at(generation, cached.clone(), at));
        let before = loader.seen().len();
        let (s, h, b) = raw_text(f.addr, "GET", PATH, ADMIN, "", b"").await;
        let in_time = noevia_server::identity::now_ms() - at <= 5000;
        assert_eq!(s, 200);
        assert!(h.contains("x-model-scan: cached"), "{h}");
        if in_time {
            assert_eq!(j(&b)["models"], json!(["cached"]));
            tokio::time::sleep(std::time::Duration::from_millis(40)).await;
            assert_eq!(
                loader.seen().len(),
                before,
                "a fresh entry is not read again"
            );
            judged = true;
            break;
        }
        // The refresh this late read may have started (before it answered) ends before the next try.
        while format!("{:?}", f.app.model_scan_cache).contains("refresh_in_flight: true") {
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    }
    assert!(judged, "twenty reads in a row took more than a second each");
    let asked = loader.seen().len();

    // Age > 5000 ms: triggers exactly one single-flight background refresh under concurrent GETs.
    f.app.model_scan_cache.clear();
    let gen1 = f.app.model_scan_cache.generation();
    let now = noevia_server::identity::now_ms();
    assert!(f.app.model_scan_cache.publish_at(gen1, cached, now - 6000));
    loader.set(|_| reply("200 OK", r#"{"models":["refreshed"]}"#));
    loader.hold();

    let (r1, r2, r3) = tokio::join!(
        raw_text(f.addr, "GET", PATH, ADMIN, "", b""),
        raw_text(f.addr, "GET", PATH, ADMIN, "", b""),
        raw_text(f.addr, "GET", PATH, ADMIN, "", b""),
    );
    for (s, h, b) in [r1, r2, r3] {
        assert_eq!(s, 200);
        assert!(h.contains("x-model-scan: cached"), "{h}");
        assert_eq!(j(&b)["models"], json!(["cached"]));
    }
    loader.wait_for("/api/v1/models", asked + 1).await;
    tokio::time::sleep(std::time::Duration::from_millis(30)).await;
    assert_eq!(
        loader.seen().len(),
        asked + 1,
        "stale concurrent hits must deduplicate to a single background refresh"
    );
    // Release the in-flight background refresh and verify the cache updates.
    loader.release();
    let mut refreshed = false;
    for _ in 0..40 {
        let (s, h, b) = raw_text(f.addr, "GET", PATH, ADMIN, "", b"").await;
        assert_eq!(s, 200);
        assert!(h.contains("x-model-scan: cached"), "{h}");
        if j(&b)["models"] == json!(["refreshed"]) {
            refreshed = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(15)).await;
    }
    assert!(
        refreshed,
        "background refresh must publish refreshed models"
    );
    assert_eq!(loader.seen().len(), asked + 1);
    assert!(node.seen().is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn native_scan_clear_during_inflight_cold_fetch_discards_stale_result() {
    // A hang must fail fast (#701), not stall the whole gate.
    tokio::time::timeout(
        std::time::Duration::from_secs(45),
        native_scan_clear_during_inflight_cold_fetch_discards_stale_result_body(),
    )
    .await
    .expect("test hung for 45 s");
}

async fn native_scan_clear_during_inflight_cold_fetch_discards_stale_result_body() {
    let (_d, f, node, loader) = rig_native(Some("1"), true, true).await;
    let entered = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let entered_loader = std::sync::Arc::clone(&entered);
    loader.hold();
    loader.set(move |_| {
        let n = entered_loader.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        if n == 0 {
            reply("200 OK", r#"{"models":["before-clear"]}"#)
        } else {
            reply("200 OK", r#"{"models":["after-clear"]}"#)
        }
    });

    let addr = f.addr;
    let first = tokio::spawn(async move { raw_text(addr, "GET", PATH, ADMIN, "", b"").await });
    loader.wait_for("/api/v1/models", 1).await;

    // Clear the native scan cache while the cold fetch is still in flight (#796).
    assert!(noevia_server::model_manager_scan::clear(&f.app).await);

    loader.release();
    let (s, h, b) = first.await.unwrap();
    assert_eq!(s, 200);
    assert!(!h.contains("x-model-scan:"), "{h}");
    assert_eq!(j(&b)["models"], json!(["before-clear"]));

    // Pre-clear response must NOT have been cached; next GET must fetch fresh.
    assert!(f.app.model_scan_cache.snapshot().hit.is_none());
    let (s, h, b) = raw_text(f.addr, "GET", PATH, ADMIN, "", b"").await;
    assert_eq!(s, 200);
    assert!(!h.contains("x-model-scan:"), "{h}");
    assert_eq!(j(&b)["models"], json!(["after-clear"]));
    assert_eq!(loader.seen().len(), 2);
    assert!(node.seen().is_empty());
}

/// Live parity oracle against `noevia-core` `models.cjs`, `rust-model-manager-scan.cjs`,
/// `rust-model-manager-scan-cache.cjs`, and `rust-model-manager-proxy.cjs`.
/// MUST FAIL (never skip!) if `NOEVIA_CORE_CHECKOUT` is unset or missing required files.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "live: needs node and NOEVIA_CORE_CHECKOUT (run with --ignored; fails if checkout missing)"]
async fn live_core_model_manager_scan_cache_and_ownership_guards_parity() {
    let core = std::env::var_os("NOEVIA_CORE_CHECKOUT")
        .filter(|v| !v.is_empty())
        .map(std::path::PathBuf::from)
        .expect("NOEVIA_CORE_CHECKOUT must point to a noevia-core checkout (oracle must not skip)");
    for rel in [
        "server/models.cjs",
        "server/rust-model-manager-scan.cjs",
        "server/rust-model-manager-scan-cache.cjs",
        "server/rust-model-manager-proxy.cjs",
    ] {
        let file = core.join(rel);
        assert!(
            file.is_file(),
            "NOEVIA_CORE_CHECKOUT={} is missing required file {}",
            core.display(),
            file.display()
        );
    }

    let script = r#"
const assert = require('node:assert/strict');
const path = require('node:path');
const core = process.env.NOEVIA_CORE_CHECKOUT;
const scanGuard = require(path.join(core, 'server/rust-model-manager-scan.cjs'));
const proxyGuard = require(path.join(core, 'server/rust-model-manager-proxy.cjs'));
const { createModelService } = require(path.join(core, 'server/models.cjs'));

const parseRequestUrl = (req, base = 'http://localhost') => {
  try { return new URL(req.url, base); } catch { return null; }
};

// 1. Exact GET /api/model-manager/models ownership refusal in Core.
let sent = null;
const json = (_res, status, body) => { sent = { status, body }; };
assert.equal(scanGuard.refuseOwned({ method: 'GET', url: '/api/model-manager/models' }, {}, { parseRequestUrl, json }), true);
assert.equal(sent.status, 503);
assert.equal(sent.body.code, 'RUST_MODEL_MANAGER_SCAN_OWNED');
sent = null;
assert.equal(scanGuard.refuseOwned({ method: 'GET', url: '/api/model-manager/models?filter=1' }, {}, { parseRequestUrl, json }), true);
assert.equal(sent.status, 503);
for (const [m, u] of [['HEAD', '/api/model-manager/models'], ['POST', '/api/model-manager/models'], ['GET', '/api/model-manager/models/']]) {
  assert.equal(scanGuard.refuseOwned({ method: m, url: u }, {}, { parseRequestUrl, json }), false);
}

// 2. /api/model-manager/* proxy ownership refusal in Core (default rust).
for (const [m, u] of [['HEAD', '/api/model-manager/models'], ['POST', '/api/model-manager/models'], ['PUT', '/api/model-manager/models'], ['PATCH', '/api/model-manager/models'], ['DELETE', '/api/model-manager/models'], ['OPTIONS', '/api/model-manager/models'], ['GET', '/api/model-manager/sections']]) {
  sent = null;
  assert.equal(proxyGuard.refuseOwned({ method: m, url: u, headers: { host: 'localhost' } }, {}, { parseRequestUrl, json, env: {} }), true);
  assert.equal(sent.status, 503);
}
assert.equal(proxyGuard.refuseOwned({ method: 'GET', url: '/api/model-manager/models', headers: { host: 'localhost' } }, {}, { parseRequestUrl, json, env: {} }), false);
assert.equal(proxyGuard.refuseOwned({ method: 'POST', url: '/api/model-manager/benchmark/sweep', headers: { host: 'localhost' } }, {}, { parseRequestUrl, json, env: {} }), false);

// 3. Core modelScanCache generation-fenced publish + entry-fenced refresh semantics.
const svc = createModelService({
  fetchJson: async () => ({ ok: true, status: 200, body: { models: ['refreshed'] } }),
  env: {},
  modelManager: { enabled: false },
  currentWorkspace: () => ({}),
});
const snap0 = svc.modelScanSnapshot();
assert.equal(snap0.hit, null);
svc.modelScanCache.clear();
const stalePub = svc.publishModelScan({ models: ['stale'] }, snap0.token);
assert.equal(stalePub.applied, false);
const snap1 = svc.modelScanSnapshot();
assert.equal(snap1.hit, null);
const okPub = svc.publishModelScan({ models: ['fresh'] }, snap1.token);
assert.equal(okPub.applied, true);
const snap2 = svc.modelScanSnapshot();
assert.deepEqual(snap2.hit.body, { models: ['fresh'] });
const okRefresh = svc.requestModelScanRefresh(snap2.entryToken);
assert.equal(okRefresh.applied, true);
const staleRefresh = svc.requestModelScanRefresh(snap1.entryToken);
assert.equal(staleRefresh.applied, false);

process.stdout.write(JSON.stringify({
  stalePub: stalePub.applied,
  okPub: okPub.applied,
  hitBody: snap2.hit.body,
  okRefresh: okRefresh.applied,
  staleRefresh: staleRefresh.applied,
}));
"#;

    let out = std::process::Command::new("node")
        .arg("-e")
        .arg(script)
        .env("NOEVIA_CORE_CHECKOUT", &core)
        .stdin(std::process::Stdio::null())
        .output()
        .expect("node must run core model-manager scan oracle");
    assert!(
        out.status.success(),
        "core oracle failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let core_res: serde_json::Value =
        serde_json::from_slice(&out.stdout).expect("core oracle JSON output");

    // Replay the exact same sequence against Rust's ScanCache and assert parity.
    let cache = noevia_server::model_manager_scan::ScanCache::default();
    let snap0 = cache.snapshot_at(10_000);
    assert!(snap0.hit.is_none());
    cache.clear();
    let stale_pub = cache.publish_at(
        snap0.generation,
        js_json::wtf16::parse(r#"{"models":["stale"]}"#).unwrap(),
        10_001,
    );
    assert_eq!(stale_pub, core_res["stalePub"].as_bool().unwrap());
    let snap1 = cache.snapshot_at(10_002);
    assert!(snap1.hit.is_none());
    let ok_pub = cache.publish_at(
        snap1.generation,
        js_json::wtf16::parse(r#"{"models":["fresh"]}"#).unwrap(),
        10_003,
    );
    assert_eq!(ok_pub, core_res["okPub"].as_bool().unwrap());
    let snap2 = cache.snapshot_at(10_004);
    let hit_json: serde_json::Value =
        serde_json::from_str(&js_json::wtf16::stringify(&snap2.hit.unwrap().1).unwrap()).unwrap();
    assert_eq!(hit_json, core_res["hitBody"]);
}
