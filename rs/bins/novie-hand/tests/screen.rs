//! The program with a real X screen: what he does arrives there, and nothing stays behind. Needs `NOVIE_HAND_DISPLAY`,
//! a screen nobody else uses (an `Xvfb`, or a VNC server that refuses input, as on her computer):
//! `NOVIE_HAND_DISPLAY=:77 cargo test -p novie-hand --test screen -- --ignored`
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

mod common;

use common::{Caller, Hand};
use screen_hand::wire::{FromHand, Over, ToHand};
use serde_json::json;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};
use x11rb::connection::Connection;
use x11rb::protocol::xproto::{
    ConnectionExt, CreateWindowAux, EventMask, InputFocus, KeyButMask, WindowClass,
};
use x11rb::protocol::Event;
use x11rb::rust_connection::RustConnection;
use zeroize::Zeroizing;

static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());
const RETURN: u32 = 0xff0d;
const SHIFT: u32 = 0xffe1;
const CONTROL: u32 = 0xffe3;

/// A window over the whole screen that writes down what reaches it, as a program there would understand it.
struct Program {
    conn: RustConnection,
    root: u32,
    _alone: MutexGuard<'static, ()>,
}

fn display() -> String {
    std::env::var("NOVIE_HAND_DISPLAY").expect("NOVIE_HAND_DISPLAY: a screen to try it on")
}

impl Program {
    fn open() -> Program {
        let alone = ONE_AT_A_TIME.lock().unwrap_or_else(PoisonError::into_inner);
        let (conn, at) = x11rb::connect(Some(&display())).unwrap();
        let screen = &conn.setup().roots[at];
        let (root, w, h) = (screen.root, screen.width_in_pixels, screen.height_in_pixels);
        let id = conn.generate_id().unwrap();
        let mask = EventMask::KEY_PRESS
            | EventMask::KEY_RELEASE
            | EventMask::BUTTON_PRESS
            | EventMask::BUTTON_RELEASE
            | EventMask::POINTER_MOTION;
        let aux = CreateWindowAux::new().override_redirect(1).event_mask(mask);
        conn.create_window(0, id, root, 0, 0, w, h, 0, WindowClass::INPUT_ONLY, 0, &aux)
            .unwrap()
            .check()
            .unwrap();
        conn.map_window(id).unwrap().check().unwrap();
        conn.set_input_focus(InputFocus::POINTER_ROOT, id, 0u32)
            .unwrap()
            .check()
            .unwrap();
        let p = Program {
            conn,
            root,
            _alone: alone,
        };
        p.seen(100);
        p
    }

    fn sym(&self, code: u8, state: KeyButMask) -> u32 {
        let got = self.conn.get_keyboard_mapping(code, 1).unwrap().reply();
        let on = got.unwrap().keysyms;
        let level = usize::from(state.contains(KeyButMask::SHIFT));
        on.get(level).copied().filter(|s| *s != 0).unwrap_or(on[0])
    }

    /// What arrived, until nothing came for `ms`.
    fn seen(&self, ms: u64) -> Vec<String> {
        let mut out = Vec::new();
        let mut until = Instant::now() + Duration::from_millis(ms);
        while Instant::now() < until {
            let Some(event) = self.conn.poll_for_event().unwrap() else {
                std::thread::sleep(Duration::from_millis(1));
                continue;
            };
            until = Instant::now() + Duration::from_millis(ms);
            assert!(out.len() < 10_000, "it never stops");
            out.push(match event {
                Event::KeyPress(e) => {
                    let ctrl = if e.state.contains(KeyButMask::CONTROL) {
                        "^"
                    } else {
                        ""
                    };
                    format!("+{ctrl}{:x}", self.sym(e.detail, e.state))
                }
                Event::KeyRelease(e) => format!("-{:x}", self.sym(e.detail, KeyButMask::default())),
                Event::ButtonPress(e) => format!("b{}+{},{}", e.detail, e.event_x, e.event_y),
                Event::ButtonRelease(e) => format!("b{}-{},{}", e.detail, e.event_x, e.event_y),
                Event::MotionNotify(e) => format!("m{},{}", e.event_x, e.event_y),
                _ => continue,
            });
        }
        // Each act says the place anew, so the same place comes several times.
        out.dedup();
        out
    }

    /// Only the signs that were pressed, Shift itself left out.
    fn typed(&self, ms: u64) -> String {
        self.seen(ms)
            .iter()
            .filter_map(|e| e.strip_prefix('+'))
            .filter_map(|e| u32::from_str_radix(e, 16).ok())
            .filter(|s| *s != SHIFT)
            .map(|s| match s {
                RETURN => '\n',
                s if s > 0x0100_0000 => char::from_u32(s - 0x0100_0000).unwrap(),
                s => char::from_u32(s).unwrap(),
            })
            .collect()
    }

    /// Nothing is pressed on the whole screen.
    fn nothing_down(&self) -> bool {
        let keys = self.conn.query_keymap().unwrap().reply().unwrap().keys;
        let mask = self
            .conn
            .query_pointer(self.root)
            .unwrap()
            .reply()
            .unwrap()
            .mask;
        keys.iter().all(|k| *k == 0) && u16::from(mask) & 0x1fff == 0
    }
}

fn hand(extra: serde_json::Value) -> Hand {
    Hand::start(extra, Some(&display()))
}

fn at(x: u16, y: u16, buttons: u8) -> ToHand {
    ToHand::Pointer { x, y, buttons }
}

fn key(sym: u32, down: bool) -> ToHand {
    ToHand::Key { sym, down }
}

fn text(s: &str) -> ToHand {
    ToHand::Text(Zeroizing::new(s.to_owned()))
}

fn say(c: &mut Caller, all: &[ToHand]) {
    for m in all {
        c.say(m);
    }
}

#[test]
#[ignore = "needs a screen: NOVIE_HAND_DISPLAY"]
fn pointer_and_buttons_arrive_where_he_put_them() {
    let p = Program::open();
    let h = hand(json!({}));
    let mut c = h.take_over();
    assert!(h.state().starts_with("person 1"), "{}", h.state());
    say(
        &mut c,
        &[
            at(100, 50, 0),
            at(100, 50, 1),
            at(140, 60, 1),
            at(140, 60, 0),
        ],
    );
    assert_eq!(
        p.seen(300),
        ["m100,50", "b1+100,50", "m140,60", "b1-140,60"],
        "a drag"
    );
    // The right button, one step of the wheel down, and a place outside the screen.
    say(
        &mut c,
        &[
            at(140, 60, 4),
            at(140, 60, 0),
            at(140, 60, 16),
            at(140, 60, 0),
            at(60_000, 60_000, 0),
        ],
    );
    // The pointer is where it was; that it says so again is no news.
    let mut got = p.seen(300);
    got.retain(|e| e != "m140,60");
    assert_eq!(
        got[..4],
        ["b3+140,60", "b3-140,60", "b5+140,60", "b5-140,60"]
    );
    let (w, h_) = {
        let s = &p.conn.setup().roots[0];
        (s.width_in_pixels - 1, s.height_in_pixels - 1)
    };
    assert_eq!(got[4..], [format!("m{w},{h_}")]);
    c.say(&ToHand::GiveBack);
    c.ends(Over::GaveBack);
    assert_eq!(h.state(), "novie\n");
}

#[test]
#[ignore = "needs a screen: NOVIE_HAND_DISPLAY"]
fn text_is_typed_sign_by_sign_also_signs_no_key_has() {
    let p = Program::open();
    let h = hand(json!({}));
    let mut c = h.take_over();
    let words =
        "Made-Up_Passw0rd!#%&*(){}[]|\\ Straße, 5 €, 日本語, ñandú, Žižek, 12 emoji: 🙂\nnext";
    c.say(&text(words));
    assert_eq!(p.typed(600), words);
    assert!(p.nothing_down());
    // More strange signs in a row than there are spare keys.
    let many = "абвгдежзийклмнопрстуфхцч";
    c.say(&text(many));
    assert_eq!(p.typed(600), many);
}

#[test]
#[ignore = "needs a screen: NOVIE_HAND_DISPLAY"]
fn single_keys_with_and_without_shift_and_control() {
    let p = Program::open();
    let h = hand(json!({}));
    let mut c = h.take_over();
    // As a browser reports them: the sign, with Shift reported on its own.
    say(
        &mut c,
        &[
            key(SHIFT, true),
            key(0x41, true),
            key(0x41, false),
            key(0x40, true),
            key(0x40, false),
            key(SHIFT, false),
        ],
    );
    assert_eq!(p.typed(300), "A@");
    // A phone's keyboard gives the capital without any Shift; another layout gives a plain sign with Shift held.
    say(
        &mut c,
        &[
            key(0x41, true),
            key(0x41, false),
            key(SHIFT, true),
            key(0x31, true),
            key(0x31, false),
            key(SHIFT, false),
        ],
    );
    assert_eq!(p.typed(300), "A1");
    say(
        &mut c,
        &[
            key(CONTROL, true),
            key(0x63, true),
            key(0x63, false),
            key(CONTROL, false),
        ],
    );
    let got = p.seen(300);
    assert_eq!(got, ["+ffe3", "+^63", "-63", "-ffe3"]);
    // Locks are never passed on, number pad digits are digits.
    say(
        &mut c,
        &[
            key(0xffe5, true),
            key(0xffe5, false),
            key(0xffb7, true),
            key(0xffb7, false),
        ],
    );
    assert_eq!(p.typed(300), "7");
    assert!(p.nothing_down());
}

#[test]
#[ignore = "needs a screen: NOVIE_HAND_DISPLAY"]
fn a_held_key_repeats_only_when_the_page_says_so() {
    let p = Program::open();
    let before = p
        .conn
        .get_keyboard_control()
        .unwrap()
        .reply()
        .unwrap()
        .auto_repeats;
    let h = hand(json!({}));
    let mut c = h.take_over();
    c.say(&key(0x78, true));
    assert_eq!(p.typed(1500), "x", "the screen repeats by itself");
    say(
        &mut c,
        &[key(0x78, true), key(0x78, true), key(0x78, false)],
    );
    assert_eq!(p.typed(300), "xx");
    assert!(p.nothing_down());
    // Afterwards her keyboard is as it was: every key repeats that did before.
    let repeats = || {
        p.conn
            .get_keyboard_control()
            .unwrap()
            .reply()
            .unwrap()
            .auto_repeats
    };
    let with_him = repeats();
    c.say(&ToHand::GiveBack);
    c.ends(Over::GaveBack);
    assert_eq!(repeats(), with_him);
    assert_eq!(before, with_him);
}

#[test]
#[ignore = "needs a screen: NOVIE_HAND_DISPLAY"]
fn every_end_lets_go_of_everything_and_nothing_works_after_it() {
    let p = Program::open();
    let pressed = [at(30, 30, 1), key(SHIFT, true), key(0x61, true)];
    let quick = json!({"silentMs": 1500, "idleMs": 60_000, "longestMs": 60_000});
    type End = fn(&mut Caller);
    let by_him: [(&str, End, Over); 3] = [
        ("give back", |c| c.say(&ToHand::GiveBack), Over::GaveBack),
        ("silence", |_| {}, Over::Silent),
        ("nonsense", |c| c.raw(&[77]), Over::Bad),
    ];
    for (what, end, why) in by_him {
        let h = hand(quick.clone());
        let mut c = h.take_over();
        say(&mut c, &pressed);
        assert!(!p.seen(200).is_empty(), "{what}");
        assert!(!p.nothing_down(), "{what}");
        end(&mut c);
        c.ends(why);
        // By the time it says so, it is done.
        assert!(p.nothing_down(), "{what}");
        p.seen(100);
        say(&mut c, &[at(500, 500, 1), text("late")]);
        assert_eq!(p.seen(300), [""; 0], "{what}: after the end");
        assert_eq!(h.state(), "novie\n", "{what}");
        assert!(h.log().contains(&format!("back reason={}", why.word())));
    }
}

#[test]
#[ignore = "needs a screen: NOVIE_HAND_DISPLAY"]
fn a_cut_line_gives_it_back_at_once() {
    let p = Program::open();
    let h = hand(json!({}));
    let mut c = h.take_over();
    say(&mut c, &[at(30, 30, 1), key(0x61, true)]);
    p.seen(200);
    assert!(!p.nothing_down());
    c.cut();
    std::thread::sleep(Duration::from_millis(400));
    assert!(p.nothing_down());
    assert_eq!(h.state(), "novie\n");
}

#[test]
#[ignore = "needs a screen: NOVIE_HAND_DISPLAY"]
fn without_a_touch_it_goes_back_and_still_here_is_no_touch() {
    let _p = Program::open();
    let h = hand(json!({"idleMs": 3000}));
    let mut c = h.take_over();
    c.say(&at(5, 5, 0));
    let start = Instant::now();
    for _ in 0..5 {
        std::thread::sleep(Duration::from_millis(500));
        c.say(&ToHand::StillHere);
    }
    assert_eq!(
        c.rest(),
        [FromHand::Soon(2), FromHand::Over(Over::Idle)],
        "warned at half of so short a time"
    );
    let took = start.elapsed();
    assert!(
        took > Duration::from_millis(2800) && took < Duration::from_millis(3600),
        "{took:?}"
    );
}

#[test]
#[ignore = "needs a screen: NOVIE_HAND_DISPLAY"]
fn busy_or_not_the_longest_time_ends_it() {
    let _p = Program::open();
    let h = hand(json!({"longestMs": 1500}));
    let mut c = h.take_over();
    for x in 0..20 {
        c.say(&at(x, 5, 0));
        std::thread::sleep(Duration::from_millis(100));
    }
    c.ends(Over::Longest);
}

#[test]
#[ignore = "needs a screen: NOVIE_HAND_DISPLAY"]
fn his_other_device_takes_it_and_the_first_one_is_told() {
    let p = Program::open();
    let h = hand(json!({}));
    let mut phone = h.take_over();
    say(&mut phone, &[key(0x61, true)]);
    p.seen(200);
    let mut computer = h.take_over();
    assert!(
        p.nothing_down(),
        "the first one let go before the second began"
    );
    phone.ends(Over::Elsewhere);
    p.seen(100);
    say(&mut phone, &[text("no")]);
    computer.say(&text("yes"));
    assert_eq!(p.typed(300), "yes");
    assert!(h.state().starts_with("person "));
}

#[test]
#[ignore = "needs a screen: NOVIE_HAND_DISPLAY"]
fn give_back_stops_a_long_text_in_the_middle() {
    let p = Program::open();
    let h = hand(json!({}));
    let mut c = h.take_over();
    c.say(&text(&"abcdefgh".repeat(500)));
    std::thread::sleep(Duration::from_millis(500));
    c.say(&ToHand::GiveBack);
    c.ends(Over::GaveBack);
    let got = p.typed(300).len();
    assert!(got > 10 && got < 3000, "{got}");
}

#[test]
#[ignore = "needs a screen: NOVIE_HAND_DISPLAY"]
fn killed_in_the_middle_nothing_stays_pressed_after_the_stop_command() {
    let p = Program::open();
    let mut h = hand(json!({}));
    let mut c = h.take_over();
    say(&mut c, &[at(30, 30, 1), key(CONTROL, true)]);
    p.seen(200);
    h.kill();
    assert!(!p.nothing_down(), "the screen itself doesn't let go");
    assert!(h.once("let-go").status.success());
    assert!(p.nothing_down());
    assert_eq!(h.state(), "novie\n");
}

#[test]
#[ignore = "needs a screen: NOVIE_HAND_DISPLAY"]
fn what_he_does_is_not_written_down() {
    let _p = Program::open();
    let h = hand(json!({}));
    let mut c = h.take_over();
    say(&mut c, &[text("MARKER-TEXT"), at(1234, 567, 0)]);
    std::thread::sleep(Duration::from_millis(300));
    c.say(&ToHand::GiveBack);
    c.ends(Over::GaveBack);
    let log = h.log();
    assert!(log.contains("taken over") && log.contains("back reason=gave-back"));
    for no in ["MARKER", "1234", "567", "127.0.0.1", &h.phone.id] {
        assert!(!log.contains(no), "{no}: {log}");
    }
}
