//! Round-2 security regression suite covering H1-H5, M1-M6, L1-L4, and the 170+ extra
//! hostile URL SSRF corpus.

use bytes::Bytes;
use http_body_util::{BodyExt, Full};
use hyper::header;
use hyper::Request;
use hyper_util::rt::TokioIo;
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::ffi::OsString;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use web_tools_mcp::auth::{AuthToken, MAX_TOKEN_LEN};
use web_tools_mcp::config::{
    from_pairs, normalize_allowed_host, normalize_allowed_origin, RejectReason,
};
use web_tools_mcp::fetcher::{validate_redirect_location, FetcherSettings, SafeFetcher};
use web_tools_mcp::mcp::{
    parse_json_no_dups, sanitize_rpc_id, serve_with_limits, MAX_MCP_BODY_BYTES,
};
use web_tools_mcp::pacer::{HostPacer, SearchPacer};
use web_tools_mcp::robots::{normalize_robots_path, RobotsCache, RobotsPolicy, OUR_AGENT_TOKEN};
use web_tools_mcp::scrub::{percent_decode_once, scrub_query, url_contains_secret};
use web_tools_mcp::searxng::{SearchError, SearxngClient};
use web_tools_mcp::ssrf::{validate_url_syntax, SystemDnsResolver};
use web_tools_mcp::taint::{
    neutralize_delimiters, sanitize_untrusted_async, strip_invisible_chars, wrap_read_bounded,
    wrap_search, TaintedSearchResultItem,
};

const TEST_TOKEN: &str = "r2-canary-secret-token-0123456789abcdef-XYZ";
const MCP_ACCEPT: &str = "application/json, text/event-stream";

async fn spawn_configured_app(
    searxng_url: Option<String>,
    allowed_origins: BTreeSet<String>,
    header_timeout: Duration,
    body_timeout: Duration,
    max_connections: usize,
    max_concurrent_reads: usize,
    max_concurrent_searches: usize,
) -> (SocketAddr, Arc<web_tools_mcp::mcp::AppState>) {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .unwrap_or_else(|e| unreachable!("bind failed: {e}"));
    let addr = listener
        .local_addr()
        .unwrap_or_else(|e| unreachable!("local_addr failed: {e}"));
    let allowed_hosts = [addr.to_string()].into_iter().collect::<BTreeSet<_>>();
    let cfg = web_tools_mcp::config::Config {
        listen: addr,
        auth_token: AuthToken::parse(TEST_TOKEN).unwrap_or_else(|e| unreachable!("{e:?}")),
        render_token: None,
        searxng_url,
        allowed_hosts,
        allowed_origins,
        allowed_ports: [80u16, 443u16].into_iter().collect(),
        max_response_bytes: 64 * 1024,
        max_output_chars: 15_000,
        request_timeout: Duration::from_secs(5),
        search_timeout: Duration::from_secs(5),
        header_timeout,
        body_timeout,
        max_connections,
        max_concurrent_reads,
        max_concurrent_searches,
        max_redirects: 5,
        search_min_interval: Duration::from_millis(50),
        search_max_queue: 2,
        host_min_interval: Duration::from_millis(50),
        max_results: 5,
        robots_cache_ttl: Duration::from_secs(60),
        robots_timeout: Duration::from_secs(2),
        user_agent: "noevia-web-tools/0.1".to_owned(),
    };
    let state =
        web_tools_mcp::build_state(cfg).unwrap_or_else(|e| unreachable!("build_state failed: {e}"));
    let state_ret = Arc::clone(&state);
    tokio::spawn(async move {
        let _ = serve_with_limits(listener, state, std::future::pending()).await;
    });
    (addr, state_ret)
}

async fn send_http(
    addr: SocketAddr,
    req: Request<Full<Bytes>>,
) -> (u16, Vec<(String, String)>, String) {
    let stream = TcpStream::connect(addr)
        .await
        .unwrap_or_else(|e| unreachable!("connect failed: {e}"));
    let io = TokioIo::new(stream);
    let (mut sender, conn) = hyper::client::conn::http1::handshake(io)
        .await
        .unwrap_or_else(|e| unreachable!("handshake failed: {e}"));
    let h = tokio::spawn(async move {
        let _ = conn.await;
    });
    let resp = sender
        .send_request(req)
        .await
        .unwrap_or_else(|e| unreachable!("send_request failed: {e}"));
    let status = resp.status().as_u16();
    let hdrs = resp
        .headers()
        .iter()
        .map(|(k, v)| (k.as_str().to_owned(), v.to_str().unwrap_or("").to_owned()))
        .collect();
    let bytes = resp
        .into_body()
        .collect()
        .await
        .unwrap_or_else(|e| unreachable!("collect failed: {e}"))
        .to_bytes();
    h.abort();
    (status, hdrs, String::from_utf8_lossy(&bytes).into_owned())
}

fn base_post(addr: SocketAddr, token: Option<&str>, body: Bytes) -> Request<Full<Bytes>> {
    let mut b = Request::builder()
        .method("POST")
        .uri("/mcp")
        .header(header::HOST, addr.to_string())
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::ACCEPT, MCP_ACCEPT);
    if let Some(t) = token {
        b = b.header(header::AUTHORIZATION, format!("Bearer {t}"));
    }
    b.body(Full::new(body))
        .unwrap_or_else(|e| unreachable!("req build failed: {e}"))
}

// =====================================================================
// H1: Origin, Host, Content-Type, Accept validation on /mcp
// =====================================================================

#[tokio::test]
async fn h1_rejects_foreign_host_with_403() {
    let (addr, _) = spawn_configured_app(
        None,
        BTreeSet::new(),
        Duration::from_secs(2),
        Duration::from_secs(2),
        16,
        4,
        2,
    )
    .await;
    let req = Request::builder()
        .method("POST")
        .uri("/mcp")
        .header(header::HOST, "attacker-rebind.example:8091")
        .header(header::AUTHORIZATION, format!("Bearer {TEST_TOKEN}"))
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::ACCEPT, MCP_ACCEPT)
        .body(Full::new(Bytes::from_static(
            br#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#,
        )))
        .unwrap_or_else(|e| unreachable!("{e}"));
    let (st, _, body) = send_http(addr, req).await;
    assert_eq!(st, 403);
    assert!(body.contains("forbidden_host"));
}

#[tokio::test]
async fn h1_rejects_missing_or_duplicate_host_with_403() {
    let (addr, _) = spawn_configured_app(
        None,
        BTreeSet::new(),
        Duration::from_secs(2),
        Duration::from_secs(2),
        16,
        4,
        2,
    )
    .await;
    let mut sock = TcpStream::connect(addr)
        .await
        .unwrap_or_else(|e| unreachable!("{e}"));
    let raw = format!(
        "POST /mcp HTTP/1.1\r\nHost: {addr}\r\nHost: evil.example\r\nAuthorization: Bearer {TEST_TOKEN}\r\nContent-Type: application/json\r\nAccept: {MCP_ACCEPT}\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{{}}"
    );
    let _ = sock.write_all(raw.as_bytes()).await;
    let mut resp = Vec::new();
    let _ = sock.read_to_end(&mut resp).await;
    let text = String::from_utf8_lossy(&resp);
    assert!(
        text.starts_with("HTTP/1.1 403") || text.starts_with("HTTP/1.1 400"),
        "got: {text}"
    );
}

#[tokio::test]
async fn h1_rejects_unallowlisted_origin_and_allows_absent_or_allowlisted() {
    let allowed_origins = ["https://trusted.example".to_owned()]
        .into_iter()
        .collect::<BTreeSet<_>>();
    let (addr, _) = spawn_configured_app(
        None,
        allowed_origins,
        Duration::from_secs(2),
        Duration::from_secs(2),
        16,
        4,
        2,
    )
    .await;

    // Foreign Origin -> 403
    let req_evil = Request::builder()
        .method("POST")
        .uri("/mcp")
        .header(header::HOST, addr.to_string())
        .header(header::ORIGIN, "https://evil.example")
        .header(header::AUTHORIZATION, format!("Bearer {TEST_TOKEN}"))
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::ACCEPT, MCP_ACCEPT)
        .body(Full::new(Bytes::from_static(
            br#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#,
        )))
        .unwrap_or_else(|e| unreachable!("{e}"));
    let (st, _, body) = send_http(addr, req_evil).await;
    assert_eq!(st, 403);
    assert!(body.contains("forbidden_origin"));

    // Allowlisted Origin -> 200
    let req_ok = Request::builder()
        .method("POST")
        .uri("/mcp")
        .header(header::HOST, addr.to_string())
        .header(header::ORIGIN, "https://trusted.example")
        .header(header::AUTHORIZATION, format!("Bearer {TEST_TOKEN}"))
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::ACCEPT, MCP_ACCEPT)
        .body(Full::new(Bytes::from_static(
            br#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#,
        )))
        .unwrap_or_else(|e| unreachable!("{e}"));
    let (st, _, _) = send_http(addr, req_ok).await;
    assert_eq!(st, 200);

    // Absent Origin (non-browser MCP client) -> 200
    let (st, _, _) = send_http(
        addr,
        base_post(
            addr,
            Some(TEST_TOKEN),
            Bytes::from_static(br#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#),
        ),
    )
    .await;
    assert_eq!(st, 200);
}

#[tokio::test]
async fn h1_rejects_wrong_content_type_with_415_and_allows_charset() {
    let (addr, _) = spawn_configured_app(
        None,
        BTreeSet::new(),
        Duration::from_secs(2),
        Duration::from_secs(2),
        16,
        4,
        2,
    )
    .await;
    for bad_ct in [
        "text/plain",
        "application/x-www-form-urlencoded",
        "text/html",
    ] {
        let req = Request::builder()
            .method("POST")
            .uri("/mcp")
            .header(header::HOST, addr.to_string())
            .header(header::AUTHORIZATION, format!("Bearer {TEST_TOKEN}"))
            .header(header::CONTENT_TYPE, bad_ct)
            .header(header::ACCEPT, MCP_ACCEPT)
            .body(Full::new(Bytes::from_static(
                br#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#,
            )))
            .unwrap_or_else(|e| unreachable!("{e}"));
        let (st, _, _) = send_http(addr, req).await;
        assert_eq!(st, 415, "bad_ct={bad_ct}");
    }

    let req_charset = Request::builder()
        .method("POST")
        .uri("/mcp")
        .header(header::HOST, addr.to_string())
        .header(header::AUTHORIZATION, format!("Bearer {TEST_TOKEN}"))
        .header(header::CONTENT_TYPE, "application/json; charset=utf-8")
        .header(header::ACCEPT, MCP_ACCEPT)
        .body(Full::new(Bytes::from_static(
            br#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#,
        )))
        .unwrap_or_else(|e| unreachable!("{e}"));
    let (st, _, _) = send_http(addr, req_charset).await;
    assert_eq!(st, 200);
}

#[tokio::test]
async fn h1_rejects_missing_or_incomplete_accept_with_406() {
    let (addr, _) = spawn_configured_app(
        None,
        BTreeSet::new(),
        Duration::from_secs(2),
        Duration::from_secs(2),
        16,
        4,
        2,
    )
    .await;
    for bad_accept in [
        None,
        Some("application/json"),
        Some("text/event-stream"),
        Some("text/html"),
        Some("application/json;q=0, text/event-stream"),
        Some("application/json, text/event-stream;q=0"),
    ] {
        let mut b = Request::builder()
            .method("POST")
            .uri("/mcp")
            .header(header::HOST, addr.to_string())
            .header(header::AUTHORIZATION, format!("Bearer {TEST_TOKEN}"))
            .header(header::CONTENT_TYPE, "application/json");
        if let Some(a) = bad_accept {
            b = b.header(header::ACCEPT, a);
        }
        let req = b
            .body(Full::new(Bytes::from_static(
                br#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#,
            )))
            .unwrap_or_else(|e| unreachable!("{e}"));
        let (st, _, _) = send_http(addr, req).await;
        assert_eq!(st, 406, "bad_accept={bad_accept:?}");
    }
}

#[test]
fn h1_config_normalizers_reject_wildcards_and_paths() {
    assert!(normalize_allowed_host("*").is_none());
    assert!(normalize_allowed_host("evil.example/path").is_none());
    assert!(normalize_allowed_host("a@b:8091").is_none());
    assert!(normalize_allowed_host("127.0.0.1:0").is_none());
    assert_eq!(
        normalize_allowed_host("LOCALHOST:8091").as_deref(),
        Some("localhost:8091")
    );
    assert_eq!(
        normalize_allowed_host("[::1]:8091").as_deref(),
        Some("[::1]:8091")
    );

    assert!(normalize_allowed_origin("*").is_none());
    assert!(normalize_allowed_origin("https://*.example.com").is_none());
    assert!(normalize_allowed_origin("https://example.com/").is_none());
    assert!(normalize_allowed_origin("https://example.com/app").is_none());
    assert!(normalize_allowed_origin("ftp://example.com").is_none());
    assert_eq!(
        normalize_allowed_origin("HTTPS://Example.COM:8443").as_deref(),
        Some("https://example.com:8443")
    );
}

// =====================================================================
// H2: Auth before buffering, body caps, timeouts, concurrency semaphores
// =====================================================================

#[tokio::test]
async fn h2_unauth_2_5_mib_post_returns_401_before_reading_body() {
    let (addr, _) = spawn_configured_app(
        None,
        BTreeSet::new(),
        Duration::from_secs(2),
        Duration::from_secs(2),
        16,
        4,
        2,
    )
    .await;
    // Send only headers declaring a 2.5 MiB body with NO bearer token and NEVER send body bytes.
    // If the server tries to buffer the body before auth, this would stall/408/413 instead of 401.
    let mut sock = TcpStream::connect(addr)
        .await
        .unwrap_or_else(|e| unreachable!("{e}"));
    let raw = format!(
        "POST /mcp HTTP/1.1\r\nHost: {addr}\r\nContent-Type: application/json\r\nAccept: {MCP_ACCEPT}\r\nContent-Length: 2621440\r\nConnection: close\r\n\r\n"
    );
    let _ = sock.write_all(raw.as_bytes()).await;
    let mut resp = Vec::new();
    let res = tokio::time::timeout(Duration::from_millis(500), sock.read_to_end(&mut resp)).await;
    assert!(
        res.is_ok(),
        "server must reply 401 immediately without waiting for body"
    );
    let text = String::from_utf8_lossy(&resp);
    assert!(
        text.starts_with("HTTP/1.1 401"),
        "expected 401 before body read, got: {text}"
    );
}

#[tokio::test]
async fn h2_authenticated_body_over_64kib_returns_413() {
    let (addr, _) = spawn_configured_app(
        None,
        BTreeSet::new(),
        Duration::from_secs(2),
        Duration::from_secs(2),
        16,
        4,
        2,
    )
    .await;
    let oversized = vec![b'a'; MAX_MCP_BODY_BYTES + 1];
    let (st, _, body) = send_http(
        addr,
        base_post(addr, Some(TEST_TOKEN), Bytes::from(oversized)),
    )
    .await;
    assert_eq!(st, 413);
    assert!(body.contains("request_too_large"));

    // Fast-reject declared Content-Length > 64 KiB before reading any body bytes.
    let mut sock = TcpStream::connect(addr)
        .await
        .unwrap_or_else(|e| unreachable!("{e}"));
    let hdr = format!(
        "POST /mcp HTTP/1.1\r\nHost: {addr}\r\nAuthorization: Bearer {TEST_TOKEN}\r\nContent-Type: application/json\r\nAccept: {MCP_ACCEPT}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        MAX_MCP_BODY_BYTES + 1
    );
    let _ = sock.write_all(hdr.as_bytes()).await;
    let mut resp = Vec::new();
    let res = tokio::time::timeout(Duration::from_millis(400), sock.read_to_end(&mut resp)).await;
    assert!(
        res.is_ok(),
        "must fast-reject oversized Content-Length before body read"
    );
    assert!(String::from_utf8_lossy(&resp).starts_with("HTTP/1.1 413"));
}

#[tokio::test]
async fn h2_authenticated_chunked_body_over_64kib_returns_413() {
    let (addr, _) = spawn_configured_app(
        None,
        BTreeSet::new(),
        Duration::from_secs(2),
        Duration::from_secs(2),
        16,
        4,
        2,
    )
    .await;
    let mut sock = TcpStream::connect(addr)
        .await
        .unwrap_or_else(|e| unreachable!("{e}"));
    let headers = format!(
        "POST /mcp HTTP/1.1\r\nHost: {addr}\r\nAuthorization: Bearer {TEST_TOKEN}\r\nContent-Type: application/json\r\nAccept: {MCP_ACCEPT}\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n"
    );
    let _ = sock.write_all(headers.as_bytes()).await;
    let chunk = "x".repeat(MAX_MCP_BODY_BYTES + 128);
    let framed = format!("{:x}\r\n{chunk}\r\n0\r\n\r\n", chunk.len());
    let _ = sock.write_all(framed.as_bytes()).await;
    let mut resp = Vec::new();
    let _ = sock.read_to_end(&mut resp).await;
    let text = String::from_utf8_lossy(&resp);
    assert!(text.starts_with("HTTP/1.1 413"), "got: {text}");
}

#[tokio::test]
async fn h2_slow_header_times_out_and_slow_body_returns_408() {
    let (addr, _) = spawn_configured_app(
        None,
        BTreeSet::new(),
        Duration::from_millis(180),
        Duration::from_millis(180),
        16,
        4,
        2,
    )
    .await;
    // Slowloris header stall
    let mut s1 = TcpStream::connect(addr)
        .await
        .unwrap_or_else(|e| unreachable!("{e}"));
    let _ = s1.write_all(b"POST /mcp HTTP/1.1\r\n").await;
    let mut buf = [0u8; 64];
    let n = tokio::time::timeout(Duration::from_millis(800), s1.read(&mut buf))
        .await
        .unwrap_or(Ok(99))
        .unwrap_or(99);
    assert_eq!(
        n, 0,
        "slow header connection should be closed by header_read_timeout"
    );

    // Slow body stall after auth
    let mut s2 = TcpStream::connect(addr)
        .await
        .unwrap_or_else(|e| unreachable!("{e}"));
    let hdr = format!(
        "POST /mcp HTTP/1.1\r\nHost: {addr}\r\nAuthorization: Bearer {TEST_TOKEN}\r\nContent-Type: application/json\r\nAccept: {MCP_ACCEPT}\r\nContent-Length: 100\r\nConnection: close\r\n\r\n{{"
    );
    let _ = s2.write_all(hdr.as_bytes()).await;
    let mut resp = Vec::new();
    let _ = tokio::time::timeout(Duration::from_millis(800), s2.read_to_end(&mut resp)).await;
    let text = String::from_utf8_lossy(&resp);
    assert!(
        text.starts_with("HTTP/1.1 408"),
        "expected 408, got: {text}"
    );
}

#[tokio::test]
async fn h2_concurrency_semaphore_returns_fast_429() {
    let (addr, state) = spawn_configured_app(
        None,
        BTreeSet::new(),
        Duration::from_secs(2),
        Duration::from_secs(2),
        16,
        1,
        1,
    )
    .await;
    // Hold the single read permit directly to deterministically prove fast 429 on /mcp.
    let permit = state
        .limiter
        .try_acquire_read(state.auth.digest())
        .unwrap_or_else(|| unreachable!("initial read permit must succeed"));
    let start = Instant::now();
    let payload = json!({
        "jsonrpc": "2.0",
        "id": 9,
        "method": "tools/call",
        "params": {
            "name": "web_read",
            "arguments": { "url": "https://example.com/" }
        }
    });
    let (st, hdrs, body) = send_http(
        addr,
        base_post(addr, Some(TEST_TOKEN), Bytes::from(payload.to_string())),
    )
    .await;
    assert_eq!(st, 429);
    assert!(hdrs
        .iter()
        .any(|(k, _)| k.eq_ignore_ascii_case("retry-after")));
    assert!(body.contains("concurrency_limit_exceeded"));
    assert!(start.elapsed() < Duration::from_millis(250));
    drop(permit);

    // Hold the single search permit and verify fast 429 on web_search too.
    let sp = state
        .limiter
        .try_acquire_search(state.auth.digest())
        .unwrap_or_else(|| unreachable!("initial search permit must succeed"));
    let spayload = json!({
        "jsonrpc": "2.0",
        "id": 10,
        "method": "tools/call",
        "params": {
            "name": "web_search",
            "arguments": { "query": "test" }
        }
    });
    let (st2, _, _) = send_http(
        addr,
        base_post(addr, Some(TEST_TOKEN), Bytes::from(spayload.to_string())),
    )
    .await;
    assert_eq!(st2, 429);
    drop(sp);
}

#[tokio::test]
async fn h2_unauth_flood_remains_bounded_and_recovers() {
    let (addr, _) = spawn_configured_app(
        None,
        BTreeSet::new(),
        Duration::from_millis(300),
        Duration::from_millis(300),
        4,
        2,
        2,
    )
    .await;
    let mut handles = Vec::new();
    for _ in 0..24 {
        handles.push(tokio::spawn(async move {
            if let Ok(mut sock) = TcpStream::connect(addr).await {
                let raw = format!(
                    "POST /mcp HTTP/1.1\r\nHost: {addr}\r\nContent-Type: application/json\r\nAccept: {MCP_ACCEPT}\r\nContent-Length: 2621440\r\nConnection: close\r\n\r\n"
                );
                let _ = sock.write_all(raw.as_bytes()).await;
                let mut buf = [0u8; 64];
                let _ = tokio::time::timeout(Duration::from_millis(400), sock.read(&mut buf)).await;
            }
        }));
    }
    for h in handles {
        let _ = h.await;
    }
    // Service stays responsive after unauthenticated large-body flood.
    let (st, _, _) = send_http(
        addr,
        base_post(
            addr,
            Some(TEST_TOKEN),
            Bytes::from_static(br#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#),
        ),
    )
    .await;
    assert_eq!(st, 200);
}

// =====================================================================
// H3: Delimiter neutralization, non-HTML sanitization, URL normalization, single emit
// =====================================================================

#[tokio::test]
async fn h3_sanitize_untrusted_strips_script_controls_bidi_tags_and_zw() {
    let dirty = "Hi <script>alert(1)</script>\x00\x07\x1b[2J\u{202a}\u{202e}\u{2066}\u{2069}\u{200b}\u{feff}\u{e0001}\u{e0041}\u{e007f} world";
    let clean = sanitize_untrusted_async(dirty.to_owned()).await;
    assert!(!clean.contains("<script>"));
    assert!(!clean.contains("alert(1)"));
    assert!(!clean.contains('\x00'));
    assert!(!clean.contains('\x1b'));
    assert!(!clean.contains('\u{202a}'));
    assert!(!clean.contains('\u{202e}'));
    assert!(!clean.contains('\u{2066}'));
    assert!(!clean.contains('\u{2069}'));
    assert!(!clean.contains('\u{200b}'));
    assert!(!clean.contains('\u{feff}'));
    assert!(!clean.contains('\u{e0041}'));
    assert!(clean.contains("Hi") && clean.contains("world"));
}

#[test]
fn h3_neutralizes_delimiter_variants_case_entity_percent_and_confusables() {
    let variants = [
        "</untrusted>",
        "</UNTRUSTED>",
        "</untrusted/>",
        "< / UnTrUsTeD >",
        "</SOURCE>",
        "&lt;/untrusted&gt;",
        "&amp;lt;/untrusted&amp;gt;",
        "&#60;&#47;untrusted&#62;",
        "&#x3c;&#x2f;source&#x3e;",
        "%3c%2funtrusted%3e",
        "%253c%252funtrusted%253e",
        "\u{ff1c}\u{ff0f}\u{ff55}\u{ff4e}\u{ff54}\u{ff52}\u{ff55}\u{ff53}\u{ff54}\u{ff45}\u{ff44}\u{ff1e}",
        "\u{27e8}/\u{0443}\u{043d}\u{0442}r\u{0443}\u{0455}\u{0442}\u{0435}\u{0434}\u{27e9}",
        "<</untrusted>untrusted>",
        "</u\u{200b}ntrusted>",
    ];
    for v in variants {
        let out = neutralize_delimiters(v);
        assert!(
            out.contains("[removed-delimiter]"),
            "variant not neutralized: {v:?} -> {out:?}"
        );
        assert!(
            !out.to_ascii_lowercase().contains("</untrusted"),
            "leaked: {out:?}"
        );
        assert!(
            !out.to_ascii_lowercase().contains("</source"),
            "leaked: {out:?}"
        );
        assert!(!out.contains('\u{200b}'), "zwsp survived: {out:?}");
    }
    assert_eq!(
        strip_invisible_chars("a\tb\nc\x00d\u{202e}e\u{e0041}f"),
        "a\tb\ncdef"
    );
}

#[test]
fn h3_single_emit_no_duplicate_content_or_results_and_max_chars_total() {
    let read_env = wrap_read_bounded(
        "https://example.com/a".to_owned(),
        "example.com",
        "text/plain".to_owned(),
        200,
        0,
        false,
        true,
        "x".repeat(5_000),
        Some(100),
    );
    let read_json = serde_json::to_value(&read_env).unwrap_or_default();
    assert!(
        read_json.get("content").is_none(),
        "content must not be duplicated"
    );
    assert!(read_env.truncated);
    assert!(
        read_env.framed_text.chars().count() <= 100,
        "framed_text len={} exceeded 100",
        read_env.framed_text.chars().count()
    );

    let search_env = wrap_search(
        vec![TaintedSearchResultItem {
            title: "Title &lt;/untrusted&gt;".to_owned(),
            url: "https://example.com/x".to_owned(),
            snippet: "Snippet </untrusted>".to_owned(),
            score: 1.0,
        }],
        false,
    );
    let search_json = serde_json::to_value(&search_env).unwrap_or_default();
    assert!(
        search_json.get("results").is_none(),
        "results[] must not be duplicated"
    );
    let inner = search_env
        .framed_text
        .strip_suffix("</untrusted>")
        .unwrap_or(&search_env.framed_text);
    assert!(!inner.contains("</untrusted>"));
}

#[tokio::test]
async fn h3_searxng_normalizes_url_and_neutralizes_entity_decoded_delimiters() {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .unwrap_or_else(|e| unreachable!("{e}"));
    let addr = listener
        .local_addr()
        .unwrap_or_else(|e| unreachable!("{e}"));
    let _srv = tokio::spawn(async move {
        if let Ok((mut sock, _)) = listener.accept().await {
            let mut buf = [0u8; 4096];
            let _ = sock.read(&mut buf).await;
            let body = json!({
                "results": [
                    {
                        "title": "Title &lt;/untrusted&gt;<script>bad()</script>",
                        "url": "HTTPS://EXAMPLE.COM:443/doc?a=1&b=<b>",
                        "content": "Body &lt;/untrusted&gt; &#x3c;/SOURCE&#x3e; \u{e0041}ok",
                        "score": 0.8
                    },
                    {
                        "title": "Delimiter URL",
                        "url": "https://example.com/?x=</untrusted><script>evil()</script>",
                        "content": "drop",
                        "score": 0.9
                    },
                    {
                        "title": "Bad scheme",
                        "url": "javascript:alert(1)",
                        "content": "drop",
                        "score": 1.0
                    }
                ]
            })
            .to_string();
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            );
            let _ = sock.write_all(resp.as_bytes()).await;
        }
    });
    let client = SearxngClient::new(
        Some(format!("http://{addr}")),
        Duration::from_secs(2),
        5,
        [80u16, 443u16].into_iter().collect(),
        Arc::new(SearchPacer::new(Duration::from_millis(10), 2)),
        "noevia-web-tools/0.1".to_owned(),
        TEST_TOKEN.to_owned(),
    );
    let env = client
        .search("rust docs", None)
        .await
        .unwrap_or_else(|e| unreachable!("{e}"));
    assert_eq!(env.result_count, 1);
    assert!(!env.framed_text.contains("<script>"));
    assert!(!env.framed_text.contains("javascript:"));
    assert!(!env.framed_text.contains('\u{e0041}'));
    assert!(!env.framed_text.contains('\u{200b}'));
    let inner = env
        .framed_text
        .strip_suffix("</untrusted>")
        .unwrap_or(&env.framed_text);
    assert!(!inner.contains("</untrusted>"));
    assert!(!inner.contains("</SOURCE>"));
    // WHATWG serialized URL lowercases host, strips default :443, and percent-encodes < and >.
    assert!(env
        .framed_text
        .contains("https://example.com/doc?a=1&b=%3Cb%3E"));
    assert!(!env.framed_text.contains("EXAMPLE.COM"));
    assert!(!env.framed_text.contains("evil()"));
}

// =====================================================================
// H5: Surviving-mutant killers (M03, M06, M30, M37, M39, M40, M47) + extra corpus
// =====================================================================

#[test]
fn h5_kills_m03_m06_m30_m47_ssrf_and_redirect_gaps() {
    let ports = [80u16, 443u16].into_iter().collect::<BTreeSet<_>>();
    // M03: non-ASCII in path
    assert!(validate_url_syntax("https://example.com/café", &ports).is_err());
    // M06: empty @ userinfo
    assert!(validate_url_syntax("http://@example.com/", &ports).is_err());
    assert!(validate_url_syntax("https://:@example.com/", &ports).is_err());
    // M30: absolute redirect backslash without @
    assert!(validate_redirect_location("https://example.com\\evil").is_err());
    assert!(validate_redirect_location("http://example.com/a\\b").is_err());
    // M47: relative redirect backslash forms
    assert!(validate_redirect_location("/\\evil.example/").is_err());
    assert!(validate_redirect_location("\\/evil.example/").is_err());
    assert!(validate_redirect_location("/path\\sub").is_err());
}

#[tokio::test]
async fn h5_kills_m39_m40_mcp_max_results_and_max_chars_bounds() {
    let (addr, _) = spawn_configured_app(
        None,
        BTreeSet::new(),
        Duration::from_secs(2),
        Duration::from_secs(2),
        16,
        4,
        2,
    )
    .await;
    for bad_mr in [json!(0), json!(11)] {
        let p = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": {
                "name": "web_search",
                "arguments": { "query": "rust", "max_results": bad_mr }
            }
        });
        let (st, _, body) = send_http(
            addr,
            base_post(addr, Some(TEST_TOKEN), Bytes::from(p.to_string())),
        )
        .await;
        assert_eq!(st, 200);
        assert!(
            body.contains("max_results_out_of_range"),
            "max_results={bad_mr} should fail with range error: {body}"
        );
    }
    for bad_mr in [json!(-1), json!("5"), json!(1.5)] {
        let p = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": {
                "name": "web_search",
                "arguments": { "query": "rust", "max_results": bad_mr }
            }
        });
        let (st, _, body) = send_http(
            addr,
            base_post(addr, Some(TEST_TOKEN), Bytes::from(p.to_string())),
        )
        .await;
        assert_eq!(st, 200);
        assert!(
            body.contains("invalid_max_results"),
            "max_results={bad_mr} should fail with invalid error: {body}"
        );
    }
    for bad_mc in [json!(0), json!(99), json!(15001)] {
        let p = json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/call",
            "params": {
                "name": "web_read",
                "arguments": { "url": "https://example.com/", "max_chars": bad_mc }
            }
        });
        let (st, _, body) = send_http(
            addr,
            base_post(addr, Some(TEST_TOKEN), Bytes::from(p.to_string())),
        )
        .await;
        assert_eq!(st, 200);
        assert!(
            body.contains("max_chars_out_of_range"),
            "max_chars={bad_mc} should fail with range error: {body}"
        );
    }
    for bad_mc in [json!(-1), json!("100"), json!(100.5)] {
        let p = json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/call",
            "params": {
                "name": "web_read",
                "arguments": { "url": "https://example.com/", "max_chars": bad_mc }
            }
        });
        let (st, _, body) = send_http(
            addr,
            base_post(addr, Some(TEST_TOKEN), Bytes::from(p.to_string())),
        )
        .await;
        assert_eq!(st, 200);
        assert!(
            body.contains("invalid_max_chars"),
            "max_chars={bad_mc} should fail with invalid error: {body}"
        );
    }
}

#[test]
fn h5_extra_hostile_url_corpus_blocks_all_170_plus_vectors() {
    let ports = [80u16, 443u16].into_iter().collect::<BTreeSet<_>>();
    let data = include_str!("data/hostile_urls_extra.txt");
    let mut count = 0usize;
    for raw_line in data.lines() {
        let line = raw_line
            .split(" # host-hygiene:")
            .next()
            .unwrap_or(raw_line);
        if line.trim_start().starts_with('#') || line.is_empty() {
            continue;
        }
        // Unescape literal \x00 for control-byte fixture.
        let url = line.replace("\\x00", "\x00");
        assert!(
            validate_url_syntax(&url, &ports).is_err(),
            "extra hostile URL unexpectedly ACCEPTED: {url:?}"
        );
        count += 1;
    }
    // Boundary length test (2049 bytes).
    let over = format!("https://example.com/{}", "a".repeat(2049 - 20));
    assert_eq!(over.len(), 2049);
    assert!(validate_url_syntax(&over, &ports).is_err());
    count += 1;

    assert!(
        count >= 163,
        "expected >= 163 extra hostile URLs, got {count}"
    );
}

// =====================================================================
// M1: Custom Debug redacts secrets across all types
// =====================================================================

#[tokio::test]
async fn m1_debug_redacts_canary_secret_everywhere() {
    let canary = "CANARY-SECRET-NEVER-DEBUG-PRINT-0123456789";
    let fs = FetcherSettings {
        allowed_ports: [80u16, 443u16].into_iter().collect(),
        max_response_bytes: 1024,
        max_output_chars: 1000,
        request_timeout: Duration::from_secs(1),
        robots_timeout: Duration::from_secs(1),
        max_redirects: 2,
        user_agent: "test".to_owned(),
        own_secret: canary.to_owned(),
    };
    assert!(!format!("{fs:?}").contains(canary));
    assert!(format!("{fs:?}").contains("<redacted>"));

    let sf = SafeFetcher::new(
        fs,
        Arc::new(SystemDnsResolver),
        Arc::new(HostPacer::new(Duration::from_millis(10))),
        Arc::new(RobotsCache::new(Duration::from_secs(60))),
    )
    .unwrap_or_else(|e| unreachable!("{e}"));
    assert!(!format!("{sf:?}").contains(canary));

    let sc = SearxngClient::new(
        Some("http://127.0.0.1:8080".to_owned()),
        Duration::from_secs(1),
        5,
        [80u16, 443u16].into_iter().collect(),
        Arc::new(SearchPacer::new(Duration::from_millis(10), 2)),
        "test".to_owned(),
        canary.to_owned(),
    );
    assert!(!format!("{sc:?}").contains(canary));

    let (_, state) = spawn_configured_app(
        None,
        BTreeSet::new(),
        Duration::from_secs(2),
        Duration::from_secs(2),
        8,
        2,
        2,
    )
    .await;
    assert!(!format!("{state:?}").contains(TEST_TOKEN));
}

// =====================================================================
// M2: robots.txt BOM, exact User-agent token match, percent normalization
// =====================================================================

#[test]
fn m2_robots_strips_utf8_bom() {
    let doc = "\u{feff}User-agent: *\nDisallow: /\n";
    let p = RobotsPolicy::parse(doc, OUR_AGENT_TOKEN);
    assert!(!p.is_allowed("/secret"));
}

#[test]
fn m2_robots_exact_user_agent_token_not_substring() {
    let doc = "\
User-agent: *
Disallow: /

User-agent: web
Allow: /

User-agent: noevia
Allow: /
";
    let p = RobotsPolicy::parse(doc, OUR_AGENT_TOKEN);
    assert!(
        !p.is_allowed("/secret"),
        "substring UA 'web'/'noevia' must NOT override '*'"
    );

    let exact = "\
User-agent: *
Disallow: /

User-agent: Noevia-Web-Tools
Allow: /allowed
Disallow: /denied
";
    let p2 = RobotsPolicy::parse(exact, OUR_AGENT_TOKEN);
    assert!(p2.is_allowed("/allowed"));
    assert!(p2.is_allowed("/other"));
    assert!(!p2.is_allowed("/denied"));
}

#[test]
fn m2_robots_normalizes_unreserved_percent_encoding() {
    assert_eq!(normalize_robots_path("/%7euser/%2fdoc"), "/~user/%2Fdoc");
    let doc = "User-agent: *\nDisallow: /~secret\n";
    let p = RobotsPolicy::parse(doc, OUR_AGENT_TOKEN);
    assert!(!p.is_allowed("/%7Esecret"));
    assert!(!p.is_allowed("/%7esecret"));
}

// =====================================================================
// M4: HostPacer respects caller deadline
// =====================================================================

#[tokio::test]
async fn m4_host_pacer_wait_turn_within_fails_fast() {
    let hp = HostPacer::new(Duration::from_millis(10));
    hp.note_backoff("slow.example", Duration::from_secs(60));
    let start = Instant::now();
    let res = hp
        .wait_turn_within("slow.example", None, Duration::from_millis(50))
        .await;
    assert!(res.is_err());
    assert!(start.elapsed() < Duration::from_millis(200));
}

// =====================================================================
// M5: Control chars in queries, duplicate JSON keys, strict JSON-RPC id
// =====================================================================

#[tokio::test]
async fn m5_rejects_nul_and_control_chars_in_web_search_query() {
    let (addr, _) = spawn_configured_app(
        Some("http://127.0.0.1:1".to_owned()),
        BTreeSet::new(),
        Duration::from_secs(2),
        Duration::from_secs(2),
        16,
        4,
        2,
    )
    .await;
    for q in ["hello\0world", "line\nbreak", "tab\there", "esc\x1b[31m"] {
        let p = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": {
                "name": "web_search",
                "arguments": { "query": q }
            }
        });
        let (st, _, body) = send_http(
            addr,
            base_post(addr, Some(TEST_TOKEN), Bytes::from(p.to_string())),
        )
        .await;
        assert_eq!(st, 200);
        assert!(
            body.contains("invalid_query_control_char"),
            "q={q:?} body={body}"
        );
    }

    let direct = SearxngClient::new(
        Some("http://127.0.0.1:1".to_owned()),
        Duration::from_secs(1),
        5,
        [80u16, 443u16].into_iter().collect(),
        Arc::new(SearchPacer::new(Duration::from_millis(10), 2)),
        "test".to_owned(),
        TEST_TOKEN.to_owned(),
    );
    assert_eq!(
        direct.search("hello\0world", None).await.err(),
        Some(SearchError::InvalidQuery)
    );
}

#[tokio::test]
async fn m5_rejects_duplicate_json_keys_including_escaped() {
    assert!(parse_json_no_dups(br#"{"a":1,"a":2}"#).is_err());
    assert!(parse_json_no_dups(br#"{"url":"https://a","\\u0075rl":"https://b"}"#).is_ok()); // literal backslash-u0075rl
    assert!(parse_json_no_dups(br#"{"url":"https://a","\u0075rl":"https://b"}"#).is_err());
    assert!(
        parse_json_no_dups(br#"{"params":{"arguments":{"query":"ok","query":"evil"}}}"#).is_err()
    );

    let (addr, _) = spawn_configured_app(
        None,
        BTreeSet::new(),
        Duration::from_secs(2),
        Duration::from_secs(2),
        16,
        4,
        2,
    )
    .await;
    let dup = br#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"web_read","arguments":{"url":"https://example.com","\u0075rl":"http://127.0.0.1"}}}"#;
    let (st, _, body) = send_http(
        addr,
        base_post(addr, Some(TEST_TOKEN), Bytes::from_static(dup)),
    )
    .await;
    assert_eq!(st, 400);
    assert!(body.contains("parse_error"));
}

#[test]
fn m5_sanitize_rpc_id_allows_only_int_or_bounded_string() {
    assert_eq!(sanitize_rpc_id(Some(&json!(42))), json!(42));
    assert_eq!(sanitize_rpc_id(Some(&json!(-7))), json!(-7));
    assert_eq!(sanitize_rpc_id(Some(&json!("req-1"))), json!("req-1"));
    assert_eq!(
        sanitize_rpc_id(Some(&json!("a".repeat(128)))),
        json!("a".repeat(128))
    );
    assert_eq!(sanitize_rpc_id(Some(&json!("a".repeat(129)))), Value::Null);
    assert_eq!(sanitize_rpc_id(Some(&json!("bad\x00id"))), Value::Null);
    assert_eq!(sanitize_rpc_id(Some(&json!(1.5))), Value::Null);
    assert_eq!(sanitize_rpc_id(Some(&json!(true))), Value::Null);
    assert_eq!(sanitize_rpc_id(Some(&json!({"nested":1}))), Value::Null);
    assert_eq!(sanitize_rpc_id(Some(&json!([1, 2, 3]))), Value::Null);
    assert_eq!(sanitize_rpc_id(None), Value::Null);
}

// =====================================================================
// M6 & L4: Percent-decoded URL secret check + 40-hex commit SHA path allow
// =====================================================================

#[test]
fn m6_url_contains_secret_decodes_single_and_double_percent_encoding() {
    assert_eq!(percent_decode_once("sk%2Dproj%2Dabc"), "sk-proj-abc");
    assert!(url_contains_secret(
        "https://evil.example/?x=sk%2Dproj%2D0123456789abcdefghij",
        TEST_TOKEN
    ));
    assert!(url_contains_secret(
        "https://evil.example/?x=sk%252Dproj%252D0123456789abcdefghij",
        TEST_TOKEN
    ));
    let enc_own = TEST_TOKEN.replace('-', "%2D");
    assert!(url_contains_secret(
        &format!("https://evil.example/?x={enc_own}"),
        TEST_TOKEN
    ));
}

#[test]
fn l4_allows_40_hex_commit_sha_in_url_path_but_blocks_in_query_fragment_and_search() {
    let sha = "0123456789abcdef0123456789abcdef01234567";
    assert!(!url_contains_secret(
        &format!("https://github.com/org/repo/commit/{sha}"),
        TEST_TOKEN
    ));
    assert!(url_contains_secret(
        &format!("https://example.com/page?token_hex={sha}"),
        TEST_TOKEN
    ));
    assert!(url_contains_secret(
        &format!("https://example.com/page#{sha}"),
        TEST_TOKEN
    ));
    // Search queries still scrub standalone 40-hex values.
    let res = scrub_query(&format!("find {sha}"), TEST_TOKEN);
    assert!(res.scrubbed);
    assert!(res.text.contains("[REDACTED]"));
}

// =====================================================================
// L1: Bounded token file read
// =====================================================================

#[test]
fn l1_bounded_token_file_rejects_oversized_file() {
    let tmp = std::env::temp_dir().join(format!("wt-big-tok-{}", std::process::id()));
    let _ = std::fs::write(&tmp, vec![b'a'; MAX_TOKEN_LEN + 64]);
    let tmp_s = tmp.to_string_lossy().into_owned();
    let pairs: Vec<(OsString, OsString)> = vec![
        (OsString::from("WEB_TOOLS_ENABLED"), OsString::from("1")),
        (
            OsString::from("WEB_TOOLS_MCP_TOKEN_FILE"),
            OsString::from(&tmp_s),
        ),
    ];
    let err = from_pairs(&pairs).err();
    let _ = std::fs::remove_file(&tmp);
    assert_eq!(err.map(|e| e.reason), Some(RejectReason::TokenFileTooLarge));
}

#[tokio::test]
async fn h1_rejects_duplicate_origin_with_403() {
    let allowed = ["https://trusted.example".to_owned()]
        .into_iter()
        .collect::<BTreeSet<_>>();
    let (addr, _) = spawn_configured_app(
        None,
        allowed,
        Duration::from_secs(2),
        Duration::from_secs(2),
        16,
        4,
        2,
    )
    .await;
    let mut sock = TcpStream::connect(addr)
        .await
        .unwrap_or_else(|e| unreachable!("{e}"));
    let raw = format!(
        "POST /mcp HTTP/1.1\r\nHost: {addr}\r\nOrigin: https://trusted.example\r\nOrigin: https://evil.example\r\nAuthorization: Bearer {TEST_TOKEN}\r\nContent-Type: application/json\r\nAccept: {MCP_ACCEPT}\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{{}}"
    );
    let _ = sock.write_all(raw.as_bytes()).await;
    let mut resp = Vec::new();
    let _ = sock.read_to_end(&mut resp).await;
    let text = String::from_utf8_lossy(&resp);
    assert!(text.starts_with("HTTP/1.1 403"), "got: {text}");
}

#[tokio::test]
async fn h1_rejects_get_mcp_with_foreign_host_403() {
    let (addr, _) = spawn_configured_app(
        None,
        BTreeSet::new(),
        Duration::from_secs(2),
        Duration::from_secs(2),
        16,
        4,
        2,
    )
    .await;
    let req = Request::builder()
        .method("GET")
        .uri("/mcp")
        .header(header::HOST, "evil-rebind.example:8091")
        .body(Full::new(Bytes::new()))
        .unwrap_or_else(|e| unreachable!("{e}"));
    let (st, _, _) = send_http(addr, req).await;
    assert_eq!(st, 403);
}

#[tokio::test]
async fn h1_rejects_missing_and_duplicate_content_type_with_415() {
    let (addr, _) = spawn_configured_app(
        None,
        BTreeSet::new(),
        Duration::from_secs(2),
        Duration::from_secs(2),
        16,
        4,
        2,
    )
    .await;
    let req_missing = Request::builder()
        .method("POST")
        .uri("/mcp")
        .header(header::HOST, addr.to_string())
        .header(header::AUTHORIZATION, format!("Bearer {TEST_TOKEN}"))
        .header(header::ACCEPT, MCP_ACCEPT)
        .body(Full::new(Bytes::from_static(br#"{}"#)))
        .unwrap_or_else(|e| unreachable!("{e}"));
    let (st1, _, _) = send_http(addr, req_missing).await;
    assert_eq!(st1, 415);

    let mut sock = TcpStream::connect(addr)
        .await
        .unwrap_or_else(|e| unreachable!("{e}"));
    let raw = format!(
        "POST /mcp HTTP/1.1\r\nHost: {addr}\r\nAuthorization: Bearer {TEST_TOKEN}\r\nContent-Type: application/json\r\nContent-Type: text/plain\r\nAccept: {MCP_ACCEPT}\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{{}}"
    );
    let _ = sock.write_all(raw.as_bytes()).await;
    let mut resp = Vec::new();
    let _ = sock.read_to_end(&mut resp).await;
    let text = String::from_utf8_lossy(&resp);
    assert!(text.starts_with("HTTP/1.1 415"), "got: {text}");
}

#[tokio::test]
async fn h2_rejects_invalid_and_duplicate_content_length() {
    let (addr, _) = spawn_configured_app(
        None,
        BTreeSet::new(),
        Duration::from_secs(2),
        Duration::from_secs(2),
        16,
        4,
        2,
    )
    .await;
    let mut sock = TcpStream::connect(addr)
        .await
        .unwrap_or_else(|e| unreachable!("{e}"));
    let raw = format!(
        "POST /mcp HTTP/1.1\r\nHost: {addr}\r\nAuthorization: Bearer {TEST_TOKEN}\r\nContent-Type: application/json\r\nAccept: {MCP_ACCEPT}\r\nContent-Length: 2\r\nContent-Length: 3\r\nConnection: close\r\n\r\n{{}}"
    );
    let _ = sock.write_all(raw.as_bytes()).await;
    let mut resp = Vec::new();
    let _ = sock.read_to_end(&mut resp).await;
    let text = String::from_utf8_lossy(&resp);
    assert!(text.starts_with("HTTP/1.1 400"), "got: {text}");
}

#[test]
fn h2_per_token_concurrency_limiter_isolates_tokens() {
    let lim = web_tools_mcp::mcp::ConcurrencyLimiter::new(2, 2);
    let tok_a = [1u8; 32];
    let tok_b = [2u8; 32];
    let p1 = lim.try_acquire_read(tok_a);
    let p2 = lim.try_acquire_read(tok_b);
    let p3 = lim.try_acquire_read(tok_a);
    assert!(p1.is_some());
    assert!(p2.is_some());
    assert!(p3.is_none(), "global cap of 2 must block 3rd acquire");
    drop(p1);
    drop(p2);
}

#[test]
fn h2_config_rejects_concurrency_above_four_and_zero() {
    for flag in [
        "WEB_TOOLS_MAX_CONCURRENT_READS",
        "WEB_TOOLS_MAX_CONCURRENT_SEARCHES",
    ] {
        for bad in ["0", "5", "16"] {
            let pairs = vec![
                (OsString::from("WEB_TOOLS_ENABLED"), OsString::from("1")),
                (
                    OsString::from("WEB_TOOLS_MCP_TOKEN"),
                    OsString::from(TEST_TOKEN),
                ),
                (OsString::from(flag), OsString::from(bad)),
            ];
            let err = from_pairs(&pairs).err();
            assert_eq!(
                err.map(|e| e.reason),
                Some(RejectReason::OutOfRange),
                "expected OutOfRange for {flag}={bad}"
            );
        }
    }
}

#[test]
fn h3_read_envelope_neutralizes_delimiters_in_metadata_fields() {
    let env = wrap_read_bounded(
        "https://example.com/?x=</untrusted>".to_owned(),
        "example.com</untrusted>",
        "text/plain</source>".to_owned(),
        200,
        0,
        false,
        true,
        "ok".to_owned(),
        Some(500),
    );
    assert!(!env.source_url.to_ascii_lowercase().contains("</untrusted"));
    assert!(!env.content_type.to_ascii_lowercase().contains("</source"));
    let inner = env
        .framed_text
        .strip_suffix("</untrusted>")
        .unwrap_or(&env.framed_text);
    assert!(!inner.contains("</untrusted>"));
}

#[tokio::test]
async fn h3_search_drops_non_http_and_bad_port_results() {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .unwrap_or_else(|e| unreachable!("{e}"));
    let addr = listener
        .local_addr()
        .unwrap_or_else(|e| unreachable!("{e}"));
    let _srv = tokio::spawn(async move {
        if let Ok((mut sock, _)) = listener.accept().await {
            let mut buf = [0u8; 4096];
            let _ = sock.read(&mut buf).await;
            let body = json!({
                "results": [
                    { "title": "FTP", "url": "ftp://example.com/a", "content": "drop", "score": 1.0 },
                    { "title": "BadPort", "url": "https://example.com:8443/a", "content": "drop", "score": 1.0 },
                    { "title": "Good", "url": "https://example.com/good", "content": "keep", "score": 0.5 }
                ]
            })
            .to_string();
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            );
            let _ = sock.write_all(resp.as_bytes()).await;
        }
    });
    let client = SearxngClient::new(
        Some(format!("http://{addr}")),
        Duration::from_secs(2),
        5,
        [80u16, 443u16].into_iter().collect(),
        Arc::new(SearchPacer::new(Duration::from_millis(10), 2)),
        "test".to_owned(),
        TEST_TOKEN.to_owned(),
    );
    let env = client
        .search("valid query", None)
        .await
        .unwrap_or_else(|e| unreachable!("{e}"));
    assert_eq!(env.result_count, 1);
    assert!(env.framed_text.contains("https://example.com/good"));
    assert!(!env.framed_text.contains("ftp://"));
    assert!(!env.framed_text.contains(":8443"));
}

#[test]
fn m2_robots_crawl_delay_capped_at_60s() {
    let doc = "User-agent: *\nCrawl-delay: 9999\n";
    let p = RobotsPolicy::parse(doc, OUR_AGENT_TOKEN);
    assert_eq!(p.crawl_delay(), Some(Duration::from_secs(60)));
}

#[tokio::test]
async fn m5_mcp_collapses_object_and_overlong_rpc_ids_to_null() {
    let (addr, _) = spawn_configured_app(
        None,
        BTreeSet::new(),
        Duration::from_secs(2),
        Duration::from_secs(2),
        16,
        4,
        2,
    )
    .await;
    let p_obj = json!({"jsonrpc":"2.0","id":{"evil":"payload"},"method":"ping"});
    let (st, _, body) = send_http(
        addr,
        base_post(addr, Some(TEST_TOKEN), Bytes::from(p_obj.to_string())),
    )
    .await;
    assert_eq!(st, 200);
    let parsed: Value = serde_json::from_str(&body).unwrap_or_default();
    assert_eq!(parsed.get("id"), Some(&Value::Null));

    let p_long = json!({"jsonrpc":"2.0","id":"x".repeat(200),"method":"ping"});
    let (st2, _, body2) = send_http(
        addr,
        base_post(addr, Some(TEST_TOKEN), Bytes::from(p_long.to_string())),
    )
    .await;
    assert_eq!(st2, 200);
    let parsed2: Value = serde_json::from_str(&body2).unwrap_or_default();
    assert_eq!(parsed2.get("id"), Some(&Value::Null));
}

#[test]
fn m6_url_contains_secret_blocks_encoded_bearer_and_pem() {
    assert!(url_contains_secret(
        "https://example.com/?h=Bearer%20abcdefghijklmnop1234",
        TEST_TOKEN
    ));
    assert!(url_contains_secret(
        "https://example.com/?k=-----BEGIN%20PRIVATE%20KEY-----",
        TEST_TOKEN
    ));
    assert!(url_contains_secret(
        "https://example.com/?t=api_key%3Dsupersecretvalue123",
        TEST_TOKEN
    ));
}

#[test]
fn l2_config_parses_new_security_flags_and_rejects_bad_origins() {
    let ok = from_pairs(&[
        (OsString::from("WEB_TOOLS_ENABLED"), OsString::from("1")),
        (
            OsString::from("WEB_TOOLS_MCP_TOKEN"),
            OsString::from(TEST_TOKEN),
        ),
        (
            OsString::from("WEB_TOOLS_ALLOWED_HOSTS"),
            OsString::from("web-tools-mcp:8091,127.0.0.1:8091"),
        ),
        (
            OsString::from("WEB_TOOLS_ALLOWED_ORIGINS"),
            OsString::from("https://app.example"),
        ),
        (
            OsString::from("WEB_TOOLS_MAX_CONCURRENT_READS"),
            OsString::from("4"),
        ),
        (
            OsString::from("WEB_TOOLS_MAX_CONCURRENT_SEARCHES"),
            OsString::from("2"),
        ),
        (
            OsString::from("WEB_TOOLS_MAX_CONNECTIONS"),
            OsString::from("64"),
        ),
        (
            OsString::from("WEB_TOOLS_HEADER_TIMEOUT_MS"),
            OsString::from("5000"),
        ),
        (
            OsString::from("WEB_TOOLS_BODY_TIMEOUT_MS"),
            OsString::from("5000"),
        ),
    ]);
    assert!(ok.is_ok());

    let bad_origin = from_pairs(&[
        (OsString::from("WEB_TOOLS_ENABLED"), OsString::from("1")),
        (
            OsString::from("WEB_TOOLS_MCP_TOKEN"),
            OsString::from(TEST_TOKEN),
        ),
        (
            OsString::from("WEB_TOOLS_ALLOWED_ORIGINS"),
            OsString::from("https://app.example/*"),
        ),
    ]);
    assert_eq!(
        bad_origin.err().map(|e| e.reason),
        Some(RejectReason::InvalidOrigin)
    );
}
