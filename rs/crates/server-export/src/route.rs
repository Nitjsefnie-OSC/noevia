//! `GET /api/export/conversations` (core `server/routes/export.cjs`, #1315): the signed-in user's
//! own chats as a ZIP, read from that user's directory on disk.
//!
//! What Node hands `buildExport`, read fresh for every request (owner decision 2026-10-12 on
//! sbstndalton/noevia#1315: the front exports what is on disk; a Node process's unsaved or stale
//! in-memory copy is an accepted, documented difference):
//!
//! - `freeChats`: `UI_DATA_DIR/users/<id>/free-chats.json`; missing is `[]`, and a JSON value that
//!   is not a list is `[]` (core workspace.cjs since #1420).
//! - `projects`: `projects.json`'s `projects` (missing file, `null`, a non-object or a missing /
//!   `null` `projects` is `[]`, core rust-projects.cjs `readProjectsFile`), with the Diary-internal
//!   projects left out (`diary-extras.cjs` `internalProject`: id `cowork-diary-extras` or starting
//!   with `cowork-chat-context-`). An entry Node's workspace load or that filter throws on (not an
//!   object, or an id that is not a string) is Node's 500.
//! - `readHistory(id)`: core projects.cjs `readHistory`, `JSON.parse(history-<safe id>.json).history
//!   || []` with every failure (an id that sanitises to nothing, a missing or unreadable file,
//!   invalid JSON) read as `[]`.
//!
//! Not in Node (sbstndalton/noevia#4507): the entries a cap moved to a chat's archive
//! (`history-<safe id>.archive.jsonl`, server-projects `transcript`) come first in its history.
//!
//! Tenant scope: the only directory read is the one [`server_projects::store::user_dir`] derives
//! from the user id the request gate returned; chat ids name files only after Node's
//! `[^a-zA-Z0-9_-]` reduction, so no id reaches another directory. Nothing is written here (the
//! audit row is the caller's, after a successful build, as in Node).
//!
//! No lock is taken to read (#1824), except to open the two files of a chat with an archive: a save
//! moves entries from one to the other, so both are opened, and the archive's length taken, under the
//! transcript lock. They are read after it is released: a transcript is replaced by a rename, so the
//! open file stays the old one, and an archive only grows. Every other writer, of projects.json and
//! free-chats.json, replaces the file by rename (core workspace.cjs `atomicJson`, rust-projects.cjs
//! `save` through it, source-text.cjs's restore, server-store `write_shared_projects` for
//! server-projects), so a reader sees the old file or the new one, never half of one. The one
//! non-rename copy, core workspace.cjs `claimLegacy`'s `cpSync`, fills a user directory that did not
//! exist before; a read of a half-copied file fails to parse and is refused (500), never exported.
//!
//! Memory (#1824, sbstndalton/noevia#4507): the limits protect the server's memory, not the reader of
//! the export, so none of them refuses a chat. A transcript up to [`HISTORY_READ_CAP`] (12 MiB, #1830)
//! and [`MAX_FILE_VALUES`] is parsed as a whole, as Node does; a larger one, and every archive, is read
//! one message at a time, each within [`MESSAGE_CAP`], [`MAX_FILE_VALUES`] and [`MAX_FILE_DEPTH`] once
//! its versions and thinking, which are never exported, are taken out. The ZIP is made in a
//! temporary file without a name in the data folder (in memory while it is a few MiB), readable by
//! nobody else and gone once it is closed. Peak resident memory: tests/peak_memory.rs.
//!
//! Files are opened without following a symlink and without blocking on a FIFO. A chat whose files
//! cannot be read, or a message in one, is a [`Hole`]: the export says so in that chat's place and in
//! README.md, and goes on (a directory in the transcript's place is Node's empty history).
//!
//! Narrower admission than Node, as refusals, never as different bytes:
//! - a free-chats.json that is not JSON, or a projects.json whose `projects` is not a list or that
//!   is not JSON (Node at load would export an empty list, or keep its earlier copy): 500;
//! - a metadata file with a value this port cannot hold (js-json `Refusal::Unsupported`), over
//!   [`META_READ_CAP`] or the value / depth bounds, symlinked or not regular: 500.
use crate::assemble::{self, Hole, Limits, Messages};
use crate::disk::{Disk, Space, Spool};
use js_json::wtf16;
use js_json::JValue;
use std::fs::File;
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

/// The largest free-chats.json or projects.json read.
pub const META_READ_CAP: u64 = 16 * 1024 * 1024;
/// The largest transcript parsed as a whole (#1824).
pub const HISTORY_READ_CAP: u64 = 12 * 1024 * 1024;
/// The most of one message that is read: more than the 30 MiB the app stores in a whole chat, because the versions of a
/// message (`branches`) hold the chat that followed each of them.
pub const MESSAGE_READ_CAP: u64 = 32 * 1024 * 1024;
/// The most of one message that is exported, without its versions and thinking. The app stores about 16 MiB of it
/// (server-projects `history_known`: 8 MiB of `content`, 8 MiB of `toolCalls`).
pub const MESSAGE_CAP: usize = crate::markdown::MAX_MESSAGE_BYTES;
/// The most JSON values (every array, object, string, number and literal, keys included) in one
/// tree (a file, or a message of a large one), counted on the text before any tree is built (#1824).
pub const MAX_FILE_VALUES: usize = 500_000;
/// The deepest nesting of one tree, counted the same way.
pub const MAX_FILE_DEPTH: usize = 40;

const DIARY_EXTRAS: &str = "cowork-diary-extras";
const CHAT_CONTEXT_PREFIX: &str = "cowork-chat-context-";
/// A coworker's backing project (server-projects `store::SPECIALIST_PREFIX`).
const SPECIALIST_PREFIX: &str = "specialist-";

/// What the route answers.
#[derive(Debug)]
pub enum Outcome {
    /// 200, `application/zip`: the ZIP, at its start, and its length; `day` is
    /// `new Date(when).toISOString().slice(0, 10)`.
    Zip { zip: Spool, len: u64, day: String },
    /// 413 `{"error": message}`; nothing is audited or sent.
    TooLarge(String),
    /// The server's drive is too full for it ([`crate::disk`]); nothing is left behind, audited or sent.
    NoSpace,
    /// 500 `{"error":"Internal error"}` (core http.cjs errorResponse for a thrown error).
    Internal,
}

/// Asks glibc to hand freed heap back to the OS (#1833). An export builds tens of MiB in a
/// blocking-pool thread's arena and frees it; glibc keeps much of it, so a long-running front sat
/// well above one export's peak. Call once an export's ZIP is sent or dropped; exports run one at a
/// time, so a full trim is cheap. A no-op off glibc Linux (crate mem-return holds the one unsafe call).
pub fn return_memory() {
    mem_return::trim();
}

/// The export of the user `user_id` under `data_dir` (UI_DATA_DIR) at `now_ms`.
pub fn export(data_dir: &Path, user_id: &str, now_ms: i64) -> Outcome {
    export_within(data_dir, user_id, now_ms, Limits::default())
}

/// [`export`] within other limits (tests).
pub fn export_within(data_dir: &Path, user_id: &str, now_ms: i64, limits: Limits) -> Outcome {
    export_on(data_dir, user_id, now_ms, limits, crate::disk::space())
}

/// [`export_within`] on a drive whose room `space` tells.
pub fn export_on(
    data_dir: &Path,
    user_id: &str,
    now_ms: i64,
    limits: Limits,
    space: Space,
) -> Outcome {
    let Ok(dir) = server_projects::store::user_dir(data_dir, user_id) else {
        return Outcome::Internal; // workspace.cjs userDir throws
    };
    let Some(day) = day(now_ms) else {
        return Outcome::Internal;
    };
    let free = match free_chats(&dir) {
        Ok(v) => v,
        Err(()) => return Outcome::Internal,
    };
    let projects = match projects(&dir) {
        Ok(v) => v,
        Err(()) => return Outcome::Internal,
    };
    match assemble::build_export(
        &free,
        &projects,
        |id| messages(&dir, id),
        now_ms,
        limits,
        &Disk::new(data_dir, space),
    ) {
        Ok((zip, len)) => Outcome::Zip { zip, len, day },
        Err(assemble::Error::TooLarge | assemble::Error::Zip(crate::Error::Limit)) => {
            Outcome::TooLarge(assemble::too_large_message(limits))
        }
        Err(assemble::Error::Zip(crate::Error::Io(std::io::ErrorKind::StorageFull))) => {
            eprintln!(
                "noevia-server: an export was stopped, the drive of the data folder is almost full"
            );
            Outcome::NoSpace
        }
        Err(e) => {
            if let assemble::Error::Zip(crate::Error::Io(kind)) = &e {
                eprintln!("noevia-server: the export's temporary file failed ({kind})");
            }
            Outcome::Internal
        }
    }
}

/// `YYYY-MM-DD` of `now_ms` (UTC), years 0..=9999 only.
fn day(now_ms: i64) -> Option<String> {
    let t = chrono::DateTime::<chrono::Utc>::from_timestamp_millis(now_ms)?;
    if !(0..=9999).contains(&chrono::Datelike::year(&t)) {
        return None;
    }
    Some(t.format("%Y-%m-%d").to_string())
}

/// Why a file was not read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ReadFault {
    /// Over the cap.
    TooLarge,
    /// Not a regular file reached without a symlink (a symlink, a FIFO, a socket, a device):
    /// refused, never followed or waited on (#1824).
    NotRegular,
    /// A directory, or a read error: what Node's readFileSync throws inside its try.
    Unreadable,
}

/// The file and its length; `Ok(None)` when it is missing. Opened without following a symlink and
/// without blocking on a FIFO; only a regular file is opened.
fn open(file: &Path) -> Result<Option<(File, u64)>, ReadFault> {
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let f = match options.open(file) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        // ELOOP: the last component is a symlink.
        Err(e) if e.raw_os_error() == Some(libc::ELOOP) => return Err(ReadFault::NotRegular),
        Err(_) => return Err(ReadFault::Unreadable),
    };
    let meta = f.metadata().map_err(|_| ReadFault::Unreadable)?;
    if meta.is_dir() {
        return Err(ReadFault::Unreadable); // EISDIR in Node
    }
    if !meta.is_file() {
        return Err(ReadFault::NotRegular);
    }
    Ok(Some((f, meta.len())))
}

/// The open file's bytes, at most `cap`.
fn bytes_of(f: impl Read, len: u64, cap: u64) -> Result<Vec<u8>, ReadFault> {
    if len > cap {
        return Err(ReadFault::TooLarge);
    }
    let mut bytes = Vec::new();
    bytes
        .try_reserve_exact(usize::try_from(len).unwrap_or(0))
        .map_err(|_| ReadFault::TooLarge)?;
    f.take(cap.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|_| ReadFault::Unreadable)?;
    if bytes.len() as u64 > cap {
        return Err(ReadFault::TooLarge);
    }
    Ok(bytes)
}

fn read_capped(file: &Path, cap: u64) -> Result<Option<Vec<u8>>, ReadFault> {
    match open(file)? {
        Some((f, len)) => bytes_of(f, len, cap).map(Some),
        None => Ok(None),
    }
}

/// Whether a JSON-ish text is within [`MAX_FILE_VALUES`] (every array, object, string, number and
/// literal, keys included) and [`MAX_FILE_DEPTH`], counted without allocating. Strings are skipped
/// as Node's parser would, so brackets inside them do not count.
fn within_bounds(text: &str) -> bool {
    let (mut values, mut depth, mut in_string, mut escaped, mut in_token) =
        (0usize, 0usize, false, false, false);
    for b in text.bytes() {
        if in_string {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_string = false;
            }
            continue;
        }
        let token = b.is_ascii_alphanumeric() || matches!(b, b'-' | b'+' | b'.');
        if token && !in_token {
            values += 1;
        }
        in_token = token;
        match b {
            b'"' => {
                in_string = true;
                values += 1;
            }
            b'[' | b'{' => {
                values += 1;
                depth += 1;
                if depth > MAX_FILE_DEPTH {
                    return false;
                }
            }
            b']' | b'}' => depth = depth.saturating_sub(1),
            _ => {}
        }
        if values > MAX_FILE_VALUES {
            return false;
        }
    }
    true
}

/// `fs.readFileSync(file, 'utf8')`: the bytes as text, moved when they are UTF-8 (the usual case)
/// and replaced by their lossy decoding otherwise, so at most one copy is held at a time.
fn text_of(bytes: Vec<u8>) -> String {
    match String::from_utf8(bytes) {
        Ok(s) => s,
        Err(e) => String::from_utf8_lossy(e.as_bytes()).into_owned(),
    }
}

/// `JSON.parse(text)`, lone surrogates kept: `Ok(None)` where JSON.parse throws, `Err` where this
/// port cannot hold the value.
fn parse(text: &str) -> Result<Option<JValue>, ()> {
    match wtf16::parse(text) {
        Ok(v) => Ok(Some(v)),
        Err(wtf16::Refusal::Invalid) => Ok(None),
        Err(wtf16::Refusal::Unsupported) => Err(()),
    }
}

/// A metadata file's value: `Ok(None)` when it is missing; any refusal is a 500.
fn read_meta(file: &Path) -> Result<Option<JValue>, ()> {
    let Some(bytes) = read_capped(file, META_READ_CAP).map_err(|_| ())? else {
        return Ok(None);
    };
    let text = text_of(bytes);
    if !within_bounds(&text) {
        return Err(());
    }
    // Not JSON: Node would read an empty list (or keep its copy); refused here.
    parse(&text)?.ok_or(()).map(Some)
}

fn free_chats(dir: &Path) -> Result<JValue, ()> {
    match read_meta(&dir.join(server_projects::chats::FREE_CHATS_FILE))? {
        Some(v @ JValue::Arr(_)) => Ok(v),
        _ => Ok(JValue::Arr(Vec::new())),
    }
}

fn projects(dir: &Path) -> Result<JValue, ()> {
    let Some(parsed) = read_meta(&dir.join(server_projects::store::PROJECTS_FILE))? else {
        return Ok(JValue::Arr(Vec::new()));
    };
    let items = match take(parsed, "projects") {
        JValue::Undefined | JValue::Null => return Ok(JValue::Arr(Vec::new())),
        JValue::Arr(items) => items,
        _ => return Err(()),
    };
    let mut visible = Vec::with_capacity(items.len());
    for project in items {
        // The workspace load reads `project.provider` and sets `project.modes` (a TypeError on null
        // and on a primitive in strict mode); internalProject calls `project.id.startsWith`.
        let JValue::Obj(_) = project else {
            return Err(());
        };
        let Some(id) = project.get("id").as_str() else {
            return Err(());
        };
        if id == DIARY_EXTRAS
            || id.starts_with(CHAT_CONTEXT_PREFIX)
            || id.starts_with(SPECIALIST_PREFIX)
        {
            continue;
        }
        visible.push(project);
    }
    Ok(JValue::Arr(visible))
}

/// `value[key]`, moved out of an object (`undefined` for anything else: an array's or a
/// primitive's own `projects` / `history` is undefined).
fn take(value: JValue, key: &str) -> JValue {
    match value {
        JValue::Obj(items) => items
            .into_iter()
            .find(|(k, _)| k == key)
            .map_or(JValue::Undefined, |(_, v)| v),
        _ => JValue::Undefined,
    }
}

/// core chat-lists.cjs `safeChatId(id)`: `String(id ?? '')` reduced to `[A-Za-z0-9_-]`; `None`
/// where `String()` throws.
fn safe_chat_id(id: &JValue) -> Option<String> {
    let s = if id.is_nullish() {
        String::new()
    } else {
        js_json::to_js_string(id).ok()?
    };
    Some(
        s.chars()
            .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
            .collect(),
    )
}

/// The history file Node's readHistory would read for this chat id, if any.
pub fn history_file(dir: &Path, id: &JValue) -> Option<PathBuf> {
    let safe = safe_chat_id(id)?;
    if safe.is_empty() {
        return None; // historyPath throws 'invalid chat id', inside readHistory's try
    }
    Some(dir.join(format!("history-{safe}.json")))
}

type Opened = Result<Option<(File, u64)>, ReadFault>;

/// The chat's messages, its archived ones first.
fn messages(dir: &Path, id: &JValue) -> Messages<'static> {
    let Some((safe, file)) = safe_chat_id(id).zip(history_file(dir, id)) else {
        return Box::new(std::iter::empty());
    };
    let archive = server_projects::history::archive_file(dir, &safe);
    let both: Result<(Opened, Opened), _> =
        server_projects::transcript::read_with_archive(dir, &safe, || {
            (open(&archive), open(&file))
        });
    let Ok((archive, transcript)) = both else {
        return hole(Hole::Rest); // the lock stayed taken
    };
    let older: Messages<'static> = match archive {
        Ok(Some((f, len))) => archived(f, len),
        Ok(None) => Box::new(std::iter::empty()),
        Err(_) => hole(Hole::Older),
    };
    let newer: Messages<'static> = match transcript {
        Ok(Some((f, len))) => stored(f, len),
        Ok(None) | Err(ReadFault::Unreadable) => Box::new(std::iter::empty()),
        Err(_) => hole(Hole::Rest),
    };
    Box::new(older.chain(newer))
}

fn hole(h: Hole) -> Messages<'static> {
    Box::new(std::iter::once(Err(h)))
}

/// One stored message's bytes as its value.
fn message_of(bytes: Vec<u8>) -> Result<JValue, Hole> {
    let text = text_of(match exported_text(&bytes) {
        Some(less) => less,
        None => bytes,
    });
    if text.len() > MESSAGE_CAP || !within_bounds(&text) {
        return Err(Hole::Large);
    }
    parse(&text).ok().flatten().ok_or(Hole::Damaged)
}

/// A large message without its fields that are never exported, cut out of the text, so that they cost no tree. `None`: it
/// is small, or not an object written as expected, and is taken as it is.
fn exported_text(message: &[u8]) -> Option<Vec<u8>> {
    if message.len() < 64 * 1024 {
        return None;
    }
    let mut scan = Scan { from: message };
    scan.expect(b'{')?;
    let mut out = vec![b'{'];
    while scan.next_byte()? != b'}' {
        let key = scan.value()?.ok()?;
        scan.expect(b':')?;
        let value = scan.value()?.ok()?;
        let name = key.trim_ascii().strip_prefix(b"\"")?.strip_suffix(b"\"")?;
        if std::str::from_utf8(name).map_or(true, assemble::exported_field) {
            if out.len() > 1 {
                out.push(b',');
            }
            out.extend_from_slice(&key);
            out.push(b':');
            out.extend_from_slice(&value);
        }
        if scan.next_byte()? == b',' {
            scan.expect(b',')?;
        }
    }
    scan.expect(b'}')?;
    out.push(b'}');
    scan.next_byte().is_none().then_some(out)
}

/// The archive's messages, a line at a time; `len` is what it held when it was opened.
fn archived(f: File, len: u64) -> Messages<'static> {
    let mut lines = BufReader::new(f.take(len));
    let mut over = false;
    Box::new(std::iter::from_fn(move || loop {
        if over {
            return None;
        }
        let mut line = Vec::new();
        match (&mut lines)
            .take(MESSAGE_READ_CAP + 1)
            .read_until(b'\n', &mut line)
        {
            Ok(0) => return None,
            Ok(_) => {}
            Err(_) => {
                over = true;
                return Some(Err(Hole::Older));
            }
        }
        if line.len() as u64 > MESSAGE_READ_CAP && line.last() != Some(&b'\n') {
            if skip_line(&mut lines).is_err() {
                over = true;
            }
            return Some(Err(Hole::Large));
        }
        if !line.trim_ascii().is_empty() {
            return Some(message_of(line));
        }
    }))
}

fn skip_line(lines: &mut impl BufRead) -> std::io::Result<()> {
    loop {
        let block = lines.fill_buf()?;
        if block.is_empty() {
            return Ok(());
        }
        let end = block.iter().position(|b| *b == b'\n');
        let used = end.map_or(block.len(), |at| at + 1);
        lines.consume(used);
        if end.is_some() {
            return Ok(());
        }
    }
}

/// The transcript's messages: core's readHistory for one parsed as a whole, `.history || []` with invalid JSON as `[]`;
/// a larger one, or one this port cannot hold whole, message by message.
fn stored(mut f: File, len: u64) -> Messages<'static> {
    match bytes_of(&mut f, len, HISTORY_READ_CAP) {
        Ok(bytes) => {
            let text = text_of(bytes);
            if within_bounds(&text) {
                match parse(&text) {
                    Ok(None) => return Box::new(std::iter::empty()),
                    Ok(Some(parsed)) => {
                        return match take(parsed, "history") {
                            JValue::Arr(items) => Box::new(items.into_iter().map(Ok)),
                            v if !v.truthy() => Box::new(std::iter::empty()),
                            _ => hole(Hole::Rest), // not a list: Node's TypeError
                        };
                    }
                    Err(()) => {}
                }
            }
        }
        Err(ReadFault::TooLarge) => {}
        Err(_) => return Box::new(std::iter::empty()),
    }
    if f.seek(SeekFrom::Start(0)).is_err() {
        return hole(Hole::Rest);
    }
    let mut scan = Scan {
        from: BufReader::with_capacity(256 * 1024, f),
    };
    if scan.seek_history().is_none() {
        return hole(Hole::Rest);
    }
    let mut over = false;
    Box::new(std::iter::from_fn(move || {
        if over {
            return None;
        }
        match scan.message() {
            Some(Some(m)) => Some(m.and_then(message_of)),
            Some(None) => {
                over = true;
                None
            }
            None => {
                over = true;
                Some(Err(Hole::Rest))
            }
        }
    }))
}

/// Finds the messages of a transcript, `{ "history": [ … ], … }`, without holding more than one. `None` from any of its
/// steps: the file does not go on as JSON does.
struct Scan<R> {
    from: R,
}

impl<R: BufRead> Scan<R> {
    fn peek(&mut self) -> Option<u8> {
        self.from.fill_buf().ok()?.first().copied()
    }

    /// The next byte that is not a space, not taken.
    fn next_byte(&mut self) -> Option<u8> {
        loop {
            let b = self.peek()?;
            if !b.is_ascii_whitespace() {
                return Some(b);
            }
            self.from.consume(1);
        }
    }

    fn expect(&mut self, want: u8) -> Option<()> {
        (self.next_byte()? == want).then(|| self.from.consume(1))
    }

    /// One value (or key) up to the `,`, `:`, `]` or `}` after it; its bytes, or [`Hole::Large`] past the cap.
    fn value(&mut self) -> Option<Result<Vec<u8>, Hole>> {
        let (mut depth, mut in_string, mut escaped) = (0usize, false, false);
        let mut out = Vec::new();
        let mut size = 0u64;
        loop {
            let block = self.from.fill_buf().ok()?;
            if block.is_empty() {
                return None;
            }
            let mut used = 0;
            let mut end = false;
            for b in block {
                if in_string {
                    if escaped {
                        escaped = false;
                    } else if *b == b'\\' {
                        escaped = true;
                    } else if *b == b'"' {
                        in_string = false;
                    }
                } else {
                    match b {
                        b',' | b':' | b']' | b'}' if depth == 0 => {
                            end = true;
                            break;
                        }
                        b'"' => in_string = true,
                        b'[' | b'{' => depth += 1,
                        b']' | b'}' => depth -= 1,
                        _ => {}
                    }
                }
                used += 1;
            }
            size = size.saturating_add(used as u64);
            if size <= MESSAGE_READ_CAP {
                out.extend_from_slice(block.get(..used).unwrap_or_default());
            } else {
                out = Vec::new();
            }
            self.from.consume(used);
            if end {
                return Some(if size > MESSAGE_READ_CAP {
                    Err(Hole::Large)
                } else {
                    Ok(out)
                });
            }
        }
    }

    /// Up to the first message.
    fn seek_history(&mut self) -> Option<()> {
        self.expect(b'{')?;
        loop {
            let key = self.value()?.ok()?;
            self.expect(b':')?;
            if key.trim_ascii() == b"\"history\"" {
                return self.expect(b'[');
            }
            let _ = self.value()?;
            self.expect(b',')?;
        }
    }

    /// The next message's bytes; `Some(None)` after the last.
    fn message(&mut self) -> Option<Option<Result<Vec<u8>, Hole>>> {
        if self.next_byte()? == b']' {
            return Some(None);
        }
        let got = self.value()?;
        match self.next_byte()? {
            b',' => self.from.consume(1),
            b']' => {}
            _ => return None,
        }
        Some(Some(got))
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn chat_ids_never_leave_the_users_directory() {
        let dir = Path::new("/d/users/u");
        for (id, want) in [
            (
                JValue::Str("../../other/history-x".into()),
                "history-otherhistory-x.json",
            ),
            (JValue::Str("a/b\\c".into()), "history-abc.json"),
            (JValue::Num(12.0), "history-12.json"),
        ] {
            assert_eq!(history_file(dir, &id).unwrap(), dir.join(want));
        }
        for id in [
            JValue::Null,
            JValue::Undefined,
            JValue::Str("../..".into()),
            JValue::Str(String::new()),
        ] {
            assert_eq!(history_file(dir, &id), None);
        }
    }

    #[test]
    fn day_is_utc_and_bounded() {
        assert_eq!(day(0).unwrap(), "1970-01-01");
        assert_eq!(day(1_800_000_000_000).unwrap(), "2027-01-15");
        assert_eq!(day(i64::MAX), None);
    }
}
