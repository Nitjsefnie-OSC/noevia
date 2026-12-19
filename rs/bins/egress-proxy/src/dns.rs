//! Opt-in public-only UDP DNS responder for isolated `internal: true` bridges (e.g., Crawl4AI).
//!
//! Security properties:
//! - Only enabled alongside explicit `CODE_EGRESS_ALLOW_PUBLIC_ANY=1` and refused in native mode.
//! - Wildcard binds (`0.0.0.0`, `::`, unspecified) are refused before bind.
//! - Silently drops response packets (`QR=1`) to prevent UDP amplification / reflection loops.
//! - Accepts only standard single-question `IN` `A` (1) and `AAAA` (28) queries; refuses `TXT`,
//!   `MX`, `CNAME`, `ANY`, etc. with `RCODE=5 (REFUSED)` to narrow the DNS attack surface and
//!   reduce exfiltration bandwidth (not a complete exfiltration barrier on its own; paired with
//!   per-sender rate limits).
//! - Rejects blocked internal hostnames (`localhost`, `*.local`, `*.internal`, metadata, etc.).
//! - Applies a per-sender (`IpAddr`) fixed-window rate limit before dispatching lookups.
//! - Resolves via the egress container's resolver (bounded concurrency & timeout) and FAILS CLOSED
//!   (`REFUSED`) if ANY returned address is private/loopback/link-local/metadata/CGNAT/ULA/special-IPv6.

use egress::{is_blocked_public_any_host, is_private_ip};
use std::collections::HashMap;
use std::future::Future;
use std::net::{IpAddr, SocketAddr};
use std::pin::Pin;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::net::UdpSocket;
use tokio::sync::Semaphore;

pub const DEFAULT_DNS_MAX_CONNS: usize = 32;
pub const DEFAULT_DNS_TIMEOUT: Duration = Duration::from_secs(3);
pub const DEFAULT_DNS_RATE_LIMIT_PER_SEC: u32 = 20;
const DNS_RATE_WINDOW: Duration = Duration::from_secs(1);
pub const MAX_TRACKED_SENDERS: usize = 256;
const MAX_UDP_DNS_PACKET: usize = 512;
const MAX_ANSWER_RECORDS: usize = 8;
const ANSWER_TTL_SECS: u32 = 60;

const QTYPE_A: u16 = 1;
const QTYPE_AAAA: u16 = 28;
const QCLASS_IN: u16 = 1;

const RCODE_NOERROR: u8 = 0;
const RCODE_FORMERR: u8 = 1;
const RCODE_SERVFAIL: u8 = 2;
const RCODE_NXDOMAIN: u8 = 3;
const RCODE_REFUSED: u8 = 5;

pub type DnsFuture = Pin<Box<dyn Future<Output = Result<Vec<IpAddr>, ()>> + Send>>;

pub trait DnsLookup: Send + Sync {
    fn lookup(&self, host: String) -> DnsFuture;
}

pub struct SystemLookup;

impl DnsLookup for SystemLookup {
    fn lookup(&self, host: String) -> DnsFuture {
        Box::pin(async move {
            let addrs = tokio::net::lookup_host((host.as_str(), 80))
                .await
                .map_err(|_| ())?;
            Ok(addrs.map(|sa| sa.ip()).collect())
        })
    }
}

/// Bounded per-sender fixed-window rate limiter for UDP DNS lookups.
pub struct DnsRateLimiter {
    max_per_window: u32,
    window: Duration,
    buckets: HashMap<IpAddr, (Instant, u32)>,
}

impl DnsRateLimiter {
    pub fn new(max_per_sec: u32) -> Self {
        Self::with_window(max_per_sec, DNS_RATE_WINDOW)
    }

    pub fn with_window(max_per_window: u32, window: Duration) -> Self {
        Self {
            max_per_window: max_per_window.max(1),
            window: window.max(Duration::from_millis(1)),
            buckets: HashMap::new(),
        }
    }

    /// Returns `true` if `sender` is within its per-window lookup allowance, `false` to drop.
    pub fn allow(&mut self, sender: IpAddr, now: Instant) -> bool {
        if let Some((start, count)) = self.buckets.get_mut(&sender) {
            if now.saturating_duration_since(*start) >= self.window {
                *start = now;
                *count = 1;
                return true;
            }
            if *count >= self.max_per_window {
                return false;
            }
            *count += 1;
            return true;
        }
        if self.buckets.len() >= MAX_TRACKED_SENDERS {
            self.buckets
                .retain(|_, (start, _)| now.saturating_duration_since(*start) < self.window);
            if self.buckets.len() >= MAX_TRACKED_SENDERS {
                if let Some(oldest) = self
                    .buckets
                    .iter()
                    .min_by_key(|(ip, (start, _))| (*start, *ip))
                    .map(|(ip, _)| *ip)
                {
                    self.buckets.remove(&oldest);
                }
            }
        }
        self.buckets.insert(sender, (now, 1));
        true
    }
}

/// Refuse wildcard binds for the DNS responder.
pub fn validate_dns_bind(raw_bind: &str, resolved: SocketAddr) -> Result<(), String> {
    let trimmed = raw_bind.trim();
    if trimmed.is_empty()
        || trimmed == "*"
        || trimmed == "0.0.0.0"
        || trimmed == "::"
        || trimmed == "[::]"
        || resolved.ip().is_unspecified()
    {
        return Err("dns listener refuses wildcard bind address".into());
    }
    Ok(())
}

/// Serve public-only A/AAAA UDP DNS queries on an already-bound socket with default rate limiting.
pub async fn serve_dns(socket: UdpSocket, lookup: Arc<dyn DnsLookup>, ipv4_only: bool) {
    serve_dns_with_rate_limit(socket, lookup, ipv4_only, DEFAULT_DNS_RATE_LIMIT_PER_SEC).await;
}

/// Serve public-only A/AAAA UDP DNS queries with an explicit per-sender queries-per-second cap.
pub async fn serve_dns_with_rate_limit(
    socket: UdpSocket,
    lookup: Arc<dyn DnsLookup>,
    ipv4_only: bool,
    max_per_sec: u32,
) {
    let sock = Arc::new(socket);
    let sem = Arc::new(Semaphore::new(DEFAULT_DNS_MAX_CONNS));
    let mut limiter = DnsRateLimiter::new(max_per_sec);
    let mut buf = [0u8; MAX_UDP_DNS_PACKET];
    loop {
        let Ok((len, peer)) = sock.recv_from(&mut buf).await else {
            tokio::time::sleep(Duration::from_millis(25)).await;
            continue;
        };
        if !limiter.allow(peer.ip(), Instant::now()) {
            continue;
        }
        let packet = match buf.get(..len) {
            Some(slice) => slice.to_vec(),
            None => continue,
        };
        let Ok(permit) = Arc::clone(&sem).try_acquire_owned() else {
            continue;
        };
        let sock_c = Arc::clone(&sock);
        let lookup_c = Arc::clone(&lookup);
        tokio::spawn(async move {
            let _permit = permit;
            if let Some(reply) = handle_dns_packet(&packet, lookup_c.as_ref(), ipv4_only).await {
                let _ = sock_c.send_to(&reply, peer).await;
            }
        });
    }
}

struct ParsedQuestion<'a> {
    tx_id: [u8; 2],
    rd_bit: u8,
    qname: String,
    qtype: u16,
    qclass: u16,
    question_wire: &'a [u8],
}

fn parse_question(pkt: &[u8]) -> Result<ParsedQuestion<'_>, Option<([u8; 2], u8)>> {
    if pkt.len() < 12 {
        return Err(None);
    }
    let tx_id = [
        pkt.first().copied().unwrap_or(0),
        pkt.get(1).copied().unwrap_or(0),
    ];
    let flags_hi = pkt.get(2).copied().unwrap_or(0);
    let rd_bit = flags_hi & 0x01;
    // Silently drop response packets (QR=1) to avoid UDP reflection / ping-pong loops.
    if (flags_hi & 0x80) != 0 {
        return Err(None);
    }
    // Must be a standard query (OPCODE=0).
    if (flags_hi & 0x78) != 0 {
        return Err(Some((tx_id, RCODE_REFUSED)));
    }
    let qdcount = u16::from_be_bytes([
        pkt.get(4).copied().unwrap_or(0),
        pkt.get(5).copied().unwrap_or(0),
    ]);
    if qdcount != 1 {
        return Err(Some((tx_id, RCODE_FORMERR)));
    }

    let mut pos = 12usize;
    let mut labels: Vec<String> = Vec::new();
    let mut total_len = 0usize;
    loop {
        let Some(&len_byte) = pkt.get(pos) else {
            return Err(Some((tx_id, RCODE_FORMERR)));
        };
        pos += 1;
        if len_byte == 0 {
            break;
        }
        // Reject compression pointers in question section or oversized labels (> 63).
        if len_byte > 63 {
            return Err(Some((tx_id, RCODE_FORMERR)));
        }
        let llen = usize::from(len_byte);
        let Some(label_bytes) = pkt.get(pos..pos.saturating_add(llen)) else {
            return Err(Some((tx_id, RCODE_FORMERR)));
        };
        if !label_bytes
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || *b == b'-' || *b == b'_')
        {
            return Err(Some((tx_id, RCODE_FORMERR)));
        }
        pos += llen;
        total_len = total_len.saturating_add(llen).saturating_add(1);
        if total_len > 253 {
            return Err(Some((tx_id, RCODE_FORMERR)));
        }
        let label = std::str::from_utf8(label_bytes)
            .map_err(|_| Some((tx_id, RCODE_FORMERR)))?
            .to_ascii_lowercase();
        labels.push(label);
    }

    let qtype_hi = pkt.get(pos).copied().ok_or(Some((tx_id, RCODE_FORMERR)))?;
    let qtype_lo = pkt
        .get(pos + 1)
        .copied()
        .ok_or(Some((tx_id, RCODE_FORMERR)))?;
    let qclass_hi = pkt
        .get(pos + 2)
        .copied()
        .ok_or(Some((tx_id, RCODE_FORMERR)))?;
    let qclass_lo = pkt
        .get(pos + 3)
        .copied()
        .ok_or(Some((tx_id, RCODE_FORMERR)))?;
    let qend = pos + 4;
    let question_wire = pkt.get(12..qend).ok_or(Some((tx_id, RCODE_FORMERR)))?;

    let qname = labels.join(".");
    if qname.is_empty() {
        return Err(Some((tx_id, RCODE_REFUSED)));
    }
    Ok(ParsedQuestion {
        tx_id,
        rd_bit,
        qname,
        qtype: u16::from_be_bytes([qtype_hi, qtype_lo]),
        qclass: u16::from_be_bytes([qclass_hi, qclass_lo]),
        question_wire,
    })
}

fn build_error_reply(tx_id: [u8; 2], rd_bit: u8, question_wire: &[u8], rcode: u8) -> Vec<u8> {
    let include_q = !question_wire.is_empty()
        && 12usize.saturating_add(question_wire.len()) <= MAX_UDP_DNS_PACKET;
    let qdcount: u16 = if include_q { 1 } else { 0 };
    let mut out = Vec::with_capacity(12 + if include_q { question_wire.len() } else { 0 });
    out.extend_from_slice(&tx_id);
    out.push(0x80 | rd_bit); // QR=1, AA=0, TC=0, RD=rd_bit
    out.push(0x80 | (rcode & 0x0F)); // RA=1, RCODE
    out.extend_from_slice(&qdcount.to_be_bytes());
    out.extend_from_slice(&0u16.to_be_bytes()); // ANCOUNT
    out.extend_from_slice(&0u16.to_be_bytes()); // NSCOUNT
    out.extend_from_slice(&0u16.to_be_bytes()); // ARCOUNT
    if include_q {
        out.extend_from_slice(question_wire);
    }
    out
}

pub async fn handle_dns_packet(
    pkt: &[u8],
    lookup: &dyn DnsLookup,
    ipv4_only: bool,
) -> Option<Vec<u8>> {
    let parsed = match parse_question(pkt) {
        Ok(q) => q,
        Err(Some((tx_id, rcode))) => return Some(build_error_reply(tx_id, 0, &[], rcode)),
        Err(None) => return None,
    };

    if parsed.qclass != QCLASS_IN || (parsed.qtype != QTYPE_A && parsed.qtype != QTYPE_AAAA) {
        return Some(build_error_reply(
            parsed.tx_id,
            parsed.rd_bit,
            parsed.question_wire,
            RCODE_REFUSED,
        ));
    }

    if is_blocked_public_any_host(&parsed.qname) {
        return Some(build_error_reply(
            parsed.tx_id,
            parsed.rd_bit,
            parsed.question_wire,
            RCODE_REFUSED,
        ));
    }

    let resolved =
        match tokio::time::timeout(DEFAULT_DNS_TIMEOUT, lookup.lookup(parsed.qname)).await {
            Ok(Ok(ips)) => ips,
            Ok(Err(())) => {
                return Some(build_error_reply(
                    parsed.tx_id,
                    parsed.rd_bit,
                    parsed.question_wire,
                    RCODE_NXDOMAIN,
                ))
            }
            Err(_) => {
                return Some(build_error_reply(
                    parsed.tx_id,
                    parsed.rd_bit,
                    parsed.question_wire,
                    RCODE_SERVFAIL,
                ))
            }
        };

    if resolved.is_empty() {
        return Some(build_error_reply(
            parsed.tx_id,
            parsed.rd_bit,
            parsed.question_wire,
            RCODE_NXDOMAIN,
        ));
    }

    // Fail closed if ANY resolved IP for this hostname is non-public.
    if resolved.iter().any(|ip| is_private_ip(&ip.to_string())) {
        return Some(build_error_reply(
            parsed.tx_id,
            parsed.rd_bit,
            parsed.question_wire,
            RCODE_REFUSED,
        ));
    }

    let mut answers: Vec<Vec<u8>> = Vec::new();
    for ip in resolved {
        if answers.len() >= MAX_ANSWER_RECORDS {
            break;
        }
        match (parsed.qtype, ip) {
            (QTYPE_A, IpAddr::V4(v4)) => {
                let mut rr = Vec::with_capacity(16);
                rr.extend_from_slice(&[0xC0, 0x0C]); // pointer to QNAME at offset 12
                rr.extend_from_slice(&QTYPE_A.to_be_bytes());
                rr.extend_from_slice(&QCLASS_IN.to_be_bytes());
                rr.extend_from_slice(&ANSWER_TTL_SECS.to_be_bytes());
                rr.extend_from_slice(&4u16.to_be_bytes());
                rr.extend_from_slice(&v4.octets());
                answers.push(rr);
            }
            (QTYPE_AAAA, IpAddr::V6(v6)) if !ipv4_only => {
                let mut rr = Vec::with_capacity(28);
                rr.extend_from_slice(&[0xC0, 0x0C]);
                rr.extend_from_slice(&QTYPE_AAAA.to_be_bytes());
                rr.extend_from_slice(&QCLASS_IN.to_be_bytes());
                rr.extend_from_slice(&ANSWER_TTL_SECS.to_be_bytes());
                rr.extend_from_slice(&16u16.to_be_bytes());
                rr.extend_from_slice(&v6.octets());
                answers.push(rr);
            }
            _ => {}
        }
    }

    let mut out = Vec::with_capacity(MAX_UDP_DNS_PACKET);
    out.extend_from_slice(&parsed.tx_id);
    out.push(0x80 | parsed.rd_bit);
    out.push(0x80 | RCODE_NOERROR);
    out.extend_from_slice(&1u16.to_be_bytes());
    let mut kept = 0u16;
    let ancount_pos = out.len();
    out.extend_from_slice(&0u16.to_be_bytes()); // ANCOUNT placeholder
    out.extend_from_slice(&0u16.to_be_bytes());
    out.extend_from_slice(&0u16.to_be_bytes());
    out.extend_from_slice(parsed.question_wire);
    for rr in answers {
        if out.len().saturating_add(rr.len()) > MAX_UDP_DNS_PACKET {
            break;
        }
        out.extend_from_slice(&rr);
        kept = kept.saturating_add(1);
    }
    let [hi, lo] = kept.to_be_bytes();
    if let Some(slot) = out.get_mut(ancount_pos) {
        *slot = hi;
    }
    if let Some(slot) = out.get_mut(ancount_pos + 1) {
        *slot = lo;
    }
    Some(out)
}
