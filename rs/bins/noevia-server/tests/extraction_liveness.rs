//! sbstndalton/noevia#2240: a request to the document service has no total deadline of minutes (a
//! large scan is slow with the service healthy), but a service that stops answering `/health` while
//! it holds the request is given up on within a few asks. Synthetic sidecars only.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

use noevia_server::extraction::HttpEngine;
use server_projects::extract::Engine;
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

/// The tests set the process environment (`DOCLING_BASE_URL`): one at a time.
static ENV: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

const PAGES: &str = r#"{"total":1,"pages":[{"number":1,"text":"Synthetic total 42","status":"native","method":"docling"}]}"#;

/// A service that accepts every connection. `/health` is answered at once with `health`'s status, or never;
/// `/extract` is answered with `PAGES` after `extract_after`, or never.
async fn service(health: Option<u16>, extract_after: Option<Duration>) -> String {
    service_with(health, r#"{"ranges":true}"#, extract_after).await
}

/// [`service`] whose `/health` answers `health_body`.
async fn service_with(
    health: Option<u16>,
    health_body: &'static str,
    extract_after: Option<Duration>,
) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        loop {
            let Ok((mut s, _)) = listener.accept().await else {
                return;
            };
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let mut chunk = [0u8; 65536];
                let (head, mut body) = loop {
                    let Ok(n) = s.read(&mut chunk).await else {
                        return;
                    };
                    if n == 0 {
                        return;
                    }
                    buf.extend_from_slice(&chunk[..n]);
                    if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                        break (
                            String::from_utf8_lossy(&buf[..i]).to_string(),
                            buf[i + 4..].to_vec(),
                        );
                    }
                };
                let path = head
                    .lines()
                    .next()
                    .and_then(|l| l.split(' ').nth(1))
                    .unwrap_or("")
                    .to_string();
                let len: usize = head
                    .lines()
                    .filter_map(|l| l.split_once(": "))
                    .find(|(k, _)| k.eq_ignore_ascii_case("content-length"))
                    .and_then(|(_, v)| v.parse().ok())
                    .unwrap_or(0);
                while body.len() < len {
                    match s.read(&mut chunk).await {
                        Ok(n) if n > 0 => body.extend_from_slice(&chunk[..n]),
                        _ => break,
                    }
                }
                let mut status = 200;
                let text = if path == "/health" {
                    let Some(code) = health else {
                        std::future::pending::<()>().await;
                        return;
                    };
                    status = code;
                    health_body.to_string()
                } else {
                    match extract_after {
                        Some(wait) => tokio::time::sleep(wait).await,
                        None => std::future::pending::<()>().await,
                    }
                    PAGES.to_string()
                };
                let resp = format!(
                    "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{text}",
                    text.len()
                );
                let _ = s.write_all(resp.as_bytes()).await;
            });
        }
    });
    url
}

async fn read(every: Duration, misses: u32) -> (Instant, Result<(), String>, bool) {
    let engine = HttpEngine::new(tokio::runtime::Handle::current(), None)
        .unwrap()
        .with_liveness(every, misses);
    let started = Instant::now();
    // A deadline of its own: with the watchdog gone the request waits for its 65-minute deadline.
    let (outcome, timed_out) = tokio::time::timeout(
        Duration::from_secs(60),
        tokio::task::spawn_blocking(move || {
            match engine.docling("a.pdf", b"%PDF-1.4 synthetic", false, None) {
                Ok(_) => (Ok(()), false),
                Err(e) => (Err(e.message), e.timed_out),
            }
        }),
    )
    .await
    .expect("the read must end within 60 s")
    .unwrap();
    (started, outcome, timed_out)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_service_that_holds_the_request_and_stops_answering_is_given_up_on_within_a_few_asks() {
    let _env = ENV.lock().await;
    let url = service(None, None).await;
    std::env::set_var("DOCLING_BASE_URL", &url);
    let (started, outcome, timed_out) = read(Duration::from_millis(200), 2).await;
    std::env::remove_var("DOCLING_BASE_URL");
    let message = outcome.expect_err("a wedged service is not an answer");
    // Two silent asks (200 ms apart, each waiting at most the interval), not the 65 minutes of the
    // request's own deadline.
    assert!(
        started.elapsed() < Duration::from_secs(10),
        "{:?}",
        started.elapsed()
    );
    assert!(timed_out);
    // Retryable (the queue takes it), and in words with no network error text.
    assert!(message.contains("unavailable"), "{message}");
    assert!(!message.contains("fetch failed"), "{message}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_service_that_keeps_answering_health_is_waited_for_beyond_the_asks() {
    let _env = ENV.lock().await;
    // The read takes 2 s, ten times the ask interval times two: a long scan on a healthy service.
    let url = service(Some(200), Some(Duration::from_secs(2))).await;
    std::env::set_var("DOCLING_BASE_URL", &url);
    let (started, outcome, _) = read(Duration::from_millis(200), 2).await;
    std::env::remove_var("DOCLING_BASE_URL");
    assert_eq!(outcome, Ok(()));
    assert!(started.elapsed() >= Duration::from_secs(2));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_proxys_502_on_health_is_not_a_live_service() {
    let _env = ENV.lock().await;
    let url = service(Some(502), None).await;
    std::env::set_var("DOCLING_BASE_URL", &url);
    let (started, outcome, _) = read(Duration::from_millis(200), 2).await;
    std::env::remove_var("DOCLING_BASE_URL");
    assert!(outcome.is_err(), "only a 2xx counts as alive");
    assert!(started.elapsed() < Duration::from_secs(10));
}

/// A service whose `/health` never answers, and whose `/extract` answers the moment the `n`th `/health` ask is in.
async fn answers_at_ask(n: usize) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let (asks, _) = tokio::sync::watch::channel(0usize);
    let asks = std::sync::Arc::new(asks);
    tokio::spawn(async move {
        loop {
            let Ok((mut s, _)) = listener.accept().await else {
                return;
            };
            let asks = std::sync::Arc::clone(&asks);
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let mut chunk = [0u8; 8192];
                while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
                    match s.read(&mut chunk).await {
                        Ok(read) if read > 0 => buf.extend_from_slice(&chunk[..read]),
                        _ => return,
                    }
                }
                if buf.starts_with(b"GET /health ") {
                    asks.send_modify(|seen| *seen += 1);
                    std::future::pending::<()>().await;
                }
                let mut seen = asks.subscribe();
                if seen.wait_for(|seen| *seen >= n).await.is_err() {
                    return;
                }
                let head = format!(
                    "HTTP/1.1 200 X\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                    PAGES.len()
                );
                let _ = s.write_all(head.as_bytes()).await;
                let _ = s.write_all(PAGES.as_bytes()).await;
                // The rest of the request is read, so closing cannot cut off the answer.
                while matches!(s.read(&mut chunk).await, Ok(read) if read > 0) {}
            });
        }
    });
    url
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_reply_that_arrives_during_the_last_ask_is_kept() {
    let _env = ENV.lock().await;
    // /health never answers, so the second ask is the final one: it ends the read when it runs out, two
    // seconds after it went out. The document reply is sent when that ask is in, not at a time of its own.
    let url = answers_at_ask(2).await;
    std::env::set_var("DOCLING_BASE_URL", &url);
    let (_, outcome, _) = read(Duration::from_secs(2), 2).await;
    std::env::remove_var("DOCLING_BASE_URL");
    assert_eq!(outcome, Ok(()), "a reply that came in is not thrown away");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn docling_bearer_key_is_sent_to_deployment_host() {
    let _guard = ENV.lock().await;
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let seen_srv = std::sync::Arc::clone(&seen);
    let srv = tokio::spawn(async move {
        for _ in 0..2 {
            let Ok((mut s, _)) = listener.accept().await else {
                return;
            };
            let seen_req = std::sync::Arc::clone(&seen_srv);
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let mut chunk = [0u8; 8192];
                let head = loop {
                    let Ok(n) = s.read(&mut chunk).await else {
                        return;
                    };
                    if n == 0 {
                        return;
                    }
                    buf.extend_from_slice(&chunk[..n]);
                    if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                        break String::from_utf8_lossy(&buf[..i]).to_string();
                    }
                };
                seen_req.lock().unwrap().push(head.clone());
                let body = if head.starts_with("GET /health ") {
                    r#"{"service":"docling","ranges":true,"rangedMaxBytes":100663296}"#
                } else {
                    PAGES
                };
                let reply = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = s.write_all(reply.as_bytes()).await;
            });
        }
    });

    let prev_url = std::env::var_os("DOCLING_BASE_URL");
    let prev_key = std::env::var_os("DOCLING_API_KEY");
    std::env::set_var("DOCLING_BASE_URL", &url);
    std::env::set_var("DOCLING_API_KEY", "synthetic-rust-docling-key");
    let handle = tokio::runtime::Handle::current();
    let result = tokio::task::spawn_blocking(move || {
        let engine = HttpEngine::new(handle, None).unwrap();
        let ranges = engine.docling_ranges(1024);
        let extracted = engine.docling("sample.pdf", b"%PDF-1.4", false, None);
        (ranges, extracted)
    })
    .await
    .unwrap();
    match prev_url {
        Some(v) => std::env::set_var("DOCLING_BASE_URL", v),
        None => std::env::remove_var("DOCLING_BASE_URL"),
    }
    match prev_key {
        Some(v) => std::env::set_var("DOCLING_API_KEY", v),
        None => std::env::remove_var("DOCLING_API_KEY"),
    }
    let _ = tokio::time::timeout(Duration::from_secs(2), srv).await;

    assert_eq!(result.0, Some(true));
    assert!(result.1.is_ok(), "{:?}", result.1);
    let headers = seen.lock().unwrap().clone();
    assert_eq!(headers.len(), 2, "{headers:?}");
    for head in &headers {
        assert!(
            head.to_ascii_lowercase()
                .contains("authorization: bearer synthetic-rust-docling-key"),
            "missing bearer header: {head}"
        );
    }
}

/// sbstndalton/noevia#2244: the service answers `/health`, but its worker heartbeat says the conversion
/// has made no progress for longer than `DOCLING_STALL_SECONDS`: the request is given up on at the next
/// ask, not held for the request's 65-minute deadline.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_live_front_whose_worker_made_no_progress_is_given_up_on() {
    let _env = ENV.lock().await;
    let url = service_with(
        Some(200),
        r#"{"ranges":true,"worker":{"active":true,"idleMs":600000}}"#,
        None,
    )
    .await;
    std::env::set_var("DOCLING_BASE_URL", &url);
    std::env::set_var("DOCLING_STALL_SECONDS", "1");
    // Misses alone would take 50 asks (10 s); the stall ends it at the first ask.
    let (started, outcome, timed_out) = read(Duration::from_millis(200), 50).await;
    std::env::remove_var("DOCLING_STALL_SECONDS");
    std::env::remove_var("DOCLING_BASE_URL");
    let message = outcome.expect_err("a stalled worker is not an answer");
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "{:?}",
        started.elapsed()
    );
    assert!(timed_out, "retryable");
    assert!(message.contains("stopped making progress"), "{message}");
}

/// A worker whose heartbeat is fresh, and one from an image without a heartbeat, are waited for.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_worker_with_a_fresh_or_no_heartbeat_is_waited_for() {
    let _env = ENV.lock().await;
    for body in [
        r#"{"ranges":true,"worker":{"active":true,"idleMs":20}}"#,
        r#"{"ranges":true,"worker":{"active":false,"idleMs":null}}"#,
        r#"{"ranges":true}"#,
    ] {
        let url = service_with(Some(200), body, Some(Duration::from_millis(1500))).await;
        std::env::set_var("DOCLING_BASE_URL", &url);
        std::env::set_var("DOCLING_STALL_SECONDS", "1");
        let (_, outcome, _) = read(Duration::from_millis(200), 2).await;
        std::env::remove_var("DOCLING_STALL_SECONDS");
        std::env::remove_var("DOCLING_BASE_URL");
        assert_eq!(outcome, Ok(()), "{body}");
    }
}
