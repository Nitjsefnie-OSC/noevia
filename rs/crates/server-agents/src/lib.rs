//! Agents S1 store (agents-backend PLAN.md sections 2 and 5): `UI_DATA_DIR/agents.db` (SQLite, WAL).
//!
//! Every row is keyed by `user_id`, and every read and write takes the user it acts for: a user never
//! reads or changes another user's row (an id of another user's row is "missing", which the routes
//! answer 404). The audit table is append-only and holds no message, mail or model text: only ids,
//! tool names, model ids and codes.
//!
//! S1 tables: `runs`, `run_events` (the run's step and tool log, in place of a jobs.cjs JSONL journal:
//! see [`Store::append_event`]), `feed_items`, `audit`, `agent_settings`, `agent_admin`. The S2
//! `routines`/`agents` and S4 `approvals_durable` tables are not created here.
//!
//! [`brief`]: the daily brief's strict JSON check (reject, never repair) and its facts-only fallback.
pub mod brief;
pub mod memory_identity;
pub mod waiting_room;
pub use memory_identity::{
    MemoryStoreError, NightConsolidationCommit, StoredLearnedTraitRow, StoredLiminalRow,
    StoredMemoryMeta, StoredMemorySnapshot, StoredMemoryTierRow, StoredSelfBeliefRow,
    TraitDecisionOutcome,
};

use rand_core::RngCore;
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use serde_json::{json, Value};
use std::path::Path;
use std::sync::Mutex;

/// The file in UI_DATA_DIR.
pub const FILE: &str = "agents.db";
/// The schema this build writes (`PRAGMA user_version`); a newer file is refused, never changed.
pub const SCHEMA: i64 = 4;
/// The one built-in agent of v1 (PLAN.md section 2: one per user, custom agents later).
pub const AGENT_ID: &str = "noevia";
pub const AGENT_NAME: &str = "Noevia agent";
/// PLAN.md section 6 Q4 defaults: 300K tokens a day per user, 50K per run, 600 s per run.
pub const DEFAULT_DAILY_TOKEN_CAP: i64 = 300_000;
pub const RUN_TOKEN_CAP: i64 = 50_000;
pub const DEFAULT_MAX_RUN_SECS: i64 = 600;
/// The admin's deployment-wide cap per UTC day, default: one user's default cap.
pub const DEFAULT_GLOBAL_TOKEN_CAP: i64 = 300_000;
/// The most any cap may be set to (bounds the settings PUTs).
pub const MAX_TOKEN_CAP: i64 = 10_000_000;
/// Prune: feed items older than this, and runs beyond the newest [`KEEP_RUNS`] of a user.
pub const KEEP_FEED_MS: i64 = 90 * 24 * 3600 * 1000;
pub const KEEP_RUNS: i64 = 200;
/// The audit action the runner writes each time a run starts warming a model up (`queued`, reason
/// `loading`). The newest one dates the `loading` row.
pub const WARM_UP_ACTION: &str = "model.warmup";
/// A warm-up ends within the runner's no-model bound (10 minutes). A `loading` row whose newest
/// warm-up is older than this was left by a front that died, and a newer run may end it.
pub const STALE_LOADING_MS: i64 = 15 * 60 * 1000;
/// Maximum age for a queued, never-started run to auto-resume across a restart (#3907).
/// Older waiting runs (such as tasks inside a restored backup) are interrupted with
/// [`STALE_BACKUP_REASON`] so the owner reviews and confirms them before running.
pub const STALE_RESUME_MAX_AGE_MS: i64 = 24 * 3600 * 1000;
/// `runs.reason` and `audit.detail_code` for a queued, never-started run held back from
/// auto-resume because it is at least [`STALE_RESUME_MAX_AGE_MS`] old (#3907).
pub const STALE_BACKUP_REASON: &str = "stale_backup";
const MAX_ALLOWED_USERS: usize = 64;

/// The run states (v2 `AgentTask.state` plus the three end states the UI adds; exact strings).
pub const STATES: &[&str] = &[
    "queued",
    "running",
    "needs-input",
    "done",
    "failed",
    "cancelled",
    "interrupted",
];
/// States in which a run holds the deployment's one run slot.
const ACTIVE: &str = "('queued','running','needs-input')";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// The file or its schema cannot be used (never its content).
    Unavailable,
    /// The file's schema is newer than this build.
    SchemaTooNew,
    /// A unique constraint failed (for example, duplicate channel name for the same user).
    Conflict,
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Error::Unavailable => "agents store unavailable",
            Error::SchemaTooNew => "agents store schema is newer than this build",
            Error::Conflict => "agents store conflict",
        })
    }
}

impl From<rusqlite::Error> for Error {
    fn from(_: rusqlite::Error) -> Self {
        Error::Unavailable
    }
}

pub type Result<T> = std::result::Result<T, Error>;

/// A created run: its id, and the `(user, id)` of each waiting run it superseded.
pub type Created = (String, Vec<(String, String)>);

/// Channels every account has without a row in `agent_channels`.
const BUILT_IN_CHANNELS: [&str; 2] = ["brief", "tasks"];

/// Why a run was not created (`409 {code}`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// The user's agents are paused (the kill switch or the settings).
    Paused,
    /// Another run (of any user) holds the deployment's one run slot.
    Busy,
    /// The administrator turned agents off or took the account off the list (decided inside the
    /// admission transaction; the route answers its usual 404).
    NotAllowed,
    /// The user's daily token cap, or the admin's deployment cap, is used up.
    Cap,
    /// The run names a channel that does not exist (deleted meanwhile).
    ChannelGone,
    /// Task tools are turned off by the administrator (checked atomically inside admission).
    TaskToolsDisabled,
}

impl Refusal {
    pub fn code(self) -> &'static str {
        match self {
            Refusal::Paused => "paused",
            Refusal::Busy => "busy",
            Refusal::Cap => "cap",
            Refusal::NotAllowed => "not_allowed",
            Refusal::ChannelGone => "channel_missing",
            Refusal::TaskToolsDisabled => "task_tools_disabled",
        }
    }
}

pub const DEFAULT_QUIET_START_HOUR: u8 = 22;
pub const DEFAULT_QUIET_END_HOUR: u8 = 7;
pub const DEFAULT_MAX_PROACTIVE_PER_DAY: u8 = 3;
pub const DEFAULT_MIN_PROACTIVE_GAP_SECS: i64 = 7_200;
pub const DEFAULT_QUIET_START_MIN: u16 = 1_350; // 22:30 local
pub const DEFAULT_QUIET_END_MIN: u16 = 480; // 08:00 local
pub const DEFAULT_WAITING_FADE_HOURS: u16 = 72;
pub const DEFAULT_MAX_PROMISES: u8 = 4;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Settings {
    pub paused: bool,
    pub full_auto: bool,
    pub daily_token_cap: i64,
    pub max_run_secs: i64,
    /// Owner-configured quiet-hours start (0..=23 local hour; half-open `[start, end)`).
    /// When `quiet_start_hour == quiet_end_hour`, quiet-hours deferral is disabled.
    pub quiet_start_hour: u8,
    /// Owner-configured quiet-hours end (0..=23 local hour; exclusive).
    pub quiet_end_hour: u8,
    /// Wave 4 Mechanic 3: max non-urgent proactive interruptions per rolling 24h (`1..=24`, default `3`).
    pub max_proactive_per_day: u8,
    /// Wave 4 Mechanic 3: min gap in seconds between proactive interruptions (`60..=86400`, default `7200`).
    pub min_proactive_gap_secs: i64,
    /// Wave 4 Mechanic 3: quiet-hours start in local minutes since midnight (`0..=1439`, default `1350` = 22:30).
    pub quiet_start_min: u16,
    /// Wave 4 Mechanic 3: quiet-hours end in local minutes since midnight (`0..=1439`, default `480` = 08:00).
    pub quiet_end_min: u16,
    /// Wave 4 Mechanic 3: hours before untouched Waiting Room items auto-fade (`1..=720`, default `72`).
    pub waiting_fade_hours: u16,
    /// Wave 4 Mechanic 3: separate cognitive promise cap (`1..=10`, default `4`).
    pub max_promises: u8,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            paused: false,
            full_auto: false,
            daily_token_cap: DEFAULT_DAILY_TOKEN_CAP,
            max_run_secs: DEFAULT_MAX_RUN_SECS,
            quiet_start_hour: DEFAULT_QUIET_START_HOUR,
            quiet_end_hour: DEFAULT_QUIET_END_HOUR,
            max_proactive_per_day: DEFAULT_MAX_PROACTIVE_PER_DAY,
            min_proactive_gap_secs: DEFAULT_MIN_PROACTIVE_GAP_SECS,
            quiet_start_min: DEFAULT_QUIET_START_MIN,
            quiet_end_min: DEFAULT_QUIET_END_MIN,
            waiting_fade_hours: DEFAULT_WAITING_FADE_HOURS,
            max_promises: DEFAULT_MAX_PROMISES,
        }
    }
}

impl Settings {
    /// Returns `true` when `local_hour` (0..=23) falls inside the owner's configured half-open
    /// quiet-hours window `[quiet_start_hour, quiet_end_hour)`. Equal start/end disables deferral.
    #[must_use]
    pub fn is_quiet_hour(&self, local_hour: u8) -> bool {
        let h = local_hour % 24;
        let start = self.quiet_start_hour % 24;
        let end = self.quiet_end_hour % 24;
        if start == end {
            return false;
        }
        if start > end {
            h >= start || h < end
        } else {
            h >= start && h < end
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Admin {
    pub enabled: bool,
    pub global_token_cap: i64,
    pub allowed_users: Vec<String>,
    /// Admin switch (default ON per owner decision on #4245; admin can disable): whether
    /// free-text task runs receive governed chat tool schemas and execute tool calls (noevia#4238).
    pub task_tools_enabled: bool,
}

impl Default for Admin {
    /// Off for everybody until an administrator turns it on and names the accounts; governed task
    /// tools default ON once an account is allowed.
    fn default() -> Self {
        Admin {
            enabled: false,
            global_token_cap: DEFAULT_GLOBAL_TOKEN_CAP,
            allowed_users: Vec::new(),
            task_tools_enabled: true,
        }
    }
}

impl Admin {
    pub fn allows(&self, user: &str) -> bool {
        self.enabled && self.allowed_users.iter().any(|u| u == user)
    }
    pub fn json(&self) -> Value {
        json!({
            "enabled": self.enabled,
            "taskToolsEnabled": self.task_tools_enabled,
            "maxConcurrentRuns": 1,
            "globalTokenCapPerDay": self.global_token_cap,
            "allowedUsers": self.allowed_users,
        })
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Run {
    pub id: String,
    pub user_id: String,
    pub trigger: String,
    pub kind: String,
    pub state: String,
    pub channel: String,
    pub title: String,
    pub created_at: i64,
    pub started_at: Option<i64>,
    pub ended_at: Option<i64>,
    pub model: Option<String>,
    pub tokens_in: i64,
    pub tokens_out: i64,
    pub tool_calls: i64,
    pub error_code: Option<String>,
    pub reason: Option<String>,
    pub archived: bool,
    pub constitution_sha256: Option<String>,
}

impl Run {
    pub fn active(&self) -> bool {
        matches!(self.state.as_str(), "queued" | "running" | "needs-input")
    }
    /// v2 `AgentTask.bucket`: what the Tasks list groups by.
    pub fn bucket(&self) -> &'static str {
        match self.state.as_str() {
            "needs-input" => "needs-you",
            "queued" | "running" => "active",
            _ => "finished",
        }
    }
    pub fn elapsed_ms(&self, now: i64) -> i64 {
        match self.started_at {
            Some(s) => self.ended_at.unwrap_or(now).saturating_sub(s).max(0),
            None => 0,
        }
    }
    /// The list row (v2 `AgentTask`).
    pub fn summary_json(&self, now: i64) -> Value {
        let mut v = json!({
            "id": self.id,
            "title": self.title,
            "channel": self.channel,
            "state": self.state,
            "elapsedMs": self.elapsed_ms(now),
            "bucket": self.bucket(),
            "trigger": self.trigger,
            "kind": self.kind,
            "createdAt": self.created_at,
            "archived": self.archived,
        });
        if let (Some(o), Some(r)) = (v.as_object_mut(), &self.reason) {
            o.insert("reason".into(), json!(r));
        }
        v
    }
    pub fn detail_json(&self, now: i64) -> Value {
        let mut v = self.summary_json(now);
        if let Some(o) = v.as_object_mut() {
            o.insert("startedAt".into(), json!(self.started_at));
            o.insert("endedAt".into(), json!(self.ended_at));
            o.insert("model".into(), json!(self.model));
            o.insert("tokensIn".into(), json!(self.tokens_in));
            o.insert("tokensOut".into(), json!(self.tokens_out));
            o.insert("toolCalls".into(), json!(self.tool_calls));
            o.insert("errorCode".into(), json!(self.error_code));
            o.insert("reason".into(), json!(self.reason));
            o.insert("constitutionSha256".into(), json!(self.constitution_sha256));
        }
        v
    }
}

/// One row of a run's step and tool log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Event {
    pub seq: i64,
    pub at: i64,
    /// `step.started`, `step.completed`, `step.failed`, `step.yielded`, `step.resumed`, `step.finished`, `tool.started`, `tool.completed`.
    pub event: String,
    pub step: Option<String>,
    pub tool: Option<String>,
    /// A short argument summary written by the runner (never model or mail text).
    pub arg: Option<String>,
    pub ok: Option<bool>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct FeedItem {
    pub id: String,
    pub run_id: Option<String>,
    pub kind: String,
    pub channel: String,
    pub created_at: i64,
    pub title: String,
    pub body: Value,
    pub read_at: Option<i64>,
    pub dismissed_at: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuditEntry {
    pub id: i64,
    pub at: i64,
    pub run_id: Option<String>,
    pub actor: String,
    pub action: String,
    pub target: Option<String>,
    pub outcome: String,
    pub detail_code: Option<String>,
}

impl AuditEntry {
    pub fn json(&self) -> Value {
        json!({
            "id": self.id, "at": self.at, "runId": self.run_id, "actor": self.actor,
            "action": self.action, "target": self.target, "outcome": self.outcome,
            "detailCode": self.detail_code,
        })
    }
}

/// What a new audit row says (no content: ids, names and codes only).
pub struct Audit<'a> {
    pub run_id: Option<&'a str>,
    pub actor: &'a str,
    pub action: &'a str,
    pub target: Option<&'a str>,
    pub outcome: &'a str,
    pub detail_code: Option<&'a str>,
}

/// 32 lowercase hex characters from the OS random source.
pub fn new_id() -> String {
    let mut b = [0u8; 16];
    rand_core::OsRng.fill_bytes(&mut b);
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// Whether `s` is an id this store hands out (anything else is never looked up).
pub fn id_shaped(s: &str) -> bool {
    s.len() == 32 && s.bytes().all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f'))
}

/// The start of the UTC day of `now_ms` (the caps' day).
pub fn day_start(now_ms: i64) -> i64 {
    now_ms - now_ms.rem_euclid(86_400_000)
}

pub struct Store {
    conn: Mutex<Connection>,
}

const SCHEMA_SQL: &str = "
CREATE TABLE IF NOT EXISTS runs(
  id TEXT PRIMARY KEY, user_id TEXT NOT NULL, agent_id TEXT NOT NULL, routine_id TEXT,
  trig TEXT NOT NULL, kind TEXT NOT NULL, state TEXT NOT NULL, channel TEXT NOT NULL, title TEXT NOT NULL,
  created_at INTEGER NOT NULL, started_at INTEGER, ended_at INTEGER, model TEXT,
  tokens_in INTEGER NOT NULL DEFAULT 0, tokens_out INTEGER NOT NULL DEFAULT 0,
  tool_calls INTEGER NOT NULL DEFAULT 0, error_code TEXT, reason TEXT,
  archived INTEGER NOT NULL DEFAULT 0,
  constitution_sha256 TEXT);
CREATE INDEX IF NOT EXISTS runs_user ON runs(user_id, created_at);
CREATE INDEX IF NOT EXISTS runs_state ON runs(state);
CREATE TABLE IF NOT EXISTS run_events(
  run_id TEXT NOT NULL, user_id TEXT NOT NULL, seq INTEGER NOT NULL, at INTEGER NOT NULL,
  event TEXT NOT NULL, step TEXT, tool TEXT, arg TEXT, ok INTEGER, PRIMARY KEY(run_id, seq));
CREATE TABLE IF NOT EXISTS feed_items(
  id TEXT PRIMARY KEY, user_id TEXT NOT NULL, run_id TEXT, kind TEXT NOT NULL, channel TEXT NOT NULL,
  created_at INTEGER NOT NULL, title TEXT NOT NULL, body_json TEXT NOT NULL,
  read_at INTEGER, dismissed_at INTEGER, approval_id TEXT);
CREATE INDEX IF NOT EXISTS feed_user ON feed_items(user_id, created_at);
CREATE TABLE IF NOT EXISTS audit(
  id INTEGER PRIMARY KEY AUTOINCREMENT, user_id TEXT NOT NULL, at INTEGER NOT NULL, run_id TEXT,
  actor TEXT NOT NULL, action TEXT NOT NULL, target TEXT, outcome TEXT NOT NULL, detail_code TEXT);
CREATE INDEX IF NOT EXISTS audit_user ON audit(user_id, id);
CREATE TABLE IF NOT EXISTS agent_settings(
  user_id TEXT PRIMARY KEY, paused INTEGER NOT NULL DEFAULT 0, full_auto INTEGER NOT NULL DEFAULT 0,
  full_auto_since INTEGER, daily_token_cap INTEGER NOT NULL, max_run_secs INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS agent_admin(
  id INTEGER PRIMARY KEY CHECK(id = 1), enabled INTEGER NOT NULL, global_token_cap INTEGER NOT NULL,
  allowed_users TEXT NOT NULL, task_tools_enabled INTEGER NOT NULL DEFAULT 1);
CREATE TABLE IF NOT EXISTS agent_channels(
  id TEXT PRIMARY KEY, user_id TEXT NOT NULL, name TEXT NOT NULL, created_at INTEGER NOT NULL,
  project_id TEXT NOT NULL DEFAULT '', memory_namespace TEXT NOT NULL DEFAULT '',
  persona_prompt TEXT NOT NULL DEFAULT '', worker_lane TEXT NOT NULL DEFAULT '',
  UNIQUE(user_id, name));
CREATE INDEX IF NOT EXISTS agent_channels_user_idx ON agent_channels(user_id, created_at);
CREATE TABLE IF NOT EXISTS agent_feed_messages(
  id TEXT PRIMARY KEY, user_id TEXT NOT NULL, channel TEXT NOT NULL DEFAULT '',
  role TEXT NOT NULL, body TEXT NOT NULL, action TEXT NOT NULL DEFAULT '',
  run_id TEXT, target_channel TEXT, meta_json TEXT NOT NULL DEFAULT '{}',
  created_at INTEGER NOT NULL);
CREATE INDEX IF NOT EXISTS agent_feed_messages_user_ch_idx ON agent_feed_messages(user_id, channel, created_at);
CREATE TABLE IF NOT EXISTS agent_channel_steers(
  id TEXT PRIMARY KEY, user_id TEXT NOT NULL, channel TEXT NOT NULL,
  worker_lane TEXT NOT NULL, run_id TEXT NOT NULL, instruction TEXT NOT NULL,
  created_at INTEGER NOT NULL, applied_at INTEGER);
CREATE INDEX IF NOT EXISTS agent_channel_steers_user_ch_idx ON agent_channel_steers(user_id, channel, created_at);
CREATE TABLE IF NOT EXISTS agent_schedule_proposals(
  id TEXT PRIMARY KEY, user_id TEXT NOT NULL, channel TEXT NOT NULL DEFAULT '',
  message_id TEXT NOT NULL, kind TEXT NOT NULL, task TEXT,
  rule TEXT NOT NULL, timezone TEXT NOT NULL, status TEXT NOT NULL DEFAULT 'pending',
  schedule_id TEXT, created_at INTEGER NOT NULL, decided_at INTEGER);
CREATE INDEX IF NOT EXISTS agent_schedule_proposals_user_idx ON agent_schedule_proposals(user_id, created_at);
";

const RUN_COLS: &str =
    "id,user_id,trig,kind,state,channel,title,created_at,started_at,ended_at,model,\
tokens_in,tokens_out,tool_calls,error_code,reason,archived,constitution_sha256";

/// An archived run's feed items leave the feed and the unread count with it; unarchiving brings them back.
const FEED_NOT_ARCHIVED: &str = "NOT EXISTS (SELECT 1 FROM runs WHERE runs.id=feed_items.run_id \
AND runs.user_id=feed_items.user_id AND runs.archived=1)";

fn run_of(r: &rusqlite::Row<'_>) -> rusqlite::Result<Run> {
    Ok(Run {
        id: r.get(0)?,
        user_id: r.get(1)?,
        trigger: r.get(2)?,
        kind: r.get(3)?,
        state: r.get(4)?,
        channel: r.get(5)?,
        title: r.get(6)?,
        created_at: r.get(7)?,
        started_at: r.get(8)?,
        ended_at: r.get(9)?,
        model: r.get(10)?,
        tokens_in: r.get(11)?,
        tokens_out: r.get(12)?,
        tool_calls: r.get(13)?,
        error_code: r.get(14)?,
        reason: r.get(15)?,
        archived: r.get::<_, i64>(16)? != 0,
        constitution_sha256: r.get(17)?,
    })
}

const FEED_COLS: &str = "id,run_id,kind,channel,created_at,title,body_json,read_at,dismissed_at";

fn feed_of(r: &rusqlite::Row<'_>) -> rusqlite::Result<FeedItem> {
    let body: String = r.get(6)?;
    Ok(FeedItem {
        id: r.get(0)?,
        run_id: r.get(1)?,
        kind: r.get(2)?,
        channel: r.get(3)?,
        created_at: r.get(4)?,
        title: r.get(5)?,
        body: serde_json::from_str(&body).unwrap_or_else(|_| json!({})),
        read_at: r.get(7)?,
        dismissed_at: r.get(8)?,
    })
}

/// Returns `true` when a queued, never-started run created at `created_at` (epoch ms) is at least
/// `max_age_ms` old at `now` (epoch ms). Saturating arithmetic ensures clock skew (`created_at > now`)
/// or extreme `i64` timestamps never panic or underflow (#3907).
fn is_stale_for_resume(created_at: i64, now: i64, max_age_ms: i64) -> bool {
    now.saturating_sub(created_at) >= max_age_ms.max(0)
}

impl Store {
    /// Opens (creating it if needed) `dir/agents.db`.
    pub fn open(dir: &Path) -> Result<Store> {
        Self::open_file(&dir.join(FILE))
    }

    pub fn open_file(path: &Path) -> Result<Store> {
        let mut conn = Connection::open(path)?;
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        {
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let version: i64 = tx.query_row("PRAGMA user_version", [], |r| r.get(0))?;
            if version > SCHEMA {
                return Err(Error::SchemaTooNew);
            }
            if version < SCHEMA {
                tx.execute_batch(SCHEMA_SQL)?;
                migrate_agent_channels_v3(&tx)?;
                tx.pragma_update(None, "user_version", SCHEMA)?;
            }
            ensure_agent_admin_task_tools(&tx)?;
            ensure_runs_constitution_sha256(&tx)?;
            tx.commit()?;
        }
        Ok(Store {
            conn: Mutex::new(conn),
        })
    }

    fn with<T>(&self, f: impl FnOnce(&mut Connection) -> rusqlite::Result<T>) -> Result<T> {
        let mut c = self.conn.lock().map_err(|_| Error::Unavailable)?;
        f(&mut c).map_err(Error::from)
    }

    /// Restart recovery (jobs.cjs `recover()`): a run that was queued, running or waiting for input
    /// when the process ended is `interrupted`, never resumed silently. Any active run that already
    /// recorded tool activity (`tool_calls > 0` or `tool.started`/`tool.completed` in `run_events`)
    /// is flagged `reason='needs_reconcile'` and audited as `held` so external effects are verified
    /// rather than replayed. Returns how many runs it ended.
    pub fn recover(&self, now: i64) -> Result<usize> {
        self.recover_inner(now, false, STALE_RESUME_MAX_AGE_MS)
            .map(|(n, _)| n)
    }

    /// Restart recovery that keeps waiting tasks: like [`Store::recover`], except that every non-`rhythm_tick`
    /// run still `queued` that never started (no start time, no tool activity: it changed nothing anywhere)
    /// and is younger than [`STALE_RESUME_MAX_AGE_MS`] stays queued and is returned in FIFO order
    /// (`created_at ASC, id ASC`), so the caller runs them sequentially across users (#3901). Without
    /// this a task queued behind a model that was down (or a second user's queued task) is lost the moment
    /// the server restarts. Older waiting runs (for example after restoring an old backup, #3907) are
    /// interrupted with reason [`STALE_BACKUP_REASON`] instead of auto-resuming. Every other unfinished run
    /// is interrupted as before.
    ///
    /// Each kept run keeps its trigger. A `manual` one may therefore warm a chat model up after the
    /// restart with nobody watching: the account asked for that run, the load still needs the right
    /// to press Load, and it never loads while a chat model is loaded or loading or a chat is busy.
    pub fn recover_resuming(&self, now: i64) -> Result<(usize, Vec<(String, String)>)> {
        self.recover_resuming_with_max_age(now, STALE_RESUME_MAX_AGE_MS)
    }

    /// Like [`Store::recover_resuming`], with an explicit maximum age in milliseconds for
    /// auto-resuming queued, never-started runs (#3907, #3901).
    pub fn recover_resuming_with_max_age(
        &self,
        now: i64,
        max_age_ms: i64,
    ) -> Result<(usize, Vec<(String, String)>)> {
        self.recover_inner(now, true, max_age_ms)
    }

    fn recover_inner(
        &self,
        now: i64,
        resume: bool,
        max_age_ms: i64,
    ) -> Result<(usize, Vec<(String, String)>)> {
        self.with(|c| {
            let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
            // An unfinished run whose channel is gone is cancelled, never kept or resumed.
            let orphaned_ids: Vec<(String, String)> = {
                let mut stmt = tx.prepare(&format!(
                    "SELECT user_id, id FROM runs WHERE state IN {ACTIVE} \
                     AND channel NOT IN ('brief','tasks') \
                     AND NOT EXISTS(SELECT 1 FROM agent_channels c \
                     WHERE c.user_id=runs.user_id AND lower(c.name)=lower(runs.channel))"
                ))?;
                let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
                rows.collect::<rusqlite::Result<_>>()?
            };
            let orphaned = tx.execute(
                &format!(
                    "UPDATE runs SET state='cancelled', error_code='channel-deleted', ended_at=?1, \
                     reason=NULL, archived=1 WHERE state IN {ACTIVE} AND channel NOT IN ('brief','tasks') \
                     AND NOT EXISTS(SELECT 1 FROM agent_channels c \
                     WHERE c.user_id=runs.user_id AND lower(c.name)=lower(runs.channel))"
                ),
                [now],
            )?;
            for (u, rid) in &orphaned_ids {
                expire_run_approvals_in(&tx, u, rid)?;
            }
            let active: Vec<(String, String, bool, bool, i64, String)> = {
                let mut stmt = tx.prepare(&format!(
                    "SELECT r.id, r.user_id, \
                     (r.tool_calls > 0 OR EXISTS( \
                         SELECT 1 FROM run_events e \
                         WHERE e.run_id = r.id AND e.user_id = r.user_id \
                           AND e.event IN ('tool.started', 'tool.completed') \
                     )) AS had_tool, \
                     (r.state = 'queued' AND r.started_at IS NULL) AS waiting, r.created_at, r.trig \
                     FROM runs r WHERE r.state IN {ACTIVE}"
                ))?;
                let rows = stmt.query_map([], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, i64>(2)? != 0,
                        r.get::<_, i64>(3)? != 0,
                        r.get::<_, i64>(4)?,
                        r.get::<_, String>(5)?,
                    ))
                })?;
                rows.collect::<rusqlite::Result<_>>()?
            };
            let mut count = orphaned;
            // Keep every non-rhythm_tick queued run that never started, did nothing, and is younger
            // than `max_age_ms` (#3907, #3901), ordered FIFO by `(created_at, id)` so queued runs
            // across users resume sequentially without interrupting a second user's task.
            // `rhythm_tick` rows (pre-CAS staged or post-CAS queued) are NEVER kept or resumed
            // across a restart (R8-1).
            let kept: Vec<(String, String)> = if resume {
                let mut eligible: Vec<(i64, &str, &str)> = active
                    .iter()
                    .filter(|(_, _, had_tool, waiting, created, trig)| {
                        *waiting
                            && !*had_tool
                            && trig != "rhythm_tick"
                            && !is_stale_for_resume(*created, now, max_age_ms)
                    })
                    .map(|(id, user, _, _, created, _)| (*created, id.as_str(), user.as_str()))
                    .collect();
                eligible.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(b.1)));
                eligible
                    .into_iter()
                    .map(|(_, id, user)| (user.to_owned(), id.to_owned()))
                    .collect()
            } else {
                Vec::new()
            };
            let kept_set: std::collections::HashSet<(&str, &str)> = kept
                .iter()
                .map(|(u, i)| (u.as_str(), i.as_str()))
                .collect();
            for (id, user, had_tool, waiting, created, trig) in &active {
                if kept_set.contains(&(user.as_str(), id.as_str())) {
                    continue;
                }
                let (had_tool, waiting, created) = (*had_tool, *waiting, *created);
                let stale_waiting = resume
                    && waiting
                    && !had_tool
                    && trig != "rhythm_tick"
                    && is_stale_for_resume(created, now, max_age_ms);
                let reason: Option<&str> = if had_tool {
                    Some("needs_reconcile")
                } else if stale_waiting {
                    Some(STALE_BACKUP_REASON)
                } else {
                    None
                };
                let detail = if had_tool {
                    "needs_reconcile"
                } else if stale_waiting {
                    STALE_BACKUP_REASON
                } else {
                    "restart"
                };
                let next_state = if trig == "rhythm_tick" && waiting && !had_tool {
                    "cancelled"
                } else {
                    "interrupted"
                };
                let changed = tx.execute(
                    &format!(
                        "UPDATE runs SET state=?5, ended_at=?1, error_code='restart', reason=?2 \
                         WHERE id=?3 AND user_id=?4 AND state IN {ACTIVE}"
                    ),
                    params![now, reason, id, user, next_state],
                )?;
                if changed > 0 {
                    expire_run_approvals_in(&tx, user, id)?;
                    tx.execute(
                        "INSERT INTO audit(user_id,at,run_id,actor,action,target,outcome,detail_code) \
                         VALUES(?1,?2,?3,'system','reconcile',NULL,'held',?4)",
                        params![user, now, id, detail],
                    )?;
                    count += changed;
                }
            }
            // Revert any schedule proposals interrupted mid-confirm back to pending so the user can retry.
            tx.execute(
                "UPDATE agent_schedule_proposals SET status = 'pending' WHERE status = 'confirming'",
                [],
            )?;
            tx.commit()?;
            Ok((count, kept))
        })
    }

    /// Look up the persisted `rhythm_tick` action family recorded in `audit.target` at dispatch time
    /// so outcome/rejection setbacks survive even if the in-memory `tick_families` map is empty (R8-1).
    pub fn tick_dispatch_family(&self, user: &str, run_id: &str) -> Result<Option<String>> {
        self.with(|c| {
            c.query_row(
                "SELECT target FROM audit WHERE user_id=?1 AND run_id=?2                  AND actor='rhythm_tick' AND action='tick.dispatch' AND outcome='accepted'                  ORDER BY at DESC, id DESC LIMIT 1",
                params![user, run_id],
                |r| r.get::<_, Option<String>>(0),
            )
            .optional()
            .map(|o| o.flatten())
        })
    }

    // ---- Wave 4 Mechanic 2: Decide-Then-Speak ledger & hashes-only repetition ring ----

    /// Records a structured Decide-Then-Speak audit event (codes & SHA-256 hashes ONLY; zero raw
    /// prompts or Diary text) and enforces the per-user rolling retention bound (`limits`).
    /// Lazily initializes Decide-Then-Speak tables inside the write transaction (`L3`).
    pub fn record_decision_event(
        &self,
        ev: &NewDecisionEvent<'_>,
        limits: DecideSpeakRetentionLimits,
    ) -> Result<i64> {
        self.with(|c| {
            let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
            ensure_decide_speak_tables_tx(&tx)?;
            let row_id = insert_decision_event_in(&tx, ev, limits)?;
            tx.commit()?;
            Ok(row_id)
        })
    }

    /// Reads non-expired per-user decision ledger rows newest first (strictly isolated by `user_id`
    /// and filtered by `at >= now_ms - limits.ledger_ttl_ms` per `L4`). Executes zero DDL on read.
    pub fn decision_events(
        &self,
        user: &str,
        channel: Option<&str>,
        now_ms: i64,
        limits: DecideSpeakRetentionLimits,
        limit: i64,
    ) -> Result<Vec<DecisionEventRecord>> {
        let cutoff = now_ms.saturating_sub(limits.ledger_ttl_ms.max(0));
        self.with(|c| {
            if !decide_table_exists(c, "agent_decision_events")? {
                return Ok(Vec::new());
            }
            let mut stmt = c.prepare(
                "SELECT id, user_id, channel, run_id, at, tier, decision, reason_code,                  world_state_hash, latency_ms, tokens_out, suppressed_by                  FROM agent_decision_events                  WHERE user_id = ?1 AND (?2 IS NULL OR channel = ?2) AND at >= ?3                  ORDER BY at DESC, id DESC LIMIT ?4",
            )?;
            let rows = stmt.query_map(params![user, channel, cutoff, limit.clamp(1, 500)], |r| {
                Ok(DecisionEventRecord {
                    id: r.get(0)?,
                    user_id: r.get(1)?,
                    channel: r.get(2)?,
                    run_id: r.get(3)?,
                    at: r.get(4)?,
                    tier: r.get(5)?,
                    decision: r.get(6)?,
                    reason_code: r.get(7)?,
                    world_state_hash: r.get(8)?,
                    latency_ms: r.get(9)?,
                    tokens_out: r.get(10)?,
                    suppressed_by: r.get(11)?,
                })
            })?;
            rows.collect()
        })
    }

    /// Records a hashes-only anti-repetition ring entry (zero raw prose) and enforces the
    /// per-`(user_id, channel)` TTL and max-entries retention bound (`limits`).
    /// Lazily initializes Decide-Then-Speak tables inside the write transaction (`L3`).
    pub fn record_repetition_entry(
        &self,
        entry: &NewRepetitionRingEntry<'_>,
        limits: DecideSpeakRetentionLimits,
    ) -> Result<i64> {
        self.with(|c| {
            let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
            ensure_decide_speak_tables_tx(&tx)?;
            let row_id = insert_repetition_entry_in(&tx, entry, limits)?;
            tx.commit()?;
            Ok(row_id)
        })
    }

    /// Loads non-expired anti-repetition ring entries for `(user, channel)` newest first.
    /// Executes zero DDL on read (`L3`).
    pub fn load_repetition_ring(
        &self,
        user: &str,
        channel: &str,
        now_ms: i64,
        limits: DecideSpeakRetentionLimits,
    ) -> Result<Vec<RepetitionRingRow>> {
        let cutoff = now_ms.saturating_sub(limits.ring_ttl_ms.max(0));
        let max_entries = limits.ring_max_entries_per_channel.max(1);
        self.with(|c| {
            if !decide_table_exists(c, "agent_repetition_ring")? {
                return Ok(Vec::new());
            }
            let mut stmt = c.prepare(
                "SELECT id, family, target_id, signature, world_state_hash, rationale_hash,                  ngram_fp_json, count, last_at                  FROM agent_repetition_ring                  WHERE user_id = ?1 AND channel = ?2 AND last_at >= ?3                  ORDER BY last_at DESC, id DESC LIMIT ?4",
            )?;
            let rows = stmt.query_map(params![user, channel, cutoff, max_entries], |r| {
                let fp_raw: String = r.get(6)?;
                let ngram_fp: Vec<u64> = serde_json::from_str(&fp_raw).unwrap_or_default();
                Ok(RepetitionRingRow {
                    id: r.get(0)?,
                    family: r.get(1)?,
                    target_id: r.get(2)?,
                    signature: r.get(3)?,
                    world_state_hash: r.get(4)?,
                    rationale_hash: r.get(5)?,
                    ngram_fp,
                    count: r.get(7)?,
                    last_at: r.get(8)?,
                })
            })?;
            rows.collect()
        })
    }

    /// Atomically commits a Decide-Then-Speak emission in ONE SQLite `IMMEDIATE` transaction (`H5`):
    /// - inserts and prunes `agent_repetition_ring`
    /// - optionally inserts the user-visible `feed_items` row
    /// - inserts and per-user prunes `agent_decision_events`
    ///
    /// If any step fails, the entire transaction rolls back so no partial ring/feed/ledger row is
    /// persisted.
    pub fn commit_decide_speak_emission(
        &self,
        ring_entry: &NewRepetitionRingEntry<'_>,
        feed_item: Option<(&str, NewFeed<'_>, i64)>,
        decision_event: &NewDecisionEvent<'_>,
        limits: DecideSpeakRetentionLimits,
    ) -> Result<DecideSpeakCommitResult> {
        if ring_entry.user_id != decision_event.user_id {
            return Err(Error::Conflict);
        }
        if let Some((feed_user, _, _)) = &feed_item {
            if *feed_user != ring_entry.user_id {
                return Err(Error::Conflict);
            }
        }
        let prepared_feed = feed_item.map(|(user, item, now)| {
            (
                new_id(),
                user,
                item.run_id,
                item.kind,
                item.channel,
                now,
                item.title,
                item.body.to_string(),
            )
        });
        self.with(|c| {
            let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
            ensure_decide_speak_tables_tx(&tx)?;
            let ring_row_id = insert_repetition_entry_in(&tx, ring_entry, limits)?;
            let feed_id = if let Some((id, user, run_id, kind, channel, now, title, body)) =
                prepared_feed
            {
                tx.execute(
                    "INSERT INTO feed_items(id,user_id,run_id,kind,channel,created_at,title,body_json)                      VALUES(?1,?2,?3,?4,?5,?6,?7,?8)",
                    params![id, user, run_id, kind, channel, now, title, body],
                )?;
                Some(id)
            } else {
                None
            };
            let decision_event_id = insert_decision_event_in(&tx, decision_event, limits)?;
            tx.commit()?;
            Ok(DecideSpeakCommitResult {
                ring_row_id,
                feed_id,
                decision_event_id,
            })
        })
    }

    // ---- admin ----

    pub fn admin(&self) -> Result<Admin> {
        self.with(|c| admin_in(c))
    }

    /// Reads the admin record, lets `f` change it and writes it back in ONE transaction: a stop or
    /// another change that lands meanwhile is never overwritten with a stale copy.
    pub fn update_admin(&self, f: impl FnOnce(&mut Admin)) -> Result<Admin> {
        self.with(|c| {
            let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let mut a = admin_in(&tx)?;
            f(&mut a);
            put_admin_in(&tx, &a)?;
            tx.commit()?;
            Ok(a)
        })
    }

    /// The administrator's stop, in ONE transaction: agents off (`enabled=false`, the list kept) and
    /// every active run of every user cancelled (`stop`). Returns the `(user, id)` of each run it
    /// ended.
    pub fn stop_all(&self, now: i64) -> Result<Vec<(String, String)>> {
        self.with(|c| {
            let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let mut a = admin_in(&tx)?;
            a.enabled = false;
            put_admin_in(&tx, &a)?;
            let active: Vec<(String, String)> = {
                let mut stmt = tx.prepare(&format!(
                    "SELECT user_id,id FROM runs WHERE state IN {ACTIVE}"
                ))?;
                let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
                rows.collect::<rusqlite::Result<_>>()?
            };
            for (u, id) in &active {
                tx.execute(
                    &format!(
                        "UPDATE runs SET state='cancelled', error_code='stop', ended_at=?3, reason=NULL \
                         WHERE user_id=?1 AND id=?2 AND state IN {ACTIVE}"
                    ),
                    params![u, id, now],
                )?;
            }
            tx.commit()?;
            Ok(active)
        })
    }

    pub fn put_admin(&self, a: &Admin) -> Result<()> {
        self.with(|c| put_admin_in(c, a))
    }

    // ---- settings ----

    pub fn settings(&self, user: &str) -> Result<Settings> {
        self.with(|c| settings_in(c, user))
    }

    pub fn put_settings(&self, user: &str, s: &Settings) -> Result<()> {
        let non_default_quiet = s.quiet_start_hour != DEFAULT_QUIET_START_HOUR
            || s.quiet_end_hour != DEFAULT_QUIET_END_HOUR;
        self.with(|c| put_settings_in(c, user, s, non_default_quiet, false))
    }

    /// Persist user settings, running additive quiet-hours DDL only when `allow_quiet_ddl` is true
    /// (i.e. `NOEVIA_DECIDE_SPEAK_V1` is ON) and quiet hours differ from defaults (`r3-MED-2`).
    pub fn put_settings_with_quiet(
        &self,
        user: &str,
        s: &Settings,
        allow_quiet_ddl: bool,
    ) -> Result<()> {
        self.with(|c| put_settings_in(c, user, s, allow_quiet_ddl, false))
    }

    /// Persist user settings with explicit feature-flag DDL gating for both Decide-Then-Speak
    /// (`allow_quiet_ddl`) and Attention Budget & Waiting Room (`allow_attention_ddl`).
    /// Performs ZERO DDL for any feature whose flag is OFF.
    pub fn put_settings_with_flags(
        &self,
        user: &str,
        s: &Settings,
        allow_quiet_ddl: bool,
        allow_attention_ddl: bool,
    ) -> Result<()> {
        self.with(|c| put_settings_in(c, user, s, allow_quiet_ddl, allow_attention_ddl))
    }

    /// Read-only check for whether additive `quiet_start_hour`/`quiet_end_hour` columns exist.
    pub fn has_quiet_hour_columns(&self) -> Result<bool> {
        self.with(|c| agent_settings_has_quiet_cols(c))
    }

    /// Read-only check for whether additive Wave 4 Mechanic 3 attention-budget columns exist.
    pub fn has_attention_budget_columns(&self) -> Result<bool> {
        self.with(|c| agent_settings_has_attention_cols(c))
    }

    // ---- runs ----

    /// Creates a queued run for `user`, unless the user is paused, any run of the deployment holds
    /// the one run slot, or a cap is used up. One IMMEDIATE transaction: two asks never both win.
    pub fn create_run(
        &self,
        user: &str,
        kind: &str,
        trigger: &str,
        channel: &str,
        title: &str,
        now: i64,
    ) -> Result<std::result::Result<String, Refusal>> {
        Ok(self
            .create_run_with(user, kind, trigger, channel, title, now, false, false)?
            .map(|(id, _)| id))
    }

    /// `create_run`, and with `supersede` a run that only waits for a chat model (`queued`, reason
    /// `no-model`, or `loading` older than [`STALE_LOADING_MS`]) makes room: it ends `cancelled`/`superseded` in the SAME transaction, and only when
    /// the new run is admitted (not paused, no cap used up), so a refused ask never ends anyone's run.
    /// With `check_allowed` the administrator's switch and list are read in the same transaction first
    /// (`NotAllowed`). Returns the new id and the `(user, id)` of each run it superseded.
    #[allow(clippy::too_many_arguments)]
    pub fn create_run_with(
        &self,
        user: &str,
        kind: &str,
        trigger: &str,
        channel: &str,
        title: &str,
        now: i64,
        supersede: bool,
        check_allowed: bool,
    ) -> Result<std::result::Result<Created, Refusal>> {
        self.create_run_checked(
            user,
            kind,
            trigger,
            channel,
            title,
            now,
            supersede,
            check_allowed,
            false,
        )
    }

    /// Read-only dry admission check matching [`Store::create_run_checked`] (without inserting
    /// a run or superseding anything). Checks `admin.allows(user)`, `admin.task_tools_enabled`,
    /// `settings.paused`, active-run busy state, and daily/global token caps.
    pub fn check_run_admission(
        &self,
        user: &str,
        now: i64,
        check_allowed: bool,
        require_task_tools: bool,
    ) -> Result<std::result::Result<(), Refusal>> {
        self.with(|c| {
            let tx = c.transaction_with_behavior(TransactionBehavior::Deferred)?;
            if check_allowed || require_task_tools {
                let adm = admin_in(&tx)?;
                if check_allowed && !adm.allows(user) {
                    return Ok(Err(Refusal::NotAllowed));
                }
                if require_task_tools && !adm.task_tools_enabled {
                    return Ok(Err(Refusal::TaskToolsDisabled));
                }
            }
            let settings = settings_in(&tx, user)?;
            if settings.paused {
                return Ok(Err(Refusal::Paused));
            }
            let active: i64 = tx.query_row(
                "SELECT COUNT(*) FROM runs                  WHERE state IN ('queued','running') OR (user_id = ?1 AND state = 'needs-input')",
                [user],
                |r| r.get(0),
            )?;
            if active > 0 {
                return Ok(Err(Refusal::Busy));
            }
            let day = day_start(now);
            let used = tokens_since(&tx, Some(user), day)?;
            let global = tokens_since(&tx, None, day)?;
            let admin_cap: i64 = tx
                .query_row(
                    "SELECT global_token_cap FROM agent_admin WHERE id=1",
                    [],
                    |r| r.get(0),
                )
                .optional()?
                .unwrap_or(DEFAULT_GLOBAL_TOKEN_CAP);
            if used >= settings.daily_token_cap || global >= admin_cap {
                return Ok(Err(Refusal::Cap));
            }
            Ok(Ok(()))
        })
    }

    /// Like [`Store::create_run_with`], and with `require_task_tools` checks
    /// `admin.task_tools_enabled` inside the same IMMEDIATE transaction (`TaskToolsDisabled`).
    #[allow(clippy::too_many_arguments)]
    pub fn create_run_checked(
        &self,
        user: &str,
        kind: &str,
        trigger: &str,
        channel: &str,
        title: &str,
        now: i64,
        supersede: bool,
        check_allowed: bool,
        require_task_tools: bool,
    ) -> Result<std::result::Result<Created, Refusal>> {
        self.with(|c| {
            let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
            // Read in the same transaction as the insert and the supersede: a stop or a removal that
            // committed while the request was in flight admits nothing and ends nobody's run.
            if check_allowed || require_task_tools {
                let adm = admin_in(&tx)?;
                if check_allowed && !adm.allows(user) {
                    return Ok(Err(Refusal::NotAllowed));
                }
                if require_task_tools && !adm.task_tools_enabled {
                    return Ok(Err(Refusal::TaskToolsDisabled));
                }
            }
            let settings = settings_in(&tx, user)?;
            if settings.paused {
                return Ok(Err(Refusal::Paused));
            }
            // Read with the insert, so a channel deleted meanwhile never gets a run; and before the
            // supersede, so a refused ask ends nobody's run.
            if !BUILT_IN_CHANNELS.contains(&channel) {
                let known: i64 = tx.query_row(
                    "SELECT COUNT(*) FROM agent_channels WHERE user_id=?1 AND lower(name)=lower(?2)",
                    params![user, channel],
                    |r| r.get(0),
                )?;
                if known == 0 {
                    return Ok(Err(Refusal::ChannelGone));
                }
            }
            let active_count = |tx: &rusqlite::Transaction<'_>| -> rusqlite::Result<i64> {
                tx.query_row(
                    "SELECT COUNT(*) FROM runs                      WHERE state IN ('queued','running') OR (user_id = ?1 AND state = 'needs-input')",
                    [user],
                    |r| r.get(0),
                )
            };
            let day = day_start(now);
            let used = tokens_since(&tx, Some(user), day)?;
            let global = tokens_since(&tx, None, day)?;
            let admin_cap: i64 = tx
                .query_row(
                    "SELECT global_token_cap FROM agent_admin WHERE id=1",
                    [],
                    |r| r.get(0),
                )
                .optional()?
                .unwrap_or(DEFAULT_GLOBAL_TOKEN_CAP);
            let capped = used >= settings.daily_token_cap || global >= admin_cap;
            let mut superseded = Vec::new();
            if supersede && !capped && active_count(&tx)? > 0 {
                superseded = supersede_in(&tx, now)?;
            }
            if active_count(&tx)? > 0 {
                return Ok(Err(Refusal::Busy));
            }
            if capped {
                return Ok(Err(Refusal::Cap));
            }
            let id = new_id();
            tx.execute(
                "INSERT INTO runs(id,user_id,agent_id,trig,kind,state,channel,title,created_at) \
                 VALUES(?1,?2,?3,?4,?5,'queued',?6,?7,?8)",
                params![id, user, AGENT_ID, trigger, kind, channel, title, now],
            )?;
            tx.commit()?;
            Ok(Ok((id, superseded)))
        })
    }

    /// Creates a `queued` Decide-Then-Speak approval run for `user` with a strictly **user-scoped**
    /// active-run/Busy check (`WHERE user_id = ?1 AND state IN ACTIVE`, `r2-HIGH-1`), so one
    /// user's `needs-input` approval run never blocks another user and finishes cleanly on decide.
    pub fn create_decide_approval_run(
        &self,
        user: &str,
        trigger: &str,
        channel: &str,
        title: &str,
        now: i64,
    ) -> Result<std::result::Result<String, Refusal>> {
        self.with(|c| {
            let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let adm = admin_in(&tx)?;
            if !adm.allows(user) {
                return Ok(Err(Refusal::NotAllowed));
            }
            if !adm.task_tools_enabled {
                return Ok(Err(Refusal::TaskToolsDisabled));
            }
            let settings = settings_in(&tx, user)?;
            if settings.paused {
                return Ok(Err(Refusal::Paused));
            }
            if !BUILT_IN_CHANNELS.contains(&channel) {
                let known: i64 = tx.query_row(
                    "SELECT COUNT(*) FROM agent_channels WHERE user_id=?1 AND lower(name)=lower(?2)",
                    params![user, channel],
                    |r| r.get(0),
                )?;
                if known == 0 {
                    return Ok(Err(Refusal::ChannelGone));
                }
            }
            let active: i64 = tx.query_row(
                &format!("SELECT COUNT(*) FROM runs WHERE user_id = ?1 AND state IN {ACTIVE}"),
                [user],
                |r| r.get(0),
            )?;
            if active > 0 {
                return Ok(Err(Refusal::Busy));
            }
            let day = day_start(now);
            let used = tokens_since(&tx, Some(user), day)?;
            let global = tokens_since(&tx, None, day)?;
            let admin_cap: i64 = tx
                .query_row(
                    "SELECT global_token_cap FROM agent_admin WHERE id=1",
                    [],
                    |r| r.get(0),
                )
                .optional()?
                .unwrap_or(DEFAULT_GLOBAL_TOKEN_CAP);
            if used >= settings.daily_token_cap || global >= admin_cap {
                return Ok(Err(Refusal::Cap));
            }
            let id = new_id();
            tx.execute(
                "INSERT INTO runs(id,user_id,agent_id,trig,kind,state,channel,title,created_at)                  VALUES(?1,?2,?3,?4,'task','queued',?5,?6,?7)",
                params![id, user, AGENT_ID, trigger, channel, title, now],
            )?;
            tx.commit()?;
            Ok(Ok(id))
        })
    }

    pub fn run(&self, user: &str, id: &str) -> Result<Option<Run>> {
        self.with(|c| {
            c.query_row(
                &format!("SELECT {RUN_COLS} FROM runs WHERE user_id=?1 AND id=?2"),
                [user, id],
                run_of,
            )
            .optional()
        })
    }

    /// The user's runs, newest first. `state` filters on one exact state; `archived` false hides
    /// archived runs, true shows only them.
    pub fn runs(
        &self,
        user: &str,
        state: Option<&str>,
        archived: Option<bool>,
        limit: i64,
    ) -> Result<Vec<Run>> {
        self.runs_in_channel(user, state, archived, None, limit)
    }

    pub fn runs_in_channel(
        &self,
        user: &str,
        state: Option<&str>,
        archived: Option<bool>,
        channel: Option<&str>,
        limit: i64,
    ) -> Result<Vec<Run>> {
        self.with(|c| {
            let mut stmt = c.prepare(&format!(
                "SELECT {RUN_COLS} FROM runs WHERE user_id=?1 AND (?2 IS NULL OR state=?2) \
                 AND (?3 IS NULL OR archived=?3) AND (?4 IS NULL OR channel=?4) \
                 ORDER BY created_at DESC, id DESC LIMIT ?5"
            ))?;
            let rows = stmt.query_map(
                params![user, state, archived.map(i64::from), channel, limit],
                run_of,
            )?;
            rows.collect()
        })
    }

    /// Runs of `user` that ended in `done` since `since` (the brief's "finished since last brief").
    pub fn finished_since(&self, user: &str, since: i64, limit: i64) -> Result<Vec<Run>> {
        self.with(|c| {
            let mut stmt = c.prepare(&format!(
                "SELECT {RUN_COLS} FROM runs WHERE user_id=?1 AND state IN ('done','failed','cancelled','interrupted') \
                 AND ended_at>=?2 AND kind<>'brief' ORDER BY ended_at DESC LIMIT ?3"
            ))?;
            let rows = stmt.query_map(params![user, since, limit], run_of)?;
            rows.collect()
        })
    }

    /// The end of the user's last `done` brief, if any.
    pub fn last_brief_at(&self, user: &str) -> Result<Option<i64>> {
        self.with(|c| {
            c.query_row(
                "SELECT MAX(ended_at) FROM runs WHERE user_id=?1 AND kind='brief' AND state='done'",
                [user],
                |r| r.get(0),
            )
        })
    }

    /// The live state of these run ids of `user` (others' ids are left out).
    pub fn states_of(&self, user: &str, ids: &[String]) -> Result<Vec<(String, String)>> {
        self.with(|c| {
            let mut out = Vec::new();
            let mut stmt = c.prepare("SELECT state FROM runs WHERE user_id=?1 AND id=?2")?;
            for id in ids {
                if let Some(s) = stmt
                    .query_row([user, id.as_str()], |r| r.get::<_, String>(0))
                    .optional()?
                {
                    out.push((id.clone(), s));
                }
            }
            Ok(out)
        })
    }

    /// Moves an active run of `user` to `state` (`running` sets `started_at` once). Returns false
    /// when the run is missing or no longer active (a cancel won the race).
    pub fn set_state(
        &self,
        user: &str,
        id: &str,
        state: &str,
        reason: Option<&str>,
        now: i64,
    ) -> Result<bool> {
        self.with(|c| {
            c.execute(
                &format!(
                    "UPDATE runs SET state=?3, reason=?4, started_at=CASE WHEN ?3='running' \
                     THEN COALESCE(started_at, ?5) ELSE started_at END \
                     WHERE user_id=?1 AND id=?2 AND state IN {ACTIVE}"
                ),
                params![user, id, state, reason, now],
            )
            .map(|n| n > 0)
        })
    }

    /// Ends an active run of `user` (`done`, `failed`, `cancelled`). False when it had already ended.
    pub fn finish(
        &self,
        user: &str,
        id: &str,
        state: &str,
        error_code: Option<&str>,
        now: i64,
    ) -> Result<bool> {
        self.with(|c| {
            c.execute(
                &format!(
                    "UPDATE runs SET state=?3, error_code=?4, ended_at=?5, reason=NULL \
                     WHERE user_id=?1 AND id=?2 AND state IN {ACTIVE}"
                ),
                params![user, id, state, error_code, now],
            )
            .map(|n| n > 0)
        })
    }

    pub fn set_model(&self, user: &str, id: &str, model: &str) -> Result<()> {
        self.with(|c| {
            c.execute(
                "UPDATE runs SET model=?3 WHERE user_id=?1 AND id=?2",
                params![user, id, model],
            )
            .map(|_| ())
        })
    }

    pub fn set_constitution_sha256(
        &self,
        user: &str,
        id: &str,
        sha256: Option<&str>,
    ) -> Result<()> {
        self.with(|c| {
            c.execute(
                "UPDATE runs SET constitution_sha256=?3 WHERE user_id=?1 AND id=?2",
                params![user, id, sha256],
            )
            .map(|_| ())
        })
    }

    pub fn add_tokens(&self, user: &str, id: &str, tokens_in: i64, tokens_out: i64) -> Result<()> {
        self.with(|c| {
            c.execute(
                "UPDATE runs SET tokens_in=tokens_in+?3, tokens_out=tokens_out+?4 WHERE user_id=?1 AND id=?2",
                params![user, id, tokens_in.max(0), tokens_out.max(0)],
            )
            .map(|_| ())
        })
    }

    /// Archives (or unarchives) a run of `user` that has ended. `None` = no such run of this user;
    /// `Some(false)` = still active (not archived).
    pub fn archive(&self, user: &str, id: &str, archived: bool) -> Result<Option<bool>> {
        self.with(|c| {
            let state: Option<String> = c
                .query_row(
                    "SELECT state FROM runs WHERE user_id=?1 AND id=?2",
                    [user, id],
                    |r| r.get(0),
                )
                .optional()?;
            let Some(state) = state else { return Ok(None) };
            if matches!(state.as_str(), "queued" | "running" | "needs-input") {
                return Ok(Some(false));
            }
            c.execute(
                "UPDATE runs SET archived=?3 WHERE user_id=?1 AND id=?2",
                params![user, id, i64::from(archived)],
            )?;
            Ok(Some(true))
        })
    }

    /// The ids of the active runs of `user` (`None`: of every user), as `(user, id)`.
    pub fn active_runs(&self, user: Option<&str>) -> Result<Vec<(String, String)>> {
        self.with(|c| {
            let mut stmt = c.prepare(&format!(
                "SELECT user_id,id FROM runs WHERE state IN {ACTIVE} AND (?1 IS NULL OR user_id=?1)"
            ))?;
            let rows = stmt.query_map(params![user], |r| Ok((r.get(0)?, r.get(1)?)))?;
            rows.collect()
        })
    }

    /// Tokens of `user`'s runs created since `since` (`None`: every user's).
    pub fn tokens_since(&self, user: Option<&str>, since: i64) -> Result<i64> {
        self.with(|c| tokens_since(c, user, since))
    }

    pub fn append_event(&self, user: &str, run: &str, at: i64, e: NewEvent<'_>) -> Result<()> {
        self.with(|c| {
            let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let seq: i64 = tx.query_row(
                "SELECT COALESCE(MAX(seq),0)+1 FROM run_events WHERE run_id=?1",
                [run],
                |r| r.get(0),
            )?;
            tx.execute(
                "INSERT INTO run_events(run_id,user_id,seq,at,event,step,tool,arg,ok) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9)",
                params![run, user, seq, at, e.event, e.step, e.tool, e.arg, e.ok.map(i64::from)],
            )?;
            if e.event == "tool.started" {
                tx.execute(
                    "UPDATE runs SET tool_calls=tool_calls+1 WHERE user_id=?1 AND id=?2",
                    [user, run],
                )?;
            }
            tx.commit()
        })
    }

    pub fn events(&self, user: &str, run: &str) -> Result<Vec<Event>> {
        self.with(|c| {
            let mut stmt = c.prepare(
                "SELECT seq,at,event,step,tool,arg,ok FROM run_events WHERE user_id=?1 AND run_id=?2 ORDER BY seq",
            )?;
            let rows = stmt.query_map([user, run], |r| {
                Ok(Event {
                    seq: r.get(0)?,
                    at: r.get(1)?,
                    event: r.get(2)?,
                    step: r.get(3)?,
                    tool: r.get(4)?,
                    arg: r.get(5)?,
                    ok: r.get::<_, Option<i64>>(6)?.map(|v| v != 0),
                })
            })?;
            rows.collect()
        })
    }

    /// Ends an active run as `done` and posts its feed item in ONE transaction: a run that ended
    /// elsewhere (interrupted, cancelled, stopped) in the meantime posts nothing, and neither does one
    /// whose account is no longer allowed or is paused at this moment. False then.
    pub fn finish_with_feed(
        &self,
        user: &str,
        id: &str,
        item: NewFeed<'_>,
        now: i64,
    ) -> Result<bool> {
        let feed_id = new_id();
        let body = item.body.to_string();
        self.with(|c| {
            let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
            // Still allowed and not paused, read in the same transaction: an administrator who
            // turned agents off or took the account off the list, or a user who paused, stops the post.
            if !admin_in(&tx)?.allows(user) || settings_in(&tx, user)?.paused {
                return Ok(false);
            }
            let n = tx.execute(
                &format!(
                    "UPDATE runs SET state='done', error_code=NULL, ended_at=?3, reason=NULL \
                     WHERE user_id=?1 AND id=?2 AND state IN {ACTIVE}"
                ),
                params![user, id, now],
            )?;
            if n == 0 {
                return Ok(false);
            }
            tx.execute(
                "INSERT INTO feed_items(id,user_id,run_id,kind,channel,created_at,title,body_json) VALUES(?1,?2,?3,?4,?5,?6,?7,?8)",
                params![feed_id, user, item.run_id, item.kind, item.channel, now, item.title, body],
            )?;
            tx.commit()?;
            Ok(true)
        })
    }

    /// Ends an active run as `failed` with `code` and posts its notice in ONE transaction; the notice
    /// only for an account that is still allowed and not paused. False when the run had already ended.
    pub fn fail_with_notice(
        &self,
        user: &str,
        id: &str,
        code: &str,
        item: NewFeed<'_>,
        now: i64,
    ) -> Result<bool> {
        let feed_id = new_id();
        let body = item.body.to_string();
        self.with(|c| {
            let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let n = tx.execute(
                &format!(
                    "UPDATE runs SET state='failed', error_code=?3, ended_at=?4, reason=NULL \
                     WHERE user_id=?1 AND id=?2 AND state IN {ACTIVE}"
                ),
                params![user, id, code, now],
            )?;
            if n == 0 {
                return Ok(false);
            }
            if admin_in(&tx)?.allows(user) && !settings_in(&tx, user)?.paused {
                tx.execute(
                    "INSERT INTO feed_items(id,user_id,run_id,kind,channel,created_at,title,body_json) VALUES(?1,?2,?3,?4,?5,?6,?7,?8)",
                    params![feed_id, user, item.run_id, item.kind, item.channel, now, item.title, body],
                )?;
            }
            tx.commit()?;
            Ok(true)
        })
    }

    /// Ends every run that is only waiting for a chat model (`queued`, reason `no-model`, or `loading`
    /// older than [`STALE_LOADING_MS`]) as `cancelled` with code `superseded`, so it does not hold the deployment's one run slot.
    /// Returns the `(user, id)` of each.
    pub fn supersede_waiting(&self, now: i64) -> Result<Vec<(String, String)>> {
        self.with(|c| {
            let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let rows = supersede_in(&tx, now)?;
            tx.commit()?;
            Ok(rows)
        })
    }

    /// A feed notice for a run that is still waiting for a model (`queued`, reason `no-model`): it
    /// posts nothing when the run ended or moved on meanwhile. True when it posted.
    pub fn add_feed_if_waiting(
        &self,
        user: &str,
        run: &str,
        item: NewFeed<'_>,
        now: i64,
    ) -> Result<bool> {
        let feed_id = new_id();
        let body = item.body.to_string();
        self.with(|c| {
            let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let waiting: i64 = tx.query_row(
                "SELECT COUNT(*) FROM runs WHERE user_id=?1 AND id=?2 AND state='queued' AND reason='no-model'",
                [user, run],
                |r| r.get(0),
            )?;
            if waiting == 0 || !admin_in(&tx)?.allows(user) || settings_in(&tx, user)?.paused {
                return Ok(false);
            }
            tx.execute(
                "INSERT INTO feed_items(id,user_id,run_id,kind,channel,created_at,title,body_json) VALUES(?1,?2,?3,?4,?5,?6,?7,?8)",
                params![feed_id, user, item.run_id, item.kind, item.channel, now, item.title, body],
            )?;
            tx.commit()?;
            Ok(true)
        })
    }

    // ---- feed ----

    pub fn add_feed(&self, user: &str, item: NewFeed<'_>, now: i64) -> Result<String> {
        let id = new_id();
        let body = item.body.to_string();
        self.with(|c| {
            c.execute(
                "INSERT INTO feed_items(id,user_id,run_id,kind,channel,created_at,title,body_json) VALUES(?1,?2,?3,?4,?5,?6,?7,?8)",
                params![id, user, item.run_id, item.kind, item.channel, now, item.title, body],
            )
        })?;
        Ok(id)
    }

    /// Inserts a feed approval card linked to `approval_id` (noevia#4238).
    pub fn add_approval_feed(
        &self,
        user: &str,
        item: NewFeed<'_>,
        approval_id: &str,
        now: i64,
    ) -> Result<String> {
        let id = new_id();
        let body = item.body.to_string();
        self.with(|c| {
            c.execute(
                "INSERT INTO feed_items(id,user_id,run_id,kind,channel,created_at,title,body_json,approval_id)                  VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9)",
                params![
                    id,
                    user,
                    item.run_id,
                    item.kind,
                    item.channel,
                    now,
                    item.title,
                    body,
                    approval_id
                ],
            )
        })?;
        Ok(id)
    }

    /// Updates the persisted `approval.state` on `user`'s feed card for `approval_id`.
    pub fn set_feed_approval_state(
        &self,
        user: &str,
        approval_id: &str,
        state: &str,
    ) -> Result<bool> {
        self.with(|c| {
            let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let row: Option<(String, String)> = tx
                .query_row(
                    "SELECT id, body_json FROM feed_items WHERE user_id=?1 AND approval_id=?2 LIMIT 1",
                    params![user, approval_id],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()?;
            let Some((id, raw)) = row else {
                return Ok(false);
            };
            let mut body: Value = serde_json::from_str(&raw).unwrap_or_else(|_| json!({}));
            if let Some(o) = body.as_object_mut() {
                let entry = o
                    .entry("approval")
                    .or_insert_with(|| json!({"id": approval_id, "state": state}));
                if let Some(ao) = entry.as_object_mut() {
                    ao.insert("id".into(), json!(approval_id));
                    ao.insert("state".into(), json!(state));
                }
            }
            let updated = tx.execute(
                "UPDATE feed_items SET body_json=?3 WHERE user_id=?1 AND id=?2",
                params![user, id, body.to_string()],
            )?;
            tx.commit()?;
            Ok(updated > 0)
        })
    }

    /// Marks any still-open approval feed cards belonging to `(user, run_id)` as `expired`.
    pub fn expire_run_approvals(&self, user: &str, run_id: &str) -> Result<usize> {
        self.with(|c| {
            let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let changed = expire_run_approvals_in(&tx, user, run_id)?;
            tx.commit()?;
            Ok(changed)
        })
    }

    /// The user's feed, newest first, without dismissed items. `before` is a `createdAt` cursor.
    pub fn feed(
        &self,
        user: &str,
        channel: Option<&str>,
        before: Option<i64>,
        limit: i64,
    ) -> Result<Vec<FeedItem>> {
        self.with(|c| {
            let mut stmt = c.prepare(&format!(
                "SELECT {FEED_COLS} FROM feed_items WHERE user_id=?1 AND dismissed_at IS NULL \
                 AND (?2 IS NULL OR channel=?2) AND (?3 IS NULL OR created_at<?3) AND {FEED_NOT_ARCHIVED} \
                 ORDER BY created_at DESC, id DESC LIMIT ?4"
            ))?;
            let rows = stmt.query_map(params![user, channel, before, limit], feed_of)?;
            rows.collect()
        })
    }

    /// Marks a feed item of `user` read (`dismiss` false) or dismissed. False: no such item of
    /// this user. A second mark keeps the first time.
    pub fn mark_feed(&self, user: &str, id: &str, dismiss: bool, now: i64) -> Result<bool> {
        let sql = if dismiss {
            "UPDATE feed_items SET dismissed_at=COALESCE(dismissed_at,?3), read_at=COALESCE(read_at,?3) WHERE user_id=?1 AND id=?2"
        } else {
            "UPDATE feed_items SET read_at=COALESCE(read_at,?3) WHERE user_id=?1 AND id=?2"
        };
        self.with(|c| c.execute(sql, params![user, id, now]).map(|n| n > 0))
    }

    /// `(unread, needsYou, running)` for the rail badge: unread undismissed feed items, the user's
    /// runs waiting on them, and their active runs.
    pub fn counts(&self, user: &str) -> Result<(i64, i64, i64)> {
        self.with(|c| {
            let unread = c.query_row(
                &format!("SELECT COUNT(*) FROM feed_items WHERE user_id=?1 AND read_at IS NULL AND dismissed_at IS NULL AND {FEED_NOT_ARCHIVED}"),
                [user],
                |r| r.get(0),
            )?;
            let needs = c.query_row(
                "SELECT COUNT(*) FROM runs WHERE user_id=?1 AND state='needs-input'",
                [user],
                |r| r.get(0),
            )?;
            let running = c.query_row(
                "SELECT COUNT(*) FROM runs WHERE user_id=?1 AND state IN ('queued','running')",
                [user],
                |r| r.get(0),
            )?;
            Ok((unread, needs, running))
        })
    }

    /// Feed items of `user` created since `since` (for "while you were away").
    pub fn feed_since(&self, user: &str, since: i64) -> Result<Vec<FeedItem>> {
        self.with(|c| {
            let mut stmt = c.prepare(&format!(
                "SELECT {FEED_COLS} FROM feed_items WHERE user_id=?1 AND created_at>=?2 AND dismissed_at IS NULL AND {FEED_NOT_ARCHIVED} \
                 ORDER BY created_at DESC LIMIT 50"
            ))?;
            let rows = stmt.query_map(params![user, since], feed_of)?;
            rows.collect()
        })
    }

    // ---- audit ----

    pub fn audit(&self, user: &str, at: i64, a: &Audit<'_>) -> Result<()> {
        self.with(|c| {
            c.execute(
                "INSERT INTO audit(user_id,at,run_id,actor,action,target,outcome,detail_code) VALUES(?1,?2,?3,?4,?5,?6,?7,?8)",
                params![user, at, a.run_id, a.actor, a.action, a.target, a.outcome, a.detail_code],
            )
            .map(|_| ())
        })
    }

    /// The user's audit rows, newest first; `before` is an id cursor.
    pub fn audit_entries(
        &self,
        user: &str,
        before: Option<i64>,
        limit: i64,
    ) -> Result<Vec<AuditEntry>> {
        self.with(|c| {
            let mut stmt = c.prepare(
                "SELECT id,at,run_id,actor,action,target,outcome,detail_code FROM audit \
                 WHERE user_id=?1 AND (?2 IS NULL OR id<?2) ORDER BY id DESC LIMIT ?3",
            )?;
            let rows = stmt.query_map(params![user, before, limit], |r| {
                Ok(AuditEntry {
                    id: r.get(0)?,
                    at: r.get(1)?,
                    run_id: r.get(2)?,
                    actor: r.get(3)?,
                    action: r.get(4)?,
                    target: r.get(5)?,
                    outcome: r.get(6)?,
                    detail_code: r.get(7)?,
                })
            })?;
            rows.collect()
        })
    }

    /// PLAN.md section 5 S1 risk: feed items older than 90 days, and a user's runs beyond the newest
    /// 200 (ended ones only; their events go with them). The audit is never pruned.
    pub fn prune(&self, now: i64) -> Result<()> {
        self.with(|c| {
            c.execute(
                "DELETE FROM feed_items WHERE created_at<?1",
                [now - KEEP_FEED_MS],
            )?;
            let old = format!(
                "SELECT id FROM runs r WHERE state NOT IN {ACTIVE} AND \
                 (SELECT COUNT(*) FROM runs n WHERE n.user_id=r.user_id AND n.created_at>r.created_at)>=?1"
            );
            c.execute(
                &format!("DELETE FROM run_events WHERE run_id IN ({old})"),
                [KEEP_RUNS],
            )?;
            c.execute(&format!("DELETE FROM runs WHERE id IN ({old})"), [KEEP_RUNS])?;
            Ok(())
        })
    }
}

/// A new feed item (`body` is the v2 `FeedItem` variant without id/kind/channel/when/title).
#[derive(Debug, Clone, Copy)]
pub struct NewFeed<'a> {
    pub run_id: Option<&'a str>,
    pub kind: &'a str,
    pub channel: &'a str,
    pub title: &'a str,
    pub body: &'a Value,
}

/// Canonical yield/resume reason when a background run steps aside for interactive traffic.
pub const YIELD_REASON_USER_WAITING: &str = "user_waiting";

/// Formats an allowlisted step wait reason and optional monotonic duration for `run_events.arg`.
pub fn format_step_wait_arg(reason: &str, duration_ms: Option<u64>) -> String {
    match duration_ms {
        Some(ms) => format!("{reason}:{ms}"),
        None => reason.to_owned(),
    }
}

/// Parses an allowlisted step wait reason and optional duration from `run_events.arg`.
/// Rejects any non-allowlisted string so prompts, model ids, and Diary text can never pass through.
pub fn parse_step_wait_arg(arg: Option<&str>) -> (Option<&'static str>, Option<u64>) {
    let Some(raw) = arg else {
        return (None, None);
    };
    let (reason_raw, dur_raw) = match raw.split_once(':') {
        Some((r, d)) => (r, Some(d)),
        None => (raw, None),
    };
    if reason_raw != YIELD_REASON_USER_WAITING {
        return (None, None);
    }
    let duration_ms = dur_raw.and_then(|d| d.parse::<u64>().ok());
    (Some(YIELD_REASON_USER_WAITING), duration_ms)
}

/// A new row of a run's log.
#[derive(Debug, Clone, Copy, Default)]
pub struct NewEvent<'a> {
    pub event: &'a str,
    pub step: Option<&'a str>,
    pub tool: Option<&'a str>,
    pub arg: Option<&'a str>,
    pub ok: Option<bool>,
}

fn supersede_in(
    tx: &rusqlite::Transaction<'_>,
    now: i64,
) -> rusqlite::Result<Vec<(String, String)>> {
    let rows: Vec<(String, String)> = {
        // A `loading` row with no warm-up on record is left alone (restart recovery handles it).
        let mut stmt = tx.prepare(
            "SELECT user_id,id FROM runs WHERE state='queued' AND (reason='no-model' OR \
             (reason='loading' AND (SELECT MAX(a.at) FROM audit a WHERE a.user_id=runs.user_id \
             AND a.run_id=runs.id AND a.action=?1) < ?2))",
        )?;
        let it = stmt.query_map(params![WARM_UP_ACTION, now - STALE_LOADING_MS], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })?;
        it.collect::<rusqlite::Result<_>>()?
    };
    for (u, id) in &rows {
        tx.execute(
            "UPDATE runs SET state='cancelled', error_code='superseded', ended_at=?3, reason=NULL \
             WHERE user_id=?1 AND id=?2 AND state='queued'",
            params![u, id, now],
        )?;
    }
    Ok(rows)
}


fn expire_run_approvals_in(
    tx: &rusqlite::Transaction<'_>,
    user: &str,
    run_id: &str,
) -> rusqlite::Result<usize> {
    let rows: Vec<(String, String, String)> = {
        let mut stmt = tx.prepare(
            "SELECT id, approval_id, body_json FROM feed_items \
             WHERE user_id=?1 AND run_id=?2 AND approval_id IS NOT NULL",
        )?;
        let mapped = stmt.query_map(params![user, run_id], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })?;
        mapped.collect::<rusqlite::Result<_>>()?
    };
    let mut changed = 0usize;
    for (id, aid, raw) in rows {
        let mut body: Value = serde_json::from_str(&raw).unwrap_or_else(|_| json!({}));
        let is_open = body
            .pointer("/approval/state")
            .and_then(Value::as_str)
            == Some("open");
        if !is_open {
            continue;
        }
        if let Some(ao) = body.get_mut("approval").and_then(Value::as_object_mut) {
            ao.insert("id".into(), json!(aid));
            ao.insert("state".into(), json!("expired"));
        }
        changed += tx.execute(
            "UPDATE feed_items SET body_json=?3 WHERE user_id=?1 AND id=?2",
            params![user, id, body.to_string()],
        )?;
    }
    Ok(changed)
}

fn admin_in(c: &Connection) -> rusqlite::Result<Admin> {
    c.query_row(
        "SELECT enabled,global_token_cap,allowed_users,task_tools_enabled FROM agent_admin WHERE id=1",
        [],
        |r| {
            let users: String = r.get(2)?;
            Ok(Admin {
                enabled: r.get::<_, i64>(0)? != 0,
                global_token_cap: r.get(1)?,
                allowed_users: serde_json::from_str(&users).unwrap_or_default(),
                task_tools_enabled: r.get::<_, i64>(3)? != 0,
            })
        },
    )
    .optional()
    .map(Option::unwrap_or_default)
}

fn put_admin_in(c: &Connection, a: &Admin) -> rusqlite::Result<()> {
    let users = serde_json::to_string(&a.allowed_users).unwrap_or_else(|_| "[]".to_owned());
    c.execute(
        "INSERT INTO agent_admin(id,enabled,global_token_cap,allowed_users,task_tools_enabled) VALUES(1,?1,?2,?3,?4) \
         ON CONFLICT(id) DO UPDATE SET enabled=?1, global_token_cap=?2, allowed_users=?3, task_tools_enabled=?4",
        params![
            i64::from(a.enabled),
            a.global_token_cap,
            users,
            i64::from(a.task_tools_enabled)
        ],
    )
    .map(|_| ())
}

fn agent_settings_col_set(c: &Connection) -> rusqlite::Result<std::collections::HashSet<String>> {
    let mut st = c.prepare("PRAGMA table_info(agent_settings)")?;
    let cols: std::collections::HashSet<String> = st
        .query_map([], |r| r.get::<_, String>(1))?
        .collect::<rusqlite::Result<_>>()?;
    Ok(cols)
}

fn agent_settings_has_quiet_cols(c: &Connection) -> rusqlite::Result<bool> {
    let cols = agent_settings_col_set(c)?;
    Ok(cols.contains("quiet_start_hour") && cols.contains("quiet_end_hour"))
}

fn agent_settings_has_attention_cols(c: &Connection) -> rusqlite::Result<bool> {
    let cols = agent_settings_col_set(c)?;
    Ok(cols.contains("max_proactive_per_day")
        && cols.contains("min_proactive_gap_secs")
        && cols.contains("quiet_start_min")
        && cols.contains("quiet_end_min")
        && cols.contains("waiting_fade_hours")
        && cols.contains("max_promises"))
}

fn ensure_agent_settings_quiet_cols(c: &Connection) -> rusqlite::Result<()> {
    let cols = agent_settings_col_set(c)?;
    if !cols.contains("quiet_start_hour") {
        c.execute(
            "ALTER TABLE agent_settings ADD COLUMN quiet_start_hour INTEGER NOT NULL DEFAULT 22",
            [],
        )?;
    }
    if !cols.contains("quiet_end_hour") {
        c.execute(
            "ALTER TABLE agent_settings ADD COLUMN quiet_end_hour INTEGER NOT NULL DEFAULT 7",
            [],
        )?;
    }
    Ok(())
}

fn ensure_agent_settings_attention_cols(c: &Connection) -> rusqlite::Result<()> {
    let cols = agent_settings_col_set(c)?;
    if !cols.contains("max_proactive_per_day") {
        c.execute(
            "ALTER TABLE agent_settings ADD COLUMN max_proactive_per_day INTEGER NOT NULL DEFAULT 3",
            [],
        )?;
    }
    if !cols.contains("min_proactive_gap_secs") {
        c.execute(
            "ALTER TABLE agent_settings ADD COLUMN min_proactive_gap_secs INTEGER NOT NULL DEFAULT 7200",
            [],
        )?;
    }
    if !cols.contains("quiet_start_min") {
        c.execute(
            "ALTER TABLE agent_settings ADD COLUMN quiet_start_min INTEGER NOT NULL DEFAULT 1350",
            [],
        )?;
    }
    if !cols.contains("quiet_end_min") {
        c.execute(
            "ALTER TABLE agent_settings ADD COLUMN quiet_end_min INTEGER NOT NULL DEFAULT 480",
            [],
        )?;
    }
    if !cols.contains("waiting_fade_hours") {
        c.execute(
            "ALTER TABLE agent_settings ADD COLUMN waiting_fade_hours INTEGER NOT NULL DEFAULT 72",
            [],
        )?;
    }
    if !cols.contains("max_promises") {
        c.execute(
            "ALTER TABLE agent_settings ADD COLUMN max_promises INTEGER NOT NULL DEFAULT 4",
            [],
        )?;
    }
    Ok(())
}

fn settings_has_non_default_attention(s: &Settings) -> bool {
    s.max_proactive_per_day != DEFAULT_MAX_PROACTIVE_PER_DAY
        || s.min_proactive_gap_secs != DEFAULT_MIN_PROACTIVE_GAP_SECS
        || s.quiet_start_min != DEFAULT_QUIET_START_MIN
        || s.quiet_end_min != DEFAULT_QUIET_END_MIN
        || s.waiting_fade_hours != DEFAULT_WAITING_FADE_HOURS
        || s.max_promises != DEFAULT_MAX_PROMISES
}

fn settings_in(c: &Connection, user: &str) -> rusqlite::Result<Settings> {
    let has_quiet = agent_settings_has_quiet_cols(c)?;
    let has_attn = agent_settings_has_attention_cols(c)?;
    let mut s = if has_quiet {
        c.query_row(
            "SELECT paused,full_auto,daily_token_cap,max_run_secs,quiet_start_hour,quiet_end_hour              FROM agent_settings WHERE user_id=?1",
            [user],
            |r| {
                let qs: i64 = r.get(4)?;
                let qe: i64 = r.get(5)?;
                Ok(Settings {
                    paused: r.get::<_, i64>(0)? != 0,
                    full_auto: r.get::<_, i64>(1)? != 0,
                    daily_token_cap: r.get(2)?,
                    max_run_secs: r.get(3)?,
                    quiet_start_hour: u8::try_from(qs.clamp(0, 23))
                        .unwrap_or(DEFAULT_QUIET_START_HOUR),
                    quiet_end_hour: u8::try_from(qe.clamp(0, 23))
                        .unwrap_or(DEFAULT_QUIET_END_HOUR),
                    ..Settings::default()
                })
            },
        )
        .optional()?
        .unwrap_or_default()
    } else {
        c.query_row(
            "SELECT paused,full_auto,daily_token_cap,max_run_secs FROM agent_settings WHERE user_id=?1",
            [user],
            |r| {
                Ok(Settings {
                    paused: r.get::<_, i64>(0)? != 0,
                    full_auto: r.get::<_, i64>(1)? != 0,
                    daily_token_cap: r.get(2)?,
                    max_run_secs: r.get(3)?,
                    ..Settings::default()
                })
            },
        )
        .optional()?
        .unwrap_or_default()
    };
    if has_attn {
        if let Some((mpd, gap, qsm, qem, fade, mp)) = c
            .query_row(
                "SELECT max_proactive_per_day,min_proactive_gap_secs,quiet_start_min,quiet_end_min,waiting_fade_hours,max_promises                  FROM agent_settings WHERE user_id=?1",
                [user],
                |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, i64>(1)?,
                        r.get::<_, i64>(2)?,
                        r.get::<_, i64>(3)?,
                        r.get::<_, i64>(4)?,
                        r.get::<_, i64>(5)?,
                    ))
                },
            )
            .optional()?
        {
            s.max_proactive_per_day = u8::try_from(mpd.clamp(1, 24)).unwrap_or(DEFAULT_MAX_PROACTIVE_PER_DAY);
            s.min_proactive_gap_secs = gap.clamp(60, 86_400);
            s.quiet_start_min = u16::try_from(qsm.clamp(0, 1_439)).unwrap_or(DEFAULT_QUIET_START_MIN);
            s.quiet_end_min = u16::try_from(qem.clamp(0, 1_439)).unwrap_or(DEFAULT_QUIET_END_MIN);
            s.waiting_fade_hours = u16::try_from(fade.clamp(1, 720)).unwrap_or(DEFAULT_WAITING_FADE_HOURS);
            s.max_promises = u8::try_from(mp.clamp(1, 10)).unwrap_or(DEFAULT_MAX_PROMISES);
        }
    }
    Ok(s)
}

fn put_settings_in(
    c: &Connection,
    user: &str,
    s: &Settings,
    allow_quiet_ddl: bool,
    allow_attention_ddl: bool,
) -> rusqlite::Result<()> {
    let has_quiet = agent_settings_has_quiet_cols(c)?;
    let write_quiet = if has_quiet {
        true
    } else if allow_quiet_ddl
        && (s.quiet_start_hour != DEFAULT_QUIET_START_HOUR
            || s.quiet_end_hour != DEFAULT_QUIET_END_HOUR)
    {
        ensure_agent_settings_quiet_cols(c)?;
        true
    } else {
        false
    };

    if write_quiet {
        let qs = i64::from(s.quiet_start_hour % 24);
        let qe = i64::from(s.quiet_end_hour % 24);
        c.execute(
            "INSERT INTO agent_settings(user_id,paused,full_auto,daily_token_cap,max_run_secs,quiet_start_hour,quiet_end_hour)              VALUES(?1,?2,?3,?4,?5,?6,?7)              ON CONFLICT(user_id) DO UPDATE SET paused=?2, full_auto=?3, daily_token_cap=?4, max_run_secs=?5, quiet_start_hour=?6, quiet_end_hour=?7",
            params![
                user,
                i64::from(s.paused),
                i64::from(s.full_auto),
                s.daily_token_cap,
                s.max_run_secs,
                qs,
                qe
            ],
        )?;
    } else {
        c.execute(
            "INSERT INTO agent_settings(user_id,paused,full_auto,daily_token_cap,max_run_secs)              VALUES(?1,?2,?3,?4,?5)              ON CONFLICT(user_id) DO UPDATE SET paused=?2, full_auto=?3, daily_token_cap=?4, max_run_secs=?5",
            params![
                user,
                i64::from(s.paused),
                i64::from(s.full_auto),
                s.daily_token_cap,
                s.max_run_secs
            ],
        )?;
    }

    let has_attn = agent_settings_has_attention_cols(c)?;
    let write_attn = if has_attn {
        true
    } else if allow_attention_ddl && settings_has_non_default_attention(s) {
        ensure_agent_settings_attention_cols(c)?;
        true
    } else {
        false
    };

    if write_attn {
        c.execute(
            "UPDATE agent_settings              SET max_proactive_per_day=?2, min_proactive_gap_secs=?3, quiet_start_min=?4,                  quiet_end_min=?5, waiting_fade_hours=?6, max_promises=?7              WHERE user_id=?1",
            params![
                user,
                i64::from(s.max_proactive_per_day.clamp(1, 24)),
                s.min_proactive_gap_secs.clamp(60, 86_400),
                i64::from(s.quiet_start_min.min(1_439)),
                i64::from(s.quiet_end_min.min(1_439)),
                i64::from(s.waiting_fade_hours.clamp(1, 720)),
                i64::from(s.max_promises.clamp(1, 10)),
            ],
        )?;
    }
    Ok(())
}

fn tokens_since(c: &Connection, user: Option<&str>, since: i64) -> rusqlite::Result<i64> {
    c.query_row(
        "SELECT COALESCE(SUM(tokens_in+tokens_out),0) FROM runs WHERE created_at>=?2 AND (?1 IS NULL OR user_id=?1)",
        params![user, since],
        |r| r.get(0),
    )
}

/// Validates an admin PUT's allowed-users list (account ids, bounded).
pub fn valid_allowed_users(v: &[String]) -> bool {
    v.len() <= MAX_ALLOWED_USERS
        && v.iter().all(|u| {
            !u.is_empty()
                && u.len() <= 64
                && u.bytes()
                    .all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_')
        })
}

#[cfg(test)]
mod tests;


/// Additive, rollback-safe migration: adds `task_tools_enabled` (default 1 / ON) to `agent_admin`
/// without bumping `SCHEMA`, so older binaries that SELECT only the original 3 columns keep working.
/// Structured Decide-Then-Speak ledger row (codes and hashes only; never raw prompts or Diary).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecisionEventRecord {
    pub id: i64,
    pub user_id: String,
    pub channel: String,
    pub run_id: Option<String>,
    pub at: i64,
    pub tier: i64,
    pub decision: String,
    pub reason_code: String,
    pub world_state_hash: String,
    pub latency_ms: i64,
    pub tokens_out: i64,
    pub suppressed_by: Option<String>,
}

/// Insert payload for [`Store::record_decision_event`].
#[derive(Debug, Clone)]
pub struct NewDecisionEvent<'a> {
    pub user_id: &'a str,
    pub channel: &'a str,
    pub run_id: Option<&'a str>,
    pub at: i64,
    pub tier: i64,
    pub decision: &'a str,
    pub reason_code: &'a str,
    pub world_state_hash: &'a str,
    pub latency_ms: i64,
    pub tokens_out: i64,
    pub suppressed_by: Option<&'a str>,
}

/// Hashes-only anti-repetition ring row (zero raw prose).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepetitionRingRow {
    pub id: i64,
    pub family: String,
    pub target_id: String,
    pub signature: String,
    pub world_state_hash: String,
    pub rationale_hash: String,
    pub ngram_fp: Vec<u64>,
    pub count: i64,
    pub last_at: i64,
}

/// Insert payload for [`Store::record_repetition_entry`].
#[derive(Debug, Clone)]
pub struct NewRepetitionRingEntry<'a> {
    pub user_id: &'a str,
    pub channel: &'a str,
    pub family: &'a str,
    pub target_id: &'a str,
    pub signature: &'a str,
    pub world_state_hash: &'a str,
    pub rationale_hash: &'a str,
    pub ngram_fp: &'a [u64],
    pub count: i64,
    pub last_at: i64,
}

/// Retention limits for Decide-Then-Speak storage, passed from the canonical contract (`M5`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DecideSpeakRetentionLimits {
    pub ring_max_entries_per_channel: i64,
    pub ring_ttl_ms: i64,
    pub ledger_max_rows: i64,
    pub ledger_ttl_ms: i64,
}

impl Default for DecideSpeakRetentionLimits {
    fn default() -> Self {
        Self {
            ring_max_entries_per_channel: 64,
            ring_ttl_ms: 1_209_600_000,
            ledger_max_rows: 10_000,
            ledger_ttl_ms: 2_592_000_000,
        }
    }
}

/// Output of [`Store::commit_decide_speak_emission`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecideSpeakCommitResult {
    pub ring_row_id: i64,
    pub feed_id: Option<String>,
    pub decision_event_id: i64,
}

fn decide_table_exists(conn: &Connection, table: &str) -> rusqlite::Result<bool> {
    let found: Option<i64> = conn
        .query_row(
            "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1 LIMIT 1",
            [table],
            |r| r.get(0),
        )
        .optional()?;
    Ok(found.is_some())
}

/// Lazy, additive, rollback-safe migration creating `agent_decision_events` and
/// `agent_repetition_ring` inside the first Decide-Then-Speak write transaction (zero DDL when
/// `NOEVIA_DECIDE_SPEAK_V1` is OFF, and no `SCHEMA` bump so older v4 binaries stay compatible).
fn ensure_decide_speak_tables_tx(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS agent_decision_events(
             id INTEGER PRIMARY KEY AUTOINCREMENT,
             user_id TEXT NOT NULL,
             channel TEXT NOT NULL,
             run_id TEXT,
             at INTEGER NOT NULL,
             tier INTEGER NOT NULL,
             decision TEXT NOT NULL,
             reason_code TEXT NOT NULL,
             world_state_hash TEXT NOT NULL,
             latency_ms INTEGER NOT NULL,
             tokens_out INTEGER NOT NULL,
             suppressed_by TEXT
         );
         CREATE INDEX IF NOT EXISTS idx_decision_events_user_at
             ON agent_decision_events(user_id, at DESC, id DESC);
         CREATE TABLE IF NOT EXISTS agent_repetition_ring(
             id INTEGER PRIMARY KEY AUTOINCREMENT,
             user_id TEXT NOT NULL,
             channel TEXT NOT NULL,
             family TEXT NOT NULL,
             target_id TEXT NOT NULL,
             signature TEXT NOT NULL,
             world_state_hash TEXT NOT NULL,
             rationale_hash TEXT NOT NULL,
             ngram_fp_json TEXT NOT NULL,
             count INTEGER NOT NULL DEFAULT 1,
             last_at INTEGER NOT NULL
         );
         CREATE INDEX IF NOT EXISTS idx_rep_ring_user_chan
             ON agent_repetition_ring(user_id, channel, last_at DESC, id DESC);",
    )
}

fn insert_decision_event_in(
    tx: &Connection,
    ev: &NewDecisionEvent<'_>,
    limits: DecideSpeakRetentionLimits,
) -> rusqlite::Result<i64> {
    tx.execute(
        "INSERT INTO agent_decision_events          (user_id, channel, run_id, at, tier, decision, reason_code, world_state_hash,           latency_ms, tokens_out, suppressed_by)          VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
        params![
            ev.user_id,
            ev.channel,
            ev.run_id,
            ev.at,
            ev.tier,
            ev.decision,
            ev.reason_code,
            ev.world_state_hash,
            ev.latency_ms,
            ev.tokens_out,
            ev.suppressed_by,
        ],
    )?;
    let row_id = tx.last_insert_rowid();
    let cutoff = ev.at.saturating_sub(limits.ledger_ttl_ms.max(0));
    let max_rows = limits.ledger_max_rows.max(1);
    // M3: BOTH retention DELETEs are strictly scoped by `user_id` so one user can never prune
    // another user's decision ledger.
    tx.execute(
        "DELETE FROM agent_decision_events WHERE user_id = ?1 AND at < ?2",
        params![ev.user_id, cutoff],
    )?;
    tx.execute(
        "DELETE FROM agent_decision_events WHERE user_id = ?1 AND id NOT IN          (SELECT id FROM agent_decision_events WHERE user_id = ?1 ORDER BY at DESC, id DESC LIMIT ?2)",
        params![ev.user_id, max_rows],
    )?;
    Ok(row_id)
}

fn insert_repetition_entry_in(
    tx: &Connection,
    entry: &NewRepetitionRingEntry<'_>,
    limits: DecideSpeakRetentionLimits,
) -> rusqlite::Result<i64> {
    let ngram_json = serde_json::to_string(entry.ngram_fp).unwrap_or_else(|_| "[]".to_owned());
    tx.execute(
        "INSERT INTO agent_repetition_ring          (user_id, channel, family, target_id, signature, world_state_hash,           rationale_hash, ngram_fp_json, count, last_at)          VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
        params![
            entry.user_id,
            entry.channel,
            entry.family,
            entry.target_id,
            entry.signature,
            entry.world_state_hash,
            entry.rationale_hash,
            ngram_json,
            entry.count,
            entry.last_at,
        ],
    )?;
    let row_id = tx.last_insert_rowid();
    let cutoff = entry.last_at.saturating_sub(limits.ring_ttl_ms.max(0));
    let max_entries = limits.ring_max_entries_per_channel.max(1);
    tx.execute(
        "DELETE FROM agent_repetition_ring WHERE user_id = ?1 AND channel = ?2 AND last_at < ?3",
        params![entry.user_id, entry.channel, cutoff],
    )?;
    tx.execute(
        "DELETE FROM agent_repetition_ring WHERE user_id = ?1 AND channel = ?2 AND id NOT IN          (SELECT id FROM agent_repetition_ring WHERE user_id = ?1 AND channel = ?2           ORDER BY last_at DESC, id DESC LIMIT ?3)",
        params![entry.user_id, entry.channel, max_entries],
    )?;
    Ok(row_id)
}

/// Backwards-compatible nullable column migration on `runs` for the SHA-256 hash of the
/// verified Tier 1 Core Constitution active when the run dispatched (no `SCHEMA` bump so older
/// v4 binaries stay compatible).
fn ensure_runs_constitution_sha256(conn: &Connection) -> Result<()> {
    let mut existing = std::collections::HashSet::new();
    {
        let mut st = conn.prepare("PRAGMA table_info(runs)")?;
        let rows = st.query_map([], |r| r.get::<_, String>(1))?;
        for col in rows {
            existing.insert(col?);
        }
    }
    if !existing.is_empty() && !existing.contains("constitution_sha256") {
        conn.execute(
            "ALTER TABLE runs ADD COLUMN constitution_sha256 TEXT",
            [],
        )?;
    }
    Ok(())
}

fn ensure_agent_admin_task_tools(conn: &Connection) -> Result<()> {
    let mut existing = std::collections::HashSet::new();
    {
        let mut st = conn.prepare("PRAGMA table_info(agent_admin)")?;
        let rows = st.query_map([], |r| r.get::<_, String>(1))?;
        for col in rows {
            existing.insert(col?);
        }
    }
    if !existing.contains("task_tools_enabled") {
        conn.execute(
            "ALTER TABLE agent_admin ADD COLUMN task_tools_enabled INTEGER NOT NULL DEFAULT 1",
            [],
        )?;
    }
    Ok(())
}

fn migrate_agent_channels_v3(conn: &Connection) -> Result<()> {
    let mut existing = std::collections::HashSet::new();
    {
        let mut st = conn.prepare("PRAGMA table_info(agent_channels)")?;
        let rows = st.query_map([], |r| r.get::<_, String>(1))?;
        for col in rows {
            existing.insert(col?);
        }
    }
    for (col, ddl) in [
        ("project_id", "ALTER TABLE agent_channels ADD COLUMN project_id TEXT NOT NULL DEFAULT ''"),
        ("memory_namespace", "ALTER TABLE agent_channels ADD COLUMN memory_namespace TEXT NOT NULL DEFAULT ''"),
        ("persona_prompt", "ALTER TABLE agent_channels ADD COLUMN persona_prompt TEXT NOT NULL DEFAULT ''"),
        ("worker_lane", "ALTER TABLE agent_channels ADD COLUMN worker_lane TEXT NOT NULL DEFAULT ''"),
    ] {
        if !existing.contains(col) {
            conn.execute(ddl, [])?;
        }
    }
    // Backfill any pre-v3 channel rows with deterministic 1:1 isolated backing store identifiers.
    conn.execute(
        "UPDATE agent_channels SET project_id = 'chanproj_' || id WHERE project_id IS NULL OR project_id = ''",
        [],
    )?;
    conn.execute(
        "UPDATE agent_channels SET memory_namespace = 'chan:' || user_id || ':' || id WHERE memory_namespace IS NULL OR memory_namespace = ''",
        [],
    )?;
    conn.execute(
        "UPDATE agent_channels SET worker_lane = 'lane_' || id WHERE worker_lane IS NULL OR worker_lane = ''",
        [],
    )?;
    Ok(())
}

const CHANNEL_COLS: &str =
    "id, user_id, name, created_at, project_id, memory_namespace, persona_prompt, worker_lane";

fn channel_of(r: &rusqlite::Row<'_>) -> rusqlite::Result<Channel> {
    Ok(Channel {
        id: r.get(0)?,
        user_id: r.get(1)?,
        name: r.get(2)?,
        created_at: r.get(3)?,
        project_id: r.get(4)?,
        memory_namespace: r.get(5)?,
        persona_prompt: r.get(6)?,
        worker_lane: r.get(7)?,
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Channel {
    pub id: String,
    pub user_id: String,
    pub name: String,
    pub created_at: i64,
    /// 1:1 private backing store project/mission folder identifier (never shared with Chat projects).
    pub project_id: String,
    /// Isolated memory namespace scoped strictly to this user + channel.
    pub memory_namespace: String,
    /// Optional channel specialty / persona instructions.
    pub persona_prompt: String,
    /// Dedicated worker lane identifier for isolated execution/steering.
    pub worker_lane: String,
}

impl Store {
    pub fn list_channels(&self, user: &str) -> Result<Vec<Channel>> {
        self.with(|conn| {
            let mut st = conn.prepare(&format!(
                "SELECT {CHANNEL_COLS} FROM agent_channels WHERE user_id = ?1 ORDER BY created_at ASC, id ASC"
            ))?;
            let rows = st.query_map([user], channel_of)?;
            let mut out = Vec::new();
            for row in rows {
                out.push(row?);
            }
            Ok(out)
        })
    }

    pub fn channel_by_name(&self, user: &str, name: &str) -> Result<Option<Channel>> {
        self.with(|conn| {
            conn.query_row(
                &format!(
                    "SELECT {CHANNEL_COLS} FROM agent_channels WHERE user_id = ?1 AND name = ?2"
                ),
                rusqlite::params![user, name],
                channel_of,
            )
            .optional()
        })
    }

    pub fn create_channel(&self, user: &str, name: &str, now: i64) -> Result<Channel> {
        self.create_channel_with(user, name, "", now)
    }

    pub fn create_channel_with(
        &self,
        user: &str,
        name: &str,
        persona_prompt: &str,
        now: i64,
    ) -> Result<Channel> {
        let id = format!("ch_{}", new_id());
        let project_id = format!("chanproj_{id}");
        let memory_namespace = format!("chan:{user}:{id}");
        let worker_lane = format!("lane_{id}");
        let conn = self.conn.lock().map_err(|_| Error::Unavailable)?;
        match conn.execute(
            "INSERT INTO agent_channels(id, user_id, name, created_at, project_id, memory_namespace, persona_prompt, worker_lane) \
             VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            rusqlite::params![
                id,
                user,
                name,
                now,
                project_id,
                memory_namespace,
                persona_prompt,
                worker_lane
            ],
        ) {
            Ok(_) => Ok(Channel {
                id,
                user_id: user.to_owned(),
                name: name.to_owned(),
                created_at: now,
                project_id,
                memory_namespace,
                persona_prompt: persona_prompt.to_owned(),
                worker_lane,
            }),
            Err(rusqlite::Error::SqliteFailure(err, _))
                if err.extended_code == rusqlite::ffi::SQLITE_CONSTRAINT_UNIQUE =>
            {
                Err(Error::Conflict)
            }
            Err(e) => Err(Error::from(e)),
        }
    }

    pub fn update_channel_persona(
        &self,
        user: &str,
        id: &str,
        persona_prompt: &str,
    ) -> Result<Option<Channel>> {
        self.with(|conn| {
            let n = conn.execute(
                "UPDATE agent_channels SET persona_prompt = ?1 WHERE id = ?2 AND user_id = ?3",
                rusqlite::params![persona_prompt, id, user],
            )?;
            if n == 0 {
                return Ok(None);
            }
            conn.query_row(
                &format!("SELECT {CHANNEL_COLS} FROM agent_channels WHERE id = ?1 AND user_id = ?2"),
                rusqlite::params![id, user],
                channel_of,
            )
            .optional()
        })
    }

    pub fn delete_channel(&self, user: &str, id: &str) -> Result<bool> {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX));
        Ok(self.delete_channel_returning_name(user, id, now)?.is_some())
    }

    /// Deletes a channel owned by `user` together with its feed messages, steers, and pending proposals,
    /// and ends its queued and running runs (`cancelled`/`channel-deleted`, archived), all in one
    /// `IMMEDIATE` transaction. Returns the deleted channel slug, so callers can clean up channel-bound
    /// schedules too, and the ids of the runs it ended, so their workers can be told.
    pub fn delete_channel_returning_name(
        &self,
        user: &str,
        id: &str,
        now: i64,
    ) -> Result<Option<(String, Vec<String>)>> {
        self.with(|conn| {
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let name: Option<String> = tx
                .query_row(
                    "SELECT name FROM agent_channels WHERE id = ?1 AND user_id = ?2",
                    rusqlite::params![id, user],
                    |r| r.get(0),
                )
                .optional()?;
            let Some(ch_name) = name else {
                return Ok(None);
            };
            let n = tx.execute(
                "DELETE FROM agent_channels WHERE id = ?1 AND user_id = ?2",
                rusqlite::params![id, user],
            )?;
            if n > 0 {
                tx.execute(
                    "DELETE FROM agent_feed_messages WHERE user_id = ?1 AND channel = ?2",
                    rusqlite::params![user, ch_name],
                )?;
                tx.execute(
                    "DELETE FROM agent_channel_steers WHERE user_id = ?1 AND channel = ?2",
                    rusqlite::params![user, ch_name],
                )?;
                tx.execute(
                    "DELETE FROM agent_schedule_proposals WHERE user_id = ?1 AND channel = ?2",
                    rusqlite::params![user, ch_name],
                )?;
            }
            let mut ended: Vec<String> = Vec::new();
            if n > 0 {
                let mut stmt = tx.prepare(&format!(
                    "SELECT id FROM runs WHERE user_id = ?1 AND lower(channel) = lower(?2) AND state IN {ACTIVE}"
                ))?;
                let rows = stmt.query_map(rusqlite::params![user, ch_name], |r| r.get(0))?;
                ended = rows.collect::<rusqlite::Result<_>>()?;
                drop(stmt);
                for run in &ended {
                    tx.execute(
                        "UPDATE runs SET state='cancelled', error_code='channel-deleted', ended_at=?3, \
                         reason=NULL, archived=1 WHERE user_id = ?1 AND id = ?2",
                        rusqlite::params![user, run, now],
                    )?;
                }
            }
            tx.commit()?;
            Ok(if n > 0 { Some((ch_name, ended)) } else { None })
        })
    }

    pub fn add_feed_message(
        &self,
        user: &str,
        msg: NewFeedMessage<'_>,
        now: i64,
    ) -> Result<FeedMessage> {
        let id = format!("fm_{}", new_id());
        let meta_json = msg.meta.to_string();
        self.with(|conn| {
            conn.execute(
                "INSERT INTO agent_feed_messages(id, user_id, channel, role, body, action, run_id, target_channel, meta_json, created_at) \
                 VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
                rusqlite::params![
                    id,
                    user,
                    msg.channel,
                    msg.role,
                    msg.body,
                    msg.action,
                    msg.run_id,
                    msg.target_channel,
                    meta_json,
                    now,
                ],
            )?;
            Ok(FeedMessage {
                id,
                user_id: user.to_owned(),
                channel: msg.channel.to_owned(),
                role: msg.role.to_owned(),
                body: msg.body.to_owned(),
                action: msg.action.to_owned(),
                run_id: msg.run_id.map(str::to_owned),
                target_channel: msg.target_channel.map(str::to_owned),
                meta: msg.meta.clone(),
                created_at: now,
            })
        })
    }

    /// A run's later reply in a conversation. A channel deleted since the request gets nothing, so a
    /// new channel of the same name does not start with it. True when the message was stored.
    pub fn add_feed_reply(&self, user: &str, msg: NewFeedMessage<'_>, now: i64) -> Result<bool> {
        let id = format!("fm_{}", new_id());
        let meta_json = msg.meta.to_string();
        self.with(|conn| {
            let n = conn.execute(
                "INSERT INTO agent_feed_messages(id, user_id, channel, role, body, action, run_id, target_channel, meta_json, created_at) \
                 SELECT ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10 \
                 WHERE ?3 = '' OR EXISTS(SELECT 1 FROM agent_channels WHERE user_id = ?2 AND name = ?3)",
                rusqlite::params![
                    id,
                    user,
                    msg.channel,
                    msg.role,
                    msg.body,
                    msg.action,
                    msg.run_id,
                    msg.target_channel,
                    meta_json,
                    now,
                ],
            )?;
            Ok(n > 0)
        })
    }

    /// Lists conversational feed messages strictly scoped to `(user, channel)` (empty string = `Everything`), oldest first.
    pub fn list_feed_messages(
        &self,
        user: &str,
        channel: Option<&str>,
        limit: i64,
    ) -> Result<Vec<FeedMessage>> {
        let ch = channel.unwrap_or("");
        let n = limit.clamp(1, 200);
        self.with(|conn| {
            let mut st = conn.prepare(
                "SELECT id, user_id, channel, role, body, action, run_id, target_channel, meta_json, created_at \
                 FROM agent_feed_messages \
                 WHERE user_id = ?1 AND channel = ?2 \
                 ORDER BY created_at DESC, rowid DESC \
                 LIMIT ?3",
            )?;
            let rows = st.query_map(rusqlite::params![user, ch, n], |r| {
                let raw_meta: String = r.get(8)?;
                Ok(FeedMessage {
                    id: r.get(0)?,
                    user_id: r.get(1)?,
                    channel: r.get(2)?,
                    role: r.get(3)?,
                    body: r.get(4)?,
                    action: r.get(5)?,
                    run_id: r.get(6)?,
                    target_channel: r.get(7)?,
                    meta: serde_json::from_str(&raw_meta).unwrap_or_else(|_| json!({})),
                    created_at: r.get(9)?,
                })
            })?;
            let mut out = Vec::new();
            for row in rows {
                out.push(row?);
            }
            out.reverse();
            Ok(out)
        })
    }

    /// Returns the newest active (`queued`/`running`) run for `(user, channel)` when steering is eligible.
    /// When `channel` is `None` (`Everything` with no `#channel` mention), only unscoped `"tasks"` runs match —
    /// isolated `#channel` runs and `"brief"` runs are never implicitly steered without an explicit mention.
    pub fn active_run_in_channel(
        &self,
        user: &str,
        channel: Option<&str>,
    ) -> Result<Option<Run>> {
        let target = channel.unwrap_or("tasks");
        self.with(|conn| {
            conn.query_row(
                &format!(
                    "SELECT {RUN_COLS} FROM runs \
                     WHERE user_id = ?1 AND archived = 0 AND state IN ('queued','running') \
                       AND channel = ?2 \
                     ORDER BY created_at DESC LIMIT 1"
                ),
                rusqlite::params![user, target],
                run_of,
            )
            .optional()
        })
    }

    /// Atomically verifies that `run_id` belongs to `(user, channel)`, is still active, and has not
    /// yet entered a non-steerable single-shot completion, then queues the steer inside the same
    /// `IMMEDIATE` transaction.
    pub fn queue_channel_steer_if_steerable(
        &self,
        user: &str,
        channel: &str,
        worker_lane: &str,
        run_id: &str,
        instruction: &str,
        now: i64,
    ) -> Result<SteerQueueOutcome> {
        let id = format!("st_{}", new_id());
        self.with(|conn| {
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let state: Option<String> = tx
                .query_row(
                    "SELECT state FROM runs \
                     WHERE id = ?1 AND user_id = ?2 AND channel = ?3 AND archived = 0",
                    rusqlite::params![run_id, user, channel],
                    |r| r.get(0),
                )
                .optional()?;
            let Some(state) = state else {
                return Ok(SteerQueueOutcome::NotActive);
            };
            if state != "queued" && state != "running" {
                return Ok(SteerQueueOutcome::NotActive);
            }
            if state == "running" {
                let last_model: Option<(String, Option<String>)> = tx
                    .query_row(
                        "SELECT event, arg FROM run_events \
                         WHERE run_id = ?1 AND user_id = ?2 AND tool = 'model.complete' \
                         ORDER BY seq DESC LIMIT 1",
                        rusqlite::params![run_id, user],
                        |r| Ok((r.get(0)?, r.get(1)?)),
                    )
                    .optional()?;
                if let Some((ev, arg)) = last_model {
                    let yielded = ev == "tool.completed" && arg.as_deref() == Some("yielded");
                    if !yielded {
                        return Ok(SteerQueueOutcome::PastSteerablePoint);
                    }
                }
            }
            tx.execute(
                "INSERT INTO agent_channel_steers(id, user_id, channel, worker_lane, run_id, instruction, created_at, applied_at) \
                 VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, NULL)",
                rusqlite::params![id, user, channel, worker_lane, run_id, instruction, now],
            )?;
            tx.commit()?;
            Ok(SteerQueueOutcome::Queued(ChannelSteer {
                id,
                user_id: user.to_owned(),
                channel: channel.to_owned(),
                worker_lane: worker_lane.to_owned(),
                run_id: run_id.to_owned(),
                instruction: instruction.to_owned(),
                created_at: now,
                applied_at: None,
            }))
        })
    }

    /// Atomically reads all unapplied (`applied_at IS NULL`) steers strictly scoped to
    /// `(user, channel, worker_lane, run_id)`, marks them applied, AND records the attempt's
    /// `step.steer_cutoff` event (`tool = 'model.complete'`) in the SAME `IMMEDIATE` transaction.
    ///
    /// This closes the race window between taking steers and dispatching `engine.complete`: any steer
    /// committed before this transaction is guaranteed into the prompt body, and any steer arriving
    /// after immediately receives `SteerQueueOutcome::PastSteerablePoint` rather than being lost.
    pub fn take_pending_channel_steers_and_close_window(
        &self,
        user: &str,
        channel: &str,
        worker_lane: &str,
        run_id: &str,
        model: &str,
        now: i64,
    ) -> Result<Vec<ChannelSteer>> {
        self.with(|conn| {
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let mut out = Vec::new();
            {
                let mut st = tx.prepare(
                    "SELECT id, user_id, channel, worker_lane, run_id, instruction, created_at \
                     FROM agent_channel_steers \
                     WHERE user_id = ?1 AND channel = ?2 AND worker_lane = ?3 AND run_id = ?4 \
                       AND applied_at IS NULL \
                     ORDER BY created_at ASC, rowid ASC",
                )?;
                let rows = st.query_map(rusqlite::params![user, channel, worker_lane, run_id], |r| {
                    Ok(ChannelSteer {
                        id: r.get(0)?,
                        user_id: r.get(1)?,
                        channel: r.get(2)?,
                        worker_lane: r.get(3)?,
                        run_id: r.get(4)?,
                        instruction: r.get(5)?,
                        created_at: r.get(6)?,
                        applied_at: Some(now),
                    })
                })?;
                for row in rows {
                    out.push(row?);
                }
            }
            for s in &out {
                tx.execute(
                    "UPDATE agent_channel_steers SET applied_at = ?1 \
                     WHERE id = ?2 AND user_id = ?3 AND applied_at IS NULL",
                    rusqlite::params![now, s.id, user],
                )?;
            }
            let seq: i64 = tx.query_row(
                "SELECT COALESCE(MAX(seq),0)+1 FROM run_events WHERE run_id = ?1",
                [run_id],
                |r| r.get(0),
            )?;
            tx.execute(
                "INSERT INTO run_events(run_id,user_id,seq,at,event,step,tool,arg,ok) \
                 VALUES(?1,?2,?3,?4,'step.steer_cutoff','write','model.complete',?5,NULL)",
                rusqlite::params![run_id, user, seq, now, model],
            )?;
            tx.commit()?;
            Ok(out)
        })
    }

    /// Reads all unapplied (`applied_at IS NULL`) steers strictly scoped to `(user, channel, worker_lane, run_id)`
    /// and marks them applied atomically so each steer is consumed once before an engine attempt.
    pub fn take_pending_channel_steers(
        &self,
        user: &str,
        channel: &str,
        worker_lane: &str,
        run_id: &str,
        now: i64,
    ) -> Result<Vec<ChannelSteer>> {
        self.with(|conn| {
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let mut out = Vec::new();
            {
                let mut st = tx.prepare(
                    "SELECT id, user_id, channel, worker_lane, run_id, instruction, created_at \
                     FROM agent_channel_steers \
                     WHERE user_id = ?1 AND channel = ?2 AND worker_lane = ?3 AND run_id = ?4 \
                       AND applied_at IS NULL \
                     ORDER BY created_at ASC, rowid ASC",
                )?;
                let rows = st.query_map(rusqlite::params![user, channel, worker_lane, run_id], |r| {
                    Ok(ChannelSteer {
                        id: r.get(0)?,
                        user_id: r.get(1)?,
                        channel: r.get(2)?,
                        worker_lane: r.get(3)?,
                        run_id: r.get(4)?,
                        instruction: r.get(5)?,
                        created_at: r.get(6)?,
                        applied_at: Some(now),
                    })
                })?;
                for row in rows {
                    out.push(row?);
                }
            }
            for s in &out {
                tx.execute(
                    "UPDATE agent_channel_steers SET applied_at = ?1 \
                     WHERE id = ?2 AND user_id = ?3 AND applied_at IS NULL",
                    rusqlite::params![now, s.id, user],
                )?;
            }
            tx.commit()?;
            Ok(out)
        })
    }

    pub fn queue_channel_steer(
        &self,
        user: &str,
        channel: &str,
        worker_lane: &str,
        run_id: &str,
        instruction: &str,
        now: i64,
    ) -> Result<ChannelSteer> {
        let id = format!("st_{}", new_id());
        self.with(|conn| {
            conn.execute(
                "INSERT INTO agent_channel_steers(id, user_id, channel, worker_lane, run_id, instruction, created_at, applied_at) \
                 VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, NULL)",
                rusqlite::params![id, user, channel, worker_lane, run_id, instruction, now],
            )?;
            Ok(ChannelSteer {
                id,
                user_id: user.to_owned(),
                channel: channel.to_owned(),
                worker_lane: worker_lane.to_owned(),
                run_id: run_id.to_owned(),
                instruction: instruction.to_owned(),
                created_at: now,
                applied_at: None,
            })
        })
    }

    pub fn list_channel_steers(
        &self,
        user: &str,
        channel: &str,
        run_id: Option<&str>,
    ) -> Result<Vec<ChannelSteer>> {
        self.with(|conn| {
            let mut st = conn.prepare(
                "SELECT id, user_id, channel, worker_lane, run_id, instruction, created_at, applied_at \
                 FROM agent_channel_steers \
                 WHERE user_id = ?1 AND channel = ?2 AND (?3 IS NULL OR run_id = ?3) \
                 ORDER BY created_at ASC, rowid ASC",
            )?;
            let rows = st.query_map(rusqlite::params![user, channel, run_id], |r| {
                Ok(ChannelSteer {
                    id: r.get(0)?,
                    user_id: r.get(1)?,
                    channel: r.get(2)?,
                    worker_lane: r.get(3)?,
                    run_id: r.get(4)?,
                    instruction: r.get(5)?,
                    created_at: r.get(6)?,
                    applied_at: r.get(7)?,
                })
            })?;
            let mut out = Vec::new();
            for row in rows {
                out.push(row?);
            }
            Ok(out)
        })
    }

    /// Creates a server-persisted schedule proposal and attaches its `id` and `status: "pending"`
    /// to the agent reply message atomically so reloads and channel switches preserve proposal state.
    pub fn create_schedule_proposal(
        &self,
        user: &str,
        p: NewScheduleProposal<'_>,
        now: i64,
    ) -> Result<ScheduleProposalRow> {
        let id = format!("sp_{}", new_id());
        self.with(|conn| {
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            tx.execute(
                "INSERT INTO agent_schedule_proposals(id, user_id, channel, message_id, kind, task, rule, timezone, status, schedule_id, created_at, decided_at) \
                 VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 'pending', NULL, ?9, NULL)",
                rusqlite::params![id, user, p.channel, p.message_id, p.kind, p.task, p.rule, p.timezone, now],
            )?;
            update_message_proposal_meta(&tx, user, p.message_id, &id, "pending", None)?;
            tx.commit()?;
            Ok(ScheduleProposalRow {
                id,
                user_id: user.to_owned(),
                channel: p.channel.to_owned(),
                message_id: p.message_id.to_owned(),
                kind: p.kind.to_owned(),
                task: p.task.map(str::to_owned),
                rule: p.rule.to_owned(),
                timezone: p.timezone.to_owned(),
                status: "pending".to_owned(),
                schedule_id: None,
                created_at: now,
                decided_at: None,
            })
        })
    }

    /// Atomically transitions a `pending` proposal owned by `user` to `confirming` so concurrent
    /// confirm requests cannot execute the same schedule write twice.
    pub fn claim_schedule_proposal_for_confirm(
        &self,
        user: &str,
        id: &str,
    ) -> Result<ProposalClaim> {
        self.with(|conn| {
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let row = select_proposal(&tx, user, id)?;
            let Some(mut row) = row else {
                return Ok(ProposalClaim::NotFound);
            };
            if row.status != "pending" {
                return Ok(ProposalClaim::AlreadyDecided(row.status));
            }
            tx.execute(
                "UPDATE agent_schedule_proposals SET status = 'confirming' \
                 WHERE id = ?1 AND user_id = ?2 AND status = 'pending'",
                rusqlite::params![id, user],
            )?;
            tx.commit()?;
            row.status = "confirming".to_owned();
            Ok(ProposalClaim::Claimed(Box::new(row)))
        })
    }

    /// Finalises a claimed proposal as `confirmed`, recording the resulting `schedule_id` and
    /// updating the linked feed message's `meta_json`.
    pub fn finalize_schedule_proposal_confirm(
        &self,
        user: &str,
        id: &str,
        schedule_id: &str,
        now: i64,
    ) -> Result<Option<ScheduleProposalRow>> {
        self.with(|conn| {
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let Some(mut row) = select_proposal(&tx, user, id)? else {
                return Ok(None);
            };
            tx.execute(
                "UPDATE agent_schedule_proposals SET status = 'confirmed', schedule_id = ?1, decided_at = ?2 \
                 WHERE id = ?3 AND user_id = ?4",
                rusqlite::params![schedule_id, now, id, user],
            )?;
            update_message_proposal_meta(&tx, user, &row.message_id, id, "confirmed", Some(schedule_id))?;
            tx.commit()?;
            row.status = "confirmed".to_owned();
            row.schedule_id = Some(schedule_id.to_owned());
            row.decided_at = Some(now);
            Ok(Some(row))
        })
    }

    /// Reverts a `confirming` proposal back to `pending` when schedule creation/update failed.
    pub fn revert_schedule_proposal_confirm(&self, user: &str, id: &str) -> Result<()> {
        self.with(|conn| {
            conn.execute(
                "UPDATE agent_schedule_proposals SET status = 'pending' \
                 WHERE id = ?1 AND user_id = ?2 AND status = 'confirming'",
                rusqlite::params![id, user],
            )?;
            Ok(())
        })
    }

    /// Atomically transitions a `pending` proposal owned by `user` to `cancelled` (404 if missing
    /// or another user's, 409 if already decided).
    pub fn cancel_schedule_proposal(
        &self,
        user: &str,
        id: &str,
        now: i64,
    ) -> Result<ProposalTransition> {
        self.with(|conn| {
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let Some(mut row) = select_proposal(&tx, user, id)? else {
                return Ok(ProposalTransition::NotFound);
            };
            if row.status != "pending" {
                return Ok(ProposalTransition::AlreadyDecided(row.status));
            }
            tx.execute(
                "UPDATE agent_schedule_proposals SET status = 'cancelled', decided_at = ?1 \
                 WHERE id = ?2 AND user_id = ?3 AND status = 'pending'",
                rusqlite::params![now, id, user],
            )?;
            update_message_proposal_meta(&tx, user, &row.message_id, id, "cancelled", None)?;
            tx.commit()?;
            row.status = "cancelled".to_owned();
            row.decided_at = Some(now);
            Ok(ProposalTransition::Decided(Box::new(row)))
        })
    }
}

fn select_proposal(
    tx: &rusqlite::Transaction<'_>,
    user: &str,
    id: &str,
) -> rusqlite::Result<Option<ScheduleProposalRow>> {
    tx.query_row(
        "SELECT id, user_id, channel, message_id, kind, task, rule, timezone, status, schedule_id, created_at, decided_at \
         FROM agent_schedule_proposals \
         WHERE id = ?1 AND user_id = ?2",
        rusqlite::params![id, user],
        |r| {
            Ok(ScheduleProposalRow {
                id: r.get(0)?,
                user_id: r.get(1)?,
                channel: r.get(2)?,
                message_id: r.get(3)?,
                kind: r.get(4)?,
                task: r.get(5)?,
                rule: r.get(6)?,
                timezone: r.get(7)?,
                status: r.get(8)?,
                schedule_id: r.get(9)?,
                created_at: r.get(10)?,
                decided_at: r.get(11)?,
            })
        },
    )
    .optional()
}

fn update_message_proposal_meta(
    tx: &rusqlite::Transaction<'_>,
    user: &str,
    message_id: &str,
    proposal_id: &str,
    status: &str,
    schedule_id: Option<&str>,
) -> rusqlite::Result<()> {
    let raw: Option<String> = tx
        .query_row(
            "SELECT meta_json FROM agent_feed_messages WHERE id = ?1 AND user_id = ?2",
            rusqlite::params![message_id, user],
            |r| r.get(0),
        )
        .optional()?;
    let Some(raw) = raw else {
        return Ok(());
    };
    let mut meta: Value = serde_json::from_str(&raw).unwrap_or_else(|_| json!({}));
    if let Some(prop) = meta.get_mut("proposal").and_then(Value::as_object_mut) {
        prop.insert("id".into(), json!(proposal_id));
        prop.insert("status".into(), json!(status));
        if let Some(sid) = schedule_id {
            prop.insert("scheduleId".into(), json!(sid));
        }
    }
    tx.execute(
        "UPDATE agent_feed_messages SET meta_json = ?1 WHERE id = ?2 AND user_id = ?3",
        rusqlite::params![meta.to_string(), message_id, user],
    )?;
    Ok(())
}

#[derive(Debug, Clone, PartialEq)]
pub struct FeedMessage {
    pub id: String,
    pub user_id: String,
    pub channel: String,
    pub role: String,
    pub body: String,
    pub action: String,
    pub run_id: Option<String>,
    pub target_channel: Option<String>,
    pub meta: Value,
    pub created_at: i64,
}

pub struct NewFeedMessage<'a> {
    pub channel: &'a str,
    pub role: &'a str,
    pub body: &'a str,
    pub action: &'a str,
    pub run_id: Option<&'a str>,
    pub target_channel: Option<&'a str>,
    pub meta: &'a Value,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChannelSteer {
    pub id: String,
    pub user_id: String,
    pub channel: String,
    pub worker_lane: String,
    pub run_id: String,
    pub instruction: String,
    pub created_at: i64,
    pub applied_at: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SteerQueueOutcome {
    Queued(ChannelSteer),
    PastSteerablePoint,
    NotActive,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScheduleProposalRow {
    pub id: String,
    pub user_id: String,
    pub channel: String,
    pub message_id: String,
    pub kind: String,
    pub task: Option<String>,
    pub rule: String,
    pub timezone: String,
    pub status: String,
    pub schedule_id: Option<String>,
    pub created_at: i64,
    pub decided_at: Option<i64>,
}

pub struct NewScheduleProposal<'a> {
    pub channel: &'a str,
    pub message_id: &'a str,
    pub kind: &'a str,
    pub task: Option<&'a str>,
    pub rule: &'a str,
    pub timezone: &'a str,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProposalClaim {
    Claimed(Box<ScheduleProposalRow>),
    AlreadyDecided(String),
    NotFound,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProposalTransition {
    Decided(Box<ScheduleProposalRow>),
    AlreadyDecided(String),
    NotFound,
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]
mod channel_migration_tests {
    use super::*;

    #[test]
    fn migrates_populated_v1_to_v4_losslessly_and_is_idempotent() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let db_path = tmp.path().join(FILE);
        {
            let conn = rusqlite::Connection::open(&db_path).expect("open v1");
            conn.pragma_update(None, "user_version", 1i64).expect("set v1");
            conn.execute_batch(
                "CREATE TABLE IF NOT EXISTS agent_admin(id INTEGER PRIMARY KEY CHECK(id = 1), enabled INTEGER NOT NULL, global_token_cap INTEGER NOT NULL, allowed_users TEXT NOT NULL);
                 INSERT INTO agent_admin(id, enabled, global_token_cap, allowed_users) VALUES(1, 1, 500000, '[\"u1\"]');
                 CREATE TABLE IF NOT EXISTS agent_settings(user_id TEXT PRIMARY KEY, paused INTEGER NOT NULL DEFAULT 0, full_auto INTEGER NOT NULL DEFAULT 0, full_auto_since INTEGER, daily_token_cap INTEGER NOT NULL, max_run_secs INTEGER NOT NULL);
                 INSERT INTO agent_settings(user_id, paused, full_auto, full_auto_since, daily_token_cap, max_run_secs) VALUES('u1', 1, 0, NULL, 123456, 300);",
            )
            .expect("seed populated v1");
        }
        // First open: migrates v1 -> v4
        let store = Store::open(tmp.path()).expect("migrate v1 -> v4");
        assert!(store.admin().expect("admin").allows("u1"), "v1 admin row preserved");
        assert_eq!(store.settings("u1").expect("settings").daily_token_cap, 123456, "v1 settings preserved");

        let ch_a = store
            .create_channel_with("u1", "ops", "Handle infrastructure tasks only.", 1_700_000_000_000)
            .expect("create ops");
        let ch_b = store
            .create_channel_with("u1", "finance", "Track budgets and invoices.", 1_700_000_000_001)
            .expect("create finance");
        assert_eq!(ch_a.name, "ops");
        assert_eq!(ch_a.persona_prompt, "Handle infrastructure tasks only.");
        assert_eq!(
            store.create_channel("u1", "ops", 1_700_000_000_002),
            Err(Error::Conflict),
            "duplicate channel for same user must return Error::Conflict"
        );
        assert_ne!(ch_a.project_id, ch_b.project_id, "each channel has its own 1:1 project backing store");
        assert_ne!(ch_a.memory_namespace, ch_b.memory_namespace, "each channel has its own memory namespace");
        assert_ne!(ch_a.worker_lane, ch_b.worker_lane, "each channel has its own worker lane");

        // Cross-user isolation: u2 cannot list, look up, update, or delete u1's channel
        assert!(store.list_channels("u2").expect("list u2").is_empty(), "u2 must not see u1 channels");
        assert!(store.channel_by_name("u2", "ops").expect("lookup u2").is_none());
        assert!(store.update_channel_persona("u2", &ch_a.id, "hijack").expect("update u2").is_none());
        assert!(!store.delete_channel("u2", &ch_a.id).expect("delete u2"), "u2 must not delete u1 channel");

        // Persona update works for owner
        let updated = store
            .update_channel_persona("u1", &ch_a.id, "Focus on backups and storage health.")
            .expect("update u1")
            .expect("channel exists");
        assert_eq!(updated.persona_prompt, "Focus on backups and storage health.");

        // Cross-channel run isolation: runs_in_channel never mixes channels
        let mut s = store.settings("u1").expect("settings");
        s.paused = false;
        store.put_settings("u1", &s).expect("unpause u1");
        let (ops_id, _) = store
            .create_run_with("u1", "task", "manual", "ops", "Ops check", 1_700_000_001_000, true, false)
            .expect("run ops")
            .expect("admitted ops");
        store.finish("u1", &ops_id, "done", None, 1_700_000_001_500).expect("end ops");
        let (fin_id, _) = store
            .create_run_with("u1", "task", "manual", "finance", "Budget check", 1_700_000_002_000, true, false)
            .expect("run fin")
            .expect("admitted fin");
        store.finish("u1", &fin_id, "done", None, 1_700_000_002_500).expect("end fin");
        let ops_runs = store.runs_in_channel("u1", None, None, Some("ops"), 10).expect("ops runs");
        assert_eq!(ops_runs.len(), 1);
        assert_eq!(ops_runs[0].title, "Ops check");
        let fin_runs = store.runs_in_channel("u1", None, None, Some("finance"), 10).expect("fin runs");
        assert_eq!(fin_runs.len(), 1);
        assert_eq!(fin_runs[0].title, "Budget check");
        drop(store);

        // Second open: running migration twice is a no-op and data persists
        let reopened = Store::open(tmp.path()).expect("reopen v4 idempotent");
        assert!(reopened.admin().expect("admin 2").allows("u1"));
        assert_eq!(reopened.settings("u1").expect("settings 2").daily_token_cap, 123456);
        let list = reopened.list_channels("u1").expect("list");
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].id, ch_a.id);
        assert_eq!(list[0].project_id, ch_a.project_id);
        assert!(reopened.delete_channel("u1", &ch_a.id).expect("delete u1"));
        assert_eq!(reopened.list_channels("u1").expect("list after delete").len(), 1);
    }

    #[test]
    fn migrates_v2_channels_table_and_backfills_isolated_backing_store() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let db_path = tmp.path().join(FILE);
        {
            let conn = rusqlite::Connection::open(&db_path).expect("open v2");
            conn.pragma_update(None, "user_version", 2i64).expect("set v2");
            conn.execute_batch(
                "CREATE TABLE agent_channels(id TEXT PRIMARY KEY, user_id TEXT NOT NULL, name TEXT NOT NULL, created_at INTEGER NOT NULL, UNIQUE(user_id, name));
                 INSERT INTO agent_channels(id, user_id, name, created_at) VALUES('ch_legacy1', 'u1', 'ops', 1700000000000);",
            )
            .expect("seed v2 channel");
        }
        let store = Store::open(tmp.path()).expect("migrate v2 -> v4");
        let ch = store.channel_by_name("u1", "ops").expect("lookup").expect("legacy channel exists");
        assert_eq!(ch.project_id, "chanproj_ch_legacy1");
        assert_eq!(ch.memory_namespace, "chan:u1:ch_legacy1");
        assert_eq!(ch.worker_lane, "lane_ch_legacy1");
        assert_eq!(ch.persona_prompt, "");
    }

    #[test]
    fn feed_messages_and_channel_steers_are_strictly_isolated_per_user_and_channel() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let store = Store::open(tmp.path()).expect("open v4");
        let empty = json!({});
        store
            .add_feed_message(
                "u1",
                NewFeedMessage {
                    channel: "",
                    role: "user",
                    body: "Move my brief to 7am",
                    action: "",
                    run_id: None,
                    target_channel: None,
                    meta: &empty,
                },
                1_700_000_000_000,
            )
            .expect("everything msg");
        store
            .add_feed_message(
                "u1",
                NewFeedMessage {
                    channel: "ops",
                    role: "user",
                    body: "Focus on NVMe health",
                    action: "",
                    run_id: Some("r1"),
                    target_channel: Some("ops"),
                    meta: &empty,
                },
                1_700_000_000_010,
            )
            .expect("ops msg");
        store
            .add_feed_message(
                "u2",
                NewFeedMessage {
                    channel: "ops",
                    role: "user",
                    body: "Other user ops msg",
                    action: "",
                    run_id: None,
                    target_channel: Some("ops"),
                    meta: &empty,
                },
                1_700_000_000_020,
            )
            .expect("u2 ops msg");

        let ev = store.list_feed_messages("u1", None, 20).expect("ev");
        assert_eq!(ev.len(), 1);
        assert_eq!(ev[0].body, "Move my brief to 7am");
        // Rule (d): u2's Everything feed must NEVER see u1's Everything messages
        assert!(
            store.list_feed_messages("u2", None, 20).expect("u2 ev").is_empty(),
            "u2 Everything feed must not see u1 messages"
        );
        let u1_ops = store.list_feed_messages("u1", Some("ops"), 20).expect("u1 ops");
        assert_eq!(u1_ops.len(), 1);
        assert_eq!(u1_ops[0].body, "Focus on NVMe health");
        assert!(store.list_feed_messages("u1", Some("finance"), 20).expect("fin").is_empty());
        let u2_ops = store.list_feed_messages("u2", Some("ops"), 20).expect("u2 ops");
        assert_eq!(u2_ops.len(), 1);
        assert_eq!(u2_ops[0].body, "Other user ops msg");

        store
            .queue_channel_steer("u1", "ops", "lane_ops", "r1", "Check NVMe first", 1_700_000_000_100)
            .expect("steer");
        assert_eq!(store.list_channel_steers("u1", "ops", Some("r1")).expect("ops steers").len(), 1);
        assert!(store.list_channel_steers("u1", "finance", None).expect("fin steers").is_empty());
        assert!(store.list_channel_steers("u2", "ops", None).expect("u2 steers").is_empty());
    }

    #[test]
    fn migrates_populated_v3_to_v4_and_reopen_v4_is_noop() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let db_path = tmp.path().join(FILE);
        {
            let conn = rusqlite::Connection::open(&db_path).expect("open v3");
            conn.pragma_update(None, "user_version", 3i64).expect("set v3");
            conn.execute_batch(
                "CREATE TABLE runs(
                   id TEXT PRIMARY KEY, user_id TEXT NOT NULL, agent_id TEXT NOT NULL, routine_id TEXT,
                   trig TEXT NOT NULL, kind TEXT NOT NULL, state TEXT NOT NULL, channel TEXT NOT NULL, title TEXT NOT NULL,
                   created_at INTEGER NOT NULL, started_at INTEGER, ended_at INTEGER, model TEXT,
                   tokens_in INTEGER NOT NULL DEFAULT 0, tokens_out INTEGER NOT NULL DEFAULT 0,
                   tool_calls INTEGER NOT NULL DEFAULT 0, error_code TEXT, reason TEXT,
                   archived INTEGER NOT NULL DEFAULT 0);
                 CREATE TABLE run_events(
                   run_id TEXT NOT NULL, user_id TEXT NOT NULL, seq INTEGER NOT NULL, at INTEGER NOT NULL,
                   event TEXT NOT NULL, step TEXT, tool TEXT, arg TEXT, ok INTEGER, PRIMARY KEY(run_id, seq));
                 CREATE TABLE feed_items(
                   id TEXT PRIMARY KEY, user_id TEXT NOT NULL, run_id TEXT, kind TEXT NOT NULL, channel TEXT NOT NULL,
                   created_at INTEGER NOT NULL, title TEXT NOT NULL, body_json TEXT NOT NULL,
                   read_at INTEGER, dismissed_at INTEGER, approval_id TEXT);
                 CREATE TABLE audit(
                   id INTEGER PRIMARY KEY AUTOINCREMENT, user_id TEXT NOT NULL, at INTEGER NOT NULL, run_id TEXT,
                   actor TEXT NOT NULL, action TEXT NOT NULL, target TEXT, outcome TEXT NOT NULL, detail_code TEXT);
                 CREATE TABLE agent_settings(
                   user_id TEXT PRIMARY KEY, paused INTEGER NOT NULL DEFAULT 0, full_auto INTEGER NOT NULL DEFAULT 0,
                   full_auto_since INTEGER, daily_token_cap INTEGER NOT NULL, max_run_secs INTEGER NOT NULL);
                 CREATE TABLE agent_admin(
                   id INTEGER PRIMARY KEY CHECK(id = 1), enabled INTEGER NOT NULL, global_token_cap INTEGER NOT NULL,
                   allowed_users TEXT NOT NULL);
                 CREATE TABLE agent_channels(
                   id TEXT PRIMARY KEY, user_id TEXT NOT NULL, name TEXT NOT NULL, created_at INTEGER NOT NULL,
                   project_id TEXT NOT NULL DEFAULT '', memory_namespace TEXT NOT NULL DEFAULT '',
                   persona_prompt TEXT NOT NULL DEFAULT '', worker_lane TEXT NOT NULL DEFAULT '',
                   UNIQUE(user_id, name));
                 INSERT INTO agent_channels(id, user_id, name, created_at, project_id, memory_namespace, persona_prompt, worker_lane)
                   VALUES('ch_v3', 'u1', 'ops', 1700000000000, 'chanproj_ch_v3', 'chan:u1:ch_v3', 'Ops persona', 'lane_ch_v3');
                 INSERT INTO runs(id, user_id, agent_id, trig, kind, state, channel, title, created_at)
                   VALUES('run_v3', 'u1', 'noevia', 'manual', 'task', 'done', 'ops', 'Existing v3 run', 1700000000010);
                 INSERT INTO feed_items(id, user_id, run_id, kind, channel, created_at, title, body_json)
                   VALUES('fi_v3', 'u1', 'run_v3', 'update', 'ops', 1700000000020, 'Existing v3 item', '{\"body\":\"ok\"}');",
            )
            .expect("seed v3 db");
        }
        let store = Store::open(tmp.path()).expect("migrate v3 -> v4");
        let uv: i64 = store
            .with(|c| c.query_row("PRAGMA user_version", [], |r| r.get(0)))
            .expect("user_version");
        assert_eq!(uv, SCHEMA);
        let ch = store.channel_by_name("u1", "ops").expect("ch").expect("ops preserved");
        assert_eq!(ch.worker_lane, "lane_ch_v3");
        assert_eq!(ch.persona_prompt, "Ops persona");
        assert_eq!(store.runs_in_channel("u1", None, None, Some("ops"), 10).expect("runs").len(), 1);
        assert_eq!(store.feed("u1", Some("ops"), None, 10).expect("feed").len(), 1);

        // New v4 tables work immediately after v3 -> v4 migration
        let empty = json!({});
        let msg = store
            .add_feed_message(
                "u1",
                NewFeedMessage {
                    channel: "ops",
                    role: "agent",
                    body: "Proposal",
                    action: "schedule_proposal",
                    run_id: None,
                    target_channel: Some("ops"),
                    meta: &json!({"proposal": {"kind": "task"}}),
                },
                1_700_000_000_030,
            )
            .expect("add msg");
        let prop = store
            .create_schedule_proposal(
                "u1",
                NewScheduleProposal {
                    channel: "ops",
                    message_id: &msg.id,
                    kind: "task",
                    task: Some("Check disks"),
                    rule: "0 7 * * 1-5",
                    timezone: "America/New_York",
                },
                1_700_000_000_031,
            )
            .expect("create proposal");
        assert_eq!(prop.status, "pending");
        drop(store);

        // Reopen already-v4 DB is a clean no-op
        let reopened = Store::open(tmp.path()).expect("reopen v4");
        assert_eq!(reopened.list_feed_messages("u1", Some("ops"), 10).expect("msgs").len(), 1);
        assert_eq!(reopened.list_channels("u1").expect("channels").len(), 1);
        let _ = empty;
    }

    #[test]
    fn active_run_in_channel_enforces_user_and_channel_isolation_and_steerable_state() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let store = Store::open(tmp.path()).expect("open");
        let ch_ops = store.create_channel("u1", "ops", 1_700_000_000_000).expect("u1 ops");
        let (ops_run, _) = store
            .create_run_with("u1", "task", "manual", "ops", "Ops task", 1_700_000_000_100, true, false)
            .expect("ops run")
            .expect("admitted");

        // Rule (d): u2 must NEVER see u1's active run in #ops or Everything
        assert!(store.active_run_in_channel("u2", Some("ops")).expect("u2 ops").is_none());
        assert!(store.active_run_in_channel("u2", None).expect("u2 ev").is_none());

        // Rule (a): Everything (channel = None) must NOT return an isolated #ops run
        assert!(
            store.active_run_in_channel("u1", None).expect("u1 ev").is_none(),
            "Everything without mention must only match unscoped 'tasks' runs, never #ops"
        );
        assert_eq!(
            store.active_run_in_channel("u1", Some("ops")).expect("u1 ops").map(|r| r.id),
            Some(ops_run.clone())
        );

        // Queued run IS steerable; take_pending_channel_steers consumes strictly by (user, channel, lane, run)
        let queued = store
            .queue_channel_steer_if_steerable("u1", "ops", &ch_ops.worker_lane, &ops_run, "Check NVMe first", 1_700_000_000_200)
            .expect("queue steer");
        assert!(matches!(queued, SteerQueueOutcome::Queued(_)));
        // Wrong user or wrong lane takes nothing
        assert!(store.take_pending_channel_steers("u2", "ops", &ch_ops.worker_lane, &ops_run, 1_700_000_000_210).expect("u2").is_empty());
        assert!(store.take_pending_channel_steers("u1", "ops", "lane_wrong", &ops_run, 1_700_000_000_210).expect("wrong lane").is_empty());
        // Correct scope consumes once and marks applied_at
        let taken = store
            .take_pending_channel_steers("u1", "ops", &ch_ops.worker_lane, &ops_run, 1_700_000_000_220)
            .expect("take");
        assert_eq!(taken.len(), 1);
        assert_eq!(taken[0].applied_at, Some(1_700_000_000_220));
        assert!(store.take_pending_channel_steers("u1", "ops", &ch_ops.worker_lane, &ops_run, 1_700_000_000_230).expect("second take").is_empty());

        // Once running AND model.complete tool.started is logged, run is past its steerable point
        store.set_state("u1", &ops_run, "running", None, 1_700_000_000_300).expect("running");
        store
            .append_event(
                "u1",
                &ops_run,
                1_700_000_000_310,
                NewEvent {
                    event: "tool.started",
                    step: None,
                    tool: Some("model.complete"),
                    arg: Some("m1"),
                    ok: None,
                },
            )
            .expect("tool started");
        let past = store
            .queue_channel_steer_if_steerable("u1", "ops", &ch_ops.worker_lane, &ops_run, "Too late", 1_700_000_000_320)
            .expect("past steerable");
        assert_eq!(past, SteerQueueOutcome::PastSteerablePoint);

        // If the engine yields, it becomes steerable again before the retry attempt
        store
            .append_event(
                "u1",
                &ops_run,
                1_700_000_000_330,
                NewEvent {
                    event: "tool.completed",
                    step: None,
                    tool: Some("model.complete"),
                    arg: Some("yielded"),
                    ok: Some(false),
                },
            )
            .expect("yielded");
        let after_yield = store
            .queue_channel_steer_if_steerable("u1", "ops", &ch_ops.worker_lane, &ops_run, "After yield", 1_700_000_000_340)
            .expect("after yield");
        assert!(matches!(after_yield, SteerQueueOutcome::Queued(_)));

        // Deleting #ops cleans up its messages, steers, and proposals so recreating #ops stays clean
        let empty = json!({});
        let msg = store
            .add_feed_message(
                "u1",
                NewFeedMessage { channel: "ops", role: "user", body: "old", action: "", run_id: None, target_channel: Some("ops"), meta: &empty },
                1_700_000_000_350,
            )
            .expect("msg");
        store
            .create_schedule_proposal(
                "u1",
                NewScheduleProposal { channel: "ops", message_id: &msg.id, kind: "task", task: Some("old"), rule: "0 7 * * *", timezone: "UTC" },
                1_700_000_000_351,
            )
            .expect("prop");
        assert!(store.delete_channel("u1", &ch_ops.id).expect("delete ops"));
        assert!(store.list_feed_messages("u1", Some("ops"), 10).expect("msgs after del").is_empty());
        assert!(store.list_channel_steers("u1", "ops", None).expect("steers after del").is_empty());
    }

    #[test]
    fn schedule_proposal_lifecycle_is_user_scoped_and_single_use() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let store = Store::open(tmp.path()).expect("open");
        let msg = store
            .add_feed_message(
                "u1",
                NewFeedMessage {
                    channel: "",
                    role: "agent",
                    body: "Weekdays at 7:00 AM EST",
                    action: "schedule_proposal",
                    run_id: None,
                    target_channel: None,
                    meta: &json!({"proposal": {"kind": "brief"}}),
                },
                1_700_000_000_000,
            )
            .expect("msg");
        let prop = store
            .create_schedule_proposal(
                "u1",
                NewScheduleProposal {
                    channel: "",
                    message_id: &msg.id,
                    kind: "brief",
                    task: None,
                    rule: "0 7 * * 1-5",
                    timezone: "America/New_York",
                },
                1_700_000_000_001,
            )
            .expect("prop");

        // Cross-user confirm/cancel returns NotFound
        assert_eq!(store.claim_schedule_proposal_for_confirm("u2", &prop.id).expect("u2 claim"), ProposalClaim::NotFound);
        assert_eq!(store.cancel_schedule_proposal("u2", &prop.id, 1_700_000_000_002).expect("u2 cancel"), ProposalTransition::NotFound);

        // Claim -> finalize -> replay rejected
        let claimed = store.claim_schedule_proposal_for_confirm("u1", &prop.id).expect("claim");
        assert!(matches!(claimed, ProposalClaim::Claimed(_)));
        // Second concurrent claim rejected while confirming
        assert_eq!(
            store.claim_schedule_proposal_for_confirm("u1", &prop.id).expect("double claim"),
            ProposalClaim::AlreadyDecided("confirming".to_owned())
        );
        store
            .finalize_schedule_proposal_confirm("u1", &prop.id, "brief", 1_700_000_000_003)
            .expect("finalize");
        assert_eq!(
            store.claim_schedule_proposal_for_confirm("u1", &prop.id).expect("replay"),
            ProposalClaim::AlreadyDecided("confirmed".to_owned())
        );
        assert_eq!(
            store.cancel_schedule_proposal("u1", &prop.id, 1_700_000_000_004).expect("cancel after confirm"),
            ProposalTransition::AlreadyDecided("confirmed".to_owned())
        );
        // Feed message meta reflects persisted confirmed status on reload
        let msgs = store.list_feed_messages("u1", None, 10).expect("msgs");
        assert_eq!(msgs[0].meta["proposal"]["status"], "confirmed");
        assert_eq!(msgs[0].meta["proposal"]["id"], prop.id);
    }

    #[test]
    fn delete_channel_cleanup_and_steer_queue_enforce_strict_cross_user_isolation() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let store = Store::open(tmp.path()).expect("open");
        let u1_ops = store.create_channel("u1", "ops", 1_700_000_000_000).expect("u1 ops");
        let u2_ops = store.create_channel("u2", "ops", 1_700_000_000_001).expect("u2 ops");
        let (u1_run, _) = store
            .create_run_with("u1", "task", "manual", "ops", "u1 ops task", 1_700_000_000_010, true, false)
            .expect("u1 run")
            .expect("admitted");

        // Cross-user queue_channel_steer_if_steerable: u2 must NEVER steer u1's active run!
        let cross = store
            .queue_channel_steer_if_steerable("u2", "ops", &u1_ops.worker_lane, &u1_run, "hijack", 1_700_000_000_020)
            .expect("u2 steer attempt");
        assert_eq!(cross, SteerQueueOutcome::NotActive, "u2 must never steer u1's active run");
        assert!(store.list_channel_steers("u1", "ops", None).expect("u1 steers").is_empty());

        // Atomic take_pending_channel_steers_and_close_window: closes steer window atomically (zero race window)
        store.set_state("u1", &u1_run, "running", None, 1_700_000_000_030).expect("running");
        assert!(matches!(
            store
                .queue_channel_steer_if_steerable("u1", "ops", &u1_ops.worker_lane, &u1_run, "before cutoff", 1_700_000_000_035)
                .expect("before cutoff"),
            SteerQueueOutcome::Queued(_)
        ));
        let taken = store
            .take_pending_channel_steers_and_close_window("u1", "ops", &u1_ops.worker_lane, &u1_run, "synth-model", 1_700_000_000_040)
            .expect("atomic take + close");
        assert_eq!(taken.len(), 1);
        assert_eq!(taken[0].instruction, "before cutoff");
        assert_eq!(
            store
                .queue_channel_steer_if_steerable("u1", "ops", &u1_ops.worker_lane, &u1_run, "after cutoff", 1_700_000_000_045)
                .expect("after cutoff"),
            SteerQueueOutcome::PastSteerablePoint,
            "any steer arriving after atomic take_pending_channel_steers_and_close_window must get PastSteerablePoint"
        );
        // Yielding model.complete re-opens steering; the retry attempt must take ONLY steer 2 (never re-taking steer 1)
        store
            .append_event(
                "u1",
                &u1_run,
                1_700_000_000_050,
                NewEvent {
                    event: "tool.completed",
                    step: None,
                    tool: Some("model.complete"),
                    arg: Some("yielded"),
                    ok: Some(false),
                },
            )
            .expect("yield event");
        assert!(matches!(
            store
                .queue_channel_steer_if_steerable("u1", "ops", &u1_ops.worker_lane, &u1_run, "after yield retry", 1_700_000_000_055)
                .expect("after yield"),
            SteerQueueOutcome::Queued(_)
        ));
        let taken2 = store
            .take_pending_channel_steers_and_close_window("u1", "ops", &u1_ops.worker_lane, &u1_run, "synth-model", 1_700_000_000_060)
            .expect("second atomic take + close");
        assert_eq!(taken2.len(), 1, "retry must take only unapplied steer 2");
        assert_eq!(taken2[0].instruction, "after yield retry");
        assert_eq!(
            store
                .queue_channel_steer_if_steerable("u1", "ops", &u1_ops.worker_lane, &u1_run, "after second cutoff", 1_700_000_000_065)
                .expect("after second cutoff"),
            SteerQueueOutcome::PastSteerablePoint,
            "steering must close again on Attempt 2 cutoff"
        );

        // Seed messages, steers, and proposals for BOTH u1 and u2 under the same slug `#ops`
        let empty = json!({});
        let m1 = store
            .add_feed_message(
                "u1",
                NewFeedMessage { channel: "ops", role: "user", body: "u1 msg", action: "", run_id: None, target_channel: Some("ops"), meta: &empty },
                1_700_000_000_100,
            )
            .expect("u1 msg");
        let p1 = store
            .create_schedule_proposal(
                "u1",
                NewScheduleProposal { channel: "ops", message_id: &m1.id, kind: "task", task: Some("u1 job"), rule: "0 7 * * *", timezone: "UTC" },
                1_700_000_000_101,
            )
            .expect("u1 prop");
        let m2 = store
            .add_feed_message(
                "u2",
                NewFeedMessage { channel: "ops", role: "user", body: "u2 msg", action: "", run_id: None, target_channel: Some("ops"), meta: &empty },
                1_700_000_000_110,
            )
            .expect("u2 msg");
        let p2 = store
            .create_schedule_proposal(
                "u2",
                NewScheduleProposal { channel: "ops", message_id: &m2.id, kind: "task", task: Some("u2 job"), rule: "0 8 * * *", timezone: "UTC" },
                1_700_000_000_111,
            )
            .expect("u2 prop");
        store
            .queue_channel_steer("u2", "ops", &u2_ops.worker_lane, "r_u2", "u2 steer", 1_700_000_000_112)
            .expect("u2 steer");

        // Deleting u1's #ops wipes u1's rows and leaves u2's #ops channel, messages, steers, and proposals intact!
        let deleted_name = store
            .delete_channel_returning_name("u1", &u1_ops.id, 1_700_000_000_500)
            .expect("delete u1 ops")
            .map(|(name, _)| name);
        assert_eq!(deleted_name.as_deref(), Some("ops"));
        assert!(store.list_feed_messages("u1", Some("ops"), 10).expect("u1 msgs").is_empty());
        assert!(store.list_channel_steers("u1", "ops", None).expect("u1 steers").is_empty());
        assert_eq!(store.claim_schedule_proposal_for_confirm("u1", &p1.id).expect("p1 gone"), ProposalClaim::NotFound);

        assert!(store.channel_by_name("u2", "ops").expect("u2 ch").is_some(), "u2 #ops must stay intact");
        assert_eq!(store.list_feed_messages("u2", Some("ops"), 10).expect("u2 msgs").len(), 1);
        assert_eq!(store.list_channel_steers("u2", "ops", None).expect("u2 steers").len(), 1);
        // Stuck 'confirming' proposal is recovered back to 'pending' by Store::recover
        assert!(matches!(store.claim_schedule_proposal_for_confirm("u2", &p2.id).expect("claim p2"), ProposalClaim::Claimed(_)));
        store.recover(1_700_000_000_200).expect("recover");
        assert!(
            matches!(store.claim_schedule_proposal_for_confirm("u2", &p2.id).expect("reclaim after recover"), ProposalClaim::Claimed(_)),
            "Store::recover must revert stuck confirming proposals back to pending"
        );
    }
}

