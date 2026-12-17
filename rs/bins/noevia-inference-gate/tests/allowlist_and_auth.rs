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
        "/models/sse",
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
        ("/models", r#"{"model":"org/repo:Q4"}"#),
        ("/completion", r#"{"prompt":"hi"}"#),
        ("/v1/completions", r#"{"model":"route-code","prompt":"hi"}"#),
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

    let del = client()
        .delete(gate.url("/models?model=route-code"))
        .send()
        .await
        .unwrap();
    assert_eq!(del.status().as_u16(), 403);
    assert_eq!(json_of(del).await["error"]["code"], "path_not_allowed");

    assert_eq!(router.loads_of(SMART), 0);
    for p in [
        "/slots",
        "/slots/0",
        "/slots/ssd-kv/purge",
        "/completion",
        "/v1/completions",
    ] {
        assert!(!router_saw_path(&router, p), "router saw {p}");
    }
    assert!(!router_saw_path(&router, "/props"));
    assert!(!router_saw_path(&router, "/metrics"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn require_token_refuses_unauthenticated_loads_runs_reloads_and_leases() {
    let router = FakeRouter::start(
        &[(CODE, St::Loaded, false), (SMART, St::Unloaded, false)],
        FakeConfig::default(),
    )
    .await;
    let mut cfg = test_config(router.url());
    cfg.user_token = Some(USER_SECRET.into());
    cfg.agent_token = Some(AGENT_SECRET.into());
    cfg.hermes_agent_token = Some(HERMES_SECRET.into());
    cfg.require_token = true;
    let gate = start_gate(cfg).await;

    // Unauthenticated requests that can load, unload, reload, lease, resume, stop, or run a model -> 401.
    let r = client()
        .post(gate.url("/v1/chat/completions"))
        .body(chat_body(CODE, 1, 10))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status().as_u16(), 401);
    assert_eq!(json_of(r).await["error"]["code"], "token_required");

    // Body without a model on POST /v1/chat/completions is still refused 401.
    let r = client()
        .post(gate.url("/v1/chat/completions"))
        .body("{}")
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
        (
            "POST",
            "/v1/embeddings",
            r#"{"model":"route-code","input":"hi"}"#,
        ),
        ("POST", "/models/load", r#"{"model":"route-smart"}"#),
        ("POST", "/models/unload", r#"{"model":"route-code"}"#),
        ("POST", "/gate/v1/leases", r#"{"model":"route-smart"}"#),
        ("GET", "/models?reload=1", ""),
        ("GET", "/v1/models?reload=1", ""),
        ("GET", "/v1/stream?conv_id=abc", ""),
        ("DELETE", "/v1/stream?conv_id=abc", ""),
        ("DELETE", "/v1/stream", ""),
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
    assert!(!router_saw_path(&router, "/models/load"));
    assert!(!router_saw_path(&router, "/models/unload"));

    // Read-only allow-listed routes stay reachable without a lane token.
    for path in [
        "/health",
        "/v1/models",
        "/models",
        "/props",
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

    // Valid token allows POST /gate/v1/leases too.
    let lease_resp = client()
        .post(gate.url("/gate/v1/leases"))
        .header("x-noevia-class-token", USER_SECRET)
        .body(format!(r#"{{"model":"{CODE}"}}"#))
        .send()
        .await
        .unwrap();
    assert_eq!(lease_resp.status().as_u16(), 200);
}
