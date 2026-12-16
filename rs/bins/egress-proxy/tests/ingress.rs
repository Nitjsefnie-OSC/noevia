#![forbid(unsafe_code)]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use bytes::Bytes;
use egress_proxy::ingress::{
    serve_ingress, validate_ingress_bind, IngressConfig, INGRESS_TOKEN_HEADER,
};
use http_body_util::{BodyExt, Full};
use hyper::body::Incoming;
use hyper::server::conn::http1 as server_http1;
use hyper::service::service_fn;
use hyper::{Request, Response, StatusCode};
use hyper_util::rt::TokioIo;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpSocket, TcpStream};

const TEST_INGRESS_TOKEN: &str = "ingress-shared-secret-0123456789";
const TEST_UPSTREAM_TOKEN: &str = "crawl4ai-api-secret-abcdef012345";

async fn send_raw_owned(addr: SocketAddr, raw: Vec<u8>) -> String {
    send_raw(addr, &raw).await
}

async fn send_raw(addr: SocketAddr, raw: &[u8]) -> String {
    let mut s = TcpStream::connect(addr).await.expect("connect ingress");
    s.write_all(raw).await.expect("write raw");
    s.flush().await.expect("flush raw");
    let mut buf = Vec::new();
    let _ = tokio::time::timeout(Duration::from_secs(3), s.read_to_end(&mut buf)).await;
    String::from_utf8_lossy(&buf).into_owned()
}

fn status_code(resp: &str) -> u16 {
    resp.lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|code| code.parse::<u16>().ok())
        .unwrap_or(0)
}

#[derive(Default)]
struct CapturedReq {
    method: String,
    uri: String,
    auth: Option<String>,
    ingress_hdr_leaked: bool,
    body: String,
}

async fn start_mock_upstream(delay: Duration) -> (SocketAddr, Arc<Mutex<Vec<CapturedReq>>>) {
    let captured: Arc<Mutex<Vec<CapturedReq>>> = Arc::new(Mutex::new(Vec::new()));
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind mock");
    let addr = listener.local_addr().expect("local addr");
    let cap_clone = Arc::clone(&captured);
    tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                break;
            };
            let cap = Arc::clone(&cap_clone);
            tokio::spawn(async move {
                let svc = service_fn(move |req: Request<Incoming>| {
                    let cap = Arc::clone(&cap);
                    async move {
                        if !delay.is_zero() {
                            tokio::time::sleep(delay).await;
                        }
                        let method = req.method().to_string();
                        let uri = req.uri().to_string();
                        let auth = req
                            .headers()
                            .get(hyper::header::AUTHORIZATION)
                            .and_then(|v| v.to_str().ok())
                            .map(str::to_owned);
                        let ingress_hdr_leaked = req.headers().contains_key(INGRESS_TOKEN_HEADER);
                        let body_bytes = req
                            .into_body()
                            .collect()
                            .await
                            .map(|c| c.to_bytes())
                            .unwrap_or_default();
                        let body = String::from_utf8_lossy(&body_bytes).into_owned();
                        if let Ok(mut guard) = cap.lock() {
                            guard.push(CapturedReq {
                                method,
                                uri,
                                auth,
                                ingress_hdr_leaked,
                                body,
                            });
                        }
                        let mut r = Response::new(Full::new(Bytes::from_static(b"{\"ok\":true}")));
                        *r.status_mut() = StatusCode::OK;
                        r.headers_mut().insert(
                            hyper::header::CONTENT_TYPE,
                            hyper::header::HeaderValue::from_static("application/json"),
                        );
                        Ok::<_, std::convert::Infallible>(r)
                    }
                });
                let _ = server_http1::Builder::new()
                    .keep_alive(false)
                    .serve_connection(TokioIo::new(stream), svc)
                    .await;
            });
        }
    });
    (addr, captured)
}

#[tokio::test]
async fn ingress_enforces_shared_secret_routes_origin_form_bodyless_health_and_bearer_injection() {
    let (up_addr, captured) = start_mock_upstream(Duration::ZERO).await;
    let cfg = IngressConfig::new(
        up_addr.to_string(),
        TEST_INGRESS_TOKEN.into(),
        Some(TEST_UPSTREAM_TOKEN.into()),
    )
    .expect("valid cfg");
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    tokio::spawn(serve_ingress(listener, cfg));

    // 1. Missing or wrong shared secret -> 401
    let r = send_raw(addr, b"GET /health HTTP/1.1\r\nHost: x\r\n\r\n").await;
    assert_eq!(status_code(&r), 401, "missing token: {r}");

    let r = send_raw(
        addr,
        format!("GET /health HTTP/1.1\r\nHost: x\r\n{INGRESS_TOKEN_HEADER}: wrong-token-0000000000\r\n\r\n").as_bytes(),
    )
    .await;
    assert_eq!(status_code(&r), 401, "wrong token: {r}");

    // 2. Origin-form exact /crawl POST & /health GET only: reject query strings, extra paths,
    //    wrong methods, absolute-form URIs, and body on /health.
    for (req_line, extra_hdrs, body, expected) in [
        (
            "POST /crawl?x=1 HTTP/1.1",
            "Content-Length: 2\r\n",
            "{}",
            403,
        ),
        ("GET /health?x=1 HTTP/1.1", "", "", 403),
        ("GET /crawl HTTP/1.1", "", "", 403),
        ("POST /health HTTP/1.1", "Content-Length: 0\r\n", "", 403),
        (
            "POST /crawl/extra HTTP/1.1",
            "Content-Length: 2\r\n",
            "{}",
            403,
        ),
        ("GET / HTTP/1.1", "", "", 403),
        (
            "POST http://crawl4ai:11235/crawl HTTP/1.1",
            "Content-Length: 2\r\n",
            "{}",
            400,
        ),
        ("GET /health HTTP/1.1", "Content-Length: 4\r\n", "body", 400),
        (
            "GET /health HTTP/1.1",
            "Transfer-Encoding: chunked\r\n",
            "1\r\na\r\n0\r\n\r\n",
            400,
        ),
    ] {
        let raw = format!(
            "{req_line}\r\nHost: x\r\n{INGRESS_TOKEN_HEADER}: {TEST_INGRESS_TOKEN}\r\n{extra_hdrs}\r\n{body}"
        );
        let r = send_raw(addr, raw.as_bytes()).await;
        assert_eq!(status_code(&r), expected, "case {req_line}: {r}");
    }
    assert!(
        captured.lock().expect("lock").is_empty(),
        "rejected requests must never touch upstream"
    );

    // 3. Valid GET /health (bodyless) and POST /crawl succeed; ingress secret & caller
    //    Authorization are stripped; upstream Authorization: Bearer <CRAWL4AI_API_TOKEN> injected.
    let raw_health = format!(
        "GET /health HTTP/1.1\r\nHost: x\r\n{INGRESS_TOKEN_HEADER}: {TEST_INGRESS_TOKEN}\r\nAuthorization: Bearer forged\r\n\r\n"
    );
    let r = send_raw(addr, raw_health.as_bytes()).await;
    assert_eq!(status_code(&r), 200, "health: {r}");

    let payload = r#"{"urls":["https://example.org"]}"#;
    let raw_crawl = format!(
        "POST /crawl HTTP/1.1\r\nHost: x\r\n{INGRESS_TOKEN_HEADER}: {TEST_INGRESS_TOKEN}\r\nAuthorization: Bearer caller-forged\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
        payload.len(),
        payload
    );
    let r = send_raw(addr, raw_crawl.as_bytes()).await;
    assert_eq!(status_code(&r), 200, "crawl: {r}");

    let seen = captured.lock().expect("lock");
    assert_eq!(seen.len(), 2);
    assert_eq!(seen[0].method, "GET");
    assert_eq!(seen[0].uri, "/health");
    assert_eq!(
        seen[0].auth.as_deref(),
        Some("Bearer crawl4ai-api-secret-abcdef012345")
    );
    assert!(!seen[0].ingress_hdr_leaked);

    assert_eq!(seen[1].method, "POST");
    assert_eq!(seen[1].uri, "/crawl");
    assert_eq!(seen[1].body, payload);
    assert_eq!(
        seen[1].auth.as_deref(),
        Some("Bearer crawl4ai-api-secret-abcdef012345")
    );
    assert!(!seen[1].ingress_hdr_leaked);
}

#[tokio::test]
async fn ingress_enforces_semaphore_cap_and_header_body_response_and_connect_timeouts() {
    // 1. Semaphore connection cap = 1: first slow connection holds the permit; second gets 503.
    let (slow_up, _) = start_mock_upstream(Duration::from_millis(350)).await;
    let mut cfg =
        IngressConfig::new(slow_up.to_string(), TEST_INGRESS_TOKEN.into(), None).expect("cfg");
    cfg.max_connections = 1;
    cfg.header_timeout = Duration::from_millis(150);
    cfg.body_timeout = Duration::from_millis(150);
    cfg.response_timeout = Duration::from_millis(800);
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    tokio::spawn(serve_ingress(listener, cfg));

    let req_bytes = format!(
        "GET /health HTTP/1.1\r\nHost: x\r\n{INGRESS_TOKEN_HEADER}: {TEST_INGRESS_TOKEN}\r\n\r\n"
    )
    .into_bytes();
    let first = tokio::spawn(send_raw_owned(addr, req_bytes.clone()));
    tokio::time::sleep(Duration::from_millis(60)).await;
    let second = send_raw(addr, &req_bytes).await;
    assert_eq!(status_code(&second), 503, "over cap must get 503: {second}");
    let first_resp = first.await.expect("join");
    assert_eq!(
        status_code(&first_resp),
        200,
        "first should finish 200: {first_resp}"
    );

    // 2. Header read timeout: partial headers with no CRLF-CRLF closed promptly.
    {
        let mut s = TcpStream::connect(addr).await.expect("connect");
        s.write_all(b"GET /health HTTP/1.1\r\nHost: x")
            .await
            .expect("write");
        let mut buf = Vec::new();
        let res = tokio::time::timeout(Duration::from_secs(1), s.read_to_end(&mut buf)).await;
        assert!(
            res.is_ok(),
            "header timeout must close stalled client promptly"
        );
    }

    // 3. Body read timeout: declares Content-Length: 100 but sends only 2 bytes -> 408.
    {
        let mut s = TcpStream::connect(addr).await.expect("connect");
        let partial = format!(
            "POST /crawl HTTP/1.1\r\nHost: x\r\n{INGRESS_TOKEN_HEADER}: {TEST_INGRESS_TOKEN}\r\nContent-Length: 100\r\n\r\n{{}}"
        );
        s.write_all(partial.as_bytes()).await.expect("write");
        let mut buf = Vec::new();
        let res = tokio::time::timeout(Duration::from_secs(1), s.read_to_end(&mut buf)).await;
        assert!(res.is_ok(), "body timeout must fire promptly");
        let text = String::from_utf8_lossy(&buf);
        assert_eq!(
            status_code(&text),
            408,
            "body timeout must return 408: {text}"
        );
    }

    // 4. Upstream response timeout -> 504.
    {
        let (stalled_up, _) = start_mock_upstream(Duration::from_millis(800)).await;
        let mut cfg2 = IngressConfig::new(stalled_up.to_string(), TEST_INGRESS_TOKEN.into(), None)
            .expect("cfg2");
        cfg2.response_timeout = Duration::from_millis(120);
        let l2 = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let a2 = l2.local_addr().expect("addr");
        tokio::spawn(serve_ingress(l2, cfg2));
        let resp = send_raw(a2, &req_bytes).await;
        assert_eq!(
            status_code(&resp),
            504,
            "response timeout must return 504: {resp}"
        );
    }

    // 5. Upstream connect/handshake timeout -> 504 (accepts TCP but never completes handshake or stalls).
    {
        let stalled_tcp = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let stalled_addr = stalled_tcp.local_addr().expect("addr");
        tokio::spawn(async move {
            let mut held = Vec::new();
            while let Ok((s, _)) = stalled_tcp.accept().await {
                held.push(s);
            }
        });
        let mut cfg3 =
            IngressConfig::new(stalled_addr.to_string(), TEST_INGRESS_TOKEN.into(), None)
                .expect("cfg3");
        cfg3.connect_timeout = Duration::from_millis(120);
        cfg3.response_timeout = Duration::from_millis(120);
        let l3 = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let a3 = l3.local_addr().expect("addr");
        tokio::spawn(serve_ingress(l3, cfg3));
        let resp = send_raw(a3, &req_bytes).await;
        assert_eq!(
            status_code(&resp),
            504,
            "stalled upstream must return 504: {resp}"
        );
    }
}

#[test]
fn validate_ingress_bind_refuses_wildcards() {
    let v4_any: SocketAddr = "0.0.0.0:11235".parse().expect("v4");
    let v6_any: SocketAddr = "[::]:11235".parse().expect("v6");
    let v4_lo: SocketAddr = "127.0.0.1:11235".parse().expect("lo");
    assert!(validate_ingress_bind("0.0.0.0", v4_any).is_err());
    assert!(validate_ingress_bind("::", v6_any).is_err());
    assert!(validate_ingress_bind("[::]", v6_any).is_err());
    assert!(validate_ingress_bind("*", v4_lo).is_err());
    assert!(validate_ingress_bind("alias-resolving-to-any", v4_any).is_err());
    assert!(validate_ingress_bind("127.0.0.1", v4_lo).is_ok());
}

#[tokio::test]
async fn ingress_non_reading_client_frees_permit_after_conn_timeout() {
    // Upstream serves a 12 MiB body while the stalled client sets a tiny receive buffer (4 KiB)
    // and never reads, guaranteeing serve_connection blocks writing the response even on Linux
    // loopback. The overall conn_timeout must cancel it and free the Semaphore permit.
    let large_body = Bytes::from(vec![b'x'; 12 * 1024 * 1024]);
    let up_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind up");
    let up_addr = up_listener.local_addr().expect("up addr");
    tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = up_listener.accept().await else {
                break;
            };
            let body = large_body.clone();
            tokio::spawn(async move {
                let svc = service_fn(move |_req: Request<Incoming>| {
                    let body = body.clone();
                    async move {
                        let mut r = Response::new(Full::new(body));
                        *r.status_mut() = StatusCode::OK;
                        Ok::<_, std::convert::Infallible>(r)
                    }
                });
                let _ = server_http1::Builder::new()
                    .keep_alive(false)
                    .serve_connection(TokioIo::new(stream), svc)
                    .await;
            });
        }
    });

    let mut cfg =
        IngressConfig::new(up_addr.to_string(), TEST_INGRESS_TOKEN.into(), None).expect("cfg");
    cfg.max_connections = 1;
    cfg.body_cap = 16 * 1024 * 1024;
    cfg.header_timeout = Duration::from_millis(80);
    cfg.body_timeout = Duration::from_millis(80);
    cfg.connect_timeout = Duration::from_millis(80);
    cfg.response_timeout = Duration::from_millis(200);
    cfg.conn_timeout_slack = Duration::from_millis(60);
    // Total conn_timeout = 500ms.
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    tokio::spawn(serve_ingress(listener, cfg));

    let req = format!(
        "GET /health HTTP/1.1\r\nHost: x\r\n{INGRESS_TOKEN_HEADER}: {TEST_INGRESS_TOKEN}\r\n\r\n"
    );

    let sock = TcpSocket::new_v4().expect("socket");
    let _ = sock.set_recv_buffer_size(4096);
    let mut stalled_client = sock.connect(addr).await.expect("connect stalled");
    stalled_client
        .write_all(req.as_bytes())
        .await
        .expect("write");
    stalled_client.flush().await.expect("flush");

    tokio::time::sleep(Duration::from_millis(120)).await;
    // While stalled_client pins the sole permit, another client gets 503.
    let during = send_raw(addr, req.as_bytes()).await;
    let during_preview: String = during.chars().take(120).collect();
    assert_eq!(
        status_code(&during),
        503,
        "expected 503 while permit pinned: {during_preview}"
    );

    // Wait past conn_timeout (500ms) while stalled_client STILL holds its socket open without reading.
    tokio::time::sleep(Duration::from_millis(550)).await;

    // The permit must now be freed and a normal client must succeed with 200 OK.
    let mut good = TcpStream::connect(addr).await.expect("connect good");
    good.write_all(req.as_bytes()).await.expect("write good");
    good.flush().await.expect("flush good");
    let mut head = vec![0u8; 64];
    let n = tokio::time::timeout(Duration::from_secs(2), good.read(&mut head))
        .await
        .expect("timed out waiting for freed permit")
        .expect("read good");
    let head_str = String::from_utf8_lossy(&head[..n]);
    assert_eq!(
        status_code(&head_str),
        200,
        "permit should be freed after conn_timeout, got: {head_str}"
    );
    drop(stalled_client);
}

#[tokio::test]
async fn ingress_rejects_duplicate_cl_cl_plus_te_and_oversized_header() {
    let (up_addr, captured) = start_mock_upstream(Duration::ZERO).await;
    let cfg =
        IngressConfig::new(up_addr.to_string(), TEST_INGRESS_TOKEN.into(), None).expect("cfg");
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    tokio::spawn(serve_ingress(listener, cfg));

    // 1. Conflicting duplicate Content-Length
    let dup_cl_diff = format!(
        "POST /crawl HTTP/1.1\r\nHost: x\r\n{INGRESS_TOKEN_HEADER}: {TEST_INGRESS_TOKEN}\r\nContent-Length: 2\r\nContent-Length: 4\r\n\r\n{{}}"
    );
    let r = send_raw(addr, dup_cl_diff.as_bytes()).await;
    let code = status_code(&r);
    assert!(
        code == 400 || code == 0,
        "conflicting duplicate Content-Length must be rejected: {r}"
    );

    // 1b. Identical duplicate Content-Length (rejected before Hyper normalization)
    let dup_cl_same = format!(
        "POST /crawl HTTP/1.1\r\nHost: x\r\n{INGRESS_TOKEN_HEADER}: {TEST_INGRESS_TOKEN}\r\nContent-Length: 2\r\nContent-Length: 2\r\n\r\n{{}}"
    );
    let r = send_raw(addr, dup_cl_same.as_bytes()).await;
    assert_eq!(
        status_code(&r),
        400,
        "identical duplicate Content-Length must return 400: {r}"
    );

    // 2. Comma-separated duplicate Content-Length
    let dup_cl_comma = format!(
        "POST /crawl HTTP/1.1\r\nHost: x\r\n{INGRESS_TOKEN_HEADER}: {TEST_INGRESS_TOKEN}\r\nContent-Length: 2, 4\r\n\r\n{{}}"
    );
    let r = send_raw(addr, dup_cl_comma.as_bytes()).await;
    let code = status_code(&r);
    assert!(
        code == 400 || code == 0,
        "comma-separated duplicate Content-Length must be rejected: {r}"
    );

    // 3. Content-Length + Transfer-Encoding (CL+TE request smuggling)
    let cl_te = format!(
        "POST /crawl HTTP/1.1\r\nHost: x\r\n{INGRESS_TOKEN_HEADER}: {TEST_INGRESS_TOKEN}\r\nContent-Length: 2\r\nTransfer-Encoding: chunked\r\n\r\n2\r\n{{}}\r\n0\r\n\r\n"
    );
    let r = send_raw(addr, cl_te.as_bytes()).await;
    let code = status_code(&r);
    assert!(code == 400 || code == 0, "CL+TE must be rejected: {r}");

    // 4. Oversized header exceeding max_buf_size (16 KiB)
    let big_val = "a".repeat(20 * 1024);
    let oversized_hdr = format!(
        "GET /health HTTP/1.1\r\nHost: x\r\n{INGRESS_TOKEN_HEADER}: {TEST_INGRESS_TOKEN}\r\nX-Pad: {big_val}\r\n\r\n"
    );
    let r = send_raw(addr, oversized_hdr.as_bytes()).await;
    let code = status_code(&r);
    assert!(
        code == 431 || code == 400 || code == 0,
        "oversized header (>16 KiB) must be rejected: {r}"
    );

    assert!(
        captured.lock().expect("lock").is_empty(),
        "smuggled/oversized requests must never reach upstream"
    );
}
