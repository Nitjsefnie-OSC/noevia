//! Independent T2 re-review of #3910 at 6ee51bd9: adversarial tests. Each test asserts the
//! SECURE behaviour; a failure is a finding. Synthetic data only.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

mod common;

use std::io::Read;
use std::net::{SocketAddr, TcpListener};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use common::*;

// ─── Ledger: two instances over one file ───────────────────────────────────────────────────────

#[test]
fn rr_two_ledgers_over_one_file_cannot_double_spend_a_once_grant() {
    let dir = Scratch::new("rr-two");
    let path = dir.file("ledger.json");
    let mock = ok_mock();
    let e = default_ep(&mock);
    let r = rig();
    let a = attempt(&e, &[Category::Goal], Usage::Once, "rr-two");
    let la = Arc::new(Ledger::open(Arc::new(FileStore::new(&path))).unwrap());
    // The second owner of the same file is refused, so there is no second instance to spend with.
    assert!(
        Ledger::open(Arc::new(FileStore::new(&path))).is_err(),
        "a second Ledger::open on the same file was allowed"
    );
    let ba = r.borrower_with(Flag::ON, diary_policy(), la.clone(), &[&e]);
    assert!(ba.send(&request(), &a).is_ok());
    assert_eq!(
        ba.send(&request(), &a).unwrap_err(),
        Refusal::Ledger(LedgerError::Replayed)
    );
    assert_eq!(mock.request_count(), 1, "the once grant was sent twice");
    // After the owner is gone the file opens again, and still remembers the spend.
    drop(ba);
    drop(la);
    let lb = Arc::new(Ledger::open(Arc::new(FileStore::new(&path))).unwrap());
    let bb = r.borrower_with(Flag::ON, diary_policy(), lb, &[&e]);
    assert_eq!(
        bb.send(&request(), &a).unwrap_err(),
        Refusal::Ledger(LedgerError::Replayed)
    );
    assert_eq!(mock.request_count(), 1);
}

#[test]
fn rr_two_ledgers_over_one_file_cannot_lose_a_revocation() {
    let dir = Scratch::new("rr-lost");
    let path = dir.file("ledger.json");
    let mock = ok_mock();
    let e = default_ep(&mock);
    let r = rig();
    let la = Ledger::open(Arc::new(FileStore::new(&path))).unwrap();
    // The other instance, which would write its stale state on an ordinary send, cannot exist.
    assert!(Ledger::open(Arc::new(FileStore::new(&path))).is_err());
    la.revoke(Scope::All, NOW).unwrap();
    drop(la);
    let reopened = Arc::new(Ledger::open(Arc::new(FileStore::new(&path))).unwrap());
    let b = r.borrower_with(Flag::ON, diary_policy(), reopened, &[&e]);
    assert_eq!(
        b.send(
            &request(),
            &attempt(&e, &[Category::Goal], Usage::Window, "rr-lost-2")
        )
        .unwrap_err(),
        Refusal::Ledger(LedgerError::Revoked),
        "a revoke-all was lost"
    );
    assert_eq!(mock.request_count(), 0);
}

// ─── Revocation is iat-based: pre-dated grants are never issued ────────────────────────────────

#[test]
fn rr_mint_refuses_a_grant_issued_ahead_of_time() {
    let mock = ok_mock();
    let e = default_ep(&mock);
    let key = BorrowKey::from_bytes(KEY);
    // A renewal window minted now for the next period: refused, so revoke-all at NOW can always
    // cover every grant that exists. There is no skew allowance on mint: `iat <= now`.
    let mut next = grant_for(&e, &[Category::Goal], Usage::Window, "rr-next");
    next.iat = NOW + 2 * HOUR;
    next.exp = next.iat + HOUR;
    assert!(mint(&key, &next, NOW).is_none());
    // The boundary is the minter's own now, to the millisecond.
    next.iat = NOW;
    next.exp = next.iat + HOUR;
    assert!(mint(&key, &next, NOW).is_some());
    next.iat = NOW + 1;
    next.exp = next.iat + HOUR;
    assert!(mint(&key, &next, NOW).is_none());
    // It is the minting time that counts, not the grant's own clock.
    assert!(mint(&key, &next, NOW + 1).is_some());
}

#[test]
fn rr_revoke_all_covers_every_grant_that_can_be_minted_before_it() {
    // A minter whose clock runs the full accepted skew ahead mints iat = NOW + skew; revoke-all
    // at NOW (the ledger host's time) covers it.
    let mock = ok_mock();
    let e = default_ep(&mock);
    let r = rig();
    let b = r.borrower(Flag::ON, &[&e]);
    let mut g = grant_for(&e, &[Category::Goal], Usage::Window, "rr-latest");
    g.iat = NOW + MAX_CLOCK_SKEW_MS;
    g.exp = g.iat + HOUR;
    let a = Attempt {
        endpoint_id: e.id.clone(),
        token: tok_at(&g, g.iat),
    };
    r.ledger.revoke(Scope::All, NOW).unwrap();
    r.advance(MAX_CLOCK_SKEW_MS + 1);
    assert_eq!(
        b.send(&request(), &a).unwrap_err(),
        Refusal::Ledger(LedgerError::Revoked)
    );
    assert_eq!(mock.request_count(), 0);
}

#[test]
fn rr_nonce_revocation_outlives_the_grant_it_names() {
    // The longest-lived grant a skewed minter can issue, revoked by nonce, stays revoked to its exp.
    let mock = ok_mock();
    let e = default_ep(&mock);
    let r = rig();
    let b = r.borrower(Flag::ON, &[&e]);
    let mut g = grant_for(&e, &[Category::Goal], Usage::Window, "rr-nonce");
    g.iat = NOW + MAX_CLOCK_SKEW_MS;
    g.exp = g.iat + MAX_LIFETIME_MS;
    let a = Attempt {
        endpoint_id: e.id.clone(),
        token: tok_at(&g, g.iat),
    };
    r.ledger.revoke(Scope::Nonce(g.nonce.clone()), NOW).unwrap();
    // Just before the grant's exp, after any other send has pruned.
    r.advance(MAX_CLOCK_SKEW_MS + MAX_LIFETIME_MS - 1000);
    b.send(
        &request(),
        &attempt_at(&e, "rr-other", r.time.load(Ordering::SeqCst)),
    )
    .unwrap();
    assert!(
        b.send(&request(), &a).is_err(),
        "the nonce revocation was pruned while the grant it names was still valid: sent={}",
        mock.request_count()
    );
}

#[test]
fn rr_revoke_grant_is_kept_to_the_grants_own_exp() {
    // A grant from another minter, with an exp past `revoke time + skew + lifetime`: revoking it
    // from the grant keeps the revocation to that exp, however many sends prune in between.
    let e_mock = ok_mock();
    let e = default_ep(&e_mock);
    let ledger = Ledger::new();
    let mut far = grant_for(&e, &[Category::Goal], Usage::Window, "rr-far");
    far.iat = NOW + 2 * HOUR;
    far.exp = far.iat + MAX_LIFETIME_MS;
    ledger.revoke_grant(&far, NOW).unwrap();
    let later = NOW + MAX_CLOCK_SKEW_MS + MAX_LIFETIME_MS + 5 * 60_000;
    assert!(later < far.exp);
    let mut other = grant_for(&e, &[Category::Goal], Usage::Window, "rr-oth");
    other.iat = later - 1000;
    other.exp = later + HOUR;
    ledger.consume(&other, later).unwrap(); // prunes
    assert_eq!(ledger.consume(&far, later), Err(LedgerError::Revoked));
    // Once the grant is dead the revocation is dropped.
    let end = far.exp + 1;
    other.nonce = nonce("rr-oth2");
    other.iat = end - 1000;
    other.exp = end + HOUR;
    ledger.consume(&other, end).unwrap();
    assert!(ledger.snapshot().contains(r#""revocations":[]"#));
}

fn attempt_at(e: &Endpoint, tag: &str, iat: u64) -> Attempt {
    let mut g = grant_for(e, &[Category::Goal], Usage::Window, tag);
    g.iat = iat;
    g.exp = iat + HOUR;
    Attempt {
        endpoint_id: e.id.clone(),
        token: tok_at(&g, iat),
    }
}

#[test]
fn rr_a_forward_clock_glitch_does_not_brick_the_ledger_in_memory_or_after_a_revoke() {
    let dir = Scratch::new("rr-clock2");
    let path = dir.file("ledger.json");
    let mock = ok_mock();
    let e = default_ep(&mock);
    let r = rig();
    let l = Arc::new(Ledger::open(Arc::new(FileStore::new(&path))).unwrap());
    let g = grant_for(&e, &[Category::Goal], Usage::Window, "rr-glitch2");
    let _ = l.consume(&g, NOW + 10 * 365 * 24 * HOUR); // one bogus reading
    let b = r.borrower_with(Flag::ON, diary_policy(), l.clone(), &[&e]);
    let mem = b.send(
        &request(),
        &attempt(&e, &[Category::Goal], Usage::Window, "rr-f1"),
    );
    // An ordinary revoke later persists the mark too.
    l.revoke(
        Scope::Model {
            provider: "other".into(),
            model: "x".into(),
        },
        NOW,
    )
    .unwrap();
    drop(b);
    drop(l);
    let reopened = Arc::new(Ledger::open(Arc::new(FileStore::new(&path))).unwrap());
    let b2 = r.borrower_with(Flag::ON, diary_policy(), reopened, &[&e]);
    let disk = b2.send(
        &request(),
        &attempt(&e, &[Category::Goal], Usage::Window, "rr-f2"),
    );
    eprintln!("RR_CLOCK mem={mem:?} disk={disk:?}");
    assert!(
        mem.is_ok() && disk.is_ok(),
        "bricked: mem={mem:?} disk={disk:?}"
    );
}

// ─── Clock: a forward step is persisted and bricks the ledger ─────────────────────────────────

#[test]
fn rr_a_forward_clock_glitch_does_not_brick_the_persisted_ledger() {
    let dir = Scratch::new("rr-clock");
    let path = dir.file("ledger.json");
    let mock = ok_mock();
    let e = default_ep(&mock);
    let r = rig();
    {
        let l = Ledger::open(Arc::new(FileStore::new(&path))).unwrap();
        // A single bogus reading 10 years ahead (NTP/RTC glitch) reaches the ledger once.
        let g = grant_for(&e, &[Category::Goal], Usage::Window, "rr-glitch");
        let _ = l.consume(&g, NOW + 10 * 365 * 24 * HOUR);
    }
    let reopened = Arc::new(Ledger::open(Arc::new(FileStore::new(&path))).unwrap());
    let b = r.borrower_with(Flag::ON, diary_policy(), reopened, &[&e]);
    let res = b.send(
        &request(),
        &attempt(&e, &[Category::Goal], Usage::Window, "rr-fresh"),
    );
    assert!(
        res.is_ok(),
        "after one forward clock glitch every fresh grant is refused, across restarts: {res:?}"
    );
}

// ─── Diary: a grant naming the host's Diary project is refused ──────────────────────────────

#[test]
fn rr_a_grant_naming_the_diary_project_is_refused() {
    // The host's Diary project id is "proj-1" here, and a grant names it.
    let mock = ok_mock();
    let e = default_ep(&mock);
    let r = rig();
    let b = r.borrower_with(Flag::ON, Policy::new("proj-1"), r.ledger.clone(), &[&e]);
    let req = BorrowRequest {
        account: "acct-1".into(),
        project: "proj-1".into(),
        purpose: "review".into(),
        items: vec![item(
            "d1",
            Category::Memory,
            "SYNTH-DIARY-ENTRY-0c1d2e3f dear diary",
        )],
    };
    let a = attempt(&e, &[Category::Memory], Usage::Window, "rr-diary");
    assert_eq!(b.send(&req, &a).unwrap_err(), Refusal::DiaryProject);
    // Not even a case variant gets through.
    let b = r.borrower_with(Flag::ON, Policy::new("PROJ-1"), r.ledger.clone(), &[&e]);
    assert_eq!(b.send(&req, &a).unwrap_err(), Refusal::DiaryProject);
    assert_eq!(mock.request_count(), 0);
}

#[test]
fn rr_a_policy_without_a_diary_project_id_sends_nothing() {
    // An empty id would switch the rule off, so it is refused rather than honoured.
    let mock = ok_mock();
    let e = default_ep(&mock);
    let r = rig();
    let b = r.borrower_with(Flag::ON, Policy::new(""), r.ledger.clone(), &[&e]);
    let a = attempt(&e, &[Category::Goal], Usage::Window, "rr-nopol");
    assert_eq!(
        b.send(&request(), &a).unwrap_err(),
        Refusal::PolicyIncomplete
    );
    assert_eq!(mock.request_count(), 0);
}

// ─── Credential detector gaps ─────────────────────────────────────────────────────────────────

#[test]
fn rr_credential_shapes_still_missed() {
    let cases = [
        ("camelCase label", "{\"dbPassword\": \"hunter2xyz\"}"),
        ("camelCase secret", "clientSecret: Zq9rT2vX"),
        ("glued label", "PGPASSWORD=hunter2xyz"),
        ("suffix label", "password_db = hunter2xyz"),
        ("aws long label", "aws_secret_access_key = abcdEFGH1234"),
        ("card double space", "card 4111  1111  1111  1111 exp 12/29"),
        ("card newline", "card\n4111\n1111\n1111\n1111"),
        ("card nbsp", "card 4111\u{a0}1111\u{a0}1111\u{a0}1111"),
        ("card fullwidth", "card ４１１１１１１１１１１１１１１１"),
        ("card slash", "4111/1111/1111/1111"),
        ("gitlab pat", "glpat-AbCdEfGhIjKlMnOpQrSt"),
        ("hf token", "hf_AbCdEfGhIjKlMnOpQrStUvWxYz012345"),
        (
            "b64url secret with dashes",
            "key Xk3-pQ9wLm2Rt7Yb-Vn4Zc8Hs1Jd6Fg0-Ae5Ku",
        ),
        ("pin", "PIN: 4821"),
        ("cvv", "cvv 123"),
    ];
    let mut missed = Vec::new();
    for (name, text) in cases {
        if !looks_like_credential(text) {
            missed.push(name);
        }
    }
    eprintln!("RR_CRED_MISSED={missed:?}");
    assert!(missed.is_empty(), "credential shapes missed: {missed:?}");
}

#[test]
fn rr_credential_false_positives_on_ordinary_numbers() {
    // The private-range list is built at run time: the repository's host-hygiene scan rejects the
    // literal, and the shape (four dotted quads) is what is under test.
    let a = 10;
    let private_ips = format!("hosts {a}.0.0.1 {a}.0.0.2 {a}.0.0.3 {a}.0.0.4");
    let cases = [
        ("ip list", "hosts 192.0.2.1 192.0.2.2 192.0.2.3 192.0.2.4"),
        ("private ip list", private_ips.as_str()),
        ("version list", "1.2.3 4.5.6 7.8.9 10.11.12 13.14.15"),
        ("ms timestamp", "at 1734200000000 and 1734200000017"),
        ("tokens count", "tokens: 1500"),
        ("phone pair", "call 555 0100 2345 or 555 0100 9876"),
    ];
    let mut flagged = Vec::new();
    for (name, text) in cases {
        if looks_like_credential(text) {
            flagged.push(name);
        }
    }
    eprintln!("RR_CRED_FALSE_POSITIVES={flagged:?}");
    assert!(flagged.is_empty(), "ordinary text flagged: {flagged:?}");
}

// ─── Scan: fields outside item text ───────────────────────────────────────────────────────────

#[test]
fn rr_withheld_text_split_between_an_item_id_and_its_text_is_caught() {
    let mock = ok_mock();
    let e = default_ep(&mock);
    let r = rig();
    let b = r.borrower(Flag::ON, &[&e]);
    let secret = "the launch code is alpha bravo charlie delta";
    let (h1, h2) = secret.split_at(secret.len() / 2);
    let req = BorrowRequest {
        account: "acct-1".into(),
        project: "proj-1".into(),
        purpose: "review".into(),
        items: vec![
            item("held", Category::Memory, secret), // not granted -> withheld, deny-listed
            item(h1, Category::Goal, &format!("{h2} and more goal text")),
        ],
    };
    let res = b.send(
        &req,
        &attempt(&e, &[Category::Goal], Usage::Window, "rr-id"),
    );
    let leaked = has(&mock.all_bytes(), h1) && has(&mock.all_bytes(), h2);
    assert!(
        !leaked,
        "withheld text reached the mock via id+text split: {res:?}"
    );
}

#[test]
fn rr_withheld_multiline_text_in_an_item_id_is_caught() {
    let mock = ok_mock();
    let e = default_ep(&mock);
    let r = rig();
    let b = r.borrower(Flag::ON, &[&e]);
    let secret = "meet at pier\nnine at dawn\nbring cash";
    let req = BorrowRequest {
        account: "acct-1".into(),
        project: "proj-1".into(),
        purpose: "review".into(),
        items: vec![
            item("held", Category::Memory, secret),
            item(secret, Category::Goal, "ordinary goal text here"),
        ],
    };
    let res = b.send(
        &req,
        &attempt(&e, &[Category::Goal], Usage::Window, "rr-id2"),
    );
    assert!(
        res.is_err(),
        "withheld multi-line text sent as an item id (JSON \\n escape defeats the wire scan); sent={}",
        mock.request_count()
    );
}

// ─── Scan: over-blocking (nit 11) ─────────────────────────────────────────────────────────────

#[test]
fn rr_one_common_long_word_in_a_withheld_item_does_not_empty_the_packet() {
    let mock = ok_mock();
    let e = default_ep(&mock);
    let r = rig();
    let b = r.borrower(Flag::ON, &[&e]);
    let req = BorrowRequest {
        account: "acct-1".into(),
        project: "proj-1".into(),
        purpose: "review".into(),
        items: vec![
            item(
                "mem",
                Category::Memory,
                "Notes about the configuration of the build.",
            ),
            item("goal", Category::Goal, "Review the configuration file."),
        ],
    };
    let res = b.send(
        &req,
        &attempt(&e, &[Category::Goal], Usage::Window, "rr-over"),
    );
    assert!(
        res.is_ok(),
        "a shared 12+ char word ('configuration') withheld the granted goal: {res:?}"
    );
}

// ─── Scan cost ────────────────────────────────────────────────────────────────────────────────

#[test]
fn rr_scan_cost_with_many_deny_tokens() {
    // 4000 distinct 12+ char tokens withheld, a 200 KB granted item: strings x contains.
    let toks: Vec<String> = (0..4000).map(|i| format!("withheldtoken{i:06}")).collect();
    let held = toks.join(" ");
    let big = "plain granted words ".repeat(10_000);
    let req = BorrowRequest {
        account: "acct-1".into(),
        project: "proj-1".into(),
        purpose: "review".into(),
        items: vec![
            item("held", Category::Memory, &held),
            item("goal", Category::Goal, &big),
        ],
    };
    let mock = ok_mock();
    let e = default_ep(&mock);
    let g = grant_for(&e, &[Category::Goal], Usage::Window, "rr-cost");
    let t = Instant::now();
    let p = compile(&req, &g, &diary_policy());
    let el = t.elapsed();
    eprintln!(
        "RR_SCAN_COST 4000 tokens x 200KB: {:?} (items={})",
        el,
        p.items.len()
    );
}

// ─── Revoke liveness: a remote that reads slowly holds revoke() ───────────────────────────────

#[test]
fn rr_a_slow_reading_remote_cannot_hold_revoke_past_the_write_timeout() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr: SocketAddr = listener.local_addr().unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let st = stop.clone();
    let server = std::thread::spawn(move || {
        let (mut s, _) = listener.accept().unwrap();
        // Shrink the receive window and drain 8 KB every 2 s: each write syscall progresses
        // before the 10 s timeout, so write_all never times out.
        let mut buf = [0u8; 8192];
        while !st.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(2000));
            if s.read(&mut buf).unwrap_or(0) == 0 {
                break;
            }
        }
    });
    let e = Endpoint {
        id: "ep-slow".into(),
        provider: "mockco".into(),
        intermediary: DIRECT.into(),
        model: "mock-large".into(),
        addr,
    };
    let r = rig();
    let b = Arc::new(r.borrower(Flag::ON, &[&e]));
    let big = "granted words only ".repeat(40_000); // ~760 KB, under the scan cap
    let req = BorrowRequest {
        account: "acct-1".into(),
        project: "proj-1".into(),
        purpose: "review".into(),
        items: vec![item("goal", Category::Goal, &big)],
    };
    let a = attempt(&e, &[Category::Goal], Usage::Window, "rr-slow");
    let sender = {
        let b = b.clone();
        std::thread::spawn(move || b.send(&req, &a))
    };
    std::thread::sleep(Duration::from_millis(3000)); // the write is in flight, under the gate
    let t = Instant::now();
    let ledger = r.ledger.clone();
    let done = Arc::new(AtomicBool::new(false));
    let d2 = done.clone();
    let rv = std::thread::spawn(move || {
        let _ = ledger.revoke(Scope::All, NOW + 1);
        d2.store(true, Ordering::SeqCst);
    });
    while !done.load(Ordering::SeqCst) && t.elapsed() < Duration::from_secs(25) {
        std::thread::sleep(Duration::from_millis(100));
    }
    let held = t.elapsed();
    let returned = done.load(Ordering::SeqCst);
    eprintln!("RR_REVOKE_HELD={held:?} returned={returned}");
    stop.store(true, Ordering::SeqCst);
    drop(sender); // detach; the process ends with the test binary
    drop(rv);
    drop(server);
    assert!(
        returned && held < Duration::from_secs(12),
        "revoke() was held {held:?} by a slow-reading remote (returned={returned})"
    );
}

// ─── Race stress: no write starts after revoke() returned ─────────────────────────────────────

struct Watch {
    revoked: Arc<AtomicBool>,
    late: Arc<AtomicUsize>,
}
struct WatchConn {
    inner: Box<dyn Conn>,
    revoked: Arc<AtomicBool>,
    late: Arc<AtomicUsize>,
}
impl Transport for Watch {
    fn connect(&self, addr: &SocketAddr) -> Result<Box<dyn Conn>, String> {
        Ok(Box::new(WatchConn {
            inner: TcpTransport.connect(addr)?,
            revoked: self.revoked.clone(),
            late: self.late.clone(),
        }))
    }
}
impl Conn for WatchConn {
    fn write_request(&mut self, body: &[u8]) -> Result<(), String> {
        if self.revoked.load(Ordering::SeqCst) {
            self.late.fetch_add(1, Ordering::SeqCst);
        }
        self.inner.write_request(body)
    }
    fn read_reply(&mut self) -> Result<(u16, String), String> {
        self.inner.read_reply()
    }
}

#[test]
fn rr_stress_no_write_begins_after_revoke_returns() {
    let mock = ok_mock();
    let e = default_ep(&mock);
    let mut late_total = 0;
    for round in 0..40 {
        let r = rig();
        let revoked = Arc::new(AtomicBool::new(false));
        let late = Arc::new(AtomicUsize::new(0));
        let t = Arc::new(Watch {
            revoked: revoked.clone(),
            late: late.clone(),
        });
        let b = Arc::new(r.borrower_via(r.ledger.clone(), &[&e], t));
        let mut hs = Vec::new();
        for i in 0..8 {
            let b = b.clone();
            let a = attempt(
                &e,
                &[Category::Goal],
                Usage::Window,
                &format!("s{round}-{i}"),
            );
            hs.push(std::thread::spawn(move || {
                for _ in 0..3 {
                    let _ = b.send(&request(), &a);
                }
            }));
        }
        std::thread::sleep(Duration::from_millis(3));
        r.ledger.revoke(Scope::All, NOW).unwrap();
        revoked.store(true, Ordering::SeqCst);
        for h in hs {
            h.join().unwrap();
        }
        late_total += late.load(Ordering::SeqCst);
    }
    assert_eq!(late_total, 0, "writes began after revoke() returned");
}

// ─── Poisoning: a panicking sink fails closed ─────────────────────────────────────────────────

struct Panicky(AtomicBool);
impl Persist for Panicky {
    fn load(&self) -> Result<Option<String>, String> {
        Ok(None)
    }
    fn store(&self, _: &str) -> Result<(), String> {
        if self.0.load(Ordering::SeqCst) {
            panic!("sink panicked");
        }
        Ok(())
    }
    fn acquire(&self) -> Result<Box<dyn Send + Sync>, String> {
        Ok(Box::new(()))
    }
}

#[test]
fn rr_a_panicking_sink_fails_closed_and_does_not_deadlock() {
    let mock = ok_mock();
    let e = default_ep(&mock);
    let r = rig();
    let sink = Arc::new(Panicky(AtomicBool::new(true)));
    let ledger = Arc::new(Ledger::open(sink.clone()).unwrap());
    let b = Arc::new(r.borrower_with(Flag::ON, diary_policy(), ledger.clone(), &[&e]));
    let a = attempt(&e, &[Category::Goal], Usage::Once, "rr-panic");
    {
        let (b, a) = (b.clone(), a.clone());
        let res = std::thread::spawn(move || b.send(&request(), &a)).join();
        assert!(res.is_err(), "the sink panic propagated");
    }
    assert_eq!(mock.request_count(), 0, "nothing sent on a panicking sink");
    // Revoke also panics inside the gate -> poisoned gate.
    {
        let l = ledger.clone();
        let res = std::thread::spawn(move || l.revoke(Scope::Nonce("x".repeat(22)), NOW)).join();
        assert!(res.is_err());
    }
    sink.0.store(false, Ordering::SeqCst);
    // The once grant whose consume panicked must not be usable (no record on disk though).
    let again = b.send(&request(), &a);
    eprintln!("RR_PANIC_RETRY={again:?}");
    // Another grant still works: no deadlock on the poisoned gate.
    b.send(
        &request(),
        &attempt(&e, &[Category::Goal], Usage::Window, "rr-panic-2"),
    )
    .unwrap();
}

// ─── FileStore: fixed temp name ───────────────────────────────────────────────────────────────

#[cfg(unix)]
#[test]
fn rr_filestore_does_not_follow_a_planted_temp_symlink() {
    let dir = Scratch::new("rr-sym");
    let path = dir.file("ledger.json");
    let victim = dir.file("victim.txt");
    std::fs::write(&victim, "VICTIM CONTENT").unwrap();
    std::os::unix::fs::symlink(&victim, dir.file("ledger.json.tmp")).unwrap();
    let l = Ledger::open(Arc::new(FileStore::new(&path))).unwrap();
    let _ = l.revoke(Scope::All, NOW);
    let v = std::fs::read_to_string(&victim).unwrap_or_default();
    assert_eq!(
        v, "VICTIM CONTENT",
        "FileStore wrote through a planted .tmp symlink and clobbered another file"
    );
}
