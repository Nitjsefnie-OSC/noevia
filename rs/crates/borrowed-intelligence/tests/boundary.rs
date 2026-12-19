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

mod common;

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use common::*;

// ── 1. feature flag ─────────────────────────────────────────────────────────

#[test]
fn flag_defaults_off_and_off_sends_nothing() {
    assert_eq!(Flag::default(), Flag::OFF);
    assert!(!Flag::default().is_on());
    let mock = ok_mock();
    let r = rig();
    let e = default_ep(&mock);
    let a = attempt(
        &e,
        &[Category::Goal, Category::Memory],
        Usage::Window,
        "off",
    );
    let local = Local::new();
    let out = r
        .borrower(Flag::default(), &[&e])
        .run(&request(), &[a], &local);
    match out {
        Outcome::Local { reason, .. } => assert_eq!(reason, "feature_off"),
        other => panic!("expected local, got {other:?}"),
    }
    assert_eq!(
        mock.connection_count(),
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
    let e = default_ep(&mock);
    let a = attempt(
        &e,
        &[Category::Goal, Category::Memory],
        Usage::Once,
        "scope",
    );
    let reply = r.borrower(Flag::ON, &[&e]).send(&request(), &a).unwrap();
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
        let e = default_ep(&mock);
        let granted: Vec<Category> = Category::ALL
            .iter()
            .copied()
            .filter(|c| *c != denied)
            .collect();
        let a = attempt(&e, &granted, Usage::Once, "den");
        r.borrower(Flag::ON, &[&e]).send(&request(), &a).unwrap();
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
    let e = default_ep(&mock);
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
    let b = r.borrower(Flag::ON, &[&e]);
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
    let e = default_ep(&mock);
    let a = attempt(&e, &[Category::Goal], Usage::Once, "wire");
    r.borrower(Flag::ON, &[&e]).send(&request(), &a).unwrap();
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
    let e = default_ep(&mock);
    let a = attempt(&e, &[Category::Constraints], Usage::Once, "empty");
    let err = r
        .borrower(Flag::ON, &[&e])
        .send(&request(), &a)
        .unwrap_err();
    assert_eq!(err, Refusal::EmptyPacket);
    assert_eq!(mock.connection_count(), 0);
}

// ── 3. existing restrictions stay binding ───────────────────────────────────

#[test]
fn diary_data_is_never_eligible_whatever_the_grant() {
    let mock = ok_mock();
    let r = rig();
    let e = default_ep(&mock);
    let mut req = request();
    let origin = |source, space: &str, project: &str, toolbox: Option<&str>| Origin {
        source,
        space_id: space.into(),
        project_id: project.into(),
        toolbox: toolbox.map(str::to_owned),
    };
    req.items.push(with_origin(
        item("d-space", Category::Memory, "SYNTH-DIARY-SPACE-aa11bb22"),
        origin(Source::Project, "diary-main", "proj-1", None),
    ));
    req.items.push(with_origin(
        item(
            "d-upper",
            Category::Attachment,
            "SYNTH-DIARY-UPPER-cc33dd44",
        ),
        origin(Source::Project, "Diary-Main", "proj-1", None),
    ));
    req.items.push(with_origin(
        item(
            "d-padded",
            Category::Attachment,
            "SYNTH-DIARY-PADDED-1122aabb",
        ),
        origin(Source::Project, "  Diary-notes  ", "proj-1", None),
    ));
    req.items.push(with_origin(
        item(
            "d-unicode",
            Category::Attachment,
            "SYNTH-DIARY-UNICODE-3344ccdd",
        ),
        origin(Source::Project, "D\u{0130}ARY", "proj-1", None),
    ));
    req.items.push(with_origin(
        item(
            "d-project",
            Category::Evidence,
            "SYNTH-DIARY-PROJECT-ee55ff66",
        ),
        origin(Source::Project, "files", "diary-proj-9", None),
    ));
    req.items.push(with_origin(
        item("d-tool", Category::ToolOutput, "SYNTH-DIARY-TOOL-0a1b2c3d"),
        origin(Source::Project, "files", "proj-1", Some("Diary")),
    ));
    req.items.push(with_origin(
        item(
            "d-source",
            Category::Constraints,
            "SYNTH-DIARY-SOURCE-4e5f6a7b",
        ),
        origin(Source::Diary, "files", "proj-1", None),
    ));
    // Every category is granted, so only the Diary rule can keep these out.
    let a = attempt(&e, &Category::ALL, Usage::Once, "diary");
    let policy = Policy::new("diary-proj-9");
    let b = r.borrower_with(Flag::ON, policy, r.ledger.clone(), &[&e]);
    let prepared = b.prepare(&req, &a).unwrap();
    for id in [
        "d-space",
        "d-upper",
        "d-padded",
        "d-unicode",
        "d-tool",
        "d-source",
    ] {
        assert!(
            prepared
                .packet()
                .withheld
                .iter()
                .any(|w| w.id == id && w.reason == WithheldReason::Diary),
            "{id} must be withheld as Diary"
        );
    }
    assert!(
        prepared
            .packet()
            .withheld
            .iter()
            .any(|w| w.id == "d-project"),
        "an item from the Diary project is withheld"
    );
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
fn brain_data_is_held_by_default_and_flows_only_when_the_policy_releases_it() {
    let mock = ok_mock();
    let r = rig();
    let e = default_ep(&mock);
    let mut req = request();
    req.items.push(with_origin(
        item("brain-1", Category::Memory, "SYNTH-BRAIN-NOTE-91d2e3f4"),
        Origin {
            source: Source::Brain,
            ..project_origin()
        },
    ));
    let a = attempt(&e, &Category::ALL, Usage::Window, "brain");
    r.borrower(Flag::ON, &[&e]).send(&req, &a).unwrap();
    assert!(!has(&mock.all_bytes(), "SYNTH-BRAIN-NOTE"));
    assert!(
        has(&mock.all_bytes(), M_MEMORY),
        "plain project memory is not Brain data"
    );
    // Only an explicit policy release (nothing in this crate sets it) lets Brain data through.
    let mock2 = ok_mock();
    let e2 = default_ep(&mock2);
    let a2 = attempt(&e2, &Category::ALL, Usage::Window, "brain2");
    let released = Policy {
        brain_egress_released: true,
        ..diary_policy()
    };
    r.borrower_with(Flag::ON, released, Arc::new(Ledger::new()), &[&e2])
        .send(&req, &a2)
        .unwrap();
    assert!(has(&mock2.all_bytes(), "SYNTH-BRAIN-NOTE"));
}

#[test]
fn credentials_are_withheld() {
    let mock = ok_mock();
    let r = rig();
    let e = default_ep(&mock);
    let mut req = request();
    req.items.push(item(
        "pw",
        Category::Evidence,
        "the password: hunter2hunter2 is set",
    ));
    let a = attempt(&e, &Category::ALL, Usage::Once, "cred");
    r.borrower(Flag::ON, &[&e]).send(&req, &a).unwrap();
    assert!(!has(&mock.all_bytes(), "hunter2"));
}

// ── 4. the grant binds endpoint, provider, intermediary, model, purpose, project, account ─

#[test]
fn a_grant_for_another_scope_is_denied_before_any_connection() {
    let mock = ok_mock();
    let r = rig();
    let e = default_ep(&mock);
    let b = r.borrower(Flag::ON, &[&e]);
    let cats = [Category::Goal, Category::Memory];
    let base = grant_for(&e, &cats, Usage::Window, "bind");
    let cases: Vec<(&str, BorrowGrant)> = vec![
        (
            "endpoint",
            BorrowGrant {
                endpoint: "ep-other".into(),
                ..base.clone()
            },
        ),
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
            endpoint_id: e.id.clone(),
            token: tok(&g),
        };
        let err = b.send(&request(), &a).unwrap_err();
        assert_eq!(err, Refusal::Mismatch(field), "{field}");
    }
    assert_eq!(
        mock.connection_count(),
        0,
        "no mismatch may open a connection"
    );
}

#[test]
fn forged_tampered_and_foreign_tokens_are_refused() {
    let mock = ok_mock();
    let r = rig();
    let e = default_ep(&mock);
    let b = r.borrower(Flag::ON, &[&e]);
    let good = attempt(&e, &[Category::Goal], Usage::Window, "forge");
    // Signed with another key.
    let other = mint(
        &BorrowKey::from_bytes([1u8; 32]),
        &grant_for(&e, &[Category::Goal], Usage::Window, "forge"),
        NOW,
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
            endpoint_id: e.id.clone(),
            token,
        };
        assert_eq!(b.send(&request(), &a).unwrap_err(), Refusal::Grant(want));
    }
    assert_eq!(mock.connection_count(), 0);
}

// ── 5. single use, race, retry ──────────────────────────────────────────────

#[test]
fn one_use_grant_is_consumed_and_a_retry_needs_its_own() {
    let mock = ok_mock();
    let r = rig();
    let e = default_ep(&mock);
    let b = r.borrower(Flag::ON, &[&e]);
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
    let e = default_ep(&mock);
    let b = Arc::new(r.borrower(Flag::ON, &[&e]));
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
    let e = default_ep(&mock);
    let b = r.borrower(Flag::ON, &[&e]);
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
fn a_grant_that_expires_between_prepare_and_dispatch_is_not_sent() {
    let mock = ok_mock();
    let r = rig();
    let e = default_ep(&mock);
    let b = r.borrower(Flag::ON, &[&e]);
    let a = attempt(&e, &[Category::Goal], Usage::Window, "exp2");
    let prepared = b.prepare(&request(), &a).unwrap();
    r.advance(HOUR + 1);
    assert_eq!(
        b.dispatch(prepared).unwrap_err(),
        Refusal::Ledger(LedgerError::Expired)
    );
    assert_eq!(mock.connection_count(), 0);
}

#[test]
fn revocation_blocks_by_scope() {
    let mock = ok_mock();
    let e = default_ep(&mock);
    let scopes = [
        Scope::All,
        Scope::Provider("mockco".into()),
        Scope::Intermediary(DIRECT.into()),
        Scope::Model {
            provider: "mockco".into(),
            model: "mock-large".into(),
        },
        Scope::Nonce(nonce("rev")),
    ];
    for scope in scopes {
        let r = rig();
        let b = r.borrower(Flag::ON, &[&e]);
        let a = attempt(&e, &[Category::Goal], Usage::Window, "rev");
        b.send(&request(), &a).unwrap();
        r.ledger.revoke(scope.clone(), NOW + 1).unwrap();
        assert_eq!(
            b.send(&request(), &a).unwrap_err(),
            Refusal::Ledger(LedgerError::Revoked),
            "{scope:?}"
        );
    }
    // Revoking another provider or intermediary leaves this one alone.
    let r = rig();
    let b = r.borrower(Flag::ON, &[&e]);
    r.ledger
        .revoke(Scope::Provider("otherco".into()), NOW + 1)
        .unwrap();
    r.ledger
        .revoke(Scope::Intermediary("reseller-x".into()), NOW + 1)
        .unwrap();
    let a = attempt(&e, &[Category::Goal], Usage::Window, "keep");
    b.send(&request(), &a).unwrap();
}

#[test]
fn revocation_cancels_a_pending_send() {
    let mock = ok_mock();
    let r = rig();
    let e = default_ep(&mock);
    let b = r.borrower(Flag::ON, &[&e]);
    let a = attempt(
        &e,
        &[Category::Goal, Category::Memory],
        Usage::Window,
        "pend",
    );
    let prepared = b.prepare(&request(), &a).unwrap();
    // The owner revokes after the request was assembled and before it left.
    r.ledger.revoke(Scope::All, NOW + 2).unwrap();
    assert_eq!(
        b.dispatch(prepared).unwrap_err(),
        Refusal::Ledger(LedgerError::Revoked)
    );
    assert_eq!(mock.connection_count(), 0);
    assert!(
        mock.all_bytes().is_empty(),
        "not one byte of the pending send was delivered"
    );
}

#[test]
fn revocation_and_consumption_survive_a_restart() {
    let mock = ok_mock();
    let r = rig();
    let e = default_ep(&mock);
    let b = r.borrower(Flag::ON, &[&e]);
    let once = attempt(&e, &[Category::Goal], Usage::Once, "rs-once");
    let win = attempt(&e, &[Category::Goal], Usage::Window, "rs-win");
    b.send(&request(), &once).unwrap();
    r.ledger
        .revoke(Scope::Nonce(nonce("rs-win")), NOW + 1)
        .unwrap();
    let snap = r.ledger.snapshot();
    assert!(
        !snap.contains("SYNTH-MARKER"),
        "a snapshot holds no payload"
    );
    let restored = Arc::new(Ledger::restore(&snap).unwrap());
    let b2 = r.borrower_with(Flag::ON, diary_policy(), restored, &[&e]);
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
        r#"{"v":2,"mark":0,"consumed":[],"last_use":[],"revocations":[{"scope":{"k":"zzz"},"at":1}]}"#
    )
    .is_err());
}

// ── 7. retry, fallback and quota ────────────────────────────────────────────

#[test]
fn a_fallback_to_another_model_needs_its_own_grant() {
    let down = MockRemote::start(Behaviour::Unavailable).unwrap();
    let up = ok_mock();
    let r = rig();
    let primary = ep(&down, "ep-primary", "mockco", "mock-large");
    let fallback = ep(&up, "ep-fallback", "otherco", "other-model");
    let b = r.borrower(Flag::ON, &[&primary, &fallback]);
    let cats = [Category::Goal, Category::Memory];

    // The fallback attempt carries the primary's grant: refused, local continues, `up` untouched.
    let borrowed_grant = Attempt {
        endpoint_id: fallback.id.clone(),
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
            assert_eq!(reason, "mismatch:endpoint");
            assert_eq!(decisions[0].verdict, "remote:503");
            assert_eq!(decisions[1].verdict, "mismatch:endpoint");
        }
        other => panic!("expected local, got {other:?}"),
    }
    assert_eq!(
        up.connection_count(),
        0,
        "an ungranted fallback sends nothing"
    );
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
    // First try fails (503); the retry carries the same grant, then a revoked one.
    let down = MockRemote::start(Behaviour::Unavailable).unwrap();
    let r = rig();
    let e = default_ep(&down);
    let b = r.borrower(Flag::ON, &[&e]);
    let cats = [Category::Goal];
    let spent = attempt(&e, &cats, Usage::Once, "rt-spent");
    let revoked = attempt(&e, &cats, Usage::Window, "rt-rev");
    r.ledger
        .revoke(Scope::Nonce(nonce("rt-rev")), NOW + 1)
        .unwrap();
    let out = b.run(&request(), &[spent.clone(), spent, revoked], &Local::new());
    match out {
        Outcome::Local { decisions, .. } => {
            let v: Vec<_> = decisions.iter().map(|d| d.verdict.as_str()).collect();
            assert_eq!(
                v,
                [
                    "remote:503",
                    "grant_reused_in_run",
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
    let e = default_ep(&quota);
    let a = attempt(
        &e,
        &[Category::Goal, Category::Memory],
        Usage::Once,
        "quota",
    );
    let local = Local::new();
    let out = r.borrower(Flag::ON, &[&e]).run(&request(), &[a], &local);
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
    let e = default_ep(&mock);
    let b = r.borrower(Flag::ON, &[&e]);
    let a = attempt(&e, &[Category::Goal], Usage::Window, "exp");
    r.advance(HOUR + 5);
    let out = b.run(&request(), &[a], &Local::new());
    assert!(matches!(out, Outcome::Local { .. }));
    let out = b.run(&request(), &[], &Local::new());
    assert!(matches!(out, Outcome::Local { .. }));
    assert_eq!(mock.connection_count(), 0);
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
    let e = default_ep(&mock);
    // The broadest context grant there is: every category, a full window.
    let a = attempt(&e, &Category::ALL, Usage::Window, "tools");
    let reply = r.borrower(Flag::ON, &[&e]).send(&request(), &a).unwrap();
    assert_eq!(
        reply.proposed_tool_count(),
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
fn the_mock_only_build_cannot_register_a_non_loopback_endpoint() {
    let mut reg = Registry::new();
    let e = Endpoint {
        id: "ep-lan".into(),
        provider: "mockco".into(),
        intermediary: DIRECT.into(),
        model: "mock-large".into(),
        addr: std::net::SocketAddr::from(([192, 0, 2, 7], 443)),
    };
    assert!(reg.register(e.clone()).is_err());
    // And the transport refuses it on its own, were a registry ever to hold one.
    assert!(TcpTransport.connect(&e.addr).is_err());
}

#[test]
fn decision_records_carry_no_payload() {
    let mock = ok_mock();
    let r = rig();
    let e = default_ep(&mock);
    let a = attempt(&e, &[Category::Goal, Category::Memory], Usage::Once, "log");
    let out = r
        .borrower(Flag::ON, &[&e])
        .run(&request(), &[a], &Local::new());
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
