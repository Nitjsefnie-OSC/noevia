//! Conversation export assembly (#1315): core `server/chat-export.cjs` `buildExport`, ported as
//! behaviour on top of [`crate::ZipWriter`] and [`crate::markdown`].
//!
//! The caller supplies the tenant's free chats and projects (as `ws.freeChats || []` and
//! `ws.projects || []` would be) and, per chat, its messages one at a time ([`Messages`]), in the
//! order Node calls `readHistory(chat.id)`. No route, audit or switch lives here: this is the
//! export's bytes, not its endpoint.
//!
//! Byte compatibility: entry names (slug, id part, collision suffixes), the per-chat Markdown,
//! `README.md`, and `conversations.json` exactly as `JSON.stringify(…, null, 2)` indented by four
//! spaces, with `reasoning` and the variant fields (`answers`, `answer`, `branches`, `branch`,
//! #1517) left out of every history entry.
//!
//! **No chat's size refuses the export** (sbstndalton/noevia#4507; Node answered 413 past 64 MiB in
//! all). One message is held at a time and everything written goes to a temporary file ([`Spool`]),
//! so memory does not grow with a chat or with their number. What stays bounded:
//!
//! - one message ([`Hole::Large`], the reader's and the Markdown's bounds): it is left out, and its
//!   chat's Markdown and `README.md` say so;
//! - the export ([`MAX_BYTES`], for the server's disk and the browser that has to hold the
//!   download): a chat that no longer fits is left out as a whole, and `README.md` and a short file
//!   in its place say so. The chats after it still go in when they fit;
//! - `conversations.json` ([`PART_BYTES`] and [`PART_CHATS`], what an import takes): past either the next chats go to
//!   `conversations-2.json`, …, each a whole file of the same format, imported on its own;
//! - the server's drive ([`crate::disk`]): an export that would use up its reserve is stopped;
//! - the number of chats: more than a ZIP of this form holds is still refused, as in Node.
//!
//! Narrower admission, as refusals ([`Error::Unsupported`]), never as different bytes: a list
//! (free chats, projects, a project's chats) that is truthy but not an array; and a `now` outside
//! years 0..=9999.
use crate::disk::{Disk, Spool};
use crate::markdown;
use js_json::JValue;
use std::collections::{HashMap, HashSet};
use std::io::{Read, Seek, SeekFrom, Write};
use std::sync::Arc;
use unicode_normalization::UnicodeNormalization;

pub const FORMAT: &str = "noevia-conversations-v1";
const VARIANT_FIELDS: [&str; 4] = ["answers", "answer", "branches", "branch"];
/// The page's own mark of a message, by which it knows two copies of a chat (web transcript-merge.ts). An imported chat is a new one.
const MARK: &str = "mid";

/// Everything in one export together (see the module).
pub const MAX_BYTES: u64 = 1024 * 1024 * 1024;
/// One `conversations.json`: what an import accepts (server-projects `import::MAX_BYTES`, the same in older versions).
pub const PART_BYTES: u64 = server_projects::import::MAX_BYTES as u64;
/// The chats of one `conversations.json`: as many as an import accepts (sbstndalton/noevia#4776).
pub const PART_CHATS: usize = server_projects::import::MAX_CHATS;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    pub max_bytes: u64,
    pub max_entries: usize,
    pub part_bytes: u64,
    pub part_chats: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Limits {
            max_bytes: MAX_BYTES,
            max_entries: crate::MAX_ENTRIES,
            part_bytes: PART_BYTES,
            part_chats: PART_CHATS,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// More chats than [`Limits::max_entries`] (413); see [`too_large_message`].
    TooLarge,
    /// Node throws a TypeError here (the route answers 500).
    Type,
    /// Outside this port's admission (see the module docs).
    Unsupported,
    Markdown(markdown::Error),
    Zip(crate::Error),
}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Error::Zip(e.into())
    }
}

/// Something of a chat that cannot be in the export, in the place where it would be.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hole {
    /// One message over the bounds on a single message.
    Large,
    /// One stored message that is not readable.
    Damaged,
    /// The archived (oldest) messages.
    Older,
    /// All messages from here to the end.
    Rest,
}

impl Hole {
    fn words(self) -> &'static str {
        match self {
            Hole::Large => "a message is too large for this export and was left out",
            Hole::Damaged => "a stored message is damaged and was left out",
            Hole::Older => "its older messages could not be read and are missing",
            Hole::Rest => "its messages could not be read to the end; the unread ones are missing",
        }
    }
}

/// A chat's messages, oldest first.
pub type Messages<'a> = Box<dyn Iterator<Item = Result<JValue, Hole>> + 'a>;

/// The public 413 message for these limits.
pub fn too_large_message(limits: Limits) -> String {
    format!(
        "You have too many conversations to export in one file (the limit is {} chats). Delete conversations you no longer need and try again.",
        thousands(limits.max_entries)
    )
}

fn thousands(n: usize) -> String {
    let digits = n.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// `String(value)`; a value with no primitive (an own `toString`) is Node's TypeError.
fn js_string(v: &JValue) -> Result<String, Error> {
    js_json::to_js_string(v).map_err(|_| Error::Type)
}

/// `Buffer.from(text, 'utf8')` for a string that may hold [`js_json::wtf16`] lone surrogates:
/// Node encodes a lone surrogate as U+FFFD (EF BF BD). Text without one is returned unchanged.
pub(crate) fn utf8_like_buffer(text: String) -> String {
    if !text.chars().any(|c| js_json::wtf16::lone_unit(c).is_some()) {
        return text;
    }
    text.chars()
        .map(|c| {
            if js_json::wtf16::lone_unit(c).is_some() {
                '\u{FFFD}'
            } else {
                c
            }
        })
        .collect()
}

/// `slug(text, fallback)`.
fn slug(text: &JValue, fallback: &str) -> Result<String, Error> {
    let s = if text.truthy() {
        js_string(text)?
    } else {
        String::new()
    };
    let mut out = String::new();
    let mut gap = false;
    for c in s
        .nfkd()
        .filter(|c| !('\u{300}'..='\u{36f}').contains(c))
        .flat_map(char::to_lowercase)
    {
        if c.is_ascii_lowercase() || c.is_ascii_digit() {
            if gap && !out.is_empty() {
                out.push('-');
            }
            gap = false;
            out.push(c);
        } else {
            gap = true;
        }
    }
    // Leading and trailing runs are trimmed before the 60-unit cut (all ASCII by now).
    out.truncate(60);
    Ok(if out.is_empty() {
        fallback.to_owned()
    } else {
        out
    })
}

/// `idPart(id)`.
fn id_part(id: &JValue) -> Result<String, Error> {
    Ok(js_string(id)?
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
        .collect())
}

/// `list || []`, admitted only as an array.
fn list(v: &JValue) -> Result<&[JValue], Error> {
    match v {
        JValue::Arr(items) => Ok(items),
        v if !v.truthy() => Ok(&[]),
        _ => Err(Error::Unsupported),
    }
}

/// Whether an entry's field is in the export at all.
pub(crate) fn exported_field(key: &str) -> bool {
    key != "reasoning" && key != MARK && !VARIANT_FIELDS.contains(&key)
}

/// `exportedEntry(entry)`.
fn exported_entry(entry: JValue) -> JValue {
    match entry {
        JValue::Obj(mut items) => {
            items.retain(|(k, _)| exported_field(k));
            JValue::Obj(items)
        }
        // `{ ...array }`: its index keys, in order.
        JValue::Arr(items) => JValue::Obj(
            items
                .into_iter()
                .enumerate()
                .map(|(i, v)| (i.to_string(), v))
                .collect(),
        ),
        other => other,
    }
}

fn iso(ms: i64) -> Result<String, Error> {
    let t = chrono::DateTime::<chrono::Utc>::from_timestamp_millis(ms).ok_or(Error::Unsupported)?;
    if !(0..=9999).contains(&chrono::Datelike::year(&t)) {
        return Err(Error::Unsupported);
    }
    Ok(t.format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string())
}

struct Builder {
    limits: Limits,
    /// Bytes of the ZIP's entries and of the records waiting in `json`.
    total: u64,
    zip: crate::ZipWriter,
    /// The records of `conversations.json`, one after another, until all chats are read.
    json: Spool,
    /// Where each record ends in `json`.
    records: Vec<u64>,
    /// What is missing: the chat's title, and why.
    missing: Vec<(String, String)>,
    taken: HashSet<String>,
    /// For a base name, the suffix its collision search resumes from: every lower one is taken,
    /// and taken names stay taken, so the result is Node's `-2`, `-3`, ... search.
    next_suffix: HashMap<String, usize>,
}

/// Why a chat's text stopped being written.
enum Stop {
    Full,
    Failed(Error),
}

impl From<Error> for Stop {
    fn from(e: Error) -> Self {
        Stop::Failed(e)
    }
}

impl From<crate::Error> for Stop {
    fn from(e: crate::Error) -> Self {
        Stop::Failed(e.into())
    }
}

impl From<std::io::Error> for Stop {
    fn from(e: std::io::Error) -> Self {
        Stop::Failed(e.into())
    }
}

impl From<crate::Error> for Error {
    fn from(e: crate::Error) -> Self {
        Error::Zip(e)
    }
}

impl Builder {
    fn unique(&mut self, name: String) -> Result<String, Error> {
        let mut unique = name.clone();
        if self.taken.contains(&unique) {
            let stem = name.strip_suffix(".md");
            let mut n = self.next_suffix.get(&name).copied().unwrap_or(2);
            loop {
                unique = match stem {
                    Some(stem) => format!("{stem}-{n}.md"),
                    // `replace(/\.md$/, …)` leaves a name without `.md` unchanged: Node would
                    // never stop. No export name lacks it; refuse rather than spin.
                    None => return Err(Error::Unsupported),
                };
                n += 1;
                if !self.taken.contains(&unique) {
                    break;
                }
            }
            self.next_suffix.insert(name, n);
        }
        self.taken.insert(unique.clone());
        Ok(unique)
    }

    fn room(&mut self, bytes: usize) -> Result<(), Stop> {
        self.total = self.total.saturating_add(bytes as u64);
        if self.total > self.limits.max_bytes {
            return Err(Stop::Full);
        }
        Ok(())
    }

    fn markdown(&mut self, text: String) -> Result<(), Stop> {
        let text = utf8_like_buffer(text);
        self.room(text.len())?;
        Ok(self.zip.write(text.as_bytes())?)
    }

    fn record(&mut self, text: &str) -> Result<(), Stop> {
        self.room(text.len())?;
        Ok(self.json.write_all(text.as_bytes())?)
    }

    /// One whole small file.
    fn file(&mut self, name: String, text: &str) -> Result<(), Error> {
        self.zip.begin(name)?;
        self.zip.write(text.as_bytes())?;
        Ok(self.zip.end()?)
    }

    /// A chat's Markdown and its record, or a note in their place when there is no more room.
    fn chat(
        &mut self,
        chat: &JValue,
        project: JValue,
        name: String,
        messages: Messages<'_>,
    ) -> Result<(), Error> {
        let name = self.unique(name)?;
        let head = markdown::head(chat).map_err(|e| match e {
            markdown::Error::Type => Error::Type,
            other => Error::Markdown(other),
        })?;
        let title = title_line(&head);
        let (total, start) = (self.total, self.records.last().copied().unwrap_or(0));
        self.zip.begin(name.clone())?;
        let mut holes = Vec::new();
        match self.write_chat(chat, project, head, messages, &mut holes) {
            Ok(()) => {
                self.zip.end()?;
                let end = self.json.stream_position()?;
                self.records.push(end);
                for hole in holes {
                    self.missing.push((title.clone(), hole.words().to_owned()));
                }
                Ok(())
            }
            Err(Stop::Failed(e)) => Err(e),
            Err(Stop::Full) => {
                self.zip.undo()?;
                self.json.cut_to(start)?;
                self.total = total;
                let why = format!(
                    "the whole chat is missing, because there was no more room (an export holds {} MB)",
                    self.limits.max_bytes / (1024 * 1024)
                );
                let text = format!(
                    "# {title}\n\n_(This chat is not in this export: there was no more room. Open the chat and download it on its own.)_\n"
                );
                self.missing.push((title, why));
                self.file(name, &text)
            }
        }
    }

    fn write_chat(
        &mut self,
        chat: &JValue,
        project: JValue,
        head: String,
        messages: Messages<'_>,
        holes: &mut Vec<Hole>,
    ) -> Result<(), Stop> {
        self.markdown(head)?;
        let (title, updated) = (chat.get("title"), chat.get("updatedAt"));
        let record = JValue::obj([
            ("id", chat.get("id").clone()),
            (
                "title",
                if title.truthy() {
                    title.clone()
                } else {
                    JValue::Str(String::new())
                },
            ),
            (
                "updatedAt",
                if updated.truthy() {
                    updated.clone()
                } else {
                    JValue::Null
                },
            ),
            ("project", project),
            ("history", JValue::Arr(Vec::new())),
        ]);
        // Lossless: a lone surrogate (a title or message cut mid-emoji) is written as
        // JSON.stringify writes it, `\udxxx`; anything else is the same bytes as before.
        let frame = js_json::wtf16::stringify_pretty(&record)
            .ok_or(Error::Type)?
            .replace('\n', "\n    ");
        // The empty history is the record's last value: the messages go between its brackets.
        let frame = frame.strip_suffix("[]\n    }").ok_or(Error::Unsupported)?;
        self.record(frame)?;
        let mut first = true;
        for item in messages {
            // Both texts exist before either is written, so a message is in both files or in neither.
            let made = item.map(exported_entry).and_then(|message| {
                let md = markdown::message(&message).map_err(|e| match e {
                    markdown::Error::Limit | markdown::Error::Allocation => Hole::Large,
                    _ => Hole::Damaged,
                })?;
                let json = js_json::wtf16::stringify_pretty(&message).ok_or(Hole::Damaged)?;
                Ok((md, json))
            });
            match made {
                Ok((md, json)) => {
                    self.markdown(md)?;
                    self.record(if first { "[\n        " } else { ",\n        " })?;
                    self.record(&json.replace('\n', "\n        "))?;
                    first = false;
                }
                Err(hole) => {
                    self.markdown(format!("\n_(Not in this export: {}.)_\n", hole.words()))?;
                    if !holes.contains(&hole) {
                        holes.push(hole);
                    }
                }
            }
        }
        self.record(if first {
            "[]\n    }"
        } else {
            "\n      ]\n    }"
        })
    }

    /// The records of each `conversations.json`, as ranges of `records`.
    fn parts(&self, around: u64) -> Vec<std::ops::Range<usize>> {
        let mut parts = Vec::new();
        let (mut from, mut start, mut before) = (0usize, 0u64, 0u64);
        for (i, end) in self.records.iter().enumerate() {
            let between = 6 * (i - from) as u64;
            let full = i - from >= self.limits.part_chats
                || end - start + between + around > self.limits.part_bytes;
            if i > from && full {
                parts.push(from..i);
                (from, start) = (i, before);
            }
            before = *end;
        }
        parts.push(from..self.records.len());
        parts
    }

    /// The bytes of a part's records.
    fn bytes(&self, part: &std::ops::Range<usize>) -> u64 {
        let end = |n: usize| {
            n.checked_sub(1)
                .and_then(|i| self.records.get(i))
                .copied()
                .unwrap_or(0)
        };
        end(part.end) - end(part.start)
    }
}

/// The title as [`markdown::head`] wrote it, on one line.
fn title_line(head: &str) -> String {
    let text = head.strip_prefix("# ").unwrap_or(head);
    let text = text.split("\n\n_Last updated ").next().unwrap_or(text);
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn part_name(i: usize) -> String {
    match i {
        0 => "conversations.json".to_owned(),
        i => format!("conversations-{}.json", i + 1),
    }
}

/// Node's `buildExport({ freeChats, projects, readHistory, now, maxBytes, maxEntries })` (see the module for what
/// differs): the ZIP at its start, and its length. `disk` is where the temporary files go once they are over a few MiB; when its reserve is
/// reached the error is an [`std::io::ErrorKind::StorageFull`].
pub fn build_export<'a>(
    free_chats: &JValue,
    projects: &JValue,
    mut read_history: impl FnMut(&JValue) -> Messages<'a>,
    now_ms: i64,
    limits: Limits,
    disk: &Arc<Disk>,
) -> Result<(Spool, u64), Error> {
    let free = list(free_chats)?;
    let projects = list(projects)?;
    // projects.reduce((n, p) => n + (p.chats || []).length, 0): a nullish project is a TypeError.
    let mut project_chats = 0usize;
    for project in projects {
        if project.is_nullish() {
            return Err(Error::Type);
        }
        project_chats = project_chats.saturating_add(list(project.get("chats"))?.len());
    }
    // Two more entries (README.md, conversations.json), checked before any history is read.
    if free.len().saturating_add(project_chats).saturating_add(2) > limits.max_entries {
        return Err(Error::TooLarge);
    }
    let at = iso(now_ms)?;
    let mut b = Builder {
        limits,
        total: 0,
        zip: crate::ZipWriter::new(Spool::new(disk), now_ms)?,
        json: Spool::new(disk),
        records: Vec::new(),
        missing: Vec::new(),
        taken: HashSet::new(),
        next_suffix: HashMap::new(),
    };
    for chat in free {
        if chat.is_nullish() {
            return Err(Error::Type);
        }
        let name = format!(
            "chats/{}-{}.md",
            slug(chat.get("title"), "untitled-chat")?,
            id_part(chat.get("id"))?
        );
        b.chat(chat, JValue::Null, name, read_history(chat.get("id")))?;
    }
    for project in projects {
        let fallback = id_part(project.get("id"))?;
        let folder = format!(
            "projects/{}",
            slug(
                project.get("name"),
                if fallback.is_empty() {
                    "project"
                } else {
                    &fallback
                }
            )?
        );
        for chat in list(project.get("chats"))? {
            if chat.is_nullish() {
                return Err(Error::Type);
            }
            let name = format!(
                "{folder}/{}-{}.md",
                slug(chat.get("title"), "untitled-chat")?,
                id_part(chat.get("id"))?
            );
            let tag = JValue::obj([
                ("id", project.get("id").clone()),
                ("name", project.get("name").clone()),
            ]);
            b.chat(chat, tag, name, read_history(chat.get("id")))?;
        }
    }
    let count = b.records.len();
    let head = format!(
        "{{\n  \"format\": \"{FORMAT}\",\n  \"exportedAt\": \"{at}\",\n  \"chats\": {}",
        if count > 0 { "[\n    " } else { "[]" }
    );
    let tail = if count > 0 { "\n  ]\n}" } else { "\n}" };
    let parts = b.parts((head.len() + tail.len()) as u64);
    let large = parts
        .iter()
        .position(|p| b.bytes(p) > limits.part_bytes)
        .map(part_name);
    let readme = readme(&at, count, parts.len(), large, &b.missing);
    b.file("README.md".into(), &readme)?;
    b.json.seek(SeekFrom::Start(0))?;
    let mut done = 0u64;
    for (i, part) in parts.into_iter().enumerate() {
        // The records are copied in between the wrapper's pieces, a block at a time.
        b.zip.begin(part_name(i))?;
        b.zip.write(head.as_bytes())?;
        for (n, end) in b.records.get(part).unwrap_or(&[]).iter().enumerate() {
            if n > 0 {
                b.zip.write(b",\n    ")?;
            }
            copy(&mut b.json, end - done, &mut b.zip)?;
            done = *end;
        }
        b.zip.write(tail.as_bytes())?;
        b.zip.end()?;
    }
    Ok(b.zip.finish()?)
}

fn copy(from: &mut Spool, mut left: u64, to: &mut crate::ZipWriter) -> Result<(), Error> {
    let mut block = vec![0u8; 64 * 1024];
    while left > 0 {
        let want = usize::try_from(left).map_or(block.len(), |n| n.min(block.len()));
        let got = from.read(block.get_mut(..want).unwrap_or_default())?;
        if got == 0 {
            return Err(std::io::Error::from(std::io::ErrorKind::UnexpectedEof).into());
        }
        to.write(block.get(..got).unwrap_or_default())?;
        left = left.saturating_sub(got as u64);
    }
    Ok(())
}

/// Node's README.md, word for word unless there is more than one part or something is missing.
fn readme(
    at: &str,
    count: usize,
    parts: usize,
    large: Option<String>,
    missing: &[(String, String)],
) -> String {
    let mut json = if parts > 1 {
        format!(
            "- `conversations.json` to `{}`: everything above in {parts} files (format {FORMAT}), because an import takes one file of up to {} MB and {} chats. Import this ZIP, or each of them.",
            part_name(parts - 1),
            PART_BYTES / (1024 * 1024),
            thousands(PART_CHATS)
        )
    } else {
        format!("- `conversations.json`: everything above in one file (format {FORMAT}).")
    };
    if let Some(name) = large {
        json.push_str(&format!(
            " `{name}` holds one chat that is larger than an import takes: it can be read, but not imported."
        ));
    }
    let mut out = format!(
        "# noevia conversations\n\nExported {at}. {count} chat{}.\n\n- `chats/`: chats outside projects, one Markdown file each.\n- `projects/`: chats grouped by project.\n{json}\n\nThinking text is not included.\n",
        if count == 1 { "" } else { "s" }
    );
    if !missing.is_empty() {
        out.push_str("\n## Not in this export\n\n");
        for (title, why) in missing {
            out.push_str(&format!("- {title}: {why}.\n"));
        }
    }
    utf8_like_buffer(out)
}
