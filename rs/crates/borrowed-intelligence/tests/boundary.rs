//! 1F acceptance, on the loopback mock endpoint (BORROWED-INTELLIGENCE.md "Current boundaries and
//! proof"): allow one approved scope, deny another account/model/intermediary, race two one-use
//! requests, expire mid-run, revoke across restart, block unauthorized fallback, and show that no
//! excluded data reaches the request. Synthetic data only.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::net::SocketAddr;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;

use borrowed_intelligence::mock::{Behaviour, MockRemote};
use borrowed_intelligence::*;

const KEY: [u8; 32] = [9u8; 32];
const NOW: u64 = 1_800_000_000_000;
const HOUR: u64 = 3_600_000;

const M_ATTACH: &str = "SYNTH-MARKER-ATTACHMENT-7f3a91c2";
const M_MEMORY: &str = "SYNTH-MARKER-MEMORY-b81e44d0";
const M_TOOL: &str = "SYNTH-MARKER-TOOLOUTPUT-5c09aa17";
const M_GOAL: &str = "Summarize the synthetic project status for review.";

type ClockFn = Arc<dyn Fn() -> u64 + Send + Sync>;

struct Rig {
    time: Arc<AtomicU64>,
    ledger: Arc<Ledger>,
}

fn rig() -> Rig {
    Rig {
        time: Arc::new(AtomicU64::new(NOW)),
        ledger: Arc::new(Ledger::new()),
    }
}

impl Rig {
    fn clock(&self) -> ClockFn {
        let t = self.time.clone();
        Arc::new(move || t.load(Ordering::SeqCst))
    }
    fn borrower(&self, flag: Flag) -> Borrower {
        self.borrower_with(flag, Policy::default(), self.ledger.clone())
    }
    fn borrower_with(&self, flag: Flag, policy: Policy, ledger: Arc<Ledger>) -> Borrower {
        Borrower::new(
            flag,
            BorrowKey::from_bytes(KEY),
            ledger,
            policy,
            self.clock(),
        )
    }
    fn advance(&self, ms: u64) {
        self.time.fetch_add(ms, Ordering::SeqCst);
    }
}

fn endpoint(m: &MockRemote, provider: &str, model: &str) -> Endpoint {
    Endpoint {
        provider: provider.into(),
        intermediary: DIRECT.into(),
        model: model.into(),
        addr: m.addr(),
    }
}

fn nonce(tag: &str) -> String {
    format!("{tag:x<22}")
}

fn grant_for(e: &Endpoint, cats: &[Category], usage: Usage, tag: &str) -> BorrowGrant {
    let mut categories = cats.to_vec();
    categories.sort();
    categories.dedup();
    BorrowGrant {
        account: "acct-1".into(),
        provider: e.provider.clone(),
        intermediary: e.intermediary.clone(),
        model: e.model.clone(),
        purpose: "review".into(),
        project: "proj-1".into(),
        categories,
        usage,
        iat: NOW,
        exp: NOW + HOUR,
        nonce: nonce(tag),
    }
}

fn tok(g: &BorrowGrant) -> String {
    mint(&BorrowKey::from_bytes(KEY), g).unwrap()
}

fn attempt(e: &Endpoint, cats: &[Category], usage: Usage, tag: &str) -> Attempt {
    Attempt {
        endpoint: e.clone(),
        token: tok(&grant_for(e, cats, usage, tag)),
    }
}

fn item(id: &str, cat: Category, text: &str) -> ContextItem {
    ContextItem {
        id: id.into(),
        category: cat,
        project: "proj-1".into(),
        text: text.into(),
        origin: Origin::default(),
    }
}

/// The request with the three marker items planted: an attachment, a memory note, a tool output.
fn request() -> BorrowRequest {
    BorrowRequest {
        account: "acct-1".into(),
        project: "proj-1".into(),
        purpose: "review".into(),
        items: vec![
            item("goal", Category::Goal, M_GOAL),
            item(
                "att-1",
                Category::Attachment,
                &format!("Attachment text. {M_ATTACH} end."),
            ),
            item(
                "mem-1",
                Category::Memory,
                &format!("Project note. {M_MEMORY} end."),
            ),
            item(
                "tool-1",
                Category::ToolOutput,
                &format!("Tool said: {M_TOOL}."),
            ),
        ],
    }
}

struct Local(AtomicUsize);
impl Local {
    fn new() -> Self {
        Self(AtomicUsize::new(0))
    }
    fn calls(&self) -> usize {
        self.0.load(Ordering::SeqCst)
    }
}
impl LocalPath for Local {
    fn continue_locally(&self, req: &BorrowRequest) -> String {
        self.0.fetch_add(1, Ordering::SeqCst);
        format!("local answer from {} items", req.items.len())
    }
}

fn ok_mock() -> MockRemote {
    MockRemote::start(Behaviour::Reply {
        text: "remote says hi".into(),
        tool_calls: vec![],
    })
    .unwrap()
}

fn has(bytes: &[u8], s: &str) -> bool {
    bytes.windows(s.len()).any(|w| w == s.as_bytes())
}

// ── 1. feature flag ─────────────────────────────────────────────────────────

#[test]
fn flag_defaults_off_and_off_sends_nothing() {
    assert_eq!(Flag::default(), Flag::OFF);
    assert!(!Flag::default().is_on());
    let mock = ok_mock();
    let r = rig();
    let e = endpoint(&mock, "mockco", "mock-large");
    let a = attempt(
        &e,
        &[Category::Goal, Category::Memory],
        Usage::Window,
        "off",
    );
    let local = Local::new();
    let out = r.borrower(Flag::default()).run(&request(), &[a], &local);
    match out {
        Outcome::Local { reason, .. } => assert_eq!(reason, "feature_off"),
        other => panic!("expected local, got {other:?}"),
    }
    assert_eq!(
        mock.request_count(),
        0,
        "flag off must not open a connection"
    );
    assert_eq!(local.calls(), 1);
}

// ── 2. an approved scope sends only that scope ──────────────────────────────

#[test]
fn approved_scope_sends_only_granted_categories() {
    let mock = ok_mock();
    let r = rig();
    let e = endpoint(&mock, "mockco", "mock-large");
    let a = attempt(
        &e,
        &[Category::Goal, Category::Memory],
        Usage::Once,
        "scope",
    );
    let reply = r.borrower(Flag::ON).send(&request(), &a).unwrap();
    assert_eq!(reply.text, "remote says hi");
    let got = mock.all_bytes();
    assert!(has(&got, M_GOAL), "the granted goal is sent");
    assert!(has(&got, M_MEMORY), "the granted memory note is sent");
    assert!(!has(&got, M_ATTACH), "attachment was not granted");
    assert!(!has(&got, M_TOOL), "tool output was not granted");
}

/// Acceptance 4: for each category, deny exactly it; its synthetic marker never appears in the
/// bytes the mock received, and the other granted markers do.
#[test]
fn denied_category_marker_never_reaches_the_mock() {
    for (denied, marker) in [
        (Category::Attachment, M_ATTACH),
        (Category::Memory, M_MEMORY),
        (Category::ToolOutput, M_TOOL),
    ] {
        let mock = ok_mock();
        let r = rig();
        let e = endpoint(&mock, "mockco", "mock-large");
        let granted: Vec<Category> = Category::ALL
            .iter()
            .copied()
            .filter(|c| *c != denied)
            .collect();
        let a = attempt(&e, &granted, Usage::Once, "den");
        r.borrower(Flag::ON).send(&request(), &a).unwrap();
        let got = mock.all_bytes();
        assert!(!has(&got, marker), "{denied:?} marker reached the mock");
        for other in [M_ATTACH, M_MEMORY, M_TOOL]
            .into_iter()
            .filter(|m| *m != marker)
        {
            assert!(has(&got, other), "granted marker {other} should be sent");
        }
    }
}

#[test]
fn denied_marker_quoted_inside_an_allowed_item_is_withheld_too() {
    let mock = ok_mock();
    let r = rig();
    let e = endpoint(&mock, "mockco", "mock-large");
    let mut req = request();
    // Evidence (granted) quotes the attachment (not granted).
    req.items.push(item(
        "ev-1",
        Category::Evidence,
        &format!("Evidence quoting the attachment: {M_ATTACH}"),
    ));
    let a = attempt(
        &e,
        &[Category::Goal, Category::Evidence, Category::Memory],
        Usage::Once,
        "quote",
    );
    let b = r.borrower(Flag::ON);
    let prepared = b.prepare(&req, &a).unwrap();
    assert!(prepared
        .packet()
        .withheld
        .iter()
        .any(|w| w.id == "ev-1" && w.reason == WithheldReason::Quotes));
    b.dispatch(prepared).unwrap();
    assert!(!has(&mock.all_bytes(), M_ATTACH));
}

#[test]
fn nothing_but_the_packet_goes_out() {
    let mock = ok_mock();
    let r = rig();
    let e = endpoint(&mock, "mockco", "mock-large");
    let a = attempt(&e, &[Category::Goal], Usage::Once, "wire");
    r.borrower(Flag::ON).send(&request(), &a).unwrap();
    let got = mock.all_bytes();
    assert!(!has(&got, &a.token), "the grant token never leaves");
    assert!(!has(&got, "acct-1"), "the account id never leaves");
    assert!(!has(&got, "proj-1"), "the project id never leaves");
    assert!(!has(&got, "Authorization"), "no credentials of any kind");
}

#[test]
fn empty_packet_is_not_sent() {
    let mock = ok_mock();
    let r = rig();
    let e = endpoint(&mock, "mockco", "mock-large");
    let a = attempt(&e, &[Category::Constraints], Usage::Once, "empty");
    let err = r.borrower(Flag::ON).send(&request(), &a).unwrap_err();
    assert_eq!(err, Refusal::EmptyPacket);
    assert_eq!(mock.request_count(), 0);
}

// ── 3. existing restrictions stay binding ───────────────────────────────────

#[test]
fn diary_data_is_never_eligible_whatever_the_grant() {
    let mock = ok_mock();
    let r = rig();
    let e = endpoint(&mock, "mockco", "mock-large");
    let mut req = request();
    let diary = |id: &str, cat, text: &str, origin: Origin| ContextItem {
        origin,
        ..item(id, cat, text)
    };
    req.items.push(diary(
        "d-space",
        Category::Memory,
        "SYNTH-DIARY-SPACE-aa11bb22",
        Origin {
            space_id: "diary-main".into(),
            ..Origin::default()
        },
    ));
    req.items.push(diary(
        "d-upper",
        Category::Attachment,
        "SYNTH-DIARY-UPPER-cc33dd44",
        Origin {
            space_id: "Diary-Main".into(),
            ..Origin::default()
        },
    ));
    req.items.push(diary(
        "d-project",
        Category::Evidence,
        "SYNTH-DIARY-PROJECT-ee55ff66",
        Origin {
            project_id: "diary-proj-9".into(),
            ..Origin::default()
        },
    ));
    req.items.push(diary(
        "d-tool",
        Category::ToolOutput,
        "SYNTH-DIARY-TOOL-0a1b2c3d",
        Origin {
            toolbox: Some("Diary".into()),
            ..Origin::default()
        },
    ));
    // Every category is granted, so only the Diary rule can keep these out.
    let a = attempt(&e, &Category::ALL, Usage::Once, "diary");
    let policy = Policy {
        diary_project_id: Some("diary-proj-9".into()),
        ..Policy::default()
    };
    let b = r.borrower_with(Flag::ON, policy, r.ledger.clone());
    let prepared = b.prepare(&req, &a).unwrap();
    for id in ["d-space", "d-upper", "d-project", "d-tool"] {
        assert!(
            prepared
                .packet()
                .withheld
                .iter()
                .any(|w| w.id == id && w.reason == WithheldReason::Diary),
            "{id} must be withheld as Diary"
        );
    }
    b.dispatch(prepared).unwrap();
    let got = mock.all_bytes();
    assert!(
        !has(&got, "SYNTH-DIARY"),
        "no Diary marker reached the mock"
    );
    // A grant cannot even name the Diary: the category list is closed.
    assert!(Category::parse("diary").is_none());
    assert!(Category::ALL.iter().all(|c| !c.as_str().contains("diary")));
}

#[test]
fn brain_data_is_held_by_default() {
    let mock = ok_mock();
    let r = rig();
    let e = endpoint(&mock, "mockco", "mock-large");
    let mut req = request();
    req.items.push(ContextItem {
        origin: Origin {
            brain: true,
            ..Origin::default()
        },
        ..item("brain-1", Category::Memory, "SYNTH-BRAIN-NOTE-91d2e3f4")
    });
    let a = attempt(&e, &Category::ALL, Usage::Window, "brain");
    r.borrower(Flag::ON).send(&req, &a).unwrap();
    assert!(!has(&mock.all_bytes(), "SYNTH-BRAIN-NOTE"));
    assert!(
        has(&mock.all_bytes(), M_MEMORY),
        "plain project memory is not Brain data"
    );
}

#[test]
fn credentials_are_withheld() {
    for secret in [
        "password: hunter2hunter2",
        "-----BEGIN PRIVATE KEY----- abc",
        "Authorization: Bearer abcdefghijklmnopqrstuv",
        "token sk-abcdefghijklmnopqrstuvwxyz012345",
        "card 4111 1111 1111 1111 on file",
    ] {
        assert!(looks_like_credential(secret), "{secret}");
    }
    assert!(!looks_like_credential(
        "an ordinary sentence with 2026 and 12 14"
    ));
    let mock = ok_mock();
    let r = rig();
    let e = endpoint(&mock, "mockco", "mock-large");
    let mut req = request();
    req.items.push(item(
        "pw",
        Category::Evidence,
        "the password: hunter2hunter2 is set",
    ));
    let a = attempt(&e, &Category::ALL, Usage::Once, "cred");
    r.borrower(Flag::ON).send(&req, &a).unwrap();
    assert!(!has(&mock.all_bytes(), "hunter2"));
}

// ── 4. the grant binds provider, intermediary, model, purpose, project, account ─

#[test]
fn a_grant_for_another_scope_is_denied_before_any_connection() {
    let mock = ok_mock();
    let r = rig();
    let e = endpoint(&mock, "mockco", "mock-large");
    let b = r.borrower(Flag::ON);
    let cats = [Category::Goal, Category::Memory];
    let base = grant_for(&e, &cats, Usage::Window, "bind");
    let cases: Vec<(&str, BorrowGrant)> = vec![
        (
            "provider",
            BorrowGrant {
                provider: "otherco".into(),
                ..base.clone()
            },
        ),
        (
            "intermediary",
            BorrowGrant {
                intermediary: "reseller-x".into(),
                ..base.clone()
            },
        ),
        (
            "model",
            BorrowGrant {
                model: "mock-small".into(),
                ..base.clone()
            },
        ),
        (
            "purpose",
            BorrowGrant {
                purpose: "translate".into(),
                ..base.clone()
            },
        ),
        (
            "project",
            BorrowGrant {
                project: "proj-2".into(),
                ..base.clone()
            },
        ),
        (
            "account",
            BorrowGrant {
                account: "acct-2".into(),
                ..base.clone()
            },
        ),
    ];
    for (field, g) in cases {
        let a = Attempt {
            endpoint: e.clone(),
            token: tok(&g),
        };
        let err = b.send(&request(), &a).unwrap_err();
        assert_eq!(err, Refusal::Mismatch(field), "{field}");
    }
    assert_eq!(mock.request_count(), 0, "no mismatch may open a connection");
}

#[test]
fn forged_tampered_and_foreign_tokens_are_refused() {
    let mock = ok_mock();
    let r = rig();
    let e = endpoint(&mock, "mockco", "mock-large");
    let b = r.borrower(Flag::ON);
    let good = attempt(&e, &[Category::Goal], Usage::Window, "forge");
    // Signed with another key.
    let other = mint(
        &BorrowKey::from_bytes([1u8; 32]),
        &grant_for(&e, &[Category::Goal], Usage::Window, "forge"),
    )
    .unwrap();
    // One character of the payload changed.
    let mut tampered = good.token.clone().into_bytes();
    tampered[7] = if tampered[7] == b'A' { b'B' } else { b'A' };
    let tampered = String::from_utf8(tampered).unwrap();
    for (token, want) in [
        (other, GrantError::BadSignature),
        (tampered, GrantError::BadSignature),
        ("ngr1.abc.def".to_owned(), GrantError::WrongVersion),
        ("hello".to_owned(), GrantError::NotAGrant),
    ] {
        let a = Attempt {
            endpoint: e.clone(),
            token,
        };
        assert_eq!(b.send(&request(), &a).unwrap_err(), Refusal::Grant(want));
    }
    assert_eq!(mock.request_count(), 0);
}

// ── 5. single use, race, retry ──────────────────────────────────────────────

#[test]
fn one_use_grant_is_consumed_and_a_retry_needs_its_own() {
    let mock = ok_mock();
    let r = rig();
    let e = endpoint(&mock, "mockco", "mock-large");
    let b = r.borrower(Flag::ON);
    let a = attempt(&e, &[Category::Goal], Usage::Once, "once1");
    b.send(&request(), &a).unwrap();
    assert_eq!(
        b.send(&request(), &a).unwrap_err(),
        Refusal::Ledger(LedgerError::Replayed),
        "the same token cannot authorise the retry"
    );
    assert_eq!(mock.request_count(), 1);
    let retry = attempt(&e, &[Category::Goal], Usage::Once, "once2");
    b.send(&request(), &retry).unwrap();
    assert_eq!(mock.request_count(), 2);
}

#[test]
fn two_racing_requests_on_one_use_grant_send_exactly_once() {
    let mock = ok_mock();
    let r = rig();
    let e = endpoint(&mock, "mockco", "mock-large");
    let b = Arc::new(r.borrower(Flag::ON));
    let a = attempt(&e, &[Category::Goal], Usage::Once, "race");
    let wins = Arc::new(AtomicUsize::new(0));
    let handles: Vec<_> = (0..8)
        .map(|_| {
            let (b, a, wins) = (b.clone(), a.clone(), wins.clone());
            std::thread::spawn(move || {
                if b.send(&request(), &a).is_ok() {
                    wins.fetch_add(1, Ordering::SeqCst);
                }
            })
        })
        .collect();
    for h in handles {
        h.join().unwrap();
    }
    assert_eq!(wins.load(Ordering::SeqCst), 1);
    assert_eq!(mock.request_count(), 1);
}

// ── 6. expiry and revocation ────────────────────────────────────────────────

#[test]
fn a_window_grant_expires_mid_run() {
    let mock = ok_mock();
    let r = rig();
    let e = endpoint(&mock, "mockco", "mock-large");
    let b = r.borrower(Flag::ON);
    let a = attempt(&e, &[Category::Goal], Usage::Window, "win");
    b.send(&request(), &a).unwrap();
    b.send(&request(), &a).unwrap();
    r.advance(HOUR + 1);
    assert_eq!(
        b.send(&request(), &a).unwrap_err(),
        Refusal::Grant(GrantError::Expired)
    );
    assert_eq!(mock.request_count(), 2);
}

#[test]
fn revocation_blocks_by_scope() {
    let mock = ok_mock();
    let e = endpoint(&mock, "mockco", "mock-large");
    let scopes = [
        Scope::All,
        Scope::Provider("mockco".into()),
        Scope::Model {
            provider: "mockco".into(),
            model: "mock-large".into(),
        },
        Scope::Nonce(nonce("rev")),
    ];
    for scope in scopes {
        let r = rig();
        let b = r.borrower(Flag::ON);
        let a = attempt(&e, &[Category::Goal], Usage::Window, "rev");
        b.send(&request(), &a).unwrap();
        r.ledger.revoke(scope.clone(), NOW + 1);
        assert_eq!(
            b.send(&request(), &a).unwrap_err(),
            Refusal::Ledger(LedgerError::Revoked),
            "{scope:?}"
        );
    }
    // Revoking another provider leaves this one alone.
    let r = rig();
    let b = r.borrower(Flag::ON);
    r.ledger.revoke(Scope::Provider("otherco".into()), NOW + 1);
    let a = attempt(&e, &[Category::Goal], Usage::Window, "keep");
    b.send(&request(), &a).unwrap();
}

#[test]
fn revocation_cancels_a_pending_send() {
    let mock = ok_mock();
    let r = rig();
    let e = endpoint(&mock, "mockco", "mock-large");
    let b = r.borrower(Flag::ON);
    let a = attempt(
        &e,
        &[Category::Goal, Category::Memory],
        Usage::Window,
        "pend",
    );
    let prepared = b.prepare(&request(), &a).unwrap();
    // The owner revokes after the request was assembled and before it left.
    r.ledger.revoke(Scope::All, NOW + 2);
    assert_eq!(
        b.dispatch(prepared).unwrap_err(),
        Refusal::Ledger(LedgerError::Revoked)
    );
    assert_eq!(mock.request_count(), 0);
    assert!(
        mock.all_bytes().is_empty(),
        "not one byte of the pending send was delivered"
    );
}

#[test]
fn revocation_and_consumption_survive_a_restart() {
    let mock = ok_mock();
    let r = rig();
    let e = endpoint(&mock, "mockco", "mock-large");
    let b = r.borrower(Flag::ON);
    let once = attempt(&e, &[Category::Goal], Usage::Once, "rs-once");
    let win = attempt(&e, &[Category::Goal], Usage::Window, "rs-win");
    b.send(&request(), &once).unwrap();
    r.ledger.revoke(Scope::Nonce(nonce("rs-win")), NOW + 1);
    let snap = r.ledger.snapshot();
    assert!(
        !snap.contains("SYNTH-MARKER"),
        "a snapshot holds no payload"
    );
    // "Restart": a new ledger, rebuilt from disk.
    let restored = Arc::new(Ledger::restore(&snap).unwrap());
    let b2 = r.borrower_with(Flag::ON, Policy::default(), restored);
    assert_eq!(
        b2.send(&request(), &win).unwrap_err(),
        Refusal::Ledger(LedgerError::Revoked)
    );
    assert_eq!(
        b2.send(&request(), &once).unwrap_err(),
        Refusal::Ledger(LedgerError::Replayed)
    );
    assert_eq!(mock.request_count(), 1);
    // A snapshot that cannot be read is an error, never an empty ledger.
    assert!(Ledger::restore("not json").is_err());
    assert!(Ledger::restore(
        r#"{"v":1,"consumed":[],"revocations":[{"scope":{"k":"zzz"},"at":1}]}"#
    )
    .is_err());
}

// ── 7. retry, fallback and quota ────────────────────────────────────────────

#[test]
fn a_fallback_to_another_model_needs_its_own_grant() {
    let down = MockRemote::start(Behaviour::Unavailable).unwrap();
    let up = ok_mock();
    let r = rig();
    let primary = endpoint(&down, "mockco", "mock-large");
    let fallback = endpoint(&up, "otherco", "other-model");
    let b = r.borrower(Flag::ON);
    let cats = [Category::Goal, Category::Memory];

    // The fallback attempt carries the primary's grant: refused, local continues, `up` untouched.
    let borrowed_grant = Attempt {
        endpoint: fallback.clone(),
        token: attempt(&primary, &cats, Usage::Window, "fb-a").token,
    };
    let local = Local::new();
    let out = b.run(
        &request(),
        &[
            attempt(&primary, &cats, Usage::Window, "fb-p"),
            borrowed_grant,
        ],
        &local,
    );
    match out {
        Outcome::Local {
            reason, decisions, ..
        } => {
            assert_eq!(reason, "mismatch:provider");
            assert_eq!(decisions[0].verdict, "remote:503");
            assert_eq!(decisions[1].verdict, "mismatch:provider");
        }
        other => panic!("expected local, got {other:?}"),
    }
    assert_eq!(up.request_count(), 0, "an ungranted fallback sends nothing");
    assert_eq!(local.calls(), 1);

    // With its own grant the fallback is used.
    let out = b.run(
        &request(),
        &[
            attempt(&primary, &cats, Usage::Window, "fb-p2"),
            attempt(&fallback, &cats, Usage::Once, "fb-own"),
        ],
        &Local::new(),
    );
    match out {
        Outcome::Remote { reply, decisions } => {
            assert_eq!(reply.text, "remote says hi");
            assert_eq!(decisions.len(), 2);
            assert_eq!(decisions[1].provider, "otherco");
        }
        other => panic!("expected remote, got {other:?}"),
    }
    assert_eq!(up.request_count(), 1);
}

#[test]
fn every_retry_is_checked_again() {
    // First try fails (503); the retry carries a one-use grant already spent, then a revoked one.
    let down = MockRemote::start(Behaviour::Unavailable).unwrap();
    let r = rig();
    let e = endpoint(&down, "mockco", "mock-large");
    let b = r.borrower(Flag::ON);
    let cats = [Category::Goal];
    let spent = attempt(&e, &cats, Usage::Once, "rt-spent");
    let revoked = attempt(&e, &cats, Usage::Window, "rt-rev");
    r.ledger.revoke(Scope::Nonce(nonce("rt-rev")), NOW + 1);
    let out = b.run(&request(), &[spent.clone(), spent, revoked], &Local::new());
    match out {
        Outcome::Local { decisions, .. } => {
            let v: Vec<_> = decisions.iter().map(|d| d.verdict.as_str()).collect();
            assert_eq!(
                v,
                [
                    "remote:503",
                    "ledger:one-use grant was already consumed",
                    "ledger:grant was revoked"
                ]
            );
        }
        other => panic!("expected local, got {other:?}"),
    }
    assert_eq!(
        down.request_count(),
        1,
        "only the first attempt left the machine"
    );
}

#[test]
fn quota_refusal_continues_locally() {
    let quota = MockRemote::start(Behaviour::Quota).unwrap();
    let r = rig();
    let e = endpoint(&quota, "mockco", "mock-large");
    let a = attempt(
        &e,
        &[Category::Goal, Category::Memory],
        Usage::Once,
        "quota",
    );
    let local = Local::new();
    let out = r.borrower(Flag::ON).run(&request(), &[a], &local);
    match out {
        Outcome::Local {
            text,
            reason,
            decisions,
        } => {
            assert_eq!(reason, "quota");
            assert_eq!(
                text, "local answer from 4 items",
                "the local path sees the whole request"
            );
            assert_eq!(decisions[0].verdict, "quota");
        }
        other => panic!("expected local, got {other:?}"),
    }
    assert_eq!(
        quota.request_count(),
        1,
        "the refused request was the only one"
    );
    assert!(!has(&quota.all_bytes(), M_ATTACH));
    assert_eq!(local.calls(), 1);
}

#[test]
fn denial_and_expiry_continue_locally_too() {
    let mock = ok_mock();
    let r = rig();
    let e = endpoint(&mock, "mockco", "mock-large");
    let b = r.borrower(Flag::ON);
    let a = attempt(&e, &[Category::Goal], Usage::Window, "exp");
    r.advance(HOUR + 5);
    let out = b.run(&request(), &[a], &Local::new());
    assert!(matches!(out, Outcome::Local { .. }));
    let out = b.run(&request(), &[], &Local::new());
    assert!(matches!(out, Outcome::Local { .. }));
    assert_eq!(mock.request_count(), 0);
}

// ── 8. read access is not tool authority ────────────────────────────────────

struct SpyExec(AtomicUsize);
impl ToolExecutor for SpyExec {
    fn execute(&self, _call: &ToolCall) -> String {
        self.0.fetch_add(1, Ordering::SeqCst);
        "ran".into()
    }
}

#[test]
fn context_access_never_grants_tool_execution() {
    let mock = MockRemote::start(Behaviour::Reply {
        text: "please run these".into(),
        tool_calls: vec![
            ("shell".into(), r#"{"cmd":"echo hi"}"#.into()),
            ("send_email".into(), r#"{"to":"x@example.test"}"#.into()),
        ],
    })
    .unwrap();
    let r = rig();
    let e = endpoint(&mock, "mockco", "mock-large");
    // The broadest context grant there is: every category, a full window.
    let a = attempt(&e, &Category::ALL, Usage::Window, "tools");
    let reply = r.borrower(Flag::ON).send(&request(), &a).unwrap();
    assert_eq!(
        reply.proposed_tools.len(),
        2,
        "the proposals arrive as data"
    );
    let spy = SpyExec(AtomicUsize::new(0));
    let verdicts = handle_proposals(&reply, &spy, None);
    assert_eq!(
        verdicts,
        vec![
            ToolVerdict::Refused {
                name: "shell".into()
            },
            ToolVerdict::Refused {
                name: "send_email".into()
            }
        ]
    );
    assert_eq!(spy.0.load(Ordering::SeqCst), 0, "no tool was executed");
}

// ── 9. loopback only, decision records ──────────────────────────────────────

#[test]
fn the_mock_only_build_refuses_a_non_loopback_endpoint() {
    let r = rig();
    let e = Endpoint {
        provider: "mockco".into(),
        intermediary: DIRECT.into(),
        model: "mock-large".into(),
        addr: SocketAddr::from(([192, 0, 2, 7], 443)),
    };
    let a = attempt(&e, &[Category::Goal], Usage::Window, "lan");
    assert_eq!(
        r.borrower(Flag::ON).send(&request(), &a).unwrap_err(),
        Refusal::NotLoopback
    );
}

#[test]
fn decision_records_carry_no_payload() {
    let mock = ok_mock();
    let r = rig();
    let e = endpoint(&mock, "mockco", "mock-large");
    let a = attempt(&e, &[Category::Goal, Category::Memory], Usage::Once, "log");
    let out = r.borrower(Flag::ON).run(&request(), &[a], &Local::new());
    let text = format!("{out:?}");
    for m in [M_ATTACH, M_MEMORY, M_TOOL] {
        assert!(!text.contains(m), "decision metadata must not hold {m}");
    }
    let Outcome::Remote { decisions, .. } = out else {
        panic!("expected remote")
    };
    assert_eq!(decisions[0].sent_items, 2);
    assert_eq!(decisions[0].withheld_items, 2);
    assert_eq!(decisions[0].verdict, "sent");
    assert_eq!(r.ledger.last_use(&nonce("log")), Some(NOW));
}
