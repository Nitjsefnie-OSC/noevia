//! A chat's transcript, `history-<id>.json`, written by Rust alone (sbstndalton/noevia#1071 slice 4).
//! Node had several writers of the same file, none locked: the history save route (a
//! compare-and-swap that read, compared and wrote without holding anything), the chat turn's
//! interrupted-reply path (a read-modify-write through one fixed `<file>.tmp`) and the conversation
//! import (hard links). Every one of them now goes through these operations, over the internal
//! project store (bins/noevia-server src/project_store.rs) or, for the history save, the front's
//! own route; nothing else writes the file.
//!
//! - One lock per user, `chat-transcripts.lock` in the user's directory ([`crate::lock`], flock),
//!   held for each read-compare-write, so two saves never interleave and a revision compared is
//!   the revision replaced.
//! - Every write goes to a temp file unique to that write, is fsynced and renamed over the
//!   transcript: a reader sees the old or the new file, never a part.
//! - The tombstone list (`deleted-chats.json`) is read under the lock: a deleted chat is never
//!   written back, however late its writer comes.
//! - The user's directory is never created ([`StoreError::Gone`]: the account was removed).
//! - What is written is bounded as the client cannot be trusted to ([`crate::history_sanitize`],
//!   the last [`HISTORY_CAP`] entries, then [`crate::history_bounds`]: 16 KiB per unknown field, 16 per
//!   entry, 1 MiB per chat, then [`crate::history_known`]: a cap per known field, 30 MiB per chat), as `JSON.stringify({ history }, null, 2)`. A read is
//!   never bounded.
//! - A chat over its 30 MiB or over [`HISTORY_CAP`] entries is **archived, never deleted**: the oldest
//!   entries the two caps name are appended to `history-<id>.archive.jsonl`
//!   ([`crate::history::archive_file`], one compact JSON entry a line, oldest first), fsynced, in the
//!   same hold of the lock and before the shorter transcript is written. If the archive cannot be
//!   written, nothing is dropped: a save ([`write`]) is refused with [`TranscriptError::TooLong`] and
//!   the stored file is left as it is; a reply the server appends ([`append_if_last`]) is stored
//!   without either cap, so it is never lost. A save whose newest entry alone is over the 30 MiB is
//!   refused the same way. If the transcript cannot be written after the archive was, the archive is
//!   put back as it was, or the next save would archive the same entries again (sbstndalton/noevia#4507).
//!   A process that dies between the two writes leaves those entries in both files: twice, never lost.
//! - The revision is the one the history GET answers ([`crate::history::revision_of`]): sha256 hex
//!   of `JSON.stringify(history)`, `history` read as `.history || []`.
//!
//! - Every successful mutation appends one entry to the user's change journal
//!   ([`crate::journal`], `chat-changes.jsonl`) in the same hold of the lock, so Node learns of
//!   transcripts it did not write (sbstndalton/noevia#2153). The transcript is already saved when
//!   the entry is written: a failed append is logged, never the request's failure.
//!
//! The chat id is reduced to `[A-Za-z0-9_-]` as Node's `safeChatId` does; one that reduces to
//! nothing is refused ([`TranscriptError::InvalidChat`]).

use crate::assistant_record;
use crate::chats::TOMBSTONES_FILE;
use crate::history::{archive_file, history_file, revision_of, safe_chat_id};
use crate::history_bounds;
use crate::history_known::ChatCap;
use crate::history_sanitize::{sanitize_history, Thrown};
use crate::journal;
pub use crate::journal::Origin;
use crate::lock;
use crate::partial::{self, State};
use crate::store::{self, StoreError};
use js_json::wtf16;
use js_json::JValue;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

/// core index.cjs `STORED_HISTORY_CAP`: the newest entries kept in the transcript; older ones move to the archive.
pub const HISTORY_CAP: usize = 5000;
/// The per-user lock's data name (the lock file is this plus [`lock::SUFFIX`]).
pub const LOCK_NAME: &str = "chat-transcripts";

#[derive(Debug)]
pub enum TranscriptError {
    /// The chat id reduces to nothing.
    InvalidChat,
    /// Node's sanitiser would have thrown on this history (the route's invalid JSON).
    Unsanitisable,
    /// The chat is over its cap and its oldest entries could not be archived, or its newest entry
    /// alone is over the cap ([`TOO_LONG`]). Nothing was written.
    TooLong,
    Store(StoreError),
}

/// What a client is told when its save is refused as [`TranscriptError::TooLong`] (413).
pub const TOO_LONG: &str = "this chat is too long, start a new chat";

impl From<StoreError> for TranscriptError {
    fn from(e: StoreError) -> Self {
        TranscriptError::Store(e)
    }
}

impl From<Thrown> for TranscriptError {
    fn from(_: Thrown) -> Self {
        TranscriptError::Unsanitisable
    }
}

/// The transcript as it is now.
#[derive(Debug, Clone, PartialEq)]
pub struct Current {
    /// `.history || []` of the file.
    pub history: JValue,
    pub revision: String,
    /// Whether the file exists at all (whatever it holds).
    pub exists: bool,
}

/// What a write must find.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Base {
    /// Anything (a save without a base revision, accepted as Node always did).
    Any,
    /// The transcript at this revision.
    Revision(String),
    /// No file at all (the conversation import never overwrites a transcript).
    Absent,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Saved {
    Saved {
        revision: String,
    },
    /// The base did not hold: the transcript as it is, and the revision this write would have
    /// given (equal to `current.revision` when the same transcript is already there).
    Conflict {
        current: Current,
        proposed: String,
    },
    /// The chat is tombstoned: nothing written.
    Deleted,
}

/// chat-interrupted-turn.cjs `saveInterruptedTurn`'s outcomes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Appended {
    Saved {
        revision: String,
    },
    /// Someone saved past this turn, or the user message never reached storage.
    NotLast,
    /// No transcript, or one that is not a list.
    NoUserMessage,
    Deleted,
}

impl Appended {
    pub fn outcome(&self) -> &'static str {
        match self {
            Appended::Saved { .. } => "saved",
            Appended::NotLast => "not-last",
            Appended::NoUserMessage => "no-user-message",
            Appended::Deleted => "deleted",
        }
    }
}

pub(crate) fn existing_dir(dir: &Path) -> Result<(), StoreError> {
    match std::fs::symlink_metadata(dir) {
        Ok(m) if m.is_dir() => Ok(()),
        Ok(_) => Err(StoreError::Corrupt),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Err(StoreError::Gone),
        Err(e) => Err(StoreError::Io(e)),
    }
}

/// The user's directory (which must exist) and the chat's reduced id.
fn locate(data_dir: &Path, user: &str, chat: &str) -> Result<(PathBuf, String), TranscriptError> {
    let safe = safe_chat_id(chat);
    if safe.is_empty() {
        return Err(TranscriptError::InvalidChat);
    }
    let dir = store::user_dir(data_dir, user)?;
    existing_dir(&dir)?;
    Ok((dir, safe))
}

pub(crate) fn lock_user(dir: &Path) -> Result<lock::FileLock, StoreError> {
    lock::acquire(&dir.join(LOCK_NAME)).map_err(|e| match StoreError::from(e) {
        StoreError::Io(io) if io.kind() == std::io::ErrorKind::NotFound => StoreError::Gone,
        other => other,
    })
}

// How many times this thread read the tombstone list through `tombstoned` (tests only).
#[cfg(test)]
thread_local! {
    pub(crate) static TOMBSTONE_READS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Whether `deleted-chats.json` lists `safe`.
pub fn tombstoned(dir: &Path, safe: &str) -> Result<bool, StoreError> {
    #[cfg(test)]
    TOMBSTONE_READS.with(|n| n.set(n.get() + 1));
    Ok(match store::read_json(&dir.join(TOMBSTONES_FILE))? {
        Some(JValue::Arr(ids)) => ids.iter().any(|t| t.as_str() == Some(safe)),
        _ => false,
    })
}

/// What became of a write that must not bring a deleted chat back ([`unless_deleted`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Guarded<R> {
    Written(R),
    /// The chat is deleted: nothing was written.
    Deleted,
    /// The lock stayed taken (or the account's folder or list cannot be read), so nobody knows: nothing was written.
    Unknown,
}

/// Runs `write` for a file of the chat `safe`, unless the chat is deleted (noevia#2977). The check and the write share
/// the lock every delete holds, so a delete comes before both (nothing is written) or after both (it removes the file).
/// Without the lock nothing is ever written; it is waited for at most `wait_ms`. `write` must not take it itself.
pub fn unless_deleted<R>(
    dir: &Path,
    safe: &str,
    wait_ms: i64,
    write: impl FnOnce() -> R,
) -> Guarded<R> {
    let Ok(_held) = lock::acquire_within(&dir.join(LOCK_NAME), wait_ms) else {
        return Guarded::Unknown;
    };
    match tombstoned(dir, safe) {
        Ok(false) => Guarded::Written(write()),
        Ok(true) => Guarded::Deleted,
        Err(_) => Guarded::Unknown,
    }
}

/// Whether the chat `safe` is deleted for good: read under the lock, since a delete whose list could not be saved takes
/// its tombstone back before it lets go. False while the lock is taken for longer than `wait_ms`.
pub fn deleted(dir: &Path, safe: &str, wait_ms: i64) -> bool {
    unless_deleted(dir, safe, wait_ms, || ()) == Guarded::Deleted
}

/// Whether `chat` is deleted for good for `user`, checked under `chat-transcripts.lock` (waiting
/// at most `wait_ms`, noevia#2977). Returns `Err(TranscriptError::Store(StoreError::Busy))` if the
/// lock stays taken past `wait_ms`, never `Ok(true)`.
pub fn check_deleted(
    data_dir: &Path,
    user: &str,
    chat: &str,
    wait_ms: i64,
) -> Result<bool, TranscriptError> {
    let (dir, safe) = locate(data_dir, user, chat)?;
    let _held =
        lock::acquire_within(&dir.join(LOCK_NAME), wait_ms).map_err(
            |e| match StoreError::from(e) {
                StoreError::Io(io) if io.kind() == std::io::ErrorKind::NotFound => StoreError::Gone,
                other => other,
            },
        )?;
    Ok(tombstoned(&dir, &safe)?)
}

/// The parsed file (`None`: missing, unreadable or not JSON, Node's catch).
fn read_file(file: &Path) -> Result<(Option<JValue>, bool), StoreError> {
    let exists = file.exists();
    Ok((store::read_json(file)?, exists))
}

/// projects.cjs `readHistory`'s value of a parsed file.
fn history_of(parsed: Option<&JValue>) -> JValue {
    let stored = match parsed {
        Some(v @ JValue::Obj(_)) => v.get("history").clone(),
        _ => JValue::Undefined,
    };
    if stored.truthy() {
        stored
    } else {
        JValue::Arr(Vec::new())
    }
}

fn current(file: &Path) -> Result<Current, StoreError> {
    let (parsed, exists) = read_file(file)?;
    let history = history_of(parsed.as_ref());
    let revision = revision_of(&history).ok_or(StoreError::Corrupt)?;
    Ok(Current {
        history,
        revision,
        exists,
    })
}

// Whether this thread's `write_atomic` fails before its rename, as on a full disk (tests only).
#[cfg(test)]
thread_local! {
    static FAIL_WRITES: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// `file`'s contents replaced by `text`: a temp file unique to this write (pid, a process-wide
/// sequence and random bits), fsynced, renamed over it. The temp file is removed on failure.
pub(crate) fn write_atomic(file: &Path, text: &str) -> Result<(), StoreError> {
    use rand_core::RngCore;
    let mut name = file.as_os_str().to_owned();
    name.push(format!(
        ".{}.{}.{:016x}.tmp",
        std::process::id(),
        TEMP_SEQ.fetch_add(1, Ordering::Relaxed),
        rand_core::OsRng.next_u64()
    ));
    let tmp = PathBuf::from(name);
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let result = (|| -> std::io::Result<()> {
        let mut f = options.open(&tmp)?;
        f.write_all(text.as_bytes())?;
        f.sync_all()?;
        #[cfg(test)]
        if FAIL_WRITES.with(std::cell::Cell::get) {
            return Err(std::io::Error::other("no space (test)"));
        }
        std::fs::rename(&tmp, file)
    })();
    if let Err(e) = result {
        let _ = std::fs::remove_file(&tmp);
        return Err(if e.kind() == std::io::ErrorKind::NotFound {
            StoreError::Gone
        } else {
            StoreError::Io(e)
        });
    }
    sync_parent(file);
    Ok(())
}

/// Best effort: the rename is made durable by fsyncing the folder that holds `file`. Some
/// filesystems refuse a directory fsync (EINVAL, ENOTSUP, EBADF on some network mounts); the
/// write has already landed, so a failure is logged and never fails the save.
fn sync_parent(file: &Path) {
    let Some(parent) = file.parent() else { return };
    let result = std::fs::File::open(parent).and_then(|d| d.sync_all());
    if let Err(e) = result {
        #[allow(clippy::print_stderr)]
        {
            eprintln!(
                "[transcript] could not fsync {} after a save (the save itself landed): {e}",
                parent.display()
            );
        }
    }
}

/// How old one of this module's own temp files must be before a write sweeps it.
const STALE_TEMP: std::time::Duration = std::time::Duration::from_secs(60 * 60);

/// Whether `name` is exactly a temp name [`write_atomic`] makes for `base`
/// (`<base>.<pid>.<seq>.<16 hex>.tmp`).
fn is_own_temp(name: &str, base: &str) -> bool {
    let Some(rest) = name.strip_prefix(base).and_then(|r| r.strip_prefix('.')) else {
        return false;
    };
    let Some(rest) = rest.strip_suffix(".tmp") else {
        return false;
    };
    let parts: Vec<&str> = rest.split('.').collect();
    let digits = |p: &str| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit());
    matches!(parts.as_slice(), [pid, seq, rand]
        if digits(pid) && digits(seq) && rand.len() == 16 && rand.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')))
}

/// Removes temp files a crashed write of `file` left behind: only names [`write_atomic`] makes
/// for this very file, only regular files (a symlink is never followed or removed), only ones
/// older than [`STALE_TEMP`]. Called under the user's transcript lock, which every transcript
/// write holds, so none of them belongs to a running write. The journal's rotation temp files
/// are named after the journal, never after a transcript, so they never match. Best effort: a
/// failure never fails the save.
fn sweep_stale_temps(file: &Path) {
    let (Some(dir), Some(base)) = (file.parent(), file.file_name().and_then(|n| n.to_str())) else {
        return;
    };
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        if !is_own_temp(name, base) {
            continue;
        }
        // DirEntry::metadata does not follow symlinks.
        let Ok(meta) = entry.metadata() else { continue };
        if !meta.file_type().is_file() {
            continue;
        }
        let old = meta
            .modified()
            .ok()
            .and_then(|m| m.elapsed().ok())
            .is_some_and(|age| age > STALE_TEMP);
        if old {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

/// What a save of `history` stores when nothing is stored yet: the entries the transcript keeps, sanitised and
/// bounded ([`history_bounds`]), and the older ones that go to the archive. (A chat that a save would refuse
/// keeps its newest entry in the first.)
fn split(history: &[JValue]) -> Result<(Vec<JValue>, Vec<JValue>), Thrown> {
    let mut next = sanitize_history(history)?;
    let archived = cut(&mut next, None).archived;
    Ok((next, archived))
}

/// What the entry cap and the chat cap took out of a save ([`cut`]).
struct Cut {
    /// The oldest entries, in order: they belong in the archive.
    archived: Vec<JValue>,
    /// What bounding the entries that stay did.
    report: history_bounds::Report,
    /// What bounding the entries over [`HISTORY_CAP`] did.
    older: history_bounds::Report,
}

impl Cut {
    fn log(&self, chat: &str) {
        log_bounds(&self.report, chat);
        log_bounds(&self.older, "these entries are over the entry cap");
    }
}

/// Bounds a sanitised `next` and leaves in it what the transcript may hold: at most [`HISTORY_CAP`] entries, within the
/// chat cap. The entries over the first cap are bounded on their own, so they never use up what the newest may keep.
fn cut(next: &mut Vec<JValue>, existing: Option<&[JValue]>) -> Cut {
    let over = next.len().saturating_sub(HISTORY_CAP);
    let mut archived: Vec<JValue> = next.drain(..over).collect();
    let mut older = bound_against(&mut archived, existing);
    // The archive has no size cap.
    older.known.chat = ChatCap::Fits;
    let report = bound_against(next, existing);
    if let ChatCap::Archive { entries, .. } = report.known.chat {
        // Never the newest entry.
        archived.extend(next.drain(..entries.min(next.len().saturating_sub(1))));
    }
    Cut {
        archived,
        report,
        older,
    }
}

/// [`history_bounds::bound`] over a sanitised `next` (the chat cap only planned, in the report), for a
/// transcript that holds `existing` now: a field over a bound that the transcript already holds,
/// byte for byte, stays ([`history_bounds`], "grandfathered"), so a chat saved before the bounds
/// existed never loses what it has stored.
fn bound_against(next: &mut [JValue], existing: Option<&[JValue]>) -> history_bounds::Report {
    history_bounds::bound(next, existing)
}

/// Logs that a save was refused because its oldest `count` entries could not be archived.
fn log_refused(count: usize, e: &std::io::Error) {
    #[allow(clippy::print_stderr)]
    {
        eprintln!(
            "[transcript] refused a save: its {count} oldest entries could not be archived ({}); nothing written",
            e.kind()
        );
    }
}

/// Logs what bounding a write did, counts only: `chat` is what happened about the chat cap.
fn log_bounds(report: &history_bounds::Report, chat: &str) {
    if report.changed() {
        #[allow(clippy::print_stderr)]
        {
            eprintln!(
                "[transcript] bounded a save: dropped {} unknown fields ({} bytes), kept {} stored ones over a bound, {} cards stored as text, {} cards dropped, {} answers dropped; known fields: {} cut, {} dropped, {} stored ones over a cap kept; chat cap: {chat}",
                report.dropped_fields,
                report.dropped_bytes,
                report.grandfathered,
                report.cards_rewritten,
                report.cards_dropped,
                report.answers_dropped,
                report.known.cut,
                report.known.dropped,
                report.known.grandfathered,
            );
        }
    }
}

/// `entries` as the archive holds them: one compact JSON entry a line.
fn archive_lines(entries: &[JValue]) -> std::io::Result<String> {
    let mut text = String::new();
    for entry in entries {
        text.push_str(
            &wtf16::stringify(entry)
                .ok_or_else(|| std::io::Error::other("an entry cannot be serialised"))?,
        );
        text.push('\n');
    }
    Ok(text)
}

/// The archive's length before an [`archive`], to undo it.
struct Added {
    file: PathBuf,
    /// `None`: there was no archive.
    before: Option<u64>,
}

impl Added {
    fn undo(&self) -> std::io::Result<()> {
        match self.before {
            Some(len) => {
                let f = open_archive(&self.file)?;
                f.set_len(len)?;
                f.sync_all()
            }
            None => {
                std::fs::remove_file(&self.file)?;
                sync_parent(&self.file);
                Ok(())
            }
        }
    }

    /// [`undo`](Self::undo) after the transcript's own write failed. If that fails too, the entries are in both files.
    fn take_back(&self) {
        if let Err(e) = self.undo() {
            #[allow(clippy::print_stderr)]
            {
                eprintln!(
                    "[transcript] a failed save's archived entries could not be taken back ({}); they are stored twice",
                    e.kind()
                );
            }
        }
    }
}

/// The archive open to read and append, made if it is not there. Never follows a symlink.
fn open_archive(file: &Path) -> std::io::Result<std::fs::File> {
    let mut options = std::fs::OpenOptions::new();
    options.read(true).append(true).create(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600).custom_flags(libc::O_NOFOLLOW);
    }
    let f = options.open(file)?;
    if !f.metadata()?.is_file() {
        return Err(std::io::Error::other("the archive is not a regular file"));
    }
    Ok(f)
}

/// Appends `entries` to the chat's archive `file` ([`archive_file`]): one compact JSON entry a line,
/// in order, in one write, fsynced. A write that fails part way is cut back to the archive's old
/// length, so the archive only ever holds whole lines. Never follows a symlink. The caller holds
/// the user's transcript lock.
fn archive(file: &Path, entries: &[JValue]) -> std::io::Result<Added> {
    use std::io::{Read, Seek, SeekFrom};
    let mut text = archive_lines(entries)?;
    let created = std::fs::symlink_metadata(file).is_err();
    let mut f = open_archive(file)?;
    let before = f.metadata()?.len();
    // A line cut short by a power failure must not swallow the first entry written after it.
    if before > 0 {
        let mut last = [0u8];
        f.seek(SeekFrom::End(-1))?;
        f.read_exact(&mut last)?;
        if last != *b"\n" {
            text.insert(0, '\n');
        }
    }
    let added = Added {
        file: file.to_owned(),
        before: (!created).then_some(before),
    };
    if let Err(e) = f.write_all(text.as_bytes()).and_then(|()| f.sync_all()) {
        let _ = added.undo();
        return Err(e);
    }
    if created {
        sync_parent(file);
    }
    Ok(added)
}

/// Where `entries` start in the archive when they are exactly its last lines. `None`: they are not, there are none, or
/// there is no archive to read.
fn archived_last(file: &Path, entries: &[JValue]) -> Option<u64> {
    if entries.is_empty() {
        return None;
    }
    let text = archive_lines(entries).ok()?;
    let held = read_archive(file).ok()??;
    let at = held.len().checked_sub(text.len())?;
    let whole_line = at == 0 || held.get(at - 1) == Some(&b'\n');
    (whole_line && held.ends_with(text.as_bytes()))
        .then(|| u64::try_from(at).ok())
        .flatten()
}

/// The archive's bytes, `None` when there is none. A symlink or anything but a regular file is an error.
pub(crate) fn read_archive(file: &Path) -> std::io::Result<Option<Vec<u8>>> {
    use std::os::unix::fs::OpenOptionsExt;
    let mut f = match std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(file)
    {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    if !f.metadata()?.is_file() {
        return Err(std::io::Error::other("the archive is not a regular file"));
    }
    let mut bytes = Vec::new();
    std::io::Read::read_to_end(&mut f, &mut bytes)?;
    Ok(Some(bytes))
}

/// The entries in an archive's `text`, oldest first. A line that is not JSON (cut short by a power failure: its entry
/// is still in the transcript) is left out and logged; one this port cannot hold is [`StoreError::Unsupported`].
pub fn archived_entries(text: &str) -> Result<Vec<JValue>, StoreError> {
    let mut out = Vec::new();
    let mut broken = 0usize;
    for line in text.lines().filter(|l| !l.trim().is_empty()) {
        match wtf16::parse(line) {
            Ok(entry) => out.push(entry),
            Err(wtf16::Refusal::Invalid) => broken += 1,
            Err(wtf16::Refusal::Unsupported) => return Err(StoreError::Unsupported),
        }
    }
    if broken > 0 {
        #[allow(clippy::print_stderr)]
        {
            eprintln!("[transcript] {broken} lines of a chat's archive are not entries; left out");
        }
    }
    Ok(out)
}

/// Runs `read`, which reads a chat's transcript and archive, so that it sees both from before a save or both from after
/// it: under the transcript lock when the chat has an archive. (Without one, a transcript is a single file, replaced
/// by a rename.) `safe` is the reduced id.
pub fn read_with_archive<T>(
    dir: &Path,
    safe: &str,
    mut read: impl FnMut() -> T,
) -> Result<T, StoreError> {
    let file = archive_file(dir, safe);
    let there = || std::fs::symlink_metadata(&file).is_ok();
    if !there() {
        let got = read();
        if !there() {
            return Ok(got);
        }
    }
    let _held = lock_user(dir)?;
    Ok(read())
}

/// The whole chat for a download (sbstndalton/noevia#4507): its archived entries, then its transcript. Like
/// [`read_listed`] for a caller that knows the chat is not tombstoned.
pub(crate) fn read_whole(
    data_dir: &Path,
    user: &str,
    chat: &str,
) -> Result<JValue, TranscriptError> {
    let (dir, safe) = locate(data_dir, user, chat)?;
    read_with_archive(&dir, &safe, || -> Result<JValue, TranscriptError> {
        let history = current(&history_file(&dir, &safe))?.history;
        let bytes = read_archive(&archive_file(&dir, &safe)).map_err(StoreError::Io)?;
        let (JValue::Arr(newest), Some(bytes)) = (&history, bytes) else {
            return Ok(history);
        };
        let mut all = archived_entries(&String::from_utf8_lossy(&bytes))?;
        all.extend_from_slice(newest);
        Ok(JValue::Arr(all))
    })?
}

/// How many of the first entries of a save are already in the chat's archive (sbstndalton/noevia#4499): a page
/// that still shows messages the chat cap archived sends them again with its next save, and archiving them again
/// would double them. Exact: those entries are the archive's last ones, in order, and the entry after them is the
/// first the transcript holds. Anything else is 0, and nothing is left out. The archive holds entries as they were
/// bounded, which the page never learns, so they are compared in that form too.
fn already_archived(file: &Path, next: &[JValue], stored: &JValue) -> usize {
    let JValue::Arr(stored) = stored else {
        return 0;
    };
    let Some(first) = stored.first().filter(|f| next.first() != Some(*f)) else {
        return 0;
    };
    let Ok(Some(bytes)) = read_archive(file) else {
        return 0;
    };
    // The last lines as bytes: an older one may be cut short inside a character.
    let lines = bytes.strip_suffix(b"\n").unwrap_or(&bytes);
    let mut old: Vec<&[u8]> = lines.rsplit(|b| *b == b'\n').take(next.len()).collect();
    old.reverse();
    let count = |next: &[JValue]| {
        (1..next.len())
            .filter(|k| *k <= old.len() && next.get(*k) == Some(first))
            .find(|k| {
                let tail = old.get(old.len() - k..).unwrap_or(&[]);
                tail.iter().zip(next).all(|(line, entry)| {
                    wtf16::stringify(entry).is_some_and(|text| text.as_bytes() == *line)
                })
            })
    };
    count(next)
        .or_else(|| {
            let mut bounded = next.to_vec();
            bound_against(&mut bounded, Some(stored));
            count(&bounded)
        })
        .unwrap_or(0)
}

/// The transcript file's text for `next`; `archived` are the entries this save moves to the archive.
fn store_text(
    file: &Path,
    chat: &str,
    next: &[JValue],
    archived: &[JValue],
) -> Result<String, StoreError> {
    let mut doc = vec![("history", JValue::Arr(next.to_vec()))];
    // noevia#4088: an assistant's conversation that ever used a personal tool says so, and keeps saying it.
    if assistant_record::is_assistant_chat(chat)
        && (assistant_record::derived(next)
            || assistant_record::derived(archived)
            || store::read_json(file)?
                .is_some_and(|v| v.get(assistant_record::DERIVED) == &JValue::Bool(true)))
    {
        doc.push((assistant_record::DERIVED, JValue::Bool(true)));
    }
    wtf16::stringify_pretty(&JValue::obj(doc)).ok_or(StoreError::Corrupt)
}

/// The journal entry for a mutation just made (the lock still held). Best effort: the transcript
/// is saved whatever happens here.
fn note(dir: &Path, safe: &str, revision: Option<&str>, op: journal::Op, origin: Origin) {
    if let Err(e) = journal::record(dir, safe, revision, op, origin, journal::LIMITS) {
        eprintln!(
            "noevia-server: chat change journal append failed ({}): {e:?}",
            op.as_str()
        );
    }
}

/// What tells one state of a chat's stored files from another: change time, size and inode of the transcript and of the
/// archive (`None`: there is none).
pub type Stamp = [Option<(std::time::SystemTime, u64, u64)>; 2];

pub fn stamp(data_dir: &Path, user: &str, chat: &str) -> Result<Stamp, TranscriptError> {
    use std::os::unix::fs::MetadataExt;
    let (dir, safe) = locate(data_dir, user, chat)?;
    let of = |file: PathBuf| match std::fs::symlink_metadata(file) {
        Ok(m) => Ok(Some((m.modified()?, m.len(), m.ino()))),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    };
    let both = || -> std::io::Result<Stamp> {
        Ok([
            of(history_file(&dir, &safe))?,
            of(archive_file(&dir, &safe))?,
        ])
    };
    both().map_err(|e| StoreError::Io(e).into())
}

/// Whether the stored transcript, if there is one, is what a save wrote. [`read`] answers a damaged file with an empty
/// history, as Node does.
pub fn intact(data_dir: &Path, user: &str, chat: &str) -> bool {
    locate(data_dir, user, chat).is_ok_and(|(dir, safe)| {
        let file = history_file(&dir, &safe);
        matches!(store::read_json(&file), Ok(Some(_)))
            || std::fs::symlink_metadata(&file)
                .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
    })
}

/// Whether `test` holds for any entry of the chat's archive, read a line at a time. A line that is not an entry is an error.
pub fn archive_any(
    data_dir: &Path,
    user: &str,
    chat: &str,
    test: impl Fn(&JValue) -> bool,
) -> Result<bool, TranscriptError> {
    use std::io::BufRead;
    use std::os::unix::fs::OpenOptionsExt;
    let (dir, safe) = locate(data_dir, user, chat)?;
    let file = match std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(archive_file(&dir, &safe))
    {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(StoreError::Io(e).into()),
    };
    for line in std::io::BufReader::new(file).lines() {
        let line = line.map_err(StoreError::Io)?;
        if !line.trim().is_empty() && test(&wtf16::parse(&line).map_err(|_| StoreError::Corrupt)?) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// The transcript now (no lock: every write is a rename).
pub fn read(data_dir: &Path, user: &str, chat: &str) -> Result<Current, TranscriptError> {
    let (dir, safe) = locate(data_dir, user, chat)?;
    // A deleted chat has no transcript, whatever a failed removal left on disk (sbstndalton/noevia#2245: after a
    // delete that answered `leftovers`, the chat is tombstoned and in no list, and nothing retries the file).
    if tombstoned(&dir, &safe)? {
        let history = history_of(None);
        let revision = revision_of(&history).ok_or(StoreError::Corrupt)?;
        return Ok(Current {
            history,
            revision,
            exists: false,
        });
    }
    Ok(current(&history_file(&dir, &safe))?)
}

/// [`read`] for a caller that already knows the chat is not tombstoned (chat search holds the tombstone list
/// it read once and skips those chats), so up to 500 reads do not each parse `deleted-chats.json` again
/// (noevia#2252). Every other reader uses [`read`].
pub(crate) fn read_listed(
    data_dir: &Path,
    user: &str,
    chat: &str,
) -> Result<Current, TranscriptError> {
    let (dir, safe) = locate(data_dir, user, chat)?;
    Ok(current(&history_file(&dir, &safe))?)
}

/// chat-partial.cjs `supersedePartial`: a transcript the client saved replaces a saved partial,
/// unless the reply that writes it is still running in this container start (`start_id`), as Node
/// left it while its reply streamed. Best effort, like Node's.
fn supersede_partial(dir: &Path, safe: &str, start_id: &str) {
    let file = partial::file_for(dir, safe);
    if let Ok(Some(saved)) = store::read_json(&file) {
        if partial::state(&saved, start_id) == State::Running {
            return;
        }
    }
    let _ = std::fs::remove_file(&file);
}

/// Saves `history` (bounded, its oldest entries archived, see the module) if the transcript is at `base` and the chat is not
/// deleted. `supersede`: the start id when this is the client's own save, whose saved partial
/// reply it then supersedes ([`supersede_partial`]). Journalled with origin `other`; see
/// [`write_as`].
pub fn write(
    data_dir: &Path,
    user: &str,
    chat: &str,
    history: &[JValue],
    base: &Base,
    supersede: Option<&str>,
) -> Result<Saved, TranscriptError> {
    write_as(
        data_dir,
        user,
        chat,
        history,
        base,
        supersede,
        Origin::Other,
    )
}

/// [`write`], journalled with `origin` (the user's own save is [`Origin::History`], the only
/// write Node builds a chat's brain for).
pub fn write_as(
    data_dir: &Path,
    user: &str,
    chat: &str,
    history: &[JValue],
    base: &Base,
    supersede: Option<&str>,
    origin: Origin,
) -> Result<Saved, TranscriptError> {
    let (dir, _) = locate(data_dir, user, chat)?;
    let _held = lock_user(&dir)?;
    write_as_held(data_dir, user, chat, history, base, supersede, origin)
}

/// Caller holds the transcript lock. Used by the context-bound native executor while
/// it also holds both metadata-list locks, so a move cannot race the final commit.
pub(crate) fn write_as_held(
    data_dir: &Path,
    user: &str,
    chat: &str,
    history: &[JValue],
    base: &Base,
    supersede: Option<&str>,
    origin: Origin,
) -> Result<Saved, TranscriptError> {
    let (dir, safe) = locate(data_dir, user, chat)?;
    let mut next = sanitize_history(history)?;
    assistant_record::keep_references(&dir, &safe, &mut next);
    let file = history_file(&dir, &safe);
    if tombstoned(&dir, &safe)? {
        return Ok(Saved::Deleted);
    }
    let now = current(&file)?;
    let holds = match base {
        Base::Any => true,
        Base::Revision(r) => *r == now.revision,
        Base::Absent => !now.exists,
    };
    next.drain(..already_archived(&archive_file(&dir, &safe), &next, &now.history));
    // The entry cap and the chat cap: the oldest entries they name go to the archive, never away.
    let cut = cut(
        &mut next,
        match &now.history {
            JValue::Arr(items) => Some(items.as_slice()),
            _ => None,
        },
    );
    if holds && cut.report.known.chat == ChatCap::TooLong {
        cut.log("refused, the newest entry alone is over it; nothing written");
        return Err(TranscriptError::TooLong);
    }
    let proposed = revision_of(&JValue::Arr(next.clone())).ok_or(StoreError::Corrupt)?;
    let text = store_text(&file, &safe, &next, &cut.archived)?;
    if !holds {
        return Ok(Saved::Conflict {
            current: now,
            proposed,
        });
    }
    let archive_to = archive_file(&dir, &safe);
    let count = cut.archived.len();
    // A chat without a transcript whose archive ends with these entries: this very save (an import) was cut off
    // between its two writes.
    let there = !now.exists && archived_last(&archive_to, &cut.archived).is_some();
    let added = if count == 0 || there {
        None
    } else {
        match archive(&archive_to, &cut.archived) {
            Ok(added) => Some(added),
            Err(e) => {
                log_refused(count, &e);
                return Err(TranscriptError::TooLong);
            }
        }
    };
    cut.log(&format!("{count} oldest entries archived"));
    sweep_stale_temps(&file);
    if let Err(e) = write_atomic(&file, &text) {
        if let Some(added) = added {
            added.take_back();
        }
        return Err(e.into());
    }
    if next.is_empty() {
        let _ = std::fs::remove_file(crate::context_window::checkpoint_file(&dir, chat));
        if safe != chat && !safe.is_empty() {
            let _ = std::fs::remove_file(crate::context_window::checkpoint_file(&dir, &safe));
        }
    }
    if let Some(start_id) = supersede {
        supersede_partial(&dir, &safe, start_id);
    }
    note(&dir, &safe, Some(&proposed), journal::Op::Write, origin);
    Ok(Saved::Saved { revision: proposed })
}

/// chat-interrupted-turn.cjs `saveInterruptedTurn`: `entry` appended after the user message
/// `message` when that is still the transcript's last entry, in one hold of the lock (Node read,
/// checked and wrote through a fixed `<file>.tmp` with nothing held, so a save landing meanwhile
/// was lost or the two writers' temp files collided).
pub fn append_if_last(
    data_dir: &Path,
    user: &str,
    chat: &str,
    message: &str,
    entry: &JValue,
) -> Result<Appended, TranscriptError> {
    append_if_last_as(data_dir, user, chat, message, entry, Origin::Other)
}

/// [`append_if_last`], journalled with `origin`.
pub fn append_if_last_as(
    data_dir: &Path,
    user: &str,
    chat: &str,
    message: &str,
    entry: &JValue,
    origin: Origin,
) -> Result<Appended, TranscriptError> {
    append_if_last_sent(data_dir, user, chat, message, None, entry, origin)
}

/// [`append_if_last_as`] for a message whose send time is known (`sent`, epoch ms, the request's `clientSentAt`): two devices
/// can send the same text at once, and each reply belongs behind its own message. The entry's `at` is that same time as the
/// page saved it. Only when both sides have one do they have to agree; a page or a message without it is known by its text.
pub fn append_if_last_sent(
    data_dir: &Path,
    user: &str,
    chat: &str,
    message: &str,
    sent: Option<f64>,
    entry: &JValue,
    origin: Origin,
) -> Result<Appended, TranscriptError> {
    let time = |ms: Option<f64>| ms.filter(|t| t.is_finite() && *t > 0.0);
    append_behind(data_dir, user, chat, entry, origin, |last| {
        last.get("role").as_str() == Some("user")
            && last.get("content").as_str() == Some(message)
            && match (time(sent), time(last.get("at").as_num())) {
                (Some(a), Some(b)) => (a - b).abs() < 1.0,
                _ => true,
            }
    })
}

/// Appends the person's answer to the card `ui_id` (a user entry with `uiAnswer`) while the reply that shows the card is
/// still the chat's last entry (noevia#4459: its client left before it saved the answer itself).
pub fn append_card_answer(
    data_dir: &Path,
    user: &str,
    chat: &str,
    ui_id: &str,
    entry: &JValue,
    origin: Origin,
) -> Result<Appended, TranscriptError> {
    append_behind(data_dir, user, chat, entry, origin, |last| {
        last.get("role").as_str() == Some("assistant")
            && last.get("ui").get("uiId").as_str() == Some(ui_id)
    })
}

/// Appends `entry` when `follows` says that it belongs behind the chat's last entry.
fn append_behind(
    data_dir: &Path,
    user: &str,
    chat: &str,
    entry: &JValue,
    origin: Origin,
    follows: impl Fn(&JValue) -> bool,
) -> Result<Appended, TranscriptError> {
    let (dir, safe) = locate(data_dir, user, chat)?;
    let file = history_file(&dir, &safe);
    let _held = lock_user(&dir)?;
    if tombstoned(&dir, &safe)? {
        return Ok(Appended::Deleted);
    }
    // `JSON.parse(file).history`, which must be a list.
    let (parsed, _) = read_file(&file)?;
    let Some(JValue::Arr(history)) = parsed.as_ref().map(|v| v.get("history")) else {
        return Ok(Appended::NoUserMessage);
    };
    let is_turn = history
        .last()
        .is_some_and(|last| last.truthy() && follows(last));
    if !is_turn {
        return Ok(Appended::NotLast);
    }
    let mut all = history.clone();
    all.push(entry.clone());
    let mut next = sanitize_history(&all)?;
    assistant_record::keep_references(&dir, &safe, &mut next);
    // A reply has no one waiting to be told "too long": it is never refused and never lost. The
    // oldest entries the two caps name go to the archive; when the archive cannot be written,
    // the reply is appended without the caps, and when it alone is over the chat cap, without that one.
    let mut cut = cut(&mut next, Some(history.as_slice()));
    let count = cut.archived.len();
    let mut added = None;
    let mut what = match cut.report.known.chat {
        ChatCap::TooLong => {
            "the reply alone is over it; appended without the cap, nothing dropped".to_owned()
        }
        _ => format!("{count} oldest entries archived"),
    };
    // Everything that can fail without touching a file comes before the archive.
    let mut text = store_text(&file, &safe, &next, &cut.archived)?;
    let mut revision = revision_of(&JValue::Arr(next.clone())).ok_or(StoreError::Corrupt)?;
    if count > 0 {
        match archive(&archive_file(&dir, &safe), &cut.archived) {
            Ok(a) => added = Some(a),
            Err(e) => {
                what = format!(
                    "{count} oldest entries could not be archived ({}); the reply is appended without the cap, nothing dropped",
                    e.kind()
                );
                let mut whole = std::mem::take(&mut cut.archived);
                whole.append(&mut next);
                text = store_text(&file, &safe, &whole, &[])?;
                revision = revision_of(&JValue::Arr(whole)).ok_or(StoreError::Corrupt)?;
            }
        }
    }
    cut.log(&what);
    sweep_stale_temps(&file);
    if let Err(e) = write_atomic(&file, &text) {
        if let Some(added) = added {
            added.take_back();
        }
        return Err(e.into());
    }
    note(&dir, &safe, Some(&revision), journal::Op::Append, origin);
    Ok(Appended::Saved { revision })
}

/// Removes the transcript only if it is exactly what a save of `history` would have written
/// (the conversation import taking back a transcript it published, never one saved since). The entries that save moved
/// to the archive go with it; anything else the archive holds stays.
pub fn remove_if(
    data_dir: &Path,
    user: &str,
    chat: &str,
    history: &[JValue],
) -> Result<bool, TranscriptError> {
    remove_if_as(data_dir, user, chat, history, Origin::Other)
}

/// [`remove_if`], journalled with `origin`.
pub fn remove_if_as(
    data_dir: &Path,
    user: &str,
    chat: &str,
    history: &[JValue],
    origin: Origin,
) -> Result<bool, TranscriptError> {
    let (dir, safe) = locate(data_dir, user, chat)?;
    let (kept, archived) = split(history)?;
    let ours = revision_of(&JValue::Arr(kept)).ok_or(StoreError::Corrupt)?;
    let file = history_file(&dir, &safe);
    let _held = lock_user(&dir)?;
    let now = current(&file)?;
    if !now.exists || now.revision != ours {
        return Ok(false);
    }
    // The archive first: if it cannot be changed the transcript is still there, and the next try finds both.
    let archive_from = archive_file(&dir, &safe);
    let taken = archived_last(&archive_from, &archived);
    if let Some(at) = taken {
        Added {
            file: archive_from.clone(),
            before: (at > 0).then_some(at),
        }
        .undo()
        .map_err(StoreError::Io)?;
    }
    match std::fs::remove_file(&file) {
        Ok(()) => {
            note(&dir, &safe, None, journal::Op::Remove, origin);
            Ok(true)
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => {
            if taken.is_some() {
                let _ = archive(&archive_from, &archived);
            }
            Err(StoreError::Io(e).into())
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]
mod tests {
    use super::*;

    const USER: &str = "11111111-2222-4333-8444-555555555555";
    const OTHER: &str = "99999999-2222-4333-8444-555555555555";
    const NOW: &str = "0123456789abcdef0123456789abcdef";
    const BEFORE: &str = "ffffffffffffffffffffffffffffffff";

    fn setup() -> (tempfile::TempDir, PathBuf) {
        let root = tempfile::tempdir().unwrap();
        let dir = store::user_dir(root.path(), USER).unwrap();
        std::fs::create_dir_all(&dir).unwrap();
        (root, dir)
    }

    fn list(text: &str) -> Vec<JValue> {
        match wtf16::parse(text).unwrap() {
            JValue::Arr(items) => items,
            _ => panic!("not a list"),
        }
    }

    fn rev(text: &str) -> String {
        revision_of(&wtf16::parse(text).unwrap()).unwrap()
    }

    fn saved_text(dir: &Path, id: &str) -> String {
        std::fs::read_to_string(history_file(dir, id)).unwrap()
    }

    /// noevia#2977: no write without the lock, however long it is taken, and none for a deleted chat; the same chat id
    /// in another account is another chat.
    #[test]
    fn a_guarded_write_needs_the_lock_and_a_chat_that_is_there() {
        let (root, dir) = setup();
        let other = store::user_dir(root.path(), OTHER).unwrap();
        std::fs::create_dir_all(&other).unwrap();
        let file = dir.join("qa-guarded");
        let put = |wait| unless_deleted(&dir, "qa-c1", wait, || std::fs::write(&file, "x").is_ok());

        let held = lock_user(&dir).unwrap();
        let began = std::time::Instant::now();
        assert_eq!(put(700), Guarded::Unknown);
        assert!(began.elapsed() >= std::time::Duration::from_millis(600));
        assert!(!file.exists(), "written without the lock");
        // A delete at work, or one that takes its tombstone back: nothing is certain while it holds the lock.
        std::fs::write(dir.join(TOMBSTONES_FILE), r#"["qa-c1"]"#).unwrap();
        assert!(!deleted(&dir, "qa-c1", 50));
        drop(held);

        assert!(deleted(&dir, "qa-c1", 50));
        assert_eq!(put(50), Guarded::Deleted);
        assert!(!file.exists(), "written for a deleted chat");
        assert_eq!(
            unless_deleted(&other, "qa-c1", 50, || 7),
            Guarded::Written(7)
        );
        std::fs::remove_file(dir.join(TOMBSTONES_FILE)).unwrap();
        assert_eq!(put(50), Guarded::Written(true));
        assert!(file.exists());
    }

    #[test]
    fn write_atomic_lands_and_syncs_its_folder() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("history-c1.json");
        write_atomic(&file, "{\"history\":[]}").unwrap();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "{\"history\":[]}");
        // A folder that cannot be opened for the fsync never fails a save that landed.
        sync_parent(Path::new("/nonexistent-qa-dir/history-c1.json"));
        sync_parent(Path::new("history-c1.json"));
    }

    fn aged(p: &Path) {
        let old_ts = std::time::SystemTime::now() - std::time::Duration::from_secs(2 * 60 * 60);
        std::fs::File::options()
            .write(true)
            .open(p)
            .unwrap()
            .set_modified(old_ts)
            .unwrap();
    }

    #[test]
    fn only_this_modules_own_temp_names_match() {
        let base = "history-c1.json";
        assert!(is_own_temp(
            "history-c1.json.123.0.00ff00ff00ff00ff.tmp",
            base
        ));
        for other in [
            "history-c1.json",
            "history-c1.json.tmp",
            "history-c1.json.123.tmp",
            "history-c1.json.123.0.00FF00FF00FF00FF.tmp",
            "history-c1.json.123.0.00ff.tmp",
            "history-c1.json.x.0.00ff00ff00ff00ff.tmp",
            "history-c10.json.123.0.00ff00ff00ff00ff.tmp",
            "history-c1.json.123.0.00ff00ff00ff00ff.tmp.keep",
            "notes.json.123.0.00ff00ff00ff00ff.tmp",
            "chat-changes.jsonl.123.0.00ff00ff00ff00ff.tmp",
        ] {
            assert!(!is_own_temp(other, base), "{other}");
        }
    }

    #[test]
    fn every_transcript_write_path_sweeps_only_its_own_stale_temps() {
        for path in 0..3 {
            let (root, dir) = setup();
            let data = root.path().to_path_buf();
            let entry = |t: &str| list(&format!(r#"[{{"role":"user","content":"{t}"}}]"#));
            write(&data, USER, "c1", &entry("qa"), &Base::Any, None).unwrap();
            let make = |name: &str, old: bool| {
                let p = dir.join(name);
                std::fs::write(&p, "x").unwrap();
                if old {
                    aged(&p);
                }
                p
            };
            let stale = make("history-c1.json.9.1.0123456789abcdef.tmp", true);
            let fresh = make("history-c1.json.9.2.0123456789abcdef.tmp", false);
            let other_chat = make("history-c2.json.9.3.0123456789abcdef.tmp", true);
            let unrelated = make("history-c1.json.old.tmp", true);
            let journal_tmp = make("chat-changes.jsonl.9.4.0123456789abcdef.tmp", true);
            match path {
                0 => {
                    write(&data, USER, "c1", &entry("b"), &Base::Any, None).unwrap();
                }
                1 => {
                    write_as(
                        &data,
                        USER,
                        "c1",
                        &entry("b"),
                        &Base::Any,
                        None,
                        Origin::History,
                    )
                    .unwrap();
                }
                _ => {
                    let a = append_if_last_as(
                        &data,
                        USER,
                        "c1",
                        "qa",
                        &wtf16::parse(r#"{"role":"assistant","content":"hi"}"#).unwrap(),
                        Origin::Other,
                    )
                    .unwrap();
                    assert!(matches!(a, Appended::Saved { .. }));
                }
            }
            assert!(
                !stale.exists(),
                "path {path}: a stale temp of this transcript is swept"
            );
            assert!(fresh.exists(), "path {path}: a recent one is left");
            assert!(
                other_chat.exists(),
                "path {path}: another transcript's temp is left"
            );
            assert!(
                unrelated.exists(),
                "path {path}: a name this module never makes is left"
            );
            assert!(
                journal_tmp.exists(),
                "path {path}: the journal's temp is left"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn an_old_symlink_named_like_a_temp_is_never_followed_or_removed() {
        let (root, dir) = setup();
        let data = root.path().to_path_buf();
        let outside = tempfile::tempdir().unwrap();
        let target = outside.path().join("victim.txt");
        std::fs::write(&target, "precious").unwrap();
        let link = dir.join("history-c1.json.9.1.0123456789abcdef.tmp");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        // Age the link itself (touch -h does not follow it) and the target too, so only the
        // file-type check stands between the sweep and the link.
        aged(&target);
        let aged_link = std::process::Command::new("touch")
            .args(["-h", "-d", "2 hours ago"])
            .arg(&link)
            .status()
            .unwrap();
        assert!(aged_link.success());
        let target_modified = std::fs::metadata(&target).unwrap().modified().unwrap();
        assert!(std::fs::symlink_metadata(&link)
            .unwrap()
            .file_type()
            .is_symlink());
        write(
            &data,
            USER,
            "c1",
            &list(r#"[{"role":"user","content":"qa"}]"#),
            &Base::Any,
            None,
        )
        .unwrap();
        assert!(
            std::fs::symlink_metadata(&link)
                .unwrap()
                .file_type()
                .is_symlink(),
            "the link itself is left"
        );
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "precious");
        assert_eq!(
            std::fs::metadata(&target).unwrap().modified().unwrap(),
            target_modified
        );
    }

    #[test]
    fn a_save_is_nodes_bytes_and_answers_the_get_revision() {
        let (root, dir) = setup();
        let got = write(
            root.path(),
            USER,
            "c-1",
            &list(r#"[{"role":"user","content":"qa"}]"#),
            &Base::Any,
            None,
        )
        .unwrap();
        assert_eq!(
            got,
            Saved::Saved {
                revision: rev(r#"[{"role":"user","content":"qa"}]"#)
            }
        );
        assert_eq!(
            saved_text(&dir, "c-1"),
            "{\n  \"history\": [\n    {\n      \"role\": \"user\",\n      \"content\": \"qa\"\n    }\n  ]\n}"
        );
        let now = read(root.path(), USER, "c-1").unwrap();
        assert_eq!(now.revision, rev(r#"[{"role":"user","content":"qa"}]"#));
        assert!(now.exists);
        // No temp file is left behind.
        let left: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .filter(|n| n.ends_with(".tmp"))
            .collect();
        assert!(left.is_empty(), "{left:?}");
    }

    #[test]
    fn a_stale_base_revision_is_a_conflict_with_the_current_copy() {
        let (root, dir) = setup();
        write(root.path(), USER, "c1", &list("[1]"), &Base::Any, None).unwrap();
        let stale = rev("[]");
        let got = write(
            root.path(),
            USER,
            "c1",
            &list("[2]"),
            &Base::Revision(stale),
            None,
        )
        .unwrap();
        match got {
            Saved::Conflict { current, proposed } => {
                assert_eq!(current.history, wtf16::parse("[1]").unwrap());
                assert_eq!(current.revision, rev("[1]"));
                assert_eq!(proposed, rev("[2]"));
            }
            other => panic!("{other:?}"),
        }
        assert!(saved_text(&dir, "c1").contains('1'));
        let ok = write(
            root.path(),
            USER,
            "c1",
            &list("[2]"),
            &Base::Revision(rev("[1]")),
            None,
        )
        .unwrap();
        assert_eq!(
            ok,
            Saved::Saved {
                revision: rev("[2]")
            }
        );
    }

    #[test]
    fn a_missing_transcript_is_at_the_empty_revision() {
        let (root, _dir) = setup();
        let got = write(
            root.path(),
            USER,
            "c1",
            &list("[1]"),
            &Base::Revision(rev("[]")),
            None,
        )
        .unwrap();
        assert_eq!(
            got,
            Saved::Saved {
                revision: rev("[1]")
            }
        );
    }

    #[test]
    fn absent_never_overwrites_and_reports_the_same_transcript() {
        let (root, _dir) = setup();
        assert!(matches!(
            write(root.path(), USER, "c1", &list("[1]"), &Base::Absent, None).unwrap(),
            Saved::Saved { .. }
        ));
        match write(root.path(), USER, "c1", &list("[1]"), &Base::Absent, None).unwrap() {
            Saved::Conflict { current, proposed } => assert_eq!(current.revision, proposed),
            other => panic!("{other:?}"),
        }
        match write(root.path(), USER, "c1", &list("[2]"), &Base::Absent, None).unwrap() {
            Saved::Conflict { current, proposed } => assert_ne!(current.revision, proposed),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_tombstoned_chat_is_never_written_back() {
        let (root, dir) = setup();
        std::fs::write(dir.join(TOMBSTONES_FILE), r#"["c-gone"]"#).unwrap();
        assert_eq!(
            write(root.path(), USER, "c-gone", &list("[1]"), &Base::Any, None).unwrap(),
            Saved::Deleted
        );
        assert_eq!(
            write(root.path(), USER, "c-gone!", &list("[1]"), &Base::Any, None).unwrap(),
            Saved::Deleted
        );
        assert_eq!(
            append_if_last(root.path(), USER, "c-gone", "q", &JValue::Null).unwrap(),
            Appended::Deleted
        );
        assert!(!history_file(&dir, "c-gone").exists());
    }

    #[test]
    fn a_tombstoned_chat_reads_as_no_transcript_even_when_its_file_was_left_behind() {
        let (root, dir) = setup();
        write(
            root.path(),
            USER,
            "c-left",
            &list(r#"[{"role":"user","content":"hi"}]"#),
            &Base::Any,
            None,
        )
        .unwrap();
        assert!(read(root.path(), USER, "c-left").unwrap().exists);
        // A delete whose file removal failed: tombstoned, in no list, the file still on disk.
        std::fs::write(dir.join(TOMBSTONES_FILE), r#"["c-left"]"#).unwrap();
        assert!(history_file(&dir, "c-left").exists());
        let seen = read(root.path(), USER, "c-left").unwrap();
        assert!(!seen.exists, "{seen:?}");
        assert_eq!(seen.history, history_of(None));
        // Another chat is unaffected.
        write(root.path(), USER, "c-kept", &list("[1]"), &Base::Any, None).unwrap();
        assert!(read(root.path(), USER, "c-kept").unwrap().exists);
    }

    #[test]
    fn a_removed_account_is_gone_and_its_directory_is_not_recreated() {
        let root = tempfile::tempdir().unwrap();
        let err = write(root.path(), USER, "c1", &list("[1]"), &Base::Any, None).unwrap_err();
        assert!(
            matches!(err, TranscriptError::Store(StoreError::Gone)),
            "{err:?}"
        );
        assert!(!store::user_dir(root.path(), USER).unwrap().exists());
        for bad in ["", "../x", "not-a-uuid"] {
            assert!(
                matches!(
                    write(root.path(), bad, "c1", &list("[1]"), &Base::Any, None).unwrap_err(),
                    TranscriptError::Store(StoreError::InvalidUser)
                ),
                "{bad}"
            );
        }
    }

    #[test]
    fn one_users_save_never_touches_another_users_transcript() {
        let (root, dir) = setup();
        let other = store::user_dir(root.path(), OTHER).unwrap();
        std::fs::create_dir_all(&other).unwrap();
        std::fs::write(history_file(&other, "c1"), r#"{"history":["qa theirs"]}"#).unwrap();
        write(
            root.path(),
            USER,
            "c1",
            &list(r#"["qa mine"]"#),
            &Base::Any,
            None,
        )
        .unwrap();
        assert_eq!(
            std::fs::read_to_string(history_file(&other, "c1")).unwrap(),
            r#"{"history":["qa theirs"]}"#
        );
        assert!(saved_text(&dir, "c1").contains("qa mine"));
        // A chat id cannot climb out of the user's directory.
        write(
            root.path(),
            USER,
            "../99999999-2222-4333-8444-555555555555/c1",
            &list("[3]"),
            &Base::Any,
            None,
        )
        .unwrap();
        assert_eq!(
            std::fs::read_to_string(history_file(&other, "c1")).unwrap(),
            r#"{"history":["qa theirs"]}"#
        );
        assert!(matches!(
            write(root.path(), USER, "../..", &list("[]"), &Base::Any, None).unwrap_err(),
            TranscriptError::InvalidChat
        ));
    }

    #[test]
    fn the_cap_keeps_the_newest_entries_and_sanitises() {
        let (root, dir) = setup();
        let many: Vec<JValue> = (0..HISTORY_CAP + 3)
            .map(|i| JValue::Num(i as f64))
            .collect();
        write(root.path(), USER, "c1", &many, &Base::Any, None).unwrap();
        let now = read(root.path(), USER, "c1").unwrap();
        let JValue::Arr(items) = now.history else {
            panic!()
        };
        assert_eq!(items.len(), HISTORY_CAP);
        assert_eq!(items.first(), Some(&JValue::Num(3.0)));
        write(
            root.path(),
            USER,
            "c2",
            &list(r#"[{"role":"user","content":"q","skill":"nope"}]"#),
            &Base::Any,
            None,
        )
        .unwrap();
        assert!(!saved_text(&dir, "c2").contains("nope"));
    }

    #[test]
    fn a_client_save_supersedes_an_interrupted_partial_but_not_a_running_one() {
        let (root, dir) = setup();
        let pfile = partial::file_for(&dir, "c1");
        std::fs::create_dir_all(pfile.parent().unwrap()).unwrap();
        std::fs::write(
            &pfile,
            format!(r#"{{"content":"qa","running":{{"start":"{NOW}"}}}}"#),
        )
        .unwrap();
        write(root.path(), USER, "c1", &list("[1]"), &Base::Any, Some(NOW)).unwrap();
        assert!(pfile.exists(), "a running reply keeps its partial");
        std::fs::write(
            &pfile,
            format!(r#"{{"content":"qa","running":{{"start":"{BEFORE}"}}}}"#),
        )
        .unwrap();
        write(root.path(), USER, "c1", &list("[1]"), &Base::Any, Some(NOW)).unwrap();
        assert!(!pfile.exists(), "a restart's leftover is superseded");
        std::fs::write(&pfile, r#"{"content":"qa"}"#).unwrap();
        write(root.path(), USER, "c1", &list("[1]"), &Base::Any, None).unwrap();
        assert!(pfile.exists(), "only the client's own save supersedes");
        // Another account's running partial for the same chat id does not keep this one.
        let other = store::user_dir(root.path(), OTHER).unwrap();
        let ofile = partial::file_for(&other, "c1");
        std::fs::create_dir_all(ofile.parent().unwrap()).unwrap();
        std::fs::write(&ofile, format!(r#"{{"running":{{"start":"{NOW}"}}}}"#)).unwrap();
        write(root.path(), USER, "c1", &list("[1]"), &Base::Any, Some(NOW)).unwrap();
        assert!(!pfile.exists());
        assert!(ofile.exists());
    }

    #[test]
    fn append_if_last_follows_save_interrupted_turn() {
        let (root, dir) = setup();
        let entry =
            wtf16::parse(r#"{"role":"assistant","content":"qa part","interrupted":true}"#).unwrap();
        assert_eq!(
            append_if_last(root.path(), USER, "c1", "q", &entry).unwrap(),
            Appended::NoUserMessage
        );
        std::fs::write(history_file(&dir, "c1"), r#"{"history":{"a":1}}"#).unwrap();
        assert_eq!(
            append_if_last(root.path(), USER, "c1", "q", &entry).unwrap(),
            Appended::NoUserMessage
        );
        std::fs::write(history_file(&dir, "c1"), r#"{"history":[]}"#).unwrap();
        assert_eq!(
            append_if_last(root.path(), USER, "c1", "q", &entry).unwrap(),
            Appended::NotLast
        );
        std::fs::write(
            history_file(&dir, "c1"),
            r#"{"history":[{"role":"user","content":"other"}]}"#,
        )
        .unwrap();
        assert_eq!(
            append_if_last(root.path(), USER, "c1", "q", &entry).unwrap(),
            Appended::NotLast
        );
        std::fs::write(
            history_file(&dir, "c1"),
            r#"{"history":[{"role":"user","content":"q"}]}"#,
        )
        .unwrap();
        let got = append_if_last(root.path(), USER, "c1", "q", &entry).unwrap();
        let want = r#"[{"role":"user","content":"q"},{"role":"assistant","content":"qa part","interrupted":true}]"#;
        assert_eq!(
            got,
            Appended::Saved {
                revision: rev(want)
            }
        );
        assert_eq!(
            read(root.path(), USER, "c1").unwrap().history,
            wtf16::parse(want).unwrap()
        );
        // Once kept, a second try finds its own reply last.
        assert_eq!(
            append_if_last(root.path(), USER, "c1", "q", &entry).unwrap(),
            Appended::NotLast
        );
    }

    /// Two devices send "ok" at the same moment. Whatever message is the last one, only its own reply goes behind it; a reply without
    /// a send time, or a message without one, is matched by the text alone, as before.
    #[test]
    fn a_kept_reply_goes_behind_its_own_message_of_two_with_the_same_text() {
        let (root, dir) = setup();
        let reply = |text: &str| {
            wtf16::parse(&format!(r#"{{"role":"assistant","content":"{text}"}}"#)).unwrap()
        };
        let stored = |history: &str| {
            std::fs::write(
                history_file(&dir, "c1"),
                format!(r#"{{"history":{history}}}"#),
            )
            .unwrap();
        };
        let append = |sent: Option<f64>, text: &str| {
            append_if_last_sent(
                root.path(),
                USER,
                "c1",
                "ok",
                sent,
                &reply(text),
                Origin::Turn,
            )
            .unwrap()
        };
        let saved = |done: &Appended| matches!(done, Appended::Saved { .. });
        let phone = r#"{"role":"user","content":"ok","at":1000}"#;
        let laptop = r#"{"role":"user","content":"ok","at":2000}"#;

        // The phone's message is saved; the laptop's reply is ready first.
        stored(&format!("[{phone}]"));
        assert_eq!(append(Some(2000.0), "for the laptop"), Appended::NotLast);
        assert!(saved(&append(Some(1000.0), "for the phone")));
        // Then the laptop's message is saved behind it, and its reply finds it.
        let answered =
            format!(r#"[{phone},{{"role":"assistant","content":"for the phone"}},{laptop}]"#);
        stored(&answered);
        assert_eq!(
            append(Some(1000.0), "for the phone, again"),
            Appended::NotLast
        );
        assert!(saved(&append(Some(2000.0), "for the laptop")));
        let want = format!(
            r#"[{phone},{{"role":"assistant","content":"for the phone"}},{laptop},{{"role":"assistant","content":"for the laptop"}}]"#
        );
        assert_eq!(
            read(root.path(), USER, "c1").unwrap().history,
            wtf16::parse(&want).unwrap()
        );

        // An older page names no send time; an older message has none; a time that is none does not count.
        for (last, sent) in [
            (phone, None),
            (r#"{"role":"user","content":"ok"}"#, Some(2000.0)),
            (r#"{"role":"user","content":"ok"}"#, None),
            (r#"{"role":"user","content":"ok","at":0}"#, Some(2000.0)),
            (
                r#"{"role":"user","content":"ok","at":"soon"}"#,
                Some(2000.0),
            ),
            (phone, Some(0.0)),
            (phone, Some(f64::NAN)),
        ] {
            stored(&format!("[{last}]"));
            assert!(saved(&append(sent, "as before")), "{last} {sent:?}");
        }
        // Another text is never the message, whatever the time says.
        stored(r#"[{"role":"user","content":"no","at":1000}]"#);
        assert_eq!(append(Some(1000.0), "x"), Appended::NotLast);
    }

    #[test]
    fn remove_if_takes_only_the_exact_transcript() {
        let (root, dir) = setup();
        write(root.path(), USER, "c1", &list("[1]"), &Base::Any, None).unwrap();
        assert!(!remove_if(root.path(), USER, "c1", &list("[2]")).unwrap());
        assert!(history_file(&dir, "c1").exists());
        assert!(remove_if(root.path(), USER, "c1", &list("[1]")).unwrap());
        assert!(!history_file(&dir, "c1").exists());
        assert!(!remove_if(root.path(), USER, "c1", &list("[1]")).unwrap());
    }

    #[test]
    fn concurrent_saves_on_one_base_let_exactly_one_win() {
        // Node compared and wrote without a lock, so both of two saves from the same base
        // succeeded and the first was lost without a conflict.
        let (root, _dir) = setup();
        write(root.path(), USER, "c1", &list("[0]"), &Base::Any, None).unwrap();
        let base = rev("[0]");
        let wins: usize = std::thread::scope(|s| {
            let handles: Vec<_> = (0..16)
                .map(|i| {
                    let (root, base) = (root.path(), base.clone());
                    s.spawn(move || {
                        let h = vec![JValue::Num(0.0), JValue::Num(f64::from(i + 1))];
                        matches!(
                            write(root, USER, "c1", &h, &Base::Revision(base), None).unwrap(),
                            Saved::Saved { .. }
                        )
                    })
                })
                .collect();
            handles
                .into_iter()
                .map(|h| usize::from(h.join().unwrap()))
                .sum()
        });
        assert_eq!(wins, 1);
    }

    fn journal(root: &Path, user: &str) -> Vec<(u64, String, String, String)> {
        journal::read(root, user, 0)
            .unwrap()
            .entries
            .iter()
            .map(|e| {
                (
                    e.get("seq").and_then(serde_json::Value::as_u64).unwrap(),
                    e.get("chatId")
                        .and_then(|v| v.as_str())
                        .unwrap()
                        .to_string(),
                    e.get("op").and_then(|v| v.as_str()).unwrap().to_string(),
                    e.get("revision")
                        .and_then(|v| v.as_str())
                        .unwrap_or("-")
                        .to_string(),
                )
            })
            .collect()
    }

    #[test]
    fn each_mutation_journals_once_and_a_refused_one_not_at_all() {
        // sbstndalton/noevia#2153: Node tails this to run the chat mirror and brain.
        let (root, dir) = setup();
        let r1 = match write(
            root.path(),
            USER,
            "qa-c1",
            &list("[{\"role\":\"user\",\"content\":\"q\"}]"),
            &Base::Any,
            None,
        )
        .unwrap()
        {
            Saved::Saved { revision } => revision,
            other => panic!("{other:?}"),
        };
        // A conflict, an absent-only write over a file and a not-last append write nothing.
        write(
            root.path(),
            USER,
            "qa-c1",
            &list("[9]"),
            &Base::Revision("stale".into()),
            None,
        )
        .unwrap();
        write(
            root.path(),
            USER,
            "qa-c1",
            &list("[9]"),
            &Base::Absent,
            None,
        )
        .unwrap();
        assert_eq!(
            append_if_last(
                root.path(),
                USER,
                "qa-c1",
                "other",
                &JValue::obj([("role", JValue::Str("assistant".into()))])
            )
            .unwrap(),
            Appended::NotLast
        );
        let r2 = match append_if_last(
            root.path(),
            USER,
            "qa-c1",
            "q",
            &JValue::obj([
                ("role", JValue::Str("assistant".into())),
                ("content", JValue::Str("a".into())),
            ]),
        )
        .unwrap()
        {
            Appended::Saved { revision } => revision,
            other => panic!("{other:?}"),
        };
        write(
            root.path(),
            USER,
            "qa-c2",
            &list("[1]"),
            &Base::Absent,
            None,
        )
        .unwrap();
        assert!(remove_if(root.path(), USER, "qa-c2", &list("[1]")).unwrap());
        assert!(!remove_if(root.path(), USER, "qa-c2", &list("[1]")).unwrap());
        // A tombstoned chat is never written, so never journalled.
        std::fs::write(dir.join(TOMBSTONES_FILE), "[\"qa-c3\"]").unwrap();
        assert_eq!(
            write(root.path(), USER, "qa-c3", &list("[1]"), &Base::Any, None).unwrap(),
            Saved::Deleted
        );
        assert_eq!(
            journal(root.path(), USER),
            vec![
                (1, "qa-c1".into(), "write".into(), r1),
                (2, "qa-c1".into(), "append".into(), r2),
                (3, "qa-c2".into(), "write".into(), rev("[1]")),
                (4, "qa-c2".into(), "remove".into(), "-".into()),
            ]
        );
        // The journalled revision is the one the history GET answers.
        assert_eq!(
            read(root.path(), USER, "qa-c1").unwrap().revision,
            journal(root.path(), USER)[1].3
        );
    }

    #[test]
    fn each_mutation_journals_the_origin_it_was_given() {
        let (root, _dir) = setup();
        let origins = |root: &Path| -> Vec<String> {
            journal::read(root, USER, 0)
                .unwrap()
                .entries
                .iter()
                .map(|e| e["origin"].as_str().unwrap().to_string())
                .collect()
        };
        write_as(
            root.path(),
            USER,
            "qa-o",
            &list("[{\"role\":\"user\",\"content\":\"q\"}]"),
            &Base::Any,
            None,
            Origin::History,
        )
        .unwrap();
        append_if_last_as(
            root.path(),
            USER,
            "qa-o",
            "q",
            &JValue::obj([("role", JValue::Str("assistant".into()))]),
            Origin::Turn,
        )
        .unwrap();
        write_as(
            root.path(),
            USER,
            "qa-i",
            &list("[1]"),
            &Base::Absent,
            None,
            Origin::Import,
        )
        .unwrap();
        assert!(remove_if_as(root.path(), USER, "qa-i", &list("[1]"), Origin::Remove).unwrap());
        // The un-suffixed calls name no origin: `other`.
        write(root.path(), USER, "qa-x", &list("[2]"), &Base::Any, None).unwrap();
        assert_eq!(
            origins(root.path()),
            vec!["history", "turn", "import", "remove", "other"]
        );
    }

    #[test]
    fn concurrent_writes_journal_in_order_with_no_gap_or_repeat() {
        let (root, _dir) = setup();
        let saved: usize = std::thread::scope(|s| {
            let handles: Vec<_> = (0..12)
                .map(|i| {
                    let root = root.path();
                    s.spawn(move || {
                        let mut n = 0;
                        for j in 0..5 {
                            let h = vec![JValue::Num(f64::from(i * 10 + j))];
                            if let Saved::Saved { .. } =
                                write(root, USER, &format!("qa-{i}"), &h, &Base::Any, None).unwrap()
                            {
                                n += 1;
                            }
                        }
                        n
                    })
                })
                .collect();
            handles.into_iter().map(|h| h.join().unwrap()).sum()
        });
        let seqs: Vec<u64> = journal(root.path(), USER).iter().map(|e| e.0).collect();
        assert_eq!(saved, 60);
        assert_eq!(seqs, (1..=60).collect::<Vec<u64>>());
    }

    #[test]
    fn one_users_journal_never_holds_another_users_changes() {
        let (root, _dir) = setup();
        std::fs::create_dir_all(store::user_dir(root.path(), OTHER).unwrap()).unwrap();
        write(root.path(), USER, "qa-mine", &list("[1]"), &Base::Any, None).unwrap();
        write(
            root.path(),
            OTHER,
            "qa-theirs",
            &list("[2]"),
            &Base::Any,
            None,
        )
        .unwrap();
        let mine = journal(root.path(), USER);
        let theirs = journal(root.path(), OTHER);
        assert_eq!((mine.len(), mine[0].1.as_str()), (1, "qa-mine"));
        assert_eq!(
            (theirs.len(), theirs[0].1.as_str(), theirs[0].0),
            (1, "qa-theirs", 1)
        );
    }

    #[test]
    fn a_reply_the_server_saves_itself_is_bounded_and_the_stored_chat_keeps_what_it_holds() {
        let (root, dir) = setup();
        // A transcript written before the bounds existed: a 40 KiB unknown field.
        let old = "o".repeat(40 * 1024);
        std::fs::write(
            history_file(&dir, "c1"),
            format!(r#"{{"history":[{{"role":"user","content":"hi","legacy":"{old}"}}]}}"#),
        )
        .unwrap();
        let result = "t".repeat(200 * 1024);
        let entry = wtf16::parse(&format!(
            r#"{{"role":"assistant","content":"yo","toolCalls":[{{"result":"{result}"}}],"extra":"{}","ui":{{"v":1,"uiId":"ui_a","spec":{{"v":1}},"fallback":"f"}}}}"#,
            "e".repeat(20 * 1024)
        ))
        .unwrap();
        let outcome = append_if_last(root.path(), USER, "c1", "hi", &entry).unwrap();
        assert!(matches!(outcome, Appended::Saved { .. }));
        let JValue::Arr(h) = read(root.path(), USER, "c1").unwrap().history else {
            panic!("not a list")
        };
        assert_eq!(h[0].get("legacy").as_str().map(str::len), Some(40 * 1024));
        assert_eq!(h[1].get("content").as_str(), Some("yo"));
        // A known field is stored whole however large; the new oversize unknown key is not.
        let JValue::Arr(calls) = h[1].get("toolCalls") else {
            panic!("no tool calls")
        };
        assert_eq!(
            calls[0].get("result").as_str().map(str::len),
            Some(200 * 1024)
        );
        assert_eq!(h[1].get("extra"), &JValue::Undefined);
        assert_eq!(
            wtf16::stringify(h[1].get("ui")).unwrap(),
            r#"{"v":1,"uiId":"ui_a","fallback":"f"}"#
        );
        // A read of a stored chat never bounds it: the same revision before and after reading.
        let again = read(root.path(), USER, "c1").unwrap();
        assert_eq!(again.revision, revision_of(&again.history).unwrap());
    }

    // ---- #763: a chat over its cap is archived, never deleted ----

    /// Entry `i` of a long chat: about 1 MiB, users on even indexes, `NN` leading its content.
    fn turn(i: usize) -> JValue {
        let role = if i.is_multiple_of(2) {
            "user"
        } else {
            "assistant"
        };
        JValue::obj([
            ("role", JValue::Str(role.into())),
            (
                "content",
                JValue::Str(format!("{i:02}{}", "c".repeat(1024 * 1024))),
            ),
        ])
    }

    /// 31 such entries (about 31 MiB, over the 30 MiB chat cap), built once.
    fn long_turns() -> &'static Vec<JValue> {
        static TURNS: std::sync::OnceLock<Vec<JValue>> = std::sync::OnceLock::new();
        TURNS.get_or_init(|| (0..31).map(turn).collect())
    }

    fn archived(dir: &Path, id: &str) -> Vec<JValue> {
        std::fs::read_to_string(archive_file(dir, id))
            .unwrap()
            .lines()
            .map(|l| wtf16::parse(l).unwrap())
            .collect()
    }

    fn lead(v: &JValue) -> &str {
        v.get("content").as_str().unwrap().get(..2).unwrap()
    }

    #[test]
    fn a_save_over_the_chat_cap_archives_the_oldest_entries_in_order_before_it_writes() {
        let (root, dir) = setup();
        let all = long_turns();
        let saved = write(root.path(), USER, "long", all, &Base::Any, None).unwrap();
        assert!(matches!(saved, Saved::Saved { .. }));
        let JValue::Arr(kept) = read(root.path(), USER, "long").unwrap().history else {
            panic!("not a list")
        };
        assert_eq!(kept.len(), 29);
        assert_eq!(lead(&kept[0]), "02");
        assert_eq!(lead(&kept[28]), "30");
        // The two oldest are in the archive, whole and in order, not gone.
        let back = archived(&dir, "long");
        assert_eq!(back, all.get(..2).unwrap().to_vec());
        // The archive only grows: the next turn archives the next oldest after them.
        let mut more = kept.clone();
        more.push(turn(31));
        write(root.path(), USER, "long", &more, &Base::Any, None).unwrap();
        let back = archived(&dir, "long");
        assert_eq!(
            back.iter().map(lead).collect::<Vec<_>>(),
            ["00", "01", "02"]
        );
    }

    /// noevia#4499: the page that made the chat too long still shows the archived messages and sends them again.
    #[test]
    fn a_page_that_still_shows_archived_messages_does_not_archive_them_twice() {
        let (root, dir) = setup();
        let mut shown = long_turns().clone();
        let save = |entries: &[JValue]| {
            let saved = write(root.path(), USER, "c1", entries, &Base::Any, None).unwrap();
            assert!(matches!(saved, Saved::Saved { .. }));
            archived(&dir, "c1")
                .iter()
                .map(lead)
                .map(str::to_owned)
                .collect::<Vec<_>>()
        };
        assert_eq!(save(&shown), ["00", "01"]);
        assert_eq!(save(&shown), ["00", "01"]);
        shown.push(turn(31));
        assert_eq!(save(&shown), ["00", "01", "02"]);
        // The same text in a chat that does not follow on from the archive is a message of its own: kept.
        let own = vec![turn(1), turn(5)];
        save(&own);
        let JValue::Arr(kept) = read(root.path(), USER, "c1").unwrap().history else {
            panic!("not a list")
        };
        assert_eq!(kept, own);
    }

    /// An archive line cut short inside a character (a power failure) does not hide the whole lines after it.
    #[test]
    fn an_archive_line_cut_inside_a_character_does_not_archive_twice() {
        let (root, dir) = setup();
        let file = archive_file(&dir, "c1");
        std::fs::write(&file, b"{\"role\":\"user\",\"content\":\"caf\xc3").unwrap();
        let mut shown = long_turns().clone();
        let save = |entries: &[JValue]| {
            let saved = write(root.path(), USER, "c1", entries, &Base::Any, None).unwrap();
            assert!(matches!(saved, Saved::Saved { .. }));
            let bytes = std::fs::read(&file).unwrap();
            archived_entries(&String::from_utf8_lossy(&bytes))
                .unwrap()
                .iter()
                .map(lead)
                .map(str::to_owned)
                .collect::<Vec<_>>()
        };
        assert_eq!(save(&shown), ["00", "01"]);
        assert_eq!(save(&shown), ["00", "01"]);
        shown.push(turn(31));
        assert_eq!(save(&shown), ["00", "01", "02"]);
    }

    #[test]
    fn a_save_whose_archive_cannot_be_written_is_too_long_and_leaves_the_file_as_it_was() {
        let (root, dir) = setup();
        let all = long_turns();
        let stored = all.get(..29).unwrap();
        write(root.path(), USER, "c1", stored, &Base::Any, None).unwrap();
        let before = saved_text(&dir, "c1");
        // An archive that cannot be appended to: a directory in its place.
        std::fs::create_dir(archive_file(&dir, "c1")).unwrap();
        let err = write(root.path(), USER, "c1", all, &Base::Any, None).unwrap_err();
        assert!(matches!(err, TranscriptError::TooLong), "{err:?}");
        assert_eq!(saved_text(&dir, "c1"), before);
        // With an archive again, the same save lands.
        std::fs::remove_dir(archive_file(&dir, "c1")).unwrap();
        assert!(matches!(
            write(root.path(), USER, "c1", all, &Base::Any, None).unwrap(),
            Saved::Saved { .. }
        ));
        assert_eq!(archived(&dir, "c1").len(), 2);
    }

    #[test]
    fn a_save_whose_newest_entry_alone_is_over_the_cap_is_too_long_and_nothing_is_dropped() {
        let (root, dir) = setup();
        let stored = list(r#"[{"role":"user","content":"q"},{"role":"assistant","content":"a"}]"#);
        write(root.path(), USER, "c1", &stored, &Base::Any, None).unwrap();
        let before = saved_text(&dir, "c1");
        // A newest entry over the whole cap even within every field cap: many tool calls of
        // 8 MiB, inside stored answers.
        let call = format!(r#"{{"name":"t","result":"{}"}}"#, "r".repeat(200 * 1024));
        let calls = format!("[{}]", [call.as_str(); 40].join(","));
        let answer = format!(r#"{{"content":"a","toolCalls":{calls}}}"#);
        let huge = wtf16::parse(&format!(
            r#"{{"role":"user","content":"q","answers":[{}],"answer":0}}"#,
            [answer.as_str(); 5].join(",")
        ))
        .unwrap();
        let mut next = stored.clone();
        next.push(huge);
        let err = write(root.path(), USER, "c1", &next, &Base::Any, None).unwrap_err();
        assert!(matches!(err, TranscriptError::TooLong), "{err:?}");
        assert_eq!(saved_text(&dir, "c1"), before);
        assert!(!archive_file(&dir, "c1").exists());
    }

    #[test]
    fn a_reply_over_the_chat_cap_archives_the_oldest_and_is_kept() {
        let (root, dir) = setup();
        let all = long_turns();
        write(
            root.path(),
            USER,
            "c1",
            all.get(..29).unwrap(),
            &Base::Any,
            None,
        )
        .unwrap();
        let message = all[28].get("content").as_str().unwrap().to_owned();
        let reply = turn(29);
        let outcome = append_if_last(root.path(), USER, "c1", &message, &reply).unwrap();
        assert!(matches!(outcome, Appended::Saved { .. }));
        let JValue::Arr(h) = read(root.path(), USER, "c1").unwrap().history else {
            panic!("not a list")
        };
        assert_eq!(h.last(), Some(&reply));
        assert_eq!(lead(&h[0]), "01");
        assert_eq!(archived(&dir, "c1"), vec![all[0].clone()]);
    }

    #[test]
    fn a_reply_whose_archive_cannot_be_written_is_appended_and_nothing_is_dropped() {
        let (root, dir) = setup();
        let all = long_turns();
        write(
            root.path(),
            USER,
            "c1",
            all.get(..29).unwrap(),
            &Base::Any,
            None,
        )
        .unwrap();
        std::fs::create_dir(archive_file(&dir, "c1")).unwrap();
        let message = all[28].get("content").as_str().unwrap().to_owned();
        let reply = turn(29);
        let outcome = append_if_last(root.path(), USER, "c1", &message, &reply).unwrap();
        assert!(matches!(outcome, Appended::Saved { .. }));
        let JValue::Arr(h) = read(root.path(), USER, "c1").unwrap().history else {
            panic!("not a list")
        };
        // Every stored entry is still there, and the reply after them.
        assert_eq!(h.len(), 30);
        assert_eq!(h.get(..29).unwrap(), all.get(..29).unwrap());
        assert_eq!(h[29], reply);
    }

    // ---- sbstndalton/noevia#4507: the entry cap archives as the chat cap does ----

    fn said(i: usize) -> JValue {
        JValue::obj([
            ("role", JValue::Str("user".into())),
            ("content", JValue::Str(format!("m{i}"))),
        ])
    }

    fn many(from: usize, to: usize) -> Vec<JValue> {
        (from..to).map(said).collect()
    }

    fn stored(root: &Path, id: &str) -> Vec<JValue> {
        match read(root, USER, id).unwrap().history {
            JValue::Arr(items) => items,
            other => panic!("{other:?}"),
        }
    }

    /// Makes `write_atomic` fail on this thread until dropped.
    struct NoSpace;
    impl NoSpace {
        fn now() -> NoSpace {
            FAIL_WRITES.with(|f| f.set(true));
            NoSpace
        }
    }
    impl Drop for NoSpace {
        fn drop(&mut self) {
            FAIL_WRITES.with(|f| f.set(false));
        }
    }

    #[test]
    fn one_entry_over_the_cap_stores_the_cap_and_archives_exactly_one() {
        let (root, dir) = setup();
        let all = many(0, HISTORY_CAP);
        write(root.path(), USER, "c1", &all, &Base::Any, None).unwrap();
        assert!(!archive_file(&dir, "c1").exists(), "at the cap: no archive");
        let all = many(0, HISTORY_CAP + 1);
        let saved = write(root.path(), USER, "c1", &all, &Base::Any, None).unwrap();
        assert_eq!(stored(root.path(), "c1"), all[1..]);
        assert_eq!(archived(&dir, "c1"), all[..1]);
        assert_eq!(
            saved,
            Saved::Saved {
                revision: read(root.path(), USER, "c1").unwrap().revision
            }
        );
        // The chat goes, and its archive with it.
        let switch = server_store::RustProjects::owned();
        crate::chat_delete::delete(
            root.path(),
            USER,
            "c1",
            crate::chat_delete::Kind::Unlisted,
            Origin::Remove,
            switch,
        )
        .unwrap();
        assert!(!archive_file(&dir, "c1").exists() && !history_file(&dir, "c1").exists());
    }

    #[test]
    fn twelve_thousand_entries_at_once_are_all_kept_once_and_in_order() {
        let (root, dir) = setup();
        let mut shown = many(0, 12_000);
        let save = |entries: &[JValue]| {
            write(root.path(), USER, "c1", entries, &Base::Any, None).unwrap();
            let (old, new) = (archived(&dir, "c1"), stored(root.path(), "c1"));
            assert_eq!(new.len(), HISTORY_CAP);
            let mut whole = old.clone();
            whole.extend(new);
            assert_eq!(whole, entries);
            assert_eq!(
                read_whole(root.path(), USER, "c1").unwrap(),
                JValue::Arr(whole)
            );
            old.len()
        };
        assert_eq!(save(&shown), 7_000);
        // The page still shows them all and sends them again, then with the next two turns.
        assert_eq!(save(&shown), 7_000);
        shown.extend(many(12_000, 12_002));
        assert_eq!(save(&shown), 7_002);
    }

    /// What the page shows is not always what was stored: a field over its bound went when it was saved.
    #[test]
    fn a_page_that_shows_an_archived_message_as_it_was_before_bounding_does_not_archive_it_twice() {
        let (root, dir) = setup();
        let mut shown = many(0, HISTORY_CAP + 1);
        shown[0] = JValue::obj([
            ("role", JValue::Str("user".into())),
            ("content", JValue::Str("m0".into())),
            ("junk", JValue::Str("j".repeat(20 * 1024))),
        ]);
        for _ in 0..3 {
            write(root.path(), USER, "c1", &shown, &Base::Any, None).unwrap();
            assert_eq!(archived(&dir, "c1"), [said(0)]);
        }
    }

    #[test]
    fn a_reply_over_the_entry_cap_archives_the_oldest() {
        let (root, dir) = setup();
        let all = many(0, HISTORY_CAP);
        write(root.path(), USER, "c1", &all, &Base::Any, None).unwrap();
        let last = format!("m{}", HISTORY_CAP - 1);
        let done = append_if_last(root.path(), USER, "c1", &last, &said(HISTORY_CAP)).unwrap();
        assert!(matches!(done, Appended::Saved { .. }));
        assert_eq!(stored(root.path(), "c1"), many(1, HISTORY_CAP + 1));
        assert_eq!(archived(&dir, "c1"), [said(0)]);
    }

    #[test]
    fn an_entry_cap_archive_that_cannot_be_written_refuses_a_save_and_keeps_all_of_a_reply() {
        let (root, dir) = setup();
        write(
            root.path(),
            USER,
            "c1",
            &many(0, HISTORY_CAP),
            &Base::Any,
            None,
        )
        .unwrap();
        let before = saved_text(&dir, "c1");
        std::fs::create_dir(archive_file(&dir, "c1")).unwrap();
        let over = many(0, HISTORY_CAP + 1);
        let err = write(root.path(), USER, "c1", &over, &Base::Any, None).unwrap_err();
        assert!(matches!(err, TranscriptError::TooLong), "{err:?}");
        assert_eq!(saved_text(&dir, "c1"), before);
        // The server's own reply is never refused: everything stays in the transcript.
        let last = format!("m{}", HISTORY_CAP - 1);
        let done = append_if_last(root.path(), USER, "c1", &last, &said(HISTORY_CAP)).unwrap();
        assert_eq!(
            done,
            Appended::Saved {
                revision: read(root.path(), USER, "c1").unwrap().revision
            }
        );
        assert_eq!(stored(root.path(), "c1"), over);
        // Once it can be written, the next save moves all that is over.
        std::fs::remove_dir(archive_file(&dir, "c1")).unwrap();
        let next = many(0, HISTORY_CAP + 2);
        write(root.path(), USER, "c1", &next, &Base::Any, None).unwrap();
        assert_eq!(archived(&dir, "c1"), many(0, 2));
        assert_eq!(stored(root.path(), "c1"), many(2, HISTORY_CAP + 2));
    }

    #[test]
    fn a_transcript_that_cannot_be_written_takes_the_archived_lines_back() {
        let (root, dir) = setup();
        let bytes = || std::fs::read(archive_file(&dir, "c1")).ok();
        write(
            root.path(),
            USER,
            "c1",
            &many(0, HISTORY_CAP),
            &Base::Any,
            None,
        )
        .unwrap();
        // First with no archive yet, then with one.
        for over in 1..=2 {
            let (text, before) = (saved_text(&dir, "c1"), bytes());
            let next = many(0, HISTORY_CAP + over);
            let last = format!("m{}", HISTORY_CAP + over - 2);
            {
                let _full = NoSpace::now();
                write(root.path(), USER, "c1", &next, &Base::Any, None).unwrap_err();
                assert_eq!(bytes(), before, "save, {over}");
                append_if_last(
                    root.path(),
                    USER,
                    "c1",
                    &last,
                    &said(HISTORY_CAP + over - 1),
                )
                .unwrap_err();
                assert_eq!(bytes(), before, "reply, {over}");
            }
            assert_eq!(saved_text(&dir, "c1"), text);
            write(root.path(), USER, "c1", &next, &Base::Any, None).unwrap();
            assert_eq!(archived(&dir, "c1"), many(0, over));
        }
    }

    #[test]
    fn an_import_cut_off_between_its_two_writes_does_not_archive_twice() {
        let (root, dir) = setup();
        let all = many(0, HISTORY_CAP + 3);
        // As a process that died after the archive was written leaves it.
        archive(&archive_file(&dir, "c1"), &all[..3]).unwrap();
        write(root.path(), USER, "c1", &all, &Base::Absent, None).unwrap();
        assert_eq!(archived(&dir, "c1"), many(0, 3));
    }

    #[test]
    fn an_import_taken_back_takes_its_archive_and_nothing_else() {
        let (root, dir) = setup();
        let all = many(0, HISTORY_CAP + 3);
        write(root.path(), USER, "c1", &all, &Base::Absent, None).unwrap();
        assert!(!remove_if(root.path(), USER, "c1", &many(0, 5)).unwrap());
        assert_eq!(archived(&dir, "c1").len(), 3, "not that chat: nothing goes");
        assert!(remove_if(root.path(), USER, "c1", &all).unwrap());
        assert!(!archive_file(&dir, "c1").exists() && !history_file(&dir, "c1").exists());
        // Lines the import did not write stay.
        archive(&archive_file(&dir, "c2"), &[said(77)]).unwrap();
        write(root.path(), USER, "c2", &all, &Base::Absent, None).unwrap();
        assert!(remove_if(root.path(), USER, "c2", &all).unwrap());
        assert_eq!(archived(&dir, "c2"), [said(77)]);
    }

    #[test]
    fn a_line_cut_short_by_a_power_failure_does_not_swallow_the_next_entry() {
        let (root, dir) = setup();
        let file = archive_file(&dir, "c1");
        std::fs::write(
            &file,
            "{\"role\":\"user\",\"content\":\"m0\"}\n{\"role\":\"us",
        )
        .unwrap();
        let all = many(1, HISTORY_CAP + 2);
        write(root.path(), USER, "c1", &all, &Base::Any, None).unwrap();
        let whole = read_whole(root.path(), USER, "c1").unwrap();
        assert_eq!(whole, JValue::Arr(many(0, HISTORY_CAP + 2)));
    }

    /// Both caps in one save: the entries over the count first, then those over the size.
    #[test]
    fn both_caps_at_once_archive_in_order() {
        let (root, dir) = setup();
        let mut all = many(0, HISTORY_CAP - 28);
        all.extend(long_turns().iter().cloned());
        write(root.path(), USER, "c1", &all, &Base::Any, None).unwrap();
        let old = archived(&dir, "c1");
        let new = stored(root.path(), "c1");
        assert!(old.len() > 3 && new.len() < HISTORY_CAP, "{}", old.len());
        assert_eq!([old, new].concat(), all);
    }

    #[test]
    fn a_personal_tool_result_is_no_more_kept_in_the_archive_than_in_the_transcript() {
        let (root, dir) = setup();
        let chat = "specialist-chat-qa";
        let mut all = list(
            r#"[{"role":"assistant","content":"x","toolCalls":[{"name":"acme_lookup","args":"{}","result":"CANARY"}]}]"#,
        );
        all.extend(many(1, HISTORY_CAP + 1));
        write(root.path(), USER, chat, &all, &Base::Any, None).unwrap();
        let line = std::fs::read_to_string(archive_file(&dir, chat)).unwrap();
        assert!(
            !line.contains("CANARY") && line.contains("acme_lookup"),
            "{line}"
        );
        assert!(saved_text(&dir, chat).contains(assistant_record::DERIVED));
    }

    /// A download made while the chat is being saved never misses a message and never has one twice.
    #[test]
    fn a_whole_read_during_saves_has_every_entry_once() {
        let (root, _dir) = setup();
        write(
            root.path(),
            USER,
            "c1",
            &many(0, HISTORY_CAP),
            &Base::Any,
            None,
        )
        .unwrap();
        let done = std::sync::atomic::AtomicBool::new(false);
        std::thread::scope(|s| {
            s.spawn(|| {
                for n in 1..=25 {
                    let next = many(0, HISTORY_CAP + n);
                    write(root.path(), USER, "c1", &next, &Base::Any, None).unwrap();
                }
                done.store(true, Ordering::Relaxed);
            });
            let mut reads = 0;
            while !done.load(Ordering::Relaxed) || reads == 0 {
                let JValue::Arr(got) = read_whole(root.path(), USER, "c1").unwrap() else {
                    panic!("not a list")
                };
                assert_eq!(got, many(0, got.len()));
                assert!(got.len() >= HISTORY_CAP);
                reads += 1;
            }
        });
        assert_eq!(
            read_whole(root.path(), USER, "c1").unwrap(),
            JValue::Arr(many(0, HISTORY_CAP + 25))
        );
    }

    #[test]
    fn check_deleted_waits_for_lock_ignores_rolled_back_tombstone_and_isolates_accounts() {
        let (root, dir) = setup();
        let other = "99999999-2222-4333-8444-555555555555";
        let other_dir = root.path().join("users").join(other);
        std::fs::create_dir_all(&other_dir).unwrap();

        assert!(!check_deleted(root.path(), USER, "qa-c1", 200).unwrap());
        std::fs::write(other_dir.join(TOMBSTONES_FILE), r#"["qa-c1"]"#).unwrap();
        assert!(check_deleted(root.path(), other, "qa-c1", 200).unwrap());
        assert!(
            !check_deleted(root.path(), USER, "qa-c1", 200).unwrap(),
            "another account's tombstone must not affect this account"
        );

        assert!(matches!(
            check_deleted(root.path(), "../escape", "qa-c1", 200),
            Err(TranscriptError::Store(StoreError::InvalidUser))
        ));
        assert!(matches!(
            check_deleted(root.path(), USER, "", 200),
            Err(TranscriptError::InvalidChat)
        ));
        let gone = "aaaaaaaa-2222-4333-8444-555555555555";
        assert!(matches!(
            check_deleted(root.path(), gone, "qa-c1", 200),
            Err(TranscriptError::Store(StoreError::Gone))
        ));
        assert!(!root.path().join("users").join(gone).exists());

        // While the lock is held past wait_ms, check_deleted reports Busy (never true).
        {
            let _held = lock::acquire(&dir.join(LOCK_NAME)).unwrap();
            std::fs::write(dir.join(TOMBSTONES_FILE), r#"["qa-c1"]"#).unwrap();
            assert!(matches!(
                check_deleted(root.path(), USER, "qa-c1", 30),
                Err(TranscriptError::Store(StoreError::Busy))
            ));
            std::fs::write(dir.join(TOMBSTONES_FILE), "[]").unwrap();
        }

        // While the lock is held with a transient tombstone that is rolled back before release,
        // check_deleted blocks until unlock and observes false.
        let (locked_tx, locked_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let lock_dir = dir.clone();
        let holder = std::thread::spawn(move || {
            let _held = lock::acquire(&lock_dir.join(LOCK_NAME)).unwrap();
            std::fs::write(lock_dir.join(TOMBSTONES_FILE), r#"["qa-rollback"]"#).unwrap();
            locked_tx.send(()).unwrap();
            release_rx.recv().unwrap();
            std::fs::write(lock_dir.join(TOMBSTONES_FILE), "[]").unwrap();
        });
        locked_rx.recv().unwrap();
        let root_path = root.path().to_path_buf();
        let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let done_reader = done.clone();
        let reader = std::thread::spawn(move || {
            let res = check_deleted(&root_path, USER, "qa-rollback", 1000);
            done_reader.store(true, Ordering::SeqCst);
            res
        });
        std::thread::sleep(std::time::Duration::from_millis(50));
        assert!(
            !done.load(Ordering::SeqCst),
            "check_deleted must wait for chat-transcripts.lock instead of reading unlocked"
        );
        release_tx.send(()).unwrap();
        holder.join().unwrap();
        assert!(!reader.join().unwrap().unwrap());
    }
}
