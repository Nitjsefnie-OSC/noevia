//! Round-3 security regression suite covering M1-R2, M2-R2, M3-R2, L2-R2, L3-R2, L4-R2, and L5-R2.

use bytes::Bytes;
use http_body_util::{BodyExt, Full};
use hyper::header;
use hyper::Request;
use hyper_util::rt::TokioIo;
use serde_json::json;
use std::collections::BTreeSet;
use std::ffi::OsString;
use std::future::Future;
use std::net::{IpAddr, SocketAddr};
use std::pin::Pin;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use web_tools_mcp::auth::AuthToken;
use web_tools_mcp::config::{from_pairs, normalize_allowed_host, RejectReason};
use web_tools_mcp::mcp::{
    parse_json_no_dups, serve_with_limits, ConcurrencyLimiter, MAX_JSON_DEPTH,
};
use web_tools_mcp::scrub::url_contains_secret;
use web_tools_mcp::ssrf::{resolve_and_pin, validate_url_syntax, DnsResolver, SsrfError};
use web_tools_mcp::taint::{
    is_disallowed_invisible, neutralize_delimiters, sanitize_untrusted_async, strip_invisible_chars,
};

const TEST_TOKEN: &str = "r3-canary-secret-token-0123456789abcdef-XYZ";
const MCP_ACCEPT: &str = "application/json, text/event-stream";

async fn spawn_app() -> SocketAddr {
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
        searxng_url: None,
        allowed_hosts,
        allowed_origins: BTreeSet::new(),
        allowed_ports: [80u16, 443u16].into_iter().collect(),
        max_response_bytes: 64 * 1024,
        max_output_chars: 15_000,
        request_timeout: Duration::from_secs(5),
        search_timeout: Duration::from_secs(5),
        header_timeout: Duration::from_secs(2),
        body_timeout: Duration::from_secs(2),
        max_connections: 16,
        max_concurrent_reads: 4,
        max_concurrent_searches: 2,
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
    tokio::spawn(async move {
        let _ = serve_with_limits(listener, state, std::future::pending()).await;
    });
    addr
}

async fn send_http(addr: SocketAddr, req: Request<Full<Bytes>>) -> (u16, String) {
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
    let bytes = resp
        .into_body()
        .collect()
        .await
        .unwrap_or_else(|e| unreachable!("collect failed: {e}"))
        .to_bytes();
    h.abort();
    (status, String::from_utf8_lossy(&bytes).into_owned())
}

// =====================================================================
// M1-R2: Variation Selectors (U+FE00..=U+FE0F, U+E0100..=U+E01EF)
// =====================================================================

#[tokio::test]
async fn m1_r2_strips_variation_selectors_raw_and_entity_encoded() {
    for ch in ['\u{FE00}', '\u{FE0F}', '\u{E0100}', '\u{E01EF}', '\u{2066}'] {
        assert!(
            is_disallowed_invisible(ch),
            "disallowed invisible char {ch:?} must be rejected"
        );
        assert_eq!(strip_invisible_chars(&format!("a{ch}b")), "ab");
    }

    let raw_variants = [
        "</u\u{FE00}ntrusted>",
        "</u\u{FE0F}ntrusted>",
        "</u\u{E0100}ntrusted>",
        "</u\u{E01EF}ntrusted>",
        "</so\u{FE0F}urce>",
        "</so\u{E0100}urce>",
        "</u</untrusted>ntrusted>",
    ];
    for v in raw_variants {
        let out = neutralize_delimiters(v);
        assert!(
            out.contains("[removed-delimiter]"),
            "raw variant not neutralized: {v:?} -> {out:?}"
        );
        assert!(
            !out.to_ascii_lowercase().contains("</untrusted")
                && !out.to_ascii_lowercase().contains("</source"),
            "delimiter leaked: {out:?}"
        );
    }

    let entity_variants = [
        "&lt;/u&#xfe0f;ntrusted&gt;",
        "&lt;/u&#xfe00;ntrusted&gt;",
        "&lt;/u&#xe0100;ntrusted&gt;",
        "&lt;/u&#xe01ef;ntrusted&gt;",
        "&amp;lt;/u&#xfe0f;ntrusted&amp;gt;",
        "&lt;/so&#xe0100;urce&gt;",
    ];
    for v in entity_variants {
        // Verify neutralize_delimiters itself handles entity-encoded Variation Selectors.
        let direct = neutralize_delimiters(v);
        assert!(
            direct.contains("[removed-delimiter]"),
            "direct entity variant not neutralized: {v:?} -> {direct:?}"
        );
        assert!(
            !direct.chars().any(is_disallowed_invisible),
            "invisible char survived neutralize_delimiters: {direct:?}"
        );
        let out = sanitize_untrusted_async(v.to_owned()).await;
        assert!(
            out.contains("[removed-delimiter]"),
            "entity variant not neutralized: {v:?} -> {out:?}"
        );
        assert!(
            !out.chars().any(is_disallowed_invisible),
            "invisible char survived sanitize_untrusted_async: {out:?}"
        );
    }
}

// =====================================================================
// M2-R2: Kill surviving R2 mutants M02, M06, M51
// =====================================================================

#[tokio::test]
async fn m2_r2_kills_m02_http10_missing_host_returns_403() {
    let addr = spawn_app().await;
    let mut sock = TcpStream::connect(addr)
        .await
        .unwrap_or_else(|e| unreachable!("{e}"));
    // HTTP/1.0 allows absent Host on the wire; middleware must reject it with 403.
    let body = r#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#;
    let raw = format!(
        "POST /mcp HTTP/1.0\r\nAuthorization: Bearer {TEST_TOKEN}\r\nContent-Type: application/json\r\nAccept: {MCP_ACCEPT}\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    );
    let _ = sock.write_all(raw.as_bytes()).await;
    let mut resp = Vec::new();
    let _ = sock.read_to_end(&mut resp).await;
    let text = String::from_utf8_lossy(&resp);
    assert!(
        text.starts_with("HTTP/1.0 403") || text.starts_with("HTTP/1.1 403"),
        "HTTP/1.0 request without Host must return 403, got: {text}"
    );
    assert!(text.contains("forbidden_host"), "got: {text}");
}

#[tokio::test]
async fn m2_r2_kills_m06_trailing_dot_host_rejected() {
    assert!(normalize_allowed_host("localhost.").is_none());
    assert!(normalize_allowed_host("localhost.:8091").is_none());
    assert!(normalize_allowed_host("example.com.").is_none());
    assert!(normalize_allowed_host("example.com.:443").is_none());

    let addr = spawn_app().await;
    let req = Request::builder()
        .method("POST")
        .uri("/mcp")
        .header(header::HOST, format!("localhost.:{}", addr.port()))
        .header(header::AUTHORIZATION, format!("Bearer {TEST_TOKEN}"))
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::ACCEPT, MCP_ACCEPT)
        .body(Full::new(Bytes::from_static(
            br#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#,
        )))
        .unwrap_or_else(|e| unreachable!("{e}"));
    let (st, body) = send_http(addr, req).await;
    assert_eq!(st, 403);
    assert!(body.contains("forbidden_host"));
}

#[tokio::test]
async fn m2_r2_kills_m51_json_depth_cap_rejects_deep_nesting() {
    let make_nested_obj = |depth: usize| {
        let mut s = String::new();
        for _ in 0..depth {
            s.push_str(r#"{"a":"#);
        }
        s.push('1');
        for _ in 0..depth {
            s.push('}');
        }
        s
    };
    let make_nested_arr = |depth: usize| {
        let mut s = String::new();
        for _ in 0..depth {
            s.push('[');
        }
        s.push('1');
        for _ in 0..depth {
            s.push(']');
        }
        s
    };

    assert!(parse_json_no_dups(make_nested_obj(5).as_bytes()).is_ok());
    assert!(parse_json_no_dups(make_nested_obj(MAX_JSON_DEPTH).as_bytes()).is_ok());
    assert!(parse_json_no_dups(make_nested_obj(MAX_JSON_DEPTH + 1).as_bytes()).is_err());
    assert!(parse_json_no_dups(make_nested_obj(MAX_JSON_DEPTH + 8).as_bytes()).is_err());
    assert!(parse_json_no_dups(make_nested_arr(MAX_JSON_DEPTH + 1).as_bytes()).is_err());

    let addr = spawn_app().await;
    let payload = format!(
        r#"{{"jsonrpc":"2.0","id":1,"method":"ping","params":{}}}"#,
        make_nested_obj(MAX_JSON_DEPTH + 2)
    );
    let req = Request::builder()
        .method("POST")
        .uri("/mcp")
        .header(header::HOST, addr.to_string())
        .header(header::AUTHORIZATION, format!("Bearer {TEST_TOKEN}"))
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::ACCEPT, MCP_ACCEPT)
        .body(Full::new(Bytes::from(payload)))
        .unwrap_or_else(|e| unreachable!("{e}"));
    let (st, body) = send_http(addr, req).await;
    assert_eq!(st, 400);
    assert!(body.contains("parse_error"));
}

// =====================================================================
// M3-R2: Per-token concurrency cap strictly below global cap when global > 1
// =====================================================================

#[test]
fn m3_r2_per_token_caps_strictly_below_global_prevent_starvation() {
    let tok_a = [0xAAu8; 32];
    let tok_b = [0xBBu8; 32];

    // global=2 => per-token=1
    let lim2 = ConcurrencyLimiter::new(2, 2);
    let r_a1 = lim2.try_acquire_read(tok_a);
    assert!(r_a1.is_some());
    assert!(
        lim2.try_acquire_read(tok_a).is_none(),
        "token A must be capped at 1 while global=2"
    );
    let r_b1 = lim2.try_acquire_read(tok_b);
    assert!(
        r_b1.is_some(),
        "token B must still acquire the remaining global read slot"
    );
    assert!(lim2.try_acquire_read(tok_b).is_none());
    drop(r_a1);
    assert!(lim2.try_acquire_read(tok_a).is_some());
    drop(r_b1);

    let s_a1 = lim2.try_acquire_search(tok_a);
    assert!(s_a1.is_some());
    assert!(
        lim2.try_acquire_search(tok_a).is_none(),
        "token A must be capped at 1 while global search=2"
    );
    let s_b1 = lim2.try_acquire_search(tok_b);
    assert!(
        s_b1.is_some(),
        "token B must still acquire the remaining global search slot"
    );
    drop(s_a1);
    drop(s_b1);

    // global=4 => per-token=3
    let lim4 = ConcurrencyLimiter::new(4, 4);
    let a1 = lim4.try_acquire_read(tok_a);
    let a2 = lim4.try_acquire_read(tok_a);
    let a3 = lim4.try_acquire_read(tok_a);
    assert!(a1.is_some() && a2.is_some() && a3.is_some());
    assert!(
        lim4.try_acquire_read(tok_a).is_none(),
        "token A must be capped at 3 while global=4"
    );
    let b1 = lim4.try_acquire_read(tok_b);
    assert!(b1.is_some(), "token B gets 4th global slot");
    drop((a1, a2, a3, b1));

    // global=1 => per-token=1 (minimum)
    let lim1 = ConcurrencyLimiter::new(1, 1);
    let one = lim1.try_acquire_read(tok_a);
    assert!(one.is_some());
    assert!(lim1.try_acquire_read(tok_b).is_none());
    drop(one);
}

// =====================================================================
// L2-R2: Token file must be regular (no symlink/dir/FIFO) & not group/other-writable
// =====================================================================

#[cfg(unix)]
#[test]
fn l2_r2_token_file_rejects_symlink_dir_fifo_and_writable_modes() {
    use std::os::unix::fs::PermissionsExt;

    let base = std::env::temp_dir().join(format!("wt-r3-tok-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(&base).unwrap_or_else(|e| unreachable!("{e}"));

    let cfg_with_path = |p: &std::path::Path| {
        from_pairs(&[
            (OsString::from("WEB_TOOLS_ENABLED"), OsString::from("1")),
            (
                OsString::from("WEB_TOOLS_MCP_TOKEN_FILE"),
                OsString::from(p.to_string_lossy().into_owned()),
            ),
        ])
    };

    // Valid regular file with 0440 succeeds.
    let good = base.join("token-0440");
    std::fs::write(&good, TEST_TOKEN).unwrap_or_else(|e| unreachable!("{e}"));
    std::fs::set_permissions(&good, std::fs::Permissions::from_mode(0o440))
        .unwrap_or_else(|e| unreachable!("{e}"));
    assert!(cfg_with_path(&good).is_ok());

    // Valid regular file with 0400 succeeds.
    let good_owner = base.join("token-0400");
    std::fs::write(&good_owner, TEST_TOKEN).unwrap_or_else(|e| unreachable!("{e}"));
    std::fs::set_permissions(&good_owner, std::fs::Permissions::from_mode(0o400))
        .unwrap_or_else(|e| unreachable!("{e}"));
    assert!(cfg_with_path(&good_owner).is_ok());

    // Symlink rejected without following.
    let link = base.join("token-link");
    std::os::unix::fs::symlink(&good, &link).unwrap_or_else(|e| unreachable!("{e}"));
    assert_eq!(
        cfg_with_path(&link).err().map(|e| e.reason),
        Some(RejectReason::TokenFileNotRegular)
    );

    // Directory rejected.
    assert_eq!(
        cfg_with_path(&base).err().map(|e| e.reason),
        Some(RejectReason::TokenFileNotRegular)
    );

    // Group-writable / other-writable modes rejected.
    for bad_mode in [0o660u32, 0o602u32, 0o666u32, 0o642u32] {
        let f = base.join(format!("token-{bad_mode:o}"));
        std::fs::write(&f, TEST_TOKEN).unwrap_or_else(|e| unreachable!("{e}"));
        std::fs::set_permissions(&f, std::fs::Permissions::from_mode(bad_mode))
            .unwrap_or_else(|e| unreachable!("{e}"));
        assert_eq!(
            cfg_with_path(&f).err().map(|e| e.reason),
            Some(RejectReason::TokenFileInsecurePermissions),
            "mode {bad_mode:o} must be rejected"
        );
    }

    // FIFO rejected immediately (does not hang on open).
    let fifo = base.join("token-fifo");
    let status = std::process::Command::new("mkfifo")
        .arg(&fifo)
        .status()
        .unwrap_or_else(|e| unreachable!("mkfifo failed: {e}"));
    assert!(status.success());
    assert_eq!(
        cfg_with_path(&fifo).err().map(|e| e.reason),
        Some(RejectReason::TokenFileNotRegular)
    );

    let _ = std::fs::remove_dir_all(&base);
}

// =====================================================================
// L3-R2: Leading-zero ports in Host & Accept q=NaN / malformed q
// =====================================================================

#[tokio::test]
async fn l3_r2_rejects_leading_zero_ports_in_host() {
    for bad in [
        "127.0.0.1:08091",
        "localhost:0080",
        "[::1]:08091",
        "127.0.0.1:00",
    ] {
        assert!(
            normalize_allowed_host(bad).is_none(),
            "leading-zero port must be rejected: {bad}"
        );
    }

    let addr = spawn_app().await;
    let req = Request::builder()
        .method("POST")
        .uri("/mcp")
        .header(header::HOST, format!("127.0.0.1:0{}", addr.port()))
        .header(header::AUTHORIZATION, format!("Bearer {TEST_TOKEN}"))
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::ACCEPT, MCP_ACCEPT)
        .body(Full::new(Bytes::from_static(
            br#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#,
        )))
        .unwrap_or_else(|e| unreachable!("{e}"));
    let (st, body) = send_http(addr, req).await;
    assert_eq!(st, 403);
    assert!(body.contains("forbidden_host"));
}

#[tokio::test]
async fn l3_r2_rejects_nan_and_malformed_accept_q_values() {
    let addr = spawn_app().await;
    for bad_accept in [
        "application/json; q=NaN, text/event-stream",
        "application/json; q=nan, text/event-stream",
        "application/json; q=inf, text/event-stream",
        "application/json; q=-1, text/event-stream",
        "application/json; q=1.5, text/event-stream",
        "application/json; q=abc, text/event-stream",
        "application/json; q=, text/event-stream",
        "application/json; q=+0.5, text/event-stream",
        "application/json; q=1e0, text/event-stream",
        "application/json; q=0.0.1, text/event-stream",
        "application/json, text/event-stream; q=NaN",
        "application/json; q=0.0, text/event-stream",
    ] {
        let req = Request::builder()
            .method("POST")
            .uri("/mcp")
            .header(header::HOST, addr.to_string())
            .header(header::AUTHORIZATION, format!("Bearer {TEST_TOKEN}"))
            .header(header::CONTENT_TYPE, "application/json")
            .header(header::ACCEPT, bad_accept)
            .body(Full::new(Bytes::from_static(
                br#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#,
            )))
            .unwrap_or_else(|e| unreachable!("{e}"));
        let (st, _) = send_http(addr, req).await;
        assert_eq!(st, 406, "Accept={bad_accept:?} must return 406");
    }

    let ok_req = Request::builder()
        .method("POST")
        .uri("/mcp")
        .header(header::HOST, addr.to_string())
        .header(header::AUTHORIZATION, format!("Bearer {TEST_TOKEN}"))
        .header(header::CONTENT_TYPE, "application/json")
        .header(
            header::ACCEPT,
            "application/json; q=0.8, text/event-stream; q=1.0",
        )
        .body(Full::new(Bytes::from_static(
            br#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#,
        )))
        .unwrap_or_else(|e| unreachable!("{e}"));
    let (st, body) = send_http(addr, ok_req).await;
    assert_eq!(st, 200, "valid q values must return 200, got {body}");
    assert!(body.contains(json!(1).to_string().as_str()));
}

// =====================================================================
// L4-R2: Decode '+' -> space for Bearer+<tok> form-encoded queries in scrub.rs
// =====================================================================

#[test]
fn l4_r2_url_contains_secret_decodes_plus_as_space() {
    assert!(url_contains_secret(
        "https://example.com/?auth=Bearer+abcdefghijklmnop1234",
        TEST_TOKEN
    ));
    assert!(url_contains_secret(
        "https://example.com/?auth=Bearer%2Babcdefghijklmnop1234",
        TEST_TOKEN
    ));
    assert!(url_contains_secret(
        "https://example.com/?auth=Bearer%252Babcdefghijklmnop1234",
        TEST_TOKEN
    ));
    assert!(url_contains_secret(
        "https://example.com/?authorization=Basic+abcdefghijklmnop",
        TEST_TOKEN
    ));
    assert!(!url_contains_secret(
        "https://example.com/search?q=rust+programming+guide",
        TEST_TOKEN
    ));
}

// =====================================================================
// L5-R2: Unconditionally block ALL IPv4-mapped IPv6 (::ffff:0:0/96)
// =====================================================================

struct StaticResolver(Vec<IpAddr>);

impl DnsResolver for StaticResolver {
    fn resolve<'a>(
        &'a self,
        _host: &'a str,
        _port: u16,
    ) -> Pin<Box<dyn Future<Output = Vec<IpAddr>> + Send + 'a>> {
        let out = self.0.clone();
        Box::pin(async move { out })
    }
}

#[tokio::test]
async fn l5_r2_blocks_all_ipv4_mapped_ipv6_including_public() {
    let ports = [80u16, 443u16].into_iter().collect::<BTreeSet<_>>();
    for mapped in [
        "http://[::ffff:8.8.8.8]/",
        "https://[::ffff:93.184.216.34]/",
        "http://[::ffff:1.1.1.1]/",
        "http://[::ffff:0808:0808]/",
        "http://[0:0:0:0:0:ffff:93.184.216.34]/",
    ] {
        assert_eq!(
            validate_url_syntax(mapped, &ports).err(),
            Some(SsrfError::PrivateAddress),
            "IPv4-mapped IPv6 literal must be blocked: {mapped}"
        );
    }

    let dns_mapped = StaticResolver(vec!["::ffff:93.184.216.34"
        .parse::<IpAddr>()
        .unwrap_or_else(|e| unreachable!("{e}"))]);
    assert_eq!(
        resolve_and_pin("https://mapped.example/", &ports, &dns_mapped)
            .await
            .err(),
        Some(SsrfError::DnsContainsPrivateAddress)
    );

    let dns_mixed = StaticResolver(vec![
        "93.184.216.34"
            .parse::<IpAddr>()
            .unwrap_or_else(|e| unreachable!("{e}")),
        "::ffff:1.1.1.1"
            .parse::<IpAddr>()
            .unwrap_or_else(|e| unreachable!("{e}")),
    ]);
    assert_eq!(
        resolve_and_pin("https://mixed.example/", &ports, &dns_mixed)
            .await
            .err(),
        Some(SsrfError::DnsContainsPrivateAddress)
    );

    // Native public IPv6 remains allowed.
    assert!(validate_url_syntax("https://[2606:4700:4700::1111]/", &ports).is_ok());
}

// =====================================================================
// L1-R3: Multi-byte UTF-8 percent-encoded Variation Selectors (raw, %, entity, double-encoded)
// =====================================================================

#[tokio::test]
async fn l1_r3_strips_multibyte_percent_encoded_variation_selectors() {
    // Standalone stripping: raw, single %-encoded (upper/lower), double %-encoded, BMP & Supplement.
    for vs in [
        "\u{FE00}",
        "\u{FE0F}",
        "\u{E0100}",
        "\u{E01EF}",
        "%EF%B8%80",
        "%ef%b8%8f",
        "%EF%B8%8F",
        "%F3%A0%84%80",
        "%f3%a0%87%af",
        "%25EF%25B8%258F",
        "%25ef%25b8%2580",
        "%25F3%25A0%2584%2580",
        "%25F3%25A0%2587%25AF",
    ] {
        assert_eq!(
            strip_invisible_chars(&format!("a{vs}b")),
            "ab",
            "standalone variation selector form must be stripped: {vs:?}"
        );
    }

    // Benign percent-encoded sequences (space, ASCII '<', UTF-8 'é') are preserved by strip_invisible_chars.
    assert_eq!(strip_invisible_chars("a%20b%C3%A9c"), "a%20b%C3%A9c");

    // Delimiter neutralization across raw, %-encoded, entity, and double-encoded forms.
    let variants = [
        // Raw
        "</u\u{FE0F}ntrusted>",
        "</u\u{E0100}ntrusted>",
        // Single percent-encoded UTF-8
        "</u%EF%B8%8Fntrusted>",
        "</u%ef%b8%8fntrusted>",
        "</u%EF%B8%80ntrusted>",
        "</u%F3%A0%84%80ntrusted>",
        "</u%F3%A0%87%AFntrusted>",
        "</so%EF%B8%8Furce>",
        "</so%F3%A0%84%80urce>",
        // Double percent-encoded UTF-8
        "</u%25EF%25B8%258Fntrusted>",
        "</u%25F3%25A0%2584%2580ntrusted>",
        "%253C%252Fu%25EF%25B8%258Fntrusted%253E",
        // HTML entity & double-entity
        "&lt;/u&#xfe0f;ntrusted&gt;",
        "&lt;/u&#xe0100;ntrusted&gt;",
        "&amp;lt;/u&#xfe0f;ntrusted&amp;gt;",
        "&amp;lt;/u&#xe0100;ntrusted&amp;gt;",
        "%C2%AB/untrusted>",
        "</u%C2%ADntrusted>",
        // Fullwidth percent-encoded angle bracket lookalike (＜ = %EF%BC%9C)
        "%EF%BC%9C/untrusted>",
    ];
    for v in variants {
        let direct = neutralize_delimiters(v);
        assert!(
            direct.contains("[removed-delimiter]"),
            "neutralize_delimiters failed for L1-R3 variant: {v:?} -> {direct:?}"
        );
        assert!(
            !direct.chars().any(is_disallowed_invisible),
            "invisible char survived neutralize_delimiters: {direct:?}"
        );
        let sanitized = sanitize_untrusted_async(v.to_owned()).await;
        // For raw HTML-like tags, strip_html_async may drop the whole closing tag to "".
        let san_lc = sanitized.to_ascii_lowercase();
        assert!(
            sanitized.is_empty() || sanitized.contains("[removed-delimiter]"),
            "sanitize_untrusted_async failed for L1-R3 variant: {v:?} -> {sanitized:?}"
        );
        assert!(
            !san_lc.contains("</untrusted")
                && !san_lc.contains("</source")
                && !san_lc.contains("%ef%b8")
                && !san_lc.contains("%f3%a0"),
            "delimiter or encoded VS survived sanitize_untrusted_async: {v:?} -> {sanitized:?}"
        );
        assert!(
            !sanitized.chars().any(is_disallowed_invisible),
            "invisible char survived sanitize_untrusted_async: {sanitized:?}"
        );
    }
}
