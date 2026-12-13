//! Integration tests for noevia-server local-context compaction rule (owner rule 2026-12-13):
//! - `chat_prepare_native::engine_health` reads `hard_ctx` from router `/models` `status.args`
//!   (`--ctx-size`, `-c`, `--ctx-size 0` -> `meta.n_ctx_train`) when `/props` omits `n_ctx`.
//! - Preset thresholds computed dynamically from reported `hard_ctx` (32K / 128K / 262K / 1M)
//!   with safe fallback (8192) when unknown; zero model names in code.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::Arc;

use bytes::Bytes;
use context_fit::{extract_hard_ctx_from_model_entry, resolve_hard_ctx, CompactionPolicy};
use http_body_util::Full;
use hyper::body::Incoming;
use hyper::service::service_fn;
use hyper::{Request, Response, StatusCode};
use hyper_util::rt::TokioIo;
use js_json::JValue;
use noevia_server::chat_prepare_native;
use noevia_server::config::Config;
use tokio::net::TcpListener;

async fn spawn_mock_router(
    models_body: serde_json::Value,
    props_body: serde_json::Value,
) -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let models_json = Arc::new(models_body.to_string());
    let props_json = Arc::new(props_body.to_string());
    tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                break;
            };
            let models_json = Arc::clone(&models_json);
            let props_json = Arc::clone(&props_json);
            tokio::spawn(async move {
                let svc = service_fn(move |req: Request<Incoming>| {
                    let models_json = Arc::clone(&models_json);
                    let props_json = Arc::clone(&props_json);
                    async move {
                        let path = req.uri().path();
                        let (status, body) = if path == "/models" {
                            (StatusCode::OK, models_json.as_str().to_owned())
                        } else if path == "/props" {
                            (StatusCode::OK, props_json.as_str().to_owned())
                        } else {
                            (StatusCode::NOT_FOUND, "{}".to_owned())
                        };
                        Ok::<_, std::convert::Infallible>(
                            Response::builder()
                                .status(status)
                                .header("content-type", "application/json")
                                .body(Full::new(Bytes::from(body)))
                                .unwrap(),
                        )
                    }
                });
                let _ = hyper::server::conn::http1::Builder::new()
                    .serve_connection(TokioIo::new(stream), svc)
                    .await;
            });
        }
    });
    addr
}

fn app_for_router(router_addr: SocketAddr, data_dir: &std::path::Path) -> Arc<noevia_server::App> {
    let mut env = HashMap::new();
    env.insert("UI_DATA_DIR", data_dir.to_string_lossy().into_owned());
    env.insert("MODEL_MANAGER_KIND", "llamacpp".to_owned());
    env.insert("INFERENCE_BASE_URL", format!("http://{router_addr}"));
    env.insert("NOEVIA_LEGACY_UPSTREAM", "http://127.0.0.1:1".to_owned());
    noevia_server::App::new(Config::from_lookup(|k| env.get(k).cloned()).unwrap())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn engine_health_reads_ctx_size_from_router_models_args_for_presets_and_fallback() {
    let dir = tempfile::tempdir().unwrap();
    let models = serde_json::json!({
        "data": [
            {
                "id": "preset-32k",
                "status": { "value": "loaded", "args": ["--ctx-size", "32768"] }
            },
            {
                "id": "preset-128k",
                "status": { "value": "loaded", "args": ["-c", "131072"] }
            },
            {
                "id": "preset-262k",
                "status": { "value": "loaded", "args": ["--ctx-size=262144"] }
            },
            {
                "id": "preset-1m",
                "status": { "value": "loaded", "args": ["--ctx-size", "1048576"] }
            },
            {
                "id": "preset-native-zero",
                "status": { "value": "loaded", "args": ["--ctx-size", "0"] },
                "meta": { "n_ctx_train": 131072 }
            },
            {
                "id": "preset-unknown",
                "status": { "value": "loaded", "args": ["--flash-attn"] }
            }
        ]
    });
    // /props returns ok without default_generation_settings.n_ctx, forcing /models args resolution.
    let props = serde_json::json!({ "total_slots": 1 });
    let addr = spawn_mock_router(models, props).await;
    let app = app_for_router(addr, dir.path());

    let health = chat_prepare_native::engine_health(&app).await.unwrap();
    let JValue::Arr(rows) = health.get("all_models_loaded") else {
        panic!("expected all_models_loaded array");
    };

    let policy_for = |name: &str| {
        let row = rows
            .iter()
            .find(|r| r.get("model_name").as_str() == Some(name))
            .unwrap();
        let hard = resolve_hard_ctx(extract_hard_ctx_from_model_entry(row));
        CompactionPolicy::for_hard_ctx(hard)
    };

    let p32 = policy_for("preset-32k");
    assert_eq!((p32.hard_ctx, p32.threshold), (32_768, 19_660));

    let p128 = policy_for("preset-128k");
    assert_eq!(
        (p128.hard_ctx, p128.threshold, p128.reserve),
        (131_072, 98_304, 32_768)
    );

    let p262 = policy_for("preset-262k");
    assert_eq!(
        (p262.hard_ctx, p262.threshold, p262.reserve),
        (262_144, 229_376, 32_768)
    );

    let p1m = policy_for("preset-1m");
    assert_eq!(
        (p1m.hard_ctx, p1m.threshold, p1m.reserve),
        (1_048_576, 300_000, 125_830)
    );

    let pzero = policy_for("preset-native-zero");
    assert_eq!((pzero.hard_ctx, pzero.threshold), (131_072, 98_304));

    let punk = policy_for("preset-unknown");
    assert_eq!((punk.hard_ctx, punk.threshold), (8_192, 4_915));
}

#[tokio::test]
async fn props_failure_after_successful_read_keeps_earlier_threshold() {
    let dir = tempfile::tempdir().unwrap();
    let models = serde_json::json!({
        "data": [
            {
                "id": "preset-c2-cache",
                "status": { "value": "loaded" }
            }
        ]
    });
    let props_ok = serde_json::json!({
        "default_generation_settings": { "n_ctx": 131_072 },
        "total_slots": 1
    });
    let addr1 = spawn_mock_router(models.clone(), props_ok).await;
    let app1 = app_for_router(addr1, dir.path());
    let h1 = chat_prepare_native::engine_health(&app1).await.unwrap();
    let JValue::Arr(rows1) = h1.get("all_models_loaded") else {
        panic!("expected all_models_loaded array");
    };
    let p1 = CompactionPolicy::for_hard_ctx(resolve_hard_ctx(extract_hard_ctx_from_model_entry(
        &rows1[0],
    )));
    assert_eq!((p1.hard_ctx, p1.threshold), (131_072, 98_304));

    // Now /props omits n_ctx (simulating a transient /props failure).
    let props_missing = serde_json::json!({ "total_slots": 1 });
    let addr2 = spawn_mock_router(models, props_missing).await;
    let app2 = app_for_router(addr2, dir.path());
    let h2 = chat_prepare_native::engine_health(&app2).await.unwrap();
    let JValue::Arr(rows2) = h2.get("all_models_loaded") else {
        panic!("expected all_models_loaded array");
    };
    let p2 = CompactionPolicy::for_hard_ctx(resolve_hard_ctx(extract_hard_ctx_from_model_entry(
        &rows2[0],
    )));
    assert_eq!(
        (p2.hard_ctx, p2.threshold),
        (131_072, 98_304),
        "a /props failure after a successful read must keep the earlier hard_ctx and threshold T"
    );
}
