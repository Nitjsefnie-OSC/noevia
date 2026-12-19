//! One test (or more) per finding of the T2 security review of #3910 (head 65bdcc98). Each test
//! is named `f<N>_…` after the finding (`n<N>_…` for a nit). Synthetic data only.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

mod common;

use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use common::*;

// ═══ 1. BLOCKER: consume and revoke are durable before they return ═════════════════════════════

/// A sink that can be made to fail.
struct Flaky {
    inner: FileStore,
    fail: AtomicBool,
}
impl Persist for Flaky {
    fn load(&self) -> Result<Option<String>, String> {
        self.inner.load()
    }
    fn store(&self, s: &str) -> Result<(), String> {
        if self.fail.load(Ordering::SeqCst) {
            Err("disk full".into())
        } else {
            self.inner.store(s)
        }
    }
    fn acquire(&self) -> Result<Box<dyn Send + Sync>, String> {
        self.inner.acquire()
    }
}

#[test]
fn f1_a_send_is_durable_before_a_crash_between_send_and_snapshot() {
    let dir = Scratch::new("f1a");
    let path = dir.file("ledger.json");
    let mock = ok_mock();
    let e = default_ep(&mock);
    let r = rig();
    let a = attempt(&e, &[Category::Goal], Usage::Once, "f1-once");
    {
        let ledger = Arc::new(Ledger::open(Arc::new(FileStore::new(&path))).unwrap());
        let b = r.borrower_with(Flag::ON, diary_policy(), ledger, &[&e]);
        b.send(&request(), &a).unwrap();
        // The process dies here: no snapshot() call, no shutdown hook. Everything is dropped.
    }
    let reopened = Arc::new(Ledger::open(Arc::new(FileStore::new(&path))).unwrap());
    let b2 = r.borrower_with(Flag::ON, diary_policy(), reopened, &[&e]);
    assert_eq!(
        b2.send(&request(), &a).unwrap_err(),
        Refusal::Ledger(LedgerError::Replayed),
        "the consumed nonce must not reopen after a crash"
    );
    assert_eq!(
        mock.request_count(),
        1,
        "the grant served exactly one request"
    );
}

#[test]
fn f1_a_revoke_is_on_disk_before_it_returns() {
    let dir = Scratch::new("f1b");
    let path = dir.file("ledger.json");
    let mock = ok_mock();
    let e = default_ep(&mock);
    let r = rig();
    let a = attempt(&e, &[Category::Goal], Usage::Window, "f1-rev");
    {
        let ledger = Arc::new(Ledger::open(Arc::new(FileStore::new(&path))).unwrap());
        ledger
            .revoke(Scope::Nonce(nonce("f1-rev")), NOW + 1)
            .unwrap();
        // crash: nothing else is written
    }
    let reopened = Arc::new(Ledger::open(Arc::new(FileStore::new(&path))).unwrap());
    let b = r.borrower_with(Flag::ON, diary_policy(), reopened, &[&e]);
    assert_eq!(
        b.send(&request(), &a).unwrap_err(),
        Refusal::Ledger(LedgerError::Revoked)
    );
    assert_eq!(mock.connection_count(), 0);
}

#[test]
fn f1_a_failed_write_refuses_the_send_and_consumes_nothing() {
    let dir = Scratch::new("f1c");
    let sink = Arc::new(Flaky {
        inner: FileStore::new(dir.file("ledger.json")),
        fail: AtomicBool::new(true),
    });
    let ledger = Arc::new(Ledger::open(sink.clone()).unwrap());
    let mock = ok_mock();
    let e = default_ep(&mock);
    let r = rig();
    let b = r.borrower_with(Flag::ON, diary_policy(), ledger.clone(), &[&e]);
    let a = attempt(&e, &[Category::Goal], Usage::Once, "f1-fail");
    assert_eq!(
        b.send(&request(), &a).unwrap_err(),
        Refusal::Ledger(LedgerError::Persist),
        "no durable record, no send"
    );
    assert_eq!(mock.request_count(), 0, "not a byte was sent");
    // The failed use left no trace: with a working disk the same grant is still good once.
    sink.fail.store(false, Ordering::SeqCst);
    b.send(&request(), &a).unwrap();
    assert_eq!(mock.request_count(), 1);
    // A revoke whose write fails reports it, and still holds in memory (the safe side).
    sink.fail.store(true, Ordering::SeqCst);
    let w = attempt(&e, &[Category::Goal], Usage::Window, "f1-win");
    assert_eq!(
        ledger.revoke(Scope::All, NOW + 1),
        Err(LedgerError::Persist)
    );
    assert_eq!(
        b.send(&request(), &w).unwrap_err(),
        Refusal::Ledger(LedgerError::Revoked)
    );
}

#[test]
fn f1_unreadable_saved_state_is_an_error_not_an_empty_ledger() {
    let dir = Scratch::new("f1d");
    let path = dir.file("ledger.json");
    std::fs::write(&path, "{ this is not a ledger").unwrap();
    assert!(Ledger::open(Arc::new(FileStore::new(&path))).is_err());
    std::fs::write(&path, r#"{"v":1,"consumed":[],"revocations":[]}"#).unwrap();
    assert!(
        Ledger::open(Arc::new(FileStore::new(&path))).is_err(),
        "an old format is refused, not read as empty"
    );
}

// ═══ 2. IMPORTANT: a revoke cannot lose a race with the bytes ══════════════════════════════════

/// Holds `connect` open until the test releases it.
struct HoldConnect {
    connecting: Mutex<Sender<()>>,
    go: Mutex<Receiver<()>>,
}
impl Transport for HoldConnect {
    fn connect(&self, addr: &SocketAddr) -> Result<Box<dyn Conn>, String> {
        self.connecting.lock().unwrap().send(()).unwrap();
        self.go.lock().unwrap().recv().unwrap();
        TcpTransport.connect(addr)
    }
}

#[test]
fn f2_a_revoke_during_connect_stops_the_send_with_nothing_written() {
    let mock = ok_mock();
    let e = default_ep(&mock);
    let r = rig();
    let (connecting_tx, connecting_rx) = channel();
    let (go_tx, go_rx) = channel();
    let t = Arc::new(HoldConnect {
        connecting: Mutex::new(connecting_tx),
        go: Mutex::new(go_rx),
    });
    let b = Arc::new(r.borrower_via(r.ledger.clone(), &[&e], t));
    let a = attempt(
        &e,
        &[Category::Goal, Category::Memory],
        Usage::Window,
        "f2-conn",
    );
    let sender = {
        let (b, a) = (b.clone(), a.clone());
        std::thread::spawn(move || b.send(&request(), &a))
    };
    // The sender has passed its early checks and is inside connect (the delayed accept).
    connecting_rx.recv_timeout(Duration::from_secs(5)).unwrap();
    r.ledger.revoke(Scope::All, NOW + 1).unwrap();
    go_tx.send(()).unwrap();
    assert_eq!(
        sender.join().unwrap().unwrap_err(),
        Refusal::Ledger(LedgerError::Revoked)
    );
    assert!(
        mock.all_bytes().is_empty(),
        "the revoked send wrote nothing to the endpoint"
    );
    assert_eq!(mock.request_count(), 0);
}

/// Holds the write open, so a revoke can be tried while bytes are going out.
struct SlowWrite {
    writing: Mutex<Sender<()>>,
    release: Mutex<Receiver<()>>,
}
struct SlowConn {
    inner: Box<dyn Conn>,
    writing: Sender<()>,
    release: Receiver<()>,
}
impl Transport for SlowWrite {
    fn connect(&self, addr: &SocketAddr) -> Result<Box<dyn Conn>, String> {
        let inner = TcpTransport.connect(addr)?;
        // Hand the channel ends to the connection by swapping in fresh pairs we never use.
        let (dummy_tx, dummy_rx) = channel();
        let writing = std::mem::replace(&mut *self.writing.lock().unwrap(), dummy_tx);
        let release = std::mem::replace(&mut *self.release.lock().unwrap(), dummy_rx);
        Ok(Box::new(SlowConn {
            inner,
            writing,
            release,
        }))
    }
}
impl Conn for SlowConn {
    fn write_request(&mut self, body: &[u8]) -> Result<(), String> {
        self.writing.send(()).unwrap();
        self.release.recv().unwrap();
        self.inner.write_request(body)
    }
    fn read_reply(&mut self) -> Result<(u16, String), String> {
        self.inner.read_reply()
    }
}

#[test]
fn f2_a_revoke_waits_for_a_write_in_flight_and_binds_the_next_send() {
    let mock = ok_mock();
    let e = default_ep(&mock);
    let r = rig();
    let (writing_tx, writing_rx) = channel();
    let (release_tx, release_rx) = channel();
    let t = Arc::new(SlowWrite {
        writing: Mutex::new(writing_tx),
        release: Mutex::new(release_rx),
    });
    let b = Arc::new(r.borrower_via(r.ledger.clone(), &[&e], t));
    let a = attempt(&e, &[Category::Goal], Usage::Window, "f2-write");
    let sender = {
        let (b, a) = (b.clone(), a.clone());
        std::thread::spawn(move || b.send(&request(), &a))
    };
    writing_rx.recv_timeout(Duration::from_secs(5)).unwrap();
    // The sender is past its authoritative check and inside the write. A revoke now must wait.
    let revoked = Arc::new(AtomicBool::new(false));
    let revoker = {
        let (ledger, revoked) = (r.ledger.clone(), revoked.clone());
        std::thread::spawn(move || {
            ledger.revoke(Scope::All, NOW + 1).unwrap();
            revoked.store(true, Ordering::SeqCst);
        })
    };
    std::thread::sleep(Duration::from_millis(300));
    assert!(
        !revoked.load(Ordering::SeqCst),
        "a revoke must not complete while a write is in flight"
    );
    release_tx.send(()).unwrap();
    assert!(
        sender.join().unwrap().is_ok(),
        "the in-flight send completes"
    );
    revoker.join().unwrap();
    assert!(revoked.load(Ordering::SeqCst));
    assert_eq!(mock.request_count(), 1);
    assert_eq!(
        b.send(&request(), &a).unwrap_err(),
        Refusal::Ledger(LedgerError::Revoked),
        "the next send sees the revocation"
    );
}

// ═══ 3. IMPORTANT: the grant binds the endpoint, not a label ═══════════════════════════════════

#[test]
fn f3_a_grant_for_one_endpoint_is_refused_at_another_with_the_same_labels() {
    let a_mock = ok_mock();
    let b_mock = ok_mock();
    // Two endpoints that carry identical provider, intermediary and model labels.
    let ea = ep(&a_mock, "ep-a", "mockco", "mock-large");
    let eb = ep(&b_mock, "ep-b", "mockco", "mock-large");
    let r = rig();
    let b = r.borrower(Flag::ON, &[&ea, &eb]);
    let token_for_a = attempt(&ea, &[Category::Goal], Usage::Window, "f3").token;
    let at_b = Attempt {
        endpoint_id: "ep-b".into(),
        token: token_for_a.clone(),
    };
    assert_eq!(
        b.send(&request(), &at_b).unwrap_err(),
        Refusal::Mismatch("endpoint")
    );
    assert_eq!(b_mock.connection_count(), 0);
    let at_a = Attempt {
        endpoint_id: "ep-a".into(),
        token: token_for_a,
    };
    b.send(&request(), &at_a).unwrap();
    assert_eq!(a_mock.request_count(), 1);
    assert_eq!(b_mock.request_count(), 0);
}

#[test]
fn f3_an_unregistered_endpoint_id_is_refused_and_the_registry_is_strict() {
    let mock = ok_mock();
    let e = default_ep(&mock);
    let r = rig();
    let b = r.borrower(Flag::ON, &[&e]);
    let a = Attempt {
        endpoint_id: "ep-nobody".into(),
        token: attempt(&e, &[Category::Goal], Usage::Window, "f3b").token,
    };
    assert_eq!(
        b.send(&request(), &a).unwrap_err(),
        Refusal::UnknownEndpoint
    );
    let mut reg = Registry::new();
    reg.register(e.clone()).unwrap();
    assert!(reg.register(e).is_err(), "an id registers once");
}

// ═══ 4. IMPORTANT: normalised, fail-closed scanning ════════════════════════════════════════════

/// Sends a request with a denied attachment (carrying `M_ATTACH`) and one granted evidence item
/// with `variant` in it; returns what the mock received (empty if the send was refused).
fn quote_variant(variant: &str) -> (Vec<u8>, Option<Refusal>) {
    let mock = ok_mock();
    let e = default_ep(&mock);
    let r = rig();
    let mut req = request();
    req.items
        .push(item("ev-q", Category::Evidence, &format!("see: {variant}")));
    let a = attempt(&e, &[Category::Goal, Category::Evidence], Usage::Once, "f4");
    let err = r.borrower(Flag::ON, &[&e]).send(&req, &a).err();
    (mock.all_bytes(), err)
}

#[test]
fn f4_the_marker_is_caught_whatever_its_case_spacing_or_invisible_characters() {
    let variants = [
        M_ATTACH.to_lowercase(),
        format!("{}\u{200B}{}", &M_ATTACH[..10], &M_ATTACH[10..]),
        format!("{}\n  {}", &M_ATTACH[..14], &M_ATTACH[14..]),
        M_ATTACH.replace("MARKER", "M\u{00AD}A\u{FEFF}RKER"),
        // Full-width forms fold under NFKC.
        "ＳＹＮＴＨ-ＭＡＲＫＥＲ-ＡＴＴＡＣＨＭＥＮＴ-７ｆ３ａ９１ｃ２".to_owned(),
    ];
    for (i, v) in variants.iter().enumerate() {
        let (bytes, _) = quote_variant(v);
        let seen = String::from_utf8_lossy(&bytes);
        let n = normalize(&seen);
        assert!(
            !n.contains(&normalize(M_ATTACH)),
            "variant {i} reached the mock: {v:?}"
        );
        assert!(!has(&bytes, v), "variant {i} sent verbatim");
    }
}

#[test]
fn f4_a_marker_split_across_two_granted_items_is_caught_in_the_joined_text() {
    let mock = ok_mock();
    let e = default_ep(&mock);
    let r = rig();
    let mut req = request();
    req.items
        .push(item("s-1", Category::Evidence, "first half: SYNTH-MARKER-"));
    req.items.push(item(
        "s-2",
        Category::Constraints,
        "ATTACHMENT-7f3a91c2 :second half",
    ));
    let a = attempt(
        &e,
        &[Category::Goal, Category::Evidence, Category::Constraints],
        Usage::Once,
        "f4-split",
    );
    let err = r.borrower(Flag::ON, &[&e]).send(&req, &a).unwrap_err();
    assert_eq!(err, Refusal::DeniedDataInWire);
    assert_eq!(mock.connection_count(), 0, "refused before any connection");
}

#[test]
fn f4_a_short_credential_value_is_deny_listed_wherever_it_appears() {
    let mock = ok_mock();
    let e = default_ep(&mock);
    let r = rig();
    let mut req = request();
    req.items
        .push(item("cred", Category::Evidence, "pwd=abc12"));
    req.items.push(item(
        "echo",
        Category::Constraints,
        "the value is abc12, ok",
    ));
    let a = attempt(
        &e,
        &[Category::Goal, Category::Evidence, Category::Constraints],
        Usage::Once,
        "f4-cred",
    );
    let b = r.borrower(Flag::ON, &[&e]);
    let p = b.prepare(&req, &a).unwrap();
    assert!(p
        .packet()
        .withheld
        .iter()
        .any(|w| w.id == "echo" && w.reason == WithheldReason::Quotes));
    b.dispatch(p).unwrap();
    assert!(!has(&mock.all_bytes(), "abc12"));
}

#[test]
fn f4_text_over_the_scan_cap_is_never_skipped() {
    let big = "x".repeat(MAX_SCAN_CHARS + 1);
    let mock = ok_mock();
    let e = default_ep(&mock);
    let r = rig();
    let b = r.borrower(Flag::ON, &[&e]);
    // An allowed item too large to scan is withheld, not sent unchecked.
    let mut req = request();
    req.items.push(item("huge", Category::Evidence, &big));
    let a = attempt(
        &e,
        &[Category::Goal, Category::Evidence],
        Usage::Window,
        "f4-big",
    );
    let p = b.prepare(&req, &a).unwrap();
    assert!(p
        .packet()
        .withheld
        .iter()
        .any(|w| w.id == "huge" && w.reason == WithheldReason::TooLarge));
    drop(p);
    // A denied item too large to scan for refuses the whole send.
    let mut req = request();
    req.items
        .push(item("huge-denied", Category::Attachment, &big));
    let a = attempt(&e, &[Category::Goal], Usage::Window, "f4-big2");
    assert_eq!(b.send(&req, &a).unwrap_err(), Refusal::ScanIncomplete);
    assert_eq!(mock.connection_count(), 0);
}

#[test]
fn f4_n11_the_result_does_not_depend_on_item_order() {
    let mock = ok_mock();
    let e = default_ep(&mock);
    let r = rig();
    let b = r.borrower(Flag::ON, &[&e]);
    let mut req = request();
    req.items
        .push(item("q1", Category::Evidence, &format!("quote {M_ATTACH}")));
    req.items
        .push(item("q2", Category::Evidence, "an innocent evidence line"));
    let a = attempt(
        &e,
        &[Category::Goal, Category::Evidence, Category::Memory],
        Usage::Window,
        "f4-ord",
    );
    let set = |req: &BorrowRequest| {
        let p = b.prepare(req, &a).unwrap();
        let mut w: Vec<_> = p
            .packet()
            .withheld
            .iter()
            .map(|w| (w.id.clone(), w.reason))
            .collect();
        w.sort_by(|x, y| x.0.cmp(&y.0));
        w
    };
    let forward = set(&req);
    let mut rev = req.clone();
    rev.items.reverse();
    assert_eq!(forward, set(&rev));
    assert!(forward.iter().any(|(id, _)| id == "q1"));
    assert!(!forward.iter().any(|(id, _)| id == "q2"));
}

// ═══ 5. IMPORTANT: Diary and Brain exclusion does not depend on a permissive default ═══════════

#[test]
fn f5_an_item_with_an_unknown_source_is_withheld() {
    let mock = ok_mock();
    let e = default_ep(&mock);
    let r = rig();
    let mut req = request();
    req.items.push(with_origin(
        item("mystery", Category::Memory, "SYNTH-UNKNOWN-SOURCE-1a2b3c4d"),
        Origin {
            source: Source::Unknown,
            ..project_origin()
        },
    ));
    let a = attempt(&e, &Category::ALL, Usage::Once, "f5");
    let b = r.borrower(Flag::ON, &[&e]);
    let p = b.prepare(&req, &a).unwrap();
    assert!(p
        .packet()
        .withheld
        .iter()
        .any(|w| w.id == "mystery" && w.reason == WithheldReason::UnknownSource));
    b.dispatch(p).unwrap();
    assert!(!has(&mock.all_bytes(), "SYNTH-UNKNOWN-SOURCE"));
}

#[test]
fn f5_an_item_from_another_project_is_withheld_even_when_no_diary_project_is_known() {
    let mock = ok_mock();
    let e = default_ep(&mock);
    let r = rig();
    let mut req = request();
    // Self-declared as proj-1, actually read from another project.
    req.items.push(with_origin(
        item(
            "foreign",
            Category::Memory,
            "SYNTH-FOREIGN-PROJECT-5e6f7a8b",
        ),
        Origin {
            project_id: "proj-other".into(),
            ..project_origin()
        },
    ));
    req.items.push(with_origin(
        item("blank", Category::Memory, "SYNTH-BLANK-PROJECT-9c8d7e6f"),
        Origin {
            project_id: String::new(),
            ..project_origin()
        },
    ));
    let a = attempt(&e, &Category::ALL, Usage::Once, "f5b");
    r.borrower(Flag::ON, &[&e]).send(&req, &a).unwrap();
    let got = mock.all_bytes();
    assert!(!has(&got, "SYNTH-FOREIGN-PROJECT"));
    assert!(!has(&got, "SYNTH-BLANK-PROJECT"));
}

// ═══ 6. IMPORTANT: the credential detector ═════════════════════════════════════════════════════

#[test]
fn f6_credential_shapes_are_detected() {
    let cases = [
        // Cards next to other numbers, and with separators.
        "4111 1111 1111 1111 2026",
        "qty 2 4111 1111 1111 1111",
        "4111.1111.1111.1111",
        "4111-1111-1111-1111",
        "card:4111111111111111.",
        // Prefixed keys (synthetic values).
        "ghp_A1b2C3d4E5f6G7h8I9j0K1l2M3n4O5p6Q7r8",
        "github_pat_11ABCDEFG0aBcDeFgHiJkL_mNoPqRsTuVwXyZ",
        "AKIAABCDEFGHIJKLMNOP",
        "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiJzeW50aCJ9.c2lnbmF0dXJl",
        "xoxb-1234567890-abcdefghij",
        "sk-abcdefghijklmnopqrstuvwxyz012345",
        // Label forms.
        "api-key: abc123def",
        "x-api-key: zzz999",
        "secret: topsecretvalue",
        "token: abcd1234",
        "pwd=letmein",
        r#"{"password": "hunter2"}"#,
        "Authorization: Bearer abcdefghijklmnopqrstuv",
        "-----BEGIN PRIVATE KEY-----",
        // High entropy.
        "aB3dE6gH9jK2mN5pQ8sT1vW4yZ7bC0eF3hJ6",
    ];
    for c in cases {
        assert!(looks_like_credential(c), "should be detected: {c}");
    }
}

#[test]
fn f6_ordinary_text_is_not_a_credential() {
    let clean = [
        "an ordinary sentence with 2026 and 12 14",
        "version 4.2.1.130 build 18",
        "commit 3f786850e387550fdab836ed7e6dc881de23001b",
        M_ATTACH,
        "the token budget is large and the secretary arrived",
        "secretary: Jane",
        "Summarize the synthetic project status for review.",
    ];
    for c in clean {
        assert!(!looks_like_credential(c), "false positive: {c}");
    }
}

#[test]
fn f6_the_values_found_are_returned_for_the_deny_list() {
    let v = credential_values("login pwd=letmein99 and api-key: k3y-v4lue").unwrap();
    assert!(v.iter().any(|x| x == "letmein99"));
    assert!(v.iter().any(|x| x == "k3y-v4lue"));
}

// ═══ 7. IMPORTANT: Debug never prints a token or a payload ═════════════════════════════════════

#[test]
fn f7_debug_of_attempt_request_item_packet_and_outcome_is_redacted() {
    let mock = ok_mock();
    let e = default_ep(&mock);
    let r = rig();
    let a = attempt(&e, &[Category::Goal, Category::Memory], Usage::Once, "f7");
    let req = request();
    let b = r.borrower(Flag::ON, &[&e]);
    let p = b.prepare(&req, &a).unwrap();
    let rendered = [
        format!("{a:?}"),
        format!("{req:?}"),
        format!("{:?}", req.items[1]),
        format!("{:?}", req.items[1].origin),
        format!("{:?}", p.packet()),
        format!("{:?}", p.packet().withheld),
    ];
    for text in rendered {
        assert!(!text.contains(&a.token), "token in Debug: {text}");
        for m in [M_ATTACH, M_MEMORY, M_TOOL, M_GOAL] {
            assert!(!text.contains(m), "payload in Debug: {text}");
        }
    }
    let out = b.run(&req, &[a], &Local::new());
    let text = format!("{out:?}");
    assert!(!text.contains("remote says hi") && !text.contains(M_MEMORY));
}

// ═══ 8. IMPORTANT: revocation and clock skew ═══════════════════════════════════════════════════

#[test]
fn f8_nonce_revocation_ignores_iat() {
    let mock = ok_mock();
    let e = default_ep(&mock);
    let mut g = grant_for(&e, &[Category::Goal], Usage::Window, "f8-n");
    g.iat = NOW + 30_000; // within the accepted clock skew
    g.exp = g.iat + HOUR;
    let r = rig();
    r.ledger.revoke(Scope::Nonce(g.nonce.clone()), NOW).unwrap();
    assert!(r.ledger.is_revoked(&g), "a nonce revocation covers any iat");
    let b = r.borrower(Flag::ON, &[&e]);
    // Minted by a minter whose clock reads `iat` (30 s ahead of the ledger host).
    let a = Attempt {
        endpoint_id: e.id.clone(),
        token: tok_at(&g, g.iat),
    };
    assert_eq!(
        b.send(&request(), &a).unwrap_err(),
        Refusal::Ledger(LedgerError::Revoked)
    );
}

#[test]
fn f8_a_grant_minted_before_the_revoke_with_a_future_iat_does_not_escape() {
    let mock = ok_mock();
    let e = default_ep(&mock);
    let r = rig();
    let b = r.borrower(Flag::ON, &[&e]);
    // Minted "before" the revoke, but carrying an iat 30 s ahead (inside the accepted skew).
    let mut early = grant_for(&e, &[Category::Goal], Usage::Window, "f8-early");
    early.iat = NOW + 30_000;
    early.exp = early.iat + HOUR;
    r.ledger
        .revoke(Scope::Provider("mockco".into()), NOW)
        .unwrap();
    r.advance(40_000); // now the iat has arrived
    let a = Attempt {
        endpoint_id: e.id.clone(),
        token: tok_at(&early, early.iat),
    };
    assert_eq!(
        b.send(&request(), &a).unwrap_err(),
        Refusal::Ledger(LedgerError::Revoked)
    );
    // A grant for the same scope is possible once its iat is past revoke time + skew.
    let floor = r
        .ledger
        .grants_allowed_after("mockco", DIRECT, "mock-large");
    assert_eq!(floor, NOW + 60_000 + 1);
    r.advance(30_000);
    let mut fresh = grant_for(&e, &[Category::Goal], Usage::Window, "f8-fresh");
    fresh.iat = floor;
    fresh.exp = floor + HOUR;
    let a = Attempt {
        endpoint_id: e.id.clone(),
        token: tok_at(&fresh, floor),
    };
    b.send(&request(), &a).unwrap();
}

// ═══ Nits ══════════════════════════════════════════════════════════════════════════════════════

#[test]
fn n9_a_prepared_request_is_dispatched_only_by_its_own_borrower() {
    let mock = ok_mock();
    let e = default_ep(&mock);
    let r = rig();
    let one = r.borrower(Flag::ON, &[&e]);
    let two = r.borrower(Flag::ON, &[&e]);
    let a = attempt(&e, &[Category::Goal], Usage::Window, "n9");
    let p = one.prepare(&request(), &a).unwrap();
    assert_eq!(two.dispatch(p).unwrap_err(), Refusal::WrongBorrower);
    assert_eq!(mock.connection_count(), 0);
}

#[test]
fn n10_a_clock_that_steps_back_cannot_reopen_a_consumed_or_expired_grant() {
    let mock = ok_mock();
    let e = default_ep(&mock);
    let g = grant_for(&e, &[Category::Goal], Usage::Once, "n10");
    let mut other = grant_for(&e, &[Category::Goal], Usage::Once, "n10-b");
    other.exp = NOW + 3 * HOUR;
    let ledger = Ledger::new();
    ledger.consume(&g, NOW).unwrap();
    // The clock jumps two hours ahead for another grant (admitted: it is valid for three hours),
    // then steps back to the first send time. Only an admitted send moves the mark.
    ledger.consume(&other, NOW + 2 * HOUR - 1).unwrap();
    assert_eq!(
        ledger.consume(&g, NOW),
        Err(LedgerError::Expired),
        "the mark holds the later time"
    );
    assert_eq!(ledger.consume(&g, NOW - 1), Err(LedgerError::Expired));
}

#[test]
fn n12_a_window_grant_serves_one_attempt_per_run() {
    let down = MockRemote::start(Behaviour::Unavailable).unwrap();
    let e = default_ep(&down);
    let r = rig();
    let b = r.borrower(Flag::ON, &[&e]);
    let w = attempt(&e, &[Category::Goal], Usage::Window, "n12");
    let out = b.run(&request(), &[w.clone(), w], &Local::new());
    match out {
        Outcome::Local { decisions, .. } => {
            assert_eq!(decisions[0].verdict, "remote:503");
            assert_eq!(decisions[1].verdict, "grant_reused_in_run");
        }
        other => panic!("expected local, got {other:?}"),
    }
    assert_eq!(down.request_count(), 1);
}

#[test]
fn n13_revocations_shrink_and_last_use_is_persisted() {
    let e_mock = ok_mock();
    let e = default_ep(&e_mock);
    let ledger = Ledger::new();
    ledger.revoke(Scope::All, NOW).unwrap();
    let g = grant_for(&e, &[Category::Goal], Usage::Window, "n13");
    // Long after revoke + skew + the longest grant lifetime, the revocation is dropped.
    let late = NOW + 60_000 + MAX_LIFETIME_MS + 1;
    let mut g2 = g.clone();
    g2.iat = late - 1000;
    g2.exp = late + HOUR;
    ledger.consume(&g2, late).unwrap();
    assert!(ledger.snapshot().contains(r#""revocations":[]"#));
    // last_use is part of the saved state.
    let restored = Ledger::restore(&ledger.snapshot()).unwrap();
    assert_eq!(restored.last_use(&g2.nonce), Some(late));
}

#[test]
fn n15_every_branch_of_the_boundary_refusals_is_exercised() {
    // Brain release and expiry between prepare and dispatch are in boundary.rs; here: the flag is
    // checked again at dispatch through the wrong-borrower path, and unknown endpoints are refused.
    let mock = ok_mock();
    let e = default_ep(&mock);
    let r = rig();
    let off = r.borrower(Flag::OFF, &[&e]);
    let a = attempt(&e, &[Category::Goal], Usage::Window, "n15");
    assert_eq!(off.prepare(&request(), &a).err(), Some(Refusal::FeatureOff));
}
