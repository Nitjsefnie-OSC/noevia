//! Prerequisites for wiring `borrowed-intelligence` to any caller (`noevia#3939`).
//!
//! Covers:
//! 1. Run budget expiry during connect (must not spend a once-only grant or record items sent).
//! 2. Closing the three surviving mutation-test gaps from round 6 (M2, M10, M14).
//! 3. Labelled corpus for the "looks like a setting" heuristic (secrets vs ordinary settings).
//! 4. Strict fail-closed `Content-Length` / `Transfer-Encoding` response framing policy.
//!
//! Synthetic, non-private values only.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

mod common;

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener};
use std::sync::Arc;
use std::time::{Duration, Instant};

use common::*;

fn lep(id: &str, addr: SocketAddr) -> Endpoint {
    Endpoint {
        id: id.into(),
        provider: "mockco".into(),
        intermediary: DIRECT.into(),
        model: "mock-large".into(),
        addr,
    }
}

/// A one-shot server: reads the request, writes `reply`, then keeps the socket open for `hold`.
fn serve(reply: Vec<u8>, hold: Duration) -> SocketAddr {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = l.local_addr().unwrap();
    std::thread::spawn(move || {
        let (mut s, _) = l.accept().unwrap();
        let _ = s.set_read_timeout(Some(Duration::from_secs(2)));
        let mut req = Vec::new();
        let mut buf = [0u8; 8192];
        loop {
            match s.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    req.extend_from_slice(&buf[..n]);
                    if let Some(end) = req.windows(4).position(|w| w == b"\r\n\r\n") {
                        let body_at = end + 4;
                        let head = String::from_utf8_lossy(&req[..end]);
                        let cl = head
                            .lines()
                            .find_map(|line| {
                                let (k, v) = line.split_once(':')?;
                                k.trim()
                                    .eq_ignore_ascii_case("content-length")
                                    .then(|| v.trim().parse::<usize>().ok())
                                    .flatten()
                            })
                            .unwrap_or(0);
                        if req.len() >= body_at + cl {
                            break;
                        }
                    }
                }
            }
        }
        let _ = s.write_all(&reply);
        let _ = s.flush();
        if hold.is_zero() {
            let _ = s.shutdown(std::net::Shutdown::Write);
            let _ = s.read(&mut buf);
        } else {
            std::thread::sleep(hold);
        }
    });
    addr
}

fn send_to(addr: SocketAddr, tag: &str) -> (Duration, Result<RemoteReply, Refusal>) {
    let e = lep(&format!("ep-{tag}"), addr);
    let r = rig();
    let b = r.borrower(Flag::ON, &[&e]);
    let t = Instant::now();
    let res = b.send(
        &request(),
        &attempt(&e, &[Category::Goal], Usage::Window, tag),
    );
    (t.elapsed(), res)
}

// ─── 1. Run budget at connect ────────────────────────────────────────────────────────────────

struct SlowConnect(Duration);
impl Transport for SlowConnect {
    fn connect(&self, addr: &SocketAddr) -> Result<Box<dyn Conn>, String> {
        std::thread::sleep(self.0);
        TcpTransport.connect(addr)
    }
}

#[test]
fn budget_passing_during_connect_spends_no_grant_and_records_nothing_sent() {
    let mock = ok_mock();
    let e = default_ep(&mock);
    let r = rig();
    let b = r
        .borrower_via(
            r.ledger.clone(),
            &[&e],
            Arc::new(SlowConnect(Duration::from_millis(600))),
        )
        .with_run_budget(Duration::from_millis(300));
    let a = attempt(&e, &[Category::Goal], Usage::Once, "p3939-budget-connect");
    let g = a.clone();
    let out = b.run(&request(), &[a], &Local::new());
    let (decisions, reason) = match &out {
        Outcome::Local {
            decisions, reason, ..
        } => (decisions.clone(), reason.clone()),
        Outcome::Remote { decisions, .. } => (decisions.clone(), "remote".into()),
    };
    assert!(
        mock.all_bytes().is_empty(),
        "remote must receive 0 bytes when budget expired during connect"
    );
    assert_eq!(reason, "run_deadline");
    assert_eq!(decisions.len(), 1);
    assert_eq!(decisions[0].verdict, "run_deadline");
    assert_eq!(
        decisions[0].sent_items, 0,
        "audit must record 0 sent items when 0 bytes left"
    );
    let b2 = r.borrower(Flag::ON, &[&e]);
    let reuse = b2.send(&request(), &g);
    assert!(
        reuse.is_ok(),
        "once grant must not be spent when connect outlasted the run budget: {reuse:?}"
    );
}

#[test]
fn tcp_transport_connect_by_refuses_an_already_expired_limit() {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = l.local_addr().unwrap();
    let expired = Instant::now() - Duration::from_millis(1);
    let t = Instant::now();
    let res = TcpTransport.connect_by(&addr, expired);
    assert!(
        res.is_err(),
        "connect_by must refuse an already-expired deadline"
    );
    assert!(
        t.elapsed() < Duration::from_millis(250),
        "connect_by took {:?}",
        t.elapsed()
    );
}

// ─── 2. Closing surviving hand-mutant test gaps (M2, M10, M14) ───────────────────────────────

/// Kills M2: plain-word values under `field`/`label`/`hint`/`input` must still be caught,
/// because those words are NOT in `HARMLESS_SUFFIX_WORDS`.
#[test]
fn m2_form_words_with_plain_word_values_are_still_credentials() {
    for text in [
        "password_field: swordfish",
        "password_label: swordfish",
        "password_hint: swordfish",
        "password_input: swordfish",
        "passwordField = \"swordfish\"",
    ] {
        assert!(
            credential_values(text).is_some(),
            "missed form-word credential with plain-word value: {text}"
        );
    }
}

/// Kills M10: trailing bytes after `Content-Length` on an open socket must be dropped, not parsed.
#[test]
fn m10_reply_body_is_cut_at_content_length_before_json_parse() {
    let body = r#"{"text":"ok","tool_calls":[]}"#;
    let reply = format!(
        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}TRAILING-GARBAGE",
        body.len()
    );
    let addr = serve(reply.into_bytes(), Duration::from_secs(10));
    let (took, res) = send_to(addr, "m10-cut");
    assert!(took < Duration::from_secs(3), "waited {took:?}");
    let ok = res.expect("trailing bytes after Content-Length must be dropped");
    assert_eq!(ok.text, "ok");
}

/// Kills M14: 32-hex values under `UPPER=<hex>` non-digest/non-ref names must still be caught
/// by `high_entropy_secret`.
#[test]
fn m14_short_hex_under_key_names_is_still_caught() {
    for text in [
        "SIGNING_KEY=0a1b2c3d4e5f60718293a4b5c6d7e8f9",
        "WEBHOOK_SECRET_HEX=9f8e7d6c5b4a39281706f5e4d3c2b1a0",
    ] {
        assert!(
            credential_values(text).is_some(),
            "missed 32-hex secret in high_entropy_secret: {text}"
        );
    }
}

// ─── 3. Labelled corpus for "looks like a setting" heuristic ─────────────────────────────────

#[test]
fn setting_vs_secret_corpus_matches_documented_tradeoffs() {
    // Secrets disguised under harmless-ending labels that the tuned heuristic MUST catch.
    let must_flag_secrets = [
        "secret_name: CorrectHorseBatteryStaple",
        "api_key_name: zKqWmXvLpRtNbYcHdJfGsAeUiOo",
        "password_url: https://user:Hunter2pass@db.example.test/app",
        "token_url: https://hooks.example.test/T0ABC/B0DEF/q1w2e3r4t5y6u7i8o9p0",
        "password_file: /Summer2024!x",
        "secret_type: 2024abc",
        "token_type: urn:x:Kq7mWz2xLp9vRt4s",
        "api_key_type: x://Kq7mWz2xLp9vRt4sZz",
        "client_secret_name: qwertyuiopasdfghjklzxcvbnmQWERTY",
        "password_regex: Summer2024!x",
        "token_format: Summer2024!x",
        "password_policy: Summer2024!x",
        // Vault AppRole SecretIDs are UUIDs; flagging UUID/ULID ids fails safe.
        "secret_id: 6a174c20-f6de-a53c-74d2-6018fcceff64",
        "api_key_id: 01HXYZ8K3M4N5P6Q7R8S9T0V1W",
        // PR #4389 r2 Finding 1: <32-char base64/slash secrets and slash-containing passwords.
        "secret_id: kL9mN2pQ/rS4tU6vW8xY",
        "password_policy: AbC123dEf456/GhI789jKl01",
        "api_key_id: 9xK2mP7q/R4vT8wZ1bC3",
        "password_policy: Hunter2/2024",
        "password_file: kL9mN2pQ/rS4tU6vW8xY",
        // PR #4389 r2 Finding 3: UUIDv4 with [a-f]{4} group and lowercase hex tokens under name/type.
        "secret_name: 6a174c20-cafe-453c-a4d2-6018fcceff64",
        "secret_name: tok_9f8e7d6c5b4a_39281706f5e4",
        "token_type: urn:x:9f8e7d6c5b4a39281706f5e4d3c2b1a0",
    ];
    let missed: Vec<&str> = must_flag_secrets
        .iter()
        .copied()
        .filter(|c| credential_values(c).is_none())
        .collect();
    assert!(missed.is_empty(), "secrets slipped through: {missed:?}");

    // Known residual misses documented explicitly: plain lowercase single words,
    // first token of a quoted multi-word phrase, and plain numeric ids.
    let documented_residual_misses = [
        "password_policy: swordfish",
        "password_policy: \"correct horse battery staple\"",
        "secret_id: 48291375",
        "password_max: 931842",
    ];
    let residual_count = documented_residual_misses
        .iter()
        .filter(|c| credential_values(c).is_none())
        .count();
    assert_eq!(
        residual_count,
        documented_residual_misses.len(),
        "update documented_residual_misses if detector tightened further"
    );

    // Ordinary settings under harmless-ending labels that MUST pass without withholding.
    let must_allow_settings = [
        "token_ttl: 1h30m",
        "token_timeout: 1.5s",
        "token_limit: 1.5M",
        "token_limit: -1",
        "token_count: 1e6",
        "token_count: ~1500",
        "token_rate: 10/s",
        "password_min_length: 12chars",
        "password_regex: ^.{12,}$",
        "password_pattern: [A-Za-z0-9]{12,}",
        "secret_name: prod-db-2024",
        "api_key_name: deploy_key_v2",
        "password_file: secrets/db.txt",
        "password_file: C:\\run\\secrets\\db",
        "token_url: localhost:8080/token",
        "token_type: urn:ietf:params:oauth:token-type:jwt",
        "token_format: {user}-{date}",
        "password_strength: 3/4",
    ];
    let flagged: Vec<&str> = must_allow_settings
        .iter()
        .copied()
        .filter(|c| credential_values(c).is_some())
        .collect();
    assert!(
        flagged.is_empty(),
        "normal settings falsely flagged: {flagged:?}"
    );
}

// ─── 4. Strict Content-Length / Transfer-Encoding policy ─────────────────────────────────────

#[test]
fn strict_framing_rejects_ambiguous_invalid_chunked_and_truncated_replies() {
    let good = r#"{"text":"ok","tool_calls":[]}"#;
    let n = good.len();
    let chunked = format!("{n:x}\r\n{good}\r\n0\r\n\r\n");

    let cases = [
        (
            "dup CL same",
            format!("HTTP/1.1 200 OK\r\nContent-Length: {n}\r\nContent-Length: {n}\r\n\r\n{good}"),
            Duration::from_secs(10),
        ),
        (
            "dup CL first smaller",
            format!("HTTP/1.1 200 OK\r\nContent-Length: 2\r\nContent-Length: {n}\r\n\r\n{good}"),
            Duration::from_secs(10),
        ),
        (
            "dup CL first larger",
            format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nContent-Length: {n}\r\n\r\n{good}",
                n + 10
            ),
            Duration::from_secs(10),
        ),
        (
            "CL junk then valid",
            format!("HTTP/1.1 200 OK\r\nContent-Length: abc\r\nContent-Length: {n}\r\n\r\n{good}"),
            Duration::from_secs(10),
        ),
        (
            "CL with plus sign",
            format!("HTTP/1.1 200 OK\r\nContent-Length: +{n}\r\n\r\n{good}"),
            Duration::from_secs(10),
        ),
        (
            "CL comma list",
            format!("HTTP/1.1 200 OK\r\nContent-Length: {n}, {n}\r\n\r\n{good}"),
            Duration::from_secs(10),
        ),
        (
            "CL whitespace before colon",
            format!("HTTP/1.1 200 OK\r\nContent-Length : {n}\r\n\r\n{good}"),
            Duration::from_secs(10),
        ),
        (
            "CL u64::MAX",
            format!("HTTP/1.1 200 OK\r\nContent-Length: 18446744073709551615\r\n\r\n{good}"),
            Duration::from_secs(10),
        ),
        (
            "CL overflow digits",
            format!("HTTP/1.1 200 OK\r\nContent-Length: 99999999999999999999999\r\n\r\n{good}"),
            Duration::from_secs(10),
        ),
        (
            "CL larger than body, closes early",
            format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{good}", n + 10),
            Duration::ZERO,
        ),
        (
            "chunked closes",
            format!("HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n{chunked}"),
            Duration::ZERO,
        ),
        (
            "chunked stays open",
            format!("HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n{chunked}"),
            Duration::from_secs(10),
        ),
        (
            "chunked + CL",
            format!(
                "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nContent-Length: {}\r\n\r\n{chunked}",
                chunked.len()
            ),
            Duration::from_secs(10),
        ),
        (
            "bare LF before CL",
            format!("HTTP/1.1 200 OK\r\nX-Note: a\nContent-Length: {n}\r\n\r\n{good}"),
            Duration::from_secs(10),
        ),
        (
            "obs-fold continuation with colon after CL",
            format!("HTTP/1.1 200 OK\r\nContent-Length: {n}\r\n , 100: fake\r\n\r\n{good}"),
            Duration::from_secs(10),
        ),
        (
            "obs-fold continuation with colon after header",
            format!("HTTP/1.1 200 OK\r\nX-Foo: bar\r\n baz: qux\r\nContent-Length: {n}\r\n\r\n{good}"),
            Duration::from_secs(10),
        ),
    ];

    for (i, (label, reply, hold)) in cases.into_iter().enumerate() {
        let addr = serve(reply.into_bytes(), hold);
        let (took, res) = send_to(addr, &format!("strict-{i}"));
        assert!(
            res.is_err(),
            "strict framing policy must reject [{label}], got {res:?}"
        );
        assert!(
            took < Duration::from_secs(3),
            "[{label}] must fail fast on bad headers, took {took:?}"
        );
    }
}

#[test]
fn strict_framing_accepts_valid_content_length_and_close_delimited() {
    let good = r#"{"text":"ok","tool_calls":[]}"#;
    let addr_cl = serve(
        format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{good}",
            good.len()
        )
        .into_bytes(),
        Duration::from_secs(10),
    );
    let (t1, r1) = send_to(addr_cl, "valid-cl");
    assert!(t1 < Duration::from_secs(3), "took {t1:?}");
    assert_eq!(r1.unwrap().text, "ok");

    let addr_eof = serve(
        format!("HTTP/1.1 200 OK\r\n\r\n{good}").into_bytes(),
        Duration::ZERO,
    );
    let (_, r2) = send_to(addr_eof, "valid-eof");
    assert_eq!(r2.unwrap().text, "ok");
}
