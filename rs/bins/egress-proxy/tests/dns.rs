#![forbid(unsafe_code)]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use egress_proxy::dns::{handle_dns_packet, serve_dns, validate_dns_bind, DnsFuture, DnsLookup};
use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;
use tokio::net::UdpSocket;

struct MockLookup(HashMap<String, Vec<IpAddr>>);

impl DnsLookup for MockLookup {
    fn lookup(&self, host: String) -> DnsFuture {
        let res = self.0.get(&host).cloned().ok_or(());
        Box::pin(async move { res })
    }
}

fn build_query(tx_id: u16, name: &str, qtype: u16) -> Vec<u8> {
    let mut pkt = Vec::new();
    pkt.extend_from_slice(&tx_id.to_be_bytes());
    pkt.extend_from_slice(&[0x01, 0x00]); // RD=1
    pkt.extend_from_slice(&1u16.to_be_bytes()); // QDCOUNT=1
    pkt.extend_from_slice(&[0, 0, 0, 0, 0, 0]);
    for label in name.split('.') {
        pkt.push(label.len() as u8);
        pkt.extend_from_slice(label.as_bytes());
    }
    pkt.push(0);
    pkt.extend_from_slice(&qtype.to_be_bytes());
    pkt.extend_from_slice(&1u16.to_be_bytes()); // IN
    pkt
}

#[tokio::test]
async fn dns_allows_public_a_refuses_private_blocked_names_and_non_a_aaaa_types() {
    let mut map = HashMap::new();
    map.insert(
        "public.example.test".to_owned(),
        vec![
            IpAddr::V4(Ipv4Addr::new(93, 184, 216, 34)),
            IpAddr::V6("2606:2800:220:1:248:1893:25c8:1946".parse().unwrap()),
        ],
    );
    map.insert(
        "mixed-priv.example.test".to_owned(),
        vec![
            IpAddr::V4(Ipv4Addr::new(93, 184, 216, 34)),
            IpAddr::V4(Ipv4Addr::new(10, 0, 0, 5)), // host-hygiene: allow private-ipv4 -- SSRF test fixture
        ],
    );
    map.insert(
        "cgnat.example.test".to_owned(),
        vec![IpAddr::V4(Ipv4Addr::new(100, 64, 0, 1))], // host-hygiene: allow cgnat-tailnet -- SSRF CGNAT test fixture
    );
    map.insert(
        "meta.example.test".to_owned(),
        vec![IpAddr::V4(Ipv4Addr::new(169, 254, 169, 254))], // host-hygiene: allow link-local-ula -- SSRF metadata test fixture
    );
    map.insert(
        "ula.example.test".to_owned(),
        vec![IpAddr::V6("fc00::1".parse().unwrap())], // host-hygiene: allow link-local-ula -- SSRF ULA test fixture
    );
    let lookup = MockLookup(map);

    // 1. Public A query succeeds (RCODE=0, ANCOUNT=1, 93.184.216.34)
    let reply = handle_dns_packet(
        &build_query(0x1234, "public.example.test", 1),
        &lookup,
        true,
    )
    .await
    .unwrap();
    assert_eq!(reply[3] & 0x0F, 0, "expected NOERROR");
    assert_eq!(
        u16::from_be_bytes([reply[6], reply[7]]),
        1,
        "expected 1 A record"
    );
    assert_eq!(&reply[reply.len() - 4..], &[93, 184, 216, 34]);

    // 2. Public AAAA query with ipv4_only=true returns NOERROR with 0 answers (so IPv4-only Docker
    //    egress never pins unreachable IPv6), while ipv4_only=false returns 1 AAAA record.
    let reply_v4only = handle_dns_packet(
        &build_query(0x1235, "public.example.test", 28),
        &lookup,
        true,
    )
    .await
    .unwrap();
    assert_eq!(reply_v4only[3] & 0x0F, 0);
    assert_eq!(u16::from_be_bytes([reply_v4only[6], reply_v4only[7]]), 0);

    let reply_v6 = handle_dns_packet(
        &build_query(0x1236, "public.example.test", 28),
        &lookup,
        false,
    )
    .await
    .unwrap();
    assert_eq!(reply_v6[3] & 0x0F, 0);
    assert_eq!(u16::from_be_bytes([reply_v6[6], reply_v6[7]]), 1);

    // 3. Private / mixed / CGNAT / metadata / ULA answers fail closed with REFUSED (5)
    for host in [
        "mixed-priv.example.test",
        "cgnat.example.test",
        "meta.example.test",
        "ula.example.test",
    ] {
        let r = handle_dns_packet(&build_query(0x2001, host, 1), &lookup, true)
            .await
            .unwrap();
        assert_eq!(r[3] & 0x0F, 5, "{host} must be REFUSED");
    }

    // 4. Blocked internal names fail closed with REFUSED (5)
    for blocked in [
        "localhost",
        "web.internal",  // host-hygiene: allow local-hostname -- SSRF test fixture
        "printer.local", // host-hygiene: allow local-hostname -- SSRF test fixture
        "metadata.google.internal", // host-hygiene: allow local-hostname -- SSRF test fixture
    ] {
        let r = handle_dns_packet(&build_query(0x2002, blocked, 1), &lookup, true)
            .await
            .unwrap();
        assert_eq!(r[3] & 0x0F, 5, "{blocked} must be REFUSED");
    }

    // 5. TXT (16) and ANY (255) queries are REFUSED to prevent DNS exfiltration channels
    for qtype in [16u16, 15, 255] {
        let r = handle_dns_packet(
            &build_query(0x2003, "public.example.test", qtype),
            &lookup,
            true,
        )
        .await
        .unwrap();
        assert_eq!(r[3] & 0x0F, 5, "qtype {qtype} must be REFUSED");
    }
}

#[tokio::test]
async fn serve_dns_answers_udp_loopback_query() {
    let mut map = HashMap::new();
    map.insert(
        "ok.example.test".to_owned(),
        vec![IpAddr::V4(Ipv4Addr::new(93, 184, 216, 34))],
    );
    let sock = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let addr = sock.local_addr().unwrap();
    tokio::spawn(serve_dns(sock, Arc::new(MockLookup(map)), true));

    let cli = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    cli.send_to(&build_query(0xABCD, "ok.example.test", 1), addr)
        .await
        .unwrap();
    let mut buf = [0u8; 512];
    let (n, _) = tokio::time::timeout(std::time::Duration::from_secs(2), cli.recv_from(&mut buf))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(&buf[0..2], &[0xAB, 0xCD]);
    assert_eq!(buf[3] & 0x0F, 0);
    assert_eq!(&buf[n - 4..n], &[93, 184, 216, 34]);
}

#[test]
fn validate_dns_bind_refuses_wildcards() {
    let v4_any: SocketAddr = "0.0.0.0:53".parse().unwrap();
    let v6_any: SocketAddr = "[::]:53".parse().unwrap();
    let v4_lo: SocketAddr = "127.0.0.1:5353".parse().unwrap();
    assert!(validate_dns_bind("0.0.0.0", v4_any).is_err());
    assert!(validate_dns_bind("::", v6_any).is_err());
    assert!(validate_dns_bind("*", v4_lo).is_err());
    assert!(validate_dns_bind("127.0.0.1", v4_lo).is_ok());
}
