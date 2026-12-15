//! Independent T2 review of #3924 at 7a2b877c: attack probes beyond the PR's tests. Each test
//! asserts the SECURE / expected behaviour; a failure is a finding. Synthetic data only.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

mod common;

use std::sync::Arc;

use common::*;

fn once(e: &Endpoint, tag: &str) -> BorrowGrant {
    grant_for(e, &[Category::Goal], Usage::Once, tag)
}

// ─── Flock: two names for one ledger ──────────────────────────────────────────────────────────

#[test]
fn p_lock_symlink_alias_is_refused() {
    let dir = Scratch::new("p-sym");
    let real = dir.file("ledger.json");
    let alias = dir.file("alias.json");
    let mock = ok_mock();
    let e = default_ep(&mock);
    let la = Ledger::open(Arc::new(FileStore::new(&real))).unwrap();
    la.revoke(Scope::Provider("nobody".into()), NOW).unwrap(); // the file now exists
    std::os::unix::fs::symlink(&real, &alias).unwrap();
    let lb = Ledger::open(Arc::new(FileStore::new(&alias)));
    let second_open_ok = lb.is_ok();
    let mut double = false;
    if let Ok(lb) = lb {
        let g = once(&e, "p-sym");
        let a = la.consume(&g, NOW + 1);
        let b = lb.consume(&g, NOW + 2);
        double = a.is_ok() && b.is_ok();
        eprintln!(
            "P_SYM a={a:?} b={b:?} alias_is_symlink_after={}",
            std::fs::symlink_metadata(&alias)
                .unwrap()
                .file_type()
                .is_symlink()
        );
    }
    assert!(
        !second_open_ok,
        "second open via a symlink alias was allowed; double-spend={double}"
    );
}

#[test]
fn p_lock_hardlink_alias_is_refused() {
    let dir = Scratch::new("p-hard");
    let real = dir.file("ledger.json");
    let alias = dir.file("hard.json");
    let la = Ledger::open(Arc::new(FileStore::new(&real))).unwrap();
    la.revoke(Scope::Provider("nobody".into()), NOW).unwrap();
    std::fs::hard_link(&real, &alias).unwrap();
    let lb = Ledger::open(Arc::new(FileStore::new(&alias)));
    assert!(lb.is_err(), "second open via a hard link was allowed");
}

#[test]
fn p_lock_other_path_spellings_are_refused() {
    let dir = Scratch::new("p-spell");
    std::fs::create_dir_all(dir.file("sub")).unwrap();
    let real = dir.file("ledger.json");
    let _la = Ledger::open(Arc::new(FileStore::new(&real))).unwrap();
    for p in [
        dir.0.join(".").join("ledger.json"),
        dir.0.join("sub").join("..").join("ledger.json"),
    ] {
        assert!(
            Ledger::open(Arc::new(FileStore::new(&p))).is_err(),
            "{p:?} opened twice"
        );
    }
    // A symlinked directory.
    let ldir = std::env::temp_dir().join(format!("bi-p-ldir-{}", std::process::id()));
    let _ = std::fs::remove_file(&ldir);
    std::os::unix::fs::symlink(&dir.0, &ldir).unwrap();
    let r = Ledger::open(Arc::new(FileStore::new(ldir.join("ledger.json"))));
    let _ = std::fs::remove_file(&ldir);
    assert!(r.is_err(), "opened twice through a symlinked directory");
}

#[test]
fn p_lock_stale_lock_file_does_not_block() {
    let dir = Scratch::new("p-stale");
    let real = dir.file("ledger.json");
    std::fs::write(dir.file("ledger.json.lock"), b"pid 12345 stale").unwrap();
    assert!(Ledger::open(Arc::new(FileStore::new(&real))).is_ok());
}

#[test]
fn p_lock_deleted_lock_file_lets_a_second_owner_in() {
    // There is no lock file to delete any more (the lock is on the directory), and removing a
    // stale-looking sibling must not let a second owner in.
    let dir = Scratch::new("p-del");
    let real = dir.file("ledger.json");
    let _la = Ledger::open(Arc::new(FileStore::new(&real))).unwrap();
    let _ = std::fs::remove_file(dir.file("ledger.json.lock"));
    let lb = Ledger::open(Arc::new(FileStore::new(&real)));
    assert!(
        lb.is_err(),
        "a second owner got in after the .lock file was deleted"
    );
}

#[test]
fn p_lock_unwritable_dir_fails_closed() {
    use std::os::unix::fs::PermissionsExt;
    let dir = Scratch::new("p-ro");
    let real = dir.file("ledger.json");
    std::fs::write(&real, Ledger::new().snapshot()).unwrap();
    std::fs::set_permissions(&dir.0, std::fs::Permissions::from_mode(0o500)).unwrap();
    let r = Ledger::open(Arc::new(FileStore::new(&real)));
    std::fs::set_permissions(&dir.0, std::fs::Permissions::from_mode(0o700)).unwrap();
    eprintln!("P_RO {:?}", r.as_ref().err());
    assert!(r.is_err());
}

// ─── Clock ────────────────────────────────────────────────────────────────────────────────────

#[test]
fn p_a_revoke_with_a_forward_clock_glitch_does_not_brick_the_ledger() {
    let dir = Scratch::new("p-rvk-glitch");
    let path = dir.file("ledger.json");
    let mock = ok_mock();
    let e = default_ep(&mock);
    let r = rig();
    {
        let l = Ledger::open(Arc::new(FileStore::new(&path))).unwrap();
        // The owner clicks "revoke provider X" while the clock reads 10 years ahead.
        l.revoke(Scope::Provider("other".into()), NOW + 10 * 365 * 24 * HOUR)
            .unwrap();
    }
    let reopened = Arc::new(Ledger::open(Arc::new(FileStore::new(&path))).unwrap());
    let b = r.borrower_with(Flag::ON, diary_policy(), reopened, &[&e]);
    let res = b.send(
        &request(),
        &attempt(&e, &[Category::Goal], Usage::Window, "p-fresh"),
    );
    assert!(
        res.is_ok(),
        "one revoke at a bogus time bricks the ledger, across restarts: {res:?}"
    );
}

#[test]
fn p_iat_at_mint_limit_escapes_revoke_when_minter_clock_is_1ms_ahead() {
    // Mint used to allow iat = minter_now + skew, which a revoke at the ledger's earlier time did
    // not cover. Mint now refuses an iat later than its own now, so such a grant cannot exist.
    // (A skewed minter still issues iat = its own now, which the revoke's skew allowance covers.)
    let mock = ok_mock();
    let e = default_ep(&mock);
    let key = BorrowKey::from_bytes(KEY);
    let ledger = Ledger::new();
    let mut g = grant_for(&e, &[Category::Goal], Usage::Window, "p-skew");
    let minter_now = NOW + 2; // minter clock 2 ms ahead of the ledger host
    g.iat = minter_now + MAX_CLOCK_SKEW_MS;
    g.exp = g.iat + HOUR;
    assert!(
        mint(&key, &g, minter_now).is_none(),
        "mint issued an iat ahead of its own clock"
    );
    g.iat = minter_now;
    g.exp = g.iat + HOUR;
    assert!(mint(&key, &g, minter_now).is_some());
    ledger.revoke(Scope::All, NOW + 1).unwrap(); // 1 ms (real time) after the mint
    let later = g.iat + 1;
    assert_eq!(
        ledger.consume(&g, later),
        Err(LedgerError::Revoked),
        "grant minted before revoke-all escaped it"
    );
}

#[test]
fn p_legit_iat_now_with_minter_skew_is_covered() {
    // The normal case: iat = minter_now, minter ahead by < skew. Must be covered.
    let mock = ok_mock();
    let e = default_ep(&mock);
    let ledger = Ledger::new();
    let mut g = grant_for(&e, &[Category::Goal], Usage::Window, "p-skew2");
    g.iat = NOW + MAX_CLOCK_SKEW_MS - 1;
    g.exp = g.iat + HOUR;
    ledger.revoke(Scope::All, NOW).unwrap();
    assert_eq!(ledger.consume(&g, g.iat + 1), Err(LedgerError::Revoked));
}

// ─── Diary id ─────────────────────────────────────────────────────────────────────────────────

#[test]
fn p_diary_id_with_trailing_newline_is_refused_not_silently_off() {
    // A host that reads the id from a file or env var and keeps the newline.
    let mock = ok_mock();
    let e = default_ep(&mock);
    let r = rig();
    let b = r.borrower_with(Flag::ON, Policy::new("proj-1\n"), r.ledger.clone(), &[&e]);
    let a = attempt(&e, &[Category::Goal], Usage::Window, "p-nl");
    let res = b.send(&request(), &a);
    assert!(
        res.is_err(),
        "Diary id 'proj-1\\n' silently disabled the rule; grant for proj-1 sent"
    );
}

#[test]
fn p_diary_id_unicode_case_variant_of_item_project() {
    // Item from the Diary project under a Unicode-folded spelling: grant names the same spelling.
    // Grant.project must be a plain identifier, so this can only be an ASCII variant; check that.
    let mock = ok_mock();
    let e = default_ep(&mock);
    let r = rig();
    let b = r.borrower_with(Flag::ON, Policy::new("proj-1"), r.ledger.clone(), &[&e]);
    let mut g = grant_for(&e, &[Category::Goal], Usage::Window, "p-uni");
    g.project = "ＰＲＯＪ-1".into(); // full-width
    let k = BorrowKey::from_bytes(KEY);
    assert!(
        mint(&k, &g, NOW).is_none(),
        "a non-ASCII project id was minted"
    );
    let _ = b;
}

// ─── Detector: bypasses ───────────────────────────────────────────────────────────────────────

#[test]
fn p_detector_bypasses() {
    let ghp = "ghp_ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789";
    let cases: Vec<(&str, String)> = vec![
        ("zwsp in label", "pass\u{200B}word: hunter2xyz".into()),
        (
            "soft hyphen in label",
            "pass\u{00AD}word: hunter2xyz".into(),
        ),
        (
            "zwsp in ghp token",
            format!("{}\u{200B}{}", &ghp[..12], &ghp[12..]),
        ),
        ("full-width label", "ｐａｓｓｗｏｒｄ: hunter2xyz".into()),
        ("nbsp before colon", "password\u{00A0}: hunter2xyz".into()),
        ("full-width colon", "password： hunter2xyz".into()),
        (
            "url userinfo",
            "postgres://app:hunter2xyz@db.example.test:5432/main".into(),
        ),
        (
            "shopify hex",
            ["shpat", "_0123456789abcdef0123456789abcdef"].concat(),
        ),
        (
            "digitalocean hex",
            [
                "dop_v",
                "1_0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
            ]
            .concat(),
        ),
        ("stripe restricted", "rk_live_51HxYzAbCdEfGhIjKlMn".into()),
        (
            "slack webhook",
            [
                "https://hooks.sl",
                "ack.com/services/T0AAAAAAA/B0BBBBBBB/xYzAbCdEfGhIjKlMnOpQrStU",
            ]
            .concat(),
        ),
        (
            "discord bot token",
            [
                "MTIzNDU2Nzg5MDEy",
                "MzQ1Njc4.GaBcDe.aBcDeFgHiJkLmNoPqRsTuVwXyZ0123",
            ]
            .concat(),
        ),
        (
            "40-hex lowercase",
            "export GH=0123456789abcdef0123456789abcdef01234567".into(),
        ),
        (
            "zwsp in card",
            "4111\u{200B}1111\u{200B}1111\u{200B}1111".into(),
        ),
        ("card with dots in 4-4-4-4", "4111.1111.1111.1111".into()),
        ("PIN no sep", "PIN4821".into()),
    ];
    let mut missed = Vec::new();
    for (name, text) in &cases {
        let hit = looks_like_credential(text);
        eprintln!("P_BYPASS {name:28} detected={hit}");
        if !hit {
            missed.push(*name);
        }
    }
    assert!(missed.is_empty(), "missed: {missed:?}");
}

#[test]
fn p_credential_split_across_two_granted_items_is_sent() {
    let mock = ok_mock();
    let e = default_ep(&mock);
    let r = rig();
    let b = r.borrower(Flag::ON, &[&e]);
    let mut req = request();
    req.items = vec![
        item("a1", Category::Goal, "Card on file: 4111 1111"),
        item("a2", Category::Goal, "1111 1111 thanks"),
    ];
    let res = b.send(
        &req,
        &attempt(&e, &[Category::Goal], Usage::Window, "p-split"),
    );
    let sent = mock.request_count();
    assert!(
        res.is_err() || sent == 0,
        "a card split across two items reached the remote"
    );
}

// ─── Detector: false positives on ordinary text ───────────────────────────────────────────────

#[test]
fn p_detector_false_positives() {
    let cases = [
        ("token_count", "token_count: 1500"),
        ("max_token_count", "max_token_count = 4096"),
        ("TokenCount camel", "inputTokenCount: 1500"),
        ("token_limit", "token_limit: 8192"),
        ("password_policy", "password_policy: at least 12 characters"),
        ("secret_santa", "secret_santa: Bob draws Alice"),
        ("pin board", "Use pin 2048 on the header"),
        (
            "title-case hyphen slug",
            "Quarterly-Business-Review-2026-Q4-Final-Draft",
        ),
        (
            "branch name",
            "feature/Add-OAuth-Login-Flow-For-Mobile-App-v2",
        ),
        ("ms timestamp", "created_at 1765700000000"),
        ("phone list", "call 555 0100 or 555 0199 or 555 0142"),
        ("isbn", "ISBN 978-3-16-148410-0"),
        ("version list", "deps 1.2.3 4.5.6 7.8.9 10.11.12"),
        ("date list", "2026-12-14 2026-12-15 2026-12-16"),
    ];
    let mut fp = Vec::new();
    for (name, text) in cases {
        let v = credential_values(text);
        eprintln!("P_FP {name:24} flagged={} values={:?}", v.is_some(), v);
        if v.is_some() {
            fp.push(name);
        }
    }
    assert!(fp.is_empty(), "false positives: {fp:?}");
}

#[test]
fn p_ms_timestamp_false_positive_rate() {
    let mut hits = 0;
    let n = 2000;
    for i in 0..n {
        let t = 1_765_700_000_000u64 + i * 7_919;
        if looks_like_credential(&format!("updated {t}")) {
            hits += 1;
        }
    }
    eprintln!("P_TS {hits}/{n} 13-digit ms timestamps flagged as a card");
    assert!(hits * 100 / n < 2, "{hits}/{n} timestamps flagged");
}

#[test]
fn p_false_positive_value_cascades_to_other_items() {
    // One config line flagged as a credential puts its value ("4096") on the deny list; every
    // granted item that mentions 4096 is then withheld.
    let e_mock = ok_mock();
    let e = default_ep(&e_mock);
    let g = grant_for(
        &e,
        &[Category::Goal, Category::Attachment],
        Usage::Window,
        "p-casc",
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
    eprintln!(
        "P_CASC sent={:?} withheld={:?}",
        p.items.iter().map(|i| i.id.clone()).collect::<Vec<_>>(),
        p.withheld
            .iter()
            .map(|w| (w.id.clone(), w.reason.as_str()))
            .collect::<Vec<_>>()
    );
    assert!(
        p.items.iter().any(|i| i.id == "goal"),
        "the goal was withheld because it says 4096"
    );
}
