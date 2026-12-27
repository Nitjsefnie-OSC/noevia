//! Startup/restore task and run reconciliation (noevia#3586 / Priority 6A).
//!
//! Runs in `main.rs` before the HTTP server answers requests so that a freshly restored data
//! directory never surfaces stale `queued`, `running` or `waiting_approval` tasks/runs as active,
//! and never silently replays an external side-effect that may already have been sent before the
//! backup was taken.
//!
//! - `agents.db`: when `NOEVIA_AGENTS_FEED=1`, [`crate::agents_runner::Service::new`] already
//!   reconciles active runs under the run/handoff locks. When agents are off, this pass still
//!   reconciles an existing `agents.db` under the same locks so no stale active row survives boot.
//! - Per-account `users/<id>/jobs/*.jsonl`:
//!   - `code` and `browser` journals are reconciled via
//!     [`server_projects::task_store::Store::recover_reconcile`], flagging jobs with prior tool
//!     activity or pending approvals with structured `needsReconcile: true` and human-readable copy.
//!     Rust is the sole Code executor, so `code` is always reconciled at startup.
//!   - `deep_research` and `source` journals are delegated to
//!     [`server_projects::research_jobs::recover`] and [`server_projects::source_jobs::recover`] so
//!     research report results (`research.report.result`) and source locks/abandoned-request
//!     semantics are preserved rather than overwritten by a generic `job.interrupted`.
//!   - Corrupted/unreadable journals are left untouched for operator review, and symlinks are never
//!     followed.

use crate::App;
use server_projects::research_jobs;
use server_projects::source_jobs;
use server_projects::task_store::{Options as StoreOptions, Store as TaskStore};
use std::path::Path;
use std::sync::{Arc, OnceLock};

/// Optional marker file in `UI_DATA_DIR` created by restore tooling to force full journal
/// reconciliation even when paired behind legacy Node.
pub const RESTORE_MARKER: &str = ".restore-reconcile";

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Options {
    pub agents: bool,
    pub code: bool,
    pub browser: bool,
    pub jobs: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Summary {
    pub agent_runs: usize,
    pub task_journals: usize,
}

#[derive(Debug, Clone)]
pub(crate) struct JobOwners {
    pub start_id: String,
    pub born: String,
    pub research_owner: String,
    pub source_owner: String,
}

fn default_job_owners() -> &'static JobOwners {
    static FALLBACK: OnceLock<JobOwners> = OnceLock::new();
    FALLBACK.get_or_init(|| {
        let start_id = source_jobs::new_id().replace('-', "");
        let src = crate::source_job_routes::owner(&start_id);
        JobOwners {
            start_id: src.start,
            born: src.born,
            research_owner: source_jobs::new_id(),
            source_owner: src.owner,
        }
    })
}

fn owners_for_app(app: &Arc<App>) -> JobOwners {
    match app.config.start_id.as_deref() {
        Some(start) if !start.is_empty() => {
            let src = crate::source_job_routes::owner(start);
            let (_, _, research_owner) = app.config.research.owner(start);
            JobOwners {
                start_id: src.start,
                born: src.born,
                research_owner,
                source_owner: src.owner,
            }
        }
        _ => default_job_owners().clone(),
    }
}

/// Reconciles `data_dir` synchronously (for `spawn_blocking` at startup and unit tests).
/// Never creates missing `users/` or `jobs/` directories and never follows symlinks.
pub fn reconcile_dir(data_dir: &Path, opts: Options, now_ms: i64) -> Summary {
    reconcile_dir_with_owners(data_dir, opts, now_ms, None)
}

pub(crate) fn reconcile_dir_with_owners(
    data_dir: &Path,
    opts: Options,
    now_ms: i64,
    owners: Option<&JobOwners>,
) -> Summary {
    let mut summary = Summary::default();

    if opts.agents {
        match crate::agents_runner::try_reconcile_store(data_dir, now_ms) {
            Ok(n) => summary.agent_runs = summary.agent_runs.saturating_add(n),
            Err(e) => eprintln!("noevia-server: startup reconcile agents.db skipped: {e}"),
        }
    }

    let mut kinds: Vec<String> = Vec::new();
    if opts.code {
        kinds.push("code".to_owned());
    }
    if opts.browser {
        kinds.push("browser".to_owned());
    }
    if kinds.is_empty() && !opts.jobs {
        return summary;
    }

    let users_root = data_dir.join("users");
    let Ok(umeta) = std::fs::symlink_metadata(&users_root) else {
        return summary;
    };
    if !umeta.file_type().is_dir() {
        return summary;
    }
    let Ok(entries) = std::fs::read_dir(&users_root) else {
        return summary;
    };
    let job_owners = opts
        .jobs
        .then(|| owners.unwrap_or_else(|| default_job_owners()));

    for entry in entries.flatten() {
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if !ft.is_dir() {
            continue;
        }
        let user_dir = entry.path();
        let jobs_dir = user_dir.join("jobs");
        let Ok(jmeta) = std::fs::symlink_metadata(&jobs_dir) else {
            continue;
        };
        if !jmeta.file_type().is_dir() {
            continue;
        }
        if !kinds.is_empty() {
            let store = TaskStore::with(
                &user_dir,
                StoreOptions {
                    kinds: Some(kinds.clone()),
                    ..StoreOptions::default()
                },
                Box::new(server_projects::task_store::date_now),
                Box::new(String::new),
            );
            match store.recover_reconcile(&|_| false) {
                Ok(n) => summary.task_journals = summary.task_journals.saturating_add(n),
                Err(e) => eprintln!(
                    "noevia-server: startup reconcile task journals skipped: {}",
                    e.message
                ),
            }
        }
        if let Some(o) = job_owners {
            let fname = entry.file_name();
            let Some(user_id) = fname.to_str() else {
                continue;
            };
            let rctx = research_jobs::Context {
                data_dir,
                start_id: &o.start_id,
            };
            let rowner = research_jobs::Owner {
                user: user_id,
                start: &o.start_id,
                born: &o.born,
                owner: &o.research_owner,
            };
            match research_jobs::recover(rctx, rowner) {
                Ok(n) => summary.task_journals = summary.task_journals.saturating_add(n),
                Err(e) => eprintln!(
                    "noevia-server: startup reconcile deep_research journals skipped: {e:?}"
                ),
            }
            let sctx = source_jobs::Context {
                data_dir,
                start_id: &o.start_id,
            };
            match source_jobs::recover(sctx, user_id, &o.start_id, &o.born, &o.source_owner) {
                Ok(n) => summary.task_journals = summary.task_journals.saturating_add(n),
                Err(e) => {
                    eprintln!("noevia-server: startup reconcile source journals skipped: {e:?}")
                }
            }
        }
    }

    summary
}

pub(crate) fn options_for_app(app: &Arc<App>, data_dir: &Path) -> Options {
    let marker = std::fs::symlink_metadata(data_dir.join(RESTORE_MARKER))
        .is_ok_and(|m| m.file_type().is_file());
    Options {
        agents: app.agents.is_none(),
        // Rust is the sole Code executor regardless of NOEVIA_FRONT_ONLY (code_routes.rs).
        code: true,
        browser: app.config.front_only || app.config.browser.executor || marker,
        jobs: app.config.front_only || marker,
    }
}

/// Runs startup/restore reconciliation before the server accepts requests.
pub async fn run(app: &Arc<App>) -> Summary {
    let Some(data_dir) = app.config.data_dir.clone() else {
        return Summary::default();
    };
    let opts = options_for_app(app, &data_dir);
    let owners = opts.jobs.then(|| owners_for_app(app));
    let now = crate::identity::now_ms();
    let summary = tokio::task::spawn_blocking(move || {
        reconcile_dir_with_owners(&data_dir, opts, now, owners.as_ref())
    })
    .await
    .unwrap_or_default();
    if summary.agent_runs > 0 || summary.task_journals > 0 {
        println!(
            "noevia-server: startup reconcile held {} agent run(s) and {} task journal(s)",
            summary.agent_runs, summary.task_journals
        );
    }
    summary
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;
    use js_json::JValue;
    use serde_json::json;
    use server_agents::{NewEvent, Store as AgentsStore};
    use server_projects::task_store::{
        NewJob, Options as TaskOptions, Store as TaskStore, NEEDS_RECONCILE_TOOL_REASON,
    };

    fn write_jsonl(path: &Path, rows: &[serde_json::Value]) {
        let mut out = String::new();
        for r in rows {
            out.push_str(&r.to_string());
            out.push('\n');
        }
        std::fs::write(path, out).unwrap();
    }

    fn make_app(data_dir: &Path, extra_env: &[(&str, &str)]) -> Arc<App> {
        let db = server_store::rusqlite::Connection::open(server_store::db_path(data_dir)).unwrap();
        db.execute_batch(include_str!(
            "../../../crates/server-store/tests/fixtures/node-schema.sql"
        ))
        .unwrap();
        drop(db);
        let data = data_dir.to_string_lossy().into_owned();
        let config = crate::config::Config::from_lookup(|k| match k {
            "NOEVIA_LEGACY_UPSTREAM" => Some("http://127.0.0.1:9".into()),
            "UI_DATA_DIR" => Some(data.clone()),
            _ => extra_env
                .iter()
                .find(|(n, _)| *n == k)
                .map(|(_, v)| (*v).to_string()),
        })
        .unwrap();
        App::new(config)
    }

    #[test]
    fn reconcile_dir_holds_restored_agent_runs_and_task_journals_with_external_effects() {
        let dir = tempfile::tempdir().unwrap();
        let data_dir = dir.path();

        // 1. Seed agents.db with a completed run and a running run that already sent an external effect.
        let (agent_done, agent_external) = {
            let store = AgentsStore::open(data_dir).unwrap();
            let done = store
                .create_run(
                    "00000000-0000-4000-8000-000000000001",
                    "brief",
                    "manual",
                    "brief",
                    "finished",
                    10,
                )
                .unwrap()
                .unwrap();
            assert!(store
                .finish(
                    "00000000-0000-4000-8000-000000000001",
                    &done,
                    "done",
                    None,
                    20
                )
                .unwrap());

            let ext = store
                .create_run(
                    "00000000-0000-4000-8000-000000000001",
                    "brief",
                    "manual",
                    "brief",
                    "sent-external",
                    30,
                )
                .unwrap()
                .unwrap();
            assert!(store
                .set_state(
                    "00000000-0000-4000-8000-000000000001",
                    &ext,
                    "running",
                    None,
                    40
                )
                .unwrap());
            store
                .append_event(
                    "00000000-0000-4000-8000-000000000001",
                    &ext,
                    50,
                    NewEvent {
                        event: "tool.started",
                        step: Some("send"),
                        tool: Some("external_post"),
                        arg: Some("idem-ext-1"),
                        ok: None,
                    },
                )
                .unwrap();
            store
                .append_event(
                    "00000000-0000-4000-8000-000000000001",
                    &ext,
                    55,
                    NewEvent {
                        event: "tool.completed",
                        step: Some("send"),
                        tool: Some("external_post"),
                        arg: Some("idem-ext-1"),
                        ok: Some(true),
                    },
                )
                .unwrap();
            (done, ext)
        };

        // 2. Seed users/u-1/jobs/*.jsonl with code, browser tasks (one with external tool call, one corrupted).
        let user_dir = data_dir
            .join("users")
            .join("00000000-0000-4000-8000-000000000001");
        std::fs::create_dir_all(&user_dir).unwrap();
        let next = std::sync::atomic::AtomicU64::new(1);
        let ts = TaskStore::with(
            &user_dir,
            TaskOptions::default(),
            Box::new(|| 1000.0),
            Box::new(move || {
                let n = next.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                format!("00000000-0000-4000-8000-{n:012x}")
            }),
        );

        let code_ext = ts
            .create(NewJob {
                kind: "code",
                project_id: Some("proj-1"),
                parent_id: None,
                capabilities: &[],
            })
            .unwrap();
        ts.append(&code_ext, "job.started", JValue::Undefined)
            .unwrap();
        ts.append(
            &code_ext,
            "tool.started",
            JValue::obj([("tool", JValue::Str("external_deploy".into()))]),
        )
        .unwrap();
        ts.append(
            &code_ext,
            "tool.completed",
            JValue::obj([("tool", JValue::Str("external_deploy".into()))]),
        )
        .unwrap();

        let browser_run = ts
            .create(NewJob {
                kind: "browser",
                project_id: Some("proj-1"),
                parent_id: None,
                capabilities: &[],
            })
            .unwrap();
        ts.append(&browser_run, "job.started", JValue::Undefined)
            .unwrap();

        let code_done = ts
            .create(NewJob {
                kind: "code",
                project_id: Some("proj-1"),
                parent_id: None,
                capabilities: &[],
            })
            .unwrap();
        ts.append(&code_done, "job.started", JValue::Undefined)
            .unwrap();
        ts.append(&code_done, "job.completed", JValue::Undefined)
            .unwrap();

        let corrupt_id = "00000000-0000-4000-8000-ffffffffffff";
        std::fs::write(
            user_dir.join("jobs").join(format!("{corrupt_id}.jsonl")),
            "{corrupt\n{corrupt2\n",
        )
        .unwrap();

        // 3. Run startup reconcile.
        let summary = reconcile_dir(
            data_dir,
            Options {
                agents: true,
                code: true,
                browser: true,
                jobs: true,
            },
            500,
        );
        assert_eq!(summary.agent_runs, 1);
        assert_eq!(summary.task_journals, 2);

        // Verify agents.db outcomes.
        let store = AgentsStore::open(data_dir).unwrap();
        let r_ext = store
            .run("00000000-0000-4000-8000-000000000001", &agent_external)
            .unwrap()
            .unwrap();
        assert_eq!(r_ext.state, "interrupted");
        assert_eq!(r_ext.reason.as_deref(), Some("needs_reconcile"));
        assert_eq!(r_ext.error_code.as_deref(), Some("restart"));
        assert_eq!(
            r_ext
                .summary_json(600)
                .get("reason")
                .and_then(|v| v.as_str()),
            Some("needs_reconcile")
        );

        let r_done = store
            .run("00000000-0000-4000-8000-000000000001", &agent_done)
            .unwrap()
            .unwrap();
        assert_eq!(r_done.state, "done");

        // Verify task journals.
        let j_code = ts.get(&code_ext).unwrap().unwrap();
        assert_eq!(j_code.status.as_str(), Some("interrupted"));
        assert!(j_code.needs_reconcile);
        assert_eq!(j_code.error.as_str(), Some(NEEDS_RECONCILE_TOOL_REASON));

        let j_browser = ts.get(&browser_run).unwrap().unwrap();
        assert_eq!(j_browser.status.as_str(), Some("interrupted"));
        assert!(!j_browser.needs_reconcile);

        let j_done = ts.get(&code_done).unwrap().unwrap();
        assert_eq!(j_done.status.as_str(), Some("completed"));

        assert!(ts.get(corrupt_id).unwrap_err().is_unreadable());

        // Idempotent on second start.
        let second = reconcile_dir(
            data_dir,
            Options {
                agents: true,
                code: true,
                browser: true,
                jobs: true,
            },
            600,
        );
        assert_eq!(second, Summary::default());
    }

    #[test]
    fn reconcile_dir_delegates_deep_research_preserving_report_result_and_source_jobs() {
        let dir = tempfile::tempdir().unwrap();
        let data_dir = dir.path();
        let user_dir = data_dir
            .join("users")
            .join("00000000-0000-4000-8000-000000000001");
        let jobs_dir = user_dir.join("jobs");
        std::fs::create_dir_all(&jobs_dir).unwrap();
        std::fs::write(
            user_dir.join("projects.json"),
            r#"{"projects":[{"id":"proj-1","name":"Synth"}]}"#,
        )
        .unwrap();

        let old_owner = "00000000-0000-4000-8000-111111111111";
        let res_with_report = "00000000-0000-4000-8000-222222222221";
        let res_running = "00000000-0000-4000-8000-222222222222";
        let src_running = "00000000-0000-4000-8000-222222222223";

        let saved_report = json!({
            "markdown": "# Synthetic Research Report\nPreserved findings.",
            "sections": [{"title": "Findings", "body": "Do not discard."}]
        });

        write_jsonl(
            &jobs_dir.join(format!("{res_with_report}.jsonl")),
            &[
                json!({
                    "job": res_with_report, "seq": 1, "type": "job.created", "at": 1000,
                    "data": {"kind": "deep_research", "projectId": "proj-1", "owner": old_owner, "run": "r-1", "request": "00000000-0000-4000-8000-333333333331", "question": "Q", "mode": "skipped", "questions": []}
                }),
                json!({"job": res_with_report, "seq": 2, "type": "job.started", "at": 1001, "data": {}}),
                json!({
                    "job": res_with_report, "seq": 3, "type": "tool.started", "at": 1002,
                    "data": {"tool": "research.report.result", "result": saved_report}
                }),
            ],
        );
        write_jsonl(
            &jobs_dir.join(format!("{res_running}.jsonl")),
            &[
                json!({
                    "job": res_running, "seq": 1, "type": "job.created", "at": 1000,
                    "data": {"kind": "deep_research", "projectId": "proj-1", "owner": old_owner, "run": "r-2", "request": "00000000-0000-4000-8000-333333333332", "question": "Q2", "mode": "skipped", "questions": []}
                }),
                json!({"job": res_running, "seq": 2, "type": "job.started", "at": 1001, "data": {}}),
                json!({"job": res_running, "seq": 3, "type": "tool.started", "at": 1002, "data": {"tool": "web.search"}}),
            ],
        );
        write_jsonl(
            &jobs_dir.join(format!("{src_running}.jsonl")),
            &[
                json!({
                    "job": src_running, "seq": 1, "type": "job.created", "at": 1000,
                    "data": {"kind": "source", "projectId": "proj-1", "owner": old_owner, "run": "r-3", "request": "00000000-0000-4000-8000-333333333333"}
                }),
                json!({"job": src_running, "seq": 2, "type": "job.started", "at": 1001, "data": {}}),
            ],
        );

        let summary = reconcile_dir(
            data_dir,
            Options {
                agents: false,
                code: false,
                browser: false,
                jobs: true,
            },
            500,
        );
        assert_eq!(summary.task_journals, 3);

        let owners = default_job_owners();
        let rctx = research_jobs::Context {
            data_dir,
            start_id: &owners.start_id,
        };
        let with_report = research_jobs::read(
            rctx,
            "00000000-0000-4000-8000-000000000001",
            "proj-1",
            res_with_report,
        )
        .unwrap()
        .unwrap();
        assert_eq!(with_report["status"], "failed");
        assert_eq!(with_report["result"], saved_report);
        assert!(with_report["error"]
            .as_str()
            .is_some_and(|e| e.contains("Review saved files before retrying.")));

        let plain_res = research_jobs::read(
            rctx,
            "00000000-0000-4000-8000-000000000001",
            "proj-1",
            res_running,
        )
        .unwrap()
        .unwrap();
        assert_eq!(plain_res["status"], "interrupted");

        let sctx = source_jobs::Context {
            data_dir,
            start_id: &owners.start_id,
        };
        let src = source_jobs::read(
            sctx,
            "00000000-0000-4000-8000-000000000001",
            "proj-1",
            src_running,
        )
        .unwrap()
        .unwrap();
        assert_eq!(src["status"], "interrupted");

        // Second pass with the same owners is idempotent.
        let again = reconcile_dir(
            data_dir,
            Options {
                agents: false,
                code: false,
                browser: false,
                jobs: true,
            },
            600,
        );
        assert_eq!(again, Summary::default());
    }

    #[test]
    fn try_reconcile_store_respects_locks_missing_db_and_symlinks() {
        let dir = tempfile::tempdir().unwrap();
        let data_dir = dir.path();

        // 1. Missing agents.db returns Ok(0) and does not create it.
        assert_eq!(
            crate::agents_runner::try_reconcile_store(data_dir, 100).unwrap(),
            0
        );
        assert!(!data_dir.join(server_agents::FILE).exists());

        // 2. Seed an active run in agents.db.
        let run_id = {
            let store = AgentsStore::open(data_dir).unwrap();
            let id = store
                .create_run(
                    "00000000-0000-4000-8000-000000000001",
                    "brief",
                    "manual",
                    "brief",
                    "active-run",
                    10,
                )
                .unwrap()
                .unwrap();
            assert!(store
                .set_state(
                    "00000000-0000-4000-8000-000000000001",
                    &id,
                    "running",
                    None,
                    20
                )
                .unwrap());
            id
        };

        // 3. Holding agents.lock causes try_reconcile_store to skip without touching the run.
        let lock_file = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(data_dir.join(crate::agents_runner::LOCK_FILE))
            .unwrap();
        rustix::fs::flock(
            &lock_file,
            rustix::fs::FlockOperation::NonBlockingLockExclusive,
        )
        .unwrap();
        assert_eq!(
            crate::agents_runner::try_reconcile_store(data_dir, 200).unwrap(),
            0
        );
        {
            let store = AgentsStore::open(data_dir).unwrap();
            assert_eq!(
                store
                    .run("00000000-0000-4000-8000-000000000001", &run_id)
                    .unwrap()
                    .unwrap()
                    .state,
                "running"
            );
        }
        // Unlocked, not only closed: another test may be starting a program just now (noevia#4754).
        rustix::fs::flock(&lock_file, rustix::fs::FlockOperation::Unlock).unwrap();
        drop(lock_file);

        // 4. Holding agents-handoff.lock also causes try_reconcile_store to skip.
        let handoff_file = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(data_dir.join("agents-handoff.lock"))
            .unwrap();
        rustix::fs::flock(
            &handoff_file,
            rustix::fs::FlockOperation::NonBlockingLockExclusive,
        )
        .unwrap();
        assert_eq!(
            crate::agents_runner::try_reconcile_store(data_dir, 250).unwrap(),
            0
        );
        {
            let store = AgentsStore::open(data_dir).unwrap();
            assert_eq!(
                store
                    .run("00000000-0000-4000-8000-000000000001", &run_id)
                    .unwrap()
                    .unwrap()
                    .state,
                "running"
            );
        }
        // Unlocked, not only closed: another test may be starting a program just now (noevia#4754).
        rustix::fs::flock(&handoff_file, rustix::fs::FlockOperation::Unlock).unwrap();
        drop(handoff_file);

        // 5. Symlinked agents.db is ignored without following the link.
        #[cfg(unix)]
        {
            let sym_dir = tempfile::tempdir().unwrap();
            std::os::unix::fs::symlink(
                data_dir.join(server_agents::FILE),
                sym_dir.path().join(server_agents::FILE),
            )
            .unwrap();
            assert_eq!(
                crate::agents_runner::try_reconcile_store(sym_dir.path(), 260).unwrap(),
                0
            );
            let store = AgentsStore::open(data_dir).unwrap();
            assert_eq!(
                store
                    .run("00000000-0000-4000-8000-000000000001", &run_id)
                    .unwrap()
                    .unwrap()
                    .state,
                "running"
            );
        }

        // 6. Once unlocked, try_reconcile_store reconciles the run.
        assert_eq!(
            crate::agents_runner::try_reconcile_store(data_dir, 300).unwrap(),
            1
        );
        let store = AgentsStore::open(data_dir).unwrap();
        assert_eq!(
            store
                .run("00000000-0000-4000-8000-000000000001", &run_id)
                .unwrap()
                .unwrap()
                .state,
            "interrupted"
        );
    }

    #[cfg(unix)]
    #[test]
    fn reconcile_dir_ignores_symlinked_users_root() {
        let dir = tempfile::tempdir().unwrap();
        let target = tempfile::tempdir().unwrap();
        let user_dir = target.path().join("00000000-0000-4000-8000-000000000001");
        std::fs::create_dir_all(&user_dir).unwrap();
        let ts = TaskStore::with(
            &user_dir,
            TaskOptions::default(),
            Box::new(|| 1000.0),
            Box::new(|| "00000000-0000-4000-8000-000000000099".to_owned()),
        );
        let id = ts
            .create(NewJob {
                kind: "code",
                project_id: Some("p-1"),
                parent_id: None,
                capabilities: &[],
            })
            .unwrap();
        ts.append(&id, "job.started", JValue::Undefined).unwrap();

        std::os::unix::fs::symlink(target.path(), dir.path().join("users")).unwrap();
        let summary = reconcile_dir(
            dir.path(),
            Options {
                agents: false,
                code: true,
                browser: true,
                jobs: true,
            },
            500,
        );
        assert_eq!(summary, Summary::default());
        assert_eq!(
            ts.get(&id).unwrap().unwrap().status.as_str(),
            Some("running")
        );
    }

    #[tokio::test]
    async fn run_wires_options_for_paired_mode_marker_and_agents_service() {
        let start_id = "0123456789abcdef0123456789abcdef";

        // 1. Paired mode (front_only=false, browser.executor=false, agents=None, no marker):
        //    reconciles agents.db AND code (F4), but leaves browser & deep_research alone.
        let dir = tempfile::tempdir().unwrap();
        let user_dir = dir
            .path()
            .join("users")
            .join("00000000-0000-4000-8000-000000000001");
        std::fs::create_dir_all(&user_dir).unwrap();
        std::fs::write(
            user_dir.join("projects.json"),
            r#"{"projects":[{"id":"p-1","name":"Synth"}]}"#,
        )
        .unwrap();
        let next = std::sync::atomic::AtomicU64::new(1);
        let ts = TaskStore::with(
            &user_dir,
            TaskOptions::default(),
            Box::new(|| 1000.0),
            Box::new(move || {
                let n = next.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                format!("00000000-0000-4000-8000-{n:012x}")
            }),
        );
        let code_id = ts
            .create(NewJob {
                kind: "code",
                project_id: Some("p-1"),
                parent_id: None,
                capabilities: &[],
            })
            .unwrap();
        ts.append(&code_id, "job.started", JValue::Undefined)
            .unwrap();
        let browser_id = ts
            .create(NewJob {
                kind: "browser",
                project_id: Some("p-1"),
                parent_id: None,
                capabilities: &[],
            })
            .unwrap();
        ts.append(&browser_id, "job.started", JValue::Undefined)
            .unwrap();
        let res_id = "00000000-0000-4000-8000-444444444441";
        write_jsonl(
            &user_dir.join("jobs").join(format!("{res_id}.jsonl")),
            &[
                json!({
                    "job": res_id, "seq": 1, "type": "job.created", "at": 1000,
                    "data": {"kind": "deep_research", "projectId": "p-1", "owner": "00000000-0000-4000-8000-111111111111", "run": "r-1", "request": "00000000-0000-4000-8000-555555555551", "question": "Q", "mode": "skipped", "questions": []}
                }),
                json!({"job": res_id, "seq": 2, "type": "job.started", "at": 1001, "data": {}}),
            ],
        );
        let agent_id = {
            let store = AgentsStore::open(dir.path()).unwrap();
            let id = store
                .create_run(
                    "00000000-0000-4000-8000-000000000001",
                    "brief",
                    "manual",
                    "brief",
                    "paired-run",
                    10,
                )
                .unwrap()
                .unwrap();
            assert!(store
                .set_state(
                    "00000000-0000-4000-8000-000000000001",
                    &id,
                    "running",
                    None,
                    20
                )
                .unwrap());
            id
        };

        // Symlinked .restore-reconcile marker must be ignored (F6).
        #[cfg(unix)]
        {
            let decoy = dir.path().join("decoy-marker");
            std::fs::write(&decoy, "1").unwrap();
            std::os::unix::fs::symlink(&decoy, dir.path().join(RESTORE_MARKER)).unwrap();
        }

        let app_paired = make_app(dir.path(), &[("NOEVIA_START_ID", start_id)]);
        assert!(app_paired.agents.is_none());
        let opts_paired = options_for_app(&app_paired, dir.path());
        assert_eq!(
            opts_paired,
            Options {
                agents: true,
                code: true,
                browser: false,
                jobs: false,
            }
        );
        let sum_paired = run(&app_paired).await;
        assert_eq!(sum_paired.agent_runs, 1);
        assert_eq!(sum_paired.task_journals, 1);
        assert_eq!(
            ts.get(&code_id).unwrap().unwrap().status.as_str(),
            Some("interrupted")
        );
        assert_eq!(
            ts.get(&browser_id).unwrap().unwrap().status.as_str(),
            Some("running")
        );
        let rctx = research_jobs::Context {
            data_dir: dir.path(),
            start_id,
        };
        assert_eq!(
            research_jobs::read(rctx, "00000000-0000-4000-8000-000000000001", "p-1", res_id)
                .unwrap()
                .unwrap()["status"],
            "running"
        );
        assert_eq!(
            AgentsStore::open(dir.path())
                .unwrap()
                .run("00000000-0000-4000-8000-000000000001", &agent_id)
                .unwrap()
                .unwrap()
                .state,
            "interrupted"
        );

        // 2. Replace symlink with real .restore-reconcile marker: browser + deep_research now reconcile.
        let _ = std::fs::remove_file(dir.path().join(RESTORE_MARKER));
        std::fs::write(dir.path().join(RESTORE_MARKER), "1").unwrap();
        let opts_marker = options_for_app(&app_paired, dir.path());
        assert_eq!(
            opts_marker,
            Options {
                agents: true,
                code: true,
                browser: true,
                jobs: true,
            }
        );
        let sum_marker = run(&app_paired).await;
        assert_eq!(sum_marker.agent_runs, 0);
        assert_eq!(sum_marker.task_journals, 2);
        assert_eq!(
            ts.get(&browser_id).unwrap().unwrap().status.as_str(),
            Some("interrupted")
        );
        assert_eq!(
            research_jobs::read(rctx, "00000000-0000-4000-8000-000000000001", "p-1", res_id)
                .unwrap()
                .unwrap()["status"],
            "interrupted"
        );

        // 3. When NOEVIA_AGENTS_FEED=1, app.agents is Some(_) so opts.agents is false (no double run).
        let dir2 = tempfile::tempdir().unwrap();
        let app_agents = make_app(
            dir2.path(),
            &[("NOEVIA_START_ID", start_id), ("NOEVIA_AGENTS_FEED", "1")],
        );
        assert!(app_agents.agents.is_some());
        let opts_agents = options_for_app(&app_agents, dir2.path());
        assert!(!opts_agents.agents);
        assert!(opts_agents.code);
    }
}
