//! Reads the Code and Browser task journals that core server/jobs.cjs writes
//! (`users/<id>/jobs/<uuid>.jsonl`), and folds them into the views core code-service.cjs and
//! browser-service.cjs answered with. Read-only: Node stays the only writer of these two kinds.
//!
//! **Reading beside a live writer.** jobs.cjs appends one event per synchronous write and, only
//! when the last line lost its newline in a crash, first cuts the file back to its last complete
//! line. So a reader can see:
//!
//! - a last line that has no newline yet. It is dropped from a plain journal, as Node drops a torn
//!   last line. A hash-chained journal fails closed on one, as in Node, but only once the file has
//!   stopped changing, because Node could never see its own write half done and this reader can;
//! - a cut racing a read, which could join an old fragment to the tail of a new line. A read counts
//!   only if the file's size, mtime and inode did not move across it; otherwise it is read again.
//!   A line that does not parse is also re-read if the file moved, so it reads as damage only when
//!   it is on disk at rest.
//!
//! Corruption never becomes an empty journal: the task reads as `unreadable` (Node's 409 on a get).
//!
//! **Fixed on purpose against Node:** a stray `x.jsonl` whose name is not a job id took the whole
//! list down with a 400; it is skipped. An unreadable journal was listed in every project and for
//! every kind, deep research's included; it now shows only where its first line says it belongs,
//! and only a journal with no readable first line is still shown everywhere. A journal is read up
//! to [`MAX_JOURNAL_BYTES`]; a larger one is unreadable rather than loaded.
use crate::store;
use js_json::{to_js_string, wtf16, JValue};
use prompt_framing::json as lifecycle_json;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, SystemTime};

pub const MAX_JOURNAL_BYTES: u64 = 64 * 1024 * 1024;
const READ_ATTEMPTS: usize = 6;
const SETTLE: Duration = Duration::from_millis(15);
const MAX_ASSISTANT_OUTPUT_BYTES: usize = 32 * 1024;
const MAX_CODE_PLAN_ENTRIES: usize = 20;
const MAX_CODE_PLAN_ENTRY_BYTES: usize = 200;
const MAX_TAIL_VIEW: usize = 16 * 1024;
const MAX_NETWORK_REPORTS: usize = 32;
const LIFECYCLE_DEPTH: usize = 64;
/// The most tool calls [`work_view`] hands out, the newest.
const MAX_WORK_STEPS: usize = 200;

/// Which journals a route reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Surface {
    Code,
    Browser,
}

impl Surface {
    pub fn kind(self) -> &'static str {
        match self {
            Surface::Code => "code",
            Surface::Browser => "browser",
        }
    }
}

/// One task as jobs.cjs's `derive` left it, plus what its first line said if the rest is damaged.
#[derive(Debug, Clone)]
pub struct Job {
    pub id: JValue,
    pub kind: JValue,
    pub project_id: JValue,
    pub capabilities: JValue,
    /// The whole message the task was started with, where the journal has it (noevia#4703).
    pub request: JValue,
    pub status: JValue,
    pub stage: JValue,
    pub steps: Vec<JValue>,
    /// The assistant's tool calls, oldest first; only [`work_view`] hands them out.
    pub work: Vec<Call>,
    pub artifacts: Vec<JValue>,
    pub plan: JValue,
    pub assistant_output: JValue,
    pub checkpoint: JValue,
    pub uncertain: Vec<JValue>,
    pub result: JValue,
    pub error: JValue,
    /// The id of what made it fail, where the run knew better than `error` says ([`crate::task_failure`]).
    pub cause: JValue,
    /// `true` when `job.interrupted` carried `needsReconcile: true`.
    pub needs_reconcile: bool,
    pub created_at: JValue,
    pub updated_at: JValue,
    pub review: Option<JValue>,
    /// `Some` only on a journal with lifecycle authority events.
    pub authoritative: Option<Authority>,
    /// A Code task's question that waits in the journal itself, with no program behind it.
    pub parked: Option<Parked>,
}

/// A question written down to wait: the `approval.requested` row that carries `parked`
/// (code-harness writes it; `parked.id` is the card's id, `parked.kind` what the answer does).
#[derive(Debug, Clone)]
pub struct Parked {
    row: JValue,
    /// What the person answered (`approve`, `approve_all`, `deny`; `aborted` on a stop).
    pub decision: Option<String>,
}

impl Parked {
    pub fn id(&self) -> &str {
        self.note().get("id").as_str().unwrap_or("")
    }

    pub fn kind(&self) -> &str {
        self.note().get("kind").as_str().unwrap_or("")
    }

    /// Whether the answer lets the task go on; otherwise it ends the task.
    pub fn asleep(&self) -> bool {
        self.kind() == "asleep"
    }

    /// What code-harness noted for itself: never on a card.
    pub fn note(&self) -> &JValue {
        self.row.get("parked")
    }

    /// The question as the page gets it.
    pub fn card(&self) -> JValue {
        let mut card = vec![("id".to_owned(), s(self.id()))];
        if let JValue::Obj(items) = &self.row {
            card.extend(items.iter().filter(|(k, _)| k != "parked").cloned());
        }
        JValue::Obj(card)
    }

    /// Whether this `approval.decided` row answers this question. A question asked beside it, whose
    /// program is gone, may still write its own refusal.
    fn answered_by(&self, d: &JValue) -> bool {
        if self.asleep() {
            d.get("id").as_str() == Some(self.id())
        } else {
            d.get("action") == self.row.get("action")
        }
    }
}

impl Job {
    /// The question that waits in the journal, if nobody has answered it and the task has not ended.
    pub fn waits(&self) -> Option<&Parked> {
        self.parked
            .as_ref()
            .filter(|p| p.decision.is_none() && !terminal(&self.status))
    }

    /// Whether a restart leaves the task as it is: its question waits in the journal, or it is a finished
    /// change whose answer is on file and whose end is still to be written. No program is behind either.
    pub fn rests(&self) -> bool {
        self.waits().is_some()
            || (!terminal(&self.status) && self.parked.as_ref().is_some_and(|p| !p.asleep()))
    }
}

/// One tool call as the journal recorded it: numbers and times. What was not recorded is `Null`.
#[derive(Debug, Clone)]
pub struct Call {
    id: JValue,
    from: JValue,
    to: JValue,
    failed: JValue,
    files: JValue,
    lines: JValue,
}

#[derive(Debug, Clone)]
pub struct Authority {
    pub revision: JValue,
    pub stages: Vec<JValue>,
    pub lifecycle: JValue,
}

/// A journal's state on disk.
#[derive(Debug)]
pub enum Loaded {
    /// No such file, or no event in it.
    Absent,
    Job(Box<Job>),
    /// Damaged. `kind` and `project` are its first line's, when that line can be read.
    Unreadable {
        kind: Option<String>,
        project: Option<String>,
    },
}

/// `/^[0-9a-f-]{36}$/`, core's job id.
pub fn valid_id(id: &str) -> bool {
    id.len() == 36
        && id
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b) || b == b'-')
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Stamp(u64, Option<SystemTime>, u64);

fn stamp_of(m: &fs::Metadata) -> Stamp {
    #[cfg(unix)]
    let ino = std::os::unix::fs::MetadataExt::ino(m);
    #[cfg(not(unix))]
    let ino = 0;
    Stamp(m.len(), m.modified().ok(), ino)
}

/// A file as [`list`] remembers it. The time of its last change of any kind counts too, which nobody can
/// set back, so a file written over at the same length and with its old date is a changed one.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Identity(Stamp, u64, i64, i64);

fn identity_of(m: &fs::Metadata) -> Option<Identity> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        Some(Identity(stamp_of(m), m.dev(), m.ctime(), m.ctime_nsec()))
    }
    #[cfg(not(unix))]
    {
        let _ = m;
        None
    }
}

/// A file changed less than this ago is not remembered: a second change within one tick of the file
/// system's clock would look like the first.
const AT_REST: Duration = Duration::from_secs(2);

fn at_rest(i: &Identity) -> bool {
    let now = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap_or_default();
    let changed = Duration::from_secs(u64::try_from(i.2).unwrap_or(u64::MAX));
    // One second more, for the part of a second left out here.
    now.checked_sub(changed)
        .is_some_and(|age| age > AT_REST + Duration::from_secs(1))
}

/// What [`list`] remembers of a journal it has read: every ended task of a listed kind, in the form it is
/// handed out, by directory and id. Only for as long as the file is the same one, unchanged.
type Kept = HashMap<String, (Identity, Arc<Job>)>;

fn kept() -> &'static Mutex<HashMap<PathBuf, Kept>> {
    static KEPT: OnceLock<Mutex<HashMap<PathBuf, Kept>>> = OnceLock::new();
    KEPT.get_or_init(Mutex::default)
}

/// The most account directories remembered at once.
const KEPT_DIRS: usize = 64;

/// How much of an over-size journal is read to learn whose it is: the first line is its `job.created`.
const OWNER_HEAD_BYTES: u64 = 1024 * 1024;

enum Bytes {
    Absent,
    Refused,
    /// A regular file past [`MAX_JOURNAL_BYTES`]: refused whole, but its head is kept for the owner.
    TooBig(Vec<u8>),
    Read(Vec<u8>, Stamp),
}

/// Where a test may swap the file under a read (see [`read_settled_with`]).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Stage {
    /// After the check, before the open.
    BeforeOpen,
    /// After the bytes were read, before the closing check.
    AfterRead,
}

/// Opens without following a link, so a path swapped for a symlink reads nothing.
fn open_plain(path: &Path) -> std::io::Result<fs::File> {
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW);
    }
    options.open(path)
}

/// Both are the same regular file: not a link, and on unix the same device and inode.
fn same_regular_file(a: &fs::Metadata, b: &fs::Metadata) -> bool {
    if !a.file_type().is_file() || !b.file_type().is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        a.dev() == b.dev() && a.ino() == b.ino()
    }
    #[cfg(not(unix))]
    {
        true
    }
}

/// The head of an over-size journal. Only the regular file that was checked is read: a swap for a
/// link, or a swap and swap back, since the check reads nothing.
fn too_big(path: &Path, before: &fs::Metadata, hook: &mut dyn FnMut(Stage)) -> Bytes {
    let mut head = Vec::new();
    hook(Stage::BeforeOpen);
    let read = open_plain(path).and_then(|f| {
        let opened = f.metadata()?;
        if !same_regular_file(before, &opened)
            || !same_regular_file(&opened, &fs::symlink_metadata(path)?)
        {
            return Err(std::io::Error::other("the journal changed under the read"));
        }
        f.take(OWNER_HEAD_BYTES).read_to_end(&mut head)?;
        Ok(())
    });
    match read {
        Ok(()) => Bytes::TooBig(head),
        Err(_) => Bytes::Refused,
    }
}

/// One read of a regular file that nothing changed across, or the last read if it kept changing.
fn read_settled(path: &Path) -> Bytes {
    read_settled_with(path, &mut |_| {})
}

fn read_settled_with(path: &Path, hook: &mut dyn FnMut(Stage)) -> Bytes {
    let mut last = None;
    for attempt in 0..READ_ATTEMPTS {
        if attempt > 0 {
            std::thread::sleep(SETTLE);
        }
        let before = match fs::symlink_metadata(path) {
            Ok(m) if m.file_type().is_file() => m,
            Ok(_) => return Bytes::Refused,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Bytes::Absent,
            Err(_) => return Bytes::Refused,
        };
        if before.len() > MAX_JOURNAL_BYTES {
            return too_big(path, &before, hook);
        }
        let mut raw = Vec::new();
        hook(Stage::BeforeOpen);
        let read = open_plain(path).and_then(|mut f| {
            if !same_regular_file(&before, &f.metadata()?) {
                return Ok(None);
            }
            (&mut f).take(MAX_JOURNAL_BYTES + 1).read_to_end(&mut raw)?;
            hook(Stage::AfterRead);
            fs::symlink_metadata(path).map(Some)
        });
        let after = match read {
            Ok(Some(m)) => m,
            // Not the file that was checked (replaced under the read): read again.
            Ok(None) => continue,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Bytes::Absent,
            Err(_) => return Bytes::Refused,
        };
        // Whatever was read must have come from the file that was checked, never a link swapped in.
        if !after.file_type().is_file() {
            return Bytes::Refused;
        }
        if !same_regular_file(&before, &after) {
            continue;
        }
        if raw.len() as u64 > MAX_JOURNAL_BYTES {
            raw.truncate(OWNER_HEAD_BYTES as usize);
            return Bytes::TooBig(raw);
        }
        let stamp = stamp_of(&after);
        if stamp_of(&before) == stamp {
            return Bytes::Read(raw, stamp);
        }
        last = Some((raw, stamp));
    }
    last.map_or(Bytes::Refused, |(raw, stamp)| Bytes::Read(raw, stamp))
}

enum Parsed {
    Rows(Vec<JValue>),
    /// A chained journal with a last line that is not whole yet, or a line that does not parse.
    Damaged,
}

fn chain_hash(row: &JValue) -> bool {
    row.get("hash").truthy()
}

/// jobs.cjs `readJournal`, after the read.
fn parse_rows(id: &str, raw: &[u8]) -> Parsed {
    parse_rows_forced(id, raw, &|_| false)
}

/// [`parse_rows`] for a store that also chains by policy: `forced(first row)` is jobs.cjs's
/// `durable && (!kinds || kinds.includes(rows[0]?.data?.kind))` (crate::task_store).
pub(crate) fn parse_rows_with(
    id: &str,
    raw: &[u8],
    forced: &dyn Fn(Option<&JValue>) -> bool,
) -> Option<Vec<JValue>> {
    match parse_rows_forced(id, raw, forced) {
        Parsed::Rows(rows) => Some(rows),
        Parsed::Damaged => None,
    }
}

fn parse_rows_forced(id: &str, raw: &[u8], forced: &dyn Fn(Option<&JValue>) -> bool) -> Parsed {
    let text = String::from_utf8_lossy(raw);
    let lines: Vec<&str> = text.split('\n').filter(|l| !l.is_empty()).collect();
    let mut rows = Vec::with_capacity(lines.len());
    let count = lines.len();
    for (i, line) in lines.into_iter().enumerate() {
        match wtf16::parse(line) {
            Ok(row) => rows.push(row),
            Err(_) => {
                let chained = rows.first().is_some_and(chain_hash) || forced(rows.first());
                if i + 1 == count && !chained {
                    break;
                }
                return Parsed::Damaged;
            }
        }
    }
    // Node reads a property of each row, and a null row throws there. A row that is not an object
    // has no event in it either way, so any such row is damage.
    if rows.iter().any(|r| !r.is_object()) {
        return Parsed::Damaged;
    }
    let mut previous = JValue::Null;
    let any_first = rows.first().is_some_and(chain_hash) || forced(rows.first());
    for (i, row) in rows.iter().enumerate() {
        if !(any_first || chain_hash(row)) {
            continue;
        }
        let JValue::Obj(items) = row else {
            return Parsed::Damaged;
        };
        let hash = row.get("hash").clone();
        let payload = JValue::Obj(items.iter().filter(|(k, _)| k != "hash").cloned().collect());
        let Some(text) = wtf16::stringify(&payload) else {
            return Parsed::Damaged;
        };
        let digest: String = Sha256::digest(text.as_bytes())
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        if row.get("job").as_str() != Some(id)
            || row.get("seq").as_num() != Some((i + 1) as f64)
            || *row.get("previous") != previous
            || hash.as_str() != Some(&digest)
        {
            return Parsed::Damaged;
        }
        previous = hash;
    }
    Parsed::Rows(rows)
}

/// What the first complete line says, for a journal whose whole cannot be read.
fn first_line_owner(raw: &[u8]) -> (Option<String>, Option<String>) {
    let text = String::from_utf8_lossy(raw);
    let Some(first) = text.split('\n').find(|l| !l.is_empty()) else {
        return (None, None);
    };
    let Ok(row) = wtf16::parse(first) else {
        return (None, None);
    };
    if row.get("type").as_str() != Some("job.created") {
        return (None, None);
    }
    let data = row.get("data");
    (
        data.get("kind").as_str().map(str::to_owned),
        data.get("projectId").as_str().map(str::to_owned),
    )
}

/// The kind in a journal's first line, when that line is a whole `job.created` near the start. Read
/// without the rest of the file: a kind never changes.
fn kind_at_a_glance(path: &Path) -> Option<String> {
    let checked = fs::symlink_metadata(path).ok()?;
    let file = open_plain(path).ok()?;
    if !same_regular_file(&checked, &file.metadata().ok()?) {
        return None;
    }
    let mut head = Vec::new();
    file.take(GLANCE_BYTES).read_to_end(&mut head).ok()?;
    let end = head.iter().position(|b| *b == b'\n')?;
    first_line_owner(head.get(..end)?).0
}

const GLANCE_BYTES: u64 = 16 * 1024;

#[cfg(test)]
thread_local! {
    /// How many whole journals this thread has read.
    static WHOLE_READS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Loads one journal, stable against a concurrent append.
pub fn load(path: &Path, id: &str) -> Loaded {
    #[cfg(test)]
    WHOLE_READS.with(|n| n.set(n.get() + 1));
    let mut last_raw = Vec::new();
    for attempt in 0..READ_ATTEMPTS {
        if attempt > 0 {
            std::thread::sleep(SETTLE);
        }
        let (raw, stamp) = match read_settled(path) {
            Bytes::Absent => return Loaded::Absent,
            Bytes::Refused => {
                return Loaded::Unreadable {
                    kind: None,
                    project: None,
                }
            }
            Bytes::TooBig(head) => {
                let (kind, project) = first_line_owner(&head);
                return Loaded::Unreadable { kind, project };
            }
            Bytes::Read(raw, stamp) => (raw, stamp),
        };
        if let Parsed::Rows(rows) = parse_rows(id, &raw) {
            if rows.is_empty() {
                return Loaded::Absent;
            }
            return Loaded::Job(Box::new(derive(&rows)));
        }
        last_raw = raw;
        // Damaged: judged only once the file is at rest. If it has not moved, this is what is on disk.
        std::thread::sleep(SETTLE);
        match fs::symlink_metadata(path) {
            Ok(m) if stamp_of(&m) == stamp => break,
            Ok(_) => {}
            Err(_) => return Loaded::Absent,
        }
    }
    let (kind, project) = first_line_owner(&last_raw);
    Loaded::Unreadable { kind, project }
}

fn jobs_dir(data_dir: &Path, user: &str) -> Result<PathBuf, store::StoreError> {
    Ok(store::user_dir(data_dir, user)?.join("jobs"))
}

/// One task of [`get`].
pub enum Found {
    Task(Box<Job>),
    Unreadable,
    Missing,
}

/// jobs.cjs `get`, scoped as core's `owned`: another kind or project is simply not there.
pub fn get(
    data_dir: &Path,
    user: &str,
    surface: Surface,
    project: &str,
    id: &str,
) -> Result<Found, store::StoreError> {
    if !valid_id(id) {
        return Ok(Found::Missing);
    }
    let path = jobs_dir(data_dir, user)?.join(format!("{id}.jsonl"));
    Ok(match load(&path, id) {
        Loaded::Absent => Found::Missing,
        // A damaged task of another kind or project is not this project's: as absent as a sound one.
        Loaded::Unreadable { kind, project: own } => {
            let other = kind.as_deref().is_some_and(|k| k != surface.kind())
                || own.as_deref().is_some_and(|p| p != project);
            if other {
                Found::Missing
            } else {
                Found::Unreadable
            }
        }
        Loaded::Job(job) => {
            if job.kind.as_str() == Some(surface.kind()) && job.project_id.as_str() == Some(project)
            {
                Found::Task(job)
            } else {
                Found::Missing
            }
        }
    })
}

fn stub(id: &str) -> Job {
    Job {
        id: JValue::Str(id.to_owned()),
        status: JValue::Str("unreadable".into()),
        ..empty_job()
    }
}

/// jobs.cjs `list({ projectId, kind })`, newest first. `project` of `None` is every project;
/// `active` keeps only tasks that have not ended, and never lists an unreadable one (core's active
/// list filters on a project id such a task does not have).
///
/// The page asks every few seconds while a task runs, so an ended task is read once and then remembered
/// while its file stays as it is ([`Kept`]), and a journal of another kind is not read past its first
/// line (noevia#4688).
pub fn list(
    data_dir: &Path,
    user: &str,
    surface: Surface,
    project: Option<&str>,
    active: bool,
) -> Result<Vec<Job>, store::StoreError> {
    let dir = jobs_dir(data_dir, user)?;
    let plain = fs::symlink_metadata(&dir).is_ok_and(|m| m.file_type().is_dir());
    let Some(entries) = plain.then(|| fs::read_dir(&dir).ok()).flatten() else {
        return Ok(Vec::new());
    };
    let before = kept()
        .lock()
        .ok()
        .and_then(|k| k.get(&dir).cloned())
        .unwrap_or_default();
    let mut now_kept = Kept::new();
    let mut out = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(id) = name.to_str().and_then(|n| n.strip_suffix(".jsonl")) else {
            continue;
        };
        if !valid_id(id) {
            continue;
        }
        let path = entry.path();
        let identity = || {
            let meta = fs::symlink_metadata(&path).ok()?;
            meta.file_type()
                .is_file()
                .then(|| identity_of(&meta))
                .flatten()
        };
        let wanted = |job: &Job| {
            job.kind.as_str() == Some(surface.kind())
                && project.is_none_or(|want| job.project_id.as_str() == Some(want))
                && (!active || !terminal(&job.status))
        };
        let is = identity();
        if let (Some(is), Some((was, job))) = (is, before.get(id)) {
            if is == *was {
                if wanted(job) {
                    out.push(Job::clone(job));
                }
                now_kept.insert(id.to_owned(), (is, Arc::clone(job)));
                continue;
            }
        }
        if kind_at_a_glance(&path).is_some_and(|k| k != surface.kind()) {
            continue;
        }
        match load(&path, id) {
            Loaded::Absent => {}
            Loaded::Unreadable { kind, project: own } => {
                let kind_ok = kind.as_deref().is_none_or(|k| k == surface.kind());
                let project_ok = own
                    .as_deref()
                    .is_none_or(|p| project.is_none_or(|want| want == p));
                if !active && kind_ok && project_ok {
                    out.push(stub(id));
                }
            }
            Loaded::Job(job) => {
                if wanted(&job) {
                    out.push(Job::clone(&job));
                }
                // Remembered only when nothing touched the file from before the read until now.
                let settled = is.filter(|i| at_rest(i) && identity() == Some(*i));
                if let Some(is) = settled.filter(|_| terminal(&job.status)) {
                    now_kept.insert(id.to_owned(), (is, Arc::from(job)));
                }
            }
        }
    }
    if let Ok(mut all) = kept().lock() {
        // The other kinds this directory holds stay; what is gone from it goes.
        for (id, (is, job)) in before {
            if job.kind.as_str() != Some(surface.kind()) && dir.join(format!("{id}.jsonl")).exists()
            {
                now_kept.entry(id).or_insert((is, job));
            }
        }
        if !all.contains_key(&dir) && all.len() >= KEPT_DIRS {
            all.clear();
        }
        all.insert(dir, now_kept);
    }
    let created = |j: &Job| j.created_at.as_num().unwrap_or(0.0);
    out.sort_by(|a, b| {
        created(b)
            .total_cmp(&created(a))
            .then_with(|| a.id.as_str().cmp(&b.id.as_str()))
    });
    Ok(out)
}

/// Whether a task with this status has ended.
pub fn terminal(status: &JValue) -> bool {
    matches!(
        status.as_str(),
        Some("completed" | "failed" | "cancelled" | "interrupted")
    )
}

fn empty_job() -> Job {
    Job {
        id: JValue::Undefined,
        kind: JValue::Undefined,
        project_id: JValue::Undefined,
        capabilities: JValue::Undefined,
        request: JValue::Undefined,
        status: JValue::Undefined,
        stage: JValue::Undefined,
        steps: Vec::new(),
        work: Vec::new(),
        artifacts: Vec::new(),
        plan: JValue::Undefined,
        assistant_output: JValue::Undefined,
        checkpoint: JValue::Undefined,
        uncertain: Vec::new(),
        result: JValue::Undefined,
        error: JValue::Undefined,
        cause: JValue::Undefined,
        needs_reconcile: false,
        created_at: JValue::Undefined,
        updated_at: JValue::Undefined,
        review: None,
        authoritative: None,
        parked: None,
    }
}

/// A number, or `Null` for anything else.
fn number(v: &JValue) -> JValue {
    v.as_num().map_or(JValue::Null, JValue::Num)
}

fn nullish_or(v: &JValue, or: JValue) -> JValue {
    if v.is_nullish() {
        or
    } else {
        v.clone()
    }
}

fn or_null(v: &JValue) -> JValue {
    if v.truthy() {
        v.clone()
    } else {
        JValue::Null
    }
}

fn obj(items: Vec<(&str, JValue)>) -> JValue {
    JValue::Obj(items.into_iter().map(|(k, v)| (k.to_owned(), v)).collect())
}

fn s(text: &str) -> JValue {
    JValue::Str(text.to_owned())
}

/// core jobs.cjs `clipUtf8`: `(clipped, whether anything was left out)`; a lone surrogate reads as U+FFFD.
pub(crate) fn clip_utf8(text: &str, max: usize) -> (String, bool) {
    let mut out = String::new();
    for c in text.chars() {
        let c = if wtf16::lone_unit(c).is_some() {
            '\u{FFFD}'
        } else {
            c
        };
        if out.len() + c.len_utf8() > max {
            return (out, true);
        }
        out.push(c);
    }
    (out, false)
}

/// core code-plan.cjs `boundCodePlan`: `{ subQuestions, truncated }`.
pub(crate) fn bound_code_plan(status: &str, data: &JValue) -> JValue {
    let entries: &[JValue] = match data.get("subQuestions") {
        JValue::Arr(a) => a,
        _ => &[],
    };
    let mut truncated =
        data.get("truncated") == &JValue::Bool(true) || entries.len() > MAX_CODE_PLAN_ENTRIES;
    let questions = entries
        .iter()
        .take(MAX_CODE_PLAN_ENTRIES)
        .map(|entry| {
            let original = if entry.is_nullish() {
                String::new()
            } else {
                to_js_string(entry).unwrap_or_default()
            };
            let (text, cut) = clip_utf8(&original, MAX_CODE_PLAN_ENTRY_BYTES);
            // code-plan.cjs: `text !== original`, which a lone surrogate read as U+FFFD makes true.
            truncated |= cut || text != original;
            JValue::Str(text)
        })
        .collect();
    obj(vec![
        ("status", s(status)),
        ("question", JValue::Null),
        ("subQuestions", JValue::Arr(questions)),
        ("truncated", JValue::Bool(truncated)),
    ])
}

fn to_review_js(v: &JValue) -> review_verdict::Js {
    use review_verdict::Js;
    let units = |text: &str| -> Vec<u16> {
        let mut out = Vec::with_capacity(text.len());
        for c in text.chars() {
            match wtf16::lone_unit(c) {
                Some(unit) => out.push(unit),
                None => {
                    let mut buf = [0u16; 2];
                    out.extend_from_slice(c.encode_utf16(&mut buf));
                }
            }
        }
        out
    };
    match v {
        JValue::Undefined => Js::Undefined,
        JValue::Null => Js::Null,
        JValue::Bool(b) => Js::Bool(*b),
        JValue::Num(n) => Js::Num(*n),
        JValue::Str(text) => Js::Str(units(text)),
        JValue::Arr(items) => Js::Arr(items.iter().map(to_review_js).collect()),
        JValue::Obj(items) => Js::Obj(
            items
                .iter()
                .map(|(k, val)| (units(k), to_review_js(val)))
                .collect(),
        ),
    }
}

/// core code-review-verdict.cjs `boundReviewEvent`; a fault keeps a failed review that names nothing.
pub(crate) fn bound_review(kind: &str, data: &JValue) -> JValue {
    let tag = review_verdict::Js::Str(kind.encode_utf16().collect());
    let bound = review_verdict::bound_review_event(&tag, &to_review_js(data)).ok();
    let parsed = bound.and_then(|event| {
        let mut out = Vec::new();
        review_verdict::event_json(&mut out, &event);
        wtf16::parse(&String::from_utf8_lossy(&out)).ok()
    });
    parsed.unwrap_or_else(|| {
        obj(vec![
            ("status", s("failed")),
            ("reviewer", s("planner")),
            ("baseSha", JValue::Null),
            ("headSha", JValue::Null),
            ("code", s("invalid")),
            ("reason", s("The recorded verdict could not be read.")),
        ])
    })
}

/// core task-lifecycle.cjs `foldInput`: only what the fold reads, then the shared Rust fold.
fn lifecycle_state(rows: &[JValue], authoritative: bool) -> JValue {
    match fold_lifecycle(rows, authoritative) {
        Some(Ok(state)) => s(state.name()),
        _ => JValue::Null,
    }
}

/// core task-lifecycle.cjs `foldEvents(rows, INITIAL_STATE, { authoritative })` over a journal's
/// rows: the state, or what the fold throws; `None` when the port refuses the input (the JS
/// confirmation's `impl_refused`).
pub(crate) fn fold_lifecycle(
    rows: &[JValue],
    authoritative: bool,
) -> Option<task_lifecycle::Outcome> {
    let mut input = Vec::new();
    for row in rows {
        let Some(kind) = row.get("type").as_str() else {
            continue;
        };
        let fields: &[&str] = match kind {
            "task.stage" => &["to", "from", "revision", "reportHash"],
            "task.revision" => &["n", "headSha", "planHash"],
            "progress" => &["stage"],
            "job.completed" | "job.failed" | "job.cancelled" | "job.interrupted" => &[],
            _ => continue,
        };
        let mut event = vec![("type", s(kind))];
        if !fields.is_empty() {
            let data = row.get("data");
            let kept = fields
                .iter()
                .filter(|f| !matches!(data.get(f), JValue::Undefined))
                .map(|f| ((*f).to_owned(), data.get(f).clone()))
                .collect();
            event.push(("data", JValue::Obj(kept)));
        }
        input.push(obj(event));
    }
    let text = wtf16::stringify(&JValue::Arr(input))?;
    let events = lifecycle_json::parse_utf8(text.as_bytes(), LIFECYCLE_DEPTH)?;
    let from = lifecycle_json::Value::Str(
        task_lifecycle::INITIAL_STATE
            .name()
            .encode_utf16()
            .collect(),
    );
    task_lifecycle::fold(&events, &from, authoritative).ok()
}

/// `a === b` on plain data: scalars by value (`NaN !== NaN`, `0 === -0`), an object or array is
/// never `===` to another decoded value (each JSON row decodes to fresh objects).
fn strict_eq(a: &JValue, b: &JValue) -> bool {
    match (a, b) {
        (JValue::Undefined, JValue::Undefined) | (JValue::Null, JValue::Null) => true,
        (JValue::Bool(x), JValue::Bool(y)) => x == y,
        (JValue::Num(x), JValue::Num(y)) => x == y,
        (JValue::Str(x), JValue::Str(y)) => x == y,
        _ => false,
    }
}

/// jobs.cjs `derive`: the fold over one whole journal.
pub fn derive(rows: &[JValue]) -> Job {
    let authoritative = rows
        .iter()
        .any(|r| matches!(r.get("type").as_str(), Some("task.stage" | "task.revision")));
    let mut job = Job {
        id: JValue::Null,
        kind: JValue::Null,
        project_id: JValue::Null,
        capabilities: JValue::Arr(Vec::new()),
        status: s("queued"),
        stage: JValue::Null,
        plan: JValue::Null,
        assistant_output: JValue::Null,
        checkpoint: JValue::Null,
        result: JValue::Null,
        error: JValue::Null,
        created_at: JValue::Null,
        updated_at: JValue::Null,
        ..empty_job()
    };
    let mut revision = JValue::Null;
    let mut revision_n = 0.0;
    let mut stages = Vec::new();
    let mut steady = true;
    let empty = JValue::Obj(Vec::new());
    for e in rows {
        let at = e.get("at");
        let d = if e.get("data").truthy() {
            e.get("data")
        } else {
            &empty
        };
        job.updated_at = at.clone();
        if let JValue::Str(_) = d.get("request") {
            if matches!(e.get("type").as_str(), Some("job.started" | "job.failed")) {
                job.request = d.get("request").clone();
            }
        }
        let Some(kind) = e.get("type").as_str() else {
            continue;
        };
        match kind {
            "job.created" => {
                job.id = e.get("job").clone();
                job.kind = d.get("kind").clone();
                job.project_id = nullish_or(d.get("projectId"), JValue::Null);
                job.capabilities = if d.get("capabilities").truthy() {
                    d.get("capabilities").clone()
                } else {
                    JValue::Arr(Vec::new())
                };
                job.created_at = at.clone();
            }
            "job.started" => job.status = s("running"),
            "progress" => job.stage = nullish_or(d.get("stage"), job.stage.clone()),
            "step.started" => job.steps.push(obj(vec![
                ("id", d.get("id").clone()),
                ("title", d.get("title").clone()),
                ("status", s("running")),
            ])),
            "step.completed" => {
                let id = d.get("id");
                let running = |x: &&mut JValue| {
                    strict_eq(x.get("id"), id) && x.get("status").as_str() == Some("running")
                };
                let found = if authoritative {
                    job.steps.iter_mut().rev().find(running).is_some()
                } else {
                    false
                };
                let done = if d.get("failed").truthy() {
                    "failed"
                } else {
                    "completed"
                };
                let step = if found {
                    job.steps.iter_mut().rev().find(running)
                } else {
                    job.steps.iter_mut().find(|x| strict_eq(x.get("id"), id))
                };
                if let Some(JValue::Obj(items)) = step {
                    wtf16::set(items, "status", s(done));
                }
            }
            "approval.requested" => {
                job.status = s("waiting_approval");
                let own = job.kind.as_str() == Some("code") && d.get("parked").is_object();
                job.parked = own.then(|| Parked {
                    row: d.clone(),
                    decision: None,
                });
            }
            "approval.decided" => {
                if let Some(parked) = job.parked.as_mut().filter(|p| p.decision.is_none()) {
                    if parked.answered_by(d) {
                        parked.decision = d.get("decision").as_str().map(str::to_owned);
                    }
                }
                // Somebody else's answer does not end this wait.
                if !terminal(&job.status) && job.waits().is_none() {
                    job.status = s("running");
                }
            }
            "tool.uncertain" => job.uncertain.push(d.clone()),
            "tool.started" => job.work.push(Call {
                id: d.get("id").clone(),
                from: number(at),
                to: JValue::Null,
                failed: JValue::Null,
                files: JValue::Null,
                lines: JValue::Null,
            }),
            // An end without an id is a file read or written through the app's own door, not a call.
            "tool.completed" if d.get("id").truthy() => {
                let open = |c: &&mut Call| strict_eq(&c.id, d.get("id")) && c.to == JValue::Null;
                if let Some(call) = job.work.iter_mut().rev().find(open) {
                    call.to = number(at);
                    let wrong = d.get("exitCode").as_num().is_some_and(|n| n != 0.0);
                    call.failed = match d.get("failed") {
                        JValue::Bool(failed) => JValue::Bool(*failed || wrong),
                        _ if wrong => JValue::Bool(true),
                        _ => JValue::Null,
                    };
                    call.files = number(d.get("files"));
                    call.lines = number(d.get("lines"));
                }
            }
            "artifact.created" => job.artifacts.push(d.clone()),
            "plan.proposed" | "plan.edited" if job.kind.as_str() == Some("code") => {
                job.plan = bound_code_plan(kind.strip_prefix("plan.").unwrap_or(kind), d);
            }
            "plan.skipped" if job.kind.as_str() == Some("code") => {
                job.plan = bound_code_plan("skipped", &empty);
            }
            "assistant.output" => {
                let (previous, was_cut) = match &job.assistant_output {
                    JValue::Obj(_) => (
                        job.assistant_output
                            .get("text")
                            .as_str()
                            .unwrap_or("")
                            .to_owned(),
                        job.assistant_output.get("truncated") == &JValue::Bool(true),
                    ),
                    _ => (String::new(), false),
                };
                let incoming = d.get("text").as_str().unwrap_or("");
                let remaining = MAX_ASSISTANT_OUTPUT_BYTES.saturating_sub(previous.len());
                let (text, cut) = if was_cut {
                    (String::new(), !incoming.is_empty())
                } else {
                    clip_utf8(incoming, remaining)
                };
                let marked = d.get("truncated") == &JValue::Bool(true);
                if !text.is_empty() || marked || !previous.is_empty() {
                    job.assistant_output = obj(vec![
                        ("text", JValue::Str(format!("{previous}{text}"))),
                        ("truncated", JValue::Bool(was_cut || marked || cut)),
                    ]);
                }
            }
            "checkpoint.created" => job.checkpoint = d.clone(),
            "review.requested" | "review.completed" | "review.failed" => {
                job.review = Some(bound_review(kind, d));
            }
            "task.stage" => {
                if d.get("revision").as_num() != Some(revision_n) {
                    steady = false;
                }
                let mut stage = vec![
                    ("from", nullish_or(d.get("from"), JValue::Null)),
                    ("to", nullish_or(d.get("to"), JValue::Null)),
                    ("revision", nullish_or(d.get("revision"), JValue::Num(0.0))),
                    ("reason", nullish_or(d.get("reason"), JValue::Null)),
                ];
                if d.get("reportHash").truthy() {
                    stage.push(("reportHash", d.get("reportHash").clone()));
                }
                stage.push(("at", at.clone()));
                stages.push(obj(stage));
            }
            "task.revision" => {
                if d.get("n").as_num() != Some(revision_n + 1.0) {
                    steady = false;
                }
                revision_n = d.get("n").as_num().unwrap_or(0.0);
                revision = obj(vec![
                    ("n", d.get("n").clone()),
                    ("headSha", nullish_or(d.get("headSha"), JValue::Null)),
                    ("planHash", nullish_or(d.get("planHash"), JValue::Null)),
                    ("at", at.clone()),
                ]);
            }
            "job.completed" => {
                job.status = s("completed");
                job.result = nullish_or(d.get("result"), JValue::Null);
            }
            "job.failed" => {
                job.status = s("failed");
                job.error = nullish_or(d.get("error"), s("failed"));
                job.cause = d.get("cause").clone();
                job.result = nullish_or(d.get("result"), JValue::Null);
            }
            "job.cancelled" => {
                job.status = s("cancelled");
                job.result = nullish_or(d.get("result"), JValue::Null);
            }
            "job.interrupted" => {
                job.status = s("interrupted");
                job.error = nullish_or(d.get("reason"), s("interrupted"));
                job.needs_reconcile = d.get("needsReconcile") == &JValue::Bool(true);
            }
            _ => {}
        }
    }
    if authoritative {
        job.authoritative = Some(Authority {
            revision,
            stages,
            lifecycle: if steady {
                lifecycle_state(rows, true)
            } else {
                JValue::Null
            },
        });
    }
    job
}

fn network_reports(job: &Job) -> Option<JValue> {
    let reports: Vec<JValue> = job
        .artifacts
        .iter()
        .filter(|a| a.get("kind").as_str() == Some("native-network-report"))
        .map(|a| a.get("network").clone())
        .collect();
    if reports.is_empty() {
        return None;
    }
    let skip = reports.len().saturating_sub(MAX_NETWORK_REPORTS);
    Some(JValue::Arr(reports.into_iter().skip(skip).collect()))
}

fn view_tests(a: &JValue) -> JValue {
    let tail = a.get("tail").as_str().unwrap_or("");
    let over = tail.len() > MAX_TAIL_VIEW;
    let shown = if over {
        let from = tail.len() - MAX_TAIL_VIEW;
        String::from_utf8_lossy(tail.as_bytes().get(from..).unwrap_or(&[])).into_owned()
    } else {
        tail.to_owned()
    };
    let whole = |v: &JValue| {
        v.as_num()
            .is_some_and(|n| n.fract() == 0.0 && n.abs() <= 9e15)
    };
    obj(vec![
        (
            "passed",
            JValue::Bool(a.get("passed") == &JValue::Bool(true)),
        ),
        (
            "exitCode",
            if whole(a.get("exitCode")) {
                a.get("exitCode").clone()
            } else {
                JValue::Null
            },
        ),
        ("signal", a.get("signal").as_str().map_or(JValue::Null, s)),
        (
            "timedOut",
            JValue::Bool(a.get("timedOut") == &JValue::Bool(true)),
        ),
        ("headSha", a.get("headSha").as_str().map_or(JValue::Null, s)),
        (
            "durationMs",
            if a.get("durationMs").as_num().is_some() {
                a.get("durationMs").clone()
            } else {
                JValue::Null
            },
        ),
        ("tail", JValue::Str(shown)),
        (
            "truncated",
            JValue::Bool(a.get("truncated") == &JValue::Bool(true) || over),
        ),
    ])
}

/// core auditor-report.cjs `pipelineView`.
fn pipeline_view(job: &Job, stages: &[JValue]) -> Option<JValue> {
    let meta = job
        .artifacts
        .iter()
        .find(|a| a.get("kind").as_str() == Some("pipeline"))?;
    let mut revisions: Vec<(f64, Vec<(&str, JValue)>)> = Vec::new();
    fn at<'a>(
        list: &'a mut Vec<(f64, Vec<(&'static str, JValue)>)>,
        n: f64,
    ) -> &'a mut Vec<(&'static str, JValue)> {
        let index = list.iter().position(|(r, _)| *r == n).unwrap_or_else(|| {
            list.push((
                n,
                vec![
                    ("revision", JValue::Num(n)),
                    ("headSha", JValue::Null),
                    ("baseSha", JValue::Null),
                    ("planHash", JValue::Null),
                    ("tests", JValue::Null),
                    ("review", JValue::Null),
                    ("completeness", JValue::Null),
                ],
            ));
            list.len() - 1
        });
        match list.get_mut(index) {
            Some(entry) => &mut entry.1,
            None => unreachable!("just found or pushed"),
        }
    }
    fn put(fields: &mut [(&'static str, JValue)], key: &str, value: JValue) {
        if let Some(slot) = fields.iter_mut().find(|(k, _)| *k == key) {
            slot.1 = value;
        }
    }
    let nullish = |v: &JValue| nullish_or(v, JValue::Null);
    let (mut plan, mut audit) = (JValue::Null, JValue::Null);
    for a in &job.artifacts {
        let Some(n) = a.get("revision").as_num().filter(|n| n.fract() == 0.0) else {
            continue;
        };
        match a.get("kind").as_str() {
            Some("plan") => {
                put(
                    at(&mut revisions, n),
                    "planHash",
                    nullish(a.get("planHash")),
                );
                plan = obj(vec![
                    ("planHash", nullish(a.get("planHash"))),
                    ("revision", JValue::Num(n)),
                    ("plan", nullish(a.get("plan"))),
                ]);
            }
            Some("revision") => {
                let fields = at(&mut revisions, n);
                put(fields, "headSha", nullish(a.get("headSha")));
                put(fields, "baseSha", nullish(a.get("baseSha")));
            }
            Some("test-report") => put(at(&mut revisions, n), "tests", view_tests(a)),
            Some("review-verdict") => put(
                at(&mut revisions, n),
                "review",
                obj(vec![
                    ("verdict", a.get("verdict").clone()),
                    ("summary", nullish_or(a.get("summary"), s(""))),
                    (
                        "findings",
                        if matches!(a.get("findings"), JValue::Arr(_)) {
                            a.get("findings").clone()
                        } else {
                            JValue::Arr(Vec::new())
                        },
                    ),
                    ("headSha", nullish(a.get("headSha"))),
                ]),
            ),
            Some("audit-report") => {
                audit = obj(vec![
                    ("revision", JValue::Num(n)),
                    ("headSha", nullish(a.get("headSha"))),
                    ("overall", a.get("overall").clone()),
                    (
                        "checks",
                        if a.get("checks").truthy() {
                            a.get("checks").clone()
                        } else {
                            JValue::Arr(Vec::new())
                        },
                    ),
                    (
                        "evidence",
                        if a.get("evidence").truthy() {
                            a.get("evidence").clone()
                        } else {
                            JValue::Null
                        },
                    ),
                    ("writeUp", nullish(a.get("writeUp"))),
                ]);
            }
            _ => {}
        }
    }
    for stage in stages {
        if stage.get("to").as_str() == Some("reviewing") && stage.get("reportHash").truthy() {
            if let Some(n) = stage.get("revision").as_num() {
                if revisions.iter().any(|(r, _)| *r == n) {
                    put(
                        at(&mut revisions, n),
                        "completeness",
                        obj(vec![("reportHash", stage.get("reportHash").clone())]),
                    );
                }
            }
        }
    }
    revisions.retain(|(r, _)| *r > 0.0);
    revisions.sort_by(|a, b| a.0.total_cmp(&b.0));
    let evidence = revisions
        .into_iter()
        .map(|(_, fields)| obj(fields))
        .collect();
    let max_loops = meta.get("maxLoops");
    Some(obj(vec![
        (
            "maxLoops",
            if max_loops.as_num().is_some_and(|n| n.fract() == 0.0) {
                max_loops.clone()
            } else {
                JValue::Null
            },
        ),
        (
            "merge",
            JValue::Bool(meta.get("merge") == &JValue::Bool(true)),
        ),
        ("plan", plan),
        ("evidence", JValue::Arr(evidence)),
        ("audit", audit),
    ]))
}

/// What a task is called in a line: the checkpoint's own title, or the start of its message for a task that
/// ended before it had one.
fn title_of(job: &Job) -> JValue {
    match (job.checkpoint.get("task"), job.request.as_str()) {
        (title, _) if title.truthy() => title.clone(),
        (_, Some(request)) if !request.is_empty() => JValue::Str(wtf16::slice(request, 120)),
        _ => JValue::Null,
    }
}

/// core code-service.cjs `view`; `approval` is Node's waiting card for this task, or null.
pub fn code_view(job: &Job, approval: &JValue) -> JValue {
    let cp = &job.checkpoint;
    let mut v = vec![
        ("id", job.id.clone()),
        ("status", job.status.clone()),
        ("stage", job.stage.clone()),
        ("error", job.error.clone()),
        ("task", title_of(job)),
        ("branch", or_null(cp.get("branch"))),
        ("baseSha", or_null(cp.get("baseSha"))),
        ("headSha", or_null(cp.get("headSha"))),
        ("meta", or_null(cp.get("meta"))),
        ("identityHash", or_null(cp.get("identityHash"))),
        ("createdAt", job.created_at.clone()),
        ("updatedAt", job.updated_at.clone()),
        ("capabilities", job.capabilities.clone()),
        ("steps", steps_of(job)),
        ("plan", job.plan.clone()),
        ("assistantOutput", job.assistant_output.clone()),
        ("approval", approval.clone()),
        ("result", or_null(&job.result)),
    ];
    if job.needs_reconcile {
        v.push(("needsReconcile", JValue::Bool(true)));
    }
    if let Some(network) = network_reports(job) {
        v.push(("network", network));
    }
    if let Some(review) = &job.review {
        v.push(("review", review.clone()));
    }
    if let Some(auth) = &job.authoritative {
        v.push(("lifecycle", auth.lifecycle.clone()));
        v.push(("revision", auth.revision.clone()));
        v.push(("stages", JValue::Arr(auth.stages.clone())));
        if let Some(pipeline) = pipeline_view(job, &auth.stages) {
            v.push(("pipeline", pipeline));
        }
    }
    obj(v)
}

/// The `work` of one Code task's own answer: per tool call when it began and ended, whether it failed, and how
/// many files and lines it changed. Numbers, times and true/false only: no title, path, command or text. `total`
/// is the true number of calls; the newest [`MAX_WORK_STEPS`] are listed, oldest first.
pub fn work_view(job: &Job) -> JValue {
    let skip = job.work.len().saturating_sub(MAX_WORK_STEPS);
    let steps = job.work.iter().skip(skip).map(|c| {
        obj(vec![
            ("from", c.from.clone()),
            ("to", c.to.clone()),
            ("failed", c.failed.clone()),
            ("files", c.files.clone()),
            ("lines", c.lines.clone()),
        ])
    });
    obj(vec![
        ("total", JValue::Num(job.work.len() as f64)),
        ("steps", JValue::Arr(steps.collect())),
    ])
}

/// A stub (an unreadable journal) has no steps at all, as core's view of one has none.
fn steps_of(job: &Job) -> JValue {
    if job.status.as_str() == Some("unreadable") {
        JValue::Undefined
    } else {
        JValue::Arr(job.steps.clone())
    }
}

/// core browser-service.cjs `view`.
pub fn browser_view(job: &Job, approval: &JValue) -> JValue {
    let domains = job.checkpoint.get("domains");
    let mut v = vec![
        ("id", job.id.clone()),
        ("status", job.status.clone()),
        ("stage", job.stage.clone()),
        ("error", job.error.clone()),
        (
            "domains",
            if domains.truthy() {
                domains.clone()
            } else {
                JValue::Arr(Vec::new())
            },
        ),
        ("createdAt", job.created_at.clone()),
        ("updatedAt", job.updated_at.clone()),
        ("capabilities", job.capabilities.clone()),
        ("steps", steps_of(job)),
        ("approval", approval.clone()),
        ("result", or_null(&job.result)),
    ];
    if job.needs_reconcile {
        v.push(("needsReconcile", JValue::Bool(true)));
    }
    if let Some(network) = network_reports(job) {
        v.push(("network", network));
    }
    v.push(("uncertain", JValue::Arr(job.uncertain.clone())));
    obj(v)
}

/// The row of `GET /api/code/active` (core routes/code.cjs).
pub fn active_row(job: &Job, project_name: &JValue, approval: &JValue) -> JValue {
    let action = approval.get("action");
    obj(vec![
        ("id", job.id.clone()),
        ("projectId", job.project_id.clone()),
        ("projectName", project_name.clone()),
        ("title", title_of(job)),
        ("status", job.status.clone()),
        ("stage", job.stage.clone()),
        ("updatedAt", job.updated_at.clone()),
        ("approvalAction", or_null(action)),
    ])
}

/// core diary-extras.cjs `internalProject`: never named in the account-wide active list.
pub fn internal_project(id: &str) -> bool {
    crate::store::internal_project_id(id)
}

#[cfg(all(test, unix))]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod swap_tests {
    use super::*;
    use std::os::unix::fs::symlink;

    const BIG: u64 = MAX_JOURNAL_BYTES + 10;

    fn sparse(path: &Path, head: &str) {
        let f = fs::File::create(path).unwrap();
        std::io::Write::write_all(&mut &f, head.as_bytes()).unwrap();
        f.set_len(BIG).unwrap();
    }

    fn swap_for_link(path: &Path, target: &Path) {
        fs::remove_file(path).unwrap();
        symlink(target, path).unwrap();
    }

    #[test]
    fn a_file_swapped_for_a_link_to_a_big_file_after_the_check_reads_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("j.jsonl");
        let other = dir.path().join("other");
        sparse(&other, "{\"owner\":\"someone else\"}\n");
        fs::write(&path, "{\"small\":true}\n").unwrap();
        let out = read_settled_with(&path, &mut |stage| {
            if stage == Stage::BeforeOpen {
                swap_for_link(&path, &other);
            }
        });
        assert!(
            matches!(out, Bytes::Refused),
            "was a link, not the checked file"
        );
    }

    #[test]
    fn a_file_swapped_for_a_link_after_the_read_is_refused_not_taken_as_too_big() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("j.jsonl");
        let other = dir.path().join("other");
        sparse(&other, "{\"owner\":\"someone else\"}\n");
        fs::write(&path, "{\"small\":true}\n").unwrap();
        let out = read_settled_with(&path, &mut |stage| {
            if stage == Stage::AfterRead {
                swap_for_link(&path, &other);
            }
        });
        assert!(matches!(out, Bytes::Refused));
    }

    #[test]
    fn a_big_file_swapped_for_a_link_does_not_give_its_target_head_as_the_owner() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("j.jsonl");
        let other = dir.path().join("other");
        sparse(&path, "{\"owner\":\"mine\"}\n");
        sparse(&other, "{\"owner\":\"someone else\"}\n");
        let out = read_settled_with(&path, &mut |stage| {
            if stage == Stage::BeforeOpen {
                swap_for_link(&path, &other);
            }
        });
        assert!(matches!(out, Bytes::Refused));
    }

    #[test]
    fn a_big_file_parked_and_replaced_by_a_link_is_refused_and_reads_again_once_restored() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("j.jsonl");
        let other = dir.path().join("other");
        let parked = dir.path().join("parked");
        sparse(&path, "{\"owner\":\"mine\"}\n");
        sparse(&other, "{\"owner\":\"someone else\"}\n");
        // Open sees the link's target; a second regular file is back in place for the closing check.
        let out = read_settled_with(&path, &mut |stage| {
            if stage == Stage::BeforeOpen {
                fs::rename(&path, &parked).unwrap();
                symlink(&other, &path).unwrap();
            }
        });
        assert!(matches!(out, Bytes::Refused));
        fs::remove_file(&path).unwrap();
        fs::rename(&parked, &path).unwrap();
        assert!(
            matches!(read_settled(&path), Bytes::TooBig(h) if h.starts_with(b"{\"owner\":\"mine\"}"))
        );
    }

    #[test]
    fn an_unswapped_small_and_big_journal_still_read_as_before() {
        let dir = tempfile::tempdir().unwrap();
        let small = dir.path().join("s.jsonl");
        fs::write(&small, "a\nb\n").unwrap();
        assert!(matches!(read_settled(&small), Bytes::Read(raw, _) if raw == b"a\nb\n"));
        let big = dir.path().join("b.jsonl");
        sparse(&big, "head\n");
        assert!(matches!(read_settled(&big), Bytes::TooBig(h) if h.starts_with(b"head")));
        assert!(matches!(
            read_settled(&dir.path().join("none")),
            Bytes::Absent
        ));
    }
}

#[cfg(all(test, unix))]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod list_tests {
    use super::*;

    const USER: &str = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";

    fn id(n: usize) -> String {
        format!("00000000-0000-4000-8000-{n:012}")
    }

    fn write(dir: &Path, n: usize, kind: &str, end: Option<&str>) -> PathBuf {
        let id = id(n);
        let mut text = format!(
            r#"{{"job":"{id}","seq":1,"type":"job.created","at":{n},"data":{{"kind":"{kind}","projectId":"p{}","capabilities":[]}}}}"#,
            n % 2
        );
        text.push('\n');
        if let Some(result) = end {
            text.push_str(&format!(
                r#"{{"job":"{id}","seq":2,"type":"job.completed","at":9,"data":{{"result":"{result}"}}}}"#
            ));
            text.push('\n');
        }
        let path = dir.join(format!("{id}.jsonl"));
        fs::write(&path, text).unwrap();
        path
    }

    /// Ids and results, and how many whole journals were read for them.
    fn ask(data: &Path, project: Option<&str>, active: bool) -> (Vec<(String, String)>, usize) {
        WHOLE_READS.with(|n| n.set(0));
        let jobs = list(data, USER, Surface::Code, project, active).unwrap();
        let said = |v: &JValue| v.as_str().unwrap_or("-").to_owned();
        (
            jobs.iter()
                .map(|j| (said(&j.id), said(&j.result)))
                .collect(),
            WHOLE_READS.with(std::cell::Cell::get),
        )
    }

    fn wait_for_rest() {
        std::thread::sleep(AT_REST + Duration::from_millis(1100));
    }

    #[test]
    fn an_ended_task_is_read_once_and_another_kind_never() {
        let data = tempfile::tempdir().unwrap();
        let dir = jobs_dir(data.path(), USER).unwrap();
        fs::create_dir_all(&dir).unwrap();
        for n in 1..=3 {
            write(&dir, n, "code", Some("old"));
        }
        let running = write(&dir, 4, "code", None);
        write(&dir, 5, "deep_research", Some("old"));
        write(&dir, 6, "browser", Some("old"));
        wait_for_rest();
        let (first, reads) = ask(data.path(), None, false);
        assert_eq!(first.len(), 4);
        assert_eq!(reads, 4, "not the two of another kind");
        let (again, reads) = ask(data.path(), None, false);
        assert_eq!(again, first, "the same answer");
        assert_eq!(reads, 1, "only the one that has not ended");
        let (open, reads) = ask(data.path(), None, true);
        assert_eq!((open, reads), (vec![(id(4), "-".into())], 1));
        let (one, reads) = ask(data.path(), Some("p1"), false);
        assert_eq!(one, [(id(3), "old".into()), (id(1), "old".into())]);
        assert_eq!(reads, 1);
        // The browser's list is its own and does not make this one forget.
        assert_eq!(
            list(data.path(), USER, Surface::Browser, None, false)
                .unwrap()
                .len(),
            1
        );
        assert_eq!(ask(data.path(), None, false).1, 1);
        // The running one ends, one is taken away.
        write(&dir, 4, "code", Some("end"));
        fs::remove_file(dir.join(format!("{}.jsonl", id(2)))).unwrap();
        let (last, _) = ask(data.path(), None, false);
        assert_eq!(
            last,
            [
                (id(4), "end".into()),
                (id(3), "old".into()),
                (id(1), "old".into())
            ]
        );
        assert!(running.exists());
    }

    #[test]
    fn a_remembered_task_whose_file_changed_is_read_again() {
        let data = tempfile::tempdir().unwrap();
        let dir = jobs_dir(data.path(), USER).unwrap();
        fs::create_dir_all(&dir).unwrap();
        let path = write(&dir, 1, "code", Some("old"));
        wait_for_rest();
        for _ in 0..2 {
            assert_eq!(ask(data.path(), None, false).0[0].1, "old");
        }
        assert_eq!(ask(data.path(), None, false).1, 0, "remembered");
        // Written over in place: the same file, length and date.
        let was = fs::metadata(&path).unwrap();
        write(&dir, 1, "code", Some("new"));
        fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(was.modified().unwrap())
            .unwrap();
        assert_eq!(
            stamp_of(&fs::metadata(&path).unwrap()),
            stamp_of(&was),
            "size, date and number say nothing changed"
        );
        // Just changed, so it is not remembered yet either.
        for _ in 0..2 {
            let (jobs, reads) = ask(data.path(), None, false);
            assert_eq!((jobs[0].1.as_str(), reads), ("new", 1));
        }
    }
}
