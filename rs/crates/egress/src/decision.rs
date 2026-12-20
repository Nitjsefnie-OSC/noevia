//! The proxy's verdict (`code-egress.cjs` `check`), split around the one DNS lookup so the
//! caller owns the I/O: [`check_target`] decides everything that needs no resolution,
//! [`check_addresses`] judges the answers and picks the single address to connect to.
//!
//! Order and wording are the JS ones: 407 no valid token, 400 unreadable target, 403 port,
//! 403 host not granted, 502 no answers, 403 any private answer, 407 token gone meanwhile.

use std::net::IpAddr;

use crate::ip::{is_ip, is_private_ip};
use crate::policy::{host_allowed, parse_target};
use crate::tokens::{Expired, GrantId, TokenStore};

/// `STATUS_TEXT` in code-egress.cjs, with its `|| 'Forbidden'` fallback.
pub fn status_text(status: u16) -> &'static str {
    match status {
        400 => "Bad Request",
        403 => "Forbidden",
        407 => "Proxy Authentication Required",
        429 => "Too Many Requests",
        502 => "Bad Gateway",
        503 => "Service Unavailable",
        _ => "Forbidden",
    }
}

/// A deny, with the reason the refusal log and response body carry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refusal {
    pub status: u16,
    pub reason: String,
    pub task_id: Option<String>,
    pub host: Option<String>,
}

impl Refusal {
    fn new(status: u16, reason: impl Into<String>) -> Self {
        Self {
            status,
            reason: reason.into(),
            task_id: None,
            host: None,
        }
    }
    fn task(mut self, task_id: &str) -> Self {
        self.task_id = Some(task_id.to_owned());
        self
    }
    fn host(mut self, host: &str) -> Self {
        self.host = Some(host.to_owned());
        self
    }
}

/// The request passed every check that needs no DNS.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pending {
    pub grant: GrantId,
    pub task_id: String,
    pub host: String,
    pub port: u16,
    /// The host is an IP literal: judge it as written, do not resolve it.
    pub literal: bool,
}

/// An allow: connect to exactly `address:port`, never to a fresh lookup of `host`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Allowed {
    pub grant: GrantId,
    pub task_id: String,
    pub host: String,
    pub port: u16,
    pub address: IpAddr,
}

/// Token, target syntax, port and host allowlist. Sweeps expired grants into `expired`.
pub fn check_target(
    store: &mut TokenStore,
    proxy_authorization: Option<&[u8]>,
    target: Option<&str>,
    default_port: u16,
    allowed_ports: &[u16],
    now_ms: u64,
    expired: &mut Vec<Expired>,
) -> Result<Pending, Refusal> {
    let Some(g) = store.authorize(proxy_authorization, now_ms, expired) else {
        return Err(Refusal::new(407, "no valid task token"));
    };
    let Some(t) = target.and_then(|t| parse_target(t, default_port)) else {
        return Err(Refusal::new(400, "unreadable target").task(&g.task_id));
    };
    if !allowed_ports.contains(&t.port) {
        return Err(Refusal::new(403, format!("port {} is not allowed", t.port))
            .task(&g.task_id)
            .host(&t.host));
    }
    if g.public_any {
        if is_blocked_public_any_host(&t.host) {
            return Err(Refusal::new(403, "host is not allowed")
                .task(&g.task_id)
                .host(&t.host));
        }
        if is_ip(&t.host) != 0 && is_private_ip(&t.host) {
            return Err(Refusal::new(403, "host resolves to a private address")
                .task(&g.task_id)
                .host(&t.host));
        }
    } else if !host_allowed(&t.host, &g.domains) {
        return Err(Refusal::new(403, "host is not on this task\u{2019}s list")
            .task(&g.task_id)
            .host(&t.host));
    }
    Ok(Pending {
        grant: g.id,
        task_id: g.task_id,
        literal: is_ip(&t.host) != 0,
        host: t.host,
        port: t.port,
    })
}

/// Judges the addresses for `pending`: the literal itself, or every resolver answer (an error
/// is passed as an empty list). Every answer must be public; the first is the one to use.
pub fn check_addresses(
    store: &TokenStore,
    pending: &Pending,
    resolved: &[IpAddr],
) -> Result<Allowed, Refusal> {
    let refuse = |status: u16, reason: &str| {
        Err(Refusal::new(status, reason)
            .task(&pending.task_id)
            .host(&pending.host))
    };
    let address = if pending.literal {
        if is_private_ip(&pending.host) {
            return refuse(403, "host resolves to a private address");
        }
        // Public per the JS text rule; std parses every zone-less literal Node accepts, so the
        // only failure left is a `%zone`, which is refused rather than guessed at.
        match pending.host.parse::<IpAddr>() {
            Ok(a) => a,
            Err(_) => return refuse(403, "host resolves to a private address"),
        }
    } else {
        let Some(first) = resolved.first() else {
            return refuse(502, "host does not resolve");
        };
        if resolved.iter().any(|a| is_private_ip(&a.to_string())) {
            return refuse(403, "host resolves to a private address");
        }
        *first
    };
    if !store.contains(pending.grant) {
        return refuse(407, "task token was revoked");
    }
    Ok(Allowed {
        grant: pending.grant,
        task_id: pending.task_id.clone(),
        host: pending.host.clone(),
        port: pending.port,
        address,
    })
}

/// Hostnames that are always refused under `public_any` even before DNS resolution.
pub fn is_blocked_public_any_host(host: &str) -> bool {
    let h = host.trim();
    h.is_empty()
        || h.ends_with('.')
        || h == "localhost"
        || h == "metadata.google.internal" // host-hygiene: allow local-hostname -- GCP metadata blocklist
        || h.ends_with(".localhost")
        || h.ends_with(".local")
        || h.ends_with(".internal")
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod public_any_tests {
    use super::*;
    use crate::tokens::Grant;
    use std::net::{Ipv4Addr, Ipv6Addr};

    fn auth_hdr(token: &str) -> Vec<u8> {
        let raw = format!("task:{token}");
        let mut out = String::from("Basic ");
        const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        for chunk in raw.as_bytes().chunks(3) {
            let b = [
                chunk.first().copied().unwrap_or(0),
                chunk.get(1).copied().unwrap_or(0),
                chunk.get(2).copied().unwrap_or(0),
            ];
            let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
            for i in 0..4 {
                if i <= chunk.len() {
                    let idx = ((n >> (18 - 6 * i)) & 63) as usize;
                    out.push(char::from(T.get(idx).copied().unwrap_or(b'A')));
                } else {
                    out.push('=');
                }
            }
        }
        out.into_bytes()
    }

    #[test]
    fn public_any_allows_public_80_443_and_blocks_private_cgnat_metadata_and_other_ports() {
        let mut store = TokenStore::new();
        let tok = "public-any-token-0123456789";
        store.insert(
            Grant {
                token: tok.into(),
                task_id: "crawl4ai".into(),
                domains: vec![],
                idle_ttl_ms: 0,
                public_any: true,
                no_expire: true,
            },
            100,
        );
        let hdr = auth_hdr(tok);
        let mut expired = Vec::new();

        // Any public host on 443 and 80 is admitted to DNS verification.
        let p443 = check_target(
            &mut store,
            Some(&hdr),
            Some("docs.example.test:443"),
            443,
            &crate::policy::ALLOWED_PORTS,
            200,
            &mut expired,
        )
        .unwrap();
        let ok = check_addresses(
            &store,
            &p443,
            &[IpAddr::V4(Ipv4Addr::new(93, 184, 216, 34))],
        )
        .unwrap();
        assert_eq!(ok.address, IpAddr::V4(Ipv4Addr::new(93, 184, 216, 34)));

        // Non-80/443 ports are still refused.
        for bad_port in [
            "docs.example.test:22",
            "docs.example.test:8080",
            "docs.example.test:11235",
        ] {
            let err = check_target(
                &mut store,
                Some(&hdr),
                Some(bad_port),
                443,
                &crate::policy::ALLOWED_PORTS,
                200,
                &mut expired,
            )
            .unwrap_err();
            assert_eq!(err.status, 403, "{bad_port}");
        }

        // Local/internal/metadata hostnames and private IP literals are refused before DNS.
        for bad_host in [
            "localhost:443",
            "metadata.google.internal:80", // host-hygiene: allow local-hostname -- SSRF test fixture
            "web.internal:443", // host-hygiene: allow local-hostname -- SSRF test fixture
            "printer.local:80", // host-hygiene: allow local-hostname -- SSRF test fixture
            "example.com.:443",
            "127.0.0.1:443",
            "10.0.0.5:443",   // host-hygiene: allow private-ipv4 -- SSRF test fixture
            "100.64.0.1:443", // host-hygiene: allow cgnat-tailnet -- SSRF CGNAT test fixture
            "169.254.169.254:80", // host-hygiene: allow link-local-ula -- SSRF test fixture
        ] {
            let err = check_target(
                &mut store,
                Some(&hdr),
                Some(bad_host),
                443,
                &crate::policy::ALLOWED_PORTS,
                200,
                &mut expired,
            )
            .unwrap_err();
            assert_eq!(err.status, 403, "{bad_host}");
        }

        // DNS resolving to any private/loopback/link-local/CGNAT/ULA IP is refused (including mixed answers).
        let bad_ips = [
            IpAddr::V4(Ipv4Addr::new(127, 0, 0, 1)),
            IpAddr::V4(Ipv4Addr::new(10, 0, 0, 5)),
            IpAddr::V4(Ipv4Addr::new(172, 16, 0, 1)),
            IpAddr::V4(Ipv4Addr::new(192, 168, 1, 1)),
            IpAddr::V4(Ipv4Addr::new(100, 64, 0, 1)), // host-hygiene: allow cgnat-tailnet -- SSRF CGNAT test fixture
            IpAddr::V4(Ipv4Addr::new(169, 254, 169, 254)),
            IpAddr::V6(Ipv6Addr::LOCALHOST),
            IpAddr::V6("fc00::1".parse().unwrap()), // host-hygiene: allow link-local-ula -- SSRF ULA test fixture
            IpAddr::V6("fe80::1".parse().unwrap()), // host-hygiene: allow link-local-ula -- SSRF link-local test fixture
        ];
        for ip in bad_ips {
            let err = check_addresses(
                &store,
                &p443,
                &[IpAddr::V4(Ipv4Addr::new(93, 184, 216, 34)), ip],
            )
            .unwrap_err();
            assert_eq!(
                err.status, 403,
                "mixed DNS containing {ip} must fail closed"
            );
        }
    }
    #[test]
    fn public_any_refuses_special_ipv6_literals_and_dns_vectors_while_allowing_public_ipv6() {
        let mut store = TokenStore::new();
        let tok = "tok-public-v6-0123456789";
        store.insert(
            Grant {
                token: tok.into(),
                task_id: "crawl4ai".into(),
                domains: vec![],
                idle_ttl_ms: 0,
                public_any: true,
                no_expire: true,
            },
            100,
        );
        let hdr = auth_hdr(tok);
        let mut expired = Vec::new();

        // Special/non-public IPv6 literals in request target must be refused at check_target.
        for bad_v6_target in [
            "[::1]:443",
            "[::]:443",
            "[fe80::1]:443", // host-hygiene: allow link-local-ula -- SSRF link-local test fixture
            "[fc00::1]:443", // host-hygiene: allow link-local-ula -- SSRF ULA test fixture
            "[fd12:3456::1]:443", // host-hygiene: allow link-local-ula -- SSRF ULA test fixture
            "[::ffff:127.0.0.1]:443", // IPv4-mapped loopback
            "[::ffff:10.0.0.5]:443", // host-hygiene: allow private-ipv4 -- SSRF IPv4-mapped test fixture
            "[::ffff:169.254.169.254]:80", // host-hygiene: allow link-local-ula -- SSRF IPv4-mapped metadata test fixture
            "[::ffff:100.64.0.1]:443", // host-hygiene: allow cgnat-tailnet -- SSRF IPv4-mapped CGNAT test fixture
            "[64:ff9b::127.0.0.1]:443", // NAT64 well-known prefix
            "[64:ff9b::10.0.0.5]:443", // host-hygiene: allow private-ipv4 -- SSRF NAT64 test fixture
            "[2002:7f00:0001::1]:443", // 6to4
            "[2001:0:4136:e378::1]:443", // Teredo
            "[2001:db8::1]:443",       // Documentation prefix
            "[ff02::1]:443",           // Multicast
        ] {
            let err = check_target(
                &mut store,
                Some(&hdr),
                Some(bad_v6_target),
                443,
                &crate::policy::ALLOWED_PORTS,
                100,
                &mut expired,
            )
            .unwrap_err();
            assert_eq!(err.status, 403, "literal {bad_v6_target} must be refused");
        }

        // Genuine public IPv6 target is permitted on 443.
        let ok_v6 = check_target(
            &mut store,
            Some(&hdr),
            Some("[2606:2800:220:1:248:1893:25c8:1946]:443"),
            443,
            &crate::policy::ALLOWED_PORTS,
            150,
            &mut expired,
        )
        .unwrap();
        let pinned_v6 = check_addresses(
            &store,
            &ok_v6,
            &[IpAddr::V6(
                "2606:2800:220:1:248:1893:25c8:1946".parse().unwrap(),
            )],
        )
        .unwrap();
        assert_eq!(
            pinned_v6.address,
            IpAddr::V6("2606:2800:220:1:248:1893:25c8:1946".parse().unwrap())
        );

        // DNS returning any special IPv6 address (alone or mixed with public IP) is refused.
        let pending = check_target(
            &mut store,
            Some(&hdr),
            Some("dualstack.example.test:443"),
            443,
            &crate::policy::ALLOWED_PORTS,
            200,
            &mut expired,
        )
        .unwrap();
        for bad_v6_str in [
            "::1",
            "::",
            "fe80::1", // host-hygiene: allow link-local-ula -- SSRF link-local test fixture
            "fc00::1", // host-hygiene: allow link-local-ula -- SSRF ULA test fixture
            "fd12:3456::1", // host-hygiene: allow link-local-ula -- SSRF ULA test fixture
            "::ffff:127.0.0.1",
            "::ffff:10.0.0.5", // host-hygiene: allow private-ipv4 -- SSRF IPv4-mapped test fixture
            "::ffff:169.254.169.254", // host-hygiene: allow link-local-ula -- SSRF IPv4-mapped metadata test fixture
            "::ffff:100.64.0.1", // host-hygiene: allow cgnat-tailnet -- SSRF IPv4-mapped CGNAT test fixture
            "64:ff9b::127.0.0.1",
            "2002:7f00:0001::1",
            "2001:0:4136:e378::1",
            "2001:db8::1",
            "ff02::1",
        ] {
            let bad_ip: IpAddr = IpAddr::V6(bad_v6_str.parse().unwrap());
            let err_alone = check_addresses(&store, &pending, &[bad_ip]).unwrap_err();
            assert_eq!(err_alone.status, 403, "alone {bad_v6_str}");
            let err_mixed = check_addresses(
                &store,
                &pending,
                &[
                    IpAddr::V6("2606:2800:220:1:248:1893:25c8:1946".parse().unwrap()),
                    bad_ip,
                ],
            )
            .unwrap_err();
            assert_eq!(err_mixed.status, 403, "mixed {bad_v6_str}");
        }
    }

    #[test]
    fn check_target_enforces_exact_host_rule() {
        let mut store = TokenStore::new();
        let token = "tok-exact-host-0123456789";
        store.insert(
            Grant {
                token: token.into(),
                task_id: "cli-codex".into(),
                domains: vec!["=chatgpt.com".into()],
                idle_ttl_ms: 60_000,
                public_any: false,
                no_expire: false,
            },
            0,
        );
        let hdr = auth_hdr(token);
        let mut expired = Vec::new();
        for (target, expected_host) in [
            ("chatgpt.com:443", "chatgpt.com"),
            ("CHATGPT.COM.:443", "chatgpt.com."),
        ] {
            let pending = check_target(
                &mut store,
                Some(&hdr),
                Some(target),
                443,
                &crate::policy::ALLOWED_PORTS,
                100,
                &mut expired,
            )
            .unwrap();
            assert_eq!(pending.host, expected_host);
        }
        for denied in [
            "ab.chatgpt.com:443",
            "a.b.chatgpt.com:443",
            "notchatgpt.com:443",
        ] {
            let err = check_target(
                &mut store,
                Some(&hdr),
                Some(denied),
                443,
                &crate::policy::ALLOWED_PORTS,
                100,
                &mut expired,
            )
            .unwrap_err();
            assert_eq!(err.status, 403, "expected 403 for {denied}");
        }
    }
}
