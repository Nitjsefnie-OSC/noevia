//! Round 3 (T2 re-review of #3910, findings 1-4): the credential detector and a few edges the
//! attack tests do not reach. Synthetic, non-private values only.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

mod common;

use common::*;

fn missed(cases: &[&str]) -> Vec<String> {
    cases
        .iter()
        .filter(|t| !looks_like_credential(t))
        .map(|t| (*t).to_owned())
        .collect()
}

fn flagged(cases: &[&str]) -> Vec<String> {
    cases
        .iter()
        .filter(|t| looks_like_credential(t))
        .map(|t| (*t).to_owned())
        .collect()
}

#[test]
fn labels_are_found_in_camel_case_glued_and_suffixed_forms() {
    let m = missed(&[
        r#"{"dbPassword": "hunter2xyz"}"#,
        "clientSecret: Zq9rT2vX",
        "PGPASSWORD=hunter2xyz",
        "dbpassword=hunter2xyz",
        "password_db = hunter2xyz",
        "passwordHash: 5f4dcc3b5aa7",
        "aws_secret_access_key = abcdEFGH1234",
        "export STRIPE_API_KEY=abc123def456",
        r#"{"apiToken":"abc123def456"}"#,
        "csrftoken=abc123def456",
    ]);
    assert!(m.is_empty(), "missed: {m:?}");
}

#[test]
fn a_word_that_only_starts_with_a_label_is_not_a_label() {
    let f = flagged(&[
        "tokens: 1500",
        "max_tokens: 4096",
        "the secretary: Dana",
        "tokenizer: bert",
        "a password manager is installed",
        "Secrets are stored elsewhere.",
    ]);
    // `max_tokens` carries the label `token` with a plural: no `_` suffix follows it.
    assert!(f.is_empty(), "flagged: {f:?}");
}

#[test]
fn card_numbers_in_every_separator_style() {
    let m = missed(&[
        "card 4111  1111  1111  1111 exp 12/29",
        "card\n4111\n1111\n1111\n1111",
        "card 4111\u{a0}1111\u{a0}1111\u{a0}1111",
        "card \u{ff14}\u{ff11}\u{ff11}\u{ff11}\u{ff11}\u{ff11}\u{ff11}\u{ff11}\u{ff11}\u{ff11}\u{ff11}\u{ff11}\u{ff11}\u{ff11}\u{ff11}\u{ff11}",
        "4111/1111/1111/1111",
        "4111-1111-1111-1111",
        "4111 1111 1111 1111 2026",
        "qty 2 4111 1111 1111 1111",
        "4111\u{200b}1111\u{200b}1111\u{200b}1111",
        "3782 822463 10005",
        "4111111111111111",
        "4111111111111111 2026",
    ]);
    assert!(m.is_empty(), "missed: {m:?}");
}

#[test]
fn ordinary_numbers_are_not_cards() {
    // Documentation-range addresses and synthetic versions only.
    let f = flagged(&[
        "hosts 192.0.2.1 192.0.2.2 192.0.2.3 192.0.2.4",
        "hosts 198.51.100.10 198.51.100.11 198.51.100.12 203.0.113.7",
        "1.2.3 4.5.6 7.8.9 10.11.12 13.14.15",
        "versions 1.2.3, 4.5.6, 7.8.9, 10.11.12, 13.14.15, 16.17.18",
        "at 1734200000000 and 1734200000017",
        "call 555 0100 2345 or 555 0100 9876",
        "totals 1500 2300 1800 2900 3100 1200",
        "2026-12-14 2026-12-15 2026-12-16 2026-12-17",
    ]);
    assert!(f.is_empty(), "flagged: {f:?}");
}

#[test]
fn token_formats_and_short_codes() {
    let m = missed(&[
        "glpat-AbCdEfGhIjKlMnOpQrSt",
        "hf_AbCdEfGhIjKlMnOpQrStUvWxYz012345",
        "key Xk3-pQ9wLm2Rt7Yb-Vn4Zc8Hs1Jd6Fg0-Ae5Ku",
        "PIN: 4821",
        "pin=4821",
        "cvv 123",
        "CVC: 456",
    ]);
    assert!(m.is_empty(), "missed: {m:?}");
    let f = flagged(&[
        "a pin 3 mm thick",
        "spin 1234",
        "the pins: 12",
        "pinned 4821",
        "build-2026-12-14-release-candidate-notes-for-the-team",
    ]);
    assert!(f.is_empty(), "flagged: {f:?}");
}

#[test]
fn the_values_found_go_on_the_deny_list() {
    let v = credential_values("dbPassword: hunter2xyz and cvv 123").unwrap();
    assert!(v.iter().any(|x| x == "hunter2xyz"), "{v:?}");
    assert!(v.iter().any(|x| x == "123"), "{v:?}");
    let v = credential_values("card 4111  1111\n1111\u{a0}1111").unwrap();
    assert!(v.iter().any(|x| x == "4111111111111111"), "{v:?}");
}

#[test]
fn an_item_with_an_unusual_id_is_withheld_not_sent() {
    let mock = ok_mock();
    let e = default_ep(&mock);
    let r = rig();
    let b = r.borrower(Flag::ON, &[&e]);
    let mut req = request();
    req.items.push(item(
        "id with spaces\nand a line break",
        Category::Goal,
        "ordinary goal text for the id check",
    ));
    let a = attempt(&e, &[Category::Goal], Usage::Window, "r3-id");
    let p = b.prepare(&req, &a).unwrap();
    assert!(p
        .packet()
        .withheld
        .iter()
        .any(|w| w.reason == WithheldReason::BadId));
    b.dispatch(p).unwrap();
    assert!(!has(&mock.all_bytes(), "line break"));
}

#[test]
fn a_refused_call_does_not_move_the_clock_mark_or_prune() {
    let e_mock = ok_mock();
    let e = default_ep(&e_mock);
    let ledger = Ledger::new();
    ledger.revoke(Scope::Provider("other".into()), NOW).unwrap();
    let g = grant_for(&e, &[Category::Goal], Usage::Window, "r3-clock");
    // A reading ten years ahead is refused (expired) and leaves no trace.
    assert_eq!(
        ledger.consume(&g, NOW + 10 * 365 * 24 * HOUR),
        Err(LedgerError::Expired)
    );
    assert!(!ledger.snapshot().contains(r#""revocations":[]"#));
    // Nor did the earlier revoke: a revocation never moves the mark.
    assert!(ledger.snapshot().contains(r#""mark":0"#));
    // The same grant is still good at the real time.
    ledger.consume(&g, NOW + 1).unwrap();
}

#[cfg(unix)]
#[test]
fn the_ledger_lock_is_released_with_the_ledger_and_survives_a_stale_temp_file() {
    let dir = Scratch::new("r3-lock");
    let path = dir.file("ledger.json");
    std::fs::write(dir.file("ledger.json.tmp"), "stale").unwrap();
    let l = Ledger::open(std::sync::Arc::new(FileStore::new(&path))).unwrap();
    l.revoke(Scope::All, NOW).unwrap();
    assert!(Ledger::open(std::sync::Arc::new(FileStore::new(&path))).is_err());
    drop(l);
    assert!(Ledger::open(std::sync::Arc::new(FileStore::new(&path))).is_ok());
}
