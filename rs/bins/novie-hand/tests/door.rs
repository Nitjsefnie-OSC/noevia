//! The program at its door: who gets in, and what it says and writes. No screen needed; that is `screen.rs`.
#![allow(clippy::unwrap_used, clippy::indexing_slicing, clippy::panic)]

mod common;

use common::phone::{Phone, Says, RIGHT};
use common::{Caller, Hand};
use screen_hand::wire::{FromHand, Over, ToHand};
use serde_json::json;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::time::{Duration, Instant};
use zeroize::Zeroizing;

fn hand() -> Hand {
    Hand::start(json!({}), None)
}

#[test]
fn it_shows_the_screens_certificate_and_a_new_challenge_each_time() {
    let h = hand();
    let (_a, first) = h.call();
    let (_b, second) = h.call();
    assert_ne!(first.challenge, second.challenge);
    assert_eq!(first.passkeys, std::slice::from_ref(&h.phone.id));
    assert_eq!(h.state(), "novie\n");
}

#[test]
fn without_the_passkey_nothing_opens() {
    let h = hand();
    for m in [
        ToHand::Pointer {
            x: 1,
            y: 1,
            buttons: 1,
        },
        ToHand::Text(Zeroizing::new("MARKER".into())),
        ToHand::StillHere,
        ToHand::GiveBack,
    ] {
        let (mut c, _) = h.call();
        c.say(&m);
        c.ends(Over::Bad);
    }
    // A stranger's passkey, an answer to another caller's challenge, and one that comes in the same breath as a click.
    let (mut c, offer) = h.call();
    let stranger = Phone::new(9);
    c.say(&ToHand::Answer(stranger.answer(&Says {
        challenge: offer.challenge,
        ..RIGHT
    })));
    c.ends(Over::Refused);
    let (mut c, offer) = h.call();
    c.say(&ToHand::Answer(h.phone.answer(&Says {
        challenge: offer.challenge,
        for_this: false,
        ..RIGHT
    })));
    c.ends(Over::Refused);
    let (_other, others) = h.call();
    let (mut c, _) = h.call();
    c.say(&h.answer(&others));
    c.ends(Over::Refused);
    let (mut c, _) = h.call();
    c.raw(&[9, 9, 9, 9]);
    c.ends(Over::Bad);
    let log = h.log();
    assert!(
        !log.contains("taken over") && !log.contains("MARKER"),
        "{log}"
    );
}

#[test]
fn the_right_passkey_gets_as_far_as_the_screen_and_only_once() {
    // There is no screen here, so that is what it says; the passkey was fine.
    let h = hand();
    let (mut c, offer) = h.call();
    let answer = h.answer(&offer);
    c.say(&answer);
    c.ends(Over::NoScreen);
    assert_eq!(h.state(), "novie\n");
    let (mut c, _) = h.call();
    c.say(&answer);
    c.ends(Over::Refused);
}

#[test]
fn four_callers_at_most_and_a_place_comes_free() {
    let h = hand();
    std::thread::sleep(Duration::from_millis(300)); // the start's own knock is over
    let mut open: Vec<_> = (0..4).map(|_| h.call()).collect();
    let mut fifth = TcpStream::connect(h.at).unwrap();
    fifth
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    // Sent away, not left waiting: that would be a time-out here.
    match fifth.read(&mut [0u8; 8]) {
        Ok(n) => assert_eq!(n, 0),
        Err(e) => assert_eq!(e.kind(), std::io::ErrorKind::ConnectionReset),
    }
    let (c, _) = open.pop().unwrap();
    c.cut();
    std::thread::sleep(Duration::from_millis(500));
    let _ = h.call();
}

#[test]
fn somebody_who_speaks_no_tls_or_too_slowly_is_sent_away() {
    let h = hand();
    let mut plain = TcpStream::connect(h.at).unwrap();
    plain
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    plain.write_all(b"RFB 003.008\n").unwrap();
    let mut said = Vec::new();
    let _ = plain.read_to_end(&mut said);
    assert!(!said.windows(3).any(|w| w == b"RFB"));

    let mut slow = TcpStream::connect(h.at).unwrap();
    let start = Instant::now();
    slow.set_read_timeout(Some(Duration::from_millis(500)))
        .unwrap();
    // The first bytes of a TLS greeting that never ends, one at a time.
    let mut greeting = [22u8, 3, 1, 2, 0, 1, 0, 1, 0xfc]
        .into_iter()
        .chain(std::iter::repeat(3));
    loop {
        if slow.write_all(&[greeting.next().unwrap()]).is_err() {
            break;
        }
        match slow.read(&mut [0u8; 8]) {
            Ok(0) => break,
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
            Err(_) => break,
        }
        assert!(start.elapsed() < Duration::from_secs(14), "still open");
    }
    assert!(start.elapsed() > Duration::from_secs(8));
    let _ = Caller::new(h.at);
}

#[test]
fn settings_cannot_make_a_hold_longer() {
    let h = Hand::start(
        json!({"idleMs": 999_999_999_u64, "longestMs": 999_999_999_u64}),
        None,
    );
    let out = h.once("check");
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(
        out.status.success() && text.contains("back after 300 s"),
        "{text}"
    );
}

#[test]
fn settings_that_are_not_right_are_named_and_nothing_starts() {
    let h = hand();
    let good: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(h.settings()).unwrap()).unwrap();
    let cases = [
        ("listen", json!("everywhere"), "settings"),
        ("cert", json!("/nowhere.pem"), "cert"),
        ("key", json!("/nowhere.pem"), "key"),
        ("origins", json!(["https://evil.test"]), "origins"),
        ("origins", json!([]), "origins"),
        ("passkeys", json!([]), "passkeys"),
        ("passkey", json!([]), "settings"), // misspelt
    ];
    for (name, value, word) in cases {
        let mut s = good.clone();
        s[name] = value;
        std::fs::write(h.settings(), s.to_string()).unwrap();
        let out = h.once("check");
        let why = String::from_utf8(out.stderr).unwrap();
        assert!(!out.status.success(), "{name}");
        assert!(
            why.starts_with(&format!("novie-hand: {word}")),
            "{name}: {why}"
        );
    }
}

#[test]
fn an_end_is_said_once_and_the_line_closes() {
    let h = hand();
    let (mut c, _) = h.call();
    c.say(&ToHand::GiveBack);
    assert_eq!(c.rest(), [FromHand::Over(Over::Bad)]);
}
