//! The hand's rules with made-up passkeys and a made-up clock.
#![allow(clippy::unwrap_used, clippy::indexing_slicing, clippy::panic)]

mod phone;

use phone::{Phone, Says, CHALLENGE, ORIGIN, RIGHT, RP};
use screen_hand::keyring::{Entry, Keyring};
use screen_hand::visit::{Do, Times, Visit};
use screen_hand::wire::{Over, ToHand};
use std::time::{Duration, Instant};
use zeroize::Zeroizing;

const TOUCH: ToHand = ToHand::Pointer {
    x: 10,
    y: 20,
    buttons: 1,
};

fn ring(entries: &[Entry]) -> Keyring {
    Keyring::new(RP, &[ORIGIN.into()], entries).unwrap()
}

fn secs(n: u64) -> Duration {
    Duration::from_secs(n)
}

/// A hold that began at the returned moment.
fn held<'a>(ring: &'a Keyring, phone: &Phone) -> (Visit<'a>, Instant) {
    let now = Instant::now();
    let mut v = Visit::new(ring, Times::default(), CHALLENGE, now);
    assert_eq!(v.hear(ToHand::Answer(phone.answer(&RIGHT)), now), Do::Begin);
    (v, now)
}

#[test]
fn his_passkey_opens_it_and_then_his_touches_arrive() {
    let phone = Phone::new(1);
    let ring = ring(&[phone.entry(0)]);
    let (mut v, now) = held(&ring, &phone);
    assert_eq!(
        v.hear(TOUCH, now),
        Do::Pointer {
            x: 10,
            y: 20,
            buttons: 1
        }
    );
    let key = ToHand::Key {
        sym: 65,
        down: true,
    };
    assert_eq!(
        v.hear(key, now),
        Do::Key {
            sym: 65,
            down: true
        }
    );
    let text = Zeroizing::new("made up".to_owned());
    assert_eq!(v.hear(ToHand::Text(text.clone()), now), Do::Type(text));
    assert_eq!(v.hear(ToHand::StillHere, now), Do::Nothing);
    assert_eq!(v.hear(ToHand::GiveBack, now), Do::End(Over::GaveBack));
}

#[test]
fn the_offer_names_the_challenge_the_address_and_the_passkeys() {
    let (a, b) = (Phone::new(1), Phone::new(2));
    let ring = ring(&[a.entry(0), b.entry(0)]);
    let v = Visit::new(&ring, Times::default(), CHALLENGE, Instant::now());
    let o = v.offer();
    assert_eq!((o.challenge, o.rp_id.as_str()), (CHALLENGE, RP));
    assert_eq!(o.passkeys, [a.id, b.id]);
}

#[test]
fn nothing_but_exactly_his_passkey_opens_it() {
    let (phone, stranger) = (Phone::new(1), Phone::new(9));
    // A stranger's key under his passkey's name.
    let forged = Phone {
        id: phone.id.clone(),
        ..Phone::new(9)
    };
    let ring = ring(&[phone.entry(5)]);
    let ok = Says {
        counter: 6,
        ..RIGHT
    };
    let with = |change: fn(&mut Says)| {
        let mut s = ok.clone();
        change(&mut s);
        ToHand::Answer(phone.answer(&s))
    };
    let cut = |field: &str| {
        let mut v: serde_json::Value = serde_json::from_str(&phone.answer(&ok)).unwrap();
        v["response"].as_object_mut().unwrap().remove(field);
        ToHand::Answer(v.to_string())
    };
    let wrong = [
        (
            "a passkey it doesn't know",
            ToHand::Answer(stranger.answer(&ok)),
        ),
        (
            "another key under his id",
            ToHand::Answer(forged.answer(&ok)),
        ),
        ("another challenge", with(|s| s.challenge = [43; 32])),
        ("the bare bytes", with(|s| s.for_this = false)),
        ("another address", with(|s| s.origin = "https://evil.test")),
        (
            "the same name without TLS",
            with(|s| s.origin = "http://app.example.test"),
        ),
        ("another rpId", with(|s| s.rp = "example.test")),
        ("present, but not verified", with(|s| s.flags = 0x01)),
        ("verified, but not present", with(|s| s.flags = 0x04)),
        ("a counter that went back", with(|s| s.counter = 5)),
        ("a registration", with(|s| s.kind = "webauthn.create")),
        ("no signature", cut("signature")),
        ("no client data", cut("clientDataJSON")),
        ("no JSON", ToHand::Answer("yes".into())),
        ("nothing in it", ToHand::Answer("{}".into())),
    ];
    let now = Instant::now();
    for (what, answer) in wrong {
        let mut v = Visit::new(&ring, Times::default(), CHALLENGE, now);
        assert_eq!(v.hear(answer, now), Do::End(Over::Refused), "{what}");
        // One try: the right one comes too late now.
        assert_eq!(
            v.hear(ToHand::Answer(phone.answer(&ok)), now),
            Do::End(Over::Bad),
            "{what}: again"
        );
    }
    let mut v = Visit::new(&ring, Times::default(), CHALLENGE, now);
    assert_eq!(
        v.hear(ToHand::Answer(phone.answer(&ok)), now),
        Do::Begin,
        "the list is fine"
    );
    // The same answer once more, at another visit with (impossible) the same challenge: the counter knows it.
    let mut v = Visit::new(&ring, Times::default(), CHALLENGE, now);
    assert_eq!(
        v.hear(ToHand::Answer(phone.answer(&ok)), now),
        Do::End(Over::Refused)
    );
}

#[test]
fn an_answer_from_one_visit_is_worth_nothing_at_another() {
    let phone = Phone::new(1);
    let ring = ring(&[phone.entry(0)]);
    let now = Instant::now();
    let mut other = Visit::new(&ring, Times::default(), [1; 32], now);
    assert_eq!(
        other.hear(ToHand::Answer(phone.answer(&RIGHT)), now),
        Do::End(Over::Refused)
    );
}

#[test]
fn before_the_passkey_nothing_counts() {
    let phone = Phone::new(1);
    let ring = ring(&[phone.entry(0)]);
    let now = Instant::now();
    for m in [
        TOUCH,
        ToHand::Key {
            sym: 65,
            down: true,
        },
        ToHand::Text(Zeroizing::new("x".into())),
        ToHand::StillHere,
        ToHand::GiveBack,
    ] {
        let mut v = Visit::new(&ring, Times::default(), CHALLENGE, now);
        assert_eq!(v.hear(m, now), Do::End(Over::Bad));
    }
    let mut v = Visit::new(&ring, Times::default(), CHALLENGE, now);
    assert_eq!(v.look(now + secs(119)), Do::Nothing);
    assert_eq!(v.look(now + secs(120)), Do::End(Over::Late));
    assert_eq!(
        v.hear(ToHand::Answer(phone.answer(&RIGHT)), now + secs(120)),
        Do::End(Over::Late)
    );
}

#[test]
fn a_second_answer_ends_it() {
    let phone = Phone::new(1);
    let ring = ring(&[phone.entry(0)]);
    let (mut v, now) = held(&ring, &phone);
    assert_eq!(
        v.hear(ToHand::Answer(phone.answer(&RIGHT)), now),
        Do::End(Over::Bad)
    );
}

#[test]
fn five_minutes_without_a_touch_and_it_goes_back() {
    let phone = Phone::new(1);
    let ring = ring(&[phone.entry(0)]);
    let (mut v, start) = held(&ring, &phone);
    let mut now = start;
    // A touch at 4:00 starts the five minutes again.
    for s in (5..=240).step_by(5) {
        now = start + secs(s);
        assert_eq!(v.hear(ToHand::StillHere, now), Do::Nothing, "{s}");
        assert_eq!(v.look(now), Do::Nothing, "{s}");
    }
    assert!(matches!(v.hear(TOUCH, now), Do::Pointer { .. }));
    let touched = now;
    let mut said = Vec::new();
    // "Still here" keeps coming and doesn't help.
    for s in 1..300 {
        now = touched + secs(s);
        assert_eq!(v.hear(ToHand::StillHere, now), Do::Nothing);
        match v.look(now) {
            Do::Nothing => {}
            other => said.push((s, other)),
        }
    }
    assert_eq!(said, [(270, Do::Warn(30))]);
    assert_eq!(v.look(touched + secs(300)), Do::End(Over::Idle));
    // Also when nobody looked: the touch itself comes too late.
    assert_eq!(v.hear(TOUCH, touched + secs(300)), Do::End(Over::Idle));
}

#[test]
fn a_touch_after_the_warning_keeps_it_and_the_next_warning_comes_again() {
    let phone = Phone::new(1);
    let ring = ring(&[phone.entry(0)]);
    let (mut v, start) = held(&ring, &phone);
    let run = |v: &mut Visit<'_>, from: Instant| {
        for s in 1..=280 {
            v.hear(ToHand::StillHere, from + secs(s));
            if let Do::Warn(left) = v.look(from + secs(s)) {
                return (s, left);
            }
        }
        (0, 0)
    };
    assert_eq!(run(&mut v, start), (270, 30));
    let again = start + secs(290);
    v.hear(ToHand::StillHere, start + secs(280));
    assert!(matches!(v.hear(TOUCH, again), Do::Pointer { .. }));
    assert_eq!(run(&mut v, again), (270, 30));
}

#[test]
fn a_page_that_falls_silent_loses_it_in_fifteen_seconds() {
    let phone = Phone::new(1);
    let ring = ring(&[phone.entry(0)]);
    let (mut v, now) = held(&ring, &phone);
    assert_eq!(v.look(now + secs(14)), Do::Nothing);
    assert_eq!(v.look(now + secs(15)), Do::End(Over::Silent));
}

#[test]
fn an_hour_is_the_end_however_busy() {
    let phone = Phone::new(1);
    let ring = ring(&[phone.entry(0)]);
    let (mut v, start) = held(&ring, &phone);
    for s in (10..3600).step_by(10) {
        assert!(matches!(v.hear(TOUCH, start + secs(s)), Do::Pointer { .. }));
    }
    assert_eq!(v.hear(TOUCH, start + secs(3600)), Do::End(Over::Longest));
}

#[test]
fn settings_make_times_shorter_and_never_longer() {
    let t = Times::default();
    assert_eq!(t.shorter(None, None, None), t);
    let year = Some(31_536_000_000);
    assert_eq!(t.shorter(year, year, year), t);
    let short = t.shorter(Some(500), Some(2000), Some(9000));
    assert_eq!(short.silent, Duration::from_millis(500));
    assert_eq!(short.idle, secs(2));
    assert_eq!(short.warn, secs(1));
    assert_eq!(short.longest, secs(9));
    assert_eq!(short.answer, t.answer);
}

#[test]
fn each_device_counts_with_its_own_key_only() {
    let (phone, laptop) = (Phone::new(1), Phone::new(2));
    let ring = ring(&[phone.entry(0), laptop.entry(0)]);
    let now = Instant::now();
    for device in [&laptop, &phone] {
        let mut v = Visit::new(&ring, Times::default(), CHALLENGE, now);
        assert_eq!(
            v.hear(ToHand::Answer(device.answer(&RIGHT)), now),
            Do::Begin
        );
    }
    let swapped = Phone {
        id: laptop.id.clone(),
        ..phone
    };
    let mut v = Visit::new(&ring, Times::default(), CHALLENGE, now);
    assert_eq!(
        v.hear(ToHand::Answer(swapped.answer(&RIGHT)), now),
        Do::End(Over::Refused)
    );
}
