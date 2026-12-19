//! Wave 4 Mechanic 1: Zero-LLM Tick Pure-Function Container Executor & Dispatch Bridge.
//!
//! Structural Diary isolation with **ZERO container mounts**:
//! 1. The Rust server (`read_workspace_files_sealed`) reads ONLY the 4 fixed workspace markdown
//!    files (`Wiki/decisions.md`, `Wiki/open-threads.md`, `Journal/passions.md`, `Shared/plans.md`)
//!    from a server-configured `PathBuf` (never untrusted env), traversing EVERY component from `/`
//!    strictly via Unix `openat(..., O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC)` (no path-based
//!    `canonicalize` or `symlink_metadata` TOCTOU), opening file slots with `O_NONBLOCK` inside
//!    `spawn_blocking` + timeout (immune to FIFO hangs), rejecting non-UTF-8 paths, hardlinks
//!    (`st_nlink > 1`), non-regular files, and running all 5 canonical server Diary guards BEFORE
//!    invoking the container.
//! 2. `execute_sealed_tick_container` spawns a zero-mount container with a cryptographic random
//!    container name (`noevia-tick-<32hex>`) and instance-scoped labels (`--label noevia.tick=1`,
//!    `--label noevia.tick.instance=<scope>`):
//!    `docker run --rm --pull=never --name <name> --label noevia.tick=1
//!    --label noevia.tick.instance=<scope> -i --network none --read-only --cap-drop ALL
//!    --security-opt no-new-privileges --user 1000:1000 --pids-limit 64 --memory 128m
//!    <IMAGE@sha256:...> python3 -I -c <TICK_STEP_PY> --stdin-json`.
//!    STDIN is written concurrently via an abort-on-drop writer while streaming STDOUT (`<= 32 KiB`),
//!    and a post-spawn `ContainerCleanupGuard` (reaping its `docker rm -f` child with a bounded
//!    timeout and cancellation-safe `cleanup_now`) removes the container on EVERY error, timeout,
//!    overflow, panic, or cancellation path.
//! 3. `validate_runner_bundle_bytes` runs all 5 canonical server Diary guards **before**
//!    `TickState::normalize()`, verifies `constants_digest`, and `run_sealed_tick_and_ingest`
//!    guards `governance -> snapshot -> container -> dry admission -> dispatch -> CAS commit`
//!    with a single-flight `tokio::sync::Mutex` so refused dispatches NEVER commit phantom
//!    `pending_proposal` lockouts or counters.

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
use chrono::Timelike as _;
use chrono_tz::Tz;
use js_json::JValue;
use rand_core::{OsRng, RngCore as _};
use serde::Serialize;
use std::collections::BTreeMap;
use std::fs::File;
use std::io::Read as _;
use std::path::{Component, Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Weak};
use std::time::Duration;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

/// Trigger recorded on runs spawned by the zero-LLM background tick.
/// Non-manual trigger guarantees `#4085`: never loads or swaps a GPU model automatically.
pub const RHYTHM_TICK_TRIGGER: &str = "rhythm_tick";

/// Docker label applied to every zero-LLM tick container for startup orphan sweeping.
pub const TICK_CONTAINER_LABEL: &str = "noevia.tick=1";
/// Per-instance label key scoping orphan sweeps so sibling cutover deployments never collide.
pub const TICK_INSTANCE_LABEL_KEY: &str = "noevia.tick.instance";
/// Default instance scope when `NOEVIA_RHYTHM_TICK_INSTANCE` is unset.
pub const DEFAULT_TICK_INSTANCE_SCOPE: &str = "default";

/// Minimum allowed scheduler interval (`5 minutes`, R6-4).
pub const MIN_RHYTHM_TICK_INTERVAL_SECS: u64 = 300;
/// Default scheduler interval (`30 minutes`).
pub const DEFAULT_RHYTHM_TICK_INTERVAL_SECS: u64 = 1_800;
/// Maximum scheduler interval (`24 hours`).
pub const MAX_RHYTHM_TICK_INTERVAL_SECS: u64 = 86_400;

/// Hard wall-clock timeout for reading the 4 workspace markdown files in `spawn_blocking` (R6-2).
const WORKSPACE_READ_TIMEOUT_SECS: u64 = 10;

/// Embedded pure-function Python runner executed inside the zero-mount container via `python3 -I -c`.
pub const TICK_STEP_PY_EMBEDDED: &str =
    include_str!("../../../contracts/wave4/rhythm_tick_step.py");

/// Fixed workspace markdown files read by the Rust server (no arbitrary paths, no mounts).
const WORKSPACE_FILES: [(&str, &str, &str); 4] = [
    ("Wiki", "decisions.md", "Wiki/decisions.md"),
    ("Wiki", "open-threads.md", "Wiki/open-threads.md"),
    ("Journal", "passions.md", "Journal/passions.md"),
    ("Shared", "plans.md", "Shared/plans.md"),
];

/// Per-file workspace cap (`48 KiB * 4 = 192 KiB`, leaving ample room for 32 KiB state + constants
/// inside `MAX_RUNNER_STDIN_BYTES = 256 KiB`).
pub const MAX_WORKSPACE_FILE_BYTES: u64 = 48 * 1024;
pub const MAX_RUNNER_STDIN_BYTES: usize = 256 * 1024;
const MAX_RUNNER_TIMEOUT_SECS: u64 = 180;
const DEFAULT_RUNNER_TIMEOUT_SECS: u64 = 30;

/// Server-configured runner parameters (sourced from admin server `Config`, never untrusted requests).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TickRunnerConfig {
    /// Fixed server-configured non-Diary workspace directory.
    pub workspace_root: PathBuf,
    /// Pinned digest container image (`^[a-z0-9./-]+@sha256:[0-9a-f]{64}$`).
    pub container_image: String,
    /// Per-instance scope label (`^[a-z0-9._-]{1,64}$`) scoping orphan sweeps across deployments.
    pub instance_scope: String,
    /// Hard wall-clock timeout for the zero-mount container (default 30s, capped at 180s).
    pub timeout: Duration,
    /// Maximum STDOUT bytes accepted before killing the container (capped at 32 KiB).
    pub max_stdout_bytes: usize,
    /// Wave 4 Mechanic 2 (`NOEVIA_DECIDE_SPEAK_V1=1`, default OFF): run Tier-0 Decide-Then-Speak
    /// anti-repetition gate before staging a `Propose` tick task.
    pub decide_speak_v1: bool,
    /// Optional authenticated Unix-socket sealed tick executor sidecar/host helper (default `None`
    /// = direct local `docker run`). When `Some`, `noevia-server` never spawns `docker` and sends
    /// only the narrow schema (`schema_version`, `op`, `token`, `stdin_json`, `timeout_secs`,
    /// `max_stdout_bytes`) to the sealed executor.
    pub executor: Option<TickExecutorClientConfig>,
}

/// Authenticated client config for the sealed tick executor Unix domain socket.
#[derive(Clone, PartialEq, Eq)]
pub struct TickExecutorClientConfig {
    pub socket_path: PathBuf,
    token: String,
}

impl std::fmt::Debug for TickExecutorClientConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TickExecutorClientConfig")
            .field("socket_path", &self.socket_path)
            .field("token", &"[REDACTED]")
            .finish()
    }
}

impl TickExecutorClientConfig {
    #[must_use]
    pub fn new(socket_path: PathBuf, token: String) -> Self {
        Self { socket_path, token }
    }

    #[must_use]
    pub(crate) fn token(&self) -> &str {
        &self.token
    }
}

impl TickRunnerConfig {
    #[must_use]
    pub fn new(workspace_root: PathBuf, container_image: String) -> Self {
        Self {
            workspace_root,
            container_image,
            instance_scope: DEFAULT_TICK_INSTANCE_SCOPE.to_owned(),
            timeout: Duration::from_secs(DEFAULT_RUNNER_TIMEOUT_SECS),
            max_stdout_bytes: MAX_TICK_STATE_BYTES,
            decide_speak_v1: false,
            executor: None,
        }
    }
}

/// Abort-on-drop handle owning the background rhythm tick scheduler task (R6-4).
///
/// Storing this on `App` (while the task holds `Weak` references to `Service` and
/// `BrainHarnessState`) ensures clean shutdown/test teardown with zero `Arc` leaks.
#[derive(Debug)]
pub struct TickSchedulerHandle(tokio::task::JoinHandle<()>);

impl TickSchedulerHandle {
    pub fn abort(&self) {
        self.0.abort();
    }

    #[must_use]
    pub fn is_finished(&self) -> bool {
        self.0.is_finished()
    }
}

impl Drop for TickSchedulerHandle {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Signals sent on STDIN to `tick_step.py --stdin-json`.
///
/// Leaving the 4 workspace count fields as `None` instructs the pure-function Python runner to
/// sense those counts directly from `workspace_files` via `sense_workspace_files`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TickContainerSignals {
    pub now_utc_ms: u64,
    pub local_hour: u8,
    pub run_all_exit_code: i32,
    pub failure_signature: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub aging_thread_count: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub oldest_thread_hours: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub passion_count: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub active_plan_count: Option<u32>,
    pub waiting_room_count: u32,
    pub is_brief_pass: bool,
    pub gpu_idle: bool,
}

impl TickContainerSignals {
    /// Build signals where all 4 workspace markdown counts come from `sense_workspace_files`.
    #[must_use]
    pub fn for_workspace_sensing(
        now_utc_ms: u64,
        local_hour: u8,
        is_brief_pass: bool,
        gpu_idle: bool,
    ) -> Self {
        Self {
            now_utc_ms,
            local_hour,
            run_all_exit_code: 0,
            failure_signature: String::new(),
            aging_thread_count: None,
            oldest_thread_hours: None,
            passion_count: None,
            active_plan_count: None,
            waiting_room_count: 0,
            is_brief_pass,
            gpu_idle,
        }
    }
}

impl From<&TickSignals> for TickContainerSignals {
    fn from(s: &TickSignals) -> Self {
        Self {
            now_utc_ms: s.now_utc_ms,
            local_hour: s.local_hour,
            run_all_exit_code: s.run_all_exit_code,
            failure_signature: s.failure_signature.clone(),
            aging_thread_count: Some(s.aging_thread_count),
            oldest_thread_hours: Some(s.oldest_thread_hours),
            passion_count: Some(s.passion_count),
            active_plan_count: Some(s.active_plan_count),
            waiting_room_count: s.waiting_room_count,
            is_brief_pass: s.is_brief_pass,
            gpu_idle: s.gpu_idle,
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

impl From<TickError> for TickDispatchError {
    fn from(err: TickError) -> Self {
        match err {
            TickError::NonUtf8Input => Self::NonUtf8Input,
            TickError::ControlCharsForbidden => Self::ControlCharsForbidden,
            TickError::DiaryMarkerDetected | TickError::DiaryForbidden => Self::DiaryForbidden,
            TickError::ConstantsMismatch => Self::ConstantsMismatch,
            TickError::StateTooLarge => Self::InvalidProposal("bundle_too_large"),
            _ => Self::InvalidProposal("invalid_bundle_json"),
        }
    }
}

pub(crate) fn text_touches_diary_canonical(raw: &str) -> bool {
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

/// Validate per-instance scope label (`^[a-z0-9._-]{1,64}$`, no leading `-`).
pub fn validate_instance_scope(scope: &str) -> Result<(), TickDispatchError> {
    if scope.is_empty()
        || scope.len() > 64
        || scope.starts_with('-')
        || !scope
            .bytes()
            .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'.' | b'_' | b'-'))
    {
        return Err(TickDispatchError::InvalidProposal("invalid_instance_scope"));
    }
    Ok(())
}

pub(crate) fn path_is_forbidden_system_or_diary_root(path_str: &str) -> bool {
    let trimmed = path_str.trim_end_matches('/');
    if trimmed.is_empty() {
        return true;
    }
    for diary_root in ["/var/lib/noevia-diary", "/private/var/lib/noevia-diary"] {
        if diary_root.starts_with(&format!("{trimmed}/"))
            || trimmed == diary_root
            || trimmed.starts_with(&format!("{diary_root}/"))
        {
            return true;
        }
    }
    for exact in [
        "/var",
        "/var/lib",
        "/private",
        "/private/var",
        "/private/var/lib",
        "/private/var/log",
        "/private/etc",
        "/private/tmp",
        "/home",
        "/etc",
        "/srv",
        "/opt",
        "/usr",
        "/root",
        "/tmp",
        "/proc",
        "/sys",
        "/dev",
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

/// Normalize and validate an operator-configured `workspace_root` string at server startup (R6-4).
///
/// Collapses redundant `/` and `.` segments (so `/./etc/pam.d` or `//var//lib//noevia-diary`
/// cannot sneak past startup validation), rejects `..` and control chars, and runs all 5 canonical
/// server Diary guards plus `path_is_forbidden_system_or_diary_root` on both raw and normalized
/// forms.
/// Maximum Unix socket path length accepted for the sealed tick executor.
const MAX_EXECUTOR_SOCKET_PATH_BYTES: usize = 256;
/// Minimum bearer token length for the sealed tick executor.
pub const MIN_EXECUTOR_TOKEN_BYTES: usize = 32;
/// Maximum bearer token length for the sealed tick executor.
pub const MAX_EXECUTOR_TOKEN_BYTES: usize = 256;
/// Maximum JSON response line accepted from the sealed tick executor (64 KiB).
const MAX_EXECUTOR_RESPONSE_BYTES: usize = 65_536;

/// Validate the sealed tick executor Unix socket path at startup (absolute, no `..`,
/// no control chars, no Diary/forbidden system root, <= 256 bytes).
pub fn validate_executor_socket_path(raw: &str) -> Result<PathBuf, TickDispatchError> {
    if raw.is_empty()
        || raw.len() > MAX_EXECUTOR_SOCKET_PATH_BYTES
        || !raw.starts_with('/')
        || contains_control_chars(raw)
        || text_touches_diary_canonical(raw)
        || path_is_forbidden_system_or_diary_root(raw)
    {
        return Err(TickDispatchError::InvalidProposal(
            "invalid_executor_socket_path",
        ));
    }
    let path = Path::new(raw);
    let mut normalized = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::RootDir => normalized.push("/"),
            Component::CurDir => {}
            Component::ParentDir | Component::Prefix(_) => {
                return Err(TickDispatchError::InvalidProposal(
                    "invalid_executor_socket_path",
                ));
            }
            Component::Normal(seg) => {
                let Some(s) = seg.to_str() else {
                    return Err(TickDispatchError::InvalidProposal(
                        "invalid_executor_socket_path",
                    ));
                };
                if s.is_empty() || contains_control_chars(s) || text_touches_diary_canonical(s) {
                    return Err(TickDispatchError::InvalidProposal(
                        "invalid_executor_socket_path",
                    ));
                }
                normalized.push(s);
            }
        }
    }
    let norm_str = normalized.to_str().unwrap_or("");
    if norm_str == "/"
        || text_touches_diary_canonical(norm_str)
        || path_is_forbidden_system_or_diary_root(norm_str)
    {
        return Err(TickDispatchError::InvalidProposal(
            "invalid_executor_socket_path",
        ));
    }
    Ok(normalized)
}

/// Maximum file size accepted when reading the sealed tick executor token file (4 KiB).
const MAX_EXECUTOR_TOKEN_FILE_BYTES: u64 = 4_096;

/// Read and validate the sealed tick executor bearer token from a non-symlink regular file
/// with no world permissions (`mode & 0o007 == 0`), opened with `O_NOFOLLOW | O_CLOEXEC | O_NONBLOCK`
/// and bounded to 4 KiB. Enforces printable ASCII (`0x21..=0x7E`).
pub fn read_executor_token_file(raw_path: &str) -> Result<String, &'static str> {
    use std::io::Read as _;

    if raw_path.is_empty()
        || raw_path.len() > MAX_EXECUTOR_SOCKET_PATH_BYTES
        || !raw_path.starts_with('/')
        || contains_control_chars(raw_path)
        || text_touches_diary_canonical(raw_path)
        || path_is_forbidden_system_or_diary_root(raw_path)
    {
        return Err("invalid_executor_token_path");
    }
    let mut normalized = PathBuf::new();
    for comp in Path::new(raw_path).components() {
        match comp {
            Component::RootDir => normalized.push("/"),
            Component::CurDir => {}
            Component::ParentDir | Component::Prefix(_) => {
                return Err("invalid_executor_token_path");
            }
            Component::Normal(seg) => {
                let Some(s) = seg.to_str() else {
                    return Err("invalid_executor_token_path");
                };
                if s.is_empty() || contains_control_chars(s) || text_touches_diary_canonical(s) {
                    return Err("invalid_executor_token_path");
                }
                normalized.push(s);
            }
        }
    }
    let norm_str = normalized.to_str().unwrap_or("");
    if norm_str == "/"
        || text_touches_diary_canonical(norm_str)
        || path_is_forbidden_system_or_diary_root(norm_str)
    {
        return Err("invalid_executor_token_path");
    }

    #[cfg(unix)]
    let file = {
        use nix::fcntl::{open, OFlag};
        use nix::sys::stat::{fstat, Mode, SFlag};

        let fd = open(
            &normalized,
            OFlag::O_RDONLY | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC | OFlag::O_NONBLOCK,
            Mode::empty(),
        )
        .map_err(|_| "unreadable_executor_token_file")?;
        let st = fstat(&fd).map_err(|_| "unreadable_executor_token_file")?;
        let ftype = SFlag::from_bits_truncate(st.st_mode) & SFlag::S_IFMT;
        if ftype != SFlag::S_IFREG {
            return Err("invalid_executor_token_file_type");
        }
        if (st.st_mode & 0o007) != 0 {
            return Err("insecure_executor_token_mode");
        }
        if st.st_size < 0 || (st.st_size as u64) > MAX_EXECUTOR_TOKEN_FILE_BYTES {
            return Err("executor_token_file_too_large");
        }
        std::fs::File::from(fd)
    };
    #[cfg(not(unix))]
    let file = {
        let meta = std::fs::symlink_metadata(&normalized)
            .map_err(|_| "unreadable_executor_token_file")?;
        if meta.file_type().is_symlink() || !meta.file_type().is_file() {
            return Err("invalid_executor_token_file_type");
        }
        if meta.len() > MAX_EXECUTOR_TOKEN_FILE_BYTES {
            return Err("executor_token_file_too_large");
        }
        std::fs::File::open(&normalized).map_err(|_| "unreadable_executor_token_file")?
    };

    let mut buf = Vec::new();
    file.take(MAX_EXECUTOR_TOKEN_FILE_BYTES + 1)
        .read_to_end(&mut buf)
        .map_err(|_| "unreadable_executor_token_file")?;
    if (buf.len() as u64) > MAX_EXECUTOR_TOKEN_FILE_BYTES {
        return Err("executor_token_file_too_large");
    }
    let raw = String::from_utf8(buf).map_err(|_| "invalid_executor_token_chars")?;
    let trimmed = raw.trim();
    if trimmed.len() < MIN_EXECUTOR_TOKEN_BYTES || trimmed.len() > MAX_EXECUTOR_TOKEN_BYTES {
        return Err("weak_executor_token");
    }
    if !trimmed.bytes().all(|b| b.is_ascii_graphic()) {
        return Err("invalid_executor_token_chars");
    }
    Ok(trimmed.to_owned())
}

pub(crate) fn validate_workspace_root_config(ws_raw: &str) -> Result<PathBuf, TickDispatchError> {
    if ws_raw.is_empty() || !ws_raw.starts_with('/') {
        return Err(TickDispatchError::DiaryForbidden);
    }
    if contains_control_chars(ws_raw) {
        return Err(TickDispatchError::ControlCharsForbidden);
    }
    if text_touches_diary_canonical(ws_raw) {
        return Err(TickDispatchError::DiaryForbidden);
    }
    let mut norm_segs: Vec<&str> = Vec::new();
    for seg in ws_raw.split('/') {
        if seg.is_empty() || seg == "." {
            continue;
        }
        if seg == ".." {
            return Err(TickDispatchError::DiaryForbidden);
        }
        if text_touches_diary_canonical(seg) {
            return Err(TickDispatchError::DiaryForbidden);
        }
        norm_segs.push(seg);
    }
    if norm_segs.is_empty() {
        return Err(TickDispatchError::DiaryForbidden);
    }
    let normalized = format!("/{}", norm_segs.join("/"));
    if path_is_forbidden_system_or_diary_root(&normalized)
        || text_touches_diary_canonical(&normalized)
    {
        return Err(TickDispatchError::DiaryForbidden);
    }
    Ok(PathBuf::from(normalized))
}

/// Compute local hour (`0..=23`) in the configured owner timezone (R6-4).
#[must_use]
pub(crate) fn local_hour_in_tz(now_ms: i64, tz: Tz) -> u8 {
    chrono::DateTime::from_timestamp_millis(now_ms)
        .map(|dt| u8::try_from(dt.with_timezone(&tz).hour()).unwrap_or(0))
        .unwrap_or(0)
}

/// Read ONLY the 4 fixed workspace markdown files from a server-configured `workspace_root`
/// by walking EVERY path component from `/` strictly via Unix `openat(..., O_NOFOLLOW | O_CLOEXEC)`
/// (zero path-based `canonicalize` or `symlink_metadata` TOCTOU), opening file slots with
/// `O_NONBLOCK` (so FIFOs never hang before `fstat(S_IFREG)`), rejecting non-UTF-8 paths,
/// multi-link hardlinks (`st_nlink > 1`), non-regular files, oversized files, control chars,
/// and all 5 canonical server Diary guards.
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
    let raw_str = workspace_root
        .to_str()
        .ok_or(TickDispatchError::NonUtf8Input)?;
    if contains_control_chars(raw_str) {
        return Err(TickDispatchError::ControlCharsForbidden);
    }
    if text_touches_diary_canonical(raw_str) || path_is_forbidden_system_or_diary_root(raw_str) {
        return Err(TickDispatchError::DiaryForbidden);
    }

    let mut components: Vec<&str> = Vec::new();
    for comp in workspace_root.components() {
        match comp {
            Component::RootDir => {}
            Component::CurDir => {}
            Component::ParentDir | Component::Prefix(_) => {
                return Err(TickDispatchError::DiaryForbidden);
            }
            Component::Normal(part) => {
                let part_str = part.to_str().ok_or(TickDispatchError::NonUtf8Input)?;
                if part_str.is_empty() || contains_control_chars(part_str) {
                    return Err(TickDispatchError::ControlCharsForbidden);
                }
                if text_touches_diary_canonical(part_str) {
                    return Err(TickDispatchError::DiaryForbidden);
                }
                components.push(part_str);
            }
        }
    }
    if components.is_empty() {
        return Err(TickDispatchError::DiaryForbidden);
    }
    // R7-2: Reject normalized forbidden system or Diary roots BEFORE calling open("/").
    let normalized_root = format!("/{}", components.join("/"));
    if text_touches_diary_canonical(&normalized_root)
        || path_is_forbidden_system_or_diary_root(&normalized_root)
    {
        return Err(TickDispatchError::DiaryForbidden);
    }

    // Pure descriptor walk from `/` with `O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC` at EVERY step.
    let mut cur_fd = open(
        "/",
        OFlag::O_RDONLY | OFlag::O_DIRECTORY | OFlag::O_CLOEXEC,
        Mode::empty(),
    )
    .map_err(|_| TickDispatchError::DiaryForbidden)?;
    let mut built_path = String::new();
    for part in &components {
        built_path.push('/');
        built_path.push_str(part);
        if text_touches_diary_canonical(&built_path) {
            return Err(TickDispatchError::DiaryForbidden);
        }
        let next_fd = openat(
            &cur_fd,
            *part,
            OFlag::O_RDONLY | OFlag::O_DIRECTORY | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC,
            Mode::empty(),
        )
        .map_err(|_| TickDispatchError::DiaryForbidden)?;
        let st = fstat(&next_fd).map_err(|_| TickDispatchError::DiaryForbidden)?;
        if (SFlag::from_bits_truncate(st.st_mode) & SFlag::S_IFMT) != SFlag::S_IFDIR {
            return Err(TickDispatchError::DiaryForbidden);
        }
        cur_fd = next_fd;
    }
    if path_is_forbidden_system_or_diary_root(&built_path) {
        return Err(TickDispatchError::DiaryForbidden);
    }
    let root_fd = cur_fd;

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
        // R6-2: `O_NONBLOCK` ensures opening a FIFO returns immediately rather than hanging in
        // the kernel before `fstat(S_IFREG)` rejects it.
        let file_fd = match openat(
            &sub_fd,
            filename,
            OFlag::O_RDONLY | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC | OFlag::O_NONBLOCK,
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
        if fst.st_nlink > 1 {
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

/// Async wrapper running `read_workspace_files_sealed` inside `spawn_blocking` with a hard
/// wall-clock timeout so blocking filesystem I/O can never stall tokio workers (R6-2).
#[cfg(unix)]
async fn read_workspace_files_sealed_async(
    workspace_root: PathBuf,
) -> Result<BTreeMap<String, String>, TickDispatchError> {
    match tokio::time::timeout(
        Duration::from_secs(WORKSPACE_READ_TIMEOUT_SECS),
        tokio::task::spawn_blocking(move || read_workspace_files_sealed(&workspace_root)),
    )
    .await
    {
        Ok(Ok(res)) => res,
        Ok(Err(_)) => Err(TickDispatchError::StoreError(
            "workspace_read_join_failed".to_owned(),
        )),
        Err(_) => Err(TickDispatchError::InvalidProposal("workspace_read_timeout")),
    }
}

/// Generate a collision-free container name (`noevia-tick-<32 lowercase hex>`).
pub(crate) fn random_container_name() -> String {
    let mut bytes = [0_u8; 16];
    OsRng.fill_bytes(&mut bytes);
    let mut hex = String::with_capacity(32);
    for b in bytes {
        use std::fmt::Write as _;
        let _ = write!(&mut hex, "{b:02x}");
    }
    format!("noevia-tick-{hex}")
}

/// Build the exact zero-mount hardened `docker` argv (testable directly for every sandbox flag).
pub(crate) fn build_container_args(
    cfg: &TickRunnerConfig,
    container_name: &str,
    python_code: &str,
    extra_py_args: &[&str],
) -> Result<Vec<String>, TickDispatchError> {
    validate_pinned_container_image(&cfg.container_image)?;
    validate_instance_scope(&cfg.instance_scope)?;
    let instance_label = format!("{TICK_INSTANCE_LABEL_KEY}={}", cfg.instance_scope);
    let mut args = vec![
        "run".to_owned(),
        "--rm".to_owned(),
        "--pull=never".to_owned(),
        "--name".to_owned(),
        container_name.to_owned(),
        "--label".to_owned(),
        TICK_CONTAINER_LABEL.to_owned(),
        "--label".to_owned(),
        instance_label,
        "-i".to_owned(),
        "--network".to_owned(),
        "none".to_owned(),
        "--read-only".to_owned(),
        "--cap-drop".to_owned(),
        "ALL".to_owned(),
        "--security-opt".to_owned(),
        "no-new-privileges".to_owned(),
        "--user".to_owned(),
        "1000:1000".to_owned(),
        "--pids-limit".to_owned(),
        "64".to_owned(),
        "--memory".to_owned(),
        "128m".to_owned(),
        cfg.container_image.clone(),
        "python3".to_owned(),
        "-I".to_owned(),
        "-c".to_owned(),
        python_code.to_owned(),
    ];
    for a in extra_py_args {
        args.push((*a).to_owned());
    }
    Ok(args)
}

/// Build the exact `docker ps` filter argv for orphan sweeping (R6-5):
/// exact tick label + per-instance label + `name=^noevia-tick-` defense-in-depth.
pub(crate) fn build_sweep_filter_args(
    instance_scope: &str,
) -> Result<Vec<String>, TickDispatchError> {
    validate_instance_scope(instance_scope)?;
    Ok(vec![
        "ps".to_owned(),
        "-aq".to_owned(),
        "--filter".to_owned(),
        format!("label={TICK_CONTAINER_LABEL}"),
        "--filter".to_owned(),
        format!("label={TICK_INSTANCE_LABEL_KEY}={instance_scope}"),
        "--filter".to_owned(),
        "name=^noevia-tick-".to_owned(),
    ])
}

/// Parse container IDs returned by `docker ps -aq`, keeping only strict ASCII alphanumeric tokens.
pub(crate) fn parse_sweep_container_ids(stdout: &[u8]) -> Vec<String> {
    String::from_utf8_lossy(stdout)
        .lines()
        .map(str::trim)
        .filter(|s| {
            !s.is_empty()
                && s.len() <= 64
                && !s.starts_with('-')
                && s.bytes().all(|b| b.is_ascii_alphanumeric())
        })
        .map(str::to_owned)
        .collect()
}

async fn force_remove_container(name: &str) {
    let mut rm = tokio::process::Command::new("docker");
    rm.args(["rm", "-f", name])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    let _ = tokio::time::timeout(Duration::from_secs(5), rm.status()).await;
}

/// Best-effort startup sweep removing any orphaned tick containers belonging to `instance_scope`.
pub async fn sweep_orphaned_tick_containers(instance_scope: &str) -> usize {
    let Ok(args) = build_sweep_filter_args(instance_scope) else {
        return 0;
    };
    let mut ls = tokio::process::Command::new("docker");
    ls.args(&args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    let Ok(Ok(out)) = tokio::time::timeout(Duration::from_secs(10), ls.output()).await else {
        return 0;
    };
    if !out.status.success() {
        return 0;
    }
    let ids = parse_sweep_container_ids(&out.stdout);
    if ids.is_empty() {
        return 0;
    }
    let count = ids.len();
    let mut rm = tokio::process::Command::new("docker");
    rm.arg("rm")
        .arg("-f")
        .args(&ids)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    let _ = tokio::time::timeout(Duration::from_secs(15), rm.status()).await;
    count
}

struct AbortOnDrop<T>(tokio::task::JoinHandle<T>);

impl<T> Drop for AbortOnDrop<T> {
    fn drop(&mut self) {
        self.0.abort();
    }
}

struct ContainerCleanupGuard {
    name: String,
    active: bool,
}

impl ContainerCleanupGuard {
    fn new(name: String) -> Self {
        Self { name, active: true }
    }

    fn disarm(&mut self) {
        self.active = false;
    }

    /// Cancellation-safe async cleanup (R6-3): clears `self.active` ONLY AFTER
    /// `force_remove_container` finishes, so cancellation mid-await still triggers `Drop`.
    async fn cleanup_now(&mut self) {
        if self.active {
            force_remove_container(&self.name).await;
            self.active = false;
        }
    }
}

impl Drop for ContainerCleanupGuard {
    fn drop(&mut self) {
        if self.active {
            self.active = false;
            let name = self.name.clone();
            // R6-3: Always reap the `docker rm -f` child (zero `<defunct>` zombies):
            // prefer a tracked tokio task with bounded 5s timeout, falling back to a detached
            // OS reaper thread that waits on the child.
            if let Ok(handle) = tokio::runtime::Handle::try_current() {
                handle.spawn(async move {
                    force_remove_container(&name).await;
                });
            } else {
                let _ = std::thread::Builder::new()
                    .name("noevia-tick-rm".to_owned())
                    .spawn(move || {
                        if let Ok(mut child) = std::process::Command::new("docker")
                            .args(["rm", "-f", &name])
                            .stdin(Stdio::null())
                            .stdout(Stdio::null())
                            .stderr(Stdio::null())
                            .spawn()
                        {
                            let deadline = std::time::Instant::now() + Duration::from_secs(5);
                            loop {
                                match child.try_wait() {
                                    Ok(Some(_)) | Err(_) => break,
                                    Ok(None) => {
                                        if std::time::Instant::now() >= deadline {
                                            let _ = child.kill();
                                            let _ = child.wait();
                                            break;
                                        }
                                        std::thread::sleep(Duration::from_millis(50));
                                    }
                                }
                            }
                        }
                    });
            }
        }
    }
}

/// Execute the pure-function Python tick runner inside a **zero-mount** sealed container.
///
/// Writes STDIN concurrently via an abort-on-drop writer while streaming STDOUT (`<= 32 KiB`),
/// arms `ContainerCleanupGuard` only after `cmd.spawn()` succeeds, and reaps all cleanup children.
pub async fn execute_sealed_tick_container(
    cfg: &TickRunnerConfig,
    stdin_json: &[u8],
) -> Result<Vec<u8>, TickDispatchError> {
    if let Some(ref exec_cfg) = cfg.executor {
        return execute_via_sealed_executor(exec_cfg, cfg, stdin_json).await;
    }
    execute_container_with_script(
        cfg,
        TICK_STEP_PY_EMBEDDED,
        &["--stdin-json"],
        stdin_json,
        None,
    )
    .await
}

#[cfg(unix)]
async fn round_trip_executor_socket(
    socket_path: &Path,
    request_line: &[u8],
    timeout: Duration,
) -> Result<serde_json::Value, TickDispatchError> {
    let io_fut = async {
        let mut stream = tokio::net::UnixStream::connect(socket_path)
            .await
            .map_err(|_| TickDispatchError::InvalidProposal("executor_connect_failed"))?;
        stream
            .write_all(request_line)
            .await
            .map_err(|_| TickDispatchError::InvalidProposal("executor_write_failed"))?;
        stream
            .shutdown()
            .await
            .map_err(|_| TickDispatchError::InvalidProposal("executor_shutdown_failed"))?;
        let mut out = Vec::with_capacity(4096);
        let mut chunk = [0_u8; 4096];
        loop {
            let n = stream
                .read(&mut chunk)
                .await
                .map_err(|_| TickDispatchError::InvalidProposal("executor_read_failed"))?;
            if n == 0 {
                break;
            }
            if out.len().saturating_add(n) > MAX_EXECUTOR_RESPONSE_BYTES {
                return Err(TickDispatchError::InvalidProposal("stdout_overflow"));
            }
            if let Some(slice) = chunk.get(..n) {
                out.extend_from_slice(slice);
            }
            if out.contains(&b'\n') {
                break;
            }
        }
        serde_json::from_slice::<serde_json::Value>(&out)
            .map_err(|_| TickDispatchError::InvalidProposal("executor_bad_json"))
    };
    tokio::time::timeout(timeout, io_fut)
        .await
        .map_err(|_| TickDispatchError::InvalidProposal("runner_timeout"))?
}

#[cfg(unix)]
pub(crate) async fn execute_via_sealed_executor(
    exec_cfg: &TickExecutorClientConfig,
    cfg: &TickRunnerConfig,
    stdin_json: &[u8],
) -> Result<Vec<u8>, TickDispatchError> {
    use base64::Engine as _;
    if stdin_json.len() > MAX_RUNNER_STDIN_BYTES {
        return Err(TickDispatchError::InvalidProposal("stdin_too_large"));
    }
    let stdin_str = std::str::from_utf8(stdin_json)
        .map_err(|_| TickDispatchError::InvalidProposal("stdin_not_utf8"))?;
    let cap = cfg.max_stdout_bytes.clamp(1, MAX_TICK_STATE_BYTES);
    let timeout_secs = cfg.timeout.as_secs().clamp(1, MAX_RUNNER_TIMEOUT_SECS);
    // Strict narrow request schema: caller NEVER sends image, mounts, env, user, or python code.
    let req = serde_json::json!({
        "schema_version": 1_u8,
        "op": "run_tick",
        "token": exec_cfg.token(),
        "stdin_json": stdin_str,
        "timeout_secs": timeout_secs,
        "max_stdout_bytes": cap,
    });
    let mut line = serde_json::to_vec(&req)
        .map_err(|_| TickDispatchError::InvalidProposal("executor_encode_failed"))?;
    line.push(b'\n');
    let wall = Duration::from_secs(timeout_secs.saturating_add(5));
    let resp = round_trip_executor_socket(&exec_cfg.socket_path, &line, wall).await?;
    if resp.get("ok").and_then(serde_json::Value::as_bool) != Some(true) {
        return match resp.get("error").and_then(serde_json::Value::as_str) {
            Some("runner_timeout") => Err(TickDispatchError::InvalidProposal("runner_timeout")),
            Some("stdout_overflow") => Err(TickDispatchError::InvalidProposal("stdout_overflow")),
            Some("unauthorized") => {
                Err(TickDispatchError::InvalidProposal("executor_unauthorized"))
            }
            Some("busy") => Err(TickDispatchError::InvalidProposal("executor_busy")),
            _ => Err(TickDispatchError::InvalidProposal("executor_rejected")),
        };
    }
    let b64 = resp
        .get("stdout_b64")
        .and_then(serde_json::Value::as_str)
        .ok_or(TickDispatchError::InvalidProposal(
            "executor_missing_stdout",
        ))?;
    let decoded = base64::engine::general_purpose::STANDARD
        .decode(b64)
        .map_err(|_| TickDispatchError::InvalidProposal("executor_bad_b64"))?;
    if decoded.len() > cap {
        return Err(TickDispatchError::InvalidProposal("stdout_overflow"));
    }
    Ok(decoded)
}

#[cfg(not(unix))]
pub(crate) async fn execute_via_sealed_executor(
    _exec_cfg: &TickExecutorClientConfig,
    _cfg: &TickRunnerConfig,
    _stdin_json: &[u8],
) -> Result<Vec<u8>, TickDispatchError> {
    Err(TickDispatchError::InvalidProposal(
        "executor_unsupported_os",
    ))
}

#[cfg(unix)]
pub(crate) async fn sweep_via_sealed_executor(exec_cfg: &TickExecutorClientConfig) -> usize {
    let req = serde_json::json!({
        "schema_version": 1_u8,
        "op": "sweep",
        "token": exec_cfg.token(),
    });
    let Ok(mut line) = serde_json::to_vec(&req) else {
        return 0;
    };
    line.push(b'\n');
    let Ok(resp) =
        round_trip_executor_socket(&exec_cfg.socket_path, &line, Duration::from_secs(15)).await
    else {
        return 0;
    };
    if resp.get("ok").and_then(serde_json::Value::as_bool) != Some(true) {
        return 0;
    }
    usize::try_from(
        resp.get("removed")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0),
    )
    .unwrap_or(0)
}

#[cfg(not(unix))]
pub(crate) async fn sweep_via_sealed_executor(_exec_cfg: &TickExecutorClientConfig) -> usize {
    0
}

async fn execute_container_with_script(
    cfg: &TickRunnerConfig,
    python_code: &str,
    extra_py_args: &[&str],
    stdin_json: &[u8],
    explicit_name: Option<String>,
) -> Result<Vec<u8>, TickDispatchError> {
    if stdin_json.len() > MAX_RUNNER_STDIN_BYTES {
        return Err(TickDispatchError::InvalidProposal("stdin_too_large"));
    }
    let cap = cfg.max_stdout_bytes.min(MAX_TICK_STATE_BYTES);
    let timeout = cfg
        .timeout
        .min(Duration::from_secs(MAX_RUNNER_TIMEOUT_SECS));
    let container_name = explicit_name.unwrap_or_else(random_container_name);
    let args = build_container_args(cfg, &container_name, python_code, extra_py_args)?;

    let mut cmd = tokio::process::Command::new("docker");
    cmd.args(&args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);

    let mut child = cmd
        .spawn()
        .map_err(|e| TickDispatchError::StoreError(format!("docker spawn failed: {e}")))?;
    // R6-3: Arm cleanup guard ONLY AFTER `cmd.spawn()` succeeds!
    let mut guard = ContainerCleanupGuard::new(container_name);

    let mut stdin_pipe = child
        .stdin
        .take()
        .ok_or(TickDispatchError::InvalidProposal("missing_stdin"))?;
    let mut stdout_pipe = child
        .stdout
        .take()
        .ok_or(TickDispatchError::InvalidProposal("missing_stdout"))?;

    // Write STDIN concurrently with reading STDOUT; AbortOnDrop aborts writer on any cancellation.
    let stdin_owned = stdin_json.to_vec();
    let mut writer = AbortOnDrop(tokio::spawn(async move {
        let res = stdin_pipe.write_all(&stdin_owned).await;
        drop(stdin_pipe);
        res
    }));

    let read_and_finish = async {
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
                writer.0.abort();
                let _ = child.kill().await;
                return Err(TickDispatchError::InvalidProposal("stdout_overflow"));
            }
            if let Some(slice) = chunk.get(..n) {
                out.extend_from_slice(slice);
            }
        }
        let write_res = (&mut writer.0).await;
        let status = child
            .wait()
            .await
            .map_err(|_| TickDispatchError::InvalidProposal("runner_wait_failed"))?;
        if !status.success() {
            return Err(TickDispatchError::InvalidProposal("runner_nonzero_exit"));
        }
        match write_res {
            Ok(Ok(())) => Ok(out),
            _ => Err(TickDispatchError::InvalidProposal("stdin_write_failed")),
        }
    };

    match tokio::time::timeout(timeout, read_and_finish).await {
        Ok(Ok(out)) => {
            guard.disarm();
            Ok(out)
        }
        Ok(Err(err)) => {
            writer.0.abort();
            let _ = child.kill().await;
            guard.cleanup_now().await;
            Err(err)
        }
        Err(_) => {
            writer.0.abort();
            let _ = child.kill().await;
            guard.cleanup_now().await;
            Err(TickDispatchError::InvalidProposal("runner_timeout"))
        }
    }
}

/// Apply all 5 canonical server Diary guards across EVERY decoded string field in a
/// `TickRunnerOutput` (`state`, `now`, `SkipKeepGoing`, and `Propose`) BEFORE normalization.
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

/// Fail-closed governance check (R6-1): verifies `admin.enabled`, `admin.allows(user)`,
/// `admin.task_tools_enabled`, AND `!settings(user).paused` BEFORE reading workspace files or
/// spawning Docker.
pub(crate) fn check_tick_governance(
    svc: &Arc<Service>,
    user: &str,
) -> Result<(), TickDispatchError> {
    let adm = svc
        .store
        .admin()
        .map_err(|e| TickDispatchError::StoreError(format!("admin_read_failed: {e:?}")))?;
    if !adm.enabled || !adm.allows(user) {
        return Err(TickDispatchError::NotAllowed);
    }
    if !adm.task_tools_enabled {
        return Err(TickDispatchError::TaskToolsDisabled);
    }
    let settings = svc
        .store
        .settings(user)
        .map_err(|e| TickDispatchError::StoreError(format!("settings_read_failed: {e:?}")))?;
    if settings.paused {
        return Err(TickDispatchError::UserPaused);
    }
    Ok(())
}

async fn check_tick_governance_async(
    svc: &Arc<Service>,
    user: &str,
) -> Result<(), TickDispatchError> {
    let svc_bg = Arc::clone(svc);
    let user_bg = user.to_owned();
    tokio::task::spawn_blocking(move || check_tick_governance(&svc_bg, &user_bg))
        .await
        .map_err(|_| TickDispatchError::StoreError("governance_join_failed".to_owned()))?
}

/// Phase (a) helper: validate proposal privacy/bounds/Diary guards and stage an unspawned `queued`
/// run row (with its run lock held, `supersede = false`, and NO `tick_families` / `spawn_with`).
fn stage_tick_proposal(
    svc: &Arc<Service>,
    user: &str,
    privacy: SessionPrivacy,
    proposal: &TickProposal,
    now_ms: i64,
) -> Result<(crate::agents_runner::StagedTickTask, String), TickDispatchError> {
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

    match svc.create_tick_task_unspawned(user, title, spec, proposal.family.clone()) {
        Ok(Ok(staged)) => Ok((staged, family_key)),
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
            "create_tick_task_unspawned failed: {err:?}"
        ))),
    }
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
    let (staged, family_key) = stage_tick_proposal(svc, user, privacy, proposal, now_ms)?;
    Ok(svc.activate_staged_tick_task(staged, &family_key, now_ms))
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

/// Parse and validate a zero-mount container STDOUT JSON bundle (`<= 32 KiB`) with all 5
/// canonical server Diary guards enforced **BEFORE** `TickState::normalize()` truncates notes
/// or replaces `now.feeling.words`.
pub fn validate_runner_bundle_bytes(
    svc: &Arc<Service>,
    user: &str,
    privacy: SessionPrivacy,
    raw_stdout_bytes: &[u8],
    now_ms: i64,
) -> Result<TickRunnerOutput, TickDispatchError> {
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
    match TickRunnerOutput::from_json_bytes_with_pre_norm_guard(
        raw_stdout_bytes,
        verify_bundle_canonical_diary,
    ) {
        Ok(b) => Ok(b),
        Err(err) => {
            let reason = match &err {
                TickDispatchError::NonUtf8Input => "non_utf8",
                TickDispatchError::ControlCharsForbidden => "control_chars",
                TickDispatchError::DiaryForbidden => "diary_marker",
                TickDispatchError::ConstantsMismatch => "constants_mismatch",
                TickDispatchError::InvalidProposal(code) => code,
                _ => "invalid_bundle_json",
            };
            audit_denied(svc, user, now_ms, reason);
            Err(err)
        }
    }
}

/// Single-authority fail-closed ingestion of the zero-mount container's bounded STDOUT JSON bundle
/// (`<= 32 KiB`), validating all guards pre-normalization and dispatching `Propose`.
pub fn ingest_runner_bundle_bytes(
    svc: &Arc<Service>,
    user: &str,
    privacy: SessionPrivacy,
    raw_stdout_bytes: &[u8],
    now_ms: i64,
) -> Result<(TickRunnerOutput, Option<String>), TickDispatchError> {
    let bundle = validate_runner_bundle_bytes(svc, user, privacy, raw_stdout_bytes, now_ms)?;
    let dispatched = match &bundle.decision {
        TickDecision::Propose { proposal, .. } => Some(dispatch_tick_proposal(
            svc, user, privacy, proposal, now_ms,
        )?),
        TickDecision::SkipKeepGoing { .. } => None,
    };
    Ok((bundle, dispatched))
}

fn map_refusal_to_tick_error(r: server_agents::Refusal) -> TickDispatchError {
    match r {
        server_agents::Refusal::NotAllowed => TickDispatchError::NotAllowed,
        server_agents::Refusal::TaskToolsDisabled => TickDispatchError::TaskToolsDisabled,
        server_agents::Refusal::Paused => TickDispatchError::UserPaused,
        other => TickDispatchError::Refused(other),
    }
}

fn map_decide_error_to_tick_error(
    e: crate::agents_decide::DecidePipelineError,
) -> TickDispatchError {
    use crate::agents_decide::DecidePipelineError as E;
    match e {
        E::DiaryForbidden => TickDispatchError::DiaryForbidden,
        E::TemporaryNotPersisted => TickDispatchError::TemporaryNotPersisted,
        E::ControlCharsForbidden => TickDispatchError::ControlCharsForbidden,
        E::ConstantsMismatch => TickDispatchError::ConstantsMismatch,
        E::NotAllowed => TickDispatchError::NotAllowed,
        E::UserPaused => TickDispatchError::UserPaused,
        E::TaskToolsDisabled => TickDispatchError::TaskToolsDisabled,
        E::Disabled => TickDispatchError::InvalidProposal("decide_speak_disabled"),
        E::InvalidInput(code) => TickDispatchError::InvalidProposal(code),
        E::StoreError(msg) => TickDispatchError::StoreError(msg),
    }
}

fn resolve_tick_world_state_hash(bundle: &TickRunnerOutput, proposal: &TickProposal) -> String {
    if let Some(h) = bundle.state.last_world_state_hash.as_deref() {
        if autorouter::decide_speak::is_valid_sha256_hex(h) {
            return h.to_owned();
        }
    }
    if autorouter::decide_speak::is_valid_sha256_hex(&proposal.world_state_hash) {
        return proposal.world_state_hash.clone();
    }
    let canonical = serde_json::to_string(&bundle.state).unwrap_or_default();
    autorouter::decide_speak::rationale_sha256(&canonical)
}

/// Apply a validated runner bundle against `(svc, harness, snap_gen)` with **two-phase
/// stage-without-spawn -> CAS commit -> spawn/abort** semantics (R6-1 + R7-1):
/// - If `harness.current_tick_gen() != snap_gen`, drops the stale bundle with zero dispatch and
///   zero state overwrite.
/// - For `TickDecision::Propose`:
///   (a) dry admission check (`Store::check_run_admission`) + stage an unspawned `queued` run row
///   with its run lock held (NO `tick_families`, NO `spawn_with`);
///   (b) `apply_verified_tick_state_cas(snap_gen, bundle.state)` (result ALWAYS matched, never
///   discarded);
///   (c) on `Ok(true)`, register `tick_families`, audit `tick.dispatch`, and `spawn_with`;
///   (d) on `Ok(false)` or `Err`, cancel the unspawned row (`cancelled: state_moved`) and release
///   the run lock — zero self-race, zero orphaned run, zero approval card, zero phantom state.
pub(crate) fn commit_validated_bundle_with_admission(
    svc: &Arc<Service>,
    harness: &Arc<BrainHarnessState>,
    user: &str,
    privacy: SessionPrivacy,
    snap_gen: u64,
    bundle: TickRunnerOutput,
    now_ms: i64,
) -> Result<(TickRunnerOutput, Option<String>), TickDispatchError> {
    commit_validated_bundle_with_stage_hook(
        svc,
        harness,
        user,
        privacy,
        snap_gen,
        bundle,
        now_ms,
        || {},
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn commit_validated_bundle_with_stage_hook<F: FnOnce()>(
    svc: &Arc<Service>,
    harness: &Arc<BrainHarnessState>,
    user: &str,
    privacy: SessionPrivacy,
    snap_gen: u64,
    bundle: TickRunnerOutput,
    now_ms: i64,
    after_stage: F,
) -> Result<(TickRunnerOutput, Option<String>), TickDispatchError> {
    if harness.current_tick_gen() != snap_gen {
        return Ok((bundle, None));
    }
    match &bundle.decision {
        TickDecision::Propose { proposal, .. } => {
            // Dry admission check before staging (R6-1).
            match svc.store.check_run_admission(user, now_ms, true, true) {
                Ok(Ok(())) => {}
                Ok(Err(refusal)) => {
                    audit_denied(svc, user, now_ms, refusal.code());
                    return Err(map_refusal_to_tick_error(refusal));
                }
                Err(e) => {
                    return Err(TickDispatchError::StoreError(format!(
                        "check_run_admission failed: {e:?}"
                    )));
                }
            }
            if harness.current_tick_gen() != snap_gen {
                return Ok((bundle, None));
            }
            // Phase (a): insert queued row + hold run lock WITHOUT registering tick_families or spawning.
            let (staged, family_key) = stage_tick_proposal(svc, user, privacy, proposal, now_ms)?;
            after_stage();
            // Phase (b): CAS commit BEFORE spawning so fast-failing runs can never self-race CAS.
            match harness.apply_verified_tick_state_cas(snap_gen, bundle.state.clone()) {
                Ok(true) => {
                    // Phase (c): register tick_families, audit tick.dispatch, and spawn_with.
                    let run_id = svc.activate_staged_tick_task(staged, &family_key, now_ms);
                    Ok((bundle, Some(run_id)))
                }
                Ok(false) => {
                    // Phase (d): concurrent outcome moved tick_gen — cancel unspawned row & drop lock.
                    svc.abort_staged_tick_task(staged, &family_key, "state_moved", now_ms);
                    Ok((bundle, None))
                }
                Err(e) => {
                    // Phase (d): CAS error — cancel unspawned row & drop lock before returning Err.
                    svc.abort_staged_tick_task(staged, &family_key, "state_apply_failed", now_ms);
                    Err(match e {
                        TickError::ConstantsMismatch => TickDispatchError::ConstantsMismatch,
                        _ => TickDispatchError::InvalidProposal("state_apply_failed"),
                    })
                }
            }
        }
        TickDecision::SkipKeepGoing { .. } => {
            match harness.apply_verified_tick_state_cas(snap_gen, bundle.state.clone()) {
                Ok(true) | Ok(false) => Ok((bundle, None)),
                Err(e) => Err(match e {
                    TickError::ConstantsMismatch => TickDispatchError::ConstantsMismatch,
                    _ => TickDispatchError::InvalidProposal("state_apply_failed"),
                }),
            }
        }
    }
}

/// End-to-end production tick execution serialized by `BrainHarnessState::lock_tick_flight`:
/// 1. Checks privacy, startup constants digest, AND governance (`admin.enabled`, `allows`,
///    `task_tools_enabled`, `!settings(user).paused`) BEFORE reading files or spawning Docker.
/// 2. Acquires the single-flight `tokio::sync::Mutex` and snapshots `(state, snap_gen)`.
/// 3. Reads the 4 workspace markdown files via `O_NONBLOCK` pure-`openat` inside `spawn_blocking`
///    with a hard 10s timeout.
/// 4. Executes the zero-mount container (`execute_sealed_tick_container`) with concurrent stdin/stdout.
/// 5. Validates the bounded STDOUT JSON bundle pre-normalization (`validate_runner_bundle_bytes`).
/// 6. Runs `commit_validated_bundle_with_admission` (dry admission + dispatch BEFORE CAS state
///    commit, dropping stale bundles if concurrent outcomes moved `tick_gen`).
#[cfg(unix)]
pub async fn run_sealed_tick_and_ingest(
    svc: &Arc<Service>,
    harness: &Arc<BrainHarnessState>,
    cfg: &TickRunnerConfig,
    user: &str,
    privacy: SessionPrivacy,
    signals: &TickContainerSignals,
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
    if cfg.decide_speak_v1 {
        let _ = harness
            .decide_constants_digest()
            .map_err(|_| TickDispatchError::ConstantsMismatch)?;
    }
    // R6-1: Check admin + task_tools_enabled + !paused BEFORE reading files or starting Docker!
    check_tick_governance_async(svc, user).await?;

    let _flight = harness.lock_tick_flight().await;
    // Re-check governance under single-flight lock before disk/Docker work.
    check_tick_governance_async(svc, user).await?;

    let (state, snap_gen) = harness
        .snapshot_tick_state_with_gen()
        .ok_or_else(|| TickDispatchError::StoreError("tick_state_unavailable".to_owned()))?;
    // H1: Capture the previously persisted failure signature BEFORE running the container so a
    // stale carried-over failure signature never defeats Tier-0 `unchanged_state` suppression.
    let prev_failure_sig = state.last_failure_signature.clone();
    let workspace_files = read_workspace_files_sealed_async(cfg.workspace_root.clone()).await?;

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
    let bundle = validate_runner_bundle_bytes(svc, user, privacy, &stdout_bytes, now_ms)?;

    // H1 + M2 + r2-MED-1 + r2-MED-2 + r2-LOW-4: When `NOEVIA_DECIDE_SPEAK_V1` is enabled and the
    // tick proposes an action, run Decide -> Execute -> Speak as the gate (with deferred setback
    // so Phase-B failures/Asks never race the tick state CAS!), then:
    // - On `Silent` / `DeferToWaitingRoom`: CAS-commit `bundle.state` and dispatch NO task run.
    // - On `NotifyOwner` / `RunToolProposal` with an open Phase-B Ask run: atomically CAS-commit
    //   `bundle.state` + Phase-B setback and return the Ask run id.
    // - On `NotifyOwner` / `RunToolProposal` without an Ask run: preserve full R91 two-phase
    //   stage -> CAS commit -> spawn dispatch via `commit_validated_bundle_with_admission`, then
    //   apply any deferred Phase-B setback right after CAS succeeds (`r2-MED-1`, `r2-MED-2`).
    if cfg.decide_speak_v1 {
        if let TickDecision::Propose { proposal, .. } = &bundle.decision {
            if harness.current_tick_gen() != snap_gen {
                return Ok((bundle, None));
            }
            let world_state_hash = resolve_tick_world_state_hash(&bundle, proposal);
            let raw_sig = bundle.state.last_failure_signature.as_deref().unwrap_or("");
            let sig = if autorouter::decide_speak::is_valid_bounded_id(raw_sig, false) {
                raw_sig.to_owned()
            } else {
                String::new()
            };
            let has_new_external_event =
                !sig.is_empty() && prev_failure_sig.as_deref() != Some(raw_sig);
            let local_hour = signals.local_hour;
            let svc_cap = Arc::clone(svc);
            let user_cap = user.to_owned();
            let (quiet_hours, budget_cap_hit) = tokio::task::spawn_blocking(move || {
                let qh = svc_cap
                    .store
                    .settings(&user_cap)
                    .map(|s| {
                        if svc_cap.attention_waiting_room_v1() {
                            let local_min = crate::agents_attention::local_minute_of_day_in_tz(
                                now_ms,
                                svc_cap.owner_tz(),
                            );
                            let cfg = crate::agents_attention::budget_config_from_settings(&s);
                            autorouter::attention::is_quiet_minute(
                                local_min,
                                cfg.quiet_start_min,
                                cfg.quiet_end_min,
                            )
                        } else {
                            s.is_quiet_hour(local_hour)
                        }
                    })
                    .unwrap_or(false);
                let cap = matches!(
                    svc_cap
                        .store
                        .check_run_admission(&user_cap, now_ms, false, false),
                    Ok(Err(server_agents::Refusal::Cap))
                );
                (qh, cap)
            })
            .await
            .map_err(|_| TickDispatchError::StoreError("cap_check_join_failed".to_owned()))?;
            let urgency = match proposal.urgency {
                autorouter::tick::TickUrgency::Low => {
                    autorouter::decide_speak::DecisionUrgency::Low
                }
                autorouter::tick::TickUrgency::Normal => {
                    autorouter::decide_speak::DecisionUrgency::Normal
                }
                autorouter::tick::TickUrgency::High => {
                    autorouter::decide_speak::DecisionUrgency::High
                }
            };
            let cand = autorouter::decide_speak::DecideCandidate {
                family: proposal.family.canonical_key(),
                target_id: "tasks".to_owned(),
                signature: sig,
                world_state_hash,
                urgency,
                is_brief: matches!(
                    proposal.family,
                    autorouter::tick::TickActionFamily::BriefNudge
                ),
                is_routine_alert: matches!(
                    proposal.family,
                    autorouter::tick::TickActionFamily::HealthCheck
                ),
                quiet_hours,
                budget_cap_hit,
                has_new_external_event,
                proposed_rationale: proposal.title.clone(),
                summary_facts: proposal.prompt.clone(),
            };
            let outcome = crate::agents_decide::run_decide_execute_speak_with_opts(
                svc,
                harness,
                true,
                user,
                "tasks",
                privacy,
                &cand,
                &[],
                true,
                now_ms,
                true, // r2-MED-1: defer setback so tick_gen is NEVER bumped before our state CAS!
            )
            .await
            .map_err(map_decide_error_to_tick_error)?;

            if outcome.dropped_stale {
                audit_denied(svc, user, now_ms, "tick_decide_stale");
                return Ok((bundle, None));
            }

            let now_u64 = u64::try_from(now_ms.max(0)).unwrap_or(0);
            let setback_fam = outcome.phase_b_had_setback.then(|| proposal.family.clone());

            // Suppressed / deferred / parked in Waiting Room: commit TickState via CAS and skip task dispatch.
            if outcome.parked_in_waiting_room
                || matches!(
                    outcome.envelope.decision,
                    autorouter::decide_speak::DecisionKind::Silent
                        | autorouter::decide_speak::DecisionKind::DeferToWaitingRoom
                )
            {
                let harness_cas = Arc::clone(harness);
                let next_state = bundle.state.clone();
                let cas_res = tokio::task::spawn_blocking(move || {
                    harness_cas.apply_verified_tick_state_cas_with_setback(
                        snap_gen, next_state, None, now_u64,
                    )
                })
                .await
                .map_err(|_| TickDispatchError::StoreError("cas_join_failed".to_owned()))?;
                match cas_res {
                    Ok(true) => {}
                    Ok(false) => {
                        audit_denied(svc, user, now_ms, "tick_state_cas_dropped");
                    }
                    Err(TickError::ConstantsMismatch) => {
                        return Err(TickDispatchError::ConstantsMismatch);
                    }
                    Err(_) => {
                        return Err(TickDispatchError::InvalidProposal("state_apply_failed"));
                    }
                }
                return Ok((bundle, None));
            }

            // If Phase B already opened a real `needs-input` approval run (with spawned executor),
            // atomically CAS-commit `bundle.state` + Phase-B setback in one lock acquisition and
            // return that approval run id (avoiding double-dispatching a second run).
            if let Some(ask_run_id) = outcome.receipt.as_ref().and_then(|r| r.run_id.clone()) {
                let harness_cas = Arc::clone(harness);
                let next_state = bundle.state.clone();
                let cas_res = tokio::task::spawn_blocking(move || {
                    harness_cas.apply_verified_tick_state_cas_with_setback(
                        snap_gen,
                        next_state,
                        setback_fam,
                        now_u64,
                    )
                })
                .await
                .map_err(|_| TickDispatchError::StoreError("cas_join_failed".to_owned()))?;
                match cas_res {
                    Ok(true) => {}
                    Ok(false) => {
                        audit_denied(svc, user, now_ms, "tick_state_cas_dropped");
                    }
                    Err(TickError::ConstantsMismatch) => {
                        return Err(TickDispatchError::ConstantsMismatch);
                    }
                    Err(_) => {
                        return Err(TickDispatchError::InvalidProposal("state_apply_failed"));
                    }
                }
                return Ok((bundle, Some(ask_run_id)));
            }

            // r2-MED-2: Approved proposal with no pending Ask run still dispatches through the
            // full R91 two-phase stage -> CAS -> spawn path! Then apply any deferred Phase-B
            // setback onto the freshly committed TickEngine state (`r2-MED-1`).
            let svc_bg = Arc::clone(svc);
            let harness_bg = Arc::clone(harness);
            let user_bg = user.to_owned();
            let dispatch_res = tokio::task::spawn_blocking(move || {
                let res = commit_validated_bundle_with_admission(
                    &svc_bg,
                    &harness_bg,
                    &user_bg,
                    privacy,
                    snap_gen,
                    bundle,
                    now_ms,
                )?;
                if let Some(fam) = setback_fam {
                    let _ = harness_bg.record_tick_outcome(
                        SessionPrivacy::StandardLocal,
                        fam,
                        false,
                        false,
                        now_u64,
                    );
                }
                Ok(res)
            })
            .await
            .map_err(|_| TickDispatchError::StoreError("commit_join_failed".to_owned()))?;
            return dispatch_res;
        }
    }

    let svc_bg = Arc::clone(svc);
    let harness_bg = Arc::clone(harness);
    let user_bg = user.to_owned();
    tokio::task::spawn_blocking(move || {
        commit_validated_bundle_with_admission(
            &svc_bg,
            &harness_bg,
            &user_bg,
            privacy,
            snap_gen,
            bundle,
            now_ms,
        )
    })
    .await
    .map_err(|_| TickDispatchError::StoreError("commit_join_failed".to_owned()))?
}

/// Build live scheduler tick signals from owner IANA timezone and live admission leases (`!svc.busy`, R6-4/R7-3).
#[cfg(unix)]
pub(crate) fn build_scheduler_tick_signals(
    svc: &Service,
    tz: Tz,
    now_i64: i64,
) -> TickContainerSignals {
    let now_u64 = u64::try_from(now_i64).unwrap_or(0);
    let local_hour = local_hour_in_tz(now_i64, tz);
    let gpu_idle = !svc.busy(now_i64);
    TickContainerSignals::for_workspace_sensing(now_u64, local_hour, false, gpu_idle)
}

/// Execute one scheduler tick (testable directly for R6-1 pause/governance gating and R6-4
/// real `gpu_idle` + owner timezone `local_hour`).
#[cfg(unix)]
pub(crate) async fn run_scheduler_tick_once(
    svc: &Arc<Service>,
    harness: &Arc<BrainHarnessState>,
    cfg: &TickRunnerConfig,
    user: &str,
    tz: Tz,
    now_i64: i64,
) -> Result<Option<(TickRunnerOutput, Option<String>)>, TickDispatchError> {
    // R6-1: Check admin + task_tools_enabled + !settings(user).paused FIRST — zero file reads and
    // zero Docker spawns when paused or disabled!
    if check_tick_governance_async(svc, user).await.is_err() {
        return Ok(None);
    }
    if svc.attention_waiting_room_v1() {
        let svc_fade = Arc::clone(svc);
        let user_fade = user.to_owned();
        let _ = tokio::task::spawn_blocking(move || {
            let _ = crate::agents_attention::run_waiting_room_fade_pass(
                &svc_fade,
                Some(&user_fade),
                now_i64,
            );
        })
        .await;
    }
    let signals = build_scheduler_tick_signals(svc, tz, now_i64);
    let out = run_sealed_tick_and_ingest(
        svc,
        harness,
        cfg,
        user,
        SessionPrivacy::StandardLocal,
        &signals,
        now_i64,
    )
    .await?;
    Ok(Some(out))
}

/// Start the background zero-LLM rhythm tick scheduler (default OFF; only started by `App::new`
/// when `NOEVIA_RHYTHM_TICK_V1=1` + `NOEVIA_BRAIN_HANDOVER_V1=1` + `NOEVIA_AGENTS_FEED=1` and
/// admin-only server config validates `workspace_root`, pinned `image@sha256:...`, `tz`,
/// `interval >= 300s`, and compiled constants).
///
/// Holds `Weak` references to `Service` and `BrainHarnessState` and returns an abort-on-drop
/// [`TickSchedulerHandle`] stored on `App` (R6-4).
#[cfg(unix)]
pub fn start_rhythm_tick_scheduler(
    svc: Weak<Service>,
    harness: Weak<BrainHarnessState>,
    cfg: TickRunnerConfig,
    user: String,
    tz: Tz,
    interval: Duration,
) -> Result<TickSchedulerHandle, TickDispatchError> {
    if interval < Duration::from_secs(MIN_RHYTHM_TICK_INTERVAL_SECS)
        || interval > Duration::from_secs(MAX_RHYTHM_TICK_INTERVAL_SECS)
    {
        return Err(TickDispatchError::InvalidProposal("invalid_interval"));
    }
    let harness_live = harness
        .upgrade()
        .ok_or_else(|| TickDispatchError::StoreError("harness_dropped".to_owned()))?;
    let _ = harness_live
        .tick_constants_digest()
        .map_err(|_| TickDispatchError::ConstantsMismatch)?;
    if cfg.decide_speak_v1 {
        let _ = harness_live
            .decide_constants_digest()
            .map_err(|_| TickDispatchError::ConstantsMismatch)?;
    }
    drop(harness_live);
    validate_pinned_container_image(&cfg.container_image)?;
    validate_instance_scope(&cfg.instance_scope)?;
    let handle = tokio::runtime::Handle::try_current()
        .map_err(|_| TickDispatchError::StoreError("tokio_runtime_unavailable".to_owned()))?;
    let jh = handle.spawn(async move {
        if let Some(ref exec_cfg) = cfg.executor {
            let _ = sweep_via_sealed_executor(exec_cfg).await;
        } else {
            let _ = sweep_orphaned_tick_containers(&cfg.instance_scope).await;
        }
        let mut ticker = tokio::time::interval(interval);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        // Consume immediate first tick so startup does not fire before server is ready.
        ticker.tick().await;
        loop {
            ticker.tick().await;
            let (Some(svc_live), Some(harness_live)) = (svc.upgrade(), harness.upgrade()) else {
                break;
            };
            let now_i64 = crate::identity::now_ms();
            let tick_fut =
                run_scheduler_tick_once(&svc_live, &harness_live, &cfg, &user, tz, now_i64);
            if let Some(src) = svc_live.egress_source() {
                let _ = crate::egress::scope_source(src, Some(user.clone()), tick_fut).await;
            } else {
                let _ = tick_fut.await;
            }
        }
    });
    Ok(TickSchedulerHandle(jh))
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

    /// Strict live-Docker image lookup: FAILS (panics) when `docker` or `python:3-alpine` is
    /// missing unless the caller explicitly sets `NOEVIA_ALLOW_SKIP_DOCKER_TESTS=1`.
    pub(crate) fn require_local_python_digest() -> Option<String> {
        let out = std::process::Command::new("docker")
            .args([
                "image",
                "inspect",
                "python:3-alpine",
                "--format",
                "{{index .RepoDigests 0}}",
            ])
            .output();
        match out {
            Ok(o) if o.status.success() => {
                let s = String::from_utf8(o.stdout).ok()?.trim().to_owned();
                if validate_pinned_container_image(&s).is_ok() {
                    return Some(s);
                }
                if std::env::var("NOEVIA_ALLOW_SKIP_DOCKER_TESTS").as_deref() == Ok("1") {
                    return None;
                }
                panic!("python:3-alpine digest invalid: {s:?}");
            }
            other => {
                if std::env::var("NOEVIA_ALLOW_SKIP_DOCKER_TESTS").as_deref() == Ok("1") {
                    return None;
                }
                panic!(
                    "live Docker test requires docker + cached python:3-alpine image \
                     (set NOEVIA_ALLOW_SKIP_DOCKER_TESTS=1 only on dockerless CI): {other:?}"
                );
            }
        }
    }

    #[test]
    fn build_container_args_enforces_every_sandbox_flag_zero_mounts_and_pinned_image() {
        let valid =
            "python@sha256:f45f653bdb4fe612ace86462b88f185fbcd54d2a000bff80be87fc09e1605732";
        let mut cfg = TickRunnerConfig::new(PathBuf::from("/tmp/ws"), valid.to_owned());
        cfg.instance_scope = "prod-blue".to_owned();
        let name = random_container_name();
        assert!(name.starts_with("noevia-tick-"));
        assert_eq!(name.len(), "noevia-tick-".len() + 32);
        assert_ne!(
            name,
            random_container_name(),
            "random nonce must not repeat"
        );

        let args = build_container_args(&cfg, &name, "print(1)", &["--stdin-json"]).unwrap();
        for pair in [
            ("--name", name.as_str()),
            ("--label", TICK_CONTAINER_LABEL),
            ("--label", "noevia.tick.instance=prod-blue"),
            ("--network", "none"),
            ("--cap-drop", "ALL"),
            ("--security-opt", "no-new-privileges"),
            ("--user", "1000:1000"),
            ("--pids-limit", "64"),
            ("--memory", "128m"),
        ] {
            let found = args.windows(2).any(|w| w[0] == pair.0 && w[1] == pair.1);
            assert!(found, "missing flag pair {:?} in {:?}", pair, args);
        }
        for flag in ["run", "--rm", "--pull=never", "-i", "--read-only", valid] {
            assert!(args.iter().any(|a| a == flag), "missing flag {flag}");
        }
        for forbidden in ["-v", "--volume", "--mount", "--privileged"] {
            assert!(
                !args
                    .iter()
                    .any(|a| a == forbidden || a.starts_with(&format!("{forbidden}="))),
                "forbidden mount/priv flag {forbidden} in argv"
            );
        }

        let bad_cfg = TickRunnerConfig::new(PathBuf::from("/tmp/ws"), "python:3-alpine".to_owned());
        assert_eq!(
            build_container_args(&bad_cfg, &name, "print(1)", &[]),
            Err(TickDispatchError::InvalidProposal(
                "invalid_container_image"
            ))
        );
    }

    #[test]
    fn sweep_filter_args_and_id_sanitizer_scope_by_label_name_and_instance() {
        let args = build_sweep_filter_args("prod-blue").unwrap();
        assert_eq!(args[0], "ps");
        assert_eq!(args[1], "-aq");
        for expected in [
            format!("label={TICK_CONTAINER_LABEL}"),
            format!("label={TICK_INSTANCE_LABEL_KEY}=prod-blue"),
            "name=^noevia-tick-".to_owned(),
        ] {
            assert!(
                args.windows(2)
                    .any(|w| w[0] == "--filter" && w[1] == expected),
                "missing --filter {expected} in {args:?}"
            );
        }
        for bad_scope in ["", "-bad", "has space", "BAD_UPPER", "a/b"] {
            assert_eq!(
                build_sweep_filter_args(bad_scope),
                Err(TickDispatchError::InvalidProposal("invalid_instance_scope"))
            );
        }
        let ids = parse_sweep_container_ids(b"a1b2c3d4e5f6\n--all\n  deadbeef1234  \nbad id\n\n");
        assert_eq!(
            ids,
            vec!["a1b2c3d4e5f6".to_owned(), "deadbeef1234".to_owned()]
        );
    }

    #[test]
    fn workspace_root_config_normalizes_dots_slashes_and_runs_canonical_diary_guards() {
        assert_eq!(
            validate_workspace_root_config("/srv/./noevia//workspace/"),
            Ok(PathBuf::from("/srv/noevia/workspace"))
        );
        for bad in [
            "",
            "relative/path",
            "/",
            "/./etc/pam.d",
            "//etc//ssh",
            "/./private/etc/hosts",
            "/srv/ok/../etc",
            "/var//lib/./noevia-diary",
            "/srv/%2564iary/ws",
            "/srv/Noevia Brain/ws",
        ] {
            assert!(
                validate_workspace_root_config(bad).is_err(),
                "must refuse workspace root {bad:?}"
            );
        }
    }

    #[test]
    fn local_hour_in_tz_respects_configured_owner_timezone() {
        // 2026-12-18T13:00:00Z == 08:00 America/New_York (EST, UTC-5) and 13:00 UTC.
        let ts_ms = chrono::DateTime::parse_from_rfc3339("2026-12-18T13:00:00Z")
            .unwrap()
            .timestamp_millis();
        assert_eq!(local_hour_in_tz(ts_ms, chrono_tz::UTC), 13);
        assert_eq!(local_hour_in_tz(ts_ms, chrono_tz::America::New_York), 8);
    }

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

    #[tokio::test]
    async fn execute_container_rejects_oversized_stdin_and_unpinned_image_before_spawn() {
        let valid =
            "python@sha256:f45f653bdb4fe612ace86462b88f185fbcd54d2a000bff80be87fc09e1605732";
        let cfg = TickRunnerConfig::new(PathBuf::from("/tmp/ws"), valid.to_owned());
        let huge = vec![b'a'; MAX_RUNNER_STDIN_BYTES + 1];
        assert_eq!(
            execute_container_with_script(&cfg, "print(1)", &[], &huge, None).await,
            Err(TickDispatchError::InvalidProposal("stdin_too_large"))
        );

        let bad_cfg = TickRunnerConfig::new(PathBuf::from("/tmp/ws"), "python:3-alpine".to_owned());
        assert_eq!(
            execute_container_with_script(&bad_cfg, "print(1)", &[], b"{}", None).await,
            Err(TickDispatchError::InvalidProposal(
                "invalid_container_image"
            ))
        );
    }

    #[cfg(unix)]
    #[test]
    fn read_workspace_files_sealed_enforces_pure_openat_fifo_nonblock_utf8_nlink_reg_size_and_diary_guards(
    ) {
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt as _;
        use std::os::unix::fs::symlink;

        // 1. System/Diary roots (including macOS /private/* equivalents) refused immediately.
        for bad_root in [
            "/",
            "/var",
            "/var/lib",
            "/var/lib/noevia-diary",
            "/etc",
            "/etc/pam.d",
            "/private/etc",
            "/private/etc/pam.d",
            "/private/var/lib",
            "/private/var/lib/noevia-diary",
            "/private/var/log",
            "/private/tmp",
            "/tmp",
        ] {
            assert_eq!(
                read_workspace_files_sealed(Path::new(bad_root)),
                Err(TickDispatchError::DiaryForbidden),
                "must refuse {bad_root}"
            );
        }

        // 2. Non-UTF-8 path refused fail-closed with NonUtf8Input (no lossy replacement!).
        let bad_utf8 = Path::new(OsStr::from_bytes(b"/tmp/ws-\xff-bad"));
        assert_eq!(
            read_workspace_files_sealed(bad_utf8),
            Err(TickDispatchError::NonUtf8Input)
        );

        let td = tempfile::tempdir().unwrap();
        let real_base = std::fs::canonicalize(td.path()).unwrap();
        let ws = real_base.join("workspace");
        std::fs::create_dir_all(ws.join("Wiki")).unwrap();
        std::fs::create_dir_all(ws.join("Journal")).unwrap();
        std::fs::create_dir_all(ws.join("Shared")).unwrap();
        std::fs::write(ws.join("Wiki/decisions.md"), "- [ ] Open: test item\n").unwrap();
        std::fs::write(ws.join("Journal/passions.md"), "- Rust systems\n").unwrap();
        std::fs::write(ws.join("Shared/plans.md"), "- [ ] Wave 4 PR 1\n").unwrap();

        let files = read_workspace_files_sealed(&ws).expect("clean workspace readable");
        assert_eq!(files.len(), 4);
        assert!(files["Wiki/decisions.md"].contains("test item"));

        // 3. Intermediate ancestor symlink refused by pure openat(..., O_NOFOLLOW) walk.
        let sym_parent = real_base.join("sym_parent");
        symlink(&ws, &sym_parent).unwrap();
        assert_eq!(
            read_workspace_files_sealed(&sym_parent),
            Err(TickDispatchError::DiaryForbidden)
        );
        let nested_under_sym = sym_parent.join("sub");
        std::fs::create_dir_all(ws.join("sub")).unwrap();
        assert_eq!(
            read_workspace_files_sealed(&nested_under_sym),
            Err(TickDispatchError::DiaryForbidden)
        );

        // 4. Symlink subdir (`Wiki` as symlink) refused by openat(O_NOFOLLOW).
        let ws_sym_sub = real_base.join("ws_sym_sub");
        std::fs::create_dir_all(&ws_sym_sub).unwrap();
        symlink(ws.join("Wiki"), ws_sym_sub.join("Wiki")).unwrap();
        assert_eq!(
            read_workspace_files_sealed(&ws_sym_sub),
            Err(TickDispatchError::DiaryForbidden)
        );

        // 5. Symlink file inside workspace refused by openat(O_NOFOLLOW).
        symlink("/etc/hosts", ws.join("Wiki/open-threads.md")).unwrap();
        assert_eq!(
            read_workspace_files_sealed(&ws),
            Err(TickDispatchError::DiaryForbidden)
        );
        std::fs::remove_file(ws.join("Wiki/open-threads.md")).unwrap();

        // 6. Hardlink (`st_nlink > 1`) refused!
        let target_file = real_base.join("shared_hardlink_target.md");
        std::fs::write(&target_file, "- [ ] Open: hardlinked\n").unwrap();
        std::fs::hard_link(&target_file, ws.join("Wiki/open-threads.md")).unwrap();
        assert_eq!(
            read_workspace_files_sealed(&ws),
            Err(TickDispatchError::DiaryForbidden)
        );
        std::fs::remove_file(ws.join("Wiki/open-threads.md")).unwrap();

        // 7a. Real FIFO (named pipe) refused immediately via O_NONBLOCK + fstat(S_IFREG) without hanging (R6-2)!
        let fifo_path = ws.join("Wiki/open-threads.md");
        nix::unistd::mkfifo(
            &fifo_path,
            nix::sys::stat::Mode::S_IRUSR | nix::sys::stat::Mode::S_IWUSR,
        )
        .unwrap();
        assert_eq!(
            read_workspace_files_sealed(&ws),
            Err(TickDispatchError::DiaryForbidden)
        );
        std::fs::remove_file(&fifo_path).unwrap();

        // 7b. Directory at file slot refused!
        std::fs::create_dir(ws.join("Wiki/open-threads.md")).unwrap();
        assert_eq!(
            read_workspace_files_sealed(&ws),
            Err(TickDispatchError::DiaryForbidden)
        );
        std::fs::remove_dir(ws.join("Wiki/open-threads.md")).unwrap();

        // 8. Oversized file (> MAX_WORKSPACE_FILE_BYTES) refused!
        std::fs::write(
            ws.join("Wiki/open-threads.md"),
            vec![b'x'; usize::try_from(MAX_WORKSPACE_FILE_BYTES).unwrap() + 1],
        )
        .unwrap();
        assert_eq!(
            read_workspace_files_sealed(&ws),
            Err(TickDispatchError::InvalidProposal(
                "workspace_file_too_large"
            ))
        );
        std::fs::remove_file(ws.join("Wiki/open-threads.md")).unwrap();

        // 9. Non-UTF-8 file body refused with NonUtf8Input!
        std::fs::write(ws.join("Wiki/open-threads.md"), [0xff_u8, 0xfe, b'\n']).unwrap();
        assert_eq!(
            read_workspace_files_sealed(&ws),
            Err(TickDispatchError::NonUtf8Input)
        );
        std::fs::remove_file(ws.join("Wiki/open-threads.md")).unwrap();

        // 10. Control character (NUL / ESC) in file body refused with ControlCharsForbidden!
        std::fs::write(ws.join("Wiki/open-threads.md"), "ok\x00bad\n").unwrap();
        assert_eq!(
            read_workspace_files_sealed(&ws),
            Err(TickDispatchError::ControlCharsForbidden)
        );
        std::fs::remove_file(ws.join("Wiki/open-threads.md")).unwrap();

        // 11. Diary prose inside workspace file refused via canonical server guards.
        std::fs::write(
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
    async fn execute_sealed_tick_container_kills_deadlock_overflow_and_timeout_with_live_docker() {
        let Some(img) = require_local_python_digest() else {
            return;
        };

        // 1. Overflow + >64 KiB STDIN deadlock test: container floods >64 KiB stdout WITHOUT
        //    reading STDIN and then sleeps 60s. Must kill immediately on stdout_overflow (NOT
        //    deadlock until timeout) AND force-remove the container from dockerd!
        let overflow_name = random_container_name();
        let cfg_overflow = TickRunnerConfig {
            workspace_root: PathBuf::from("/tmp/unused"),
            container_image: img.clone(),
            instance_scope: "test-overflow".to_owned(),
            timeout: Duration::from_secs(90),
            max_stdout_bytes: MAX_TICK_STATE_BYTES,
            decide_speak_v1: false,
            executor: None,
        };
        let big_stdin = vec![b'x'; 96 * 1024];
        let res_overflow = execute_container_with_script(
            &cfg_overflow,
            "import sys, time; sys.stdout.write('A' * 65536); sys.stdout.flush(); time.sleep(60)",
            &[],
            &big_stdin,
            Some(overflow_name.clone()),
        )
        .await;
        assert_eq!(
            res_overflow,
            Err(TickDispatchError::InvalidProposal("stdout_overflow")),
            "container flooding >32 KiB with >64 KiB stdin must fail fast with stdout_overflow: {res_overflow:?}"
        );
        let ps_overflow = std::process::Command::new("docker")
            .args(["ps", "-aq", "--filter", &format!("name=^{overflow_name}$")])
            .output()
            .unwrap();
        assert!(
            String::from_utf8_lossy(&ps_overflow.stdout)
                .trim()
                .is_empty(),
            "overflow container {overflow_name} must be force-removed from dockerd"
        );

        // 2. Hard timeout test: sleeping container with short timeout -> runner_timeout + removed!
        let timeout_name = random_container_name();
        let cfg_timeout = TickRunnerConfig {
            workspace_root: PathBuf::from("/tmp/unused"),
            container_image: img,
            instance_scope: "test-timeout".to_owned(),
            timeout: Duration::from_secs(2),
            max_stdout_bytes: MAX_TICK_STATE_BYTES,
            decide_speak_v1: false,
            executor: None,
        };
        let res_timeout = execute_container_with_script(
            &cfg_timeout,
            "import time; time.sleep(60)",
            &[],
            b"{}",
            Some(timeout_name.clone()),
        )
        .await;
        assert_eq!(
            res_timeout,
            Err(TickDispatchError::InvalidProposal("runner_timeout")),
            "sleeping container must fail with runner_timeout: {res_timeout:?}"
        );
        let ps_timeout = std::process::Command::new("docker")
            .args(["ps", "-aq", "--filter", &format!("name=^{timeout_name}$")])
            .output()
            .unwrap();
        assert!(
            String::from_utf8_lossy(&ps_timeout.stdout)
                .trim()
                .is_empty(),
            "timed-out container {timeout_name} must be force-removed from dockerd"
        );

        // 3. Async cancellation Drop-guard test: abort an in-flight sleeping container task so ONLY
        //    ContainerCleanupGuard::drop runs tracked `docker rm -f <name>`, then verify container is gone!
        let cancel_name = random_container_name();
        let cfg_cancel = TickRunnerConfig {
            workspace_root: PathBuf::from("/tmp/unused"),
            container_image: cfg_timeout.container_image.clone(),
            instance_scope: "test-cancel".to_owned(),
            timeout: Duration::from_secs(90),
            max_stdout_bytes: MAX_TICK_STATE_BYTES,
            decide_speak_v1: false,
            executor: None,
        };
        let cancel_name_bg = cancel_name.clone();
        let handle = tokio::spawn(async move {
            let _ = execute_container_with_script(
                &cfg_cancel,
                "import time; time.sleep(60)",
                &[],
                b"{}",
                Some(cancel_name_bg),
            )
            .await;
        });
        tokio::time::sleep(Duration::from_millis(800)).await;
        handle.abort();
        let _ = handle.await;
        let mut gone = false;
        for _ in 0..25 {
            let ps_cancel = std::process::Command::new("docker")
                .args(["ps", "-aq", "--filter", &format!("name=^{cancel_name}$")])
                .output()
                .unwrap();
            if String::from_utf8_lossy(&ps_cancel.stdout).trim().is_empty() {
                gone = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        assert!(
            gone,
            "cancelled container {cancel_name} must be force-removed by Drop guard"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn run_sealed_tick_and_ingest_with_decide_speak_v1_writes_ring_commits_cas_and_suppresses_persisted_failure_sig(
    ) {
        let Some(img) = require_local_python_digest() else {
            return;
        };
        let ws = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(ws.path().join("Wiki")).unwrap();
        std::fs::write(
            ws.path().join("Wiki/open-threads.md"),
            "- [ ] Review synthetic thread 1 (updated 2026-12-01)\n",
        )
        .unwrap();
        std::fs::write(ws.path().join("Wiki/log.md"), "# log\n").unwrap();

        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(server_agents::Store::open(dir.path()).unwrap());
        store
            .update_admin(|a| {
                a.enabled = true;
                a.task_tools_enabled = true;
                a.allowed_users = vec!["qa-member".to_owned()];
            })
            .unwrap();

        struct TickDecideEngine {
            replies: std::sync::Mutex<std::collections::VecDeque<serde_json::Value>>,
            calls: Arc<std::sync::atomic::AtomicUsize>,
        }
        impl crate::agents_runner::Engine for TickDecideEngine {
            fn models(&self) -> crate::agents_runner::BoxFut<'_, Option<Vec<serde_json::Value>>> {
                Box::pin(async {
                    Some(vec![serde_json::json!({
                        "id": "synth-model",
                        "status": { "value": "loaded" }
                    })])
                })
            }
            fn complete(
                &self,
                _body: serde_json::Value,
                _timeout: Duration,
            ) -> crate::agents_runner::BoxFut<'_, Result<serde_json::Value, ()>> {
                self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                let next = self.replies.lock().unwrap().pop_front();
                Box::pin(async move { next.ok_or(()) })
            }
        }

        let speak_json = serde_json::to_string(&serde_json::json!({
            "summary": "Heads up.",
            "claims": []
        }))
        .unwrap();
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let eng: Arc<dyn crate::agents_runner::Engine> = Arc::new(TickDecideEngine {
            replies: std::sync::Mutex::new(std::collections::VecDeque::from([
                serde_json::json!({
                    "model": "synth-model",
                    "usage": { "prompt_tokens": 20, "completion_tokens": 20 },
                    "choices": [{
                        "message": {
                            "content": "{\"decision\":\"notify_owner\",\"moves\":[],\"reason_code\":\"aging_thread\",\"rationale\":\"Synthetic thread waiting.\",\"urgency\":\"normal\"}"
                        }
                    }]
                }),
                serde_json::json!({
                    "model": "synth-model",
                    "usage": { "prompt_tokens": 20, "completion_tokens": 18 },
                    "choices": [{ "message": { "content": speak_json } }]
                }),
                serde_json::json!({
                    "model": "synth-model",
                    "usage": { "prompt_tokens": 20, "completion_tokens": 15 },
                    "choices": [{ "message": { "content": "Reviewed synthetic thread 1." } }]
                }),
            ])),
            calls: Arc::clone(&calls),
        });

        let svc = Service::new(
            Arc::clone(&store),
            Some(eng),
            crate::agents_runner::Timing::default(),
            Arc::new(|| 0),
            None,
        );
        let harness = Arc::new(BrainHarnessState::new(true));
        svc.set_tick_harness(Arc::clone(&harness));

        // Seed a pre-existing persisted `last_failure_signature` in TickState BEFORE Tick #1
        // to prove H1: a carried-over failure signature NEVER defeats Tier-0 `unchanged_state`!
        let (mut init_state, init_gen) = harness.snapshot_tick_state_with_gen().unwrap();
        init_state.needs.follow_through = 0.95;
        init_state.last_failure_signature =
            Some("abababababababababababababababababababababababababababababababab".to_owned());
        assert!(harness
            .apply_verified_tick_state_cas(init_gen, init_state)
            .unwrap());

        let cfg = TickRunnerConfig {
            workspace_root: ws.path().to_path_buf(),
            container_image: img,
            instance_scope: "test-decide-tick".to_owned(),
            timeout: Duration::from_secs(30),
            max_stdout_bytes: MAX_TICK_STATE_BYTES,
            decide_speak_v1: true,
            executor: None,
        };
        let t0: i64 = 1_766_500_000_000;
        let mut signals1 = TickContainerSignals::for_workspace_sensing(
            u64::try_from(t0).unwrap(),
            14,
            false,
            true,
        );
        signals1.run_all_exit_code = 1;
        signals1.failure_signature =
            "abababababababababababababababababababababababababababababababab".to_owned();

        // Tick #1: proposes -> runs full Decide-Execute-Speak -> writes repetition ring + feed + ledger + CAS state!
        let gen_before_1 = harness.current_tick_gen();
        let (bundle1, emitted1) = run_sealed_tick_and_ingest(
            &svc,
            &harness,
            &cfg,
            "qa-member",
            SessionPrivacy::StandardLocal,
            &signals1,
            t0,
        )
        .await
        .unwrap();
        assert!(
            matches!(bundle1.decision, TickDecision::Propose { .. }),
            "Tick #1 must propose from aging thread: {:?}",
            bundle1.decision
        );
        assert!(
            emitted1.is_some(),
            "H1: Tick #1 must emit via run_decide_execute_speak"
        );
        assert!(
            harness.current_tick_gen() > gen_before_1,
            "M2: Tick #1 must commit TickState via CAS"
        );
        let limits = crate::agents_decide::decide_retention_limits();
        let ring = store
            .load_repetition_ring("qa-member", "tasks", t0, limits)
            .unwrap();
        assert_eq!(
            ring.len(),
            1,
            "H1: production tick path MUST populate agent_repetition_ring"
        );
        let feed1 = store.feed("qa-member", None, None, 10).unwrap();
        assert!(
            feed1.iter().any(|f| f.kind == "decide.speak"),
            "H1: Decide-Then-Speak feed card must be persisted"
        );
        // r2-MED-2: Approved tick proposal ALSO dispatches a real R91 rhythm_tick run!
        let dispatched_runs_1 = store.runs("qa-member", None, None, 10).unwrap();
        assert_eq!(
            dispatched_runs_1.len(),
            1,
            "r2-MED-2: approved rhythm_tick proposal must still dispatch a real run"
        );
        assert_eq!(dispatched_runs_1[0].trigger, RHYTHM_TICK_TRIGGER);
        // Let Tick #1's dispatched R91 task complete naturally (proving full r2-MED-2 execution!)
        // and settle its outcome hook before resetting TickState for Tick #2.
        for _ in 0..100 {
            if let Some(r) = store.run("qa-member", &dispatched_runs_1[0].id).unwrap() {
                if !matches!(r.state.as_str(), "queued" | "running") {
                    break;
                }
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        tokio::time::sleep(Duration::from_millis(30)).await;
        let calls_after_1 = calls.load(std::sync::atomic::Ordering::SeqCst);
        assert!(calls_after_1 >= 2, "Tick #1 runs Tier 1 + Speak");

        // Tick #2: unchanged workspace, persisted `last_failure_signature` STILL present in state.
        // Force TickState so the tick runner proposes again on the exact same unchanged workspace hash,
        // proving H1 (`has_new_external_event == false`) suppresses via Tier-0 `unchanged_state` AND
        // M2 still commits TickState via CAS!
        let (_, gen2) = harness.snapshot_tick_state_with_gen().unwrap();
        let mut st2 = autorouter::tick::TickState::default();
        st2.needs.follow_through = 0.95;
        st2.last_failure_signature =
            Some("abababababababababababababababababababababababababababababababab".to_owned());
        assert!(harness.apply_verified_tick_state_cas(gen2, st2).unwrap());

        let t1 = t0 + 360_000;
        let mut signals2 = TickContainerSignals::for_workspace_sensing(
            u64::try_from(t1).unwrap(),
            14,
            false,
            true,
        );
        signals2.run_all_exit_code = 1;
        signals2.failure_signature =
            "abababababababababababababababababababababababababababababababab".to_owned();
        let gen_before_2 = harness.current_tick_gen();
        let (bundle2, emitted2) = run_sealed_tick_and_ingest(
            &svc,
            &harness,
            &cfg,
            "qa-member",
            SessionPrivacy::StandardLocal,
            &signals2,
            t1,
        )
        .await
        .unwrap();
        assert!(
            matches!(bundle2.decision, TickDecision::Propose { .. }),
            "Tick #2 should propose on cleared tick cooldown"
        );
        assert!(
            emitted2.is_none(),
            "H1: persisted last_failure_signature MUST NOT defeat Tier-0 unchanged_state suppression"
        );
        assert_eq!(
            calls.load(std::sync::atomic::Ordering::SeqCst),
            calls_after_1,
            "H1: Tick #2 suppressed at Tier 0 must make ZERO LLM calls"
        );
        assert!(
            harness.current_tick_gen() > gen_before_2,
            "M2: Tier-0 suppression MUST still commit TickState via CAS"
        );
        let events = store
            .decision_events("qa-member", Some("tasks"), t1, limits, 10)
            .unwrap();
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].suppressed_by.as_deref(), Some("unchanged_state"));
        assert_eq!(
            store.runs("qa-member", None, None, 10).unwrap().len(),
            1,
            "r2-MED-2: suppressed Tick #2 must NOT dispatch a second run"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn run_sealed_tick_with_phase_b_setback_preserves_state_cas_and_honors_owner_quiet_hours()
    {
        let Some(img) = require_local_python_digest() else {
            return;
        };
        let ws = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(ws.path().join("Wiki")).unwrap();
        std::fs::write(
            ws.path().join("Wiki/open-threads.md"),
            "- [ ] Review setback thread (updated 2026-12-01)\n",
        )
        .unwrap();

        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(server_agents::Store::open(dir.path()).unwrap());
        store
            .update_admin(|a| {
                a.enabled = true;
                a.task_tools_enabled = true;
                a.allowed_users = vec!["qa-member".to_owned()];
            })
            .unwrap();

        struct SetbackTickEngine;
        impl crate::agents_runner::Engine for SetbackTickEngine {
            fn models(&self) -> crate::agents_runner::BoxFut<'_, Option<Vec<serde_json::Value>>> {
                Box::pin(async {
                    Some(vec![serde_json::json!({
                        "id": "synth-model",
                        "status": { "value": "loaded" }
                    })])
                })
            }
            fn complete(
                &self,
                body: serde_json::Value,
                _timeout: Duration,
            ) -> crate::agents_runner::BoxFut<'_, Result<serde_json::Value, ()>> {
                let s = body.to_string();
                Box::pin(async move {
                    if s.contains("execution_receipt") {
                        Ok(serde_json::json!({
                            "model": "synth-model",
                            "usage": { "prompt_tokens": 15, "completion_tokens": 15 },
                            "choices": [{
                                "message": {
                                    "content": "{\"summary\":\"Action needed.\",\"claims\":[{\"move_index\":0,\"tool\":\"nonexistent_tool\",\"ok\":false,\"error_code\":\"task_tools_disabled\",\"pending_approval_id\":null}]}"
                                }
                            }]
                        }))
                    } else {
                        Ok(serde_json::json!({
                            "model": "synth-model",
                            "usage": { "prompt_tokens": 15, "completion_tokens": 20 },
                            "choices": [{
                                "message": {
                                    "content": "{\"decision\":\"run_tool_proposal\",\"moves\":[{\"tool\":\"nonexistent_tool\",\"args\":{}}],\"reason_code\":\"maintenance\",\"rationale\":\"Attempt tool move.\",\"urgency\":\"normal\"}"
                                }
                            }]
                        }))
                    }
                })
            }
        }

        let svc = Service::new(
            Arc::clone(&store),
            Some(Arc::new(SetbackTickEngine)),
            crate::agents_runner::Timing::default(),
            Arc::new(|| 0),
            None,
        );
        let harness = Arc::new(BrainHarnessState::new(true));
        svc.set_tick_harness(Arc::clone(&harness));

        let cfg = TickRunnerConfig {
            workspace_root: ws.path().to_path_buf(),
            container_image: img,
            instance_scope: "test-setback-cas".to_owned(),
            timeout: Duration::from_secs(30),
            max_stdout_bytes: MAX_TICK_STATE_BYTES,
            decide_speak_v1: true,
            executor: None,
        };
        let t0: i64 = 1_766_600_000_000;

        // 1. r2-LOW-4: Owner sets quiet hours to 5..8 -> tick at local_hour=6 MUST defer as quiet_hours!
        let mut set = store.settings("qa-member").unwrap();
        set.quiet_start_hour = 5;
        set.quiet_end_hour = 8;
        store.put_settings("qa-member", &set).unwrap();

        let (mut st_q, gen_q) = harness.snapshot_tick_state_with_gen().unwrap();
        st_q.needs.follow_through = 0.95;
        assert!(harness.apply_verified_tick_state_cas(gen_q, st_q).unwrap());
        let sig_q =
            TickContainerSignals::for_workspace_sensing(u64::try_from(t0).unwrap(), 6, false, true);
        let (_, emitted_q) = run_sealed_tick_and_ingest(
            &svc,
            &harness,
            &cfg,
            "qa-member",
            SessionPrivacy::StandardLocal,
            &sig_q,
            t0,
        )
        .await
        .unwrap();
        assert!(
            emitted_q.is_none(),
            "r2-LOW-4: local_hour=6 inside owner 5..8 must defer"
        );
        let limits = crate::agents_decide::decide_retention_limits();
        let evs = store
            .decision_events("qa-member", Some("tasks"), t0, limits, 5)
            .unwrap();
        assert_eq!(evs[0].suppressed_by.as_deref(), Some("quiet_hours"));

        // 2. r2-LOW-4 + r2-MED-1: Owner sets quiet hours to 23..6 -> local_hour=6 is NO LONGER quiet!
        //    Tier 1 picks `nonexistent_tool` -> Phase B fails (`had_setback == true`) ->
        //    TickState CAS MUST STILL SUCCEED (persisting bundle.state.last_world_state_hash) AND
        //    apply the Phase-B failure backoff onto the committed TickEngine state!
        set.quiet_start_hour = 23;
        set.quiet_end_hour = 6;
        store.put_settings("qa-member", &set).unwrap();

        let (mut st_b, gen_b) = harness.snapshot_tick_state_with_gen().unwrap();
        st_b.needs.follow_through = 0.95;
        st_b.last_world_state_hash = None;
        st_b.pending_proposal = None;
        st_b.action_history.clear();
        assert!(harness.apply_verified_tick_state_cas(gen_b, st_b).unwrap());

        let t1 = t0 + 600_000;
        let sig_b =
            TickContainerSignals::for_workspace_sensing(u64::try_from(t1).unwrap(), 6, false, true);
        let (bundle_b, emitted_b) = run_sealed_tick_and_ingest(
            &svc,
            &harness,
            &cfg,
            "qa-member",
            SessionPrivacy::StandardLocal,
            &sig_b,
            t1,
        )
        .await
        .unwrap();
        assert!(
            emitted_b.is_some(),
            "r2-LOW-4: local_hour=6 outside owner 23..6 must NOT defer"
        );
        let after_state = harness.snapshot_tick_state().unwrap();
        assert_eq!(
            after_state.last_world_state_hash, bundle_b.state.last_world_state_hash,
            "r2-MED-1: Phase-B setback MUST NOT lose bundle.state CAS!"
        );
        assert!(
            !after_state.family_failure_backoff.is_empty(),
            "r2-MED-1: deferred Phase-B setback MUST still be applied onto the committed TickState"
        );
    }
    #[tokio::test]
    async fn test_live_r2_high1_dual_flags_parked_tick_dispatches_no_run() {
        let img = match std::env::var("NOEVIA_TEST_TICK_IMAGE") {
            Ok(v) if !v.trim().is_empty() => v,
            _ => {
                let out = std::process::Command::new("docker")
                    .args([
                        "image",
                        "inspect",
                        "--format",
                        "{{index .RepoDigests 0}}",
                        "python:3-alpine",
                    ])
                    .output();
                match out {
                    Ok(o) if o.status.success() => {
                        let d = String::from_utf8_lossy(&o.stdout).trim().to_owned();
                        if d.contains("@sha256:") {
                            d
                        } else {
                            return;
                        }
                    }
                    _ => return,
                }
            }
        };
        struct DualFlagEngine {
            replies: std::sync::Mutex<std::collections::VecDeque<serde_json::Value>>,
        }
        impl crate::agents_runner::Engine for DualFlagEngine {
            fn models(&self) -> crate::agents_runner::BoxFut<'_, Option<Vec<serde_json::Value>>> {
                Box::pin(async {
                    Some(vec![serde_json::json!({
                        "id": "synth-model",
                        "status": { "value": "loaded" }
                    })])
                })
            }
            fn complete(
                &self,
                _body: serde_json::Value,
                _timeout: Duration,
            ) -> crate::agents_runner::BoxFut<'_, Result<serde_json::Value, ()>> {
                let next = self.replies.lock().unwrap().pop_front();
                Box::pin(async move { next.ok_or(()) })
            }
        }

        let ws = tempfile::tempdir().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(server_agents::Store::open(dir.path()).unwrap());
        store
            .update_admin(|a| {
                a.enabled = true;
                a.task_tools_enabled = true;
                a.allowed_users = vec!["qa-member".to_owned()];
            })
            .unwrap();

        let speak_json = serde_json::to_string(&serde_json::json!({
            "summary": "Synthetic note.",
            "claims": []
        }))
        .unwrap();
        let eng: Arc<dyn crate::agents_runner::Engine> = Arc::new(DualFlagEngine {
            replies: std::sync::Mutex::new(std::collections::VecDeque::from([
                serde_json::json!({
                    "model": "synth-model",
                    "usage": { "prompt_tokens": 20, "completion_tokens": 20 },
                    "choices": [{
                        "message": {
                            "content": "{\"decision\":\"notify_owner\",\"moves\":[],\"reason_code\":\"aging_thread\",\"rationale\":\"Synthetic thread waiting.\",\"urgency\":\"normal\"}"
                        }
                    }]
                }),
                serde_json::json!({
                    "model": "synth-model",
                    "usage": { "prompt_tokens": 20, "completion_tokens": 18 },
                    "choices": [{ "message": { "content": speak_json } }]
                }),
            ])),
        });
        let svc = Service::new(
            Arc::clone(&store),
            Some(eng),
            crate::agents_runner::Timing::default(),
            Arc::new(|| 0),
            None,
        );
        svc.set_attention_waiting_room_v1(true);
        svc.set_owner_tz(chrono_tz::America::New_York);
        let harness = Arc::new(BrainHarnessState::new(true));
        svc.set_tick_harness(Arc::clone(&harness));

        let (mut init_state, init_gen) = harness.snapshot_tick_state_with_gen().unwrap();
        init_state.needs.follow_through = 0.95;
        assert!(harness
            .apply_verified_tick_state_cas(init_gen, init_state)
            .unwrap());

        let cfg = TickRunnerConfig {
            workspace_root: ws.path().to_path_buf(),
            container_image: img,
            instance_scope: "test-r2-high1-dual".to_owned(),
            timeout: Duration::from_secs(30),
            max_stdout_bytes: MAX_TICK_STATE_BYTES,
            decide_speak_v1: true,
            executor: None,
        };

        // Daytime 11:00 EST with daily cap ALREADY FULL (3/3):
        // Phase-C NotifyOwner MUST park in agent_waiting_room AND agents_tick MUST dispatch ZERO runs!
        let t_day = chrono::DateTime::parse_from_rfc3339("2026-01-21T16:00:00Z")
            .unwrap()
            .timestamp_millis();
        for k in 0..3_i64 {
            store
                .record_proactive_delivery(
                    "qa-member",
                    "tasks",
                    "health_check",
                    &format!("full-cap-{k}"),
                    false,
                    true,
                    t_day - (4 + k) * 3_600_000,
                )
                .unwrap();
        }
        let signals = TickContainerSignals::for_workspace_sensing(
            u64::try_from(t_day).unwrap(),
            11,
            false,
            true,
        );
        let (bundle, emitted) = run_sealed_tick_and_ingest(
            &svc,
            &harness,
            &cfg,
            "qa-member",
            SessionPrivacy::StandardLocal,
            &signals,
            t_day,
        )
        .await
        .unwrap();
        assert!(matches!(bundle.decision, TickDecision::Propose { .. }));
        assert!(
            emitted.is_none(),
            "parked dual-flag tick must NOT emit feed or run_id"
        );
        assert!(
            store.runs("qa-member", None, None, 20).unwrap().is_empty(),
            "parked dual-flag tick must dispatch ZERO rhythm_tick runs"
        );
        let waiting = store
            .list_waiting_room_at("qa-member", "waiting", 20, Some(t_day))
            .unwrap();
        assert_eq!(waiting.len(), 1);
        assert_eq!(
            waiting[0].deferred_reason.as_deref(),
            Some("interruption_budget")
        );
    }

    #[test]
    fn executor_socket_and_token_validators_fail_closed() {
        for bad in [
            "",
            "relative/tick.sock",
            "/tmp/../etc/tick.sock",
            "/var/lib/noevia-diary/tick.sock",
            "/etc/tick.sock",
            "/tmp/bad\x00.sock",
        ] {
            assert!(validate_executor_socket_path(bad).is_err(), "bad={bad:?}");
        }
        assert_eq!(
            validate_executor_socket_path("/run/./tick-executor//tick.sock").unwrap(),
            PathBuf::from("/run/tick-executor/tick.sock")
        );

        let td = tempfile::tempdir().unwrap();
        let short = td.path().join("short.tok");
        std::fs::write(&short, "short").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::set_permissions(&short, std::fs::Permissions::from_mode(0o600)).unwrap();
        }
        assert!(read_executor_token_file(short.to_str().unwrap()).is_err());

        let good = td.path().join("good.tok");
        let secret = "k".repeat(48);
        std::fs::write(&good, format!("{secret}\n")).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            // World-readable (0644) token file must be rejected.
            std::fs::set_permissions(&good, std::fs::Permissions::from_mode(0o644)).unwrap();
            assert_eq!(
                read_executor_token_file(good.to_str().unwrap()).unwrap_err(),
                "insecure_executor_token_mode"
            );
            // Group-readable (0640) and owner-only (0600) are accepted.
            std::fs::set_permissions(&good, std::fs::Permissions::from_mode(0o640)).unwrap();
        }
        assert_eq!(
            read_executor_token_file(good.to_str().unwrap()).unwrap(),
            secret
        );

        // Forbidden system roots and non-ASCII tokens must be rejected.
        assert_eq!(
            read_executor_token_file("/etc/passwd").unwrap_err(),
            "invalid_executor_token_path"
        );
        let non_ascii = td.path().join("nonascii.tok");
        std::fs::write(&non_ascii, format!("{}é", "a".repeat(40))).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::set_permissions(&non_ascii, std::fs::Permissions::from_mode(0o600)).unwrap();
        }
        assert_eq!(
            read_executor_token_file(non_ascii.to_str().unwrap()).unwrap_err(),
            "invalid_executor_token_chars"
        );

        #[cfg(unix)]
        {
            let sym = td.path().join("sym.tok");
            std::os::unix::fs::symlink(&good, &sym).unwrap();
            assert!(read_executor_token_file(sym.to_str().unwrap()).is_err());
        }

        let cfg = TickExecutorClientConfig::new(PathBuf::from("/run/tick.sock"), secret.clone());
        assert!(!format!("{cfg:?}").contains(&secret));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn sealed_executor_unix_socket_round_trip_schema_and_guards() {
        use base64::Engine as _;
        let td = tempfile::tempdir().unwrap();
        let sock_path = td.path().join("tick.sock");
        let listener = tokio::net::UnixListener::bind(&sock_path).unwrap();
        let secret = "t".repeat(48);
        let expected_secret = secret.clone();

        let srv = tokio::spawn(async move {
            let mut handled = 0usize;
            while handled < 4 {
                let Ok((mut stream, _)) = listener.accept().await else {
                    break;
                };
                handled += 1;
                let mut buf = Vec::new();
                let _ = stream.read_to_end(&mut buf).await;
                let req: serde_json::Value = serde_json::from_slice(&buf).unwrap();
                let obj = req.as_object().unwrap();
                // Verify Rust client sends ONLY strict allowlisted keys (zero image/mount/code).
                assert_eq!(req["schema_version"], 1);
                for forbidden in [
                    "image", "mounts", "volumes", "args", "code", "script", "env",
                ] {
                    assert!(!obj.contains_key(forbidden), "forbidden key {forbidden}");
                }
                let op = req["op"].as_str().unwrap();
                let tok = req["token"].as_str().unwrap();
                let reply = if tok != expected_secret {
                    serde_json::json!({"ok": false, "error": "unauthorized"})
                } else if op == "sweep" {
                    assert_eq!(obj.len(), 3);
                    serde_json::json!({"ok": true, "removed": 2})
                } else {
                    assert_eq!(obj.len(), 6);
                    let stdin_s = req["stdin_json"].as_str().unwrap();
                    if stdin_s.contains("overflow") {
                        let big = base64::engine::general_purpose::STANDARD.encode(vec![b'x'; 512]);
                        serde_json::json!({"ok": true, "stdout_b64": big})
                    } else {
                        let ok =
                            base64::engine::general_purpose::STANDARD.encode(br#"{"status":"ok"}"#);
                        serde_json::json!({"ok": true, "stdout_b64": ok})
                    }
                };
                let mut out = serde_json::to_vec(&reply).unwrap();
                out.push(b'\n');
                let _ = stream.write_all(&out).await;
            }
        });

        let valid_img =
            "python@sha256:f45f653bdb4fe612ace86462b88f185fbcd54d2a000bff80be87fc09e1605732"
                .to_owned();
        let mut cfg = TickRunnerConfig::new(td.path().to_path_buf(), valid_img);
        cfg.max_stdout_bytes = 256;
        cfg.timeout = Duration::from_secs(2);
        cfg.executor = Some(TickExecutorClientConfig::new(
            sock_path.clone(),
            secret.clone(),
        ));

        // 1. run_tick happy path
        let out = execute_sealed_tick_container(&cfg, br#"{"hello":"world"}"#)
            .await
            .unwrap();
        assert_eq!(out, br#"{"status":"ok"}"#);

        // 2. sweep happy path
        let removed = sweep_via_sealed_executor(cfg.executor.as_ref().unwrap()).await;
        assert_eq!(removed, 2);

        // 3. stdout overflow rejected client-side even if server sent > max_stdout_bytes
        let err = execute_sealed_tick_container(&cfg, br#"{"overflow":true}"#)
            .await
            .unwrap_err();
        assert_eq!(err, TickDispatchError::InvalidProposal("stdout_overflow"));

        // 4. unauthorized token rejected fail-closed
        cfg.executor = Some(TickExecutorClientConfig::new(
            sock_path.clone(),
            "w".repeat(48),
        ));
        let err = execute_sealed_tick_container(&cfg, br#"{"a":1}"#)
            .await
            .unwrap_err();
        assert_eq!(
            err,
            TickDispatchError::InvalidProposal("executor_unauthorized")
        );

        let _ = srv.await;
    }
}
