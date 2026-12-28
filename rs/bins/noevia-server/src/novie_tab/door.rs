//! The line to Novie's door: one `ssh` per request, one JSON line out, JSON lines back
//! (`rs/contracts/novie-door/examples.v1.json` holds the format's own examples).
//!
//! What comes back is read into the few events below and written anew for the page ([`Event::for_page`]). A field or
//! an event that is not named here goes nowhere, whatever the door sends. Her words are never in a log, an error or
//! a `Debug` output: nothing here that can hold them implements `Debug`.

use super::things::{By, ThingRefs, ThingRevs};
use super::Settings;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use base64::Engine as _;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::process::Stdio;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::time::timeout;

/// The door says something at least every 15 s; after this long without a word the line counts as broken.
pub const SILENCE: Duration = Duration::from_secs(45);
/// A short request is over by then or not at all.
pub const SHORT: Duration = Duration::from_secs(30);
/// The longest line: 512 KiB of her text with every byte escaped.
const LONGEST_LINE: usize = 4 * 1024 * 1024;
/// The most one short answer may hold (a page of history ends at 4 MiB of text by itself).
const LONGEST_ANSWER: usize = 32 * 1024 * 1024;
/// How much of a file goes in one line.
pub const PIECE: usize = 256 * 1024;
/// The name the pinned host key is filed under, so it does not depend on the address.
pub const HOST_ALIAS: &str = "novie-door";

/// An id the door gave out, or one a page sends back. Opaque; only its shape is looked at.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Id(String);

impl TryFrom<String> for Id {
    type Error = &'static str;
    fn try_from(v: String) -> Result<Self, Self::Error> {
        let good = (1..=64).contains(&v.len()) && v.bytes().all(is_plain);
        good.then_some(Id(v)).ok_or("not an id")
    }
}

impl From<Id> for String {
    fn from(v: Id) -> String {
        v.0
    }
}

fn is_plain(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'-' || b == b'_'
}

/// The unlock of one browser. It goes into that browser's cookie and into a request, and nowhere else: it has
/// neither `Debug` nor `Serialize`.
#[derive(Clone, Deserialize)]
#[serde(try_from = "String")]
pub struct Pass(String);

impl TryFrom<String> for Pass {
    type Error = &'static str;
    fn try_from(v: String) -> Result<Self, Self::Error> {
        let good = (16..=128).contains(&v.len()) && v.bytes().all(is_plain);
        good.then_some(Pass(v)).ok_or("not a pass")
    }
}

impl Pass {
    pub fn secret(&self) -> &str {
        &self.0
    }
}

/// `2026-12-24T14:00:00Z` and nothing longer.
#[derive(Clone, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Time(String);

impl TryFrom<String> for Time {
    type Error = &'static str;
    fn try_from(v: String) -> Result<Self, Self::Error> {
        let good = v.len() <= 32 && chrono::DateTime::parse_from_rfc3339(&v).is_ok();
        good.then_some(Time(v)).ok_or("not a time")
    }
}

impl From<Time> for String {
    fn from(v: Time) -> String {
        v.0
    }
}

impl Time {
    pub fn seconds_from(&self, now_ms: i64) -> i64 {
        chrono::DateTime::parse_from_rfc3339(&self.0)
            .map(|t| t.timestamp() - now_ms.div_euclid(1000))
            .unwrap_or(0)
    }
}

/// Which message of hers is newer: 13 digits, and a later one is always larger.
#[derive(Clone, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Mark(String);

impl TryFrom<String> for Mark {
    type Error = &'static str;
    fn try_from(v: String) -> Result<Self, Self::Error> {
        let good = v.len() == 13 && v.bytes().all(|b| b.is_ascii_digit());
        good.then_some(Mark(v)).ok_or("not a mark")
    }
}

impl From<Mark> for String {
    fn from(v: Mark) -> String {
        v.0
    }
}

/// The number that the new device shows and he types on one that opens her: six digits. It goes to the page that
/// asked for it and to the door, and has neither `Debug` nor `Serialize`.
#[derive(Clone, Deserialize)]
#[serde(try_from = "String")]
pub struct Number(String);

impl TryFrom<String> for Number {
    type Error = &'static str;
    fn try_from(v: String) -> Result<Self, Self::Error> {
        let good = v.len() == 6 && v.bytes().all(|b| b.is_ascii_digit());
        good.then_some(Number(v)).ok_or("not six digits")
    }
}

impl Number {
    pub fn digits(&self) -> &str {
        &self.0
    }
}

/// What a touch is for.
#[derive(Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Purpose {
    Unlock,
    Once,
    #[serde(rename = "add-key")]
    AddKey,
}

impl Purpose {
    /// What stands before the door's 32 bytes in the thing his passkey signs.
    fn label(self) -> &'static str {
        match self {
            Purpose::Unlock => "noevia/agents-door/unlock/v1",
            Purpose::Once => "noevia/agents-door/once/v1",
            Purpose::AddKey => "noevia/agents-door/add-key/v1",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Choice {
    Once,
    Deny,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolState {
    Started,
    Completed,
    Failed,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Once,
    Deny,
    Expired,
    Stopped,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Ending {
    Completed,
    Stopped,
    Failed,
}

/// Why an answer of hers failed. The page has the words; what it may offer depends on it.
#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Why {
    /// She has the message and answers it later. It must not be sent again.
    Kept,
    /// The line to her broke. She may have it and may still answer.
    Away,
    Model,
    /// She stopped at her step limit, and `text` is her own summary: an answer, not a fault.
    Limit,
    TooLong,
    Door,
    /// Also every reason this version does not know, and a door that gives none.
    #[serde(other)]
    Failed,
}

/// What kind of thing she is doing.
#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Planning,
    Diary,
    Memory,
    Reading,
    Looking,
    Listening,
    Searching,
    Browsing,
    Writing,
    Drawing,
    Terminal,
    Screen,
    Helping,
    Asking,
    Thinking,
    Shortening,
    /// Also every kind this version does not know: its title says what it is.
    #[serde(other)]
    Tool,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Progress {
    Started,
    Update,
    Done,
    Failed,
}

/// Foreign words for a passing line: one line of at most `MOST` characters, none of them invisible.
#[derive(Clone, Serialize, Deserialize)]
#[serde(from = "String", into = "String")]
pub struct Words<const MOST: usize>(String);

impl<const MOST: usize> From<Words<MOST>> for String {
    fn from(v: Words<MOST>) -> String {
        v.0
    }
}

impl<const MOST: usize> From<String> for Words<MOST> {
    fn from(v: String) -> Self {
        let mut seen = v.chars().filter(|c| !is_invisible(*c)).map(|c| {
            let breaks = c.is_control() || matches!(c, '\u{2028}' | '\u{2029}');
            if breaks {
                ' '
            } else {
                c
            }
        });
        let mut line: String = seen.by_ref().take(MOST).collect();
        if seen.next().is_some() {
            line.pop();
            line.push('…');
        }
        Words(line)
    }
}

/// Signs that show nothing and can turn or hide what stands beside them.
pub(super) fn is_invisible(c: char) -> bool {
    matches!(c, '\u{ad}' | '\u{61c}' | '\u{180e}' | '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}'
        | '\u{2060}'..='\u{206f}' | '\u{feff}' | '\u{fff9}'..='\u{fffb}' | '\u{e0000}'..='\u{e007f}')
}

/// A field that is only an extra: when it isn't what it should be, it is left out and her answer isn't lost for it.
fn if_good<'de, D, T>(d: D) -> Result<Option<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: serde::de::DeserializeOwned,
{
    Ok(serde_json::from_value(Value::deserialize(d)?).ok())
}

/// The same, where "there is none" (null) is something else than "nobody says" (not there, or not readable).
fn if_said<'de, D, T>(d: D) -> Result<Option<Option<T>>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: serde::de::DeserializeOwned,
{
    Ok(serde_json::from_value(Value::deserialize(d)?).ok())
}

/// The newest message she began herself, so one that answers nothing he wrote. Its words are in the history only.
#[derive(Serialize, Deserialize)]
pub struct Began {
    message: Id,
    at: Time,
    mark: Mark,
    /// He has seen it, on whatever device.
    seen: bool,
}

/// What became of a new device's request.
#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Asked {
    Waiting,
    Added,
    Over,
}

/// The new device that asks to open her. Its name is its own word for itself. The number is in no field here: he
/// reads it on that device.
#[derive(Serialize, Deserialize)]
pub struct Asking {
    ask: Id,
    name: Option<Words<40>>,
    since: Time,
    until: Time,
}

/// A passkey that opens her. One that was set by hand on her machine has only `noted`.
#[derive(Serialize, Deserialize)]
pub struct Held {
    ask: Option<Id>,
    name: Option<Words<40>>,
    at: Option<Time>,
    /// He has read that it was added.
    noted: bool,
}

/// Everything that opens her, and the request that waits. Not there with an older door.
#[derive(Serialize, Deserialize)]
pub struct Keys {
    most: u8,
    /// One that can't be read is none: the list still counts.
    #[serde(default, deserialize_with = "if_good")]
    asking: Option<Asking>,
    list: Vec<Held>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Who {
    Him,
    Novie,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mood {
    Awake,
    Answering,
    Asleep,
    Away,
}

/// The kinds of picture that are shown, by their content and never by what somebody says of them.
#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Picture {
    #[serde(rename = "image/png")]
    Png,
    #[serde(rename = "image/jpeg")]
    Jpeg,
    #[serde(rename = "image/webp")]
    Webp,
    #[serde(rename = "image/gif")]
    Gif,
}

impl Picture {
    pub fn of(bytes: &[u8]) -> Option<Self> {
        let webp = bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP");
        match bytes {
            b if b.starts_with(b"\x89PNG\r\n\x1a\n") => Some(Picture::Png),
            b if b.starts_with(b"\xff\xd8\xff") => Some(Picture::Jpeg),
            b if b.starts_with(b"GIF87a") || b.starts_with(b"GIF89a") => Some(Picture::Gif),
            _ if webp => Some(Picture::Webp),
            _ => None,
        }
    }

    pub fn word(self) -> &'static str {
        match self {
            Picture::Png => "image/png",
            Picture::Jpeg => "image/jpeg",
            Picture::Webp => "image/webp",
            Picture::Gif => "image/gif",
        }
    }
}

/// A picture of this chat that can be fetched by its id.
#[derive(Serialize, Deserialize)]
pub struct Shown {
    picture: Id,
    #[serde(rename = "type")]
    kind: Picture,
    size: u64,
}

/// What she is up to. `Own` is something of her own: what she writes about it herself is told, and a step if her door says one; never where it is or in which chat.
#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UpTo {
    Here,
    Elsewhere,
    Own,
    Night,
}

/// The step she is at, from a closed list. Her Diary is not on it: a word that isn't here is none at all.
#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AtStep {
    Planning,
    Memory,
    Reading,
    Looking,
    Listening,
    Searching,
    Browsing,
    Writing,
    Drawing,
    Terminal,
    Screen,
    Helping,
    Asking,
    Tool,
    /// Between two steps, and while she writes.
    Thinking,
}

#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Where {
    T3,
    Phone,
    Terminal,
    Tab,
}

/// `words` are hers, `thread` is the name of his chat with her. An older door has neither, nor `step` and `place`; one that can't be read is none, and the rest still counts.
#[derive(Serialize, Deserialize)]
pub struct Doing {
    kind: UpTo,
    #[serde(default, deserialize_with = "if_good")]
    words: Option<Words<60>>,
    #[serde(default, deserialize_with = "if_good")]
    done: Option<u32>,
    #[serde(default, deserialize_with = "if_good")]
    of: Option<u32>,
    #[serde(default, deserialize_with = "if_good")]
    since: Option<u64>,
    #[serde(default, deserialize_with = "if_good")]
    step: Option<AtStep>,
    #[serde(rename = "where", default, deserialize_with = "if_good")]
    place: Option<Where>,
    #[serde(default, deserialize_with = "if_good")]
    thread: Option<Words<60>>,
}

impl Doing {
    /// Only what belongs to its kind, whatever her door says: nothing of a night, and no place and no thread for something of her own.
    pub fn told(self) -> Self {
        let said = |w: Option<Words<60>>| w.filter(|w| !w.0.trim().is_empty());
        let (hers, elsewhere) = (
            matches!(self.kind, UpTo::Own | UpTo::Elsewhere),
            self.kind == UpTo::Elsewhere,
        );
        let words = said(self.words).filter(|_| hers);
        let counted = words.is_some();
        Doing {
            kind: self.kind,
            done: self.done.filter(|_| counted),
            of: self.of.filter(|_| counted),
            words,
            since: self.since.filter(|_| hers),
            step: self.step.filter(|_| hers),
            place: self.place.filter(|_| elsewhere),
            thread: said(self.thread).filter(|_| elsewhere),
        }
    }
}

/// Why she hasn't read a message yet.
#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NotYet {
    Asleep,
    /// Over a restart of hers. Its run is over, so it can't be taken back.
    Kept,
    /// Another one is before it. Also every reason this version does not know.
    #[serde(other)]
    Behind,
}

/// A file of his that is with her: its id, good for the next message, and what it is called.
#[derive(Serialize, Deserialize)]
pub struct Kept {
    file: Id,
    name: Words<120>,
    size: u64,
}

/// A message of his that she has and hasn't read, with his own words.
#[derive(Serialize, Deserialize)]
pub struct Waits {
    run: Id,
    message_id: Id,
    since: u64,
    why: NotYet,
    text: String,
    cut: bool,
    /// Not with an older door.
    #[serde(
        default,
        deserialize_with = "if_good",
        skip_serializing_if = "Option::is_none"
    )]
    files: Option<Vec<Kept>>,
}

/// When she can read a hint: after the step she is at, or, in the middle of one long thought, at the next one or the end.
#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Reads {
    Step,
    #[serde(other)]
    Thought,
}

/// A hint of his that she has and hasn't read. It belongs to the answer she is giving, so it can't be taken back alone.
#[derive(Serialize, Deserialize)]
pub struct Hint {
    run: Id,
    message_id: Id,
    since: u64,
    at: Reads,
    text: String,
    cut: bool,
}

/// What the door wants signed. Not `Serialize` on purpose: a browser only ever gets [`Options::for_browser`].
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Options {
    challenge: String,
    rp_id: String,
    allow_credentials: Vec<Key>,
    user_verification: String,
    timeout: u32,
}

impl Options {
    /// What the browser's passkey window is asked, built here from the five known fields.
    ///
    /// The same passkey signs him in to this app. A door that is not hers any more could send the app's own sign-in
    /// challenge, and his touch would sign somebody else in as him. So his passkey never signs the door's bytes: it
    /// signs `SHA-256(label, one zero byte, the 32 bytes)`, which is good for her door and nowhere else. The label
    /// says what he pressed. `own_site` is the app's own `rpId`. `None` when the door names another site, or when there
    /// are not exactly 32 bytes.
    pub fn for_browser(self, pressed: Purpose, own_site: &str) -> Option<Value> {
        if self.rp_id != own_site {
            return None;
        }
        let bytes = URL_SAFE_NO_PAD.decode(&self.challenge).ok()?;
        let bytes: [u8; 32] = bytes.try_into().ok()?;
        let mut signs = Sha256::new();
        signs.update(pressed.label());
        signs.update([0u8]);
        signs.update(bytes);
        let challenge = URL_SAFE_NO_PAD.encode(signs.finalize());
        Some(json!({
            "challenge": challenge,
            "rpId": own_site,
            "allowCredentials": self.allow_credentials,
            "userVerification": self.user_verification,
            "timeout": self.timeout,
        }))
    }
}

#[derive(Serialize, Deserialize)]
pub struct Key {
    #[serde(rename = "type")]
    kind: String,
    id: String,
}

/// The question on the approval card.
#[derive(Serialize, Deserialize)]
pub struct Card {
    run: Id,
    request: Id,
    generation: u64,
    command: String,
    reason: String,
    choices: Vec<Choice>,
    expires: Time,
}

/// Why the door says no. Codes only; the page has the words.
#[derive(Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Code {
    BadRequest,
    TooLarge,
    Locked,
    TouchRefused,
    ChallengeOver,
    NotFound,
    ApprovalOver,
    AlreadySent,
    TooMany,
    Away,
    /// A file isn't all there.
    Unfinished,
    /// All of it came, and it is another one than was said.
    FileBroken,
    NoRoom,
    /// Only pictures work: there is no place for other files.
    NoFolder,
    /// She was stopped before she read a hint: it went nowhere.
    NotRead,
    /// Another device asks already.
    Busy,
    /// Not the number the new device shows.
    WrongNumber,
    /// This passkey opens her already.
    KeyKnown,
    KeysFull,
    /// A thing description or value failed format checks.
    BadThing,
    /// Also every code this version does not know.
    #[serde(other)]
    DoorFailed,
}

impl Code {
    pub fn word(self) -> &'static str {
        match self {
            Code::BadRequest => "bad_request",
            Code::TooLarge => "too_large",
            Code::Locked => "locked",
            Code::TouchRefused => "touch_refused",
            Code::ChallengeOver => "challenge_over",
            Code::NotFound => "not_found",
            Code::ApprovalOver => "approval_over",
            Code::AlreadySent => "already_sent",
            Code::TooMany => "too_many",
            Code::Away => "away",
            Code::Unfinished => "unfinished",
            Code::FileBroken => "file_broken",
            Code::NoRoom => "no_room",
            Code::NoFolder => "no_folder",
            Code::NotRead => "not_read",
            Code::Busy => "busy",
            Code::WrongNumber => "wrong_number",
            Code::KeyKnown => "key_known",
            Code::KeysFull => "keys_full",
            Code::BadThing => "bad_thing",
            Code::DoorFailed => "door_failed",
        }
    }
}

#[derive(Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum Event {
    Challenge {
        challenge_id: Id,
        #[serde(rename = "for")]
        purpose: Purpose,
        options: Options,
        expires: Time,
    },
    Unlocked {
        pass: Pass,
        until: Time,
    },
    Locked,
    Accepted {
        run: Id,
    },
    /// A hint: she has it and hasn't read it.
    Added {
        run: Id,
        at: Reads,
    },
    /// A hint: she has read it.
    Read,
    /// A hint that came too late for its answer: it is her next message now, under this run.
    Queued {
        run: Id,
    },
    Asleep {
        until: Time,
    },
    Text {
        add: String,
    },
    Aside {
        text: String,
    },
    Tool {
        name: String,
        state: ToolState,
    },
    /// What she is doing right now. The same `step` again replaces the one before.
    Step {
        step: Id,
        kind: Kind,
        title: Words<40>,
        #[serde(default)]
        detail: Option<Words<60>>,
        /// When it began, in milliseconds.
        since: u64,
        state: Progress,
    },
    Approval(Card),
    ApprovalOver {
        request: Id,
        result: Outcome,
    },
    Reply {
        run: Id,
        result: Ending,
        text: String,
        cut: bool,
        pictures: u32,
        /// The pictures that can be fetched. Not with an older door.
        #[serde(default, deserialize_with = "if_good")]
        shown: Option<Vec<Shown>>,
        /// Live things attached to this message (at most 4). Not with an older door.
        #[serde(default, deserialize_with = "if_good")]
        things: Option<ThingRefs>,
        #[serde(default, deserialize_with = "if_good")]
        code: Option<Why>,
        #[serde(default, deserialize_with = "if_good")]
        steps: Option<u32>,
        #[serde(default, deserialize_with = "if_good")]
        seconds: Option<u32>,
    },
    Alive,
    Stopping {
        run: Id,
    },
    /// Files he took out of the box again.
    Dropped,
    Answered {
        request: Id,
        choice: Choice,
    },
    Message {
        message: Id,
        at: Time,
        who: Who,
        text: String,
        cut: bool,
        pictures: u32,
        /// The names of the files he sent with it, pictures left out.
        #[serde(default, deserialize_with = "if_good")]
        files: Option<Vec<Words<120>>>,
        #[serde(default, deserialize_with = "if_good")]
        shown: Option<Vec<Shown>>,
        #[serde(default, deserialize_with = "if_good")]
        things: Option<ThingRefs>,
        /// She began it herself. No other message has the field.
        #[serde(default, deserialize_with = "if_good")]
        began: Option<bool>,
    },
    /// A live thing fetched, listed, or updated at her door; checked in `things.rs` (Section 15).
    Thing {
        thing: Id,
        rev: u64,
        look: Value,
        values: Value,
        by: By,
        at: Time,
        back: bool,
        last: Value,
    },
    /// A concurrent edit changed the thing before his `base` rev (Section 15).
    Changed {
        thing: Id,
        rev: u64,
        look: Value,
        values: Value,
        by: By,
        at: Time,
        back: bool,
        last: Value,
    },
    /// A file on its way to her: how much of it has arrived.
    File {
        file: Id,
        have: u64,
    },
    /// A part of a picture.
    Piece {
        at: u64,
        data: String,
    },
    Page {
        older: Option<Id>,
    },
    State {
        unlocked: bool,
        until: Option<Time>,
        novie: Option<Mood>,
        wakes: Option<Time>,
        #[serde(default)]
        runs: Vec<Id>,
        /// Not there with an older door.
        #[serde(default, deserialize_with = "if_good")]
        waiting: Option<Vec<Waits>>,
        #[serde(default, deserialize_with = "if_good")]
        doing: Option<Box<Doing>>,
        /// Whether she can be told something in the middle of an answer. Not with an older door.
        #[serde(default, deserialize_with = "if_good")]
        steer: Option<bool>,
        #[serde(default, deserialize_with = "if_good")]
        added: Option<Vec<Hint>>,
        /// Not there with an older door, or when nobody can say just now: then the page keeps what it had.
        #[serde(default, deserialize_with = "if_said")]
        began: Option<Option<Box<Began>>>,
        /// The open chat, for `seen`. Not there with an older door.
        #[serde(default, deserialize_with = "if_good")]
        chat: Option<Id>,
        /// Revisions of active things in this chat. Not there with an older door.
        #[serde(default, deserialize_with = "if_good")]
        things: Option<ThingRevs>,
        /// Whether files keep their ids when a message is taken back. Without it the page offers none.
        #[serde(default, deserialize_with = "if_good")]
        files: Option<bool>,
        approval: Option<Card>,
        #[serde(default, deserialize_with = "if_good")]
        keys: Option<Box<Keys>>,
    },
    /// A new device asks to open her. Only this answer holds the number.
    KeyAsked {
        ask: Id,
        number: Number,
        until: Time,
    },
    KeyState {
        ask: Id,
        state: Asked,
    },
    KeyAdded {
        ask: Id,
        name: Option<Words<40>>,
        at: Time,
        count: u32,
    },
    KeyRefused {
        ask: Id,
    },
    KeyNoted {
        ask: Id,
    },
    /// He has seen what she began, up to here. It only goes forward, so it can be more than was asked for.
    Seen {
        mark: Mark,
    },
    Error {
        code: Code,
        #[serde(default)]
        retry_after: Option<u64>,
        #[serde(default)]
        run: Option<Id>,
        /// How often the number may still be tried.
        #[serde(default, deserialize_with = "if_good")]
        left: Option<u8>,
    },
    End,
    /// Something newer than this app: skipped.
    #[serde(other)]
    Unknown,
}

impl Event {
    /// What the page is told, or nothing. This list is the whole of what can reach a browser from the door.
    pub fn for_page(&self) -> Option<Value> {
        Some(match self {
            Event::Accepted { run } => json!({"event": "accepted", "run": run}),
            Event::Added { run, at } => json!({"event": "added", "run": run, "at": at}),
            Event::Read => json!({"event": "read"}),
            Event::Queued { run } => json!({"event": "queued", "run": run}),
            Event::Asleep { until } => json!({"event": "asleep", "until": until}),
            Event::Text { add } => json!({"event": "text", "add": add}),
            Event::Aside { text } => json!({"event": "aside", "text": text}),
            Event::Tool { name, state } => json!({"event": "tool", "name": name, "state": state}),
            Event::Step {
                step,
                kind,
                title,
                detail,
                since,
                state,
            } => {
                json!({"event": "step", "step": step, "kind": kind, "title": title, "detail": detail, "since": since, "state": state})
            }
            Event::Approval(card) => {
                let mut v = json!(card);
                v.as_object_mut()?.insert("event".into(), "approval".into());
                v
            }
            Event::ApprovalOver { request, result } => {
                json!({"event": "approval_over", "request": request, "result": result})
            }
            Event::Reply {
                run,
                result,
                text,
                cut,
                pictures,
                shown,
                things,
                code,
                steps,
                seconds,
            } => {
                let failed = matches!(result, Ending::Failed);
                let code = failed.then(|| code.unwrap_or(Why::Failed));
                let mut v = json!({"event": "reply", "run": run, "result": result, "code": code, "text": text, "cut": cut, "pictures": pictures,
                    "shown": shown.as_deref().unwrap_or_default(), "steps": steps, "seconds": seconds});
                if let (Some(things), Some(o)) = (
                    things.as_ref().filter(|t| !t.is_empty()),
                    v.as_object_mut(),
                ) {
                    o.insert("things".into(), json!(things));
                }
                v
            }
            Event::Alive => json!({"event": "alive"}),
            Event::End => json!({"event": "end"}),
            Event::Error {
                code,
                retry_after,
                run,
                left,
            } => Refusal::Door {
                code: *code,
                retry_after: *retry_after,
                run: run.clone(),
                left: *left,
            }
            .for_page(),
            Event::Challenge { .. }
            | Event::Unlocked { .. }
            | Event::Locked
            | Event::Stopping { .. }
            | Event::Dropped
            | Event::Answered { .. }
            | Event::Message { .. }
            | Event::Thing { .. }
            | Event::Changed { .. }
            | Event::File { .. }
            | Event::Piece { .. }
            | Event::Page { .. }
            | Event::State { .. }
            | Event::Seen { .. }
            | Event::KeyAsked { .. }
            | Event::KeyState { .. }
            | Event::KeyAdded { .. }
            | Event::KeyRefused { .. }
            | Event::KeyNoted { .. }
            | Event::Unknown => return None,
        })
    }

    pub fn is_last(&self) -> bool {
        matches!(self, Event::End | Event::Error { .. })
    }
}

/// Why there is no good answer.
#[derive(Clone, PartialEq)]
pub enum Refusal {
    Door {
        code: Code,
        retry_after: Option<u64>,
        run: Option<Id>,
        left: Option<u8>,
    },
    /// The line didn't come up, broke off, or was silent for too long. What became of the request is not known.
    Lost,
    /// The door speaks a newer version of the format.
    Update,
    /// Something that is not the format.
    Odd,
}

impl Refusal {
    pub fn code(code: Code) -> Self {
        Refusal::Door {
            code,
            retry_after: None,
            run: None,
            left: None,
        }
    }

    pub fn word(&self) -> &'static str {
        match self {
            Refusal::Door { code, .. } => code.word(),
            Refusal::Lost => "lost",
            Refusal::Update => "update",
            Refusal::Odd => "door_failed",
        }
    }

    pub fn for_page(&self) -> Value {
        let (retry_after, run, left) = match self {
            Refusal::Door {
                retry_after,
                run,
                left,
                ..
            } => (*retry_after, run.clone(), *left),
            _ => (None, None, None),
        };
        let mut v = json!({"event": "error", "code": self.word(), "retry_after": retry_after});
        if let (Some(run), Some(o)) = (run, v.as_object_mut()) {
            o.insert("run".into(), json!(run));
        }
        if let (Some(left), Some(o)) = (left, v.as_object_mut()) {
            o.insert("left".into(), json!(left));
        }
        v
    }
}

/// One request. `fields` is put together by this app, never taken over from a page.
pub struct Ask {
    pub id: String,
    line: Vec<u8>,
}

impl Ask {
    pub fn new(what: &'static str, fields: Value) -> Self {
        Ask::with_id(new_uuid(), what, fields)
    }

    pub fn with_id(id: String, what: &'static str, fields: Value) -> Self {
        let mut body = Map::new();
        body.insert("v".into(), json!(1));
        body.insert("id".into(), json!(id));
        body.insert("do".into(), json!(what));
        if let Value::Object(more) = fields {
            body.extend(more);
        }
        let mut line = Value::Object(body).to_string().into_bytes();
        line.push(b'\n');
        Ask { id, line }
    }

    #[cfg(test)]
    pub fn body(&self) -> Value {
        serde_json::from_slice(&self.line).unwrap_or_default()
    }
}

/// Random (version 4).
pub fn new_uuid() -> String {
    use rand_core::RngCore;
    let mut b = [0u8; 16];
    rand_core::OsRng.fill_bytes(&mut b);
    let [_, _, _, _, _, _, six, _, eight, ..] = &mut b;
    *six = (*six & 0x0f) | 0x40;
    *eight = (*eight & 0x3f) | 0x80;
    let hex: String = b.iter().map(|x| format!("{x:02x}")).collect();
    let part = |from: usize, to: usize| hex.get(from..to).unwrap_or_default();
    [
        part(0, 8),
        part(8, 12),
        part(12, 16),
        part(16, 20),
        part(20, 32),
    ]
    .join("-")
}

/// `ssh` with everything it may do switched off but the one thing: say a line to the door and read the answer. No
/// command, no forwarding, no agent, no settings of this machine; one key, and one host key that must match.
pub fn ssh_arguments(s: &Settings) -> Vec<String> {
    s.line.arguments(HOST_ALIAS)
}

/// One program on a machine of his, reached over `ssh`: who to be there, where it is, and the two files.
#[derive(Clone)]
pub struct Line {
    pub user: String,
    pub at: std::net::SocketAddr,
    pub key_file: std::path::PathBuf,
    pub host_key_file: std::path::PathBuf,
    /// Where `ssh` itself is found.
    pub path: String,
}

impl Line {
    pub fn arguments(&self, alias: &str) -> Vec<String> {
        arguments(self, alias)
    }

    /// Starts `ssh`. Dropping the child ends it.
    pub fn start(&self, alias: &str) -> std::io::Result<Child> {
        Command::new("ssh")
            .args(self.arguments(alias))
            .env_clear()
            .env("PATH", &self.path)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
    }
}

fn arguments(s: &Line, alias: &str) -> Vec<String> {
    let mut args: Vec<String> = ["-F", "none", "-T", "-a", "-x"].map(String::from).into();
    let known = format!("UserKnownHostsFile={}", s.host_key_file.display());
    let alias = format!("HostKeyAlias={alias}");
    for option in [
        "BatchMode=yes",
        "IdentitiesOnly=yes",
        "IdentityAgent=none",
        "PreferredAuthentications=publickey",
        "StrictHostKeyChecking=yes",
        &alias,
        &known,
        "GlobalKnownHostsFile=/dev/null",
        "HostKeyAlgorithms=ssh-ed25519",
        "UpdateHostKeys=no",
        "ClearAllForwardings=yes",
        "PermitLocalCommand=no",
        "ControlMaster=no",
        "ControlPath=none",
        "ConnectTimeout=5",
        "ServerAliveInterval=15",
        "ServerAliveCountMax=2",
        "LogLevel=QUIET",
    ] {
        args.extend(["-o".into(), option.into()]);
    }
    args.extend([
        "-i".into(),
        s.key_file.display().to_string(),
        "-l".into(),
        s.user.clone(),
        "-p".into(),
        s.at.port().to_string(),
        "--".into(),
        s.at.ip().to_string(),
    ]);
    args
}

/// An answer on its way. Dropping it ends the `ssh`; she goes on by herself.
pub struct Answer {
    _ssh: Child,
    lines: Lines<BufReader<ChildStdout>>,
}

impl Answer {
    pub async fn next(&mut self, wait: Duration) -> Result<Event, Refusal> {
        self.lines.next(wait).await
    }
}

/// Starts the line, says the request and has nothing more to say.
pub async fn open(settings: &Settings, ask: Ask) -> Result<Answer, Refusal> {
    let (answer, mut say) = open_to_say_more(settings, ask).await?;
    let _ = timeout(SHORT, say.shutdown()).await;
    Ok(answer)
}

/// The pieces of a file go on the line after the request.
pub async fn say_piece(to: &mut ChildStdin, piece: &[u8]) -> Result<(), Refusal> {
    let line = format!("{{\"data\":\"{}\"}}\n", STANDARD.encode(piece));
    match timeout(SHORT, to.write_all(line.as_bytes())).await {
        Ok(Ok(())) => Ok(()),
        _ => Err(Refusal::Lost),
    }
}

/// Starts the line and says the request; more can be said on it.
pub async fn open_to_say_more(
    settings: &Settings,
    ask: Ask,
) -> Result<(Answer, ChildStdin), Refusal> {
    let mut ssh = settings.line.start(HOST_ALIAS).map_err(|_| Refusal::Lost)?;
    let (Some(mut say), Some(hear)) = (ssh.stdin.take(), ssh.stdout.take()) else {
        return Err(Refusal::Lost);
    };
    let Ask { id, line } = ask;
    // An `ssh` that is already gone shows as an answer that never begins.
    let _ = timeout(SHORT, say.write_all(&line)).await;
    let lines = Lines::new(BufReader::new(hear), id);
    Ok((Answer { _ssh: ssh, lines }, say))
}

/// The bytes in a line of the door: ordinary base64.
pub fn bytes_of(data: &str) -> Option<Vec<u8>> {
    STANDARD.decode(data).ok()
}

/// A short request: everything it answered before its `end`, or why not.
pub async fn once(settings: &Settings, ask: Ask) -> Result<Vec<Event>, Refusal> {
    let all = async {
        let mut answer = open(settings, ask).await?;
        let mut events = Vec::new();
        loop {
            match answer.next(SHORT).await? {
                Event::End => return Ok(events),
                Event::Error {
                    code,
                    retry_after,
                    run,
                    left,
                } => {
                    return Err(Refusal::Door {
                        code,
                        retry_after,
                        run,
                        left,
                    })
                }
                event => events.push(event),
            }
            if answer.lines.read > LONGEST_ANSWER {
                return Err(Refusal::Odd);
            }
        }
    };
    timeout(SHORT, all).await.unwrap_or(Err(Refusal::Lost))
}

#[derive(Deserialize)]
struct Head {
    v: u64,
    id: Option<String>,
    n: u64,
    event: Option<String>,
}

/// Reads the answer to one request: whole lines, for this request, in order, each an [`Event`].
pub struct Lines<R> {
    from: R,
    id: String,
    n: u64,
    over: bool,
    read: usize,
    line: Vec<u8>,
}

impl<R: tokio::io::AsyncBufRead + Unpin> Lines<R> {
    pub fn new(from: R, id: String) -> Self {
        Lines {
            from,
            id,
            n: 0,
            over: false,
            read: 0,
            line: Vec::new(),
        }
    }

    /// The next event this app knows. After the last one there is nothing more to ask for.
    pub async fn next(&mut self, wait: Duration) -> Result<Event, Refusal> {
        loop {
            if self.over {
                return Err(Refusal::Lost);
            }
            timeout(wait, self.whole_line())
                .await
                .unwrap_or(Err(Refusal::Lost))?;
            let head: Head = serde_json::from_slice(&self.line).map_err(|_| Refusal::Odd)?;
            if head.v != 1 {
                return Err(Refusal::Update);
            }
            let event = match serde_json::from_slice(&self.line) {
                Ok(event) => event,
                // Only a passing line beside her answer. One that can't be read is left out, and the answer goes on.
                Err(_) if head.event.as_deref() == Some("step") => Event::Unknown,
                Err(_) => return Err(Refusal::Odd),
            };
            // The door leaves the id out only when it could not read ours.
            let ours = head.id.as_deref() == Some(self.id.as_str())
                || (head.id.is_none() && matches!(event, Event::Error { .. }));
            if !ours || head.n != self.n {
                return Err(Refusal::Odd);
            }
            self.n += 1;
            self.over = event.is_last();
            if !matches!(event, Event::Unknown) {
                return Ok(event);
            }
        }
    }

    async fn whole_line(&mut self) -> Result<(), Refusal> {
        self.line.clear();
        loop {
            let piece = self.from.fill_buf().await.map_err(|_| Refusal::Lost)?;
            if piece.is_empty() {
                return Err(Refusal::Lost);
            }
            let end = piece.iter().position(|b| *b == b'\n');
            let taken = end.map_or(piece.len(), |i| i + 1);
            self.line
                .extend_from_slice(piece.get(..taken).unwrap_or_default());
            self.from.consume(taken);
            self.read += taken;
            if self.line.len() > LONGEST_LINE {
                return Err(Refusal::Odd);
            }
            if end.is_some() {
                return Ok(());
            }
        }
    }
}
