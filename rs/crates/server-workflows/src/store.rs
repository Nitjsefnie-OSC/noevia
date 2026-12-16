//! `UI_DATA_DIR/workflows.db` (SQLite, WAL): the workflows, their runs and each run's steps.
//! Every read and write is scoped to one user, except what the scheduler and a webhook need to
//! find their workflow ([`Store::due`], [`Store::hook`]). A run keeps its own copy of each step's
//! name and kind, so history stays readable after the workflow changes. A webhook's secret is
//! stored only as the digest the caller of [`Store::set_hook`] gives.

use crate::definition::Definition;
use crate::runner::{State, StepReport};
use crate::template;
use rand_core::RngCore;
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use serde::Serialize;
use std::path::Path;
use std::sync::Mutex;

pub const FILE: &str = "workflows.db";
const SCHEMA: i64 = 2;
pub const MAX_PER_USER: i64 = 100;
pub const KEPT_RUNS: i64 = 50;
const MAX_STORED_CHARS: usize = 16_000;

const SCHEMA_SQL: &str = "
CREATE TABLE IF NOT EXISTS workflows(
  id TEXT PRIMARY KEY, user_id TEXT NOT NULL, definition TEXT NOT NULL,
  enabled INTEGER NOT NULL DEFAULT 1, template_id TEXT,
  created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL);
CREATE INDEX IF NOT EXISTS workflows_user ON workflows(user_id, created_at);
CREATE TABLE IF NOT EXISTS runs(
  id TEXT PRIMARY KEY,
  workflow_id TEXT NOT NULL REFERENCES workflows(id) ON DELETE CASCADE,
  user_id TEXT NOT NULL, trig TEXT NOT NULL, state TEXT NOT NULL, input TEXT NOT NULL,
  output TEXT, error TEXT, created_at INTEGER NOT NULL, ended_at INTEGER);
CREATE INDEX IF NOT EXISTS runs_user ON runs(user_id, created_at);
CREATE INDEX IF NOT EXISTS runs_workflow ON runs(workflow_id, created_at);
CREATE TABLE IF NOT EXISTS run_steps(
  run_id TEXT NOT NULL REFERENCES runs(id) ON DELETE CASCADE,
  seq INTEGER NOT NULL, step_id TEXT NOT NULL, name TEXT NOT NULL, kind TEXT NOT NULL,
  state TEXT NOT NULL, attempts INTEGER NOT NULL, started_at INTEGER, ended_at INTEGER,
  output TEXT, error TEXT, PRIMARY KEY(run_id, seq));
";

/// Schema 2: when a workflow runs by itself (a schedule) and its webhook.
const SCHEMA_2_SQL: &str = "
ALTER TABLE workflows ADD COLUMN cron TEXT;
ALTER TABLE workflows ADD COLUMN zone TEXT;
ALTER TABLE workflows ADD COLUMN next_run_at INTEGER;
ALTER TABLE workflows ADD COLUMN hook_hash TEXT;
CREATE INDEX IF NOT EXISTS workflows_due ON workflows(next_run_at) WHERE next_run_at IS NOT NULL;
";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    Unavailable,
    /// The file was written by a newer build; nothing is changed.
    SchemaTooNew,
    /// The person already keeps [`MAX_PER_USER`] workflows.
    Full,
}

impl From<rusqlite::Error> for Error {
    fn from(_: rusqlite::Error) -> Self {
        Error::Unavailable
    }
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Error::Unavailable => "the workflows store cannot be read or written",
            Error::SchemaTooNew => "workflows.db is from a newer build",
            Error::Full => "too many workflows",
        })
    }
}

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug, Clone)]
pub struct Workflow {
    pub id: String,
    pub definition: Definition,
    pub enabled: bool,
    pub template_id: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
    pub schedule: Option<Schedule>,
    pub has_hook: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Schedule {
    pub cron: String,
    pub timezone: String,
    #[serde(rename = "nextRunAt")]
    pub next_run_at: Option<i64>,
}

/// A schedule whose time has come.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Due {
    pub user: String,
    pub id: String,
    pub cron: String,
    pub zone: String,
    pub at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hook {
    pub user: String,
    pub hash: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Run {
    pub id: String,
    pub workflow_id: String,
    pub trigger: String,
    /// `queued`, `running`, `succeeded`, `failed`, `cancelled` or `interrupted`.
    pub state: String,
    pub output: Option<String>,
    pub error: Option<String>,
    pub created_at: i64,
    pub ended_at: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StepRow {
    pub step_id: String,
    pub name: String,
    pub kind: String,
    pub state: String,
    pub attempts: i64,
    pub started_at: Option<i64>,
    pub ended_at: Option<i64>,
    pub output: Option<String>,
    pub error: Option<String>,
}

/// 32 lowercase hex characters from the OS random source.
fn new_id() -> String {
    let mut b = [0u8; 16];
    rand_core::OsRng.fill_bytes(&mut b);
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// A new webhook secret: 256 random bits.
pub fn new_secret() -> String {
    let mut b = [0u8; 32];
    rand_core::OsRng.fill_bytes(&mut b);
    let hex: String = b.iter().map(|x| format!("{x:02x}")).collect();
    format!("nwh_{hex}")
}

fn stored(text: Option<&str>) -> Option<String> {
    text.map(|t| template::cap(t.to_string(), MAX_STORED_CHARS))
}

const RUN_COLS: &str = "id,workflow_id,trig,state,output,error,created_at,ended_at";

fn run_of(r: &rusqlite::Row<'_>) -> rusqlite::Result<Run> {
    Ok(Run {
        id: r.get(0)?,
        workflow_id: r.get(1)?,
        trigger: r.get(2)?,
        state: r.get(3)?,
        output: r.get(4)?,
        error: r.get(5)?,
        created_at: r.get(6)?,
        ended_at: r.get(7)?,
    })
}

const WORKFLOW_COLS: &str =
    "id,definition,enabled,template_id,created_at,updated_at,cron,zone,next_run_at,hook_hash IS NOT NULL";

/// `None` for a definition this build cannot read (never guessed at).
fn workflow_of(r: &rusqlite::Row<'_>) -> rusqlite::Result<Option<Workflow>> {
    let id: String = r.get(0)?;
    let definition: String = r.get(1)?;
    let enabled: i64 = r.get(2)?;
    let (template_id, created_at, updated_at) = (r.get(3)?, r.get(4)?, r.get(5)?);
    let (cron, zone): (Option<String>, Option<String>) = (r.get(6)?, r.get(7)?);
    let next_run_at = r.get(8)?;
    let schedule = cron.zip(zone).map(|(cron, timezone)| Schedule {
        cron,
        timezone,
        next_run_at,
    });
    let has_hook: i64 = r.get(9)?;
    Ok(serde_json::from_str(&definition)
        .ok()
        .map(|definition| Workflow {
            id,
            definition,
            enabled: enabled != 0,
            template_id,
            created_at,
            updated_at,
            schedule,
            has_hook: has_hook != 0,
        }))
}

pub struct Store {
    conn: Mutex<Connection>,
}

impl Store {
    /// Opens (creating it if needed) `dir/workflows.db`.
    pub fn open(dir: &Path) -> Result<Store> {
        let mut conn = Connection::open(dir.join(FILE))?;
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let version: i64 = tx.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        if version > SCHEMA {
            return Err(Error::SchemaTooNew);
        }
        if version < 1 {
            tx.execute_batch(SCHEMA_SQL)?;
        }
        if version < 2 {
            tx.execute_batch(SCHEMA_2_SQL)?;
        }
        if version < SCHEMA {
            tx.pragma_update(None, "user_version", SCHEMA)?;
        }
        tx.commit()?;
        Ok(Store {
            conn: Mutex::new(conn),
        })
    }

    fn with<T>(&self, f: impl FnOnce(&mut Connection) -> rusqlite::Result<T>) -> Result<T> {
        let mut c = self.conn.lock().map_err(|_| Error::Unavailable)?;
        f(&mut c).map_err(Error::from)
    }

    /// At start: a run the last process left unfinished is `interrupted`, never run again.
    pub fn recover(&self, now: i64) -> Result<usize> {
        self.with(|c| {
            let tx = c.transaction()?;
            tx.execute(
                "UPDATE run_steps SET state='failed', ended_at=?1, error='Noevia restarted during this step.' \
                 WHERE state='running'",
                params![now],
            )?;
            let n = tx.execute(
                "UPDATE runs SET state='interrupted', ended_at=?1, error='Noevia restarted during this run.' \
                 WHERE state IN ('queued','running')",
                params![now],
            )?;
            tx.commit()?;
            Ok(n)
        })
    }

    pub fn create(
        &self,
        user: &str,
        definition: &Definition,
        template_id: Option<&str>,
        now: i64,
    ) -> Result<String> {
        let json = serde_json::to_string(definition).map_err(|_| Error::Unavailable)?;
        let id = new_id();
        let inserted = self.with(|c| {
            c.execute(
                "INSERT INTO workflows(id,user_id,definition,template_id,created_at,updated_at) \
                 SELECT ?1,?2,?3,?4,?5,?5 \
                 WHERE (SELECT COUNT(*) FROM workflows WHERE user_id=?2) < ?6",
                params![id, user, json, template_id, now, MAX_PER_USER],
            )
        })?;
        if inserted == 0 {
            return Err(Error::Full);
        }
        Ok(id)
    }

    pub fn update(&self, user: &str, id: &str, definition: &Definition, now: i64) -> Result<bool> {
        let json = serde_json::to_string(definition).map_err(|_| Error::Unavailable)?;
        self.with(|c| {
            c.execute(
                "UPDATE workflows SET definition=?3, updated_at=?4 WHERE user_id=?1 AND id=?2",
                params![user, id, json, now],
            )
            .map(|n| n > 0)
        })
    }

    pub fn set_enabled(&self, user: &str, id: &str, enabled: bool, now: i64) -> Result<bool> {
        self.with(|c| {
            c.execute(
                "UPDATE workflows SET enabled=?3, updated_at=?4 WHERE user_id=?1 AND id=?2",
                params![user, id, i64::from(enabled), now],
            )
            .map(|n| n > 0)
        })
    }

    /// `(cron, zone, next run)`, or `None` to stop running on a schedule.
    pub fn set_schedule(
        &self,
        user: &str,
        id: &str,
        schedule: Option<(&str, &str, i64)>,
        now: i64,
    ) -> Result<bool> {
        let (cron, zone, next) = match schedule {
            Some((cron, zone, next)) => (Some(cron), Some(zone), Some(next)),
            None => (None, None, None),
        };
        self.with(|c| {
            c.execute(
                "UPDATE workflows SET cron=?3, zone=?4, next_run_at=?5, updated_at=?6 \
                 WHERE user_id=?1 AND id=?2",
                params![user, id, cron, zone, next, now],
            )
            .map(|n| n > 0)
        })
    }

    /// Schedules of switched-on workflows whose time has come, oldest first.
    pub fn due(&self, now: i64) -> Result<Vec<Due>> {
        self.with(|c| {
            let mut stmt = c.prepare(
                "SELECT user_id,id,cron,zone,next_run_at FROM workflows \
                 WHERE enabled=1 AND cron IS NOT NULL AND zone IS NOT NULL AND next_run_at<=?1 \
                 ORDER BY next_run_at LIMIT 100",
            )?;
            let rows = stmt.query_map(params![now], |r| {
                Ok(Due {
                    user: r.get(0)?,
                    id: r.get(1)?,
                    cron: r.get(2)?,
                    zone: r.get(3)?,
                    at: r.get(4)?,
                })
            })?;
            rows.collect()
        })
    }

    /// Moves a due schedule on before its run starts, so one time fires at most once. `false`
    /// when someone else moved it, or the workflow was switched off meanwhile.
    pub fn claim(&self, id: &str, at: i64, next: Option<i64>) -> Result<bool> {
        self.with(|c| {
            c.execute(
                "UPDATE workflows SET next_run_at=?3 WHERE id=?1 AND next_run_at=?2 AND enabled=1",
                params![id, at, next],
            )
            .map(|n| n > 0)
        })
    }

    /// The digest of the webhook secret, or `None` to remove the webhook.
    pub fn set_hook(&self, user: &str, id: &str, hash: Option<&str>, now: i64) -> Result<bool> {
        self.with(|c| {
            c.execute(
                "UPDATE workflows SET hook_hash=?3, updated_at=?4 WHERE user_id=?1 AND id=?2",
                params![user, id, hash, now],
            )
            .map(|n| n > 0)
        })
    }

    pub fn hook(&self, id: &str) -> Result<Option<Hook>> {
        self.with(|c| {
            c.query_row(
                "SELECT user_id,hook_hash FROM workflows WHERE id=?1 AND hook_hash IS NOT NULL",
                params![id],
                |r| {
                    Ok(Hook {
                        user: r.get(0)?,
                        hash: r.get(1)?,
                    })
                },
            )
            .optional()
        })
    }

    /// Removes the workflow with its runs and their steps.
    pub fn delete(&self, user: &str, id: &str) -> Result<bool> {
        self.with(|c| {
            c.execute(
                "DELETE FROM workflows WHERE user_id=?1 AND id=?2",
                params![user, id],
            )
            .map(|n| n > 0)
        })
    }

    pub fn get(&self, user: &str, id: &str) -> Result<Option<Workflow>> {
        self.with(|c| {
            c.query_row(
                &format!("SELECT {WORKFLOW_COLS} FROM workflows WHERE user_id=?1 AND id=?2"),
                params![user, id],
                workflow_of,
            )
            .optional()
            .map(Option::flatten)
        })
    }

    pub fn list(&self, user: &str) -> Result<Vec<Workflow>> {
        self.with(|c| {
            let mut stmt = c.prepare(&format!(
                "SELECT {WORKFLOW_COLS} FROM workflows WHERE user_id=?1 ORDER BY created_at, rowid"
            ))?;
            let rows = stmt.query_map(params![user], workflow_of)?;
            rows.filter_map(rusqlite::Result::transpose).collect()
        })
    }

    /// A new `queued` run, or `None` when this workflow already has an unfinished one (or is gone).
    /// Older runs beyond [`KEPT_RUNS`] are dropped.
    pub fn create_run(
        &self,
        user: &str,
        workflow_id: &str,
        trigger: &str,
        input: &str,
        now: i64,
    ) -> Result<Option<String>> {
        let id = new_id();
        self.with(|c| {
            let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let inserted = tx.execute(
                "INSERT INTO runs(id,workflow_id,user_id,trig,state,input,created_at) \
                 SELECT ?1,id,user_id,?4,'queued',?5,?6 FROM workflows \
                 WHERE id=?3 AND user_id=?2 AND NOT EXISTS( \
                   SELECT 1 FROM runs WHERE workflow_id=?3 AND state IN ('queued','running'))",
                params![id, user, workflow_id, trigger, input, now],
            )?;
            if inserted > 0 {
                tx.execute(
                    "DELETE FROM runs WHERE workflow_id=?1 AND id NOT IN ( \
                       SELECT id FROM runs WHERE workflow_id=?1 ORDER BY created_at DESC, rowid DESC LIMIT ?2)",
                    params![workflow_id, KEPT_RUNS],
                )?;
            }
            tx.commit()?;
            Ok((inserted > 0).then_some(id.clone()))
        })
    }

    pub fn start_run(&self, run_id: &str) -> Result<()> {
        self.with(|c| {
            c.execute(
                "UPDATE runs SET state='running' WHERE id=?1 AND state='queued'",
                params![run_id],
            )
            .map(|_| ())
        })
    }

    pub fn put_step(&self, run_id: &str, report: &StepReport<'_>, now: i64) -> Result<()> {
        let started = (report.state != State::Skipped).then_some(now);
        let ended = (report.state != State::Running).then_some(now);
        let seq = i64::try_from(report.seq).unwrap_or(i64::MAX);
        self.with(|c| {
            c.execute(
                "INSERT INTO run_steps(run_id,seq,step_id,name,kind,state,attempts,started_at,ended_at,output,error) \
                 VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11) \
                 ON CONFLICT(run_id,seq) DO UPDATE SET state=?6, attempts=?7, \
                   started_at=COALESCE(run_steps.started_at,?8), ended_at=?9, output=?10, error=?11",
                params![
                    run_id,
                    seq,
                    report.step.id,
                    report.step.name,
                    report.step.action.kind(),
                    report.state.code(),
                    report.attempts,
                    started,
                    ended,
                    stored(report.output),
                    stored(report.error),
                ],
            )
            .map(|_| ())
        })
    }

    pub fn finish_run(
        &self,
        run_id: &str,
        state: State,
        output: Option<&str>,
        error: Option<&str>,
        now: i64,
    ) -> Result<()> {
        self.with(|c| {
            c.execute(
                "UPDATE runs SET state=?2, output=?3, error=?4, ended_at=?5 \
                 WHERE id=?1 AND state IN ('queued','running')",
                params![run_id, state.code(), stored(output), stored(error), now],
            )
            .map(|_| ())
        })
    }

    /// Newest first, of one workflow or of all of the person's.
    pub fn runs(&self, user: &str, workflow_id: Option<&str>, limit: i64) -> Result<Vec<Run>> {
        self.with(|c| {
            let mut stmt = c.prepare(&format!(
                "SELECT {RUN_COLS} FROM runs WHERE user_id=?1 AND (?2 IS NULL OR workflow_id=?2) \
                 ORDER BY created_at DESC, rowid DESC LIMIT ?3"
            ))?;
            let rows = stmt.query_map(params![user, workflow_id, limit], run_of)?;
            rows.collect()
        })
    }

    pub fn run(&self, user: &str, run_id: &str) -> Result<Option<(Run, Vec<StepRow>)>> {
        self.with(|c| {
            let Some(run) = c
                .query_row(
                    &format!("SELECT {RUN_COLS} FROM runs WHERE user_id=?1 AND id=?2"),
                    params![user, run_id],
                    run_of,
                )
                .optional()?
            else {
                return Ok(None);
            };
            let mut stmt = c.prepare(
                "SELECT step_id,name,kind,state,attempts,started_at,ended_at,output,error \
                 FROM run_steps WHERE run_id=?1 ORDER BY seq",
            )?;
            let steps = stmt
                .query_map(params![run_id], |r| {
                    Ok(StepRow {
                        step_id: r.get(0)?,
                        name: r.get(1)?,
                        kind: r.get(2)?,
                        state: r.get(3)?,
                        attempts: r.get(4)?,
                        started_at: r.get(5)?,
                        ended_at: r.get(6)?,
                        output: r.get(7)?,
                        error: r.get(8)?,
                    })
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            Ok(Some((run, steps)))
        })
    }
}
