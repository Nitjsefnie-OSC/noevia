//! A Diary lock and the inference gate. A binary with one test: work without a context asks every server
//! alive in the process what is local, so a second one here would blur the answer. Synthetic data only.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]
#[path = "gdrive_support/mod.rs"]
mod support;
use axum::{body::Body, extract::Request, response::Response};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use support::*;

/// The live fault of 2026-12-23: a chat's lease was given back by a task that knows no caller. With a lock on
/// file that call was refused, the gate freed the lease only when it went idle, and the next message waited
/// up to 25 seconds.
#[tokio::test]
async fn a_lease_is_given_back_at_once_under_a_diary_lock_and_outside_names_stay_refused() {
    let seen: Arc<Mutex<Vec<String>>> = Arc::default();
    let log = Arc::clone(&seen);
    let gate = axum::Router::new().fallback(move |r: Request<Body>| {
        let log = Arc::clone(&log);
        async move {
            let path = r.uri().path().to_owned();
            log.lock().unwrap().push(format!("{} {path}", r.method()));
            let granted = format!(
                "event: granted\ndata: {{\"lease\":\"{}\"}}\n\n",
                "a".repeat(32)
            );
            let reply = Response::builder().header("content-type", "text/event-stream");
            reply.body(Body::from(granted)).unwrap()
        }
    });
    let listener = tokio::net::TcpListener::bind("[::1]:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move { axum::serve(listener, gate).await });

    let d = tempfile::tempdir().unwrap();
    let _db = seed(d.path());
    diary_lock(d.path(), false);
    // The engine by a name of its own, as in the deployment: only the server's settings say it is local.
    let env = [
        ("NOEVIA_DIARY_TAINT_SCOPE", "token".to_string()),
        ("MODEL_MANAGER_KIND", "llamacpp".into()),
        (
            "INFERENCE_BASE_URL",
            format!("http://ip6-localhost:{port}/v1"),
        ),
    ];
    let f = front(d.path(), "http://127.0.0.1:9", &env).await;
    let gate = Arc::clone(f.app.config.maint.gate.as_ref().unwrap());
    let lease = gate.lease("qa-model").await.unwrap().unwrap();
    drop(lease);
    for _ in 0..40 {
        if seen.lock().unwrap().len() > 1 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let want = [
        "POST /gate/v1/leases".to_string(),
        format!("DELETE /gate/v1/leases/{}", "a".repeat(32)),
    ];
    assert_eq!(*seen.lock().unwrap(), want);

    let outside = noevia_server::egress::lookup_host("qa-outside.example", 443).await;
    let refused = outside.unwrap_err();
    assert_eq!(
        refused.kind(),
        std::io::ErrorKind::PermissionDenied,
        "{refused}"
    );
}
