//! Round 6 (follow-up to #3934, T2 round-6 findings 1-5): one test per fix, each written to fail
//! on the code of #3934. Synthetic, non-private values only.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

mod common;

use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::Arc;
use std::time::{Duration, Instant};

use common::*;

fn loopback_endpoint(id: &str, addr: std::net::SocketAddr) -> Endpoint {
    Endpoint {
        id: id.into(),
        provider: "mockco".into(),
        intermediary: DIRECT.into(),
        model: "mock-large".into(),
        addr,
    }
}

// ─── 1. The last word of a label, and the value, decide ──────────────────────────────────────

#[test]
fn r6_a_label_ending_in_a_form_word_or_a_harmless_word_is_caught_when_the_value_is_not_a_setting() {
    let v = "Summer2024!x";
    let reset = "password_reset_url: https://app.example.test/reset?token=Kq7mWz2xLp9vRt4s";
    let cases = [
        format!("db_password_policy_value: {v}"),
        format!("password_field: {v}"),
        format!("passwordField = \"{v}\""),
        format!("password_input_field: {v}"),
        format!("password_label: {v}"),
        format!("password_hint: {v}"),
        format!("password_required: {v}"),
        format!("PASSWORD_FILE_CONTENT={v}"),
        format!("secret_name: {v}"),
        format!("api_key_id: {v}"),
        format!("client_secret_type: {v}"),
        format!("password_id_override: {v}"),
        format!("admin_password_max_secret: {v}"),
        format!("password_policy: {v}"),
        // The value is a plain word, which a setting also looks like: only the label's last word
        // can tell. `value` and `override` are not harmless endings, so the label stands.
        "db_password_policy_value: swordfish".to_owned(),
        "password_id_override: swordfish".to_owned(),
        reset.to_owned(),
    ];
    let missed: Vec<&String> = cases
        .iter()
        .filter(|c| credential_values(c).is_none())
        .collect();
    assert!(missed.is_empty(), "missed: {missed:?}");
}

#[test]
fn r6_the_extracted_value_is_the_secret() {
    // Under a harmless ending the value decides, so it is the value that is returned for the deny
    // list; `password_hint` has no harmless ending and is caught on the label alone.
    let v = credential_values("password_policy: Summer2024!x").unwrap();
    assert!(v.iter().any(|s| s == "Summer2024!x"), "{v:?}");
    let v = credential_values("password_hint: Summer2024!x").unwrap();
    assert!(v.iter().any(|s| s == "Summer2024!x"), "{v:?}");
}

#[test]
fn r6_a_harmless_ending_with_a_setting_value_is_still_not_a_credential() {
    for text in [
        "token_count: 1500",
        "max_token_count = 4096",
        "token_limit: 8192",
        "password_policy: at least 12 characters",
        "password_min_length: 12",
        "password_ttl: 90d",
        "secret_santa: Bob draws Alice",
        "token_type: Bearer",
        "token_type = \"bearer\"",
        "password_file: /run/secrets/db",
        "password_url: https://vault.example.test/db",
        "api_key_name: deploy",
        "secret_id: 12345678",
        "password_required: true",
    ] {
        assert!(credential_values(text).is_none(), "flagged: {text}");
    }
}

// ─── 2. The ledger writes relative to the directory it locked ────────────────────────────────

#[cfg(unix)]
#[test]
fn r6_a_directory_swapped_while_the_owner_writes_never_receives_a_snapshot() {
    use std::os::unix::fs::MetadataExt;
    use std::sync::atomic::{AtomicBool, Ordering};
    let base = Scratch::new("r6-race");
    let (d, spare, aside) = (base.file("data"), base.file("spare"), base.file("aside"));
    std::fs::create_dir_all(&d).unwrap();
    std::fs::create_dir_all(&spare).unwrap();
    let a = Arc::new(Ledger::open(Arc::new(FileStore::new(d.join("ledger.json")))).unwrap());
    let spare_ino = std::fs::metadata(&spare).unwrap().ino();
    let stop = Arc::new(AtomicBool::new(false));
    let (d2, s2, a2, st2) = (d.clone(), spare.clone(), aside.clone(), stop.clone());
    let swapper = std::thread::spawn(move || {
        while !st2.load(Ordering::Relaxed) {
            // the original out, the spare in, the spare out, the original back
            if std::fs::rename(&d2, &a2).is_ok() {
                let _ = std::fs::rename(&s2, &d2);
                std::thread::yield_now();
                let _ = std::fs::rename(&d2, &s2);
                let _ = std::fs::rename(&a2, &d2);
            }
        }
    });
    let t = Instant::now();
    let mut i = 0u64;
    while t.elapsed() < Duration::from_secs(3) {
        i += 1;
        let _ = a.revoke(Scope::Provider(format!("racemark{i}")), NOW);
    }
    stop.store(true, Ordering::Relaxed);
    swapper.join().unwrap();
    // The spare directory, wherever it ended up, was never locked: no snapshot of A may be in it.
    for cand in [&d, &spare, &aside] {
        if std::fs::metadata(cand).is_ok_and(|m| m.ino() == spare_ino) {
            let text = std::fs::read_to_string(cand.join("ledger.json")).unwrap_or_default();
            assert!(
                !text.contains("racemark"),
                "a snapshot landed in an unlocked directory"
            );
        }
    }
}

#[cfg(unix)]
#[test]
fn r6_a_renamed_directory_keeps_the_owners_state_in_the_directory_it_locked() {
    // The owner's writes, if they succeed at all, go to the directory it locked, wherever its
    // name has gone, and never to a fresh directory now at the old name.
    let base = Scratch::new("r6-moved");
    let d = base.file("data");
    std::fs::create_dir_all(&d).unwrap();
    let a = Ledger::open(Arc::new(FileStore::new(d.join("ledger.json")))).unwrap();
    a.revoke(Scope::Provider("before".into()), NOW).unwrap();
    std::fs::rename(&d, base.file("moved")).unwrap();
    std::fs::create_dir_all(&d).unwrap();
    let _ = a.revoke(Scope::Provider("after".into()), NOW + 1);
    assert!(
        !d.join("ledger.json").exists(),
        "a write reached the fresh directory"
    );
    let moved = std::fs::read_to_string(base.file("moved").join("ledger.json")).unwrap();
    assert!(moved.contains("before"));
}

// ─── 3. The reply stops at Content-Length ────────────────────────────────────────────────────

#[test]
fn r6_a_complete_reply_on_an_open_socket_is_returned_without_waiting_for_the_close() {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = l.local_addr().unwrap();
    std::thread::spawn(move || {
        let (mut s, _) = l.accept().unwrap();
        let mut buf = [0u8; 65536];
        let _ = s.read(&mut buf);
        let body = r#"{"text":"ok","tool_calls":[]}"#;
        let _ = write!(
            s,
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
            body.len(),
            body
        );
        std::thread::sleep(Duration::from_secs(40)); // does not close
    });
    let e = loopback_endpoint("ep-keepalive", addr);
    let r = rig();
    let b = r.borrower(Flag::ON, &[&e]);
    let t = Instant::now();
    let res = b.send(
        &request(),
        &attempt(&e, &[Category::Goal], Usage::Window, "r6-ka"),
    );
    assert_eq!(res.unwrap().text, "ok");
    assert!(
        t.elapsed() < Duration::from_secs(5),
        "took {:?}",
        t.elapsed()
    );
}

// ─── 4. One time budget for the whole run ────────────────────────────────────────────────────

#[test]
fn r6_a_run_has_one_time_budget_for_all_its_attempts() {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = l.local_addr().unwrap();
    std::thread::spawn(move || {
        // Every connection reads the request and never answers.
        while let Ok((mut s, _)) = l.accept() {
            std::thread::spawn(move || {
                let mut buf = [0u8; 65536];
                let _ = s.read(&mut buf);
                std::thread::sleep(Duration::from_secs(60));
            });
        }
    });
    let eps: Vec<Endpoint> = (0..3)
        .map(|k| loopback_endpoint(&format!("ep-silent-{k}"), addr))
        .collect();
    let r = rig();
    let b = r
        .borrower(Flag::ON, &eps.iter().collect::<Vec<_>>())
        .with_run_budget(Duration::from_secs(2));
    let attempts: Vec<Attempt> = eps
        .iter()
        .enumerate()
        .map(|(k, e)| attempt(e, &[Category::Goal], Usage::Window, &format!("r6-run-{k}")))
        .collect();
    let t = Instant::now();
    let out = b.run(&request(), &attempts, &Local::new());
    assert!(
        t.elapsed() < Duration::from_secs(6),
        "the run took {:?}",
        t.elapsed()
    );
    let Outcome::Local {
        decisions, reason, ..
    } = out
    else {
        panic!("a silent remote cannot have answered");
    };
    let seen: Vec<(&str, bool)> = decisions
        .iter()
        .map(|d| (d.verdict.as_str(), d.sent_items > 0))
        .collect();
    assert_eq!(
        seen,
        vec![
            ("transport", true),
            ("run_deadline", false),
            ("run_deadline", false)
        ]
    );
    assert_eq!(reason, "run_deadline");
}

// ─── 5. Hex values under reference names ─────────────────────────────────────────────────────

#[test]
fn r6_a_long_hex_value_under_a_reference_name_is_a_key() {
    let hex128 = "0a1b2c3d4e5f60718293a4b5c6d7e8f9".repeat(4);
    for name in [
        "SIGNING_BASE",
        "KEY_VERSION",
        "BASE",
        "IMAGE_TAG",
        "BUILD_ID",
        "GIT_REF",
    ] {
        assert!(
            credential_values(&format!("{name}={hex128}")).is_some(),
            "{name}=<128 hex> was taken for a git id"
        );
    }
}

#[test]
fn r6_git_and_sha256_ids_under_reference_names_and_any_digest_under_digest_names_pass() {
    let sha1 = "4b825dc642cb6eb9a060e54bf8d69288fbee4904";
    let sha256 = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";
    let hex128 = "0a1b2c3d4e5f60718293a4b5c6d7e8f9".repeat(4);
    for text in [
        format!("IMAGE_TAG={sha1}"),
        format!("GIT_REF={sha256}"),
        format!("BASE={sha1}"),
        format!("SOURCE_VERSION={sha1}"),
        format!("FILE_CHECKSUM={hex128}"),
        format!("IMAGE_DIGEST={sha256}"),
        format!("COMMIT_SHA512={hex128}"),
    ] {
        assert!(credential_values(&text).is_none(), "flagged: {text:.40}");
    }
}

// ─── A flagged short number does not spread to the deny list (checked by mutation in round 6) ──

#[test]
fn r6_a_flagged_short_number_does_not_withhold_other_items_that_say_it() {
    let e_mock = ok_mock();
    let e = default_ep(&e_mock);
    let g = grant_for(
        &e,
        &[Category::Goal, Category::Attachment],
        Usage::Window,
        "r6-short",
    );
    let mut req = request();
    req.items = vec![
        item("cfg", Category::Attachment, "service PIN: 4096"),
        item(
            "goal",
            Category::Goal,
            "Explain why the context window is 4096 tokens.",
        ),
    ];
    let p = compile(&req, &g, &diary_policy());
    assert!(
        p.withheld
            .iter()
            .any(|w| w.id == "cfg" && w.reason == WithheldReason::Credential),
        "the PIN line must be withheld"
    );
    assert!(
        p.items.iter().any(|i| i.id == "goal"),
        "the goal was withheld because it says 4096"
    );
}

// ─── Another name for the ledger file, in another directory (its own lock) ───────────────────

#[cfg(unix)]
#[test]
fn r6_a_hard_link_to_the_ledger_from_another_directory_is_refused() {
    let base = Scratch::new("r6-hard");
    let (da, db) = (base.file("a"), base.file("b"));
    std::fs::create_dir_all(&da).unwrap();
    std::fs::create_dir_all(&db).unwrap();
    {
        let l = Ledger::open(Arc::new(FileStore::new(da.join("ledger.json")))).unwrap();
        l.revoke(Scope::Provider("nobody".into()), NOW).unwrap();
    } // closed: only the second name is the problem
    std::fs::hard_link(da.join("ledger.json"), db.join("alias.json")).unwrap();
    assert!(
        Ledger::open(Arc::new(FileStore::new(db.join("alias.json")))).is_err(),
        "a hard link from another directory was accepted as a ledger"
    );
}

#[cfg(unix)]
#[test]
fn r6_a_symlink_to_the_ledger_from_another_directory_is_refused() {
    let base = Scratch::new("r6-sym");
    let (da, db) = (base.file("a"), base.file("b"));
    std::fs::create_dir_all(&da).unwrap();
    std::fs::create_dir_all(&db).unwrap();
    {
        let l = Ledger::open(Arc::new(FileStore::new(da.join("ledger.json")))).unwrap();
        l.revoke(Scope::Provider("nobody".into()), NOW).unwrap();
    }
    std::os::unix::fs::symlink(da.join("ledger.json"), db.join("alias.json")).unwrap();
    assert!(
        Ledger::open(Arc::new(FileStore::new(db.join("alias.json")))).is_err(),
        "a symlink from another directory was accepted as a ledger"
    );
}
