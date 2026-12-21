//! noevia#4178: strict client path allow-list (always on) and optional lane-token enforcement
//! (`INFERENCE_GATE_REQUIRE_TOKEN=1`, default off).
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

mod support;

use support::*;

const CODE: &str = "route-code";
const SMART: &str = "route-smart";
const USER_SECRET: &str = "synthetic-user-lane-secret";
const AGENT_SECRET: &str = "synthetic-agent-lane-secret";
const HERMES_SECRET: &str = "synthetic-hermes-lane-secret";

fn router_saw_path(router: &FakeRouter, path: &str) -> bool {
    router
        .state
        .lock()
        .unwrap()
        .seen_headers
        .iter()
        .any(|(p, _)| p == path)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn non_allowlisted_paths_return_403_and_never_reach_router() {
    let router = FakeRouter::start(
        &[(CODE, St::Loaded, false), (SMART, St::Unloaded, false)],
        FakeConfig::default(),
    )
    .await;
    // Default config (require_token = false): path allow-list is ALWAYS ON.
    let gate = start_gate(test_config(router.url())).await;

    let blocked_gets = [
        "/slots",
        "/slots?model=route-code",
        "/slots?model=route-code&autoload=false",
        "/slots/0",
        "/props?model=route-code",
        "/props?model=route-smart&autoload=true",
        "/props?model=route-smart&autoload=1&autoload=false",
        "/metrics?model=route-code",
        "/metrics?model=route-smart&autoload=1",
        "/lora-adapters?model=route-code&autoload=false",
        "/v1/stream",
        "/v1/stream?conv_id=abc&from=1",
        "/",
        "/v1/chat/completions",
    ];
    for path in blocked_gets {
        let r = client().get(gate.url(path)).send().await.unwrap();
        assert_eq!(r.status().as_u16(), 403, "GET {path}");
        assert_eq!(
            r.headers()
                .get("x-noevia-gate-refusal")
                .and_then(|v| v.to_str().ok()),
            Some("path_not_allowed"),
            "GET {path}"
        );
        assert_eq!(json_of(r).await["error"]["code"], "path_not_allowed");
    }

    let blocked_posts: &[(&str, &str)] = &[
        ("/slots/0?action=save", "{}"),
        ("/slots/ssd-kv/purge", ""),
        ("/slots/ssd-kv/purge", "{}"),
        ("/props", r#"{"default_generation_settings":{}}"#),
        ("/models", ""),
        ("/models", "   "),
        ("/completion", r#"{"prompt":"hi"}"#),
        ("/v1/completions", r#"{"model":"route-code","prompt":"hi"}"#),
        ("/apply-template", r#"{"messages":[]}"#),
        ("/health", ""),
    ];
    for (path, body) in blocked_posts {
        let r = client()
            .post(gate.url(path))
            .body((*body).to_owned())
            .send()
            .await
            .unwrap();
        assert_eq!(r.status().as_u16(), 403, "POST {path}");
        assert_eq!(json_of(r).await["error"]["code"], "path_not_allowed");
    }

    // DELETE /v1/stream is dropped (403).
    let del_stream = client()
        .delete(gate.url("/v1/stream?conv_id=abc"))
        .send()
        .await
        .unwrap();
    assert_eq!(del_stream.status().as_u16(), 403);
    assert_eq!(
        json_of(del_stream).await["error"]["code"],
        "path_not_allowed"
    );

    // Non-empty POST /models with invalid/missing/hostile checkpoint or extra fields returns 400
    // and never reaches the router.
    let over_256 = format!(r#"{{"model":"a/{}"}}"#, "b".repeat(255));
    for bad_body in [
        "{}",
        r#"{"model":"https://evil.example/model.gguf"}"#,
        r#"{"model":"../x"}"#,
        r#"{"model":"owner/../x"}"#,
        r#"{"model":"-a/b"}"#,
        r#"{"model":"a./b"}"#,
        r#"{"model":"a/b-"}"#,
        r#"{"model":"owner/repo with spaces"}"#,
        r#"{"model":"org/synthetic:Q4","extra":"nope"}"#,
        over_256.as_str(),
    ] {
        let bad_pull = client()
            .post(gate.url("/models"))
            .body(bad_body.to_owned())
            .send()
            .await
            .unwrap();
        assert_eq!(bad_pull.status().as_u16(), 400, "POST /models {bad_body}");
        assert_eq!(
            json_of(bad_pull).await["error"]["code"],
            "invalid_model",
            "POST /models {bad_body}"
        );
    }
    assert!(
        router.state.lock().unwrap().download_bodies.is_empty(),
        "hostile POST /models must never reach router"
    );

    assert_eq!(router.loads_of(SMART), 0);
    for p in [
        "/slots",
        "/slots/0",
        "/slots/ssd-kv/purge",
        "/completion",
        "/v1/completions",
        "/apply-template",
        "/v1/stream",
    ] {
        assert!(!router_saw_path(&router, p), "router saw {p}");
    }
    assert!(!router_saw_path(&router, "/props"));
    assert!(!router_saw_path(&router, "/metrics"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn raw_http_method_case_trailing_slash_absolute_form_and_override_are_handled() {
    let router = FakeRouter::start(&[(CODE, St::Loaded, false)], FakeConfig::default()).await;
    let gate = start_gate(test_config(router.url())).await;

    for (label, req, want) in [
        (
            "lowercase get",
            "get /models HTTP/1.1\r\nhost: gate\r\nconnection: close\r\n\r\n",
            "403",
        ),
        (
            "mixed case Get",
            "Get /models HTTP/1.1\r\nhost: gate\r\nconnection: close\r\n\r\n",
            "403",
        ),
        (
            "lowercase post",
            "post /v1/chat/completions HTTP/1.1\r\nhost: gate\r\ncontent-length: 2\r\nconnection: close\r\n\r\n{}",
            "403",
        ),
        (
            "mixed case Post",
            "Post /v1/chat/completions HTTP/1.1\r\nhost: gate\r\ncontent-length: 2\r\nconnection: close\r\n\r\n{}",
            "403",
        ),
        (
            "trailing slash chat",
            "POST /v1/chat/completions/ HTTP/1.1\r\nhost: gate\r\ncontent-length: 2\r\nconnection: close\r\n\r\n{}",
            "400",
        ),
        (
            "trailing slash slots",
            "GET /slots/ HTTP/1.1\r\nhost: gate\r\nconnection: close\r\n\r\n",
            "400",
        ),
    ] {
        let answer = raw(gate.addr, req.as_bytes(), 2_000).await;
        let line = answer.lines().next().unwrap_or("");
        assert!(line.contains(want), "{label}: expected {want}, got {line}");
    }

    // Absolute-form URI (forward proxy probe): refused or never reaches router /slots.
    let abs = raw(
        gate.addr,
        b"GET http://evil.example/slots HTTP/1.1\r\nhost: evil.example\r\nconnection: close\r\n\r\n",
        2_000,
    )
    .await;
    let abs_line = abs.lines().next().unwrap_or("");
    assert!(
        abs_line.contains("400") || abs_line.contains("403"),
        "absolute-form URI: {abs_line}"
    );
    assert!(!router_saw_path(&router, "/slots"));

    // X-HTTP-Method-Override cannot turn GET /models into DELETE /models.
    let r = client()
        .get(gate.url("/models?model=route-code"))
        .header("x-http-method-override", "DELETE")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status().as_u16(), 200);
    assert!(
        !router
            .events()
            .iter()
            .any(|e| matches!(e, Event::Delete(_))),
        "override must not delete model"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn strict_off_allows_head_metrics_downloads_tokenize_load_unload_and_delete() {
    let router = FakeRouter::start(
        &[(CODE, St::Loaded, false), (SMART, St::Unloaded, false)],
        FakeConfig::default(),
    )
    .await;
    let gate = start_gate(test_config(router.url())).await;

    // HEAD on allow-listed GET endpoints + plain GET /metrics.
    for path in [
        "/health",
        "/models",
        "/v1/models",
        "/models/sse",
        "/props",
        "/metrics",
        "/props?model=route-code&autoload=false",
        "/metrics?model=route-code&autoload=false",
    ] {
        let r = client().head(gate.url(path)).send().await.unwrap();
        assert_eq!(r.status().as_u16(), 200, "HEAD {path}");
    }
    let m = client().get(gate.url("/metrics")).send().await.unwrap();
    assert_eq!(m.status().as_u16(), 200);
    let sse = client().get(gate.url("/models/sse")).send().await.unwrap();
    assert_eq!(sse.status().as_u16(), 200);

    // POST /tokenize works for calibration/autotune.
    let tok = client()
        .post(gate.url("/tokenize"))
        .body(format!(r#"{{"model":"{CODE}","content":"hello world"}}"#))
        .send()
        .await
        .unwrap();
    assert_eq!(tok.status().as_u16(), 200);
    assert_eq!(json_of(tok).await["tokens"].as_array().unwrap().len(), 4);

    // POST /models with valid {model} passes through (download, no switch).
    let pull = client()
        .post(gate.url("/models"))
        .body(r#"{"model":"org/synthetic:Q4"}"#)
        .send()
        .await
        .unwrap();
    assert_eq!(pull.status().as_u16(), 404, "forwarded to FakeRouter");

    // POST /models/unload + POST /models/load + DELETE /models?model= work with strict off.
    let u = client()
        .post(gate.url("/models/unload"))
        .body(format!(r#"{{"model":"{CODE}"}}"#))
        .send()
        .await
        .unwrap();
    assert_eq!(u.status().as_u16(), 200);
    let l = client()
        .post(gate.url("/models/load"))
        .body(format!(r#"{{"model":"{SMART}"}}"#))
        .send()
        .await
        .unwrap();
    assert_eq!(l.status().as_u16(), 200);
    let d = client()
        .delete(gate.url(&format!("/models?model={SMART}")))
        .send()
        .await
        .unwrap();
    assert_eq!(d.status().as_u16(), 200);
    assert!(router.events().contains(&Event::Delete(SMART.into())));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn require_token_refuses_unauthenticated_before_buffering_and_counts_refusals() {
    let router = FakeRouter::start(
        &[(CODE, St::Loaded, false), (SMART, St::Unloaded, false)],
        FakeConfig {
            download_ok: true,
            ..FakeConfig::default()
        },
    )
    .await;
    let mut cfg = test_config(router.url());
    cfg.user_token = Some(USER_SECRET.into());
    cfg.agent_token = Some(AGENT_SECRET.into());
    cfg.hermes_agent_token = Some(HERMES_SECRET.into());
    cfg.max_body_bytes = 512;
    cfg.require_token = true;
    let gate = start_gate(cfg).await;

    // LOW 8: oversized unauthenticated POST is rejected 401 BEFORE read_body (never 413).
    let big_body = format!(r#"{{"model":"{CODE}","pad":"{}"}}"#, "x".repeat(2048));
    let r = client()
        .post(gate.url("/v1/chat/completions"))
        .body(big_body)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status().as_u16(), 401);
    assert_eq!(json_of(r).await["error"]["code"], "token_required");

    // Wrong token and duplicate token header are both refused 401.
    let r = client()
        .post(gate.url("/v1/chat/completions"))
        .header("x-noevia-class-token", "wrong-secret-value")
        .body(chat_body(CODE, 1, 10))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status().as_u16(), 401);
    let r = client()
        .post(gate.url("/v1/chat/completions"))
        .header("x-noevia-class-token", USER_SECRET)
        .header("x-noevia-class-token", AGENT_SECRET)
        .body(chat_body(CODE, 1, 10))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status().as_u16(), 401);

    for (method, path, body) in [
        ("POST", "/v1/chat/completions", "{}"),
        (
            "POST",
            "/v1/embeddings",
            r#"{"model":"route-code","input":"hi"}"#,
        ),
        (
            "POST",
            "/tokenize",
            r#"{"model":"route-code","content":"hi"}"#,
        ),
        ("POST", "/models", r#"{"model":"org/synthetic:Q4"}"#),
        ("GET", "/models/sse", ""),
        ("POST", "/models/load", r#"{"model":"route-smart"}"#),
        ("POST", "/models/unload", r#"{"model":"route-code"}"#),
        ("DELETE", "/models?model=route-code", ""),
        ("POST", "/gate/v1/leases", r#"{"model":"route-smart"}"#),
        ("GET", "/models?reload=1", ""),
        ("GET", "/v1/models?reload=1", ""),
    ] {
        let req = match method {
            "POST" => client().post(gate.url(path)).body(body.to_owned()),
            "DELETE" => client().delete(gate.url(path)),
            _ => client().get(gate.url(path)),
        };
        let r = req.send().await.unwrap();
        assert_eq!(r.status().as_u16(), 401, "{method} {path}");
        assert_eq!(
            json_of(r).await["error"]["code"],
            "token_required",
            "{method} {path}"
        );
    }
    assert_eq!(router.loads_of(SMART), 0);
    assert!(!router_saw_path(&router, "/v1/chat/completions"));
    assert!(!router_saw_path(&router, "/tokenize"));
    assert!(!router_saw_path(&router, "/models/load"));
    assert!(!router_saw_path(&router, "/models/unload"));
    assert!(!router_saw_path(&router, "/models/sse"));

    // Verify 401 refusal counter is surfaced on /gate/v1/status.
    let st = status(&gate).await;
    assert!(
        st["gate_refusals"]["token_required"].as_u64().unwrap_or(0) >= 14,
        "expected token_required counter in status: {st}"
    );

    // Read-only allow-listed routes stay reachable without a lane token.
    for path in [
        "/health",
        "/v1/models",
        "/models",
        "/props",
        "/metrics",
        "/props?model=route-code&autoload=false",
        "/metrics?model=route-code&autoload=false",
        "/gate/v1/health",
    ] {
        let r = client().get(gate.url(path)).send().await.unwrap();
        assert_eq!(r.status().as_u16(), 200, "GET {path}");
    }

    // Valid lane tokens (user, agent, hermes-agent) and admin token are admitted.
    for (hdr, secret) in [
        ("x-noevia-class-token", USER_SECRET),
        ("x-noevia-class-token", AGENT_SECRET),
        ("x-noevia-class-token", HERMES_SECRET),
        ("x-noevia-gate-admin", ADMIN),
    ] {
        let r = client()
            .post(gate.url("/v1/chat/completions"))
            .header(hdr, secret)
            .body(chat_body(CODE, 1, 10))
            .send()
            .await
            .unwrap();
        assert_eq!(r.status().as_u16(), 200, "{hdr}");
    }
    let tok = client()
        .post(gate.url("/tokenize"))
        .header("x-noevia-gate-admin", ADMIN)
        .body(format!(r#"{{"model":"{CODE}","content":"hi"}}"#))
        .send()
        .await
        .unwrap();
    assert_eq!(tok.status().as_u16(), 200);
    // In strict mode, downloads (`POST /models` and `GET /models/sse`) require the admin token
    // only: lane tokens (user/agent/hermes) are refused with 401 and never reach the router.
    for lane_secret in [USER_SECRET, AGENT_SECRET, HERMES_SECRET] {
        let dl_lane = client()
            .post(gate.url("/models"))
            .header("x-noevia-class-token", lane_secret)
            .body(r#"{"model":"org/synthetic:Q4"}"#)
            .send()
            .await
            .unwrap();
        assert_eq!(dl_lane.status().as_u16(), 401, "lane token on POST /models");
        let sse_lane = client()
            .get(gate.url("/models/sse"))
            .header("x-noevia-class-token", lane_secret)
            .send()
            .await
            .unwrap();
        assert_eq!(
            sse_lane.status().as_u16(),
            401,
            "lane token on GET /models/sse"
        );
    }
    assert!(
        router.state.lock().unwrap().download_bodies.is_empty(),
        "lane-token POST /models must never reach router"
    );

    // Admin token succeeds on POST /models and forwards a canonical rebuilt `{"model":...}` body.
    let dl_admin = client()
        .post(gate.url("/models"))
        .header("x-noevia-gate-admin", ADMIN)
        .body(r#" { "model" : "org/synthetic:Q4" } "#)
        .send()
        .await
        .unwrap();
    assert_eq!(dl_admin.status().as_u16(), 200);
    assert_eq!(
        router.state.lock().unwrap().download_bodies,
        vec![r#"{"model":"org/synthetic:Q4"}"#.to_string()]
    );

    let sse = client()
        .get(gate.url("/models/sse"))
        .header("x-noevia-gate-admin", ADMIN)
        .send()
        .await
        .unwrap();
    assert_eq!(sse.status().as_u16(), 200);
    let lease_resp = client()
        .post(gate.url("/gate/v1/leases"))
        .header("x-noevia-class-token", USER_SECRET)
        .body(format!(r#"{{"model":"{CODE}"}}"#))
        .send()
        .await
        .unwrap();
    assert_eq!(lease_resp.status().as_u16(), 200);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn strict_delete_requires_admin_and_keeps_gate_headers_off_the_upstream() {
    let router = FakeRouter::start(&[(SMART, St::Unloaded, false)], FakeConfig::default()).await;
    let mut cfg = test_config(router.url());
    cfg.user_token = Some(USER_SECRET.into());
    cfg.agent_token = Some(AGENT_SECRET.into());
    cfg.hermes_agent_token = Some(HERMES_SECRET.into());
    cfg.require_token = true;
    let gate = start_gate(cfg).await;
    let url = gate.url(&format!("/models?model={SMART}"));
    let http = client();
    for request in [
        http.delete(&url),
        http.delete(&url)
            .header("x-noevia-class-token", USER_SECRET),
        http.delete(&url)
            .header("x-noevia-class-token", AGENT_SECRET),
        http.delete(&url)
            .header("x-noevia-class-token", HERMES_SECRET),
        http.delete(&url)
            .header("x-noevia-gate-admin", "synthetic-wrong-admin"),
    ] {
        let reply = request.send().await.unwrap();
        assert_eq!(reply.status().as_u16(), 401);
        assert_eq!(json_of(reply).await["error"]["code"], "token_required");
    }
    assert!(!router.events().contains(&Event::Delete(SMART.into())));

    let reply = http
        .delete(&url)
        .header("x-noevia-gate-admin", ADMIN)
        .send()
        .await
        .unwrap();
    assert_eq!(reply.status().as_u16(), 200);
    assert!(router.events().contains(&Event::Delete(SMART.into())));
    assert!(router
        .state
        .lock()
        .unwrap()
        .seen_headers
        .iter()
        .all(|(_, headers)| {
            !headers.contains_key("x-noevia-gate-admin")
                && !headers.contains_key("x-noevia-class-token")
        }));
}
