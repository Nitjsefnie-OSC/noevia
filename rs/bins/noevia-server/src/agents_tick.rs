//! Wave 4 Mechanic 1: Zero-LLM Tick Pure-Function Container Executor & Dispatch Bridge.
//!
//! Structural Diary isolation with **ZERO container mounts**:
//! 1. The Rust server (`read_workspace_files_sealed`) reads ONLY the 4 fixed workspace markdown
//!    files (`Wiki/decisions.md`, `Wiki/open-threads.md`, `Journal/passions.md`, `Shared/plans.md`)
//!    from a server-configured `PathBuf` (never env), walking ancestors with `lstat` (refusing
//!    symlinks), opening strictly via Unix `O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC` + `openat` +
//!    `fstat(S_IFREG)`, and checking every path and body through all 5 canonical server Diary
//!    guards BEFORE invoking the container.
//! 2. `execute_sealed_tick_container` spawns a zero-mount container:
//!    `docker run --rm -i --network none --read-only --cap-drop ALL --security-opt no-new-privileges
//!    --user 1000:1000 --pids-limit 64 --memory 128m <IMAGE@sha256:...> python3 -I -c <TICK_STEP_PY>
//!    --stdin-json`, enforcing a hard timeout and a streaming 32 KiB STDOUT cap (killing the
//!    container immediately on overflow or timeout).
//! 3. `ingest_runner_bundle_bytes` is the single authority validating the bounded STDOUT JSON
//!    AFTER decode (`TickRunnerOutput::from_json_bytes` + all 5 canonical server Diary guards
//!    across `state`, `now`, `SkipKeepGoing`, and `Propose`), verifying `constants_digest`, and
//!    dispatching proposals through the `#4245`/`#4268` Agents action layer (`create_tick_task`).

use crate::agents_runner::{Service, TaskSpec};
use crate::agents_tools;
use crate::brain_harness::BrainHarnessState;
use crate::brain_path_deny;
use crate::web_search_routes;
use autorouter::handover::SessionPrivacy;
use autorouter::tick::{
    compiled_constants_map, contains_control_chars, contains_diary_marker,
    contains_non_ws_control_chars, TickActionFamily, TickDecision, TickEngine, TickError,
    TickProposal, TickRunnerOutput, TickSignals, MAX_TICK_STATE_BYTES, TICK_SCHEMA_VERSION,
};
use js_json::JValue;
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::Read as _;
use std::path::{Component, Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

/// Trigger recorded on runs spawned by the zero-LLM background tick.
/// Non-manual trigger guarantees `#4085`: never loads or swaps a GPU model automatically.
pub const RHYTHM_TICK_TRIGGER: &str = "rhythm_tick";

/// Embedded pure-function Python runner executed inside the zero-mount container via `python3 -I -c`.
pub const TICK_STEP_PY_EMBEDDED: &str = include_str!("../../../../tools/rhythm-tick/tick_step.py");

/// Fixed workspace markdown files read by the Rust server (no arbitrary paths, no mounts).
const WORKSPACE_FILES: [(&str, &str, &str); 4] = [
    ("Wiki", "decisions.md", "Wiki/decisions.md"),
    ("Wiki", "open-threads.md", "Wiki/open-threads.md"),
    ("Journal", "passions.md", "Journal/passions.md"),
    ("Shared", "plans.md", "Shared/plans.md"),
];

const MAX_WORKSPACE_FILE_BYTES: u64 = 256 * 1024;
const MAX_RUNNER_STDIN_BYTES: usize = 256 * 1024;
const MAX_RUNNER_TIMEOUT_SECS: u64 = 180;
const DEFAULT_RUNNER_TIMEOUT_SECS: u64 = 30;

/// Server-configured runner parameters (never sourced from untrusted CLI or process env overrides).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TickRunnerConfig {
    /// Fixed server-configured non-Diary workspace directory.
    pub workspace_root: PathBuf,
    /// Pinned digest container image (`^[a-z0-9./-]+@sha256:[0-9a-f]{64}$`).
    pub container_image: String,
    /// Hard wall-clock timeout for the zero-mount container (default 30s, capped at 180s).
    pub timeout: Duration,
    /// Maximum STDOUT bytes accepted before killing the container (capped at 32 KiB).
    pub max_stdout_bytes: usize,
}

impl TickRunnerConfig {
    #[must_use]
    pub fn new(workspace_root: PathBuf, container_image: String) -> Self {
        Self {
            workspace_root,
            container_image,
            timeout: Duration::from_secs(DEFAULT_RUNNER_TIMEOUT_SECS),
            max_stdout_bytes: MAX_TICK_STATE_BYTES,
        }
    }
}

/// Typed refusal reasons for tick execution and dispatch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TickDispatchError {
    DiaryForbidden,
    TemporaryNotPersisted,
    NotAllowed,
    TaskToolsDisabled,
    UserPaused,
    InvalidProposal(&'static str),
    NonUtf8Input,
    ControlCharsForbidden,
    ConstantsMismatch,
    Refused(server_agents::Refusal),
    StoreError(String),
}

fn text_touches_diary_canonical(raw: &str) -> bool {
    contains_diary_marker(raw)
        || web_search_routes::is_diary_blocked_text(raw)
        || crate::agents_routes::touches_diary(Some(raw), Some(raw))
        || agents_tools::is_diary_tool(raw)
        || brain_path_deny::brain_path_refusal(Some(false), None, &JValue::Str(raw.to_owned()))
            .is_some()
}

/// Validate container image reference strictly as `^[a-z0-9./-]+@sha256:[0-9a-f]{64}$`
/// (rejects unpinned tags, uppercase, whitespace, colons before `@`, and leading `-` flag injection).
pub fn validate_pinned_container_image(image: &str) -> Result<(), TickDispatchError> {
    if image.is_empty() || contains_control_chars(image) {
        return Err(TickDispatchError::InvalidProposal(
            "invalid_container_image",
        ));
    }
    let Some((repo, hex)) = image.split_once("@sha256:") else {
        return Err(TickDispatchError::InvalidProposal(
            "invalid_container_image",
        ));
    };
    if repo.is_empty()
        || repo.len() > 200
        || repo.starts_with('-')
        || repo.starts_with('/')
        || repo.ends_with('/')
        || repo.contains("..")
        || !repo
            .bytes()
            .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'.' | b'/' | b'-'))
    {
        return Err(TickDispatchError::InvalidProposal(
            "invalid_container_image",
        ));
    }
    if hex.len() != 64 || !hex.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
        return Err(TickDispatchError::InvalidProposal(
            "invalid_container_image",
        ));
    }
    Ok(())
}

fn path_is_forbidden_system_or_diary_root(path: &Path) -> bool {
    let s = path.to_string_lossy();
    let trimmed = s.trim_end_matches('/');
    if trimmed.is_empty() {
        return true;
    }
    if "/var/lib/noevia-diary".starts_with(&format!("{trimmed}/"))
        || trimmed == "/var/lib/noevia-diary"
    {
        return true;
    }
    for exact in [
        "/var", "/var/lib", "/home", "/etc", "/srv", "/opt", "/usr", "/root", "/tmp", "/proc",
        "/sys", "/dev",
    ] {
        if trimmed == exact {
            return true;
        }
    }
    for prefix in [
        "/etc/",
        "/private/etc/",
        "/proc/",
        "/sys/",
        "/dev/",
        "/root/",
        "/var/log/",
        "/private/var/log/",
    ] {
        if trimmed.starts_with(prefix) {
            return true;
        }
    }
    false
}

/// Read ONLY the 4 fixed workspace markdown files from a server-configured `workspace_root`
/// using `lstat` ancestor checks, Unix `O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC` + `openat`,
/// `fstat(S_IFREG)`, strict UTF-8 / control-char rejection, and all 5 canonical server Diary guards.
#[cfg(unix)]
pub fn read_workspace_files_sealed(
    workspace_root: &Path,
) -> Result<BTreeMap<String, String>, TickDispatchError> {
    use nix::errno::Errno;
    use nix::fcntl::{open, openat, OFlag};
    use nix::sys::stat::{fstat, Mode, SFlag};

    if !workspace_root.is_absolute() {
        return Err(TickDispatchError::DiaryForbidden);
    }
    let raw_str = workspace_root.to_string_lossy();
    if contains_control_chars(&raw_str) || text_touches_diary_canonical(&raw_str) {
        return Err(TickDispatchError::DiaryForbidden);
    }
    if path_is_forbidden_system_or_diary_root(workspace_root) {
        return Err(TickDispatchError::DiaryForbidden);
    }

    // Walk every ancestor component via symlink_metadata (lstat), refusing `..` and any symlink.
    let mut cur = PathBuf::new();
    for comp in workspace_root.components() {
        match comp {
            Component::RootDir => cur.push("/"),
            Component::CurDir => {}
            Component::ParentDir | Component::Prefix(_) => {
                return Err(TickDispatchError::DiaryForbidden);
            }
            Component::Normal(part) => {
                cur.push(part);
                let meta =
                    fs::symlink_metadata(&cur).map_err(|_| TickDispatchError::DiaryForbidden)?;
                if meta.file_type().is_symlink() {
                    return Err(TickDispatchError::DiaryForbidden);
                }
            }
        }
    }

    let canonical =
        fs::canonicalize(workspace_root).map_err(|_| TickDispatchError::DiaryForbidden)?;
    let canon_str = canonical.to_string_lossy();
    if contains_control_chars(&canon_str)
        || text_touches_diary_canonical(&canon_str)
        || path_is_forbidden_system_or_diary_root(&canonical)
    {
        return Err(TickDispatchError::DiaryForbidden);
    }

    let root_fd = open(
        &canonical,
        OFlag::O_RDONLY | OFlag::O_DIRECTORY | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC,
        Mode::empty(),
    )
    .map_err(|_| TickDispatchError::DiaryForbidden)?;
    let root_st = fstat(&root_fd).map_err(|_| TickDispatchError::DiaryForbidden)?;
    if (SFlag::from_bits_truncate(root_st.st_mode) & SFlag::S_IFMT) != SFlag::S_IFDIR {
        return Err(TickDispatchError::DiaryForbidden);
    }

    let mut out = BTreeMap::new();
    for (subdir, filename, rel_key) in WORKSPACE_FILES {
        let sub_fd = match openat(
            &root_fd,
            subdir,
            OFlag::O_RDONLY | OFlag::O_DIRECTORY | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC,
            Mode::empty(),
        ) {
            Ok(fd) => fd,
            Err(Errno::ENOENT) => {
                out.insert(rel_key.to_owned(), String::new());
                continue;
            }
            Err(_) => return Err(TickDispatchError::DiaryForbidden),
        };
        let file_fd = match openat(
            &sub_fd,
            filename,
            OFlag::O_RDONLY | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC,
            Mode::empty(),
        ) {
            Ok(fd) => fd,
            Err(Errno::ENOENT) => {
                out.insert(rel_key.to_owned(), String::new());
                continue;
            }
            Err(_) => return Err(TickDispatchError::DiaryForbidden),
        };
        let fst = fstat(&file_fd).map_err(|_| TickDispatchError::DiaryForbidden)?;
        if (SFlag::from_bits_truncate(fst.st_mode) & SFlag::S_IFMT) != SFlag::S_IFREG {
            return Err(TickDispatchError::DiaryForbidden);
        }
        let size = u64::try_from(fst.st_size).map_err(|_| TickDispatchError::DiaryForbidden)?;
        if size > MAX_WORKSPACE_FILE_BYTES {
            return Err(TickDispatchError::InvalidProposal(
                "workspace_file_too_large",
            ));
        }
        let mut bytes = Vec::new();
        let mut limited = File::from(file_fd).take(MAX_WORKSPACE_FILE_BYTES + 1);
        limited
            .read_to_end(&mut bytes)
            .map_err(|_| TickDispatchError::DiaryForbidden)?;
        if u64::try_from(bytes.len()).unwrap_or(u64::MAX) > MAX_WORKSPACE_FILE_BYTES {
            return Err(TickDispatchError::InvalidProposal(
                "workspace_file_too_large",
            ));
        }
        let text = String::from_utf8(bytes).map_err(|_| TickDispatchError::NonUtf8Input)?;
        if contains_non_ws_control_chars(&text) {
            return Err(TickDispatchError::ControlCharsForbidden);
        }
        let text_for_diary = text.replace(['\n', '\r', '\t'], " ");
        if text_touches_diary_canonical(&text_for_diary) {
            return Err(TickDispatchError::DiaryForbidden);
        }
        out.insert(rel_key.to_owned(), text);
    }

    Ok(out)
}

/// Execute the pure-function Python tick runner inside a **zero-mount** sealed container:
/// `docker run --rm -i --network none --read-only --cap-drop ALL --security-opt no-new-privileges
/// --user 1000:1000 --pids-limit 64 --memory 128m <IMAGE@sha256:...> python3 -I -c <SCRIPT> --stdin-json`.
///
/// Enforces a hard timeout and a streaming STDOUT byte cap (`<= 32 KiB`), killing the container
/// immediately on overflow or timeout without buffering unbounded output.
pub async fn execute_sealed_tick_container(
    cfg: &TickRunnerConfig,
    stdin_json: &[u8],
) -> Result<Vec<u8>, TickDispatchError> {
    execute_container_with_script(cfg, TICK_STEP_PY_EMBEDDED, &["--stdin-json"], stdin_json).await
}

static CONTAINER_SEQ: AtomicU64 = AtomicU64::new(1);

async fn force_remove_container(name: &str) {
    let mut rm = tokio::process::Command::new("docker");
    rm.args(["rm", "-f", name])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    let _ = tokio::time::timeout(Duration::from_secs(5), rm.status()).await;
}

async fn execute_container_with_script(
    cfg: &TickRunnerConfig,
    python_code: &str,
    extra_py_args: &[&str],
    stdin_json: &[u8],
) -> Result<Vec<u8>, TickDispatchError> {
    validate_pinned_container_image(&cfg.container_image)?;
    if stdin_json.len() > MAX_RUNNER_STDIN_BYTES {
        return Err(TickDispatchError::InvalidProposal("stdin_too_large"));
    }
    let cap = cfg.max_stdout_bytes.min(MAX_TICK_STATE_BYTES);
    let timeout = cfg
        .timeout
        .min(Duration::from_secs(MAX_RUNNER_TIMEOUT_SECS));
    let seq = CONTAINER_SEQ.fetch_add(1, Ordering::Relaxed);
    let container_name = format!("noevia-tick-{}-{seq}", std::process::id());

    let mut cmd = tokio::process::Command::new("docker");
    cmd.args([
        "run",
        "--rm",
        "--pull=never",
        "--name",
        &container_name,
        "-i",
        "--network",
        "none",
        "--read-only",
        "--cap-drop",
        "ALL",
        "--security-opt",
        "no-new-privileges",
        "--user",
        "1000:1000",
        "--pids-limit",
        "64",
        "--memory",
        "128m",
        &cfg.container_image,
        "python3",
        "-I",
        "-c",
        python_code,
    ]);
    cmd.args(extra_py_args);
    cmd.stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);

    let mut child = cmd
        .spawn()
        .map_err(|e| TickDispatchError::StoreError(format!("docker spawn failed: {e}")))?;

    let mut stdin_pipe = child
        .stdin
        .take()
        .ok_or(TickDispatchError::InvalidProposal("missing_stdin"))?;
    let mut stdout_pipe = child
        .stdout
        .take()
        .ok_or(TickDispatchError::InvalidProposal("missing_stdout"))?;

    let write_and_read = async {
        stdin_pipe
            .write_all(stdin_json)
            .await
            .map_err(|_| TickDispatchError::InvalidProposal("stdin_write_failed"))?;
        drop(stdin_pipe);

        let mut out = Vec::with_capacity(4096);
        let mut chunk = [0_u8; 4096];
        loop {
            let n = stdout_pipe
                .read(&mut chunk)
                .await
                .map_err(|_| TickDispatchError::InvalidProposal("stdout_read_failed"))?;
            if n == 0 {
                break;
            }
            if out.len().saturating_add(n) > cap {
                let _ = child.kill().await;
                force_remove_container(&container_name).await;
                return Err(TickDispatchError::InvalidProposal("stdout_overflow"));
            }
            if let Some(slice) = chunk.get(..n) {
                out.extend_from_slice(slice);
            }
        }
        let status = child
            .wait()
            .await
            .map_err(|_| TickDispatchError::InvalidProposal("runner_wait_failed"))?;
        if !status.success() {
            return Err(TickDispatchError::InvalidProposal("runner_nonzero_exit"));
        }
        Ok(out)
    };

    match tokio::time::timeout(timeout, write_and_read).await {
        Ok(res) => res,
        Err(_) => {
            let _ = child.kill().await;
            force_remove_container(&container_name).await;
            Err(TickDispatchError::InvalidProposal("runner_timeout"))
        }
    }
}

/// Apply all 5 canonical server Diary guards across EVERY decoded string field in a
/// `TickRunnerOutput` (`state`, `now`, `SkipKeepGoing`, and `Propose`).
fn verify_bundle_canonical_diary(bundle: &TickRunnerOutput) -> Result<(), TickDispatchError> {
    let check = |s: &str| -> Result<(), TickDispatchError> {
        if contains_control_chars(s) {
            return Err(TickDispatchError::ControlCharsForbidden);
        }
        if text_touches_diary_canonical(s) {
            return Err(TickDispatchError::DiaryForbidden);
        }
        Ok(())
    };

    check(&bundle.constants_digest)?;
    check(&bundle.state.feeling.words)?;
    if let Some(ref s) = bundle.state.last_world_state_hash {
        check(s)?;
    }
    if let Some(ref s) = bundle.state.last_failure_signature {
        check(s)?;
    }
    if let Some(ref s) = bundle.state.last_habituation_note {
        check(s)?;
    }
    for k in bundle.state.emitted_failure_sigs_day.keys() {
        check(k)?;
    }
    for e in &bundle.state.action_history {
        if let Some(raw) = e.family.raw_box_id() {
            check(raw)?;
        }
        check(&e.family.canonical_key())?;
    }
    for k in bundle.state.family_failure_backoff.keys() {
        check(k)?;
    }
    if let Some(ref p) = bundle.state.pending_proposal {
        if let Some(raw) = p.family.raw_box_id() {
            check(raw)?;
        }
        check(&p.family.canonical_key())?;
    }
    for eff in &bundle.state.delayed_effects {
        check(&eff.id)?;
        check(&eff.felt)?;
        if let Some(raw) = eff.family.raw_box_id() {
            check(raw)?;
        }
        check(&eff.family.canonical_key())?;
    }

    check(&bundle.now.feeling.words)?;
    for fam in bundle
        .now
        .habituated_families
        .iter()
        .chain(bundle.now.backed_off_families.iter())
    {
        check(fam)?;
    }

    match &bundle.decision {
        TickDecision::SkipKeepGoing {
            world_state_hash, ..
        } => {
            check(world_state_hash)?;
        }
        TickDecision::Propose { proposal, .. } => {
            if let Some(raw) = proposal.family.raw_box_id() {
                check(raw)?;
            }
            check(&proposal.family.canonical_key())?;
            check(&proposal.title)?;
            check(&proposal.prompt)?;
            check(&proposal.world_state_hash)?;
            check(&proposal.feeling_words)?;
        }
    }
    Ok(())
}

/// Validate and dispatch a `TickProposal` through the `#4245`/`#4268` Agents action layer.
///
/// Atomically checks `admin.allows(user)`, `admin.task_tools_enabled`, and `!settings.paused`
/// inside `server_agents::Store::create_run_checked`'s SQLite `IMMEDIATE` transaction.
pub fn dispatch_tick_proposal(
    svc: &Arc<Service>,
    user: &str,
    privacy: SessionPrivacy,
    proposal: &TickProposal,
    now_ms: i64,
) -> Result<String, TickDispatchError> {
    match privacy {
        SessionPrivacy::StandardLocal => {}
        SessionPrivacy::DiaryPrivate => {
            audit_denied(svc, user, now_ms, "diary_private");
            return Err(TickDispatchError::DiaryForbidden);
        }
        SessionPrivacy::TemporaryNoRecord => {
            audit_denied(svc, user, now_ms, "temporary_no_record");
            return Err(TickDispatchError::TemporaryNotPersisted);
        }
    }

    let title = proposal.title.trim();
    let prompt = proposal.prompt.trim();
    if title.is_empty() || title.chars().count() > 80 {
        return Err(TickDispatchError::InvalidProposal("bad_title"));
    }
    if prompt.is_empty() || prompt.chars().count() > 8192 {
        return Err(TickDispatchError::InvalidProposal("bad_prompt"));
    }

    match proposal.validate_no_diary() {
        Ok(()) => {}
        Err(TickError::ControlCharsForbidden) => {
            audit_denied(svc, user, now_ms, "control_chars");
            return Err(TickDispatchError::ControlCharsForbidden);
        }
        Err(TickError::DiaryMarkerDetected | TickError::DiaryForbidden) => {
            audit_denied(svc, user, now_ms, "diary_marker");
            return Err(TickDispatchError::DiaryForbidden);
        }
        Err(_) => {
            audit_denied(svc, user, now_ms, "invalid_proposal");
            return Err(TickDispatchError::InvalidProposal("invalid_proposal"));
        }
    }
    if let Some(raw_box) = proposal.family.raw_box_id() {
        if text_touches_diary_canonical(raw_box) {
            audit_denied(svc, user, now_ms, "diary_marker");
            return Err(TickDispatchError::DiaryForbidden);
        }
    }
    let family_key = proposal.family.canonical_key();
    if text_touches_diary_canonical(title)
        || text_touches_diary_canonical(prompt)
        || text_touches_diary_canonical(&family_key)
    {
        audit_denied(svc, user, now_ms, "diary_marker");
        return Err(TickDispatchError::DiaryForbidden);
    }

    let spec = TaskSpec {
        prompt: prompt.to_owned(),
        harness: "auto".to_owned(),
        effort: "low".to_owned(),
        approval: "ask".to_owned(),
        client_sent_at: None,
        time_zone: None,
        channel: None,
        channel_context: None,
        reply_scope: None,
    };

    match svc.create_tick_task(user, title, spec, proposal.family.clone()) {
        Ok(Ok(run_id)) => {
            let _ = svc.store.audit(
                user,
                now_ms,
                &server_agents::Audit {
                    run_id: Some(&run_id),
                    actor: RHYTHM_TICK_TRIGGER,
                    action: "tick.dispatch",
                    target: Some(&family_key),
                    outcome: "accepted",
                    detail_code: Some("ask"),
                },
            );
            Ok(run_id)
        }
        Ok(Err(server_agents::Refusal::NotAllowed)) => {
            audit_denied(svc, user, now_ms, "not_allowed");
            Err(TickDispatchError::NotAllowed)
        }
        Ok(Err(server_agents::Refusal::TaskToolsDisabled)) => {
            audit_denied(svc, user, now_ms, "task_tools_disabled");
            Err(TickDispatchError::TaskToolsDisabled)
        }
        Ok(Err(server_agents::Refusal::Paused)) => {
            audit_denied(svc, user, now_ms, "user_paused");
            Err(TickDispatchError::UserPaused)
        }
        Ok(Err(refusal)) => {
            audit_denied(svc, user, now_ms, refusal.code());
            Err(TickDispatchError::Refused(refusal))
        }
        Err(err) => Err(TickDispatchError::StoreError(format!(
            "create_task_triggered_checked failed: {err:?}"
        ))),
    }
}

/// Single-authority fail-closed server ingress for raw runner-emitted `tick_proposal.json` bytes.
pub fn dispatch_tick_proposal_bytes(
    svc: &Arc<Service>,
    user: &str,
    privacy: SessionPrivacy,
    raw_proposal_bytes: &[u8],
    now_ms: i64,
) -> Result<String, TickDispatchError> {
    let proposal = match TickProposal::from_json_bytes(raw_proposal_bytes) {
        Ok(p) => p,
        Err(TickError::NonUtf8Input) => {
            audit_denied(svc, user, now_ms, "non_utf8");
            return Err(TickDispatchError::NonUtf8Input);
        }
        Err(TickError::ControlCharsForbidden) => {
            audit_denied(svc, user, now_ms, "control_chars");
            return Err(TickDispatchError::ControlCharsForbidden);
        }
        Err(TickError::DiaryMarkerDetected | TickError::DiaryForbidden) => {
            audit_denied(svc, user, now_ms, "diary_marker");
            return Err(TickDispatchError::DiaryForbidden);
        }
        Err(TickError::StateTooLarge) => {
            audit_denied(svc, user, now_ms, "proposal_too_large");
            return Err(TickDispatchError::InvalidProposal("proposal_too_large"));
        }
        Err(_) => {
            audit_denied(svc, user, now_ms, "invalid_proposal_json");
            return Err(TickDispatchError::InvalidProposal("invalid_proposal_json"));
        }
    };
    dispatch_tick_proposal(svc, user, privacy, &proposal, now_ms)
}

/// Single-authority fail-closed ingestion of the zero-mount container's bounded STDOUT JSON bundle
/// (`<= 32 KiB`). Runs post-decode validation (`TickRunnerOutput::from_json_bytes`, verifying
/// `constants_digest`, `now`, `state`, `SkipKeepGoing`, and `Propose`), applies all 5 canonical
/// server Diary guards to EVERY decoded string in EVERY decision kind, and dispatches `Propose`
/// through `dispatch_tick_proposal`.
pub fn ingest_runner_bundle_bytes(
    svc: &Arc<Service>,
    user: &str,
    privacy: SessionPrivacy,
    raw_stdout_bytes: &[u8],
    now_ms: i64,
) -> Result<(TickRunnerOutput, Option<String>), TickDispatchError> {
    match privacy {
        SessionPrivacy::StandardLocal => {}
        SessionPrivacy::DiaryPrivate => {
            audit_denied(svc, user, now_ms, "diary_private");
            return Err(TickDispatchError::DiaryForbidden);
        }
        SessionPrivacy::TemporaryNoRecord => {
            audit_denied(svc, user, now_ms, "temporary_no_record");
            return Err(TickDispatchError::TemporaryNotPersisted);
        }
    }
    let bundle = match TickRunnerOutput::from_json_bytes(raw_stdout_bytes) {
        Ok(b) => b,
        Err(TickError::NonUtf8Input) => {
            audit_denied(svc, user, now_ms, "non_utf8");
            return Err(TickDispatchError::NonUtf8Input);
        }
        Err(TickError::ControlCharsForbidden) => {
            audit_denied(svc, user, now_ms, "control_chars");
            return Err(TickDispatchError::ControlCharsForbidden);
        }
        Err(TickError::DiaryMarkerDetected | TickError::DiaryForbidden) => {
            audit_denied(svc, user, now_ms, "diary_marker");
            return Err(TickDispatchError::DiaryForbidden);
        }
        Err(TickError::ConstantsMismatch) => {
            audit_denied(svc, user, now_ms, "constants_mismatch");
            return Err(TickDispatchError::ConstantsMismatch);
        }
        Err(TickError::StateTooLarge) => {
            audit_denied(svc, user, now_ms, "bundle_too_large");
            return Err(TickDispatchError::InvalidProposal("bundle_too_large"));
        }
        Err(_) => {
            audit_denied(svc, user, now_ms, "invalid_bundle_json");
            return Err(TickDispatchError::InvalidProposal("invalid_bundle_json"));
        }
    };
    if let Err(err) = verify_bundle_canonical_diary(&bundle) {
        audit_denied(svc, user, now_ms, "diary_marker");
        return Err(err);
    }
    let dispatched = match &bundle.decision {
        TickDecision::Propose { proposal, .. } => Some(dispatch_tick_proposal(
            svc, user, privacy, proposal, now_ms,
        )?),
        TickDecision::SkipKeepGoing { .. } => None,
    };
    Ok((bundle, dispatched))
}

/// End-to-end production tick execution:
/// 1. Reads the 4 workspace markdown files via `read_workspace_files_sealed` (`O_NOFOLLOW` + canonical Diary guards).
/// 2. Reads current `TickState` and startup-verified `constants_digest` from `BrainHarnessState`.
/// 3. Runs the zero-mount sealed container (`STDIN JSON -> STDOUT JSON <= 32 KiB`, hard timeout).
/// 4. Validates & dispatches through `ingest_runner_bundle_bytes` and updates `BrainHarnessState`.
#[cfg(unix)]
pub async fn run_sealed_tick_and_ingest(
    svc: &Arc<Service>,
    harness: &BrainHarnessState,
    cfg: &TickRunnerConfig,
    user: &str,
    privacy: SessionPrivacy,
    signals: &TickSignals,
    now_ms: i64,
) -> Result<(TickRunnerOutput, Option<String>), TickDispatchError> {
    match privacy {
        SessionPrivacy::StandardLocal => {}
        SessionPrivacy::DiaryPrivate => {
            audit_denied(svc, user, now_ms, "diary_private");
            return Err(TickDispatchError::DiaryForbidden);
        }
        SessionPrivacy::TemporaryNoRecord => {
            audit_denied(svc, user, now_ms, "temporary_no_record");
            return Err(TickDispatchError::TemporaryNotPersisted);
        }
    }
    let constants_digest = harness
        .tick_constants_digest()
        .map_err(|_| TickDispatchError::ConstantsMismatch)?;
    let workspace_files = read_workspace_files_sealed(&cfg.workspace_root)?;
    let state = harness
        .snapshot_tick_state()
        .ok_or_else(|| TickDispatchError::StoreError("tick_state_unavailable".to_owned()))?;

    let req_body = serde_json::json!({
        "v": TICK_SCHEMA_VERSION,
        "constants_digest": constants_digest,
        "constants": compiled_constants_map(),
        "workspace_files": workspace_files,
        "state": state,
        "signals": signals,
        "record_outcome": serde_json::Value::Null,
    });
    let stdin_bytes = serde_json::to_vec(&req_body)
        .map_err(|_| TickDispatchError::InvalidProposal("stdin_serialize_failed"))?;
    let stdout_bytes = execute_sealed_tick_container(cfg, &stdin_bytes).await?;
    let (bundle, run_id) = ingest_runner_bundle_bytes(svc, user, privacy, &stdout_bytes, now_ms)?;
    harness
        .apply_verified_tick_state(bundle.state.clone())
        .map_err(|_| TickDispatchError::InvalidProposal("state_apply_failed"))?;
    Ok((bundle, run_id))
}

/// Feed a completed run or approval decision back into `TickEngine`.
pub fn record_tick_dispatch_outcome(
    engine: &mut TickEngine,
    privacy: SessionPrivacy,
    family: TickActionFamily,
    ok: bool,
    rejected_approval: bool,
    now_utc_ms: u64,
) -> Result<(), TickError> {
    engine.record_outcome(privacy, family, ok, rejected_approval, now_utc_ms)
}

fn audit_denied(svc: &Arc<Service>, user: &str, now_ms: i64, reason: &str) {
    let _ = svc.store.audit(
        user,
        now_ms,
        &server_agents::Audit {
            run_id: None,
            actor: RHYTHM_TICK_TRIGGER,
            action: "tick.denied",
            target: None,
            outcome: "denied",
            detail_code: Some(reason),
        },
    );
}

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]
pub(crate) mod tests {
    use super::*;

    #[test]
    fn validate_pinned_container_image_rejects_flag_injection_and_unpinned_tags() {
        let valid =
            "python@sha256:f45f653bdb4fe612ace86462b88f185fbcd54d2a000bff80be87fc09e1605732";
        assert_eq!(validate_pinned_container_image(valid), Ok(()));
        assert_eq!(
            validate_pinned_container_image(
                "ghcr.io/org/tick-runner@sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"
            ),
            Ok(())
        );
        for bad in [
            "python:3-alpine",
            "--mount=type=bind,src=/var/lib/noevia-diary,dst=/pwn",
            "-v@sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
            "PYTHON@sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
            "python@sha256:deadbeef",
            "python@sha256:ZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZ",
            "",
        ] {
            assert_eq!(
                validate_pinned_container_image(bad),
                Err(TickDispatchError::InvalidProposal(
                    "invalid_container_image"
                )),
                "must reject {bad:?}"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn read_workspace_files_sealed_refuses_symlinks_system_dirs_and_diary_prose() {
        use std::os::unix::fs::symlink;

        // System/Diary roots refused immediately.
        for bad_root in [
            Path::new("/"),
            Path::new("/var/lib"),
            Path::new("/etc/pam.d"),
        ] {
            assert_eq!(
                read_workspace_files_sealed(bad_root),
                Err(TickDispatchError::DiaryForbidden)
            );
        }

        let td = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(td.path()).unwrap();
        let ws = root.join("workspace");
        fs::create_dir_all(ws.join("Wiki")).unwrap();
        fs::create_dir_all(ws.join("Journal")).unwrap();
        fs::create_dir_all(ws.join("Shared")).unwrap();
        fs::write(ws.join("Wiki/decisions.md"), "- [ ] Open: test item\n").unwrap();
        fs::write(ws.join("Journal/passions.md"), "- Local search\n").unwrap();
        fs::write(ws.join("Shared/plans.md"), "- [ ] Step 1\n").unwrap();

        let ok = read_workspace_files_sealed(&ws).expect("clean workspace allowed");
        assert!(ok["Wiki/decisions.md"].contains("Open: test item"));
        assert_eq!(ok["Wiki/open-threads.md"], "");

        // Symlinked workspace root refused.
        let ws_link = root.join("ws_link");
        symlink(&ws, &ws_link).unwrap();
        assert_eq!(
            read_workspace_files_sealed(&ws_link),
            Err(TickDispatchError::DiaryForbidden)
        );

        // Symlinked file inside workspace refused via O_NOFOLLOW.
        let target = root.join("outside.md");
        fs::write(&target, "benign\n").unwrap();
        symlink(&target, ws.join("Wiki/open-threads.md")).unwrap();
        assert_eq!(
            read_workspace_files_sealed(&ws),
            Err(TickDispatchError::DiaryForbidden)
        );
        fs::remove_file(ws.join("Wiki/open-threads.md")).unwrap();

        // Diary prose inside workspace file refused via canonical server guards.
        fs::write(
            ws.join("Wiki/open-threads.md"),
            "inspect /%6\u{200b}4iary/2026.md\n",
        )
        .unwrap();
        assert_eq!(
            read_workspace_files_sealed(&ws),
            Err(TickDispatchError::DiaryForbidden)
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn execute_sealed_tick_container_kills_on_stdout_overflow_with_live_docker() {
        let Some(img) = detect_local_python_digest() else {
            return;
        };
        let cfg = TickRunnerConfig {
            workspace_root: PathBuf::from("/tmp/unused"),
            container_image: img,
            timeout: Duration::from_secs(180),
            max_stdout_bytes: MAX_TICK_STATE_BYTES,
        };
        // Flood > 32 KiB (64 KiB) to stdout -> MUST kill container and return stdout_overflow!
        let res = execute_container_with_script(
            &cfg,
            "import sys; sys.stdout.write('A' * 65536); sys.stdout.flush()",
            &[],
            b"{}",
        )
        .await;
        assert_eq!(
            res,
            Err(TickDispatchError::InvalidProposal("stdout_overflow")),
            "container flooding >32 KiB must be killed on overflow: {res:?}"
        );
    }

    pub(crate) fn detect_local_python_digest() -> Option<String> {
        let out = std::process::Command::new("docker")
            .args([
                "image",
                "inspect",
                "python:3-alpine",
                "--format",
                "{{index .RepoDigests 0}}",
            ])
            .output()
            .ok()?;
        if !out.status.success() {
            return None;
        }
        let s = String::from_utf8(out.stdout).ok()?.trim().to_owned();
        validate_pinned_container_image(&s).ok()?;
        Some(s)
    }
}
