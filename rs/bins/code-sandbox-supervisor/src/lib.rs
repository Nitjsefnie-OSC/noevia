//! Native socket and process lifecycle for the isolated Code sandbox.
//! Source-only: no image or selector uses this binary yet.
#![forbid(unsafe_code)]

use std::collections::{HashMap, HashSet};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex as StdMutex, OnceLock};
use std::time::Duration;

use nix::sys::signal::{killpg, Signal};
use nix::sys::wait::{waitid, Id, WaitPidFlag, WaitStatus};
use nix::unistd::{getpgid, getsid, Pid};
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::process::{Child, Command};
use tokio::sync::{watch, Mutex, Notify, OwnedSemaphorePermit, Semaphore};
use tokio::task::JoinSet;
use tokio::time::Instant;

mod limits;
mod reactor;
pub mod tree;

const REAPER_EXIT_SLACK: Duration = Duration::from_secs(2);

const MAX_START_BYTES: usize = 64 * 1024;
const START_TIMEOUT: Duration = Duration::from_secs(15);
const MAX_CONNECTIONS: usize = 4;
const MAX_WALL_MS: u64 = 2 * 60 * 60 * 1000;
const SESSION_HELPER_NAME: &str = "code-sandbox-session-exec";
const SESSION_READY: &[u8] = b"NOEVIA-SESSION-READY\n";
const SESSION_ACK: u8 = b'R';
const SESSION_READY_TIMEOUT: Duration = Duration::from_secs(2);

#[derive(Clone, Debug)]
pub struct Config {
    pub command: PathBuf,
    pub session_helper: PathBuf,
    pub args: Vec<String>,
    pub root: PathBuf,
    pub max_connections: usize,
    pub max_wall: Duration,
    pub grace: Duration,
    pub fallback_home: Option<String>,
    pub rust_bridge: bool,
}

impl Config {
    pub fn from_env() -> Result<(Self, u16), String> {
        let command = std::env::var("CODE_HARNESS_COMMAND")
            .map_err(|_| "CODE_HARNESS_COMMAND is required".to_owned())?;
        let root =
            std::env::var("WORKSPACE_ROOT").map_err(|_| "WORKSPACE_ROOT is required".to_owned())?;
        if command.is_empty() || root.is_empty() {
            return Err("CODE_HARNESS_COMMAND and WORKSPACE_ROOT are required".into());
        }
        validate_harness_command(Path::new(&command))?;
        let port = match std::env::var("PORT") {
            Ok(value) => value.parse::<u16>().map_err(|_| "PORT must be 0..65535")?,
            Err(_) => 8030,
        };
        let session_helper = session_helper_path()?;
        validate_session_helper(&session_helper)?;
        let connections =
            positive_integer_env("CODE_SANDBOX_MAX_CONNECTIONS", MAX_CONNECTIONS as u64)?;
        let max_connections = checked_connections(connections)?;
        let config = Self {
            command: command.into(),
            session_helper,
            args: std::env::var("CODE_HARNESS_ARGS")
                .unwrap_or_default()
                .split(' ')
                .filter(|part| !part.is_empty())
                .map(str::to_owned)
                .collect(),
            root: root.into(),
            max_connections,
            max_wall: Duration::from_millis(positive_integer_env(
                "CODE_SANDBOX_MAX_WALL_MS",
                MAX_WALL_MS,
            )?),
            grace: Duration::from_secs(5),
            fallback_home: std::env::var("HOME").ok().filter(|v| !v.is_empty()),
            rust_bridge: std::env::var("SANDBOX_BRIDGE_IMPL").ok().as_deref() == Some("rust"),
        };
        config.validate().map_err(|error| error.to_string())?;
        Ok((config, port))
    }

    /// Enforce the same startup contract for direct library callers.
    pub fn validate(&self) -> std::io::Result<()> {
        validate_session_helper(&self.session_helper).map_err(std::io::Error::other)?;
        validate_harness_command(&self.command).map_err(std::io::Error::other)?;
        if self.max_connections == 0 || self.max_connections > Semaphore::MAX_PERMITS {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "CODE_SANDBOX_MAX_CONNECTIONS is outside the supported range",
            ));
        }
        limits::validate(Instant::now().into_std(), self.max_wall, self.grace)
            .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidInput, error))
    }
}

fn session_helper_path() -> Result<PathBuf, String> {
    let executable = std::env::current_exe()
        .map_err(|error| format!("cannot locate sandbox supervisor executable: {error}"))?;
    let directory = executable
        .parent()
        .ok_or("cannot locate sandbox supervisor directory")?;
    Ok(directory.join(SESSION_HELPER_NAME))
}

fn validate_session_helper(path: &Path) -> Result<(), String> {
    if !path.is_absolute() {
        return Err("sandbox session helper must be an absolute path".into());
    }
    let metadata = path.symlink_metadata().map_err(|error| {
        format!(
            "required sandbox session helper {} is unavailable: {error}",
            path.display()
        )
    })?;
    if !metadata.is_file() || metadata.permissions().mode() & 0o111 == 0 {
        return Err(format!(
            "required sandbox session helper {} is not executable",
            path.display()
        ));
    }
    Ok(())
}

fn validate_harness_command(path: &Path) -> Result<(), String> {
    if !path.is_absolute() {
        return Err("CODE_HARNESS_COMMAND must be an absolute path".into());
    }
    let metadata = path.metadata().map_err(|error| {
        format!(
            "CODE_HARNESS_COMMAND {} is unavailable: {error}",
            path.display()
        )
    })?;
    if !metadata.is_file() || metadata.permissions().mode() & 0o111 == 0 {
        return Err(format!(
            "CODE_HARNESS_COMMAND {} is not executable",
            path.display()
        ));
    }
    Ok(())
}

fn positive_integer_env(key: &str, fallback: u64) -> Result<u64, String> {
    match std::env::var(key) {
        Err(std::env::VarError::NotPresent) => Ok(fallback),
        Err(_) => Err(format!("{key} must be a positive decimal integer")),
        Ok(raw) => positive_integer(key, &raw),
    }
}

fn positive_integer(key: &str, raw: &str) -> Result<u64, String> {
    if raw.is_empty() || !raw.bytes().all(|b| b.is_ascii_digit()) {
        return Err(format!("{key} must be a positive decimal integer"));
    }
    let value = raw
        .parse::<u64>()
        .map_err(|_| format!("{key} is too large"))?;
    if value == 0 {
        return Err(format!("{key} must be greater than zero"));
    }
    Ok(value)
}

fn checked_connections(value: u64) -> Result<usize, String> {
    let count = usize::try_from(value)
        .map_err(|_| "CODE_SANDBOX_MAX_CONNECTIONS is too large".to_owned())?;
    if count == 0 || count > Semaphore::MAX_PERMITS {
        return Err("CODE_SANDBOX_MAX_CONNECTIONS is outside the supported range".into());
    }
    Ok(count)
}

#[derive(Debug, PartialEq, Eq)]
struct Start {
    cwd: PathBuf,
    env: HashMap<String, String>,
}

fn parse_start(
    line: &str,
    root: &Path,
    fallback_home: Option<&str>,
) -> Result<Start, &'static str> {
    let parsed: Value = serde_json::from_str(&sandbox_bridge::start::start_json(line))
        .map_err(|_| "the sandbox bridge is unavailable")?;
    if parsed.get("start") != Some(&Value::Bool(true)) {
        return Err("the first line must be noevia’s start message");
    }
    let cwd = parsed
        .get("cwd")
        .and_then(Value::as_str)
        .ok_or("that workspace is not inside this sandbox")?;
    let resolved_root = root
        .canonicalize()
        .map_err(|_| "that workspace is not inside this sandbox")?;
    let resolved = Path::new(cwd)
        .canonicalize()
        .map_err(|_| "that workspace is not inside this sandbox")?;
    if !resolved.starts_with(&resolved_root) {
        return Err("that workspace is not inside this sandbox");
    }
    let mut env = HashMap::new();
    if let Some(fields) = parsed.get("env").and_then(Value::as_object) {
        for (key, value) in fields {
            if let Some(value) = value.as_str() {
                env.insert(key.clone(), value.to_owned());
            }
        }
    }
    if env.get("HOME").is_none_or(String::is_empty) {
        env.remove("HOME");
        if let Some(home) = fallback_home.filter(|h| !h.is_empty()) {
            env.insert("HOME".into(), home.to_owned());
        }
    }
    Ok(Start { cwd: resolved, env })
}

async fn read_start(stream: &mut TcpStream) -> Result<(String, Vec<u8>), &'static str> {
    tokio::time::timeout(START_TIMEOUT, async {
        let mut buffer = Vec::new();
        loop {
            if let Some(end) = buffer.iter().position(|b| *b == b'\n') {
                if end > MAX_START_BYTES {
                    return Err("start line too long");
                }
                let line = std::str::from_utf8(buffer.get(..end).ok_or("start line too long")?)
                    .map_err(|_| "the first line must be noevia’s start message")?
                    .to_owned();
                return Ok((line, buffer.iter().skip(end + 1).copied().collect()));
            }
            if buffer.len() >= MAX_START_BYTES {
                return Err("start line too long");
            }
            let mut chunk = [0_u8; 4096];
            let count = stream
                .read(&mut chunk)
                .await
                .map_err(|_| "the first line must be noevia’s start message")?;
            if count == 0 {
                return Err("the first line must be noevia’s start message");
            }
            buffer.extend(chunk.iter().take(count).copied());
        }
    })
    .await
    .map_err(|_| "start line timed out")?
}

async fn refuse(stream: &mut TcpStream, message: &str) {
    let line = json!({"jsonrpc":"2.0","id":null,"error":{"code":-32000,"message":message}})
        .to_string()
        + "\n";
    let _ = tokio::time::timeout(Duration::from_secs(1), stream.write_all(line.as_bytes())).await;
    let _ = stream.shutdown().await;
}

// PR_SET_CHILD_SUBREAPER is a per-process kernel attribute, so active session
// reapers must be tracked process-wide to prevent any concurrent listener or
// test in the same process from sweeping another listener's live reaper.
#[derive(Default)]
struct SweepState {
    requested_gen: u64,
    completed_gen: u64,
    active: bool,
    handoff_pending: bool,
}

/// RAII counter guard constructed synchronously BEFORE `handle.spawn(...)` and moved
/// into the spawned future so dropping an unpolled future on runtime shutdown still
/// decrements `DETACHED_CLEANUPS`.
struct DetachedCleanupGuard;

impl DetachedCleanupGuard {
    fn new() -> Self {
        DETACHED_CLEANUPS.fetch_add(1, Ordering::SeqCst);
        Self
    }
}

impl Drop for DetachedCleanupGuard {
    fn drop(&mut self) {
        DETACHED_CLEANUPS.fetch_sub(1, Ordering::SeqCst);
    }
}

/// RAII handoff guard constructed while holding `SWEEP_STATE` (after setting
/// `handoff_pending = true`) and moved into the spawned continuation future.
/// Guarantees zero zero-count gap against `wait_for_cleanup_idle()` and zero leak
/// if the spawned future is dropped before its first poll.
struct DetachedHandoffGuard {
    pending_cleared: bool,
}

impl DetachedHandoffGuard {
    fn new_under_lock(state: &mut SweepState) -> Self {
        state.handoff_pending = true;
        DETACHED_CLEANUPS.fetch_add(1, Ordering::SeqCst);
        Self {
            pending_cleared: false,
        }
    }

    fn clear_pending(&mut self) {
        if !self.pending_cleared {
            let mut state = lock_sweep_state();
            state.handoff_pending = false;
            self.pending_cleared = true;
        }
    }
}

impl Drop for DetachedHandoffGuard {
    fn drop(&mut self) {
        if !self.pending_cleared {
            let mut state = lock_sweep_state();
            state.handoff_pending = false;
        }
        DETACHED_CLEANUPS.fetch_sub(1, Ordering::SeqCst);
    }
}

static ACTIVE_REAPERS: OnceLock<StdMutex<HashSet<i32>>> = OnceLock::new();
static SPAWN_SWEEP_LOCK: OnceLock<Arc<Mutex<()>>> = OnceLock::new();
static SWEEP_STATE: OnceLock<StdMutex<SweepState>> = OnceLock::new();
static SWEEP_NOTIFY: OnceLock<Notify> = OnceLock::new();
static DETACHED_CLEANUPS: AtomicUsize = AtomicUsize::new(0);

fn active_reapers() -> &'static StdMutex<HashSet<i32>> {
    ACTIVE_REAPERS.get_or_init(|| StdMutex::new(HashSet::new()))
}

fn spawn_sweep_lock() -> &'static Arc<Mutex<()>> {
    SPAWN_SWEEP_LOCK.get_or_init(|| Arc::new(Mutex::new(())))
}

fn sweep_state() -> &'static StdMutex<SweepState> {
    SWEEP_STATE.get_or_init(|| StdMutex::new(SweepState::default()))
}

fn lock_sweep_state() -> std::sync::MutexGuard<'static, SweepState> {
    sweep_state()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn sweep_notify() -> &'static Notify {
    SWEEP_NOTIFY.get_or_init(Notify::new)
}

/// Coalesced, cancellation-safe async orphan sweep:
/// - Tracks requests with a mutex-guarded generation counter + `tokio::sync::Notify` so
///   there is no lost-wakeup race and coalesced callers ALWAYS await completion of a sweep
///   pass that started at or after their request before releasing their connection permit.
/// - Moves an `OwnedMutexGuard` of `SPAWN_SWEEP_LOCK` into each `spawn_blocking` pass so
///   cancelling an async task cannot release the lock while `sweep_orphaned_pass` is running.
async fn sweep_orphans_serialized() {
    // Atomically bump `requested_gen` AND claim `active = true` (if idle) under the SAME
    // SWEEP_STATE lock so no observer can ever see `!active && completed_gen < requested_gen`.
    let mut target_gen: Option<u64> = None;
    loop {
        let notified = sweep_notify().notified();
        tokio::pin!(notified);
        let became_runner = {
            let mut state = lock_sweep_state();
            let target = *target_gen.get_or_insert_with(|| {
                state.requested_gen = state.requested_gen.saturating_add(1);
                state.requested_gen
            });
            if state.completed_gen >= target {
                return;
            }
            if !state.active {
                state.active = true;
                true
            } else {
                // Register waiter BEFORE releasing SWEEP_STATE so notify_waiters() cannot be missed.
                notified.as_mut().enable();
                false
            }
        };
        if became_runner {
            break;
        }
        notified.await;
    }

    struct RunnerGuard {
        armed: bool,
    }
    impl Drop for RunnerGuard {
        fn drop(&mut self) {
            if self.armed {
                // Construct DetachedHandoffGuard while STILL holding SWEEP_STATE so
                // DETACHED_CLEANUPS is incremented atomically before state.active=false
                // becomes visible to wait_for_cleanup_idle() (zero race window, at most
                // one continuation via handoff_pending).
                let handoff_guard = {
                    let mut state = lock_sweep_state();
                    state.active = false;
                    sweep_notify().notify_waiters();
                    if state.completed_gen < state.requested_gen && !state.handoff_pending {
                        Some(DetachedHandoffGuard::new_under_lock(&mut state))
                    } else {
                        None
                    }
                };
                if let Some(mut handoff_guard) = handoff_guard {
                    if let Ok(handle) = tokio::runtime::Handle::try_current() {
                        // Move handoff_guard INTO the future before spawn so dropping an
                        // unpolled future on runtime shutdown still clears handoff_pending
                        // and decrements DETACHED_CLEANUPS.
                        handle.spawn(async move {
                            handoff_guard.clear_pending();
                            sweep_orphans_serialized().await;
                            drop(handoff_guard);
                        });
                    }
                    // If no runtime is active, dropping handoff_guard here immediately
                    // restores handoff_pending=false and decrements DETACHED_CLEANUPS.
                }
            }
        }
    }
    let mut runner_guard = RunnerGuard { armed: true };

    let Ok(sup_pid) = i32::try_from(std::process::id()) else {
        let mut state = lock_sweep_state();
        state.completed_gen = state.requested_gen;
        state.active = false;
        runner_guard.armed = false;
        sweep_notify().notify_waiters();
        return;
    };
    let sup_start = tree::read_proc_info(sup_pid)
        .map(|i| i.starttime)
        .unwrap_or(0);

    loop {
        let batch_gen = {
            let mut state = lock_sweep_state();
            if state.completed_gen >= state.requested_gen {
                state.active = false;
                runner_guard.armed = false;
                sweep_notify().notify_waiters();
                break;
            }
            state.requested_gen
        };

        let mut last_pidfd_error = false;
        for _ in 0..200 {
            let lock_guard = Arc::clone(spawn_sweep_lock()).lock_owned().await;
            let live = snapshot_reapers();
            let outcome = tokio::task::spawn_blocking(move || {
                // Keep SPAWN_SWEEP_LOCK held until `sweep_orphaned_pass` finishes, even if the
                // awaiting async task is cancelled mid-pass.
                let _held = lock_guard;
                tree::sweep_orphaned_pass(sup_pid, sup_start, &live)
            })
            .await
            .unwrap_or(tree::SweepPassOutcome {
                has_more: false,
                pidfd_error: true,
            });
            last_pidfd_error = outcome.pidfd_error;
            if !outcome.has_more {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        if last_pidfd_error {
            eprintln!("code-sandbox: supervisor orphan sweep exhausted retries with pidfd errors");
        }

        let mut state = lock_sweep_state();
        if batch_gen > state.completed_gen {
            state.completed_gen = batch_gen;
        }
        if state.completed_gen >= state.requested_gen {
            state.active = false;
            runner_guard.armed = false;
            sweep_notify().notify_waiters();
            break;
        }
        sweep_notify().notify_waiters();
    }
}

/// Wait until any in-flight detached `GroupGuard::drop` cleanup and coalesced orphan
/// sweep have finished. Used by shutdown and integration tests sharing a single PID.
#[doc(hidden)]
pub async fn wait_for_cleanup_idle() {
    loop {
        let (idle, needs_drive) = {
            let state = lock_sweep_state();
            let detached = DETACHED_CLEANUPS.load(Ordering::SeqCst);
            if detached == 0 && !state.active {
                if state.completed_gen >= state.requested_gen {
                    (true, false)
                } else {
                    (false, true)
                }
            } else {
                (false, false)
            }
        };
        if idle {
            break;
        }
        if needs_drive {
            sweep_orphans_serialized().await;
            continue;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

fn register_reaper(pid: i32) {
    match active_reapers().lock() {
        Ok(mut set) => {
            set.insert(pid);
        }
        Err(poisoned) => {
            poisoned.into_inner().insert(pid);
        }
    }
}

fn unregister_reaper(pid: i32) {
    match active_reapers().lock() {
        Ok(mut set) => {
            set.remove(&pid);
        }
        Err(poisoned) => {
            poisoned.into_inner().remove(&pid);
        }
    }
}

fn snapshot_reapers() -> HashSet<i32> {
    active_reapers()
        .lock()
        .map(|set| set.clone())
        .unwrap_or_else(|poisoned| poisoned.into_inner().clone())
}

struct ReaperSlot(Option<i32>);

impl ReaperSlot {
    fn new(pid: i32) -> Self {
        register_reaper(pid);
        Self(Some(pid))
    }

    fn release(&mut self) {
        if let Some(pid) = self.0.take() {
            unregister_reaper(pid);
        }
    }
}

impl Drop for ReaperSlot {
    fn drop(&mut self) {
        self.release();
    }
}

/// Exclusively owns the session reaper's `tokio::process::Child` and its `ReaperSlot` so the PID
/// stays in `ACTIVE_REAPERS` until Tokio itself has reaped `Child` (never double-reaped with raw
/// `waitpid`, and never blocking in `Drop`).
struct GroupGuard {
    pid: Pid,
    armed: bool,
    child: Option<Child>,
    slot: Option<ReaperSlot>,
}

impl GroupGuard {
    fn new(pid: Pid, child: Child, slot: ReaperSlot) -> Self {
        Self {
            pid,
            armed: true,
            child: Some(child),
            slot: Some(slot),
        }
    }

    fn signal(&self, signal: Signal) -> nix::Result<()> {
        killpg(self.pid, signal)
    }

    fn finish_slot(slot: Option<ReaperSlot>, reaped: bool) {
        if let Some(mut slot) = slot {
            if reaped {
                slot.release();
            } else {
                // Child remained unreaped (e.g. stuck in uninterruptible D-state); keep PID
                // reserved in ACTIVE_REAPERS so sweep_orphaned_pass cannot race with Tokio's
                // background OrphanQueue.
                std::mem::forget(slot);
            }
        }
    }

    /// Kill, reap through Tokio's `Child::wait`, and only THEN release `ReaperSlot`.
    async fn kill_and_reap(&mut self) {
        let _ = self.signal(Signal::SIGKILL);
        let reaped = if let Some(mut child) = self.child.take() {
            matches!(
                tokio::time::timeout(Duration::from_secs(1), child.wait()).await,
                Ok(Ok(_))
            ) || matches!(child.try_wait(), Ok(Some(_)))
        } else {
            true
        };
        self.armed = false;
        Self::finish_slot(self.slot.take(), reaped);
    }

    /// Wait for the session reaper to finish teardown and reap through Tokio's `Child::wait`
    /// before releasing `ReaperSlot`. Returns `true` if the supervisor must run an orphan sweep.
    async fn wait_reap_and_disarm(&mut self, wait_budget: Duration, wait_gracefully: bool) -> bool {
        let mut sweep_needed = false;
        let reaped = if let Some(mut child) = self.child.take() {
            if wait_gracefully {
                match tokio::time::timeout(wait_budget, child.wait()).await {
                    Ok(Ok(status)) => {
                        if status.signal().is_some() {
                            sweep_needed = true;
                        }
                        true
                    }
                    Ok(Err(_)) | Err(_) => {
                        let _ = self.signal(Signal::SIGKILL);
                        let killed_reaped = matches!(
                            tokio::time::timeout(Duration::from_secs(1), child.wait()).await,
                            Ok(Ok(_))
                        ) || matches!(child.try_wait(), Ok(Some(_)));
                        sweep_needed = true;
                        killed_reaped
                    }
                }
            } else {
                match tokio::time::timeout(Duration::from_secs(1), child.wait()).await {
                    Ok(Ok(status)) => {
                        sweep_needed = status.signal().is_some();
                        true
                    }
                    Ok(Err(_)) | Err(_) => {
                        sweep_needed = true;
                        matches!(child.try_wait(), Ok(Some(_)))
                    }
                }
            }
        } else {
            true
        };
        self.armed = false;
        Self::finish_slot(self.slot.take(), reaped);
        sweep_needed
    }
}

impl Drop for GroupGuard {
    fn drop(&mut self) {
        if self.armed {
            self.armed = false;
            let pid = self.pid;
            let child = self.child.take();
            let slot = self.slot.take();
            let _ = killpg(pid, Signal::SIGKILL);
            if let Ok(handle) = tokio::runtime::Handle::try_current() {
                // Construct DetachedCleanupGuard BEFORE handle.spawn and move it into the
                // future so dropping an unpolled task on runtime shutdown cannot leak the counter.
                let cleanup_guard = DetachedCleanupGuard::new();
                handle.spawn(async move {
                    let _cleanup_guard = cleanup_guard;
                    let reaped = if let Some(mut c) = child {
                        matches!(
                            tokio::time::timeout(Duration::from_secs(2), c.wait()).await,
                            Ok(Ok(_))
                        ) || matches!(c.try_wait(), Ok(Some(_)))
                    } else {
                        true
                    };
                    GroupGuard::finish_slot(slot, reaped);
                    sweep_orphans_serialized().await;
                });
            } else {
                // Runtime is shutting down: non-blocking try_wait through Child only.
                if let Some(mut c) = child {
                    if matches!(c.try_wait(), Ok(Some(_))) {
                        drop(slot);
                    } else {
                        // Keep slot leaked only during process shutdown if unreaped.
                        std::mem::forget(slot);
                    }
                }
            }
        }
    }
}

// A dropped JoinHandle detaches its task. Connection ownership must instead
// cancel every pipe/socket task even when its normal teardown is bypassed.
struct AbortOnDrop(tokio::task::AbortHandle);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

#[derive(Clone, Copy)]
enum OutputPhase {
    Reading,
    Writing,
}

enum OutputDrain {
    Finished,
    Idle,
    Stalled,
    Deadline,
    Aborted,
}

#[derive(Clone, Copy)]
struct OutputProgress {
    phase: OutputPhase,
    at: Instant,
}

// A child may exit while a descendant keeps stdout open. Let already queued
// bytes drain. A quiet pipe gets a short idle window; an active but blocked
// socket write gets a separate bounded stall window. Each successful write
// refreshes progress. An absolute deadline still bounds an escaped writer.
const OUTPUT_READ_IDLE: Duration = Duration::from_millis(100);
const OUTPUT_WRITE_STALL: Duration = Duration::from_secs(2);
const OUTPUT_POST_EXIT_MAX: Duration = Duration::from_secs(10);

enum Stop {
    Child,
    Client,
    Input,
    Wall,
    Shutdown,
    LostIdentity,
}

// WNOWAIT observes exit without reaping. The leader (including a zombie)
// holds its PID/PGID reservation until group teardown signals are complete.
fn leader_state(pid: Pid) -> nix::Result<bool> {
    match waitid(
        Id::Pid(pid),
        WaitPidFlag::WEXITED | WaitPidFlag::WNOHANG | WaitPidFlag::WNOWAIT,
    )? {
        WaitStatus::StillAlive => Ok(false),
        _ => Ok(true),
    }
}

async fn observe_leader(pid: Pid) -> Stop {
    loop {
        match leader_state(pid) {
            Ok(true) => return Stop::Child,
            Ok(false) => tokio::time::sleep(Duration::from_millis(10)).await,
            Err(nix::errno::Errno::EINTR) => continue,
            Err(_) => return Stop::LostIdentity,
        }
    }
}

async fn stop_unready_child(child: &mut Child) -> bool {
    // Before the readiness exchange, this PID may still be in our own
    // process group. Never address a numeric PGID here.
    let _ = child.start_kill();
    matches!(
        tokio::time::timeout(Duration::from_secs(1), child.wait()).await,
        Ok(Ok(_))
    ) || matches!(child.try_wait(), Ok(Some(_)))
}

async fn connection(
    mut stream: TcpStream,
    config: Config,
    mut shutdown: watch::Receiver<bool>,
    permit: OwnedSemaphorePermit,
) {
    let start = tokio::select! {
        value = read_start(&mut stream) => value,
        _ = shutdown.changed() => return,
    };
    let (line, rest) = match start {
        Ok(v) => v,
        Err(reason) => {
            refuse(&mut stream, reason).await;
            return;
        }
    };
    let start = match parse_start(&line, &config.root, config.fallback_home.as_deref()) {
        Ok(v) => v,
        Err(reason) => {
            refuse(&mut stream, reason).await;
            return;
        }
    };
    let grace_ms = u64::try_from(config.grace.as_millis()).unwrap_or(u64::MAX);
    let mut command = Command::new(&config.session_helper);
    command
        .arg("--grace-ms")
        .arg(grace_ms.to_string())
        .arg("--")
        .arg(&config.command)
        .args(&config.args)
        .current_dir(&start.cwd)
        .env_clear()
        .envs(&start.env)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(false);
    if config.rust_bridge {
        // The downstream pi bridge must keep its pinned Rust/WASM framing.
        command.env("SANDBOX_BRIDGE_IMPL", "rust");
    }
    let spawned = {
        let _spawn_guard = spawn_sweep_lock().lock().await;
        command.spawn().map(|child| {
            let pid = child.id().and_then(|id| i32::try_from(id).ok());
            let slot = pid.map(ReaperSlot::new);
            (child, pid, slot)
        })
    };
    let (mut child, pid, reaper_slot) = match spawned {
        Ok((child, Some(pid), Some(slot))) => (child, pid, slot),
        Ok((mut child, _, _)) => {
            stop_unready_child(&mut child).await;
            refuse(&mut stream, "the sandbox agent could not start").await;
            return;
        }
        Err(_) => {
            refuse(&mut stream, "the sandbox agent could not start").await;
            return;
        }
    };
    let (Some(mut stdin), Some(mut stdout), Some(mut stderr)) =
        (child.stdin.take(), child.stdout.take(), child.stderr.take())
    else {
        let reaped = stop_unready_child(&mut child).await;
        GroupGuard::finish_slot(Some(reaper_slot), reaped);
        refuse(&mut stream, "the sandbox agent could not start").await;
        return;
    };
    // The helper first calls setsid(), then writes a marker and waits for an
    // ack before exec. Until this exchange completes, no group cleanup is
    // safe: a disconnect can arrive while it still belongs to our own SID.
    let ready = tokio::time::timeout(SESSION_READY_TIMEOUT, async {
        let mut marker = [0_u8; SESSION_READY.len()];
        stdout.read_exact(&mut marker).await?;
        if marker != SESSION_READY {
            return Err(std::io::Error::other("invalid sandbox session marker"));
        }
        let child_pid = Pid::from_raw(pid);
        let sid = getsid(Some(child_pid)).map_err(std::io::Error::other)?;
        let pgid = getpgid(Some(child_pid)).map_err(std::io::Error::other)?;
        if sid != child_pid || pgid != child_pid {
            return Err(std::io::Error::other("sandbox session identity mismatch"));
        }
        Ok::<(), std::io::Error>(())
    })
    .await;
    if !matches!(ready, Ok(Ok(()))) {
        let reaped = stop_unready_child(&mut child).await;
        GroupGuard::finish_slot(Some(reaper_slot), reaped);
        refuse(&mut stream, "the sandbox agent could not start").await;
        return;
    }
    // Arm while the helper still owns the verified, waitable session leader,
    // before the acknowledgement can allow the harness to execute.
    let mut guard = GroupGuard::new(Pid::from_raw(pid), child, reaper_slot);
    // The one-byte ack is sent only after the bounded, verified phase. Do not
    // wrap this write in a cancellable timeout: if it were delivered just as
    // the timeout fired, the harness could exec before direct-PID cleanup.
    if stdin.write_all(&[SESSION_ACK]).await.is_err() {
        guard.kill_and_reap().await;
        refuse(&mut stream, "the sandbox agent could not start").await;
        return;
    }
    let (mut reader, writer) = stream.into_split();
    let writer = Arc::new(Mutex::new(writer));
    let mut input = tokio::spawn(async move {
        let mut stdin_open = rest.is_empty() || stdin.write_all(&rest).await.is_ok();
        let mut chunk = [0_u8; 8192];
        loop {
            let count = reader.read(&mut chunk).await?;
            if count == 0 {
                break;
            }
            // Node ignores child.stdin errors. Continue draining the socket so
            // a child that closed stdin can still finish and send its stdout.
            if stdin_open {
                let bytes = chunk
                    .get(..count)
                    .ok_or_else(|| std::io::Error::other("read count exceeded buffer"))?;
                if stdin.write_all(bytes).await.is_err() {
                    stdin_open = false;
                }
            }
        }
        let _ = stdin.shutdown().await;
        Ok::<(), std::io::Error>(())
    });
    let _input_abort = AbortOnDrop(input.abort_handle());
    let (output_failure_tx, output_failure_rx) = tokio::sync::oneshot::channel();
    let (output_progress_tx, mut output_progress_rx) = watch::channel(OutputProgress {
        phase: OutputPhase::Reading,
        at: Instant::now(),
    });
    let output_writer = Arc::clone(&writer);
    let mut output = tokio::spawn(async move {
        let mut chunk = [0_u8; 8192];
        loop {
            let _ = output_progress_tx.send(OutputProgress {
                phase: OutputPhase::Reading,
                at: Instant::now(),
            });
            let count = match stdout.read(&mut chunk).await {
                Ok(count) => count,
                Err(error) => {
                    let _ = output_failure_tx.send(());
                    return Err(error);
                }
            };
            if count == 0 {
                return Ok::<(), std::io::Error>(());
            }
            let bytes = chunk
                .get(..count)
                .ok_or_else(|| std::io::Error::other("read count exceeded buffer"))?;
            let _ = output_progress_tx.send(OutputProgress {
                phase: OutputPhase::Writing,
                at: Instant::now(),
            });
            if let Err(error) = output_writer.lock().await.write_all(bytes).await {
                let _ = output_failure_tx.send(());
                return Err(error);
            }
        }
    });
    let _output_abort = AbortOnDrop(output.abort_handle());
    let output_failed = async {
        match output_failure_rx.await {
            Ok(()) => Stop::Client,
            Err(_) => std::future::pending().await,
        }
    };
    let stderr_task = tokio::spawn(async move {
        let mut chunk = [0_u8; 2048];
        while let Ok(count) = stderr.read(&mut chunk).await {
            if count == 0 {
                break;
            }
            // No untrusted stderr is logged: it may contain tokens.
        }
    });
    let _stderr_abort = AbortOnDrop(stderr_task.abort_handle());
    let wall_deadline = Instant::from_std(limits::deadline_or_now(
        Instant::now().into_std(),
        config.max_wall,
    ));
    let reason = tokio::select! {
        state = observe_leader(guard.pid) => state,
        state = output_failed => state,
        _ = &mut input => Stop::Input,
        _ = tokio::time::sleep_until(wall_deadline) => Stop::Wall,
        _ = shutdown.changed() => Stop::Shutdown,
    };
    // No child.wait()/try_wait() has reaped the group leader. WNOWAIT keeps its
    // PID reserved even after exit, so the following group signals cannot
    // address a different process group.
    let identity_ok = !matches!(reason, Stop::LostIdentity) && leader_state(guard.pid).is_ok();
    let term_sent = if identity_ok {
        guard.signal(Signal::SIGTERM).is_ok()
    } else {
        // If some external reaper stole the child, the numeric PGID is no
        // longer safe to address. Fail closed on this connection.
        eprintln!("code-sandbox: child identity was lost before group teardown");
        false
    };
    if !matches!(reason, Stop::Input) {
        input.abort();
        let _ = input.await;
    }
    let mut group_killed = false;
    let grace_deadline = Instant::from_std(limits::deadline_or_now(
        Instant::now().into_std(),
        config.grace,
    ));
    let output_drain = if matches!(reason, Stop::Child) {
        let drain_started = Instant::now();
        let drain_deadline = (drain_started + OUTPUT_POST_EXIT_MAX).min(wall_deadline);
        loop {
            let progress = *output_progress_rx.borrow_and_update();
            let wait = match progress.phase {
                OutputPhase::Reading => OUTPUT_READ_IDLE,
                OutputPhase::Writing => OUTPUT_WRITE_STALL,
            };
            let progress_deadline = progress.at.max(drain_started) + wait;
            tokio::select! {
                biased;
                _ = &mut output => break OutputDrain::Finished,
                _ = tokio::time::sleep_until(drain_deadline) => break OutputDrain::Deadline,
                _ = tokio::time::sleep_until(grace_deadline), if !group_killed && term_sent => {
                    let _ = guard.signal(Signal::SIGKILL);
                    group_killed = true;
                }
                changed = output_progress_rx.changed() => {
                    if changed.is_err() {
                        break OutputDrain::Finished;
                    }
                }
                _ = tokio::time::sleep_until(progress_deadline) => {
                    break match progress.phase {
                        OutputPhase::Reading => OutputDrain::Idle,
                        OutputPhase::Writing => OutputDrain::Stalled,
                    };
                }
            }
        }
    } else {
        OutputDrain::Aborted
    };
    if !matches!(output_drain, OutputDrain::Finished) {
        output.abort();
        let _ = output.await;
    }
    stderr_task.abort();
    let _ = stderr_task.await;
    let partial_output = matches!(
        output_drain,
        OutputDrain::Idle | OutputDrain::Stalled | OutputDrain::Deadline
    );
    if partial_output {
        // A partial ACP frame must surface as a TCP error, not clean EOF.
        // Tokio zero linger sends RST and never blocks this async worker.
        eprintln!(
            "code-sandbox: output forwarding exceeded its post-exit bound; response may be incomplete"
        );
        if let Ok(sink) = tokio::time::timeout(Duration::from_millis(200), writer.lock()).await {
            if sink.as_ref().set_zero_linger().is_err() {
                eprintln!("code-sandbox: failed to abort incomplete output connection");
            }
        }
    }
    if matches!(reason, Stop::Wall) {
        let message = json!({"jsonrpc":"2.0","id":null,"error":{"code":-32000,
            "message":"The agent ran past the sandbox time limit and was stopped."}})
        .to_string()
            + "\n";
        if let Ok(mut sink) = tokio::time::timeout(Duration::from_millis(200), writer.lock()).await
        {
            let _ = tokio::time::timeout(
                Duration::from_millis(200),
                sink.write_all(message.as_bytes()),
            )
            .await;
        }
    }
    if !partial_output {
        if let Ok(mut sink) = tokio::time::timeout(Duration::from_millis(200), writer.lock()).await
        {
            let _ = tokio::time::timeout(Duration::from_millis(200), sink.shutdown()).await;
        }
    }
    if partial_output {
        // OwnedWriteHalf::drop sends FIN even with zero linger. Suppress that
        // shutdown so closing the underlying socket sends RST instead.
        match Arc::try_unwrap(writer) {
            Ok(mutex) => mutex.into_inner().forget(),
            Err(writer) => {
                eprintln!("code-sandbox: incomplete output socket still has a writer");
                drop(writer);
            }
        }
    } else {
        drop(writer);
    }
    // Wait for the session reaper to finish teardown (SIGTERM -> grace -> SIGKILL -> ECHILD)
    // and reap through Tokio before releasing the PID from ACTIVE_REAPERS and freeing `permit`.
    let wait_budget = config.grace.saturating_add(REAPER_EXIT_SLACK);
    let sweep_needed = guard
        .wait_reap_and_disarm(wait_budget, identity_ok && !group_killed)
        .await;
    if sweep_needed {
        sweep_orphans_serialized().await;
    }
    drop(permit);
}

/// Serve until the watch sender announces shutdown. The caller owns the listener.
pub async fn serve(
    listener: TcpListener,
    config: Config,
    mut shutdown: watch::Receiver<bool>,
) -> std::io::Result<()> {
    config.validate()?;
    if *shutdown.borrow() {
        return Ok(());
    }
    tree::enable_subreaper_and_shield()?;
    let (stop_connections, connection_shutdown) = watch::channel(false);
    let permits = Arc::new(Semaphore::new(config.max_connections));
    let mut tasks = JoinSet::new();
    let result = loop {
        match reactor::next_event(&listener, &mut tasks, &mut shutdown).await {
            reactor::Event::Stop => break Ok(()),
            reactor::Event::Joined(joined) => {
                if let Some(Err(error)) = joined {
                    eprintln!("code-sandbox: connection task failed: {error}");
                }
            }
            reactor::Event::Accepted(accepted) => {
                let (mut stream, _) = match accepted {
                    Ok(accepted) => accepted,
                    Err(error) => break Err(error),
                };
                match Arc::clone(&permits).try_acquire_owned() {
                    Ok(permit) => {
                        tasks.spawn(connection(
                            stream,
                            config.clone(),
                            connection_shutdown.clone(),
                            permit,
                        ));
                    }
                    Err(_) => {
                        refuse(&mut stream, &format!("The sandbox is already running {} agents; try again when one finishes.", config.max_connections)).await;
                    }
                }
            }
        }
    };
    // Accept failures and external stop use the same owned graceful cleanup.
    // Do not return an error while JoinSet would merely abort live connections.
    let _ = stop_connections.send(true);
    while tasks.join_next().await.is_some() {}
    wait_for_cleanup_idle().await;
    result
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn parse_start_filters_environment_and_symlink_escape() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("root");
        let work = root.join("task");
        std::fs::create_dir_all(&work).unwrap();
        let outside = dir.path().join("outside");
        std::fs::create_dir(&outside).unwrap();
        std::os::unix::fs::symlink(&outside, root.join("escape")).unwrap();
        let line = format!(
            r#"{{"noevia":"start","cwd":"{}","env":{{"PATH":"/bin","LD_PRELOAD":"bad","HOME":10}}}}"#,
            work.display()
        );
        let start = parse_start(&line, &root, Some("/fallback")).unwrap();
        assert_eq!(start.cwd, work);
        assert_eq!(start.env.get("PATH").map(String::as_str), Some("/bin"));
        assert_eq!(start.env.get("HOME").map(String::as_str), Some("/fallback"));
        assert!(!start.env.contains_key("LD_PRELOAD"));
        let bad = format!(
            r#"{{"noevia":"start","cwd":"{}"}}"#,
            root.join("escape").display()
        );
        assert!(parse_start(&bad, &root, None).is_err());
        assert!(parse_start(r#"{"method":"initialize"}"#, &root, None).is_err());
        let empty_home = format!(
            r#"{{"noevia":"start","cwd":"{}","env":{{"HOME":""}}}}"#,
            work.display()
        );
        let start = parse_start(&empty_home, &root, Some("/fallback")).unwrap();
        assert_eq!(start.env.get("HOME").map(String::as_str), Some("/fallback"));
    }

    #[test]
    fn session_helper_must_exist_and_be_executable() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("missing");
        assert!(validate_session_helper(&missing).is_err());
        let file = dir.path().join("not-executable");
        std::fs::write(&file, b"helper").unwrap();
        assert!(validate_session_helper(&file).is_err());
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o700)).unwrap();
        assert!(validate_session_helper(&file).is_ok());
        let symlink = dir.path().join("symlink");
        std::os::unix::fs::symlink(&file, &symlink).unwrap();
        assert!(validate_session_helper(&symlink).is_err());
    }

    #[test]
    fn relative_executable_helper_is_refused() {
        let cwd = std::env::current_dir().unwrap();
        let dir = tempfile::tempdir_in(&cwd).unwrap();
        let helper = dir.path().join("helper");
        std::fs::write(&helper, b"helper").unwrap();
        std::fs::set_permissions(&helper, std::fs::Permissions::from_mode(0o700)).unwrap();
        assert!(validate_session_helper(&helper).is_ok());
        let relative = helper.strip_prefix(&cwd).unwrap();
        assert!(!relative.is_absolute());
        assert!(validate_session_helper(relative).is_err());
    }

    #[test]
    fn harness_command_must_be_absolute_and_executable() {
        assert!(validate_harness_command(Path::new("opencode")).is_err());
        assert!(validate_harness_command(Path::new("/bin/sh")).is_ok());
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("not-executable");
        std::fs::write(&file, b"harness").unwrap();
        assert!(validate_harness_command(&file).is_err());
    }

    #[test]
    fn connection_cap_rejects_semaphore_overflow() {
        assert!(checked_connections(u64::MAX).is_err());
        assert!(checked_connections((Semaphore::MAX_PERMITS as u64) + 1).is_err());
        assert_eq!(checked_connections(4).unwrap(), 4);
    }

    #[test]
    fn configured_limits_reject_noninteger_values_instead_of_expanding() {
        assert_eq!(positive_integer("limit", "7").unwrap(), 7);
        for value in ["1.5", "1e3", "0.5", "NaN", "", "0", "-1"] {
            assert!(positive_integer("limit", value).is_err(), "{value}");
        }
    }

    // Serialize the 4 sweep unit tests that mutate process-wide SWEEP_STATE / DETACHED_CLEANUPS.
    static SWEEP_TEST_LOCK: OnceLock<Mutex<()>> = OnceLock::new();

    async fn sweep_test_lock() -> tokio::sync::MutexGuard<'static, ()> {
        SWEEP_TEST_LOCK.get_or_init(|| Mutex::new(())).lock().await
    }

    #[tokio::test]
    async fn coalesced_sweeps_complete_cleanly_even_when_runner_is_cancelled() {
        let _sweep_guard = sweep_test_lock().await;
        // Hold SPAWN_SWEEP_LOCK so the first runner blocks inside `lock_owned`,
        // then launch a second coalesced caller, cancel the first runner, release
        // the lock, and prove the second caller takes over and completes cleanly
        // with zero lost wakeup.
        let held = Arc::clone(spawn_sweep_lock()).lock_owned().await;
        let first = tokio::spawn(sweep_orphans_serialized());
        tokio::time::sleep(Duration::from_millis(20)).await;
        let second = tokio::spawn(sweep_orphans_serialized());
        tokio::time::sleep(Duration::from_millis(20)).await;

        first.abort();
        let _ = first.await;
        drop(held);

        tokio::time::timeout(Duration::from_secs(3), second)
            .await
            .unwrap()
            .unwrap();
        tokio::time::timeout(Duration::from_secs(3), wait_for_cleanup_idle())
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn sole_runner_cancellation_with_no_waiters_hands_off_and_never_deadlocks() {
        let _sweep_guard = sweep_test_lock().await;
        // Hold SPAWN_SWEEP_LOCK so the sole runner blocks inside `lock_owned()`, then
        // cancel it with ZERO concurrent waiters. RunnerGuard::drop must hand off the
        // pending generation so `wait_for_cleanup_idle()` finishes cleanly instead of hanging.
        let held = Arc::clone(spawn_sweep_lock()).lock_owned().await;
        let sole = tokio::spawn(sweep_orphans_serialized());
        tokio::time::sleep(Duration::from_millis(20)).await;

        sole.abort();
        let _ = sole.await;
        drop(held);

        tokio::time::timeout(Duration::from_secs(3), wait_for_cleanup_idle())
            .await
            .unwrap();
        let state = lock_sweep_state();
        assert!(!state.active);
        assert!(!state.handoff_pending);
        assert!(state.completed_gen >= state.requested_gen);
    }

    #[tokio::test]
    async fn detached_guards_moved_into_unpolled_futures_decrement_counter_on_drop() {
        let _sweep_guard = sweep_test_lock().await;
        let base = DETACHED_CLEANUPS.load(Ordering::SeqCst);
        {
            let cleanup_guard = DetachedCleanupGuard::new();
            assert_eq!(DETACHED_CLEANUPS.load(Ordering::SeqCst), base + 1);
            let unpolled = async move {
                let _g = cleanup_guard;
            };
            drop(unpolled);
        }
        assert_eq!(DETACHED_CLEANUPS.load(Ordering::SeqCst), base);

        {
            let handoff_guard = {
                let mut state = lock_sweep_state();
                DetachedHandoffGuard::new_under_lock(&mut state)
            };
            assert_eq!(DETACHED_CLEANUPS.load(Ordering::SeqCst), base + 1);
            assert!(lock_sweep_state().handoff_pending);
            let unpolled = async move {
                let _g = handoff_guard;
            };
            drop(unpolled);
        }
        assert_eq!(DETACHED_CLEANUPS.load(Ordering::SeqCst), base);
        assert!(!lock_sweep_state().handoff_pending);
    }

    #[tokio::test]
    async fn runner_guard_drop_never_exposes_zero_detached_gap_before_handoff() {
        let _sweep_guard = sweep_test_lock().await;
        // Hold SPAWN_SWEEP_LOCK and repeatedly abort a sole runner while a concurrent
        // thread inspects SWEEP_STATE + DETACHED_CLEANUPS in a tight loop. Because
        // DetachedHandoffGuard::new_under_lock increments DETACHED_CLEANUPS BEFORE
        // releasing SWEEP_STATE, the observer must NEVER see (!active && detached==0 &&
        // completed_gen < requested_gen).
        use std::sync::atomic::AtomicBool;

        let stop = Arc::new(AtomicBool::new(false));
        let saw_gap = Arc::new(AtomicBool::new(false));
        let stop_obs = Arc::clone(&stop);
        let gap_obs = Arc::clone(&saw_gap);

        let observer = std::thread::spawn(move || {
            while !stop_obs.load(Ordering::Relaxed) {
                let state = lock_sweep_state();
                let detached = DETACHED_CLEANUPS.load(Ordering::SeqCst);
                if !state.active && detached == 0 && state.completed_gen < state.requested_gen {
                    gap_obs.store(true, Ordering::SeqCst);
                    break;
                }
            }
        });

        for _ in 0..25 {
            let held = Arc::clone(spawn_sweep_lock()).lock_owned().await;
            let sole = tokio::spawn(sweep_orphans_serialized());
            tokio::time::sleep(Duration::from_millis(5)).await;
            sole.abort();
            let _ = sole.await;
            drop(held);
            tokio::time::timeout(Duration::from_secs(3), wait_for_cleanup_idle())
                .await
                .unwrap();
        }

        stop.store(true, Ordering::SeqCst);
        observer.join().unwrap();
        assert!(
            !saw_gap.load(Ordering::SeqCst),
            "observed gap where !active && DETACHED_CLEANUPS==0 && completed_gen < requested_gen"
        );
    }
}
