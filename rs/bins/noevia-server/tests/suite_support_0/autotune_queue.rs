//! The auto-tune queue and the safe-defaults budget, over real HTTP: the front, a scripted model
//! management service, a fake planner script and a fake router. No model is read or loaded.
#![allow(clippy::unwrap_used, clippy::indexing_slicing, clippy::panic)]
use super::calibration_support;
use super::mcp_support as support;
use calibration_support as cal;
use serde_json::{json, Value};
use std::os::unix::fs::PermissionsExt;
use std::sync::Arc;
use std::time::{Duration, Instant};
use support::*;

const QUEUE: &str = "/api/models/autotune/queue";
const PLAN: &str =
    include_str!("../../../../crates/autoengine-link/tests/fixtures/dense-mtp-1gpu.json");

fn core(r: &Seen) -> (Duration, String) {
    match r.path.as_str() {
        "/internal/model-maintenance/load-refusal" => reply("200 OK", r#"{"refusal":null}"#),
        // A write through the model manager proxy first clears the folder scan.
        "/internal/model-manager-scan/clear" => reply("200 OK", r#"{"cleared":true}"#),
        "/internal/models/facts" => {
            reply("200 OK", r#"{"budget":{"budgetGib":64},"sidecarNames":[]}"#)
        }
        _ => reply("404 Not Found", r#"{"error":"Not found"}"#),
    }
}

/// The model management service: one setup record, in `mode`, and its card.
fn loader(mode: &'static str) -> impl Fn(&Seen) -> (Duration, String) + Send + Sync + 'static {
    move |r: &Seen| match r.path.as_str() {
        "/api/v1/setups" => reply(
            "200 OK",
            &json!({"items":[
                {"section": cal::MODEL, "repo": "qa-org/synthetic-GGUF", "file": "s.gguf",
                 "mode": mode, "createdAt": 2, "applied": {"fits": true, "problem": null},
                 "card": {"kind": "chat", "sampling": {"temperature": 0.6}}},
                {"section": "not-listed", "repo": "qa-org/other", "file": "o.gguf",
                 "mode": mode, "createdAt": 1},
            ]})
            .to_string(),
        ),
        p if p == format!("/api/v1/setups/{}/card", cal::MODEL) => reply(
            "200 OK",
            &json!({"revision": "0123456789abcdef0123456789abcdef01234567", "files": {
                "generation_config.json": r#"{"temperature": 0.6, "top_p": 0.95, "top_k": 20}"#,
                "../escape": "no",
            }})
            .to_string(),
        ),
        "/api/v1/sections/synthetic/safe-defaults" => reply("200 OK", r#"{"ok":true}"#),
        _ => reply("404 Not Found", r#"{"detail":"Not Found"}"#),
    }
}

struct Rig {
    dir: tempfile::TempDir,
    front: Front,
    loader: Upstream,
    core: Upstream,
    _engine: Arc<cal::Engine>,
}

async fn rig(mode: &'static str) -> Rig {
    let dir = tempfile::tempdir().unwrap();
    seed(dir.path());
    let core_up = upstream().await;
    core_up.set(core);
    let loader_up = upstream().await;
    loader_up.set(loader(mode));
    let (engine, mut env) = cal::native(dir.path(), true).await;
    let plan = dir.path().join("plan.json");
    std::fs::write(&plan, PLAN).unwrap();
    let bin = dir.path().join("ae-plan");
    std::fs::write(&bin, format!("#!/bin/sh\ncat '{}'\n", plan.display())).unwrap();
    std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    env.push(("NOEVIA_RUST_AUTOENGINE_PLAN", bin.display().to_string()));
    for (k, f) in [
        ("NOEVIA_RUST_AUTOENGINE_HW", "hw.json"),
        ("NOEVIA_RUST_AUTOENGINE_RULES", "rules.json"),
    ] {
        std::fs::write(dir.path().join(f), "{}").unwrap();
        env.push((k, dir.path().join(f).display().to_string()));
    }
    env.push((
        "NOEVIA_RUST_AUTOENGINE_CARDS_DIR",
        dir.path().join("cards").display().to_string(),
    ));
    env.push(("NOEVIA_RUST_AUTOENGINE_MODELS_PREFIX", "/models".into()));
    env.push(("NOEVIA_LEGACY_UPSTREAM", core_up.base()));
    env.push(("NOEVIA_PROJECT_STORE_TOKEN", STORE_TOKEN.into()));
    env.push(("MODEL_LOADER_URL", loader_up.base()));
    env.push(("MODEL_LOADER_TOKEN", "qa-loader-token".into()));
    let front = front_env(dir.path(), true, &env).await;
    Rig {
        dir,
        front,
        loader: loader_up,
        core: core_up,
        _engine: engine,
    }
}

async fn queue(rig: &Rig) -> Vec<Value> {
    let (s, v) = get(rig.front.addr, QUEUE, ADMIN).await;
    assert_eq!(s, 200, "{v}");
    v["items"].as_array().unwrap().clone()
}

async fn start(rig: &Rig, id: &str, cookie: &str, body: &str) -> (u16, Value) {
    let path = format!("{QUEUE}/{id}/start");
    write(rig.front.addr, "POST", &path, cookie, body).await
}

async fn settled(rig: &Rig) -> Value {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let items = queue(rig).await;
        if items[0]["state"] != "running" {
            return items[0].clone();
        }
        assert!(Instant::now() < deadline, "still running: {items:?}");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

const YES: &str = r#"{"confirmPause":true}"#;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_download_waits_for_an_ok_then_tunes_with_its_card() {
    let rig = rig("all-gpus").await;
    let before = cal::ini(rig.dir.path());
    let items = queue(&rig).await;
    assert_eq!(
        items.len(),
        1,
        "a model the router lacks is not shown: {items:?}"
    );
    assert_eq!(items[0]["id"], cal::MODEL);
    assert_eq!(items[0]["state"], "waiting");
    assert_eq!(items[0]["card"]["kind"], "chat");
    // Nothing starts without the OK, from a member, or for a model that is not queued.
    assert_eq!(start(&rig, cal::MODEL, ADMIN, "{}").await.0, 400);
    assert_eq!(start(&rig, cal::MODEL, MEMBER, YES).await.0, 403);
    assert_eq!(start(&rig, "not-queued", ADMIN, YES).await.0, 404);
    assert_eq!(get(rig.front.addr, QUEUE, MEMBER).await.0, 403);
    assert_eq!(cal::ini(rig.dir.path()), before);

    let (s, v) = start(&rig, cal::MODEL, ADMIN, YES).await;
    assert_eq!(s, 202, "{v}");
    let item = settled(&rig).await;
    assert_eq!(item["state"], "done", "{item}");
    let ini = cal::ini(rig.dir.path());
    assert!(ini.contains("top-k = 20"), "{ini}");
    // The plan was made for one card: it does not narrow an all-GPU model.
    assert!(!ini.contains("split-mode"), "{ini}");
    assert!(!ini.contains("main-gpu"), "{ini}");
    let kept = rig.dir.path().join("cards").join(cal::MODEL);
    assert!(kept.join("generation_config.json").is_file());
    assert!(!rig.dir.path().join("cards/escape").exists());
    assert!(rig
        .loader
        .seen()
        .iter()
        .all(|r| r.headers.contains("qa-loader-token")));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_one_gpu_download_is_tuned_onto_one_card() {
    let rig = rig("single-gpu").await;
    let (s, v) = start(&rig, cal::MODEL, ADMIN, YES).await;
    assert_eq!(s, 202, "{v}");
    assert_eq!(settled(&rig).await["state"], "done");
    let ini = cal::ini(rig.dir.path());
    assert!(ini.contains("split-mode = none"), "{ini}");
    assert!(ini.contains("main-gpu = 0"), "{ini}");
}

/// A safe-defaults write may place a model: the service gets this front's budget, never the
/// browser's.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_safe_defaults_write_carries_this_fronts_budget() {
    let rig = rig("all-gpus").await;
    let path = "/api/model-manager/sections/synthetic/safe-defaults";
    let sent = r#"{"budgetGib": 999, "other": 1}"#;
    let (s, v) = write(rig.front.addr, "POST", path, ADMIN, sent).await;
    let asked: Vec<String> = rig
        .loader
        .seen()
        .iter()
        .map(|r| format!("{} {}", r.method, r.path))
        .collect();
    assert_eq!(s, 200, "{v} {asked:?}");
    let got = rig
        .loader
        .seen()
        .into_iter()
        .find(|r| r.path == "/api/v1/sections/synthetic/safe-defaults")
        .unwrap();
    let got: Value = serde_json::from_str(&got.body).unwrap();
    assert_eq!(got, json!({"budgetGib": 64.0}));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn unsupported_queue_methods_match_the_model_load_refusal() {
    let rig = rig("all-gpus").await;
    let addr = rig.front.addr;
    let start_path = format!("{QUEUE}/{}/start", cal::MODEL);
    let csrf = format!("Origin: http://{addr}\r\nX-CSRF-Token: csrf\r\n");
    let legacy = json!({
        "error": "Residual route responses are owned by the Rust front.",
        "code": "RUST_RESIDUAL_FALLBACKS_OWNED"
    })
    .to_string();
    rig.core
        .set(move |_| reply("503 Service Unavailable", &legacy));

    let mut mismatches = Vec::new();
    for (path, supported) in [
        (QUEUE, &["GET", "HEAD"][..]),
        (start_path.as_str(), &["POST"][..]),
    ] {
        for method in [
            "GET", "HEAD", "POST", "PUT", "PATCH", "DELETE", "OPTIONS", "TRACE",
        ] {
            if supported.contains(&method) {
                continue;
            }
            let member_status = if matches!(method, "GET" | "HEAD") {
                404
            } else {
                403
            };
            // POST is the load operation. Compare the queue's unsupported POST with
            // a refused write on the load path, which has the same sign-in and role checks.
            let refusal_method = if method == "POST" { "PUT" } else { method };
            for (cookie, status) in [(ADMIN, 404), (MEMBER, member_status), ("", 401)] {
                let (expected, _, expected_body) =
                    raw_text(addr, refusal_method, "/api/models/load", cookie, &csrf, b"").await;
                assert_eq!(
                    expected, status,
                    "{refusal_method} /api/models/load: {expected_body}"
                );
                let (s, headers, body) = raw_text(addr, method, path, cookie, &csrf, b"").await;
                if (s, &body) != (status, &expected_body) {
                    mismatches.push(format!(
                        "{method} {path}: expected {status} {expected_body}, got {s} {body}"
                    ));
                } else if status == 404 {
                    assert!(headers.contains("cache-control: no-store"));
                    if method == "HEAD" {
                        assert!(body.is_empty());
                    } else {
                        assert_eq!(j(&body), json!({"error": "not found"}));
                    }
                }
            }
        }
    }

    assert_eq!(queue(&rig).await[0]["id"], cal::MODEL);
    let (s, _, b) = raw_text(addr, "HEAD", QUEUE, ADMIN, &csrf, b"").await;
    assert_eq!((s, b.as_str()), (200, ""));
    assert_eq!(start(&rig, cal::MODEL, ADMIN, "{}").await.0, 400);

    for (path, status) in [
        (format!("{QUEUE}/"), 404),
        (format!("{start_path}/"), 503),
        (format!("{QUEUE}/{}/extra/start", cal::MODEL), 404),
        (format!("{start_path}/extra"), 404),
    ] {
        let (s, _, body) = raw_text(addr, "GET", &path, ADMIN, &csrf, b"").await;
        assert_eq!(s, status, "GET {path}: {body}");
        if status == 503 {
            assert_eq!(j(&body)["code"], "RUST_RESIDUAL_FALLBACKS_OWNED");
        }
    }

    assert!(mismatches.is_empty(), "{}", mismatches.join("\n"));
    let forwarded: Vec<_> = rig.core.seen().into_iter().map(|r| r.path).collect();
    assert_eq!(forwarded, [format!("{start_path}/")]);
}

async fn rig_with_loader_url(loader_url: String) -> Rig {
    let dir = tempfile::tempdir().unwrap();
    seed(dir.path());
    let core_up = upstream().await;
    core_up.set(core);
    let loader_up = upstream().await;
    loader_up.set(loader("all-gpus"));
    let (engine, mut env) = cal::native(dir.path(), true).await;
    let plan = dir.path().join("plan.json");
    std::fs::write(&plan, PLAN).unwrap();
    let bin = dir.path().join("ae-plan");
    std::fs::write(&bin, format!("#!/bin/sh\ncat '{}'\n", plan.display())).unwrap();
    std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    env.push(("NOEVIA_RUST_AUTOENGINE_PLAN", bin.display().to_string()));
    for (k, f) in [
        ("NOEVIA_RUST_AUTOENGINE_HW", "hw.json"),
        ("NOEVIA_RUST_AUTOENGINE_RULES", "rules.json"),
    ] {
        std::fs::write(dir.path().join(f), "{}").unwrap();
        env.push((k, dir.path().join(f).display().to_string()));
    }
    env.push((
        "NOEVIA_RUST_AUTOENGINE_CARDS_DIR",
        dir.path().join("cards").display().to_string(),
    ));
    env.push(("NOEVIA_RUST_AUTOENGINE_MODELS_PREFIX", "/models".into()));
    env.push(("NOEVIA_LEGACY_UPSTREAM", core_up.base()));
    env.push(("NOEVIA_PROJECT_STORE_TOKEN", STORE_TOKEN.into()));
    env.push(("MODEL_LOADER_URL", loader_url));
    env.push(("MODEL_LOADER_TOKEN", "qa-loader-token".into()));
    let front = front_env(dir.path(), true, &env).await;
    Rig {
        dir,
        front,
        loader: loader_up,
        core: core_up,
        _engine: engine,
    }
}

fn last_diag(rig: &Rig) -> noevia_server::autotune_queue_routes::QueueDiag {
    rig.front
        .app
        .config
        .autoengine
        .as_ref()
        .unwrap()
        .last_queue_diag()
        .expect("expected QueueDiag to be recorded")
}

fn assert_log_has_no_leaks(line: &str, forbidden: &[&str]) {
    let parsed: Value = serde_json::from_str(line).unwrap();
    let obj = parsed.as_object().unwrap();
    assert_eq!(obj["event"], "autotune_queue_diag");
    for needle in forbidden {
        assert!(
            !line.contains(needle),
            "diagnostic log line leaked forbidden text {needle:?}: {line}"
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn queue_diag_records_ok_and_hostname_without_changing_200_response() {
    use noevia_server::autotune_queue_routes::{QueueDiagBranch, QueueDiagErrorKind};

    // 1. Normal 200 via IP literal (127.0.0.1) -> dns_ms == 0, exact headers & JSON.
    let rig = rig("all-gpus").await;
    let (status, headers, body) = raw_text(rig.front.addr, "GET", QUEUE, ADMIN, "", b"").await;
    assert_eq!(status, 200, "{body}");
    assert!(headers.contains("cache-control: no-store"), "{headers}");
    assert!(
        headers.contains("content-type: application/json"),
        "{headers}"
    );
    let parsed = j(&body);
    assert_eq!(parsed["items"].as_array().unwrap().len(), 1);
    assert_eq!(parsed["items"][0]["id"], cal::MODEL);
    let diag = last_diag(&rig);
    assert_eq!(diag.status, 200);
    assert_eq!(diag.branch, QueueDiagBranch::Ok);
    assert_eq!(diag.error_kind, QueueDiagErrorKind::None);
    assert_eq!(diag.upstream_status, Some(200));
    assert_eq!(diag.dns_ms, 0, "IP literal skips DNS lookup");
    assert!(diag.connect_ms <= diag.total_ms);
    assert!(diag.request_ms <= diag.total_ms);
    assert!(!diag.should_log(), "fast 200 must not emit stderr noise");
    assert_log_has_no_leaks(
        &diag.format_log_line(),
        &["127.0.0.1", cal::MODEL, "qa-loader-token"],
    );

    // 2. Normal 200 via hostname (`localhost`) exercises live DNS + TCP connect path.
    let loader_up = upstream().await;
    loader_up.set(loader("all-gpus"));
    let host_url = format!("http://localhost:{}", loader_up.addr.port());
    let rig_host = rig_with_loader_url(host_url).await;
    let (status, body) = get(rig_host.front.addr, QUEUE, ADMIN).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["items"][0]["id"], cal::MODEL);
    let diag_host = last_diag(&rig_host);
    assert_eq!(diag_host.status, 200);
    assert_eq!(diag_host.branch, QueueDiagBranch::Ok);
    assert_eq!(diag_host.error_kind, QueueDiagErrorKind::None);
    assert_eq!(diag_host.upstream_status, Some(200));
    assert!(diag_host.dns_ms <= diag_host.total_ms);
    assert!(diag_host.connect_ms <= diag_host.total_ms);
    assert_log_has_no_leaks(
        &diag_host.format_log_line(),
        &["localhost", "127.0.0.1", cal::MODEL, "qa-loader-token"],
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn queue_diag_classifies_records_502_non200_and_parse_without_body_leaks() {
    use noevia_server::autotune_queue_routes::{QueueDiagBranch, QueueDiagErrorKind};

    let rig = rig("all-gpus").await;

    // 1. Upstream 503 with sensitive text/hostname/IP in response body.
    rig.loader.set(|_| {
        reply(
            "503 Service Unavailable",
            r#"{"detail":"CANARY_503_BODY_SECRET secret-loader.invalid 127.0.0.1"}"#,
        )
    });
    let (status, body) = get(rig.front.addr, QUEUE, ADMIN).await;
    assert_eq!(status, 502);
    assert_eq!(
        body["error"],
        "The model management service did not answer."
    );
    let diag = last_diag(&rig);
    assert_eq!(diag.status, 502);
    assert_eq!(diag.branch, QueueDiagBranch::Records);
    assert_eq!(diag.error_kind, QueueDiagErrorKind::Non200);
    assert_eq!(diag.upstream_status, Some(503));
    assert_eq!(diag.dns_ms, 0);
    assert_eq!(diag.tuner_ms, 0);
    assert!(diag.connect_ms <= diag.total_ms);
    assert!(diag.should_log());
    let line = diag.format_log_line();
    let parsed = j(&line);
    assert_eq!(parsed["branch"], "records");
    assert_eq!(parsed["error_kind"], "non_200");
    assert_eq!(parsed["upstream_status"], 503);
    assert_log_has_no_leaks(
        &line,
        &[
            "CANARY_503_BODY_SECRET",
            "secret-loader.invalid",
            "127.0.0.1",
            "model management",
        ],
    );

    // 2. Upstream 200 with malformed JSON body.
    rig.loader
        .set(|_| reply("200 OK", "not-json CANARY_MALFORMED_BODY"));
    let (status, body) = get(rig.front.addr, QUEUE, ADMIN).await;
    assert_eq!(status, 502);
    assert_eq!(
        body["error"],
        "The model management service did not answer."
    );
    let diag = last_diag(&rig);
    assert_eq!(diag.status, 502);
    assert_eq!(diag.branch, QueueDiagBranch::Records);
    assert_eq!(diag.error_kind, QueueDiagErrorKind::Parse);
    assert_eq!(diag.upstream_status, Some(200));
    assert!(diag.should_log());
    let line = diag.format_log_line();
    assert_log_has_no_leaks(&line, &["CANARY_MALFORMED_BODY", "not-json", "127.0.0.1"]);

    // 3. Upstream 200 with JSON missing `items` array.
    rig.loader
        .set(|_| reply("200 OK", r#"{"items":"CANARY_WRONG_SHAPE"}"#));
    let (status, _) = get(rig.front.addr, QUEUE, ADMIN).await;
    assert_eq!(status, 502);
    let diag = last_diag(&rig);
    assert_eq!(diag.branch, QueueDiagBranch::Records);
    assert_eq!(diag.error_kind, QueueDiagErrorKind::Parse);
    assert_eq!(diag.upstream_status, Some(200));
    assert_log_has_no_leaks(&diag.format_log_line(), &["CANARY_WRONG_SHAPE"]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn queue_diag_separates_dns_failure_and_tcp_connect_refused() {
    use noevia_server::autotune_queue_routes::{QueueDiagBranch, QueueDiagErrorKind};

    // 1. TCP connect refused on a closed loopback port (IP literal -> dns_ms == 0).
    let closed = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let closed_addr = closed.local_addr().unwrap();
    drop(closed);
    let rig_refused = rig_with_loader_url(format!("http://{closed_addr}")).await;
    let (status, body) = get(rig_refused.front.addr, QUEUE, ADMIN).await;
    assert_eq!(status, 502);
    assert_eq!(
        body["error"],
        "The model management service did not answer."
    );
    let diag_refused = last_diag(&rig_refused);
    assert_eq!(diag_refused.status, 502);
    assert_eq!(diag_refused.branch, QueueDiagBranch::Records);
    assert_eq!(diag_refused.error_kind, QueueDiagErrorKind::ConnectFailed);
    assert_eq!(diag_refused.upstream_status, None);
    assert_eq!(diag_refused.dns_ms, 0);
    assert_eq!(diag_refused.request_ms, 0);
    assert_eq!(diag_refused.tuner_ms, 0);
    assert!(diag_refused.connect_ms <= diag_refused.total_ms);
    assert!(diag_refused.should_log());
    let line_refused = diag_refused.format_log_line();
    assert_eq!(j(&line_refused)["error_kind"], "connect_failed");
    assert_log_has_no_leaks(
        &line_refused,
        &[&closed_addr.to_string(), "127.0.0.1", "refused"],
    );

    // 2. DNS lookup failure on RFC 2606 `.invalid` host -> DnsFailed, connect_ms == 0.
    let bad_host = "nonexistent-autotune-queue-diag.invalid";
    let rig_dns = rig_with_loader_url(format!("http://{bad_host}:18080")).await;
    let (status, body) = get(rig_dns.front.addr, QUEUE, ADMIN).await;
    assert_eq!(status, 502);
    assert_eq!(
        body["error"],
        "The model management service did not answer."
    );
    let diag_dns = last_diag(&rig_dns);
    assert_eq!(diag_dns.status, 502);
    assert_eq!(diag_dns.branch, QueueDiagBranch::Records);
    assert_eq!(diag_dns.error_kind, QueueDiagErrorKind::DnsFailed);
    assert_eq!(diag_dns.upstream_status, None);
    assert_eq!(diag_dns.connect_ms, 0);
    assert_eq!(diag_dns.request_ms, 0);
    assert_eq!(diag_dns.tuner_ms, 0);
    assert!(diag_dns.dns_ms <= diag_dns.total_ms);
    assert!(diag_dns.should_log());
    let line_dns = diag_dns.format_log_line();
    assert_eq!(j(&line_dns)["error_kind"], "dns_failed");
    assert_log_has_no_leaks(&line_dns, &[bad_host, "18080"]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn queue_diag_records_tuner_queue_502_branch_without_message_text() {
    use noevia_server::autotune_queue_routes::{QueueDiagBranch, QueueDiagErrorKind};
    use std::sync::atomic::Ordering;

    let rig = rig("all-gpus").await;

    // 1. Router returns 502 on `/models` while model-manager `/api/v1/setups` succeeds.
    rig._engine.down.store(true, Ordering::SeqCst);
    let (status, body) = get(rig.front.addr, QUEUE, ADMIN).await;
    assert_eq!(status, 502);
    assert_eq!(body["error"], "The model server is not responding.");
    let diag = last_diag(&rig);
    assert_eq!(diag.status, 502);
    assert_eq!(diag.branch, QueueDiagBranch::TunerQueue);
    assert_eq!(diag.error_kind, QueueDiagErrorKind::RouterUnavailable);
    assert_eq!(diag.upstream_status, Some(502));
    assert_eq!(diag.dns_ms, 0);
    assert!(diag.tuner_ms <= diag.total_ms);
    assert!(diag.should_log());
    let line = diag.format_log_line();
    let parsed = j(&line);
    assert_eq!(parsed["branch"], "tuner_queue");
    assert_eq!(parsed["error_kind"], "router_unavailable");
    assert_eq!(parsed["upstream_status"], 502);
    assert_log_has_no_leaks(
        &line,
        &[
            "The model server is not responding.",
            "model server",
            "127.0.0.1",
            cal::MODEL,
        ],
    );

    // 2. Router recovers, but duplicate section in models.ini trips hands-off guards.
    rig._engine.down.store(false, Ordering::SeqCst);
    let ini_path = rig.dir.path().join("models.ini");
    let dup = format!("{}\n[synth]\nmodel = /models/{}\n", cal::INI, cal::FILE);
    std::fs::write(&ini_path, dup).unwrap();
    let (status, body) = get(rig.front.addr, QUEUE, ADMIN).await;
    assert_eq!(status, 502);
    assert_eq!(
        body["error"],
        "Duplicate preset sections require operator repair"
    );
    let diag_guards = last_diag(&rig);
    assert_eq!(diag_guards.status, 502);
    assert_eq!(diag_guards.branch, QueueDiagBranch::TunerQueue);
    assert_eq!(diag_guards.error_kind, QueueDiagErrorKind::GuardsFailed);
    assert_eq!(diag_guards.upstream_status, None);
    assert!(diag_guards.should_log());
    let line_guards = diag_guards.format_log_line();
    assert_eq!(j(&line_guards)["branch"], "tuner_queue");
    assert_eq!(j(&line_guards)["error_kind"], "guards_failed");
    assert_log_has_no_leaks(
        &line_guards,
        &[
            "Duplicate preset sections",
            "operator repair",
            "synth",
            "127.0.0.1",
        ],
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn queue_diag_records_403_on_diary_tainted_egress_refusal() {
    use axum::body::Body;
    use axum::http::Request;
    use noevia_server::autotune_queue_routes::{self, QueueDiagBranch, QueueDiagErrorKind};
    use noevia_server::egress::{self, EgressContext};

    let rig = rig_with_loader_url("http://1.1.1.1:18080".into()).await;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64;
    rig.front
        .app
        .hermes_diary_bridge
        .test_set_tenant_taint_times_for_verification(
            rig.dir.path(),
            A,
            now,
            now + noevia_server::hermes_diary_bridge::MIN_TAINT_CLEAR_WAIT_MS,
        );

    // 1. Full front HTTP stack refuses tainted external queue request with 403.
    let (status, body) = get(rig.front.addr, QUEUE, ADMIN).await;
    assert_eq!(status, 403, "{body}");
    assert_eq!(body["code"], "diary_tainted_external_refused");

    // 2. When taint activates by the time `autotune_queue_routes::serve` calls `timed_get_capped`,
    //    `egress` marks `was_taint_refused()` (causing `lib.rs` to serve 403) and `QueueDiag`
    //    records & logs `status: 403` with `error_kind: "egress_refused"` and zero leaks.
    let ctx = EgressContext::for_tenant(&rig.front.app, A);
    let req = Request::builder()
        .method("GET")
        .uri(QUEUE)
        .header("cookie", ADMIN)
        .body(Body::empty())
        .unwrap();
    let _resp = egress::scope_context(
        ctx.clone(),
        autotune_queue_routes::serve(&rig.front.app, req, QUEUE.to_owned()),
    )
    .await;
    assert!(
        ctx.was_taint_refused(),
        "expected timed_get_capped to mark ctx.was_taint_refused() for lib.rs 403 override"
    );

    let diag = last_diag(&rig);
    assert_eq!(diag.status, 403);
    assert_eq!(diag.branch, QueueDiagBranch::Records);
    assert_eq!(diag.error_kind, QueueDiagErrorKind::EgressRefused);
    assert_eq!(diag.upstream_status, None);
    assert_eq!(diag.dns_ms, 0);
    assert_eq!(diag.connect_ms, 0);
    assert_eq!(diag.request_ms, 0);
    assert_eq!(diag.tuner_ms, 0);
    assert!(diag.should_log());

    let line = diag.format_log_line();
    let parsed = j(&line);
    assert_eq!(parsed["status"], 403);
    assert_eq!(parsed["branch"], "records");
    assert_eq!(parsed["error_kind"], "egress_refused");
    assert_log_has_no_leaks(
        &line,
        &["1.1.1.1", "18080", "diary_tainted_external_refused"],
    );
}
