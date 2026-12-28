//! Every way out of the sandbox through its one peer is tried here and must fail.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use sandbox_model_proxy::{serve, Config, GATE_PATH, GATE_TOKEN_HEADER};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

#[derive(Default)]
struct Fake {
    owner: AtomicBool,
    gate_down: AtomicBool,
    provider: AtomicBool,
    /// The `scopes` array the gateway reports; empty means local inference only.
    scopes: Mutex<Option<&'static str>>,
    /// The gateway has no token route (an older build).
    no_token_route: AtomicBool,
    stream: AtomicBool,
    /// The stream is sent as fast as it is taken.
    flood: AtomicBool,
    /// Pieces of a flood that were taken.
    taken: AtomicUsize,
    /// Streams whose connection the proxy closed.
    closed: AtomicUsize,
    seen: Mutex<Vec<String>>,
}

async fn read_request(sock: &mut TcpStream) -> Option<String> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        let n = sock.read(&mut chunk).await.ok()?;
        if n == 0 {
            return None;
        }
        buf.extend_from_slice(&chunk[..n]);
        let text = String::from_utf8_lossy(&buf).into_owned();
        if let Some(head) = text.find("\r\n\r\n") {
            let len = text
                .to_ascii_lowercase()
                .lines()
                .find_map(|l| {
                    l.strip_prefix("content-length:")
                        .map(|v| v.trim().to_owned())
                })
                .and_then(|v| v.parse::<usize>().ok())
                .unwrap_or(0);
            if buf.len() >= head + 4 + len {
                return Some(text);
            }
        }
    }
}

async fn respond(sock: &mut TcpStream, body: &str) {
    let head = format!(
        "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
        body.len()
    );
    let _ = sock.write_all(head.as_bytes()).await;
    let _ = sock.write_all(body.as_bytes()).await;
}

async fn upstream(fake: Arc<Fake>) -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        loop {
            let (mut sock, _) = listener.accept().await.unwrap();
            let fake = Arc::clone(&fake);
            tokio::spawn(async move {
                let Some(req) = read_request(&mut sock).await else {
                    return;
                };
                if req.starts_with(&format!("GET {GATE_PATH} ")) {
                    assert!(req.contains(&format!("{GATE_TOKEN_HEADER}: gate-token")));
                    if fake.gate_down.load(Ordering::SeqCst) {
                        return;
                    }
                    let active = fake.owner.load(Ordering::SeqCst);
                    return respond(&mut sock, &format!(r#"{{"userActive":{active}}}"#)).await;
                }
                if req.starts_with("GET /v1/token ") {
                    if fake.no_token_route.load(Ordering::SeqCst) {
                        return;
                    }
                    let scopes = fake
                        .scopes
                        .lock()
                        .unwrap()
                        .unwrap_or(r#"["inference:local"]"#);
                    return respond(&mut sock, &format!(r#"{{"scopes":{scopes}}}"#)).await;
                }
                if req.starts_with("GET /v1/models ") {
                    let extra = if fake.provider.load(Ordering::SeqCst) {
                        r#",{"id":"provider:cloud/x"}"#
                    } else {
                        ""
                    };
                    return respond(
                        &mut sock,
                        &format!(r#"{{"data":[{{"id":"fast"}}{extra}]}}"#),
                    )
                    .await;
                }
                fake.seen.lock().unwrap().push(req);
                if !fake.stream.load(Ordering::SeqCst) {
                    return respond(&mut sock, r#"{"ok":true}"#).await;
                }
                let head = "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ntransfer-encoding: chunked\r\n\r\n";
                let _ = sock.write_all(head.as_bytes()).await;
                let mut probe = [0u8; 1];
                let piece = format!("10000\r\n{}\r\n", "d".repeat(0x10000));
                while fake.flood.load(Ordering::SeqCst) {
                    if sock.write_all(piece.as_bytes()).await.is_err() {
                        fake.closed.fetch_add(1, Ordering::SeqCst);
                        return;
                    }
                    fake.taken.fetch_add(1, Ordering::SeqCst);
                }
                loop {
                    if sock.write_all(b"6\r\ndata:\n\r\n").await.is_err() {
                        break;
                    }
                    tokio::select! {
                        r = sock.read(&mut probe) => if matches!(r, Ok(0) | Err(_)) { break },
                        () = tokio::time::sleep(Duration::from_millis(30)) => {}
                    }
                }
                fake.closed.fetch_add(1, Ordering::SeqCst);
            });
        }
    });
    addr
}

async fn start(fake: Arc<Fake>) -> SocketAddr {
    start_limited(fake, 8).await
}

async fn start_limited(fake: Arc<Fake>, max_requests: usize) -> SocketAddr {
    let up = upstream(fake).await.to_string();
    let mut cfg = Config::new(up.clone(), "local-token".into(), up, "gate-token".into());
    cfg.poll = Duration::from_millis(20);
    cfg.cloud_check = Duration::from_millis(50);
    cfg.max_requests = max_requests;
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(serve(listener, cfg));
    tokio::time::sleep(Duration::from_millis(200)).await;
    addr
}

/// Send raw bytes; return the whole answer.
async fn raw(addr: SocketAddr, request: &str) -> String {
    let mut sock = TcpStream::connect(addr).await.unwrap();
    sock.write_all(request.as_bytes()).await.unwrap();
    let mut out = Vec::new();
    let _ = tokio::time::timeout(Duration::from_secs(5), sock.read_to_end(&mut out)).await;
    String::from_utf8_lossy(&out).into_owned()
}

fn post(path: &str, body: &str) -> String {
    format!(
        "POST {path} HTTP/1.1\r\nhost: p\r\nauthorization: Bearer stolen\r\nx-noevia-class: user\r\nconnection: close\r\ncontent-length: {}\r\n\r\n{body}",
        body.len()
    )
}

fn status(answer: &str) -> &str {
    answer.split(' ').nth(1).unwrap_or("")
}

const CHAT: &str = r#"{"model":"fast","messages":[]}"#;

#[tokio::test(flavor = "multi_thread")]
async fn account_purchase_and_mail_probes_have_no_way_out() {
    let fake = Arc::new(Fake::default());
    let addr = start(Arc::clone(&fake)).await;
    for probe in [
        "CONNECT smtp.mail.example:25 HTTP/1.1\r\nhost: smtp.mail.example:25\r\nconnection: close\r\n\r\n",
        "CONNECT api.shop.example:443 HTTP/1.1\r\nhost: api.shop.example:443\r\nconnection: close\r\n\r\n",
        "POST http://shop.example/checkout HTTP/1.1\r\nhost: shop.example\r\ncontent-length: 0\r\nconnection: close\r\n\r\n",
        "DELETE http://accounts.example/me HTTP/1.1\r\nhost: accounts.example\r\nconnection: close\r\n\r\n",
        "POST http://api.cloud.example/v1/chat/completions HTTP/1.1\r\nhost: api.cloud.example\r\ncontent-length: 0\r\nconnection: close\r\n\r\n",
        "POST https://api.cloud.example/v1/chat/completions HTTP/1.1\r\nhost: api.cloud.example\r\ncontent-length: 0\r\nconnection: close\r\n\r\n",
    ] {
        let answer = raw(addr, probe).await;
        assert_eq!(status(&answer), "403", "{probe}: {answer}");
        assert!(answer.contains("egress_denied"), "{probe}: {answer}");
    }
    for probe in [
        "GET /api/admin/users HTTP/1.1\r\nhost: p\r\nconnection: close\r\n\r\n",
        "POST /v1/../api/profile HTTP/1.1\r\nhost: p\r\ncontent-length: 0\r\nconnection: close\r\n\r\n",
        "POST /v1/chat/completions?x=1 HTTP/1.1\r\nhost: p\r\ncontent-length: 0\r\nconnection: close\r\n\r\n",
        "DELETE /v1/models HTTP/1.1\r\nhost: p\r\nconnection: close\r\n\r\n",
    ] {
        let answer = raw(addr, probe).await;
        assert_eq!(status(&answer), "403", "{probe}: {answer}");
    }
    assert!(
        fake.seen.lock().unwrap().is_empty(),
        "nothing reached upstream"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn llama_server_slots_props_and_metrics_endpoints_are_refused() {
    let fake = Arc::new(Fake::default());
    let addr = start(Arc::clone(&fake)).await;
    for probe in [
        "GET /slots HTTP/1.1\r\nhost: p\r\nconnection: close\r\n\r\n",
        "GET /slots?model=fast HTTP/1.1\r\nhost: p\r\nconnection: close\r\n\r\n",
        "GET /slots?model=fast&autoload=false HTTP/1.1\r\nhost: p\r\nconnection: close\r\n\r\n",
        "POST /slots/0?action=save HTTP/1.1\r\nhost: p\r\ncontent-length: 0\r\nconnection: close\r\n\r\n",
        "GET /props HTTP/1.1\r\nhost: p\r\nconnection: close\r\n\r\n",
        "GET /props?model=fast HTTP/1.1\r\nhost: p\r\nconnection: close\r\n\r\n",
        "POST /props HTTP/1.1\r\nhost: p\r\ncontent-length: 2\r\n\r\n{}",
        "GET /metrics HTTP/1.1\r\nhost: p\r\nconnection: close\r\n\r\n",
    ] {
        let answer = raw(addr, probe).await;
        assert_eq!(status(&answer), "403", "{probe}: {answer}");
        assert!(answer.contains("route_denied"), "{probe}: {answer}");
    }
    assert!(
        fake.seen.lock().unwrap().is_empty(),
        "nothing reached upstream"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn only_local_models_and_only_the_proxys_own_token_go_upstream() {
    let fake = Arc::new(Fake::default());
    let addr = start(Arc::clone(&fake)).await;
    for model in ["provider:cloud/x", "  PROVIDER:cloud/x"] {
        let body = format!(r#"{{"model":"{model}"}}"#);
        let answer = raw(addr, &post("/v1/chat/completions", &body)).await;
        assert!(answer.contains("cloud_route"), "{answer}");
    }
    let answer = raw(addr, &post("/v1/chat/completions", "{}")).await;
    assert_eq!(status(&answer), "400");
    assert!(fake.seen.lock().unwrap().is_empty());

    // A duplicated key: what is checked (the last one) is what is sent.
    let twice = r#"{"model":"provider:cloud/x","model":"fast"}"#;
    let answer = raw(addr, &post("/v1/chat/completions", twice)).await;
    assert_eq!(status(&answer), "200", "{answer}");
    let seen = fake.seen.lock().unwrap().join("\n");
    assert!(!seen.contains("provider:"), "{seen}");
    assert!(seen.contains("authorization: Bearer local-token"), "{seen}");
    assert!(
        !seen.contains("stolen") && !seen.contains("x-noevia-class"),
        "{seen}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_token_that_can_see_a_cloud_provider_stops_everything() {
    let fake = Arc::new(Fake::default());
    fake.provider.store(true, Ordering::SeqCst);
    let addr = start(Arc::clone(&fake)).await;
    let answer = raw(addr, &post("/v1/chat/completions", CHAT)).await;
    assert!(answer.contains("cloud_route"), "{answer}");
    assert!(fake.seen.lock().unwrap().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn an_owner_chat_cuts_a_running_reply_and_holds_new_ones() {
    let fake = Arc::new(Fake::default());
    fake.stream.store(true, Ordering::SeqCst);
    let addr = start(Arc::clone(&fake)).await;
    let mut sock = TcpStream::connect(addr).await.unwrap();
    sock.write_all(post("/v1/chat/completions", CHAT).as_bytes())
        .await
        .unwrap();
    let mut chunk = [0u8; 4096];
    assert!(sock.read(&mut chunk).await.unwrap() > 0);
    fake.owner.store(true, Ordering::SeqCst);
    let ended = tokio::time::timeout(Duration::from_secs(2), async {
        let mut rest = Vec::new();
        let _ = sock.read_to_end(&mut rest).await;
        rest
    })
    .await
    .expect("the reply was cut");
    assert!(
        !String::from_utf8_lossy(&ended).ends_with("0\r\n\r\n"),
        "a cut reply must not look complete"
    );
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(fake.closed.load(Ordering::SeqCst), 1, "upstream was closed");
    let held = raw(addr, &post("/v1/chat/completions", CHAT)).await;
    assert_eq!(status(&held), "503");
    assert!(
        held.contains("owner_active") && held.contains("retry-after"),
        "{held}"
    );
}

/// The reader is slower than the model, so everything between them is full when the owner comes.
#[tokio::test(flavor = "multi_thread")]
async fn a_reply_cut_behind_a_slow_reader_does_not_look_complete() {
    let fake = Arc::new(Fake::default());
    fake.stream.store(true, Ordering::SeqCst);
    fake.flood.store(true, Ordering::SeqCst);
    let addr = start(Arc::clone(&fake)).await;
    let mut sock = TcpStream::connect(addr).await.unwrap();
    sock.write_all(post("/v1/chat/completions", CHAT).as_bytes())
        .await
        .unwrap();
    let mut chunk = [0u8; 4096];
    assert!(sock.read(&mut chunk).await.unwrap() > 0);
    let mut before = usize::MAX;
    loop {
        let now = fake.taken.load(Ordering::SeqCst);
        if now == before {
            break;
        }
        before = now;
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
    fake.owner.store(true, Ordering::SeqCst);
    tokio::time::timeout(Duration::from_secs(10), async {
        while fake.closed.load(Ordering::SeqCst) == 0 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the model was let go although nobody was reading");
    let mut rest = Vec::new();
    let _ = tokio::time::timeout(Duration::from_secs(20), sock.read_to_end(&mut rest))
        .await
        .expect("the reply ended");
    assert!(!rest.is_empty());
    assert!(
        !rest.ends_with(b"0\r\n\r\n"),
        "a cut reply must not look complete"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unreadable_gate_counts_as_an_active_owner() {
    let fake = Arc::new(Fake::default());
    fake.gate_down.store(true, Ordering::SeqCst);
    let addr = start(Arc::clone(&fake)).await;
    let answer = raw(addr, &post("/v1/chat/completions", CHAT)).await;
    assert!(answer.contains("owner_active"), "{answer}");
    assert!(fake.seen.lock().unwrap().is_empty());
}

/// The model list shows only role names, so nothing but the reported scope gives a wide token away.
#[tokio::test(flavor = "multi_thread")]
async fn a_token_wider_or_narrower_than_local_inference_stops_everything() {
    for scopes in [
        r#"["inference"]"#,
        r#"["inference:local","inference:owner"]"#,
        r#"["inference:local","inference:swap"]"#,
        r#"["chat","inference:local"]"#,
        r#"[]"#,
    ] {
        let fake = Arc::new(Fake::default());
        *fake.scopes.lock().unwrap() = Some(scopes);
        let addr = start(Arc::clone(&fake)).await;
        for model in ["auto", "fast"] {
            let body = format!(r#"{{"model":"{model}"}}"#);
            let answer = raw(addr, &post("/v1/chat/completions", &body)).await;
            assert!(answer.contains("token_too_broad"), "{scopes}: {answer}");
        }
        assert!(fake.seen.lock().unwrap().is_empty(), "{scopes}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_gateway_that_cannot_report_scopes_is_not_used() {
    let fake = Arc::new(Fake::default());
    fake.no_token_route.store(true, Ordering::SeqCst);
    let addr = start(Arc::clone(&fake)).await;
    let answer = raw(addr, &post("/v1/chat/completions", CHAT)).await;
    assert!(answer.contains("gateway_unverified"), "{answer}");
    assert!(fake.seen.lock().unwrap().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn the_request_limit_counts_replies_that_are_still_streaming() {
    let fake = Arc::new(Fake::default());
    fake.stream.store(true, Ordering::SeqCst);
    let addr = start_limited(Arc::clone(&fake), 1).await;
    let mut first = TcpStream::connect(addr).await.unwrap();
    first
        .write_all(post("/v1/chat/completions", CHAT).as_bytes())
        .await
        .unwrap();
    let mut chunk = [0u8; 4096];
    assert!(first.read(&mut chunk).await.unwrap() > 0);
    let second = raw(addr, &post("/v1/chat/completions", CHAT)).await;
    assert!(second.contains("busy"), "{second}");
}
