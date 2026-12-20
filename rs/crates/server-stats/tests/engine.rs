#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]
//! The engine reads' limits, against synthetic engines on loopback: a redirect is never followed
//! (the address is configuration only), every read has the JS's timeout, and the timeouts are
//! core's 8 s / 6 s.
use server_stats::{Engine, Kind, Timeouts};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

/// An engine answering every request with `reply(target)` after `delay(target)`; counts requests.
async fn serve(
    reply: impl Fn(&str) -> String + Send + Sync + 'static,
    delay: impl Fn(&str) -> Duration + Send + Sync + 'static,
) -> (u16, Arc<AtomicUsize>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let hits = Arc::new(AtomicUsize::new(0));
    let count = Arc::clone(&hits);
    let reply = Arc::new(reply);
    let delay = Arc::new(delay);
    tokio::spawn(async move {
        while let Ok((mut s, _)) = listener.accept().await {
            let (reply, delay, count) =
                (Arc::clone(&reply), Arc::clone(&delay), Arc::clone(&count));
            tokio::spawn(async move {
                let mut head = Vec::new();
                let mut buf = [0u8; 1024];
                while !head.windows(4).any(|w| w == b"\r\n\r\n") {
                    match s.read(&mut buf).await {
                        Ok(0) | Err(_) => return,
                        Ok(n) => head.extend_from_slice(&buf[..n]),
                    }
                }
                count.fetch_add(1, Ordering::SeqCst);
                let text = String::from_utf8_lossy(&head).to_string();
                let target = text.split(' ').nth(1).unwrap().to_string();
                tokio::time::sleep(delay(&target)).await;
                let _ = s.write_all(reply(&target).as_bytes()).await;
                let _ = s.shutdown().await;
            });
        }
    });
    (port, hits)
}

fn ok(body: &str) -> String {
    format!(
        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
}

const LISTING: &str = r#"{"data":[{"id":"a","status":{"value":"loaded"}}]}"#;
const METRICS: &str = "llamacpp:prompt_tokens_total 5\n";

#[test]
fn timeouts_are_cores() {
    let t = Timeouts::default();
    assert_eq!(t.listing, Duration::from_millis(8000));
    assert_eq!(t.metrics, Duration::from_millis(6000));
}

#[tokio::test]
async fn a_redirect_is_refused_and_never_followed() {
    let (elsewhere, hits) = serve(|_| ok(LISTING), |_| Duration::ZERO).await;
    for status in [301, 302, 303, 307, 308] {
        let (port, _) = serve(
            move |_| {
                format!("HTTP/1.1 {status} Moved\r\nLocation: http://127.0.0.1:{elsewhere}/models\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
            },
            |_| Duration::ZERO,
        )
        .await;
        let e = Engine::new(
            Kind::LlamaCpp,
            &format!("http://127.0.0.1:{port}"),
            None,
            Timeouts::default(),
        )
        .unwrap();
        let reply = e.read().await;
        assert!(reply.body.starts_with(r#"{"up":false,"#), "{status}");
    }
    assert_eq!(
        hits.load(Ordering::SeqCst),
        0,
        "the redirect target was asked"
    );
}

#[tokio::test]
async fn a_slow_listing_or_metrics_read_times_out() {
    let short = Timeouts {
        listing: Duration::from_millis(300),
        metrics: Duration::from_millis(200),
    };
    // The listing itself is too slow: up is false.
    let (port, _) = serve(|_| ok(LISTING), |_| Duration::from_secs(5)).await;
    let e = Engine::new(
        Kind::LlamaCpp,
        &format!("http://127.0.0.1:{port}"),
        None,
        short,
    )
    .unwrap();
    let started = Instant::now();
    assert!(e.read().await.body.starts_with(r#"{"up":false,"#));
    assert!(started.elapsed() < Duration::from_secs(2));
    // Only the metrics are slow: the engine is up, the model's values are {}.
    let (port, _) = serve(
        |t| ok(if t == "/models" { LISTING } else { METRICS }),
        |t| {
            if t == "/models" {
                Duration::ZERO
            } else {
                Duration::from_secs(5)
            }
        },
    )
    .await;
    let e = Engine::new(
        Kind::LlamaCpp,
        &format!("http://127.0.0.1:{port}"),
        None,
        short,
    )
    .unwrap();
    let started = Instant::now();
    let body = e.read().await.body;
    assert!(
        body.contains(r#""up":true"#) && body.contains(r#""inputTokensTotal":null"#),
        "{body}"
    );
    assert!(started.elapsed() < Duration::from_secs(2));
    // Fast enough: the counters arrive.
    let (port, _) = serve(
        |t| ok(if t == "/models" { LISTING } else { METRICS }),
        |_| Duration::ZERO,
    )
    .await;
    let e = Engine::new(
        Kind::LlamaCpp,
        &format!("http://127.0.0.1:{port}"),
        None,
        short,
    )
    .unwrap();
    assert!(e.read().await.body.contains(r#""inputTokensTotal":5"#));
}

#[tokio::test]
async fn the_none_kind_asks_nothing() {
    let e = Engine::new(Kind::None, "http://127.0.0.1:9", None, Timeouts::default()).unwrap();
    assert!(e
        .read()
        .await
        .body
        .starts_with(r#"{"up":false,"telemetryScope":null,"mtp":[]"#));
}

#[tokio::test]
async fn a_dead_engine_is_down_not_an_error() {
    // A refused connection is up:false.
    // Bound but never listening, and held to the end of the test: a connect is refused, and no
    // parallel test's `bind("127.0.0.1:0")` can be handed the port as it could a dropped
    // listener's (#2016).
    let dead = tokio::net::TcpSocket::new_v4().unwrap();
    dead.bind("127.0.0.1:0".parse().unwrap()).unwrap();
    let port = dead.local_addr().unwrap().port();
    let e = Engine::new(
        Kind::LlamaCpp,
        &format!("http://127.0.0.1:{port}/v1"),
        Some("synthetic"),
        Timeouts::default(),
    )
    .unwrap();
    let reply = e.read().await;
    assert_eq!(reply.status, 200);
    assert!(reply.body.starts_with(r#"{"up":false,"#));
    drop(dead);
}

/// sbstndalton/noevia#3496: with models loaded and answering, `tokensPerSecond` is the loaded
/// processes' lifetime generation rate (generated tokens over generation seconds, summed over the
/// models), not the router's per-read gauge, which reads 0 between requests (the live router's
/// figures for the first model, a second synthetic model added).
#[tokio::test]
async fn a_loaded_engine_reports_its_generation_rate() {
    const LOADED: &str = r#"{"data":[{"id":"syn-a","status":{"value":"loaded"}},{"id":"syn-b","status":{"value":"loaded"}},{"id":"syn-c","status":{"value":"unloaded"}}]}"#;
    let (port, _) = serve(
        |target| match target {
            "/models" => ok(LOADED),
            "/metrics?model=syn-a&autoload=false" => ok("llamacpp:prompt_tokens_total 55832\nllamacpp:tokens_predicted_total 25816\nllamacpp:tokens_predicted_seconds_total 518.105\nllamacpp:predicted_tokens_seconds 0\n"),
            "/metrics?model=syn-b&autoload=false" => ok("llamacpp:prompt_tokens_total 168\nllamacpp:tokens_predicted_total 184\nllamacpp:tokens_predicted_seconds_total 3.895\nllamacpp:predicted_tokens_seconds 0\n"),
            _ => "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".into(),
        },
        |_| Duration::ZERO,
    )
    .await;
    let e = Engine::new(
        Kind::LlamaCpp,
        &format!("http://127.0.0.1:{port}/v1"),
        None,
        Timeouts::default(),
    )
    .unwrap();
    let reply = e.read().await;
    assert_eq!(reply.status, 200);
    // 26000 tokens over 522 s.
    assert_eq!(
        reply.body,
        r#"{"up":true,"telemetryScope":"loaded model processes; counters reset on unload","mtp":[],"tokensPerSecond":49.81,"timeToFirstToken":null,"inputTokens":null,"outputTokens":null,"inputTokensTotal":56000,"outputTokensTotal":26000,"requestCount":null,"cpuPercent":null,"gpuPercent":null,"vramGb":null,"memoryGb":null}"#
    );
}

/// sbstndalton/noevia#3619: a model the router reports as `loading` stays in `activity[]` with
/// state `loading`, and nothing else is asked of the engine for it (nor for `sleeping`).
#[tokio::test]
async fn a_loading_model_is_reported_as_loading_without_querying_metrics() {
    use server_stats::activity::{self, Meter, State};
    use std::sync::{Arc, Mutex};
    const LISTING: &str = r#"{"data":[{"id":"syn-loaded","status":{"value":"loaded"}},{"id":"syn-loading","status":{"value":"loading"}},{"id":"syn-sleeping","status":{"value":"sleeping"}},{"id":"syn-unloaded","status":{"value":"unloaded"}}]}"#;
    let recorded: Arc<Mutex<Vec<String>>> = Arc::default();
    let rec = Arc::clone(&recorded);
    let (port, count) = serve(
        move |target| {
            rec.lock().unwrap().push(target.to_owned());
            match target {
                "/models" => ok(LISTING),
                "/metrics?model=syn-loaded&autoload=false" => {
                    ok("llamacpp:requests_processing 1\n")
                }
                _ => "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    .into(),
            }
        },
        |_| Duration::ZERO,
    )
    .await;
    let e = Engine::new(
        Kind::LlamaCpp,
        &format!("http://127.0.0.1:{port}/v1"),
        None,
        Timeouts::default(),
    )
    .unwrap();
    let meter = Meter::default();
    let got = activity::read(&e, &meter).await;
    let summary: Vec<(&str, State, Option<f64>)> = got
        .iter()
        .map(|a| (a.model.as_str(), a.state, a.tokens_per_second))
        .collect();
    assert_eq!(
        summary,
        vec![
            ("syn-loaded", State::Busy, None),
            ("syn-loading", State::Loading, None),
            ("syn-sleeping", State::Idle, None),
        ]
    );
    assert_eq!(State::Loading.as_str(), "loading");
    assert_eq!(count.load(std::sync::atomic::Ordering::SeqCst), 2);
    let requests = recorded.lock().unwrap().clone();
    assert_eq!(
        requests,
        vec![
            "/models".to_string(),
            "/metrics?model=syn-loaded&autoload=false".to_string()
        ]
    );
}

/// sbstndalton/noevia#3621: live phase (`prompt` / `generating`) and `predicted_tokens_seconds_live`
/// from timer-neutral `/metrics`, with legacy fallback when omitted and zero `/slots` requests.
#[tokio::test]
async fn live_metrics_report_phase_and_speed_without_querying_slots() {
    use server_stats::activity::{self, Meter, Phase, State};
    use std::sync::{Arc, Mutex};
    const LISTING: &str = r#"{"data":[
        {"id":"syn-prompt","status":{"value":"loaded"}},
        {"id":"syn-gen","status":{"value":"loaded"}},
        {"id":"syn-mixed","status":{"value":"loaded"}},
        {"id":"syn-idle","status":{"value":"loaded"}},
        {"id":"syn-legacy","status":{"value":"loaded"}}
    ]}"#;
    let recorded: Arc<Mutex<Vec<String>>> = Arc::default();
    let rec = Arc::clone(&recorded);
    let (port, _) = serve(
        move |target| {
            rec.lock().unwrap().push(target.to_owned());
            match target {
                "/models" => ok(LISTING),
                "/metrics?model=syn-prompt&autoload=false" => {
                    ok("llamacpp:requests_processing 1\n\
                     llamacpp:requests_prompt 1\n\
                     llamacpp:requests_generating 0\n\
                     llamacpp:predicted_tokens_seconds_live 0\n")
                }
                "/metrics?model=syn-gen&autoload=false" => ok("llamacpp:requests_processing 1\n\
                     llamacpp:requests_prompt 0\n\
                     llamacpp:requests_generating 1\n\
                     llamacpp:tokens_predicted_live_total 12\n\
                     llamacpp:predicted_tokens_seconds_live 42.5\n"),
                "/metrics?model=syn-mixed&autoload=false" => ok("llamacpp:requests_processing 2\n\
                     llamacpp:requests_prompt 1\n\
                     llamacpp:requests_generating 1\n\
                     llamacpp:predicted_tokens_seconds_live 60.0\n"),
                "/metrics?model=syn-idle&autoload=false" => ok("llamacpp:requests_processing 0\n\
                     llamacpp:requests_prompt 0\n\
                     llamacpp:requests_generating 0\n\
                     llamacpp:predicted_tokens_seconds_live 0\n"),
                "/metrics?model=syn-legacy&autoload=false" => {
                    ok("llamacpp:requests_processing 1\n")
                }
                _ => "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    .into(),
            }
        },
        |_| Duration::ZERO,
    )
    .await;
    let e = Engine::new(
        Kind::LlamaCpp,
        &format!("http://127.0.0.1:{port}/v1"),
        None,
        Timeouts::default(),
    )
    .unwrap();
    let got = activity::read(&e, &Meter::default()).await;
    let summary: Vec<(&str, State, Option<Phase>, Option<f64>)> = got
        .iter()
        .map(|a| (a.model.as_str(), a.state, a.phase, a.tokens_per_second))
        .collect();
    assert_eq!(
        summary,
        vec![
            ("syn-prompt", State::Busy, Some(Phase::Prompt), None),
            ("syn-gen", State::Busy, Some(Phase::Generating), Some(42.5)),
            (
                "syn-mixed",
                State::Busy,
                Some(Phase::Generating),
                Some(60.0)
            ),
            ("syn-idle", State::Idle, None, None),
            ("syn-legacy", State::Busy, None, None),
        ]
    );
    let requests = recorded.lock().unwrap().clone();
    assert!(
        requests.iter().all(|p| !p.contains("/slots")),
        "never ask /slots: {requests:?}"
    );
}
