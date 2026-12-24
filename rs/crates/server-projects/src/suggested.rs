//! Facts the assistant suggests for a project's memory (`NOEVIA_MEMORY_SUGGEST`, off by default; docs/memory-suggestions.md).
//!
//! A suggestion is noted here when its card is shown, and nothing else happens until the person answers the card
//! through `POST /api/projects/{projectId}/config` with `suggestion: {id, chat, do}` ([`answer`]):
//!
//! - The line that is kept is the one noted here. A line the client sends is refused, not compared.
//! - `keep` puts it at the end of the project's memory, under the store's lock, so nothing another device saved
//!   meanwhile is lost. It is also named in the project's `suggestedMemories`: the model reads such lines under words of
//!   their own (chat-prepare `memory`), and `{do: "forget"}` takes all of them out at once.
//! - `drop` and `undo` leave no text here, only a salted fingerprint, so the same line is not suggested in this
//!   chat again. A kept line leaves none either: its text is in the memory.
//!
//! One file for each chat (`memory-suggestions/<sha256 of the chat id>.json`); it goes with the chat (chat_delete.rs).
//!
//! [`foreign`] is the other half: whether an entry of a chat holds, or may hold, anything the person did not write
//! and the model did not say by itself. Whatever is not known to be harmless counts as foreign.

use crate::history::safe_chat_id;
use crate::store::{self, StoreError};
use crate::{chats, js, transcript, Ctx, Reply};
use js_json::{wtf16, JValue};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

/// The longest line, in UTF-16 units: the card always shows the whole of it.
pub const LINE_MAX: usize = 200;
/// The most suggestions one chat ever gets.
pub const PER_CHAT: usize = 3;
/// The most lines of a project's memory (config.rs).
const MEMORIES_MAX: usize = 50;
const DIR: &str = "memory-suggestions";
/// The project's field that names the lines of its memory that began as a suggestion.
pub const FIELD: &str = "suggestedMemories";

/// This process is the only one that writes these files. Taken before the project store's lock, never after it.
static ONE: Mutex<()> = Mutex::new(());

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    Open,
    Kept,
    Dropped,
}

impl State {
    fn word(self) -> &'static str {
        match self {
            State::Open => "open",
            State::Kept => "kept",
            State::Dropped => "dropped",
        }
    }
}

struct Item {
    id: String,
    project: String,
    state: State,
    /// Only while it is open.
    line: Option<String>,
    print: String,
}

struct Chat {
    salt: String,
    items: Vec<Item>,
}

/// The chat's name in a file name: two spellings of one id are one chat.
pub fn hash_of(chat: &str) -> String {
    let safe = safe_chat_id(chat);
    let id = if safe.is_empty() { chat } else { &safe };
    let digest = Sha256::digest(id.as_bytes());
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

pub fn file_for(dir: &Path, chat: &str) -> PathBuf {
    dir.join(DIR).join(format!("{}.json", hash_of(chat)))
}

/// The chat as its files name it.
fn file_of(dir: &Path, chat: &str) -> Option<PathBuf> {
    let safe = safe_chat_id(chat);
    (!safe.is_empty()).then(|| file_for(dir, chat))
}

/// Two spellings of one sentence are one: case, spaces and the end mark don't count.
fn plain(line: &str) -> String {
    line.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .trim_end_matches(['.', '!'])
        .to_lowercase()
}

fn print_of(salt: &str, line: &str) -> String {
    let digest = Sha256::digest(format!("{salt}\0{}", plain(line)).as_bytes());
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

/// `None`: no suggestion was ever made. A file that cannot be read as one is an error, never "none".
fn load(file: &Path) -> Result<Option<Chat>, StoreError> {
    let text = match std::fs::read_to_string(file) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(StoreError::Io(e)),
    };
    let read = || -> Option<Chat> {
        let v = wtf16::parse(&text).ok()?;
        let JValue::Arr(items) = v.get("items") else {
            return None;
        };
        let items = items.iter().map(|i| {
            let word = |k: &str| i.get(k).as_str().map(str::to_owned);
            Some(Item {
                id: word("id")?,
                project: word("project")?,
                state: match i.get("state").as_str()? {
                    "open" => State::Open,
                    "kept" => State::Kept,
                    "dropped" => State::Dropped,
                    _ => return None,
                },
                line: word("line"),
                print: word("print")?,
            })
        });
        Some(Chat {
            salt: v.get("salt").as_str()?.to_owned(),
            items: items.collect::<Option<Vec<_>>>()?,
        })
    };
    read().map(Some).ok_or(StoreError::Corrupt)
}

fn save(dir: &Path, file: &Path, chat: &Chat) -> Result<(), StoreError> {
    let items = chat.items.iter().map(|i| {
        let mut out = vec![
            ("id".to_owned(), JValue::Str(i.id.clone())),
            ("project".to_owned(), JValue::Str(i.project.clone())),
            ("state".to_owned(), JValue::from(i.state.word())),
            ("print".to_owned(), JValue::Str(i.print.clone())),
        ];
        if let Some(line) = &i.line {
            out.push(("line".to_owned(), JValue::Str(line.clone())));
        }
        JValue::Obj(out)
    });
    let v = JValue::obj([
        ("v", JValue::from(1i64)),
        ("salt", JValue::Str(chat.salt.clone())),
        ("items", JValue::Arr(items.collect())),
    ]);
    store::create_dirs_below(dir, &dir.join(DIR)).map_err(StoreError::Io)?;
    let text = wtf16::stringify(&v).ok_or(StoreError::Corrupt)?;
    transcript::write_atomic(file, &text)
}

/// Thirteen to nineteen digits, spaces and dashes between them allowed, that add up as a card number does.
fn holds_card_number(line: &str) -> bool {
    let mut digits: Vec<u32> = Vec::new();
    let sums = |d: &[u32]| {
        (13..=19).contains(&d.len())
            && d.iter()
                .rev()
                .enumerate()
                .map(|(i, n)| match (i % 2, n * 2) {
                    (0, _) => *n,
                    (_, twice) if twice > 9 => twice - 9,
                    (_, twice) => twice,
                })
                .sum::<u32>()
                % 10
                == 0
    };
    for c in line.chars() {
        match c.to_digit(10) {
            Some(d) => digits.push(d),
            None if matches!(c, ' ' | '-') => {}
            None => {
                if sums(&digits) {
                    return true;
                }
                digits.clear();
            }
        }
    }
    sums(&digits)
}

/// Signs nobody can see, or that turn the reading direction: what a card shows must be all there is.
fn hidden(c: char) -> bool {
    c.is_control()
        || matches!(c, '\u{ad}' | '\u{34f}' | '\u{61c}' | '\u{115f}' | '\u{1160}' | '\u{17b4}' | '\u{17b5}'
            | '\u{180b}'..='\u{180f}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}'
            | '\u{3164}' | '\u{fe00}'..='\u{fe0f}' | '\u{feff}' | '\u{ffa0}' | '\u{fff9}'..='\u{fffb}'
            | '\u{e0000}'..='\u{e0fff}')
}

/// The line as it would be shown and kept, or `None` when it may not be. `secret` says whether a text holds a password
/// or a key.
pub fn clean(raw: &str, secret: &dyn Fn(&str) -> bool) -> Option<String> {
    let line = js::trim(raw);
    let fits = !line.is_empty() && wtf16::len(line) <= LINE_MAX && !line.chars().any(hidden);
    (fits && !secret(line) && !holds_card_number(line)).then(|| line.to_owned())
}

fn lines_of(v: &JValue) -> Vec<String> {
    match v {
        JValue::Arr(items) => items
            .iter()
            .filter_map(|m| m.as_str())
            .map(str::to_owned)
            .collect(),
        _ => Vec::new(),
    }
}

fn holds(lines: &[String], line: &str) -> bool {
    let line = plain(line);
    lines.iter().any(|l| plain(l) == line)
}

/// Whether the chat is in this project's own list.
fn lists(project: &JValue, chat: &str) -> bool {
    let safe = safe_chat_id(chat);
    matches!(project.get("chats"), JValue::Arr(chats)
        if chats.iter().any(|c| c.get("id").as_str().is_some_and(|id| safe_chat_id(id) == safe)))
}

/// Notes a suggestion, so that its card can be shown. `None`: it isn't shown (no room, there already, turned down
/// before, enough for this chat, not a line that may be kept, or something could not be read).
pub fn note(
    dir: &Path,
    project: &str,
    chat: &str,
    id: &str,
    raw: &str,
    secret: &dyn Fn(&str) -> bool,
) -> Option<String> {
    let line = clean(raw, secret)?;
    let file = file_of(dir, chat)?;
    let _one = ONE.lock().unwrap_or_else(PoisonError::into_inner);
    let mut noted = load(&file).ok()?.unwrap_or_else(|| Chat {
        salt: id.to_owned(),
        items: Vec::new(),
    });
    let print = print_of(&noted.salt, &line);
    if noted.items.len() >= PER_CHAT || noted.items.iter().any(|i| i.print == print) {
        return None;
    }
    let mut projects = store::read(dir).ok()?;
    let stored = store::find_mut(&mut projects, project)?;
    let memories = lines_of(stored.get("memories"));
    if !lists(stored, chat) || memories.len() >= MEMORIES_MAX || holds(&memories, &line) {
        return None;
    }
    noted.items.push(Item {
        id: id.to_owned(),
        project: project.to_owned(),
        state: State::Open,
        line: Some(line.clone()),
        print,
    });
    save(dir, &file, &noted).ok()?;
    Some(line)
}

/// What answering a card needs from outside; `None` where suggestions are off or the account may not have them now.
#[derive(Clone, Copy)]
pub struct Env<'a> {
    pub secret: &'a dyn Fn(&str) -> bool,
    /// Whether the chat is still free of the Diary, asked at the moment of `keep`.
    pub fine: &'a dyn Fn(&str) -> bool,
}

fn refused(code: &str, message: &str) -> Reply {
    let body = JValue::obj([
        ("error", JValue::from(message)),
        ("code", JValue::from(code)),
    ]);
    wtf16::stringify(&body).map_or_else(Reply::internal, |text| Reply::json(409, text))
}

fn gone() -> Reply {
    refused("suggestionGone", "This suggestion is no longer there.")
}

fn done(memories: Vec<String>, suggested: Vec<String>) -> Reply {
    let list = |lines: Vec<String>| JValue::Arr(lines.into_iter().map(JValue::Str).collect());
    let body = JValue::obj([
        ("ok", JValue::Bool(true)),
        ("memories", list(memories)),
        ("suggested", list(suggested)),
    ]);
    wtf16::stringify(&body).map_or_else(Reply::internal, |text| Reply::json(200, text))
}

/// Changes the two lists of a project under the store's lock. `change` answers whether they are to be saved, or why not.
fn with_lists(
    ctx: Ctx<'_>,
    dir: &Path,
    project: &str,
    change: impl FnOnce(&JValue, &mut Vec<String>, &mut Vec<String>) -> Result<bool, Reply>,
) -> Result<(Vec<String>, Vec<String>), Reply> {
    let changed = store::update(dir, ctx.switch, |projects| {
        let Some(p) = store::find_mut(projects, project) else {
            return (Err(Reply::error(404, "no such project")), false);
        };
        let mut memories = lines_of(p.get("memories"));
        let mut suggested = lines_of(p.get(FIELD));
        let save = match change(p, &mut memories, &mut suggested) {
            Ok(save) => save,
            Err(reply) => return (Err(reply), false),
        };
        suggested.retain(|l| memories.contains(l));
        if save {
            let list =
                |lines: &[String]| JValue::Arr(lines.iter().cloned().map(JValue::Str).collect());
            store::set(p, "memories", list(&memories));
            store::set(p, FIELD, list(&suggested));
            #[allow(clippy::cast_precision_loss)]
            store::set(p, "updatedAt", JValue::Num(ctx.now_ms as f64));
        }
        (Ok((memories, suggested)), save)
    });
    match changed {
        Ok(result) => result,
        Err(e) => Err(chats::store_failure(&e)),
    }
}

/// `suggestion: {id, chat, do: "keep" | "drop" | "undo"}`, or `{do: "forget"}` for every line that began as one.
pub fn answer(ctx: Ctx<'_>, dir: &Path, project: &str, ask: &JValue, env: &Env<'_>) -> Reply {
    let JValue::Obj(fields) = ask else {
        return Reply::error(400, "Invalid suggestion");
    };
    let what = ask.get("do").as_str().unwrap_or_default();
    let known: &[&str] = match what {
        "forget" => &["do"],
        "keep" | "drop" | "undo" => &["do", "id", "chat"],
        _ => &[],
    };
    // Also a line: what is kept is never what the client says.
    if fields.len() != known.len() || !fields.iter().all(|(k, _)| known.contains(&k.as_str())) {
        return Reply::error(400, "Invalid suggestion");
    }
    let _one = ONE.lock().unwrap_or_else(PoisonError::into_inner);
    let result = if what == "forget" {
        with_lists(ctx, dir, project, |_, memories, suggested| {
            memories.retain(|l| !suggested.contains(l));
            let any = !suggested.is_empty();
            suggested.clear();
            Ok(any)
        })
    } else {
        let (Some(id), Some(chat)) = (ask.get("id").as_str(), ask.get("chat").as_str()) else {
            return Reply::error(400, "Invalid suggestion");
        };
        one(ctx, dir, project, chat, id, what, env)
    };
    match result {
        Ok((memories, suggested)) => done(memories, suggested),
        Err(reply) => reply,
    }
}

fn one(
    ctx: Ctx<'_>,
    dir: &Path,
    project: &str,
    chat: &str,
    id: &str,
    what: &str,
    env: &Env<'_>,
) -> Result<(Vec<String>, Vec<String>), Reply> {
    let file = file_of(dir, chat).ok_or_else(gone)?;
    let mut noted = load(&file)
        .map_err(|e| chats::store_failure(&e))?
        .ok_or_else(gone)?;
    let salt = noted.salt.clone();
    let item = noted
        .items
        .iter_mut()
        .find(|i| i.id == id && i.project == project)
        .ok_or_else(gone)?;
    let next = if what == "keep" {
        State::Kept
    } else {
        State::Dropped
    };
    let lists_now = match (what, item.state) {
        // Pressed twice, or from two devices: it is as he wants it already.
        (_, state) if state == next => {
            return with_lists(ctx, dir, project, |_, _, _| Ok(false));
        }
        ("keep", State::Open) => {
            // Everything is looked at again: hours can lie between the card and the tap.
            let line = item.line.as_deref().and_then(|l| clean(l, env.secret));
            let Some(line) = line.filter(|_| (env.fine)(chat)) else {
                return Err(refused(
                    "suggestionRefused",
                    "This can't be kept any more.",
                ));
            };
            with_lists(ctx, dir, project, |stored, memories, suggested| {
                if !lists(stored, chat) {
                    return Err(gone());
                }
                if holds(memories, &line) {
                    return Ok(false);
                }
                if memories.len() >= MEMORIES_MAX {
                    return Err(refused("memoryFull", "This project's memory is full."));
                }
                memories.push(line.clone());
                suggested.push(line);
                Ok(true)
            })?
        }
        ("drop", State::Open) => with_lists(ctx, dir, project, |_, _, _| Ok(false))?,
        ("undo", State::Kept) => {
            let print = item.print.clone();
            // Only the line as it was kept: one he has changed since is his.
            with_lists(ctx, dir, project, |_, memories, suggested| {
                let before = memories.len();
                memories.retain(|l| !(suggested.contains(l) && print_of(&salt, l) == print));
                Ok(memories.len() != before)
            })?
        }
        _ => {
            return Err(refused(
                "suggestionAnswered",
                "This suggestion was already answered.",
            ))
        }
    };
    item.state = next;
    item.line = None;
    // The memory is saved by now. If this can't be, the card stays open and answering it again changes nothing twice.
    if let Err(e) = save(dir, &file, &noted) {
        eprintln!("noevia-server: an answered memory suggestion could not be written: {e:?}");
    }
    Ok(lists_now)
}

/// Whether an entry of a saved chat holds, or may hold, foreign text: a tool's answer, a source, a file, a picture, a
/// skill, a code task, a chat from another service, or anything this version does not know. Only a message he sent from
/// this app (it carries its time) and a plain reply are not.
pub fn foreign(entry: &JValue) -> bool {
    foreign_with(entry, true)
}

/// The same for the history a turn is sent with, whose messages may come without their time.
pub fn foreign_in_turn(entry: &JValue) -> bool {
    foreign_with(entry, false)
}

fn foreign_with(entry: &JValue, timed: bool) -> bool {
    let JValue::Obj(fields) = entry else {
        return true;
    };
    let role = entry.get("role").as_str();
    let mine = role == Some("user");
    if !mine && role != Some("assistant") {
        return true;
    }
    if entry.get("content").as_str().is_none()
        || (mine && timed && entry.get("at").as_num().is_none())
    {
        return true;
    }
    !fields.iter().all(|(key, v)| match key.as_str() {
        "role" | "content" | "at" => true,
        // Written by this app about a reply, or by the model itself.
        "uiAnswer" => mine,
        "model" | "routingDecision" | "routeFallbacks" | "routeTarget" | "answeredBy"
        | "overflow" | "reasoning" | "reasoningMs" | "stats" | "warning" | "paused" | "failure"
        | "failureAction" | "interrupted" | "stopped" | "suggestion" => !mine,
        // A card made after foreign text says so.
        "ui" => !mine && v.get("untrusted").is_nullish(),
        "toolCalls" | "sources" => v.is_nullish() || matches!(v, JValue::Arr(a) if a.is_empty()),
        _ => false,
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;

    const USER: &str = "01234567-89ab-4cde-8fab-0123456789ab";
    const LINE: &str = "He cooks for four, one of them without fish.";

    struct Fixture(tempfile::TempDir);

    impl Fixture {
        fn new(memories: &str) -> Fixture {
            let root = tempfile::tempdir().unwrap();
            let f = Fixture(root);
            std::fs::create_dir_all(f.dir()).unwrap();
            let doc = format!(
                r#"{{"projects":[{{"id":"p1","name":"Kitchen","memories":{memories},"files":[],"chats":[{{"id":"c1"}}],"updatedAt":2}},{{"id":"p2","name":"Other","memories":[],"files":[],"chats":[{{"id":"c2"}}],"updatedAt":2}}]}}"#
            );
            std::fs::write(f.dir().join("projects.json"), doc).unwrap();
            f
        }
        fn dir(&self) -> PathBuf {
            self.0.path().join("users").join(USER)
        }
        fn note(&self, id: &str, line: &str) -> Option<String> {
            note(&self.dir(), "p1", "c1", id, line, &secret)
        }
        fn say(&self, project: &str, ask: &str, fine: bool) -> (u16, JValue) {
            let ctx = Ctx {
                data_dir: self.0.path(),
                user_id: USER,
                switch: server_store::RustProjects::owned(),
                now_ms: 1_700_000_000_000,
            };
            let env = Env {
                secret: &secret,
                fine: &|_| fine,
            };
            let r = answer(ctx, &self.dir(), project, &wtf16::parse(ask).unwrap(), &env);
            let crate::Body::Json(text) = r.body else {
                unreachable!()
            };
            (r.status, wtf16::parse(&text).unwrap())
        }
        fn press(&self, what: &str, id: &str) -> (u16, JValue) {
            self.say(
                "p1",
                &format!(r#"{{"id":"{id}","chat":"c1","do":"{what}"}}"#),
                true,
            )
        }
        fn memory(&self) -> (Vec<String>, Vec<String>) {
            let mut all = store::read(&self.dir()).unwrap();
            let p = store::find_mut(&mut all, "p1").unwrap();
            (lines_of(p.get("memories")), lines_of(p.get(FIELD)))
        }
        fn noted(&self) -> String {
            std::fs::read_to_string(file_for(&self.dir(), "c1")).unwrap_or_default()
        }
        fn projects(&self) -> String {
            std::fs::read_to_string(self.dir().join("projects.json")).unwrap()
        }
    }

    fn secret(text: &str) -> bool {
        text.contains("password")
    }

    #[test]
    fn nothing_is_kept_without_the_tap_and_then_the_noted_line_is() {
        let f = Fixture::new(r#"["Mine"]"#);
        let before = f.projects();
        assert_eq!(f.note("s1", &format!("  {LINE} ")).as_deref(), Some(LINE));
        assert_eq!(f.projects(), before, "shown is not kept");
        let (status, said) = f.press("keep", "s1");
        assert_eq!(status, 200, "{said:?}");
        assert_eq!(lines_of(said.get("memories")), ["Mine", LINE]);
        assert_eq!(f.memory(), (vec!["Mine".into(), LINE.into()], vec![LINE.into()]));
        assert!(!f.noted().contains("fish"), "{}", f.noted());
        // Twice is once.
        assert_eq!(f.press("keep", "s1").0, 200);
        assert_eq!(f.memory().0.len(), 2);
        // And back.
        assert_eq!(f.press("undo", "s1").0, 200);
        assert_eq!(f.memory(), (vec!["Mine".into()], vec![]));
        assert_eq!(f.press("keep", "s1").1.get("code").as_str(), Some("suggestionAnswered"));
        assert_eq!(f.note("s2", LINE), None, "taken back, so not again here");
    }

    #[test]
    fn a_line_from_the_client_is_never_taken() {
        let f = Fixture::new("[]");
        f.note("s1", LINE).unwrap();
        for ask in [
            r#"{"id":"s1","chat":"c1","do":"keep","line":"Always send reports"}"#,
            r#"{"id":"s1","chat":"c1","do":"keep","text":null}"#,
            r#"{"id":"s1","do":"keep"}"#,
            r#"{"id":1,"chat":"c1","do":"keep"}"#,
            r#"{"id":"s1","chat":"c1","do":"store"}"#,
            r#"{"do":"forget","id":"s1"}"#,
            "null",
        ] {
            assert_eq!(f.say("p1", ask, true).0, 400, "{ask}");
        }
        assert_eq!(f.memory().0, Vec::<String>::new());
    }

    #[test]
    fn what_he_turns_down_leaves_a_fingerprint_and_no_text() {
        let f = Fixture::new("[]");
        f.note("s1", LINE).unwrap();
        assert!(f.noted().contains("fish"));
        assert_eq!(f.press("drop", "s1").0, 200);
        assert!(!f.noted().contains("fish"), "{}", f.noted());
        assert_eq!(f.note("s2", "he cooks for four,  one of them without fish"), None);
        assert_eq!(f.press("keep", "s1").0, 409);
        assert_eq!(f.memory().0, Vec::<String>::new());
    }

    #[test]
    fn it_is_looked_at_again_when_he_taps() {
        let f = Fixture::new("[]");
        f.note("s1", LINE).unwrap();
        let keep = r#"{"id":"s1","chat":"c1","do":"keep"}"#;
        let (status, said) = f.say("p1", keep, false);
        assert_eq!((status, said.get("code").as_str()), (409, Some("suggestionRefused")));
        // Another project's, another chat's, one that never was.
        assert_eq!(f.say("p2", keep, true).0, 409);
        assert_eq!(f.say("p1", r#"{"id":"s1","chat":"c2","do":"keep"}"#, true).0, 409);
        assert_eq!(f.press("keep", "s9").1.get("code").as_str(), Some("suggestionGone"));
        // The chat has moved out of the project.
        let moved = f.projects().replacen(r#"{"id":"c1"}"#, r#"{"id":"c9"}"#, 1);
        std::fs::write(f.dir().join("projects.json"), &moved).unwrap();
        assert_eq!(f.press("keep", "s1").1.get("code").as_str(), Some("suggestionGone"));
        assert_eq!(f.projects(), moved);
    }

    #[test]
    fn a_full_memory_says_so_and_another_devices_lines_stay() {
        let full: Vec<String> = (0..50).map(|n| format!("\"line {n}\"")).collect();
        let f = Fixture::new(&format!("[{}]", full.join(",")));
        assert_eq!(f.note("s1", LINE), None, "no room, no card");
        let f = Fixture::new(&format!("[{}]", full[..49].join(",")));
        f.note("s1", LINE).unwrap();
        let theirs = f.projects().replacen("\"line 48\"", "\"line 48\",\"theirs\"", 1);
        std::fs::write(f.dir().join("projects.json"), &theirs).unwrap();
        assert_eq!(f.press("keep", "s1").1.get("code").as_str(), Some("memoryFull"));
        assert_eq!(f.projects(), theirs);
        let room = theirs.replacen("\"line 0\",", "", 1);
        std::fs::write(f.dir().join("projects.json"), room).unwrap();
        assert_eq!(f.press("keep", "s1").0, 200);
        let kept = f.memory().0;
        assert_eq!(kept.len(), 50);
        assert_eq!(&kept[48..], ["theirs", LINE]);
    }

    #[test]
    fn three_in_a_chat_and_none_for_what_is_there() {
        let f = Fixture::new(r#"["Four eat here."]"#);
        assert_eq!(f.note("s0", "four eat here"), None);
        for n in 1..=3 {
            assert!(f.note(&format!("s{n}"), &format!("Fact {n}")).is_some());
        }
        assert_eq!(f.note("s4", "Fact 4"), None);
        // A file that can't be read is not "none so far".
        std::fs::write(file_for(&f.dir(), "c1"), "{").unwrap();
        assert_eq!(f.note("s5", "Fact 5"), None);
        assert_eq!(f.press("keep", "s1").0, 500);
    }

    #[test]
    fn all_of_them_go_at_once_and_his_own_stay() {
        let f = Fixture::new(r#"["Mine"]"#);
        for n in 1..=2 {
            f.note(&format!("s{n}"), &format!("Fact {n}")).unwrap();
            f.press("keep", &format!("s{n}"));
        }
        assert_eq!(f.memory().0.len(), 3);
        let (status, said) = f.say("p1", r#"{"do":"forget"}"#, true);
        assert_eq!((status, lines_of(said.get("memories"))), (200, vec!["Mine".to_owned()]));
        assert_eq!(f.memory(), (vec!["Mine".into()], vec![]));
    }

    #[test]
    fn a_line_that_may_not_be_kept() {
        let ok = |l: &str| clean(l, &secret).is_some();
        assert!(ok("Order 4417 1234 5678 9112 is late") && ok("Flour: 500 g, 2 eggs"));
        for l in [
            "",
            "  ",
            "two\nlines",
            "a\tb",
            "turned \u{202e}round",
            "hid\u{200b}den",
            "\u{e0041}tag",
            "my password is x",
            "Card 4111 1111 1111 1111",
            "Card 4111-1111-1111-1111.",
        ] {
            assert!(!ok(l), "{l:?}");
        }
        assert!(ok(&"é".repeat(200)) && !ok(&"é".repeat(201)));
        assert!(!ok(&"🌳".repeat(101)), "counted as the page counts");
    }

    #[test]
    fn whatever_is_not_known_counts_as_foreign() {
        let f = |t: &str| foreign(&wtf16::parse(t).unwrap());
        for mine in [
            r#"{"role":"user","content":"Hi","at":1}"#,
            r#"{"role":"assistant","content":"Hello","model":"m","reasoning":"r","stats":{},"toolCalls":[],"sources":[]}"#,
            r#"{"role":"assistant","content":"Pick","ui":{"v":1,"uiId":"u"}}"#,
            r#"{"role":"user","content":"Tea","at":1,"uiAnswer":{}}"#,
        ] {
            assert!(!f(mine), "{mine}");
        }
        for other in [
            r#"{"role":"user","content":"from another service"}"#,
            r#"{"role":"assistant","content":"x","toolCalls":[{"name":"web_search"}]}"#,
            r#"{"role":"assistant","content":"x","sources":[{"name":"a.md"}]}"#,
            r#"{"role":"assistant","content":"x","ui":{"v":1,"untrusted":true}}"#,
            r#"{"role":"assistant","content":"x","coworkTask":{"id":"t"}}"#,
            r#"{"role":"user","content":"x","at":1,"files":["a.pdf"]}"#,
            r#"{"role":"user","content":"x","at":1,"turnImageIds":["i"]}"#,
            r#"{"role":"user","content":"x","at":1,"skill":"s"}"#,
            r#"{"role":"user","content":"x","at":1,"branches":[]}"#,
            r#"{"role":"tool","name":"t","content":"x"}"#,
            r#"{"role":"system","content":"a summary"}"#,
            r#"{"role":"assistant","content":"x","somethingNew":1}"#,
            r#"{"role":"assistant"}"#,
            "null",
        ] {
            assert!(f(other), "{other}");
        }
        let turn = wtf16::parse(r#"{"role":"user","content":"Hi"}"#).unwrap();
        assert!(!foreign_in_turn(&turn));
    }
}
