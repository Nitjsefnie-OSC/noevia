//! One sign-in: the CLI's own login in a PTY, its event log and its replay (contract §5.1).
//!
//! - Ids are the login's own sequence: 1, 2, … one more for every event of any kind.
//! - The log keeps `out` events within a 64 KiB budget (oldest evicted first) and every `url`,
//!   `exit` and `status` event; it lives in memory only.
//! - A resume (`after`) gets every logged event with a greater id when none after it was evicted.
//!   Any other attach gets: the latest `url` (fresh id), one `out` with the whole kept buffer and
//!   `"replay": true` (fresh id), the `exit` and `status` if they happened (fresh ids, which the log
//!   takes over, so a reader that drops before them still gets them on its next resume), then live.
//! - PTY bytes are never logged. Output is redacted ([`crate::redact`]) before it is kept.
//! - A line the person sent (the sign-in code) is taken out of what the terminal shows of it: neither
//!   the log nor a replay holds it.

use crate::redact;
use cli_runner_proto::{Event, ExitReason, Facts, REPLAY_BYTES};
use std::collections::{HashSet, VecDeque};
use std::io::Write;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};
use tokio::sync::watch;

#[derive(Default)]
struct Log {
    /// The last id given out.
    last: u64,
    events: VecDeque<Event>,
    out_bytes: usize,
    /// The highest id evicted from `events`.
    evicted_upto: u64,
    url: Option<Event>,
    exit: Option<Event>,
    status: Option<Event>,
    seen_urls: HashSet<String>,
    /// The line being typed, and the lines sent (also as [`redact::redact`] leaves them): never shown again.
    typing: String,
    sent: Vec<String>,
}

/// A shorter line is a menu choice or an answer, not a code: it stays visible.
const MIN_SENT: usize = 8;
/// The most sent lines remembered.
const MAX_SENT: usize = 8;

impl Log {
    fn alloc(&mut self) -> u64 {
        self.last += 1;
        self.last
    }

    /// `event`, which the log holds, under a new id there too.
    fn renumber(&mut self, event: &Event) -> Event {
        let old = event.id();
        self.events.retain(|e| e.id() != old);
        let id = self.alloc();
        let event = event.with_id(id);
        self.events.push_back(event.clone());
        event
    }

    /// Follows what is typed into the terminal, to know each line that is sent.
    fn typed(&mut self, bytes: &[u8]) {
        let text = String::from_utf8_lossy(bytes)
            .replace("\x1b[200~", "")
            .replace("\x1b[201~", "");
        for c in text.chars() {
            match c {
                '\r' | '\n' => {
                    let line = std::mem::take(&mut self.typing);
                    let line = line.trim();
                    if line.len() >= MIN_SENT {
                        for shown in [line.to_owned(), redact::redact(line)] {
                            if !self.sent.contains(&shown) {
                                self.sent.push(shown);
                            }
                        }
                        let over = self.sent.len().saturating_sub(MAX_SENT);
                        self.sent.drain(..over);
                    }
                }
                '\x7f' | '\x08' => {
                    self.typing.pop();
                }
                c if !c.is_control() && self.typing.len() < cli_runner_proto::MAX_INPUT_BYTES => {
                    self.typing.push(c);
                }
                _ => {}
            }
        }
        self.forget_sent();
    }

    /// Takes every sent line out of the kept output, also where its echo came in pieces.
    fn forget_sent(&mut self) {
        for line in &self.sent {
            let all: String = self.events.iter().filter_map(out_text).collect();
            let found: Vec<(usize, usize)> = all
                .match_indices(line.as_str())
                .map(|(at, m)| (at, at + m.len()))
                .collect();
            if found.is_empty() {
                continue;
            }
            let mut start = 0;
            for e in &mut self.events {
                let Event::Out { d, .. } = e else { continue };
                let mut at = start;
                start += d.len();
                d.retain(|c| {
                    let here = at;
                    at += c.len_utf8();
                    !found.iter().any(|(from, to)| (*from..*to).contains(&here))
                });
            }
            self.out_bytes = self.events.iter().filter_map(out_text).map(str::len).sum();
        }
    }

    fn push(&mut self, make: impl FnOnce(u64) -> Event) -> Event {
        let id = self.alloc();
        let e = make(id);
        match &e {
            Event::Out { d, .. } => self.out_bytes += d.len(),
            Event::Url { .. } => self.url = Some(e.clone()),
            Event::Exit { .. } => self.exit = Some(e.clone()),
            Event::Status { .. } => self.status = Some(e.clone()),
            Event::End => {}
        }
        self.events.push_back(e.clone());
        if matches!(e, Event::Out { .. }) {
            self.forget_sent();
        }
        while self.out_bytes > REPLAY_BYTES {
            let Some(i) = self
                .events
                .iter()
                .position(|e| matches!(e, Event::Out { .. }))
            else {
                break;
            };
            if let Some(Event::Out { id, d, .. }) = self.events.remove(i) {
                self.out_bytes = self.out_bytes.saturating_sub(d.len());
                self.evicted_upto = self.evicted_upto.max(id);
            }
        }
        e
    }
}

fn out_text(e: &Event) -> Option<&str> {
    match e {
        Event::Out { d, .. } => Some(d.as_str()),
        _ => None,
    }
}

/// What an attach sends first, and where its live part starts.
pub struct Attach {
    pub events: Vec<Event>,
    pub cursor: u64,
    pub done: bool,
}

pub struct Login {
    pub id: String,
    /// The account's hash (never the id).
    pub owner: String,
    pub uid: u32,
    pub cli: cli_runner_proto::Cli,
    pub expires_at: i64,
    pub pid: u32,
    log: Mutex<Log>,
    tick: watch::Sender<u64>,
    /// The PTY master, for input and resize; `None` once the CLI exited.
    pty: Mutex<Option<std::fs::File>>,
    pub cancelled: AtomicBool,
    pub timed_out: AtomicBool,
    /// The CLI was reaped: its pid must not be signalled any more. Held while it is reaped, and while it is signalled.
    reaped: Mutex<bool>,
    finished: AtomicBool,
}

/// SEC-1 R1: what the agy sign-in terminal accepts. agy signs in through `agy acp … --login`, whose stdin is an ACP
/// JSON-RPC channel: if agy kept serving ACP after (or instead of) the sign-in, free terminal input could drive the
/// agent (`session/new`, `session/prompt`). So the input may only be what a person types for an OAuth code: ASCII
/// letters and digits, `/ - _ . ~ % + =`, Enter (CR or LF) and Backspace (DEL or BS). No `{`, `"`, `:`, space or
/// escape can pass, so no JSON-RPC message (and no terminal escape sequence) can ever reach agy, whatever it does
/// after the sign-in. Empty input is refused too.
pub fn agy_input_allowed(bytes: &[u8]) -> bool {
    !bytes.is_empty()
        && bytes.iter().all(|&b| {
            b.is_ascii_alphanumeric()
                || matches!(
                    b,
                    b'/' | b'-'
                        | b'_'
                        | b'.'
                        | b'~'
                        | b'%'
                        | b'+'
                        | b'='
                        | b'\r'
                        | b'\n'
                        | 0x7f
                        | 0x08
                )
        })
}

/// What reaches agy for one input request: the bytes with one bracketed-paste wrapper (`ESC[200~` … `ESC[201~`, which
/// xterm adds to a paste when the program turns bracketed paste on) and surrounding ASCII spaces removed, if what is
/// left passes [`agy_input_allowed`]; `None` otherwise (T2 N2: a real pasted code must not be refused for its wrapper).
pub fn agy_input(bytes: &[u8]) -> Option<Vec<u8>> {
    // Only a whole wrapper is removed: a lone start or end marker stays, and its ESC is refused below.
    let b = bytes
        .strip_prefix(b"\x1b[200~")
        .and_then(|r| r.strip_suffix(b"\x1b[201~"))
        .unwrap_or(bytes);
    let start = b.iter().position(|&c| c != b' ')?;
    let end = b.iter().rposition(|&c| c != b' ')?;
    let b = b.get(start..=end)?;
    agy_input_allowed(b).then(|| b.to_vec())
}

#[derive(Debug, PartialEq, Eq)]
pub enum InputError {
    Ended,
    Io,
}

impl Login {
    pub fn new(
        id: String,
        owner: String,
        uid: u32,
        cli: cli_runner_proto::Cli,
        expires_at: i64,
        pid: u32,
        master: std::fs::File,
    ) -> Login {
        Login {
            id,
            owner,
            uid,
            cli,
            expires_at,
            pid,
            log: Mutex::new(Log::default()),
            tick: watch::channel(0).0,
            pty: Mutex::new(Some(master)),
            cancelled: AtomicBool::new(false),
            timed_out: AtomicBool::new(false),
            reaped: Mutex::new(false),
            finished: AtomicBool::new(false),
        }
    }

    pub fn subscribe(&self) -> watch::Receiver<u64> {
        self.tick.subscribe()
    }

    pub fn is_finished(&self) -> bool {
        self.finished.load(Ordering::SeqCst)
    }

    fn push(&self, make: impl FnOnce(u64) -> Event) {
        let id = match self.log.lock() {
            Ok(mut log) => log.push(make).id().unwrap_or(0),
            Err(_) => return,
        };
        self.tick.send_replace(id);
    }

    /// Output (already redacted) and the sign-in URLs found in it.
    pub fn output(&self, text: &str, urls: Vec<(String, String)>) {
        if !text.is_empty() {
            let d = text.to_owned();
            self.push(|id| Event::Out {
                id,
                d,
                replay: false,
            });
        }
        for (href, host) in urls {
            let fresh = self
                .log
                .lock()
                .map(|mut l| l.seen_urls.insert(href.clone()))
                .unwrap_or(false);
            if fresh {
                self.push(|id| Event::Url { id, href, host });
            }
        }
    }

    /// The CLI exited: input ends now, then `exit`.
    pub fn exited(&self, code: i32) -> ExitReason {
        if let Ok(mut p) = self.pty.lock() {
            *p = None;
        }
        let reason = if self.cancelled.load(Ordering::SeqCst) {
            ExitReason::Cancelled
        } else if self.timed_out.load(Ordering::SeqCst) {
            ExitReason::Timeout
        } else if code == 0 {
            ExitReason::Done
        } else {
            ExitReason::Error
        };
        self.push(|id| Event::Exit { id, code, reason });
        reason
    }

    /// The status read after the exit; the stream ends after it.
    pub fn status(&self, facts: Facts) {
        self.finished.store(true, Ordering::SeqCst);
        self.push(|id| Event::Status { id, facts });
        if let Ok(mut log) = self.log.lock() {
            log.typing.clear();
            log.sent.clear();
        }
    }

    pub fn attach(&self, after: Option<u64>) -> Attach {
        let Ok(mut log) = self.log.lock() else {
            return Attach {
                events: Vec::new(),
                cursor: 0,
                done: true,
            };
        };
        let done = log.status.is_some();
        if let Some(a) = after.filter(|a| *a >= log.evicted_upto && *a <= log.last) {
            let events = log
                .events
                .iter()
                .filter(|e| e.id().is_some_and(|id| id > a))
                .cloned()
                .collect();
            return Attach {
                events,
                cursor: log.last,
                done,
            };
        }
        let mut events = Vec::new();
        if let Some(u) = log.url.clone() {
            let id = log.alloc();
            events.push(u.with_id(id));
        }
        let buffer: String = log.events.iter().filter_map(out_text).collect();
        let id = log.alloc();
        events.push(Event::Out {
            id,
            d: buffer,
            replay: true,
        });
        if let Some(e) = log.exit.take() {
            let e = log.renumber(&e);
            log.exit = Some(e.clone());
            events.push(e);
        }
        if let Some(e) = log.status.take() {
            let e = log.renumber(&e);
            log.status = Some(e.clone());
            events.push(e);
        }
        Attach {
            events,
            cursor: log.last,
            done,
        }
    }

    /// Logged events after `cursor`, the new cursor, and whether the login has finished.
    pub fn since(&self, cursor: u64) -> Attach {
        match self.log.lock() {
            Ok(log) => Attach {
                events: log
                    .events
                    .iter()
                    .filter(|e| e.id().is_some_and(|id| id > cursor))
                    .cloned()
                    .collect(),
                cursor: log.last.max(cursor),
                done: log.status.is_some(),
            },
            Err(_) => Attach {
                events: Vec::new(),
                cursor,
                done: true,
            },
        }
    }

    /// Writes `bytes` to the CLI's terminal as they are (never logged; a sent line is remembered until the sign-in
    /// ends, only to take its echo out of the output).
    pub fn input(&self, bytes: &[u8]) -> Result<(), InputError> {
        let mut guard = self.pty.lock().map_err(|_| InputError::Io)?;
        let f = guard.as_mut().ok_or(InputError::Ended)?;
        // Before the write: the echo can be back at once.
        self.log.lock().map_err(|_| InputError::Io)?.typed(bytes);
        f.write_all(bytes).map_err(|_| InputError::Io)?;
        f.flush().map_err(|_| InputError::Io)
    }

    pub fn resize(&self, cols: u16, rows: u16) -> Result<(), InputError> {
        let guard = self.pty.lock().map_err(|_| InputError::Io)?;
        let f = guard.as_ref().ok_or(InputError::Ended)?;
        rustix::termios::tcsetwinsize(
            f,
            rustix::termios::Winsize {
                ws_row: rows,
                ws_col: cols,
                ws_xpixel: 0,
                ws_ypixel: 0,
            },
        )
        .map_err(|_| InputError::Io)
    }

    /// Kills the CLI's process group (cancel and DELETE; idempotent).
    pub fn cancel(&self) {
        let reaped = self.reaped();
        if !*reaped {
            self.cancelled.store(true, Ordering::SeqCst);
            crate::spawn::kill_group(self.pid);
        }
    }

    /// Kills the CLI's process group, unless the CLI was reaped.
    pub fn kill(&self) {
        let reaped = self.reaped();
        if !*reaped {
            crate::spawn::kill_group(self.pid);
        }
    }

    /// Waits for the CLI to end, and reaps it under the lock a kill takes.
    pub fn reap(
        &self,
        child: &mut std::process::Child,
    ) -> std::io::Result<std::process::ExitStatus> {
        use rustix::process::{waitid, Pid, WaitId, WaitIdOptions};
        let cli = Pid::from_child(child);
        // Only waits: the CLI stays unreaped, and can be killed meanwhile.
        let _ = rustix::io::retry_on_intr(|| {
            waitid(
                WaitId::Pid(cli),
                WaitIdOptions::EXITED | WaitIdOptions::NOWAIT,
            )
        });
        let mut reaped = self.reaped();
        let ended = child.wait();
        *reaped = true;
        ended
    }

    fn reaped(&self) -> MutexGuard<'_, bool> {
        self.reaped.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Turns PTY bytes into redacted text and URLs: decodes UTF-8 across reads, holds back a tail that
/// might be a token cut by a read, and scans whole visible lines for sign-in URLs.
#[derive(Default)]
pub struct Decoder {
    raw: Vec<u8>,
    pending: String,
    line: String,
}

impl Decoder {
    pub fn feed(&mut self, bytes: &[u8]) {
        self.raw.extend_from_slice(bytes);
        loop {
            match std::str::from_utf8(&self.raw) {
                Ok(s) => {
                    self.pending.push_str(s);
                    self.raw.clear();
                    return;
                }
                Err(e) => {
                    let valid = e.valid_up_to();
                    if let Some(s) = self
                        .raw
                        .get(..valid)
                        .and_then(|b| std::str::from_utf8(b).ok())
                    {
                        self.pending.push_str(s);
                    }
                    match e.error_len() {
                        // An incomplete sequence at the end: wait for the rest.
                        None => {
                            self.raw.drain(..valid);
                            return;
                        }
                        Some(n) => {
                            self.pending.push('\u{FFFD}');
                            self.raw.drain(..valid + n);
                        }
                    }
                }
            }
        }
    }

    /// The text ready to show (all of it when `all`), redacted, and the sign-in URLs completed by it.
    pub fn take(&mut self, all: bool) -> (String, Vec<(String, String)>) {
        let hold = if all {
            0
        } else {
            redact::held_tail(&self.pending)
        };
        let cut = self.pending.len().saturating_sub(hold);
        let ready: String = self.pending.drain(..cut).collect();
        let text = redact::redact(&ready);
        self.line.push_str(&redact::visible_text(&text));
        let mut urls = Vec::new();
        while let Some(i) = self.line.find(['\n', '\r']) {
            let l: String = self.line.drain(..=i).collect();
            urls.extend(cli_runner_proto::sign_in_url(&l));
        }
        if all {
            let l = std::mem::take(&mut self.line);
            urls.extend(cli_runner_proto::sign_in_url(&l));
        }
        if self.line.len() > 8192 {
            self.line.clear();
        }
        (text, urls)
    }

    pub fn has_pending(&self) -> bool {
        !self.pending.is_empty()
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {

    #[test]
    fn a_pasted_code_loses_its_wrapper_and_spaces_only() {
        assert_eq!(
            agy_input(b"\x1b[200~4/0Ab-c\x1b[201~").as_deref(),
            Some(&b"4/0Ab-c"[..])
        );
        // A space before Enter stays inside the code: refused (only the ends are trimmed).
        assert_eq!(agy_input(b"  good-code \r"), None);
        assert_eq!(
            agy_input(b"\x1b[200~ good-code \x1b[201~").as_deref(),
            Some(&b"good-code"[..])
        );
        assert_eq!(
            agy_input(b" good-code\n").as_deref(),
            Some(&b"good-code\n"[..])
        );
        assert_eq!(agy_input(b"good-code").as_deref(), Some(&b"good-code"[..]));
        // Inside the wrapper the allowlist still holds; a second wrapper, a lone ESC, JSON or only spaces are refused.
        for bad in [
            &b"\x1b[200~{\"jsonrpc\":\"2.0\"}\x1b[201~"[..],
            b"\x1b[200~\x1b[200~code\x1b[201~\x1b[201~",
            b"\x1b[200~code",
            b"code\x1b[201~",
            b"code\x1b",
            b"\x1b[200~\x1b[201~",
            b"   ",
            b"good code",
        ] {
            assert_eq!(agy_input(bad), None, "{:?}", String::from_utf8_lossy(bad));
        }
    }

    #[test]
    fn agy_sign_in_input_is_a_code_only() {
        // What a person types or pastes for a Google OAuth code, then Enter; Backspace while typing.
        for ok in [
            &b"4/0AeanS0b-Xy_z.9~%2F+="[..],
            b"good-code\n",
            b"good-code\r",
            b"a\x7f",
            b"\x08",
            b"\r",
        ] {
            assert!(agy_input_allowed(ok), "{:?}", String::from_utf8_lossy(ok));
        }
        // Anything that could form an ACP JSON-RPC message or a terminal escape is refused, whole.
        for bad in [
            &br#"{"jsonrpc":"2.0","id":3,"method":"session/new","params":{}}"#[..],
            br#"{"jsonrpc":"2.0","id":4,"method":"session/prompt"}"#,
            b"good code\n",
            b"code:1\n",
            b"\"",
            b"{",
            b"\x1b[200~x\x1b[201~",
            b"\x03",
            b"\x04",
            b"\t",
            "c\u{f3}digo".as_bytes(),
            b"",
        ] {
            assert!(
                !agy_input_allowed(bad),
                "{:?}",
                String::from_utf8_lossy(bad)
            );
        }
    }

    use super::*;
    use cli_runner_proto::Cli;

    fn login() -> Login {
        let f = tempfile::tempfile().unwrap();
        Login::new("lg_x".into(), "h".into(), 1, Cli::Claude, 0, 0, f)
    }

    fn facts() -> Facts {
        Facts {
            cli: Cli::Claude,
            installed: true,
            version: None,
            state: "signed_in".into(),
            plan: None,
            email: None,
            checked_at: None,
            login_id: None,
            turns: false,
            models: None,
        }
    }

    #[test]
    fn ids_are_one_sequence_and_resume_returns_only_later_events() {
        let l = login();
        l.output("hello ", vec![]);
        l.output(
            "open https://claude.ai/a\n",
            vec![("https://claude.ai/a".into(), "claude.ai".into())],
        );
        l.output("code > ", vec![]);
        let all = l.since(0).events;
        let ids: Vec<u64> = all.iter().filter_map(Event::id).collect();
        assert_eq!(ids, vec![1, 2, 3, 4]);
        let r = l.attach(Some(2));
        assert_eq!(
            r.events.iter().filter_map(Event::id).collect::<Vec<_>>(),
            vec![3, 4]
        );
        assert!(!r.done);
        // The same URL again is not a second url event.
        l.output("", vec![("https://claude.ai/a".into(), "claude.ai".into())]);
        assert_eq!(l.since(4).events.len(), 0);
    }

    #[test]
    fn a_fresh_attach_sends_the_url_first_then_the_whole_buffer_then_exit_and_status() {
        let l = login();
        l.output("one ", vec![]);
        l.output(
            "two\n",
            vec![("https://claude.ai/a".into(), "claude.ai".into())],
        );
        l.exited(0);
        l.status(facts());
        let a = l.attach(None);
        assert!(a.done);
        assert!(
            matches!(&a.events[0], Event::Url { id: 6, href, .. } if href == "https://claude.ai/a")
        );
        assert!(matches!(&a.events[1], Event::Out { id: 7, d, replay: true } if d == "one two\n"));
        assert!(matches!(
            &a.events[2],
            Event::Exit {
                id: 8,
                code: 0,
                reason: ExitReason::Done
            }
        ));
        assert!(matches!(&a.events[3], Event::Status { id: 9, .. }));
        // A later resume from a fresh id is still a resume.
        assert!(l.attach(Some(9)).events.is_empty());
        // A reader that dropped before the end gets the rest, from any id it may have stopped at.
        let ends = |after| {
            let ids = l.attach(Some(after)).events;
            ids.iter().filter_map(Event::id).collect::<Vec<_>>()
        };
        assert_eq!(ends(6), [8, 9]);
        assert_eq!(ends(7), [8, 9]);
        assert_eq!(ends(8), [9]);
        assert_eq!(l.input(b"x"), Err(InputError::Ended));
    }

    fn shown(l: &Login) -> String {
        let events = l.attach(None).events;
        events.iter().filter_map(out_text).collect()
    }

    #[test]
    fn a_sent_code_is_neither_kept_nor_replayed() {
        // Pasted with Enter, its echo in two reads.
        let l = login();
        l.output("Paste code > ", vec![]);
        l.input(b"\x1b[200~4/0Ab-synthetic\x1b[201~\r").unwrap();
        l.output("4/0Ab-syn", vec![]);
        l.output("thetic\r\nChecking\r\n", vec![]);
        assert_eq!(shown(&l), "Paste code > \r\nChecking\r\n");
        // Typed key by key with a correction, echoed as typed, before Enter.
        let l = login();
        l.output("Code: ", vec![]);
        for key in ["a", "b", "x", "\x7f", "c", "d", "e", "f", "g", "h"] {
            l.input(key.as_bytes()).unwrap();
        }
        for c in "abcdefgh".chars() {
            l.output(&c.to_string(), vec![]);
        }
        assert_eq!(shown(&l), "Code: abcdefgh");
        l.input(b"\r").unwrap();
        assert_eq!(shown(&l), "Code: ");
        assert_eq!(l.log.lock().unwrap().out_bytes, "Code: ".len());
        // One that the token shapes already cut keeps nothing of its rest either.
        let l = login();
        l.input(b"1//0gAbcdefgh#state\r").unwrap();
        l.output(&redact::redact("> 1//0gAbcdefgh#state\n"), vec![]);
        assert_eq!(shown(&l), "> \n");
        // A short answer stays, and nothing typed outlives the sign-in.
        let l = login();
        l.input(b"2\rlong-enough\r").unwrap();
        l.output("choice 2\n", vec![]);
        assert_eq!(shown(&l), "choice 2\n");
        l.exited(0);
        l.status(facts());
        assert!(l.log.lock().unwrap().sent.is_empty());
    }

    #[test]
    fn output_beyond_64_kib_is_evicted_and_an_old_resume_becomes_a_replay() {
        let l = login();
        let chunk = "x".repeat(16 * 1024);
        for _ in 0..6 {
            l.output(&chunk, vec![]);
        }
        let kept: usize = l
            .since(0)
            .events
            .iter()
            .map(|e| match e {
                Event::Out { d, .. } => d.len(),
                _ => 0,
            })
            .sum();
        assert!(kept <= REPLAY_BYTES);
        let r = l.attach(Some(1));
        assert!(matches!(&r.events[0], Event::Out { replay: true, .. }));
    }

    /// A sign-in is kept for a while after its CLI ended: its number is not signalled any more.
    #[test]
    fn a_reaped_sign_in_is_never_signalled() {
        use std::os::unix::process::CommandExt;
        let mut child = std::process::Command::new("/bin/sh")
            .args(["-c", "exit 3"])
            .process_group(0)
            .spawn()
            .unwrap();
        let mut l = login();
        l.pid = child.id();
        std::thread::scope(|s| {
            // As if somebody were killing it just now.
            let killing = l.reaped();
            assert!(!*killing);
            let reaping = s.spawn(|| l.reap(&mut child));
            crate::spawn::stays_unreaped(l.pid);
            drop(killing);
            assert_eq!(reaping.join().unwrap().unwrap().code(), Some(3));
        });
        assert!(*l.reaped());
        l.cancel();
        assert!(
            !l.cancelled.load(Ordering::SeqCst),
            "its number was signalled"
        );
    }

    #[test]
    fn the_decoder_holds_a_possible_token_and_redacts_whole_ones() {
        let mut d = Decoder::default();
        d.feed(b"key sk-ant-oat01-AB");
        let (t, _) = d.take(false);
        assert_eq!(t, "key ");
        d.feed(b"CD rest\nhttps://claude.ai/x?y=1\n");
        let (t, urls) = d.take(false);
        assert!(t.starts_with("[redacted] rest\n"));
        assert_eq!(
            urls,
            vec![("https://claude.ai/x?y=1".to_owned(), "claude.ai".to_owned())]
        );
        d.feed(&[0xe2, 0x80]);
        d.feed(&[0xa6, b' ']);
        assert_eq!(d.take(false).0, "\u{2026} ");
    }
}
