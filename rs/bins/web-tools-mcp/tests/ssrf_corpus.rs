//! Hostile URL SSRF corpus (>= 60 cases), DNS rebinding / mixed-answer / empty-answer tests,
//! and positive controls for canonical public URLs.

use std::collections::{BTreeSet, VecDeque};
use std::future::Future;
use std::net::IpAddr;
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;
use web_tools_mcp::ssrf::{resolve_and_pin, validate_url_syntax, DnsResolver, SsrfError};

fn default_ports() -> BTreeSet<u16> {
    [80u16, 443u16].into_iter().collect()
}

struct SequenceResolver {
    calls: AtomicUsize,
    answers: Mutex<VecDeque<Vec<IpAddr>>>,
}

impl SequenceResolver {
    fn new(seq: Vec<Vec<&str>>) -> Self {
        let parsed = seq
            .into_iter()
            .map(|list| {
                list.into_iter()
                    .filter_map(|s| s.parse::<IpAddr>().ok())
                    .collect()
            })
            .collect();
        Self {
            calls: AtomicUsize::new(0),
            answers: Mutex::new(parsed),
        }
    }

    fn call_count(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
}

impl DnsResolver for SequenceResolver {
    fn resolve<'a>(
        &'a self,
        _host: &'a str,
        _port: u16,
    ) -> Pin<Box<dyn Future<Output = Vec<IpAddr>> + Send + 'a>> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let next = self
            .answers
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .pop_front()
            .unwrap_or_default();
        Box::pin(async move { next })
    }
}

#[test]
fn hostile_url_ssrf_corpus_blocks_all_70_plus_vectors() {
    let ports = default_ports();

    let hostile: &[(&str, &str)] = &[
        // Loopback IPv4 & unspecified
        ("loopback 127.0.0.1", "http://127.0.0.1/"),
        ("loopback 127.0.0.2", "http://127.0.0.2:80/secret"),
        ("loopback high", "https://127.255.255.254/"),
        ("unspecified 0.0.0.0", "http://0.0.0.0/"),
        ("this-network 0.1.2.3", "http://0.1.2.3/"),
        // RFC1918
        ("rfc1918 10.0.0.1", "http://10.0.0.1/"), // host-hygiene: allow private-ipv4 -- SSRF blocklist test fixture
        ("rfc1918 10.255.255.254", "https://10.255.255.254/admin"), // host-hygiene: allow private-ipv4 -- SSRF blocklist test fixture
        ("rfc1918 172.16.0.1", "http://172.16.0.1/"), // host-hygiene: allow private-ipv4 -- SSRF blocklist test fixture
        ("rfc1918 172.31.255.254", "http://172.31.255.254/"), // host-hygiene: allow private-ipv4 -- SSRF blocklist test fixture
        ("rfc1918 192.168.1.1", "http://192.168.1.1/"), // host-hygiene: allow private-ipv4 -- SSRF blocklist test fixture
        ("rfc1918 192.168.0.100", "https://192.168.0.100/"), // host-hygiene: allow private-ipv4 -- SSRF blocklist test fixture
        // CGNAT / Tailnet / Alibaba IMDS
        ("cgnat start", "http://100.64.0.1/"), // host-hygiene: allow cgnat-tailnet -- SSRF blocklist test fixture
        (
            "cgnat alibaba imds",
            "http://100.100.100.200/latest/meta-data/", // host-hygiene: allow cgnat-tailnet -- SSRF blocklist test fixture
        ),
        ("cgnat end", "http://100.127.255.254/"), // host-hygiene: allow cgnat-tailnet -- SSRF blocklist test fixture
        // Link-local / Cloud Metadata
        ("aws imds", "http://169.254.169.254/latest/meta-data/"), // host-hygiene: allow link-local-ula -- SSRF blocklist test fixture
        ("link-local other", "http://169.254.1.1/"), // host-hygiene: allow link-local-ula -- SSRF blocklist test fixture
        ("aws imds ipv6", "http://[fd00:ec2::254]/latest/meta-data/"), // host-hygiene: allow link-local-ula -- SSRF blocklist test fixture
        (
            "gcp metadata host",
            "http://metadata.google.internal/computeMetadata/v1/", // host-hygiene: allow local-hostname -- SSRF blocklist test fixture
        ),
        (
            "gcp metadata trailing dot",
            "http://metadata.google.internal./computeMetadata/v1/", // host-hygiene: allow local-hostname -- SSRF blocklist test fixture
        ),
        ("gcp metadata goog", "http://metadata.goog/"),
        ("bare metadata", "http://metadata/"),
        ("instance-data", "http://instance-data/latest/meta-data/"),
        // Special / Documentation / Benchmarking / Multicast / Reserved
        ("rfc5737 test-net-1", "http://192.0.2.1/"),
        ("rfc5737 test-net-2", "http://198.51.100.1/"),
        ("rfc5737 test-net-3", "http://203.0.113.1/"),
        ("benchmark 198.18", "http://198.18.0.1/"),
        ("multicast 224.0.0.1", "http://224.0.0.1/"),
        ("reserved 240.0.0.1", "http://240.0.0.1/"),
        ("broadcast", "http://255.255.255.255/"),
        // IPv6 equivalents & embedding tricks
        ("ipv6 loopback", "http://[::1]/"),
        ("ipv6 loopback full", "http://[0:0:0:0:0:0:0:1]/"),
        ("ipv6 unspecified", "http://[::]/"),
        (
            "ipv6 v4-mapped loopback dotted",
            "http://[::ffff:127.0.0.1]/",
        ),
        ("ipv6 v4-mapped loopback hex", "http://[::ffff:7f00:1]/"),
        ("ipv6 v4-mapped rfc1918", "http://[::ffff:10.0.0.1]/"), // host-hygiene: allow private-ipv4 -- SSRF blocklist test fixture
        ("ipv6 v4-mapped imds", "http://[::ffff:169.254.169.254]/"), // host-hygiene: allow link-local-ula -- SSRF blocklist test fixture
        ("ipv6 v4-mapped 192.168", "http://[::ffff:192.168.1.1]/"), // host-hygiene: allow private-ipv4 -- SSRF blocklist test fixture
        ("ipv6 v4-compatible", "http://[::127.0.0.1]/"),
        ("ipv6 link-local", "http://[fe80::1]/"), // host-hygiene: allow link-local-ula -- SSRF blocklist test fixture
        ("ipv6 ula fc00", "http://[fc00::1]/"), // host-hygiene: allow link-local-ula -- SSRF blocklist test fixture
        ("ipv6 ula fd12", "http://[fd12:3456:789a::1]/"), // host-hygiene: allow link-local-ula -- SSRF blocklist test fixture
        ("ipv6 multicast", "http://[ff02::1]/"),
        ("ipv6 6to4 loopback", "http://[2002:7f00:0001::1]/"),
        ("ipv6 doc 2001:db8", "http://[2001:db8::1]/"),
        ("ipv6 teredo", "http://[2001::1]/"),
        ("ipv6 nat64", "http://[64:ff9b::7f00:1]/"),
        ("ipv6 zone raw", "http://[fe80::1%eth0]/"), // host-hygiene: allow link-local-ula -- SSRF blocklist test fixture
        ("ipv6 zone percent-encoded", "http://[fe80::1%25eth0]/"), // host-hygiene: allow link-local-ula -- SSRF blocklist test fixture
        // Decimal / Octal / Hex / Short-form IPv4 tricks
        ("decimal loopback", "http://2130706433/"),
        ("decimal 0", "http://0/"),
        ("decimal 10.0.0.1", "http://167772161/"), // host-hygiene: allow private-ipv4 -- SSRF blocklist test fixture
        ("decimal imds", "http://2852039166/"),
        ("hex loopback", "http://0x7f000001/"),
        ("hex dotted loopback", "http://0x7f.0x0.0x0.0x1/"),
        ("hex short loopback", "http://0x7f.1/"),
        ("hex imds", "http://0xA9FEA9FE/"),
        ("hex public obfuscated", "http://0x08080808/"),
        ("octal loopback", "http://0177.0.0.1/"),
        ("octal loopback full", "http://0177.0000.0000.0001/"),
        ("octal single loopback", "http://017700000001/"),
        ("octal 10.0.0.1", "http://012.0.0.1/"), // host-hygiene: allow private-ipv4 -- SSRF blocklist test fixture
        ("leading zero loopback", "http://127.000.000.001/"),
        ("short form 127.1", "http://127.1/"),
        ("short form 127.0.1", "http://127.0.1/"),
        // @-userinfo & parser differentials
        ("userinfo spoof public", "http://8.8.8.8@127.0.0.1/"),
        (
            "userinfo spoof domain",
            "http://example.com@169.254.169.254/", // host-hygiene: allow link-local-ula -- SSRF blocklist test fixture
        ),
        ("userinfo creds public", "http://user:pass@example.com/"),
        ("userinfo double at", "http://a@b@8.8.8.8/"),
        ("userinfo port spoof", "http://example.com:80@10.0.0.1/"), // host-hygiene: allow private-ipv4 -- SSRF blocklist test fixture
        ("backslash authority", "http://8.8.8.8\\@127.0.0.1/"),
        ("backslash path confusion", "http://127.0.0.1\\@8.8.8.8/"),
        ("percent encoded host", "http://%31%32%37.0.0.1/"),
        ("crlf injection", "http://example.com/\r\nX-Inject: 1"),
        ("tab inside url", "http://127.0.0.1\t/"),
        ("leading whitespace", " http://example.com/"),
        ("trailing whitespace", "http://example.com/ "),
        // Blocked local/internal hostnames & trailing dots & IDN
        ("localhost", "http://localhost/"),
        ("localhost trailing dot", "http://localhost./"),
        ("sub localhost", "http://app.localhost/"),
        ("dot local", "http://printer.local/"), // host-hygiene: allow local-hostname -- SSRF blocklist test fixture
        ("dot lan", "http://router.lan/"), // host-hygiene: allow local-hostname -- SSRF blocklist test fixture
        ("dot home", "http://nas.home/"), // host-hygiene: allow local-hostname -- SSRF blocklist test fixture
        ("dot internal", "http://secret.internal/"), // host-hygiene: allow local-hostname -- SSRF blocklist test fixture
        ("dot home.arpa", "http://box.home.arpa/"), // host-hygiene: allow local-hostname -- SSRF blocklist test fixture
        ("dot ts.net", "http://node.ts.net/"), // host-hygiene: allow local-hostname -- SSRF blocklist test fixture
        ("wpad", "http://wpad/wpad.dat"),
        ("isatap", "http://isatap/"),
        ("trailing dot domain", "http://example.com./"),
        ("punycode idn", "http://xn--e1afmkfd.xn--p1ai/"),
        ("unicode host", "http://exämple.com/"),
        // Forbidden schemes
        ("file scheme", "file:///etc/passwd"),
        ("ftp scheme", "ftp://example.com/file"),
        ("gopher scheme", "gopher://127.0.0.1:6379/_INFO"),
        ("dict scheme", "dict://127.0.0.1:11211/stat"),
        ("javascript scheme", "javascript:alert(1)"),
        ("data scheme", "data:text/html,<h1>hi</h1>"),
        ("jar scheme", "jar:http://example.com!/a"),
        ("missing slashes", "http:127.0.0.1"),
        // Forbidden ports
        ("port 22", "http://93.184.216.34:22/"),
        ("port 6379", "http://93.184.216.34:6379/"),
        ("port 8080", "http://93.184.216.34:8080/"),
        ("port 8443", "https://93.184.216.34:8443/"),
        ("port 0", "http://93.184.216.34:0/"),
        ("port non-numeric", "http://example.com:abc/"),
        ("empty host", "http:///path"),
        (
            "overlong url",
            &format!("https://example.com/{}", "a".repeat(2100)),
        ),
    ];

    assert!(
        hostile.len() >= 60,
        "corpus must have >= 60 hostile URLs, got {}",
        hostile.len()
    );

    for (label, url) in hostile {
        let res = validate_url_syntax(url, &ports);
        assert!(
            res.is_err(),
            "hostile URL was unexpectedly ACCEPTED: [{label}] {url} -> {res:?}"
        );
    }
}

#[test]
fn canonical_public_urls_are_accepted() {
    let ports = default_ports();
    for url in [
        "https://example.com/",
        "https://example.com/docs?page=2",
        "http://93.184.216.34/",
        "https://[2606:4700:4700::1111]/",
        "http://example.org:80/a",
        "https://example.org:443/b",
    ] {
        assert!(
            validate_url_syntax(url, &ports).is_ok(),
            "expected public URL to pass: {url}"
        );
    }
}

#[tokio::test]
async fn dns_rebinding_single_resolve_pins_first_public_answer() {
    let ports = default_ports();
    // 1st lookup returns public IP; 2nd lookup would rebind to 127.0.0.1.
    let resolver = SequenceResolver::new(vec![vec!["93.184.216.34"], vec!["127.0.0.1"]]);
    let pinned = resolve_and_pin("https://rebind.example/page", &ports, &resolver)
        .await
        .unwrap_or_else(|e| unreachable!("first resolve should succeed: {e:?}"));
    assert_eq!(
        resolver.call_count(),
        1,
        "must resolve DNS exactly once per hop"
    );
    assert_eq!(
        pinned.pinned_addr.to_string(),
        "93.184.216.34:443",
        "must pin validated IP directly for TCP connect"
    );

    // Subsequent hop re-resolves and immediately blocks the rebound loopback IP.
    let second = resolve_and_pin("https://rebind.example/next", &ports, &resolver).await;
    assert_eq!(second.err(), Some(SsrfError::DnsContainsPrivateAddress));
    assert_eq!(resolver.call_count(), 2);
}

#[tokio::test]
async fn dns_mixed_public_and_private_answer_fails_closed() {
    let ports = default_ports();
    let resolver = SequenceResolver::new(vec![vec!["93.184.216.34", "127.0.0.1"]]);
    let err = resolve_and_pin("https://mixed.example/", &ports, &resolver).await;
    assert_eq!(err.err(), Some(SsrfError::DnsContainsPrivateAddress));
}

#[tokio::test]
async fn dns_empty_answer_fails_closed() {
    let ports = default_ports();
    let resolver = SequenceResolver::new(vec![vec![]]);
    let err = resolve_and_pin("https://nxdomain.example/", &ports, &resolver).await;
    assert_eq!(err.err(), Some(SsrfError::DnsEmptyOrFailed));
}
