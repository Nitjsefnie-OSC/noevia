//! Sealed worktree helper for unprivileged Code mode (`WEB_HARDENING_MODE=unprivileged`, #4317).
//!
//! Runs as a separate sidecar (`network_mode: none`, `read_only: true`, `cap_drop: [ALL]`,
//! `cap_add: [CHOWN, DAC_OVERRIDE, FOWNER]`, `no-new-privileges:true`, `user: 0:10001`).
//!
//! Security boundary:
//! - Listens ONLY on a configured Unix domain socket (never TCP), inside a canonical directory
//!   owned by the helper's euid with mode rejecting group-write and world bits (`mode & 0o027 == 0`),
//!   bound inside a private `0700` staging dir, chmodded, and atomically renamed into place
//!   (no process-global `umask()` mutation).
//! - ALWAYS enforces Linux `SO_PEERCRED` UID (and optional GID) via `nix::sys::socket::sockopt::PeerCredentials`,
//!   which accepts `pid == 0` across separate Docker container PID namespaces.
//! - Requires a shared printable-ASCII bearer token (32..=256 bytes, constant-time compare, stored
//!   in pre-sized `Zeroizing` buffers). Token file must be exact `0400` or `0440` with every path
//!   component walked via `openat(..., O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC)`.
//! - Shutdown unlinks the socket ONLY when `(st_dev, st_ino, uid)` still matches the bound socket.
//! - Narrow schema (`schema_version == 1`, `deny_unknown_fields`, max 8 KiB single JSON line)
//!   with exactly three operations: `chown_worktree`, `seal_git`, `cleanup_worktree`.
//! - Callers cannot supply paths, uid/gid targets, flags, or shell commands: every target is
//!   strictly keyed by canonical `8-4-4-4-12` lowercase UUID `run_id` and opened relative to the
//!   startup-pinned `root_fd` via `openat(..., O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC)`.

#![forbid(unsafe_code)]

use code_workspace::{chown_dir_fd, remove_child_dir_fd, seal_dir_fd, Ids};
use rustix::fd::OwnedFd;
use rustix::fs::{fstat, mkdirat, open, openat, statat, unlinkat, AtFlags, Dir, FileType, Mode, OFlags};
use rustix::io::Errno;
use serde::{Deserialize, Deserializer, Serialize};
use std::ffi::{OsStr, OsString};
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::net::Shutdown;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant, SystemTime};
use subtle::ConstantTimeEq;
use zeroize::Zeroizing;

pub const SCHEMA_VERSION: u32 = 1;
pub const MAX_REQUEST_BYTES: usize = 8 * 1024;
pub const MAX_PATH_BYTES: usize = 256;
pub const MIN_TOKEN_BYTES: usize = 32;
pub const MAX_TOKEN_BYTES: usize = 256;
pub const MAX_TOKEN_FILE_BYTES: u64 = 4_096;
pub const MAX_VALID_ID: u32 = 0xFFFF_FFFD;
pub const MAX_CONCURRENT_CONNS: usize = 4;
pub const IO_TIMEOUT: Duration = Duration::from_secs(5);
const ACCEPT_POLL: Duration = Duration::from_millis(25);
const HARNESS_HOME_DIR: &str = ".harness-home";

static BIND_SEQ: AtomicU64 = AtomicU64::new(0);

const FORBIDDEN_SYSTEM_ROOTS: &[&str] = &[
    "/etc", "/proc", "/sys", "/dev", "/boot", "/root", "/usr", "/bin", "/sbin", "/lib", "/lib64",
];

const DIARY_MARKERS: &[&str] = &[
    "/var/lib/noevia-diary",
    "/state/diary",
    "/backup-src/diary",
    "noevia-diary",
    "noevia_diary",
    "diary-reader",
    "diary_ro",
    "diary.db",
    "/api/diary",
];

/// String wrapper that deserializes directly into `Zeroizing<String>` so parse errors on later
/// fields or trailing data always wipe the token from heap memory (#4325 L4).
struct ZeroizingString(Zeroizing<String>);

impl<'de> Deserialize<'de> for ZeroizingString {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        String::deserialize(deserializer).map(|s| Self(Zeroizing::new(s)))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HelperError {
    pub code: &'static str,
}

impl HelperError {
    pub const fn new(code: &'static str) -> Self {
        Self { code }
    }
}

impl std::fmt::Display for HelperError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.code)
    }
}

impl std::error::Error for HelperError {}

#[derive(Clone)]
pub struct HelperConfig {
    pub socket_path: PathBuf,
    pub socket_mode: u32,
    pub peer_uid: Option<u32>,
    pub peer_gid: Option<u32>,
    token: Zeroizing<Vec<u8>>,
    pub workspace_root: PathBuf,
    pub sandbox_ids: Ids,
    pub web_ids: Ids,
}

impl std::fmt::Debug for HelperConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HelperConfig")
            .field("socket_path", &self.socket_path)
            .field("socket_mode", &format_args!("{:04o}", self.socket_mode))
            .field("peer_uid", &self.peer_uid)
            .field("peer_gid", &self.peer_gid)
            .field("token", &"[REDACTED]")
            .field("workspace_root", &self.workspace_root)
            .field("sandbox_ids", &self.sandbox_ids)
            .field("web_ids", &self.web_ids)
            .finish()
    }
}

impl HelperConfig {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        socket_path: PathBuf,
        socket_mode: u32,
        peer_uid: Option<u32>,
        token: Zeroizing<String>,
        workspace_root: PathBuf,
        sandbox_ids: Ids,
        web_ids: Ids,
    ) -> Result<Self, HelperError> {
        Self::new_with_peer_gid(
            socket_path,
            socket_mode,
            peer_uid,
            None,
            token,
            workspace_root,
            sandbox_ids,
            web_ids,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn new_with_peer_gid(
        socket_path: PathBuf,
        socket_mode: u32,
        peer_uid: Option<u32>,
        peer_gid: Option<u32>,
        token: Zeroizing<String>,
        workspace_root: PathBuf,
        sandbox_ids: Ids,
        web_ids: Ids,
    ) -> Result<Self, HelperError> {
        let socket_path = validate_safe_abs_path(
            socket_path
                .to_str()
                .ok_or(HelperError::new("invalid_socket_path"))?,
            "invalid_socket_path",
        )?;
        if socket_mode != 0o600 && socket_mode != 0o660 {
            return Err(HelperError::new("invalid_socket_mode"));
        }
        if let Some(uid) = peer_uid {
            if uid > MAX_VALID_ID {
                return Err(HelperError::new("invalid_peer_uid"));
            }
        }
        if let Some(gid) = peer_gid {
            if gid > MAX_VALID_ID {
                return Err(HelperError::new("invalid_peer_gid"));
            }
        }
        validate_token_str(token.as_str())?;
        let workspace_root = validate_safe_abs_path(
            workspace_root
                .to_str()
                .ok_or(HelperError::new("invalid_workspace_root"))?,
            "invalid_workspace_root",
        )?;
        validate_nonzero_ids(sandbox_ids, "invalid_sandbox_ids")?;
        validate_nonzero_ids(web_ids, "invalid_web_ids")?;
        let mut tok_bytes = Zeroizing::new(Vec::with_capacity(token.len()));
        tok_bytes.extend_from_slice(token.as_bytes());
        Ok(Self {
            socket_path,
            socket_mode,
            peer_uid,
            peer_gid,
            token: tok_bytes,
            workspace_root,
            sandbox_ids,
            web_ids,
        })
    }

    pub fn from_env() -> Result<Self, HelperError> {
        Self::from_lookup(|name| std::env::var(name).ok())
    }

    pub fn from_lookup<F>(get: F) -> Result<Self, HelperError>
    where
        F: Fn(&str) -> Option<String>,
    {
        let sock = lookup_required(&get, "WORKTREE_HELPER_SOCKET", "missing_socket_path")?;
        let mode_raw = get("WORKTREE_HELPER_SOCKET_MODE").unwrap_or_else(|| "0660".to_string());
        let socket_mode = parse_socket_mode(&mode_raw)?;
        // M1 (#4325): WORKTREE_HELPER_PEER_UID is REQUIRED (unset, empty, or blank fails closed).
        let peer_raw = lookup_required(&get, "WORKTREE_HELPER_PEER_UID", "missing_peer_uid")?;
        let peer_uid = Some(parse_u32_strict(&peer_raw, "invalid_peer_uid")?);
        let peer_gid = match get("WORKTREE_HELPER_PEER_GID") {
            Some(v) if !v.trim().is_empty() => Some(parse_u32_strict(&v, "invalid_peer_gid")?),
            _ => None,
        };
        let token_file = lookup_required(&get, "WORKTREE_HELPER_TOKEN_FILE", "missing_token_file")?;
        let token = read_token_file(&token_file)?;
        let root_raw = lookup_required(&get, "WORKTREE_HELPER_ROOT", "missing_workspace_root")?;
        let sandbox_uid = parse_lookup_u32_default(
            &get,
            "WORKTREE_HELPER_SANDBOX_UID",
            1000,
            "invalid_sandbox_ids",
        )?;
        let sandbox_gid = parse_lookup_u32_default(
            &get,
            "WORKTREE_HELPER_SANDBOX_GID",
            1000,
            "invalid_sandbox_ids",
        )?;
        let web_uid =
            parse_lookup_u32_default(&get, "WORKTREE_HELPER_WEB_UID", 10001, "invalid_web_ids")?;
        let web_gid =
            parse_lookup_u32_default(&get, "WORKTREE_HELPER_WEB_GID", 10001, "invalid_web_ids")?;
        Self::new_with_peer_gid(
            PathBuf::from(sock),
            socket_mode,
            peer_uid,
            peer_gid,
            token,
            PathBuf::from(root_raw),
            Ids {
                uid: sandbox_uid,
                gid: sandbox_gid,
            },
            Ids {
                uid: web_uid,
                gid: web_gid,
            },
        )
    }

    pub fn token_matches(&self, candidate: &str) -> bool {
        let cand = candidate.as_bytes();
        if cand.len() != self.token.len() {
            return false;
        }
        bool::from(cand.ct_eq(self.token.as_slice()))
    }
}

fn lookup_required<F>(get: &F, name: &str, code: &'static str) -> Result<String, HelperError>
where
    F: Fn(&str) -> Option<String>,
{
    let val = get(name).ok_or(HelperError::new(code))?;
    if val.trim().is_empty() {
        return Err(HelperError::new(code));
    }
    Ok(val)
}

fn parse_socket_mode(raw: &str) -> Result<u32, HelperError> {
    match raw {
        "0600" | "600" => Ok(0o600),
        "0660" | "660" => Ok(0o660),
        _ => Err(HelperError::new("invalid_socket_mode")),
    }
}

fn parse_u32_strict(raw: &str, code: &'static str) -> Result<u32, HelperError> {
    if raw.is_empty() || !raw.bytes().all(|b| b.is_ascii_digit()) {
        return Err(HelperError::new(code));
    }
    let val: u32 = raw.parse().map_err(|_| HelperError::new(code))?;
    if val > MAX_VALID_ID {
        return Err(HelperError::new(code));
    }
    Ok(val)
}

fn parse_lookup_u32_default<F>(
    get: &F,
    name: &str,
    default: u32,
    code: &'static str,
) -> Result<u32, HelperError>
where
    F: Fn(&str) -> Option<String>,
{
    match get(name) {
        Some(v) if !v.is_empty() => parse_u32_strict(&v, code),
        _ => Ok(default),
    }
}

fn validate_nonzero_ids(ids: Ids, code: &'static str) -> Result<(), HelperError> {
    if ids.uid == 0 || ids.gid == 0 || ids.uid > MAX_VALID_ID || ids.gid > MAX_VALID_ID {
        return Err(HelperError::new(code));
    }
    Ok(())
}

fn has_control_chars(s: &str) -> bool {
    s.bytes().any(|b| b < 0x20 || b == 0x7F)
}

fn touches_diary(s: &str) -> bool {
    let lower = s.to_ascii_lowercase();
    DIARY_MARKERS.iter().any(|m| lower.contains(m))
}

fn is_forbidden_system_root(norm: &str) -> bool {
    if norm == "/" {
        return true;
    }
    FORBIDDEN_SYSTEM_ROOTS
        .iter()
        .any(|root| norm == *root || norm.starts_with(&format!("{root}/")))
}

pub fn validate_safe_abs_path(raw: &str, err_code: &'static str) -> Result<PathBuf, HelperError> {
    if raw.is_empty()
        || raw.len() > MAX_PATH_BYTES
        || !raw.starts_with('/')
        || has_control_chars(raw)
        || touches_diary(raw)
    {
        return Err(HelperError::new(err_code));
    }
    let mut norm = PathBuf::new();
    for comp in Path::new(raw).components() {
        match comp {
            Component::RootDir => norm.push("/"),
            Component::CurDir => {}
            Component::ParentDir | Component::Prefix(_) => return Err(HelperError::new(err_code)),
            Component::Normal(seg) => {
                let s = seg.to_str().ok_or(HelperError::new(err_code))?;
                if s.is_empty() || has_control_chars(s) || touches_diary(s) {
                    return Err(HelperError::new(err_code));
                }
                norm.push(s);
            }
        }
    }
    let norm_str = norm.to_str().ok_or(HelperError::new(err_code))?;
    if is_forbidden_system_root(norm_str) || touches_diary(norm_str) {
        return Err(HelperError::new(err_code));
    }
    Ok(norm)
}

pub fn validate_token_str(token: &str) -> Result<(), HelperError> {
    if !(MIN_TOKEN_BYTES..=MAX_TOKEN_BYTES).contains(&token.len()) {
        return Err(HelperError::new("weak_token"));
    }
    if !token.bytes().all(|b| (0x21..=0x7E).contains(&b)) {
        return Err(HelperError::new("invalid_token"));
    }
    Ok(())
}

/// Strict canonical lowercase `8-4-4-4-12` UUID check (#4325 L4).
pub fn validate_run_id(id: &str) -> Result<(), HelperError> {
    let bytes = id.as_bytes();
    if bytes.len() != 36 {
        return Err(HelperError::new("invalid_run_id"));
    }
    for (i, &b) in bytes.iter().enumerate() {
        let is_dash = matches!(i, 8 | 13 | 18 | 23);
        if is_dash {
            if b != b'-' {
                return Err(HelperError::new("invalid_run_id"));
            }
        } else if !(b.is_ascii_digit() || (b'a'..=b'f').contains(&b)) {
            return Err(HelperError::new("invalid_run_id"));
        }
    }
    Ok(())
}

fn open_nofollow_walk(path: &Path) -> Result<OwnedFd, HelperError> {
    let mut comps: Vec<&std::ffi::OsStr> = Vec::new();
    for c in path.components() {
        match c {
            Component::RootDir => {}
            Component::Normal(seg) => comps.push(seg),
            _ => return Err(HelperError::new("invalid_token_path")),
        }
    }
    let Some((leaf, parents)) = comps.split_last() else {
        return Err(HelperError::new("invalid_token_path"));
    };
    let mut dir_fd = open(
        "/",
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(|_| HelperError::new("unreadable_token_file"))?;
    for seg in parents {
        dir_fd = openat(
            &dir_fd,
            *seg,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .map_err(|_| HelperError::new("unreadable_token_file"))?;
    }
    openat(
        &dir_fd,
        *leaf,
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK,
        Mode::empty(),
    )
    .map_err(|_| HelperError::new("unreadable_token_file"))
}

pub fn read_token_file(raw_path: &str) -> Result<Zeroizing<String>, HelperError> {
    let path = validate_safe_abs_path(raw_path, "invalid_token_path")?;
    let fd = open_nofollow_walk(&path)?;
    let st = fstat(&fd).map_err(|_| HelperError::new("unreadable_token_file"))?;
    if FileType::from_raw_mode(st.st_mode) != FileType::RegularFile {
        return Err(HelperError::new("invalid_token_file_type"));
    }
    // M3 (#4325): exact 0400 or 0440 only (no group-write, no world bits, no setuid/setgid/sticky).
    let mode = st.st_mode & 0o7777;
    if mode != 0o400 && mode != 0o440 {
        return Err(HelperError::new("insecure_token_mode"));
    }
    let size = u64::try_from(st.st_size).map_err(|_| HelperError::new("invalid_token_size"))?;
    if size > MAX_TOKEN_FILE_BYTES {
        return Err(HelperError::new("token_file_too_large"));
    }
    let cap = usize::try_from(size)
        .unwrap_or(MAX_TOKEN_FILE_BYTES as usize)
        .saturating_add(1);
    let file = File::from(fd);
    let mut buf = Zeroizing::new(Vec::with_capacity(cap));
    file.take(MAX_TOKEN_FILE_BYTES + 1)
        .read_to_end(&mut buf)
        .map_err(|_| HelperError::new("unreadable_token_file"))?;
    if (buf.len() as u64) > MAX_TOKEN_FILE_BYTES {
        return Err(HelperError::new("token_file_too_large"));
    }
    let text = std::str::from_utf8(buf.as_slice()).map_err(|_| HelperError::new("invalid_token"))?;
    let trimmed = text
        .strip_suffix("\r\n")
        .or_else(|| text.strip_suffix('\n'))
        .unwrap_or(text);
    validate_token_str(trimmed)?;
    Ok(Zeroizing::new(trimmed.to_string()))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TargetKind {
    Tree,
    Home,
    #[default]
    Both,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SealScope {
    #[default]
    Tree,
    Git,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawRequest {
    schema_version: u32,
    op: String,
    token: ZeroizingString,
    run_id: String,
    #[serde(default)]
    target: Option<TargetKind>,
    #[serde(default)]
    scope: Option<SealScope>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Operation {
    ChownWorktree { run_id: String, target: TargetKind },
    SealGit { run_id: String, scope: SealScope },
    CleanupWorktree { run_id: String, target: TargetKind },
}

#[derive(Debug, Serialize)]
pub struct Response {
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub op: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub run_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub touched: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<&'static str>,
}

impl Response {
    fn ok(op: &'static str, run_id: String, touched: u32) -> Self {
        Self {
            ok: true,
            op: Some(op),
            run_id: Some(run_id),
            touched: Some(touched),
            error: None,
        }
    }

    fn err(code: &'static str) -> Self {
        Self {
            ok: false,
            op: None,
            run_id: None,
            touched: None,
            error: Some(code),
        }
    }
}

pub fn parse_and_auth_request(
    raw_line: &[u8],
    cfg: &HelperConfig,
) -> Result<Operation, HelperError> {
    if raw_line.is_empty() || raw_line.len() > MAX_REQUEST_BYTES {
        return Err(HelperError::new("invalid_request_size"));
    }
    let text = std::str::from_utf8(raw_line).map_err(|_| HelperError::new("invalid_utf8"))?;
    let mut de = serde_json::Deserializer::from_str(text);
    let raw = RawRequest::deserialize(&mut de).map_err(|_| HelperError::new("invalid_request"))?;
    de.end().map_err(|_| HelperError::new("trailing_data"))?;

    if raw.schema_version != SCHEMA_VERSION {
        return Err(HelperError::new("unsupported_schema_version"));
    }
    if !cfg.token_matches(raw.token.0.as_str()) {
        return Err(HelperError::new("unauthorized"));
    }
    validate_run_id(&raw.run_id)?;

    match raw.op.as_str() {
        "chown_worktree" => {
            if raw.scope.is_some() {
                return Err(HelperError::new("unexpected_field"));
            }
            Ok(Operation::ChownWorktree {
                run_id: raw.run_id,
                target: raw.target.unwrap_or(TargetKind::Both),
            })
        }
        "seal_git" => {
            if raw.target.is_some() {
                return Err(HelperError::new("unexpected_field"));
            }
            Ok(Operation::SealGit {
                run_id: raw.run_id,
                scope: raw.scope.unwrap_or(SealScope::Tree),
            })
        }
        "cleanup_worktree" => {
            if raw.scope.is_some() {
                return Err(HelperError::new("unexpected_field"));
            }
            Ok(Operation::CleanupWorktree {
                run_id: raw.run_id,
                target: raw.target.unwrap_or(TargetKind::Both),
            })
        }
        _ => Err(HelperError::new("unsupported_op")),
    }
}

/// Pinned helper runtime holding `root_fd` opened with `O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC`.
pub struct WorktreeHelper {
    cfg: HelperConfig,
    root_fd: OwnedFd,
}

impl WorktreeHelper {
    pub fn open(cfg: HelperConfig) -> Result<Self, HelperError> {
        let real =
            fs::canonicalize(&cfg.workspace_root).map_err(|_| HelperError::new("root_missing"))?;
        if real != cfg.workspace_root {
            return Err(HelperError::new("root_is_alias"));
        }
        let meta = fs::symlink_metadata(&cfg.workspace_root)
            .map_err(|_| HelperError::new("root_missing"))?;
        if !meta.file_type().is_dir() {
            return Err(HelperError::new("root_not_directory"));
        }
        let root_fd = open(
            &cfg.workspace_root,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .map_err(|_| HelperError::new("root_open_failed"))?;
        let st = fstat(&root_fd).map_err(|_| HelperError::new("root_open_failed"))?;
        if st.st_dev != meta.dev() || st.st_ino != meta.ino() {
            return Err(HelperError::new("root_replaced"));
        }
        Ok(Self { cfg, root_fd })
    }

    pub fn config(&self) -> &HelperConfig {
        &self.cfg
    }

    pub fn handle_raw(&self, raw_line: &[u8]) -> Response {
        let op = match parse_and_auth_request(raw_line, &self.cfg) {
            Ok(op) => op,
            Err(e) => return Response::err(e.code),
        };
        match self.execute(&op) {
            Ok(resp) => resp,
            Err(e) => Response::err(e.code),
        }
    }

    fn open_child_dir(parent: &OwnedFd, name: &str) -> Result<Option<OwnedFd>, HelperError> {
        match openat(
            parent,
            name,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        ) {
            Ok(fd) => Ok(Some(fd)),
            Err(Errno::NOENT) => Ok(None),
            Err(Errno::LOOP | Errno::NOTDIR) => Err(HelperError::new("symlink_or_not_dir")),
            Err(_) => Err(HelperError::new("open_failed")),
        }
    }

    fn execute(&self, op: &Operation) -> Result<Response, HelperError> {
        match op {
            Operation::ChownWorktree { run_id, target } => {
                let mut touched: u32 = 0;
                if matches!(target, TargetKind::Tree | TargetKind::Both) {
                    if let Some(tree_fd) = Self::open_child_dir(&self.root_fd, run_id)? {
                        chown_dir_fd(&tree_fd, run_id, self.cfg.sandbox_ids)
                            .map_err(|_| HelperError::new("chown_failed"))?;
                        touched += 1;
                    } else if matches!(target, TargetKind::Tree) {
                        return Err(HelperError::new("not_found"));
                    }
                }
                if matches!(target, TargetKind::Home | TargetKind::Both) {
                    if let Some(home_root) =
                        Self::open_child_dir(&self.root_fd, HARNESS_HOME_DIR)?
                    {
                        if let Some(home_fd) = Self::open_child_dir(&home_root, run_id)? {
                            chown_dir_fd(&home_fd, run_id, self.cfg.sandbox_ids)
                                .map_err(|_| HelperError::new("chown_failed"))?;
                            touched += 1;
                        } else if matches!(target, TargetKind::Home) {
                            return Err(HelperError::new("not_found"));
                        }
                    } else if matches!(target, TargetKind::Home) {
                        return Err(HelperError::new("not_found"));
                    }
                }
                if touched == 0 {
                    return Err(HelperError::new("not_found"));
                }
                Ok(Response::ok("chown_worktree", run_id.clone(), touched))
            }
            Operation::SealGit { run_id, scope } => {
                let Some(tree_fd) = Self::open_child_dir(&self.root_fd, run_id)? else {
                    return Err(HelperError::new("not_found"));
                };
                match scope {
                    SealScope::Tree => {
                        seal_dir_fd(&tree_fd, run_id, self.cfg.web_ids)
                            .map_err(|_| HelperError::new("seal_failed"))?;
                    }
                    SealScope::Git => {
                        let Some(git_fd) = Self::open_child_dir(&tree_fd, ".git")? else {
                            return Err(HelperError::new("git_not_found"));
                        };
                        seal_dir_fd(&git_fd, ".git", self.cfg.web_ids)
                            .map_err(|_| HelperError::new("seal_failed"))?;
                    }
                }
                Ok(Response::ok("seal_git", run_id.clone(), 1))
            }
            Operation::CleanupWorktree { run_id, target } => {
                let mut touched: u32 = 0;
                if matches!(target, TargetKind::Tree | TargetKind::Both) {
                    let removed = remove_child_dir_fd(&self.root_fd, run_id)
                        .map_err(map_cleanup_error)?;
                    if removed {
                        touched += 1;
                    }
                }
                if matches!(target, TargetKind::Home | TargetKind::Both) {
                    if let Some(home_root) =
                        Self::open_child_dir(&self.root_fd, HARNESS_HOME_DIR)?
                    {
                        let removed = remove_child_dir_fd(&home_root, run_id)
                            .map_err(map_cleanup_error)?;
                        if removed {
                            touched += 1;
                        }
                    }
                }
                Ok(Response::ok("cleanup_worktree", run_id.clone(), touched))
            }
        }
    }
}

fn map_cleanup_error(err: io::Error) -> HelperError {
    if err.kind() == io::ErrorKind::InvalidInput {
        HelperError::new("symlink_or_not_dir")
    } else {
        HelperError::new("cleanup_failed")
    }
}

/// Bound Unix listener plus the exact `(parent_fd, leaf, dev, ino, uid)` identity recorded at bind
/// time so shutdown only unlinks the socket this listener actually created (#4325 M2).
pub struct BoundSocket {
    pub listener: UnixListener,
    parent_fd: OwnedFd,
    leaf: OsString,
    dev: u64,
    ino: u64,
    uid: u32,
}

impl BoundSocket {
    pub fn dev(&self) -> u64 {
        self.dev
    }

    pub fn ino(&self) -> u64 {
        self.ino
    }

    /// Unlink the socket path only if it is still a socket matching `(dev, ino, uid)`.
    pub fn unlink_if_same(&self) {
        if let Ok(st) = statat(&self.parent_fd, self.leaf.as_os_str(), AtFlags::SYMLINK_NOFOLLOW) {
            if FileType::from_raw_mode(st.st_mode) == FileType::Socket
                && st.st_dev == self.dev
                && st.st_ino == self.ino
                && st.st_uid == self.uid
            {
                let _ = unlinkat(&self.parent_fd, self.leaf.as_os_str(), AtFlags::empty());
            }
        }
    }
}

/// Binds the helper Unix socket WITHOUT touching process-global `umask()` (#4325 L3):
/// creates a private `0700` staging directory inside `parent`, binds the socket there, sets its
/// exact mode (`0600`/`0660`), atomically renames it to `cfg.socket_path`, and removes the staging
/// directory.
fn random_stage_suffix() -> u64 {
    let seq = BIND_SEQ.fetch_add(1, Ordering::Relaxed);
    let mut buf = [0u8; 8];
    if let Ok(mut f) = File::open("/dev/urandom") {
        if f.read_exact(&mut buf).is_ok() {
            return u64::from_ne_bytes(buf);
        }
    }
    let nanos = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0u64, |d| d.as_nanos() as u64);
    nanos ^ (u64::from(std::process::id()) << 32) ^ seq.wrapping_mul(0x9e37_79b9_7f4a_7c15)
}

/// Safely removes stale `.bind-*` staging directories owned by `self_uid` inside `parent_fd`,
/// checking `(type, dev, ino, uid)` before unlink and never following symlinks (L1).
fn cleanup_stale_bind_dirs(parent_fd: &OwnedFd, self_uid: u32) {
    let Ok(iter_fd) = openat(
        parent_fd,
        ".",
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    ) else {
        return;
    };
    let Ok(mut dir) = Dir::read_from(&iter_fd) else {
        return;
    };
    let mut candidates: Vec<OsString> = Vec::new();
    while let Some(Ok(entry)) = dir.next() {
        let name = OsStr::from_bytes(entry.file_name().to_bytes());
        if name.as_bytes().starts_with(b".bind-") {
            candidates.push(name.to_owned());
        }
    }
    drop(dir);
    drop(iter_fd);

    for name in candidates {
        let Ok(st) = statat(parent_fd, name.as_os_str(), AtFlags::SYMLINK_NOFOLLOW) else {
            continue;
        };
        if FileType::from_raw_mode(st.st_mode) != FileType::Directory || st.st_uid != self_uid {
            continue;
        }
        let Ok(d_fd) = openat(
            parent_fd,
            name.as_os_str(),
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        ) else {
            continue;
        };
        let Ok(d_st) = fstat(&d_fd) else {
            continue;
        };
        if FileType::from_raw_mode(d_st.st_mode) != FileType::Directory
            || d_st.st_dev != st.st_dev
            || d_st.st_ino != st.st_ino
            || d_st.st_uid != self_uid
        {
            continue;
        }
        if let Ok(s_st) = statat(&d_fd, "s", AtFlags::SYMLINK_NOFOLLOW) {
            if FileType::from_raw_mode(s_st.st_mode) == FileType::Socket && s_st.st_uid == self_uid
            {
                let _ = unlinkat(&d_fd, "s", AtFlags::empty());
            }
        }
        drop(d_fd);
        if let Ok(now) = statat(parent_fd, name.as_os_str(), AtFlags::SYMLINK_NOFOLLOW) {
            if FileType::from_raw_mode(now.st_mode) == FileType::Directory
                && now.st_dev == d_st.st_dev
                && now.st_ino == d_st.st_ino
                && now.st_uid == self_uid
            {
                let _ = unlinkat(parent_fd, name.as_os_str(), AtFlags::REMOVEDIR);
            }
        }
    }
}

pub fn bind_listener(cfg: &HelperConfig) -> Result<BoundSocket, HelperError> {
    let parent = cfg
        .socket_path
        .parent()
        .ok_or(HelperError::new("invalid_socket_path"))?;
    let leaf = cfg
        .socket_path
        .file_name()
        .ok_or(HelperError::new("invalid_socket_path"))?
        .to_owned();
    let real_parent =
        fs::canonicalize(parent).map_err(|_| HelperError::new("socket_parent_missing"))?;
    if real_parent != parent {
        return Err(HelperError::new("socket_parent_alias"));
    }
    let parent_meta =
        fs::symlink_metadata(parent).map_err(|_| HelperError::new("socket_parent_missing"))?;
    if !parent_meta.file_type().is_dir() {
        return Err(HelperError::new("socket_parent_not_dir"));
    }
    let self_uid = rustix::process::geteuid().as_raw();
    // M1 (#4325): socket parent must be owned by helper euid and reject group-write / world bits
    // (permits 0:10001 0750 or 0700; rejects 0770, 0755, 0777, foreign owner).
    if parent_meta.uid() != self_uid || (parent_meta.mode() & 0o027) != 0 {
        return Err(HelperError::new("socket_parent_insecure"));
    }
    let parent_fd = open(
        parent,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(|_| HelperError::new("socket_parent_open_failed"))?;
    let p_st = fstat(&parent_fd).map_err(|_| HelperError::new("socket_parent_open_failed"))?;
    if p_st.st_dev != parent_meta.dev() || p_st.st_ino != parent_meta.ino() {
        return Err(HelperError::new("socket_parent_replaced"));
    }
    match statat(&parent_fd, leaf.as_os_str(), AtFlags::SYMLINK_NOFOLLOW) {
        Ok(m) => {
            if FileType::from_raw_mode(m.st_mode) != FileType::Socket
                || m.st_uid != self_uid
                || m.st_nlink != 1
            {
                return Err(HelperError::new("stale_socket_unsafe"));
            }
        }
        Err(Errno::NOENT) => {}
        Err(_) => return Err(HelperError::new("stale_socket_check_failed")),
    }

    // Clean up any stale `.bind-*` staging dirs owned by our euid before creating a new one (L1).
    cleanup_stale_bind_dirs(&parent_fd, self_uid);

    // Bind in a private 0700 staging directory with a pid + random suffix to avoid both
    // process-wide umask() races (#4325 L3) and post-SIGKILL name collisions (L1).
    let mut stage_name = String::new();
    let mut created = false;
    for _ in 0..8 {
        let candidate = format!(".bind-{}-{:016x}", std::process::id(), random_stage_suffix());
        match mkdirat(&parent_fd, candidate.as_str(), Mode::from_raw_mode(0o700)) {
            Ok(()) => {
                stage_name = candidate;
                created = true;
                break;
            }
            Err(Errno::EXIST) => continue,
            Err(_) => return Err(HelperError::new("socket_stage_failed")),
        }
    }
    if !created {
        return Err(HelperError::new("socket_stage_failed"));
    }
    let stage_dir = parent.join(&stage_name);
    let stage_sock = stage_dir.join("s");
    let bind_res = (|| -> Result<(UnixListener, u64, u64), HelperError> {
        let listener =
            UnixListener::bind(&stage_sock).map_err(|_| HelperError::new("socket_bind_failed"))?;
        fs::set_permissions(&stage_sock, fs::Permissions::from_mode(cfg.socket_mode))
            .map_err(|_| HelperError::new("socket_chmod_failed"))?;
        let st = fs::symlink_metadata(&stage_sock)
            .map_err(|_| HelperError::new("socket_stat_failed"))?;
        fs::rename(&stage_sock, &cfg.socket_path)
            .map_err(|_| HelperError::new("socket_rename_failed"))?;
        listener
            .set_nonblocking(true)
            .map_err(|_| HelperError::new("socket_setup_failed"))?;
        Ok((listener, st.dev(), st.ino()))
    })();
    let _ = fs::remove_file(&stage_sock);
    let _ = fs::remove_dir(&stage_dir);
    let (listener, dev, ino) = bind_res?;
    Ok(BoundSocket {
        listener,
        parent_fd,
        leaf,
        dev,
        ino,
        uid: self_uid,
    })
}

/// Checks Linux `SO_PEERCRED` using `nix::sys::socket::sockopt::PeerCredentials`, which accepts
/// `pid == 0` across separate Docker container PID namespaces and validates `uid` (and optional
/// `gid`) only (#4325 H1).
#[cfg(target_os = "linux")]
pub fn check_peer_cred(
    stream: &UnixStream,
    expected_uid: Option<u32>,
    expected_gid: Option<u32>,
) -> Result<(), HelperError> {
    let cred = nix::sys::socket::getsockopt(stream, nix::sys::socket::sockopt::PeerCredentials)
        .map_err(|_| HelperError::new("peercred_failed"))?;
    if let Some(uid) = expected_uid {
        if cred.uid() != uid {
            return Err(HelperError::new("peer_uid_mismatch"));
        }
    }
    if let Some(gid) = expected_gid {
        if cred.gid() != gid {
            return Err(HelperError::new("peer_gid_mismatch"));
        }
    }
    Ok(())
}

#[cfg(not(target_os = "linux"))]
pub fn check_peer_cred(
    _stream: &UnixStream,
    _expected_uid: Option<u32>,
    _expected_gid: Option<u32>,
) -> Result<(), HelperError> {
    Err(HelperError::new("peercred_unsupported"))
}

struct ActiveConnGuard(Arc<AtomicUsize>);
impl Drop for ActiveConnGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

fn read_single_line(stream: &mut UnixStream) -> Result<Zeroizing<Vec<u8>>, HelperError> {
    let _ = stream.set_read_timeout(Some(IO_TIMEOUT));
    let _ = stream.set_nonblocking(false);
    let deadline = Instant::now() + IO_TIMEOUT;
    // Pre-size to MAX_REQUEST_BYTES so token bytes never reallocate into freed heap chunks (L4).
    let mut buf = Zeroizing::new(Vec::with_capacity(MAX_REQUEST_BYTES));
    let mut byte = [0u8; 1];
    loop {
        if Instant::now() >= deadline {
            return Err(HelperError::new("read_timeout"));
        }
        match stream.read(&mut byte) {
            Ok(0) => return Err(HelperError::new("incomplete_request")),
            Ok(_) => {
                if let Some(&b) = byte.first() {
                    if b == b'\n' {
                        return Ok(buf);
                    }
                    if buf.len() >= MAX_REQUEST_BYTES {
                        return Err(HelperError::new("invalid_request_size"));
                    }
                    buf.push(b);
                }
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => return Err(HelperError::new("read_failed")),
        }
    }
}

fn write_response(stream: &mut UnixStream, resp: &Response) {
    let _ = stream.set_write_timeout(Some(IO_TIMEOUT));
    if let Ok(mut encoded) = serde_json::to_vec(resp) {
        encoded.push(b'\n');
        let _ = stream.write_all(&encoded);
        let _ = stream.shutdown(Shutdown::Both);
    }
}

pub fn handle_connection(helper: &WorktreeHelper, mut stream: UnixStream) {
    if helper.cfg.peer_uid.is_some() || helper.cfg.peer_gid.is_some() {
        if let Err(e) = check_peer_cred(&stream, helper.cfg.peer_uid, helper.cfg.peer_gid) {
            write_response(&mut stream, &Response::err(e.code));
            return;
        }
    }
    let resp = match read_single_line(&mut stream) {
        Ok(line) => helper.handle_raw(line.as_slice()),
        Err(e) => Response::err(e.code),
    };
    write_response(&mut stream, &resp);
}

pub fn serve(
    helper: Arc<WorktreeHelper>,
    bound: BoundSocket,
    stop: Arc<AtomicBool>,
) -> io::Result<()> {
    serve_with_poll(helper, bound, stop, || false)
}

pub fn serve_with_poll<F>(
    helper: Arc<WorktreeHelper>,
    bound: BoundSocket,
    stop: Arc<AtomicBool>,
    mut should_stop: F,
) -> io::Result<()>
where
    F: FnMut() -> bool,
{
    let active = Arc::new(AtomicUsize::new(0));
    while !stop.load(Ordering::Acquire) && !should_stop() {
        match bound.listener.accept() {
            Ok((stream, _)) => {
                let cur = active.fetch_add(1, Ordering::AcqRel);
                if cur >= MAX_CONCURRENT_CONNS {
                    active.fetch_sub(1, Ordering::AcqRel);
                    let mut s = stream;
                    write_response(&mut s, &Response::err("busy"));
                    continue;
                }
                let guard = ActiveConnGuard(Arc::clone(&active));
                let h = Arc::clone(&helper);
                thread::spawn(move || {
                    let _guard = guard;
                    handle_connection(&h, stream);
                });
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                thread::sleep(ACCEPT_POLL);
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => {
                bound.unlink_if_same();
                return Err(e);
            }
        }
    }
    bound.unlink_if_same();
    Ok(())
}
