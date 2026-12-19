//! Round 5 (follow-up to #3932, T2 round-5 findings 1-5 and the nits): one test per fix, each
//! written to fail on the code of #3932. Synthetic, non-private values only.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

mod common;

use std::sync::Arc;
use std::time::Duration;

use common::*;

// ─── 1. The ledger directory is resolved once ────────────────────────────────────────────────

#[cfg(unix)]
#[test]
fn r5_a_repointed_directory_symlink_cannot_move_an_open_ledger() {
    let base = Scratch::new("r5-flip");
    let (d1, d2) = (base.file("rel1"), base.file("rel2"));
    std::fs::create_dir_all(&d1).unwrap();
    std::fs::create_dir_all(&d2).unwrap();
    let cur = base.file("current");
    std::os::unix::fs::symlink(&d1, &cur).unwrap();
    let path = cur.join("ledger.json");
    let mock = ok_mock();
    let e = default_ep(&mock);
    let a = Ledger::open(Arc::new(FileStore::new(&path))).unwrap();
    let g = grant_for(&e, &[Category::Goal], Usage::Once, "r5-flip");
    // The deploy flips `current` while the old worker runs.
    std::fs::remove_file(&cur).unwrap();
    std::os::unix::fs::symlink(&d2, &cur).unwrap();
    // The old worker keeps writing into the directory it locked, not into the new one.
    a.consume(&g, NOW + 1).unwrap();
    assert!(
        d1.join("ledger.json").exists(),
        "the owner stopped writing to its own directory"
    );
    assert!(
        !d2.join("ledger.json").exists(),
        "the owner wrote into the directory the symlink was repointed to"
    );
    // A new worker that opens the repointed path gets that directory's own ledger and file.
    let b = Ledger::open(Arc::new(FileStore::new(&path))).unwrap();
    b.revoke(Scope::Provider("other".into()), NOW + 2).unwrap();
    assert!(d2.join("ledger.json").exists());
    let a_file = std::fs::read_to_string(d1.join("ledger.json")).unwrap();
    assert!(!a_file.contains("other"), "the two owners share one file");
}

#[cfg(unix)]
#[test]
fn r5_a_ledger_whose_directory_was_replaced_stops_writing() {
    let base = Scratch::new("r5-swap");
    let d = base.file("data");
    std::fs::create_dir_all(&d).unwrap();
    let a = Ledger::open(Arc::new(FileStore::new(d.join("ledger.json")))).unwrap();
    a.revoke(Scope::Provider("one".into()), NOW).unwrap();
    // The directory is moved aside and a fresh one put in its place (another owner could lock it).
    std::fs::rename(&d, base.file("data.old")).unwrap();
    std::fs::create_dir_all(&d).unwrap();
    let r = a.revoke(Scope::Provider("two".into()), NOW + 1);
    assert!(
        matches!(r, Err(LedgerError::Persist)),
        "the ledger kept writing into a replaced directory: {r:?}"
    );
    assert!(!d.join("ledger.json").exists());
}

// ─── 2. The scan cost is bounded in the number and the lengths of the deny entries ───────────

#[test]
fn r5_many_distinct_entry_lengths_do_not_multiply_the_scan() {
    // Identifier-shaped withheld tokens of every length 8..=255, against a 990 KB granted item.
    let held: String = (8..=255usize)
        .map(|n| format!("Q9{} ", "z".repeat(n - 2)))
        .collect();
    let big: String = (0..90_000).map(|i| format!("word{i:06} ")).collect();
    let base = time_compile("one withheld line SYNTH-9", &big);
    let heavy = time_compile(&held, &big);
    eprintln!("R5_COST lengths heavy={heavy:?} base={base:?}");
    assert!(
        heavy < base * 20 + Duration::from_millis(300),
        "248 distinct lengths took {heavy:?}, a one-line deny list {base:?}"
    );
}

#[test]
fn r5_a_deny_list_over_the_byte_cap_refuses_the_send() {
    // Six withheld notes of about 700 KB each are over the list's 4 MiB cap.
    let e_mock = ok_mock();
    let e = default_ep(&e_mock);
    let g = grant_for(&e, &[Category::Goal], Usage::Window, "r5-cap");
    let mut req = request();
    req.items = vec![item("goal", Category::Goal, "Explain the plan.")];
    for k in 0..6u32 {
        // Lower-case words only: they add the whole text to the list, but no token entries.
        let text: String = (0..60_000u32)
            .map(|i| {
                let mut w = String::new();
                let mut n = i * 7 + k * 13 + 1;
                while n > 0 {
                    w.push(char::from(b'a' + u8::try_from(n % 26).unwrap()));
                    n /= 26;
                }
                format!("note{} ", w.repeat(2).replace(char::is_numeric, ""))
            })
            .collect();
        req.items
            .push(item(&format!("h{k}"), Category::Memory, &text));
    }
    let p = compile(&req, &g, &diary_policy());
    assert!(
        p.scan_incomplete(),
        "a deny list over the cap was used as if complete"
    );
}

// ─── 3. The detector catches credential fields by default ────────────────────────────────────

#[test]
fn r5_credential_labels_with_any_ending_are_caught_unless_the_ending_is_harmless() {
    let hex128: String = "9f8e7d6c5b4a3210".repeat(8);
    let rails = format!("secret_key_base: {hex128}");
    for text in [
        "password_confirmation: hunter2xyz",
        "passwordConfirmation: hunter2xyz",
        rails.as_str(),
        "PASSWORD_PRIMARY=hunter2xyz",
        "DB_PASSWORD_PRODUCTION=hunter2xyz",
        "password_1: hunter2xyz",
        "api_key_v2: hunter2xyz",
        "password_plain: hunter2xyz",
        "auth_token_local=hunter2xyz",
        "client_secret_current: hunter2xyz",
    ] {
        let v = credential_values(text);
        assert!(v.is_some(), "missed: {text:.40}");
        assert!(
            v.unwrap()
                .iter()
                .any(|s| s.contains("hunter2xyz") || s.len() == 128),
            "the value was not extracted: {text:.40}"
        );
    }
}

#[test]
fn r5_harmless_endings_still_void_the_label() {
    for text in [
        "token_count: 1500",
        "max_token_count = 4096",
        "token_limit: 8192",
        "password_policy: at least 12 characters",
        "password_min_length: 12",
        "secret_santa: Bob draws Alice",
        "token_type: Bearer",
        "password_file: /run/secrets/db",
        "api_key_name: deploy",
        "secret_id: 12345678",
    ] {
        assert!(credential_values(text).is_none(), "flagged: {text}");
    }
}

// ─── 4. The audit record counts what was written ─────────────────────────────────────────────

fn goal_attempt(e: &Endpoint, tag: &str) -> Attempt {
    attempt(e, &[Category::Goal], Usage::Window, tag)
}

fn first_decision(out: &Outcome) -> &Decision {
    match out {
        Outcome::Local { decisions, .. } | Outcome::Remote { decisions, .. } => {
            decisions.first().unwrap()
        }
    }
}

#[test]
fn r5_a_full_write_answered_503_or_429_is_logged_with_its_items() {
    for (name, behaviour) in [("503", Behaviour::Unavailable), ("429", Behaviour::Quota)] {
        let mock = MockRemote::start(behaviour).unwrap();
        let e = default_ep(&mock);
        let r = rig();
        let b = r.borrower(Flag::ON, &[&e]);
        let out = b.run(&request(), &[goal_attempt(&e, "r5-aud")], &Local::new());
        assert!(
            has(&mock.all_bytes(), M_GOAL),
            "{name}: the goal must be on the wire"
        );
        let d = first_decision(&out);
        assert!(
            d.sent_items > 0,
            "{name}: the goal left, the record says 0 items: {d:?}"
        );
    }
}

/// A transport whose write fails part-way, as a write that times out after some bytes went.
struct HalfWrite;
struct HalfConn;
impl Transport for HalfWrite {
    fn connect(&self, _: &std::net::SocketAddr) -> Result<Box<dyn Conn>, String> {
        Ok(Box::new(HalfConn))
    }
}
impl Conn for HalfConn {
    fn write_request(&mut self, _: &[u8]) -> Result<(), String> {
        Err("send deadline exceeded".into())
    }
    fn read_reply(&mut self) -> Result<(u16, String), String> {
        Err("never".into())
    }
}

#[test]
fn r5_a_write_that_failed_part_way_is_logged_with_its_items() {
    let mock = ok_mock();
    let e = default_ep(&mock);
    let r = rig();
    let b = r.borrower_via(r.ledger.clone(), &[&e], Arc::new(HalfWrite));
    let out = b.run(&request(), &[goal_attempt(&e, "r5-half")], &Local::new());
    let d = first_decision(&out);
    assert_eq!(d.verdict, "transport");
    assert!(
        d.sent_items > 0,
        "bytes may have left, the record says 0 items: {d:?}"
    );
}

#[test]
fn r5_a_refusal_before_the_write_is_still_logged_as_zero() {
    let mock = ok_mock();
    let e = default_ep(&mock);
    let r = rig();
    let off = r.borrower(Flag::OFF, &[&e]);
    let out = off.run(&request(), &[goal_attempt(&e, "r5-zero")], &Local::new());
    assert_eq!(first_decision(&out).sent_items, 0);
    assert_eq!(mock.request_count(), 0);
}

// ─── 5. False positives from the hex, dotted and webhook rules ───────────────────────────────

#[test]
fn r5_digest_like_names_and_ordinary_dotted_names_are_not_credentials() {
    let sha = "4b825dc642cb6eb9a060e54bf8d69288fbee4904";
    let cases = [
        format!("IMAGE_TAG={sha}"),
        format!("GIT_REF={sha}"),
        format!("BASE={sha}"),
        format!("SOURCE_VERSION={sha}"),
        format!("HEAD={sha}"),
        "from my_application_settings.models.UserProfileSerializerWithExtras import x".to_owned(),
        "orchestrator-service-prod.staging.internal-cluster-load-balancer".to_owned(),
        "Post to https://hooks.slack.com/services/... (see the docs)".to_owned(),
        [
            "Slack: hooks.sl",
            "ack.com/services/T000/B000/XXXX is a placeholder",
        ]
        .concat(),
    ];
    for text in &cases {
        assert!(credential_values(text).is_none(), "flagged: {text}");
    }
}

#[test]
fn r5_names_that_merely_contain_a_digest_word_are_still_checked() {
    let hex = "0a1b2c3d4e".repeat(5);
    for name in [
        "OIDC_SIGNING",
        "SUMO_KEY_RAW",
        "ANDROID_STORE_KEY",
        "SHAREDSECRET",
    ] {
        assert!(
            credential_values(&format!("{name}={hex}")).is_some(),
            "{name} was taken for a digest"
        );
    }
    // A real webhook and a real dotted bot token are still caught.
    let hook = [
        "https://hooks.sl",
        "ack.com/services/T0AAAAAAA/B0BBBBBBB/xYzAbCdEfGhIjKlMnOpQrStU",
    ]
    .concat();
    assert!(credential_values(&hook).is_some());
    let bot = [
        "MTIzNDU2Nzg5MDEy",
        "MzQ1Njc4.GaBcDe.aBcDeFgHiJkLmNoPqRsTuVwXyZ0123",
    ]
    .concat();
    assert!(credential_values(&bot).is_some());
}
