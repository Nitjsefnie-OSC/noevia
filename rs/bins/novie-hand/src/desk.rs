//! Her screen (X11) from the inside: moves the pointer and presses keys with the XTEST extension, the way `xdotool`
//! does. The VNC server next door is not involved and keeps refusing input from everybody.

use std::time::Duration;
use x11rb::connection::Connection;
use x11rb::errors::ReplyOrIdError;
use x11rb::protocol::xproto::{
    AutoRepeatMode, ChangeKeyboardControlAux, ConnectionExt as _, KeyButMask, Window,
};
use x11rb::protocol::xtest::ConnectionExt as _;
use x11rb::protocol::Event;
use x11rb::rust_connection::RustConnection;

const KEY_PRESS: u8 = 2;
const KEY_RELEASE: u8 = 3;
const BUTTON_PRESS: u8 = 4;
const BUTTON_RELEASE: u8 = 5;
const MOTION: u8 = 6;

const SHIFT_L: u32 = 0xffe1;
const SHIFT_R: u32 = 0xffe2;
const CAPS_LOCK: u32 = 0xffe5;
/// Between two typed characters. Some programs lose keys that come faster.
const TYPING: Duration = Duration::from_millis(4);
/// After a sign was put on a spare key: programs have to notice before it is pressed.
const LENT: Duration = Duration::from_millis(20);
const SPARES: usize = 8;

/// The screen is gone, or never was.
#[derive(Debug)]
pub struct NoScreen;

impl<E: Into<ReplyOrIdError>> From<E> for NoScreen {
    fn from(_: E) -> NoScreen {
        NoScreen
    }
}

/// The keyboard: which signs are on which key.
struct Map {
    first: u8,
    per: usize,
    syms: Vec<u32>,
}

impl Map {
    fn read(conn: &RustConnection) -> Result<Map, NoScreen> {
        let setup = conn.setup();
        let (first, last) = (setup.min_keycode, setup.max_keycode);
        let count = last.saturating_sub(first).saturating_add(1);
        let got = conn.get_keyboard_mapping(first, count)?.reply()?;
        Ok(Map {
            first,
            per: usize::from(got.keysyms_per_keycode).max(1),
            syms: got.keysyms,
        })
    }

    fn keys(&self) -> impl Iterator<Item = (u8, &[u32])> {
        (self.first..=u8::MAX).zip(self.syms.chunks(self.per))
    }

    /// The key with this sign: without Shift, and with it.
    fn find(&self, sym: u32) -> [Option<u8>; 2] {
        let at = |level: usize| {
            self.keys()
                .find(|(_, on)| on.get(level) == Some(&sym))
                .map(|(code, _)| code)
        };
        [at(0), at(1)]
    }

    /// Keys with nothing on them, from the far end.
    fn spares(&self) -> Vec<u8> {
        let mut free: Vec<u8> = self
            .keys()
            .filter(|(_, on)| on.iter().all(|s| *s == 0))
            .map(|(code, _)| code)
            .collect();
        free.reverse();
        free.truncate(SPARES);
        free
    }
}

/// The keysym of a character; `None` for control characters that are no key.
fn sym_of(c: char) -> Option<u32> {
    Some(match c {
        '\n' => 0xff0d,
        '\t' => 0xff09,
        ' '..='~' | '\u{a0}'..='\u{ff}' => u32::from(c),
        c if c.is_control() => return None,
        c => 0x0100_0000 | u32::from(c),
    })
}

/// Digits and the point of a number pad as the plain signs they are; those keys depend on Num Lock.
fn plain(sym: u32) -> u32 {
    match sym {
        0xffb0..=0xffb9 => sym - 0xffb0 + u32::from('0'),
        0xffae => u32::from('.'),
        _ => sym,
    }
}

/// Locks, and the keys that only choose another sign: the sign itself comes ready-made, so these would only disturb.
fn ignored(sym: u32) -> bool {
    matches!(sym, CAPS_LOCK | 0xffe6 | 0xff7f | 0xff14 | 0xfe03 | 0xff7e)
}

/// Shift, Control, Meta, Alt, Super, Hyper.
fn modifier(sym: u32) -> bool {
    matches!(sym, 0xffe1..=0xffee)
}

pub struct Desk {
    conn: RustConnection,
    root: Window,
    width: u16,
    height: u16,
    map: Map,
    /// Keys this person holds down: the sign and the key it went to.
    down: Vec<(u32, u8)>,
    buttons: u8,
    spares: Vec<u8>,
    lent: usize,
}

impl Desk {
    pub fn open() -> Result<Desk, NoScreen> {
        let (conn, at) = x11rb::connect(None).map_err(|_| NoScreen)?;
        let screen = conn.setup().roots.get(at).ok_or(NoScreen)?;
        let (root, width, height) = (screen.root, screen.width_in_pixels, screen.height_in_pixels);
        conn.xtest_get_version(2, 2)?.reply()?;
        let map = Map::read(&conn)?;
        let desk = Desk {
            spares: map.spares(),
            conn,
            root,
            width,
            height,
            map,
            down: Vec::new(),
            buttons: 0,
            lent: 0,
        };
        // Capitals come as capitals; a lock on her side would turn them round.
        let mask = desk.conn.query_pointer(root)?.reply()?.mask;
        if mask.contains(KeyButMask::LOCK) {
            if let [Some(caps), _] = desk.map.find(CAPS_LOCK) {
                desk.tap(caps)?;
            }
        }
        desk.conn.flush()?;
        Ok(desk)
    }

    fn fake(&self, kind: u8, detail: u8, x: i16, y: i16) -> Result<(), NoScreen> {
        self.conn
            .xtest_fake_input(kind, detail, 0, self.root, x, y, 0)?;
        Ok(())
    }

    fn press(&self, code: u8) -> Result<(), NoScreen> {
        self.fake(KEY_PRESS, code, 0, 0)
    }

    fn release(&self, code: u8) -> Result<(), NoScreen> {
        self.fake(KEY_RELEASE, code, 0, 0)
    }

    fn tap(&self, code: u8) -> Result<(), NoScreen> {
        self.press(code)?;
        self.release(code)
    }

    /// Whether a key that stays down repeats by itself. Off for the keys he holds: the page says each repeat, and a
    /// "key up" that is late or lost must not become a row of letters.
    fn repeats(&self, code: u8, on: bool) -> Result<(), NoScreen> {
        let mode = if on {
            AutoRepeatMode::ON
        } else {
            AutoRepeatMode::OFF
        };
        let change = ChangeKeyboardControlAux::new()
            .key(u32::from(code))
            .auto_repeat_mode(mode);
        self.conn.change_keyboard_control(&change)?;
        Ok(())
    }

    /// Releases a key he held.
    fn let_up(&self, sym: u32, code: u8) -> Result<(), NoScreen> {
        self.release(code)?;
        if !modifier(sym) {
            self.repeats(code, true)?;
        }
        Ok(())
    }

    pub fn pointer(&mut self, x: u16, y: u16, buttons: u8) -> Result<(), NoScreen> {
        let inside = |v: u16, size: u16| i16::try_from(v.min(size.saturating_sub(1)));
        let (Ok(x), Ok(y)) = (inside(x, self.width), inside(y, self.height)) else {
            return Err(NoScreen);
        };
        self.fake(MOTION, 0, x, y)?;
        for n in 0..7u8 {
            let bit = 1 << n;
            if (buttons ^ self.buttons) & bit != 0 {
                let kind = if buttons & bit != 0 {
                    BUTTON_PRESS
                } else {
                    BUTTON_RELEASE
                };
                self.fake(kind, n + 1, 0, 0)?;
                self.buttons ^= bit;
            }
        }
        self.conn.flush()?;
        Ok(())
    }

    pub fn key(&mut self, sym: u32, down: bool) -> Result<(), NoScreen> {
        if ignored(sym) {
            return Ok(());
        }
        let sym = plain(sym);
        let held = self.down.iter().position(|(s, _)| *s == sym);
        if let Some(at) = held {
            // Down again while it is down is the browser repeating a key that is held.
            if down && modifier(sym) {
                return Ok(());
            }
            let (sym, code) = self.down.swap_remove(at);
            self.let_up(sym, code)?;
        }
        if down {
            if let Some(code) = self.strike(sym)? {
                self.down.push((sym, code));
            }
        }
        self.conn.flush()?;
        Ok(())
    }

    /// Types one character: down and up again.
    pub fn char(&mut self, c: char) -> Result<(), NoScreen> {
        if let Some(sym) = sym_of(c) {
            if let Some(code) = self.strike(sym)? {
                self.let_up(sym, code)?;
            }
            self.conn.flush()?;
            std::thread::sleep(TYPING);
        }
        Ok(())
    }

    /// Presses the key with this sign and leaves it down. Shift is put right for that moment only.
    fn strike(&mut self, sym: u32) -> Result<Option<u8>, NoScreen> {
        self.notice_changes()?;
        let on = self.map.find(sym);
        if modifier(sym) {
            let code = on.into_iter().flatten().next();
            if let Some(code) = code {
                self.press(code)?;
            }
            return Ok(code);
        }
        let shifts: Vec<u8> = self
            .down
            .iter()
            .filter(|(s, _)| matches!(*s, SHIFT_L | SHIFT_R))
            .map(|(_, code)| *code)
            .collect();
        let shifted = !shifts.is_empty();
        let (code, wants_shift) = match (on, shifted) {
            ([Some(code), _], false) => (code, false),
            ([_, Some(code)], _) => (code, true),
            ([Some(code), None], true) => (code, false),
            ([None, None], _) => match self.lend(sym)? {
                Some(code) => (code, shifted),
                None => return Ok(None),
            },
        };
        // The same key may be down for its other sign.
        if let Some(at) = self.down.iter().position(|(_, c)| *c == code) {
            let (sym, code) = self.down.swap_remove(at);
            self.let_up(sym, code)?;
        }
        self.repeats(code, false)?;
        match (wants_shift, shifted) {
            (true, false) => {
                let shift = self.map.find(SHIFT_L)[0].ok_or(NoScreen)?;
                self.press(shift)?;
                self.press(code)?;
                self.release(shift)?;
            }
            (false, true) => {
                for s in &shifts {
                    self.release(*s)?;
                }
                self.press(code)?;
                for s in &shifts {
                    self.press(*s)?;
                }
            }
            _ => self.press(code)?,
        }
        Ok(Some(code))
    }

    /// Puts a sign that is on no key on a spare one, the one lent longest ago. `None` if the keyboard is full.
    fn lend(&mut self, sym: u32) -> Result<Option<u8>, NoScreen> {
        let free = |code: &u8| !self.down.iter().any(|(_, c)| c == code);
        let turn = self.lent % self.spares.len().max(1);
        let code = self
            .spares
            .iter()
            .cycle()
            .skip(turn)
            .take(self.spares.len());
        let Some(code) = code.copied().find(|c| free(c)) else {
            return Ok(None);
        };
        self.lent += 1;
        self.conn
            .change_keyboard_mapping(1, code, 2, &[sym, sym])?
            .check()?;
        self.map = Map::read(&self.conn)?;
        std::thread::sleep(LENT);
        Ok(Some(code))
    }

    /// Somebody, Novie too, may have changed the keyboard meanwhile.
    fn notice_changes(&mut self) -> Result<(), NoScreen> {
        let mut changed = false;
        while let Some(event) = self.conn.poll_for_event()? {
            changed |= matches!(event, Event::MappingNotify(_));
        }
        if changed {
            self.map = Map::read(&self.conn)?;
        }
        Ok(())
    }

    /// Releases every key and button this person still holds, and clears the lent keys. Goes on past errors.
    pub fn let_go(&mut self) {
        for (sym, code) in std::mem::take(&mut self.down) {
            let _ = self.let_up(sym, code);
        }
        for n in 0..7u8 {
            if self.buttons & (1 << n) != 0 {
                let _ = self.fake(BUTTON_RELEASE, n + 1, 0, 0);
            }
        }
        self.buttons = 0;
        let _ = self.conn.flush();
        if self.lent > 0 {
            // A program may still be reading the last sign.
            std::thread::sleep(Duration::from_millis(150));
            for code in &self.spares {
                let _ = self.conn.change_keyboard_mapping(1, *code, 2, &[0, 0]);
            }
            self.lent = 0;
        }
        // An answer means that everything before it was done.
        let _ = self.conn.get_input_focus().map(|c| c.reply());
    }
}

/// Nothing stays pressed from a hold that was cut off (the program was killed). For the start and the stop only.
pub fn let_go_of_everything() -> Result<(), NoScreen> {
    let mut desk = Desk::open()?;
    let keys = desk.conn.query_keymap()?.reply()?.keys;
    for (byte, bits) in (0u8..).zip(keys) {
        for bit in 0..8u8 {
            if bits & (1 << bit) != 0 {
                let code = byte * 8 + bit;
                let on = desk.map.keys().find(|(c, _)| *c == code);
                let sym = on.and_then(|(_, on)| on.first().copied());
                desk.let_up(sym.unwrap_or_default(), code)?;
            }
        }
    }
    let mask = u16::from(desk.conn.query_pointer(desk.root)?.reply()?.mask);
    // Buttons 1 to 5 are bits 8 to 12.
    desk.buttons = u8::try_from((mask >> 8) & 0x1f).unwrap_or_default();
    desk.let_go();
    Ok(())
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn map() -> Map {
        // Keys 8 to 13: a/A, 2/@, Shift, nothing, Return, nothing.
        Map {
            first: 8,
            per: 2,
            syms: vec![0x61, 0x41, 0x32, 0x40, SHIFT_L, 0, 0, 0, 0xff0d, 0, 0, 0],
        }
    }

    #[test]
    fn finds_signs_with_and_without_shift_and_the_empty_keys() {
        let m = map();
        assert_eq!(m.find(0x61), [Some(8), None]);
        assert_eq!(m.find(0x40), [None, Some(9)]);
        assert_eq!(m.find(0x7a), [None, None]);
        assert_eq!(m.spares(), [13, 11]);
    }

    #[test]
    fn characters_become_signs() {
        assert_eq!(sym_of('A'), Some(0x41));
        assert_eq!(sym_of('\n'), Some(0xff0d));
        assert_eq!(sym_of('\t'), Some(0xff09));
        assert_eq!(sym_of('ü'), Some(0xfc));
        assert_eq!(sym_of('€'), Some(0x0100_20ac));
        assert_eq!(sym_of('\r'), None);
        assert_eq!(sym_of('\u{1b}'), None);
        assert_eq!(plain(0xffb7), u32::from('7'));
    }

    #[test]
    fn locks_and_sign_choosers_are_left_alone() {
        for sym in [CAPS_LOCK, 0xff7f, 0xfe03] {
            assert!(ignored(sym) && !ignored(plain(0x41)));
        }
        assert!(modifier(SHIFT_R) && modifier(0xffe3) && !modifier(0x61));
    }
}
