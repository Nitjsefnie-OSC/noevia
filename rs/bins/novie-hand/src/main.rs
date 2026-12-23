//! The hand: a small program on the computer Novie works on. It lets one person use the mouse and the keyboard of her
//! screen for a while, and takes them back.
//!
//! It listens for the web server of the app, TLS from the first byte. Each caller gets a fresh challenge and one try
//! to answer it with a passkey from the settings file. Only then do that caller's touches reach the screen, until one
//! of the ends in `screen_hand::visit`. The rules are there and the messages in `screen_hand::wire`; here are the
//! network, the clock and the order of things. The screen itself is `desk.rs`.
//!
//! - It starts no program, opens no connection except to the screen on this machine, and writes one file: who has it.
//! - Log lines hold one fixed word and seconds. Never a key, a text, a place, an address or a passkey.
//! - Novie's own mouse and keyboard keep working all the time. Nothing in here can stop her.

mod desk;
mod line;
mod settings;

use desk::Desk;
use line::Line;
use screen_hand::visit::{Do, Visit};
use screen_hand::wire::{FromHand, Over};
use settings::Settings;
use std::collections::VecDeque;
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::process::ExitCode;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// Callers at the door at once, the one who is in included.
const CALLERS: usize = 4;
const HANDSHAKE: Duration = Duration::from_secs(10);
/// How often the clock is looked at while nothing comes in.
const TICK: Duration = Duration::from_millis(200);
/// Wrong answers wait this long for theirs.
const REFUSED: Duration = Duration::from_secs(1);
/// Touches and characters that may wait for the screen. More than a few pasted texts is no person.
const WAITING_MAX: usize = 16 * 1024;
/// Characters typed before the line is listened to again, so that "give back" also stops a long text.
const AT_ONCE: usize = 8;

struct Hand {
    settings: Settings,
    /// Goes up with every hold; whoever has a smaller number than this has lost it.
    turn: AtomicU64,
    /// Held by the one who is in, until everything is let go of.
    desk: Mutex<()>,
    callers: AtomicUsize,
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let done = match args.as_slice() {
        ["check", file] => Settings::read(Path::new(file)).map(|s| println!("{}", s.summary())),
        // After a stop or a crash (systemd's ExecStopPost): no key stays down, and the state is right again.
        ["let-go", file] => Settings::read(Path::new(file)).map(|s| {
            note(&s.state, None);
            let _ = desk::let_go_of_everything();
        }),
        [file] => Settings::read(Path::new(file)).and_then(run),
        _ => Err("usage: novie-hand [check|let-go] <settings.json>".into()),
    };
    match done {
        Ok(()) => ExitCode::SUCCESS,
        Err(why) => {
            eprintln!("novie-hand: {why}");
            ExitCode::FAILURE
        }
    }
}

fn run(settings: Settings) -> Result<(), String> {
    let listener = TcpListener::bind(settings.listen).map_err(|e| format!("listen: {e}"))?;
    note(&settings.state, None);
    let _ = desk::let_go_of_everything();
    eprintln!("ready");
    let hand = Arc::new(Hand {
        settings,
        turn: AtomicU64::new(0),
        desk: Mutex::new(()),
        callers: AtomicUsize::new(0),
    });
    for caller in listener.incoming() {
        let Ok(tcp) = caller else {
            // Out of file handles, say: don't spin.
            std::thread::sleep(TICK);
            continue;
        };
        let place = Place::take(&hand);
        if let Some(place) = place {
            let started = std::thread::Builder::new().spawn(move || visit(&place.0, tcp));
            if started.is_err() {
                eprintln!("no thread");
            }
        }
    }
    Ok(())
}

/// One of the few places at the door, free again when dropped.
struct Place(Arc<Hand>);

impl Place {
    fn take(hand: &Arc<Hand>) -> Option<Place> {
        let place = Place(Arc::clone(hand));
        (hand.callers.fetch_add(1, Ordering::SeqCst) < CALLERS).then_some(place)
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        self.0.callers.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Writes down who has the computer, for Novie's own tools to read: `novie`, or `person` and since when.
fn note(file: &Path, person: Option<SystemTime>) {
    let line = match person.and_then(|t| t.duration_since(UNIX_EPOCH).ok()) {
        Some(since) => format!("person {}\n", since.as_secs()),
        None => "novie\n".to_owned(),
    };
    let fresh = file.with_extension("new");
    if std::fs::write(&fresh, line)
        .and_then(|()| std::fs::rename(&fresh, file))
        .is_err()
    {
        eprintln!("the state file can't be written");
    }
}

/// The screen while somebody has it. Dropping it, for whatever reason, lets go of everything first, then says so.
struct Hold<'a> {
    turn: u64,
    desk: Desk,
    state: &'a Path,
    since: Instant,
    _only_one: MutexGuard<'a, ()>,
}

impl<'a> Hold<'a> {
    fn begin(hand: &'a Hand) -> Result<Hold<'a>, Over> {
        // Whoever has it sees the new number at their next look and lets go; then the lock is free.
        let turn = hand.turn.fetch_add(1, Ordering::SeqCst) + 1;
        let only_one = hand.desk.lock().unwrap_or_else(PoisonError::into_inner);
        let desk = Desk::open().map_err(|_| Over::NoScreen)?;
        note(&hand.settings.state, Some(SystemTime::now()));
        eprintln!("taken over");
        Ok(Hold {
            turn,
            desk,
            state: &hand.settings.state,
            since: Instant::now(),
            _only_one: only_one,
        })
    }
}

impl Drop for Hold<'_> {
    fn drop(&mut self) {
        self.desk.let_go();
        note(self.state, None);
    }
}

enum Act {
    Pointer { x: u16, y: u16, buttons: u8 },
    Key { sym: u32, down: bool },
    Char(char),
}

fn visit(hand: &Hand, tcp: TcpStream) {
    let Ok(mut line) = Line::open(tcp, &hand.settings.tls, HANDSHAKE) else {
        return;
    };
    let mut hold = None;
    let why = talk(hand, &mut line, &mut hold);
    let since = hold.as_ref().map(|h| h.since);
    // Input is off before anybody hears that it is.
    drop(hold);
    let word = why.map_or("line-lost", Over::word);
    match since {
        Some(since) => eprintln!("back reason={word} seconds={}", since.elapsed().as_secs()),
        None => eprintln!("not let in reason={word}"),
    }
    if why == Some(Over::Refused) {
        std::thread::sleep(REFUSED);
    }
    if let Some(why) = why {
        line.last_word(&FromHand::Over(why));
    }
}

/// The whole conversation. `None`: the line is gone.
fn talk<'a>(hand: &'a Hand, line: &mut Line, hold: &mut Option<Hold<'a>>) -> Option<Over> {
    let mut challenge = [0u8; 32];
    if getrandom::fill(&mut challenge).is_err() {
        return Some(Over::Bad);
    }
    let times = hand.settings.times;
    let mut visit = Visit::new(&hand.settings.keyring, times, challenge, Instant::now());
    line.say(&FromHand::Offer(visit.offer())).ok()?;
    let mut waiting: VecDeque<Act> = VecDeque::new();
    loop {
        let wait = if waiting.is_empty() {
            TICK
        } else {
            Duration::from_millis(1)
        };
        line.listen(wait).ok()?;
        loop {
            let message = match line.next_message() {
                Ok(Some(message)) => message,
                Ok(None) => break,
                Err(_) => return Some(Over::Bad),
            };
            match visit.hear(message, Instant::now()) {
                Do::Nothing | Do::Warn(_) => {}
                Do::Begin => {
                    match Hold::begin(hand) {
                        Ok(h) => *hold = Some(h),
                        Err(why) => return Some(why),
                    }
                    let idle = u16::try_from(times.idle.as_secs()).unwrap_or(u16::MAX);
                    line.say(&FromHand::Yours { idle }).ok()?;
                }
                Do::Pointer { x, y, buttons } => waiting.push_back(Act::Pointer { x, y, buttons }),
                Do::Key { sym, down } => waiting.push_back(Act::Key { sym, down }),
                Do::Type(text) => waiting.extend(text.chars().map(Act::Char)),
                Do::End(why) => return Some(why),
            }
            if waiting.len() > WAITING_MAX {
                return Some(Over::Bad);
            }
        }
        match visit.look(Instant::now()) {
            Do::End(why) => return Some(why),
            Do::Warn(left) => line.say(&FromHand::Soon(left)).ok()?,
            _ => {}
        }
        // Without a hold there is no screen, and nothing that could wait for one.
        let Some(hold) = hold.as_mut() else { continue };
        if hand.turn.load(Ordering::SeqCst) != hold.turn {
            return Some(Over::Elsewhere);
        }
        for act in waiting.drain(..AT_ONCE.min(waiting.len())) {
            let done = match act {
                Act::Pointer { x, y, buttons } => hold.desk.pointer(x, y, buttons),
                Act::Key { sym, down } => hold.desk.key(sym, down),
                Act::Char(c) => hold.desk.char(c),
            };
            if done.is_err() {
                return Some(Over::NoScreen);
            }
        }
    }
}
