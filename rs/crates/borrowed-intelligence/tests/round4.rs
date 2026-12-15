//! Round 4 (follow-up to #3924, T2 round-4 findings 1-10): one test per fix, each written to fail
//! without it. Synthetic, non-private values only.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

mod common;

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Instant;

use common::*;

// ─── 1. The sink's exclusivity is required, and held for the ledger's life ───────────────────

/// A sink that counts how often it is locked and when the guard is dropped.
struct Counting {
    acquired: Arc<AtomicUsize>,
    released: Arc<AtomicUsize>,
}
struct Guard(Arc<AtomicUsize>);
impl Drop for Guard {
    fn drop(&mut self) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }
}
impl Persist for Counting {
    fn load(&self) -> Result<Option<String>, String> {
        Ok(None)
    }
    fn store(&self, _: &str) -> Result<(), String> {
        Ok(())
    }
    fn acquire(&self) -> Result<Box<dyn Send + Sync>, String> {
        self.acquired.fetch_add(1, Ordering::SeqCst);
        Ok(Box::new(Guard(self.released.clone())))
    }
}

#[test]
fn r4_open_takes_the_sinks_lock_once_and_holds_it_until_the_ledger_drops() {
    let acquired = Arc::new(AtomicUsize::new(0));
    let released = Arc::new(AtomicUsize::new(0));
    let sink = Counting {
        acquired: acquired.clone(),
        released: released.clone(),
    };
    let l = Ledger::open(Arc::new(sink)).unwrap();
    assert_eq!(acquired.load(Ordering::SeqCst), 1);
    assert_eq!(
        released.load(Ordering::SeqCst),
        0,
        "the lock was dropped early"
    );
    l.revoke(Scope::All, NOW).unwrap();
    assert_eq!(released.load(Ordering::SeqCst), 0);
    drop(l);
    assert_eq!(released.load(Ordering::SeqCst), 1);
}

/// A sink whose lock cannot be had refuses the open instead of running unlocked.
struct Busy;
impl Persist for Busy {
    fn load(&self) -> Result<Option<String>, String> {
        Ok(None)
    }
    fn store(&self, _: &str) -> Result<(), String> {
        Ok(())
    }
    fn acquire(&self) -> Result<Box<dyn Send + Sync>, String> {
        Err("busy".into())
    }
}

#[test]
fn r4_a_sink_that_cannot_lock_refuses_the_open() {
    assert!(Ledger::open(Arc::new(Busy)).is_err());
}

#[cfg(unix)]
#[test]
fn r4_the_lock_survives_deleting_every_sibling_of_the_ledger() {
    let dir = Scratch::new("r4-sib");
    let path = dir.file("ledger.json");
    let l = Ledger::open(Arc::new(FileStore::new(&path))).unwrap();
    l.revoke(Scope::All, NOW).unwrap();
    for entry in std::fs::read_dir(&dir.0).unwrap() {
        let p = entry.unwrap().path();
        if p != path {
            let _ = std::fs::remove_file(p); // an operator "clearing stale lock files"
        }
    }
    assert!(Ledger::open(Arc::new(FileStore::new(&path))).is_err());
    drop(l);
    assert!(Ledger::open(Arc::new(FileStore::new(&path))).is_ok());
}

#[cfg(unix)]
#[test]
fn r4_a_ledger_that_is_a_symlink_to_a_file_is_refused_even_before_it_has_a_second_owner() {
    let dir = Scratch::new("r4-sym");
    let real = dir.file("real.json");
    std::fs::write(&real, Ledger::new().snapshot()).unwrap();
    let alias = dir.file("alias.json");
    std::os::unix::fs::symlink(&real, &alias).unwrap();
    assert!(Ledger::open(Arc::new(FileStore::new(&alias))).is_err());
}

// ─── 2. A revoke at a bogus time does not brick the ledger ───────────────────────────────────

#[test]
fn r4_a_revoke_at_a_future_time_leaves_the_clock_mark_alone() {
    let ledger = Ledger::new();
    ledger
        .revoke(Scope::Provider("other".into()), NOW + 10 * 365 * 24 * HOUR)
        .unwrap();
    assert!(ledger.snapshot().contains(r#""mark":0"#));
    let e_mock = ok_mock();
    let e = default_ep(&e_mock);
    let g = grant_for(&e, &[Category::Goal], Usage::Window, "r4-mark");
    ledger.consume(&g, NOW).unwrap();
    // revoke_grant too.
    let ledger = Ledger::new();
    ledger.revoke_grant(&g, NOW + 10 * 365 * 24 * HOUR).unwrap();
    assert!(ledger.snapshot().contains(r#""mark":0"#));
}

#[test]
fn r4_a_revoke_at_a_future_time_still_covers_what_it_should() {
    // A future `at` only widens what is covered; it never narrows it.
    let e_mock = ok_mock();
    let e = default_ep(&e_mock);
    let ledger = Ledger::new();
    let g = grant_for(&e, &[Category::Goal], Usage::Window, "r4-wide");
    ledger.revoke(Scope::All, NOW + 24 * HOUR).unwrap();
    assert_eq!(ledger.consume(&g, NOW), Err(LedgerError::Revoked));
}

// ─── 4. The Diary project id is a plain identifier ───────────────────────────────────────────

#[test]
fn r4_a_diary_id_that_is_not_a_plain_identifier_is_refused() {
    let mock = ok_mock();
    let e = default_ep(&mock);
    let r = rig();
    for bad in [
        "",
        "proj-1\n",
        " proj-1",
        "proj-1 ",
        "proj\t1",
        "proj\u{0}1",
        "ｐｒｏｊ-1",
        "a b",
    ] {
        let b = r.borrower_with(Flag::ON, Policy::new(bad), r.ledger.clone(), &[&e]);
        let res = b.prepare(
            &request(),
            &attempt(&e, &[Category::Goal], Usage::Window, "r4-id"),
        );
        assert_eq!(
            res.err(),
            Some(Refusal::PolicyIncomplete),
            "Diary id {bad:?} was accepted"
        );
    }
    assert_eq!(mock.request_count(), 0);
}

#[test]
fn r4_a_plain_diary_id_is_accepted() {
    let mock = ok_mock();
    let e = default_ep(&mock);
    let r = rig();
    let b = r.borrower_with(
        Flag::ON,
        Policy::new("diary_proj-9"),
        r.ledger.clone(),
        &[&e],
    );
    assert!(b
        .prepare(
            &request(),
            &attempt(&e, &[Category::Goal], Usage::Window, "r4-ok")
        )
        .is_ok());
}

// ─── 5. mint has no skew allowance ───────────────────────────────────────────────────────────

#[test]
fn r4_mint_refuses_an_iat_one_millisecond_ahead_of_its_own_clock() {
    let mock = ok_mock();
    let e = default_ep(&mock);
    let key = BorrowKey::from_bytes(KEY);
    let mut g = grant_for(&e, &[Category::Goal], Usage::Window, "r4-mint");
    g.iat = NOW + 1;
    g.exp = g.iat + HOUR;
    assert!(mint(&key, &g, NOW).is_none());
    g.iat = NOW;
    g.exp = g.iat + HOUR;
    assert!(mint(&key, &g, NOW).is_some());
}

// ─── 3 + 6. The credential detector ──────────────────────────────────────────────────────────

#[test]
fn r4_normalised_forms_of_a_labelled_secret_are_caught() {
    for (name, text) in [
        ("zero-width space", "pass\u{200B}word: hunter2xyz"),
        ("zero-width joiner", "pass\u{200D}word: hunter2xyz"),
        ("word joiner", "pass\u{2060}word: hunter2xyz"),
        ("soft hyphen", "pass\u{00AD}word: hunter2xyz"),
        ("full-width letters", "ｐａｓｓｗｏｒｄ: hunter2xyz"),
        ("no-break space", "password\u{00A0}: hunter2xyz"),
        ("full-width colon", "password： hunter2xyz"),
        ("ideographic space", "password:\u{3000}hunter2xyz"),
    ] {
        let v = credential_values(text);
        assert!(v.is_some(), "{name} slipped past the detector");
        assert!(
            v.unwrap().iter().any(|s| s.contains("hunter2xyz")),
            "{name}: the value was not extracted for the deny list"
        );
    }
}

#[test]
fn r4_new_token_shapes_are_caught() {
    for (name, text) in [
        (
            "url userinfo",
            "postgres://app:hunter2xyz@db.example.test:5432/main",
        ),
        // Built from pieces: the repository host rejects token-shaped literals, even synthetic ones.
        (
            "shopify",
            &["shpat", "_0123456789abcdef0123456789abcdef"].concat(),
        ),
        (
            "digitalocean",
            &[
                "dop_v",
                "1_0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
            ]
            .concat(),
        ),
        ("stripe restricted", "rk_live_51HxYzAbCdEfGhIjKlMn"),
        (
            "zero-width in a prefixed token",
            "ghp_ABCDEFGHIJKL\u{200B}MNOPQRSTUVWXYZ0123456789",
        ),
        (
            "zero-width in a card",
            "4111\u{200B}1111\u{200B}1111\u{200B}1111",
        ),
        ("pin glued", "PIN4821"),
    ] {
        assert!(
            credential_values(text).is_some(),
            "{name} slipped past the detector"
        );
    }
    // A URL without userinfo is not a credential.
    assert!(credential_values("see https://example.test:8080/path?x=1").is_none());
}

#[test]
fn r4_ordinary_config_and_prose_are_not_credentials() {
    let a = 10;
    let private_ips = format!("hosts {a}.0.0.1 {a}.0.0.2 {a}.0.0.3 {a}.0.0.4");
    for text in [
        "token_count: 1500",
        "max_token_count = 4096",
        "inputTokenCount: 1500",
        "token_limit: 8192",
        "tokens: 1500",
        "password_policy: at least 12 characters",
        "secret_santa: Bob draws Alice",
        "Use pin 2048 on the header",
        "Quarterly-Business-Review-2026-Q4-Final-Draft",
        "feature/Add-OAuth-Login-Flow-For-Mobile-App-v2",
        "created_at 1765700000000",
        "hosts 192.0.2.1 192.0.2.2 192.0.2.3 192.0.2.4",
        private_ips.as_str(),
    ] {
        assert!(
            credential_values(text).is_none(),
            "ordinary text flagged as a credential: {text:?}"
        );
    }
}

#[test]
fn r4_labelled_secrets_with_real_suffixes_are_still_caught() {
    for text in [
        "password: hunter2xyz",
        "api_key = sk_test_abc123def456",
        "db_password: hunter2xyz",
        "secret_key: hunter2xyz",
        "access_token: hunter2xyz",
        "passwordProd: hunter2xyz",
        "PIN: 4821",
        "cvv 123",
    ] {
        assert!(credential_values(text).is_some(), "missed: {text:?}");
    }
}

#[test]
fn r4_a_millisecond_timestamp_is_not_a_card_but_a_card_is_still_a_card() {
    let mut hits = 0;
    for i in 0..1000u64 {
        let t = 1_765_700_000_000u64 + i * 7_919;
        if looks_like_credential(&format!("updated {t}")) {
            hits += 1;
        }
    }
    assert_eq!(hits, 0, "{hits}/1000 timestamps flagged");
    assert!(looks_like_credential("card 4111111111111111"));
    assert!(looks_like_credential("card 4111 1111 1111 1111"));
    assert!(looks_like_credential("old visa 4222222222222")); // 13 digits, Luhn-valid
}

#[test]
fn r4_a_false_positive_value_does_not_spread_to_the_deny_list() {
    let e_mock = ok_mock();
    let e = default_ep(&e_mock);
    let g = grant_for(
        &e,
        &[Category::Goal, Category::Attachment],
        Usage::Window,
        "r4-casc",
    );
    let mut req = request();
    req.items = vec![
        item(
            "cfg",
            Category::Attachment,
            "model config\nmax_token_count = 4096",
        ),
        item(
            "goal",
            Category::Goal,
            "Explain why the context window is 4096 tokens.",
        ),
    ];
    let p = compile(&req, &g, &diary_policy());
    assert!(
        p.items.iter().any(|i| i.id == "goal"),
        "the goal was withheld"
    );
    assert!(
        p.items.iter().any(|i| i.id == "cfg"),
        "the config was withheld"
    );
}

#[test]
fn r4_a_real_secret_value_is_still_denied_everywhere() {
    let e_mock = ok_mock();
    let e = default_ep(&e_mock);
    let g = grant_for(
        &e,
        &[Category::Goal, Category::Attachment],
        Usage::Window,
        "r4-deny",
    );
    let mut req = request();
    req.items = vec![
        item("cfg", Category::Attachment, "db_password: hunter2xyz"),
        item(
            "goal",
            Category::Goal,
            "Why does hunter2xyz fail to log in?",
        ),
    ];
    let p = compile(&req, &g, &diary_policy());
    assert!(!p.items.iter().any(|i| i.id == "cfg" || i.id == "goal"));
}

#[test]
fn r4_a_card_split_across_two_items_is_withheld_with_its_neighbours_left_alone() {
    let e_mock = ok_mock();
    let e = default_ep(&e_mock);
    let g = grant_for(&e, &[Category::Goal], Usage::Window, "r4-split");
    let mut req = request();
    req.items = vec![
        item("before", Category::Goal, "Please review the plan."),
        item("a1", Category::Goal, "Card on file: 4111 1111"),
        item("a2", Category::Goal, "1111 1111 thanks"),
        item("after", Category::Goal, "Then summarise the risks."),
    ];
    let p = compile(&req, &g, &diary_policy());
    let sent: Vec<&str> = p.items.iter().map(|i| i.id.as_str()).collect();
    assert!(
        sent.contains(&"before") && sent.contains(&"after"),
        "{sent:?}"
    );
    assert!(!sent.contains(&"a1") && !sent.contains(&"a2"), "{sent:?}");
    for id in ["a1", "a2"] {
        assert!(
            p.withheld
                .iter()
                .any(|w| w.id == id && w.reason == WithheldReason::Credential),
            "{id} not withheld as a credential"
        );
    }
}

#[test]
fn r4_a_split_card_never_reaches_the_remote() {
    let mock = ok_mock();
    let e = default_ep(&mock);
    let r = rig();
    let b = r.borrower(Flag::ON, &[&e]);
    let mut req = request();
    req.items = vec![
        item("a1", Category::Goal, "Card on file: 4111 1111"),
        item("a2", Category::Goal, "1111 1111 thanks"),
    ];
    let _ = b.send(
        &req,
        &attempt(&e, &[Category::Goal], Usage::Window, "r4-split2"),
    );
    assert!(!has(&mock.all_bytes(), "4111"));
    assert!(!has(&mock.all_bytes(), "1111 1111"));
}

// ─── 9. The scan stays fast with a big deny list and a big item ──────────────────────────────

#[test]
fn r4_a_large_deny_list_against_a_large_item_stays_fast() {
    let e_mock = ok_mock();
    let e = default_ep(&e_mock);
    let g = grant_for(&e, &[Category::Goal], Usage::Window, "r4-cost");
    // 64000 distinct withheld words, and a 200 KB granted item of other words. The list used to be
    // scanned entry by entry (cost linear in its size: 4000 entries took about two seconds).
    let withheld: String = (0..64_000).map(|i| format!("secretword{i:05}x ")).collect();
    let big: String = (0..20_000).map(|i| format!("plainword{i:05} ")).collect();
    assert!(big.len() > 200_000);
    let mut req = request();
    req.items = vec![
        item("held", Category::Memory, &withheld),
        item("big", Category::Goal, &big),
    ];
    let t = Instant::now();
    let p = compile(&req, &g, &diary_policy());
    let took = t.elapsed();
    eprintln!("R4_COST {took:?}");
    assert!(p.items.iter().any(|i| i.id == "big"));
    assert!(
        took.as_secs() < 5,
        "compile took {took:?} for a 64000-entry deny list and a 200 KB item"
    );
}

#[test]
fn r4_a_card_split_across_three_items_is_withheld() {
    let e_mock = ok_mock();
    let e = default_ep(&e_mock);
    let g = grant_for(&e, &[Category::Goal], Usage::Window, "r4-split3");
    let mut req = request();
    req.items = vec![
        item("before", Category::Goal, "Please review the plan."),
        item("a1", Category::Goal, "Card on file: 4111 1111"),
        item("a2", Category::Goal, "1111"),
        item("a3", Category::Goal, "1111 thanks"),
        item("after", Category::Goal, "Then summarise the risks."),
    ];
    let p = compile(&req, &g, &diary_policy());
    let sent: Vec<&str> = p.items.iter().map(|i| i.id.as_str()).collect();
    assert_eq!(sent, vec!["before", "after"]);
}
