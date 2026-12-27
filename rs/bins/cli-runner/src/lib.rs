//! The CLI runner (subscription sign-in slice 1; plan 2026-12-04 §D, contract
//! `2026-12-04-cli-runner-contract.md`): the unmodified official CLIs, each account's in its own
//! uid and home, behind a Unix socket that only answers requests carrying a capability web signed
//! under this start's key.
//!
//! What it never does: read, copy, log or forward a CLI's credentials; run its own OAuth; call a
//! provider's API. Status comes only from each CLI's own status and version commands. PTY bytes and
//! stdin are never logged; the log line is `{u: <account hash, 12 hex>, cli, op, exit, ms, bytes}`.

pub mod admission;
pub mod agy_turn;
pub mod codex_turn;
pub mod config;
pub mod egress;
pub mod home;
pub mod login;
pub mod redact;
pub mod sidecar;
pub mod spawn;
pub mod state;

use admission::Gate;
use cli_runner_proto::{
    Answer, Capability, Cli, Event, Facts, Op, Refusal, Request, RevokeFailure, KEY_LEN,
    MAX_INPUT_BYTES, MAX_REQUEST_LINE,
};
use config::Config;
use login::{Decoder, InputError, Login};
use state::{account_hash, Known, State};
use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::io::Write as _;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::Notify;

/// A refresh repeated within this many ms answers the cached status (contract §3).
const REFRESH_EVERY_MS: i64 = 10_000;
/// Idle signed-in rows are re-read this often (contract §9).
const RECHECK_MS: i64 = 30 * 60 * 1000;
/// A status or version command's limit.
const STATUS_TIMEOUT: Duration = Duration::from_secs(8);
/// The longest a request waits for the start-up version probes. Under the front's 10 s limit on a runner call, so
/// that its "starting" answer arrives.
const PROBE_WAIT: Duration = Duration::from_secs(8);
/// How long a finished sign-in can still be read after its time, so that a reader that comes back gets how it ended.
const KEEP_FINISHED_MS: i64 = 2 * 60 * 1000;
/// An account that was refused a sign-in for want of a slot waits for one this long after it last asked.
const WAIT_MS: i64 = 60 * 1000;
/// The most a status command may print.
const STATUS_MAX: usize = 64 * 1024;

pub fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

fn log(
    user_hash: &str,
    cli: Option<Cli>,
    op: &str,
    exit: Option<i32>,
    started: Instant,
    bytes: usize,
) {
    let line = serde_json::json!({
        "u": user_hash.get(..12).unwrap_or(user_hash),
        "cli": cli.map(Cli::as_str),
        "op": op,
        "exit": exit,
        "ms": u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
        "bytes": bytes,
    });
    eprintln!("{line}");
}

struct Inner {
    cfg: Config,
    key: [u8; KEY_LEN],
    state: Mutex<State>,
    gate: Gate,
    /// The one-time values of capabilities already used, until they expire.
    used: Mutex<HashMap<String, i64>>,
    logins: Mutex<HashMap<String, Arc<Login>>>,
    /// Who waits for a sign-in slot of a CLI.
    waiting: Mutex<HashMap<Cli, Waiter>>,
    last_refresh: Mutex<HashMap<(u32, Cli), i64>>,
    in_flight: Mutex<HashSet<(u32, Cli)>>,
    /// A CLI's version, read once (`--version` is the same for every account).
    versions: Mutex<HashMap<Cli, String>>,
    /// Slice 3a: each account's sidecar (sidecar.rs).
    sidecars: sidecar::Sidecars,
    /// The processes of codex and agy turns and of short CLI runs.
    running: spawn::Running,
    /// The turn each account runs now (account hash -> turn id): one at a time per account, enforced here and not
    /// only by the sidecar (T2 #3975 L4).
    turns: Mutex<HashMap<String, Active>>,
    turn_seq: std::sync::atomic::AtomicU64,
    /// Homes being removed now (claim id, account hash, the CLI or `None` for the whole account): no turn and no
    /// sign-in starts on one. Changed and read for a new turn only under the turn gate.
    closing: Mutex<Vec<(u64, String, Option<Cli>)>>,
    /// How often each home was removed, so a status read that overlapped a removal saves nothing.
    removals: Mutex<HashMap<(u32, Cli), u64>>,
    /// Held while a turn or sign-in is registered, while a home is claimed for removal, and while a cancel checks its id and reaches the sidecar, so a cancel meant for
    /// a turn that just ended can never reach the account's next turn (T2 #3975 L2).
    turn_gate: tokio::sync::Mutex<()>,
    /// `true` once the start-up version probes are done: until then they may hold a CLI's only process slot.
    probed: tokio::sync::watch::Sender<bool>,
}

/// The account that waits for a CLI's sign-in slot.
struct Waiter {
    hash: String,
    /// When it last asked.
    asked: i64,
    /// A sign-in ended for it: nobody else starts one before the waiter had its chance.
    gave_way: bool,
}

impl Waiter {
    fn still_waits(&self) -> bool {
        now_ms() - self.asked < WAIT_MS
    }
}

/// The turn an account runs now.
struct Active {
    id: u64,
    cli: Cli,
    /// Rung to stop a codex turn (a claude turn is stopped through its sidecar).
    cancel: Arc<Notify>,
}

/// The account's turn while it runs: dropping it (the turn ended, however) frees the account for its next turn.
struct TurnGuard {
    inner: Arc<Inner>,
    hash: String,
    id: u64,
    cancel: Arc<Notify>,
}

impl Drop for TurnGuard {
    fn drop(&mut self) {
        if let Ok(mut turns) = self.inner.turns.lock() {
            if turns.get(&self.hash).map(|a| a.id) == Some(self.id) {
                turns.remove(&self.hash);
            }
        }
    }
}

/// A claim on an account's home while it is removed; dropping it lets turns and sign-ins start again.
struct Removal {
    inner: Arc<Inner>,
    id: u64,
}

impl Drop for Removal {
    fn drop(&mut self) {
        if let Ok(mut closing) = self.inner.closing.lock() {
            closing.retain(|(id, ..)| *id != self.id);
        }
    }
}

/// How long a cancel may wait for the account's sidecar (it holds the turn gate meanwhile).
const TURN_CANCEL_TIMEOUT: Duration = Duration::from_secs(5);

/// A running runner (tests stop it with [`Handle::shutdown`]; the binary runs until killed).
pub struct Handle {
    pub socket: PathBuf,
    pub key_file: PathBuf,
    inner: Arc<Inner>,
    tasks: Vec<tokio::task::JoinHandle<()>>,
}

impl Handle {
    /// Kills the process group of every login, turn and short run, and stops serving.
    pub fn shutdown(self) {
        if let Ok(logins) = self.inner.logins.lock() {
            for l in logins.values() {
                l.kill();
            }
        }
        for t in self.tasks {
            t.abort();
        }
        self.inner.running.end();
        self.inner.sidecars.stop_all();
        let _ = std::fs::remove_file(&self.socket);
    }
}

pub(crate) fn random_bytes<const N: usize>() -> std::io::Result<[u8; N]> {
    use rand_core::RngCore;
    let mut b = [0u8; N];
    rand_core::OsRng
        .try_fill_bytes(&mut b)
        .map_err(|_| std::io::Error::other("no randomness"))?;
    Ok(b)
}

/// Applies permissions BEFORE handing ownership to another UID so the sequence succeeds with
/// `CAP_CHOWN` alone and never requires `CAP_FOWNER`.
pub(crate) fn set_mode_then_owner_with<FMode, FChown>(
    mode: u32,
    owner: Option<(Option<u32>, Option<u32>)>,
    set_mode: FMode,
    set_owner: FChown,
) -> std::io::Result<()>
where
    FMode: FnOnce(u32) -> std::io::Result<()>,
    FChown: FnOnce(Option<u32>, Option<u32>) -> std::io::Result<()>,
{
    set_mode(mode)?;
    if let Some((uid, gid)) = owner {
        set_owner(uid, gid)?;
    }
    Ok(())
}

/// Sets `mode` then `owner` on an already-open file or directory descriptor using fd-based
/// `fchmod`/`fchown` (zero path re-resolution or symlink TOCTOU, and `chmod` strictly precedes
/// `chown` so `CAP_FOWNER` is never needed).
pub(crate) fn set_fd_mode_then_fchown(
    file: &std::fs::File,
    mode: u32,
    owner: Option<(Option<u32>, Option<u32>)>,
) -> std::io::Result<()> {
    set_mode_then_owner_with(
        mode,
        owner,
        |m| file.set_permissions(std::fs::Permissions::from_mode(m)),
        |uid, gid| std::os::unix::fs::fchown(file, uid, gid),
    )
}

/// Binds `socket_path` inside a freshly created `0700` private staging directory, applies `0600`
/// then optional `chown` strictly while verifying the entry is a non-symlink socket, and
/// atomically renames it into place. Eliminates any permissive window on `socket_path` and avoids
/// symlink-following path `chmod`.
fn bind_private_socket(
    socket_path: &Path,
    owner: Option<(Option<u32>, Option<u32>)>,
) -> std::io::Result<UnixListener> {
    use rustix::fs::{
        chmodat, chownat, fchmod, fstat, mkdirat, open, openat, renameat, statat, unlinkat,
        AtFlags, FileType, Gid, Mode, OFlags, Uid,
    };

    let dir = socket_path.parent().ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "the socket path needs a parent directory",
        )
    })?;
    let sock_name = socket_path.file_name().ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "the socket path needs a file name",
        )
    })?;
    std::fs::create_dir_all(dir)?;

    let dir_flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let parent_fd = open(dir, dir_flags, Mode::empty()).map_err(std::io::Error::from)?;
    let parent_st = fstat(&parent_fd).map_err(std::io::Error::from)?;
    if FileType::from_raw_mode(parent_st.st_mode) != FileType::Directory {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "the socket parent is not a directory",
        ));
    }
    let euid = rustix::process::geteuid().as_raw();
    if parent_st.st_uid != euid || (parent_st.st_mode & 0o022) != 0 {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "the socket parent directory must be owned by euid and not group/world writable",
        ));
    }

    let [b0, b1, b2, b3] = random_bytes::<4>()?;
    let stage_name = format!(".b{b0:02x}{b1:02x}{b2:02x}{b3:02x}");
    mkdirat(&parent_fd, &stage_name, Mode::from_raw_mode(0o700)).map_err(std::io::Error::from)?;

    struct StageGuard<'a> {
        parent_fd: &'a rustix::fd::OwnedFd,
        stage_name: String,
        stage_fd: Option<rustix::fd::OwnedFd>,
        armed: bool,
    }
    impl Drop for StageGuard<'_> {
        fn drop(&mut self) {
            if !self.armed {
                return;
            }
            if let Some(sfd) = self.stage_fd.take() {
                let _ = unlinkat(&sfd, "s", AtFlags::empty());
                drop(sfd);
            }
            let _ = unlinkat(self.parent_fd, &self.stage_name, AtFlags::REMOVEDIR);
        }
    }

    let mut guard = StageGuard {
        parent_fd: &parent_fd,
        stage_name: stage_name.clone(),
        stage_fd: None,
        armed: true,
    };

    let stage_fd =
        openat(&parent_fd, &stage_name, dir_flags, Mode::empty()).map_err(std::io::Error::from)?;
    // Enforce 0700 explicitly regardless of process umask so only euid can traverse stage_dir.
    fchmod(&stage_fd, Mode::from_raw_mode(0o700)).map_err(std::io::Error::from)?;
    let stage_st = fstat(&stage_fd).map_err(std::io::Error::from)?;
    if FileType::from_raw_mode(stage_st.st_mode) != FileType::Directory
        || (stage_st.st_mode & 0o7777) != 0o700
    {
        return Err(std::io::Error::other(
            "private socket staging directory is not 0700",
        ));
    }
    guard.stage_fd = Some(stage_fd);

    let staged_path = dir.join(&stage_name).join("s");
    let listener = UnixListener::bind(&staged_path)?;

    let sfd = guard
        .stage_fd
        .as_ref()
        .ok_or_else(|| std::io::Error::other("missing staging directory descriptor"))?;
    let before = statat(sfd, "s", AtFlags::SYMLINK_NOFOLLOW).map_err(std::io::Error::from)?;
    if FileType::from_raw_mode(before.st_mode) != FileType::Socket {
        return Err(std::io::Error::other(
            "staged bind target is not a Unix socket",
        ));
    }
    set_mode_then_owner_with(
        0o600,
        owner,
        |m| {
            chmodat(sfd, "s", Mode::from_raw_mode(m), AtFlags::empty())
                .map_err(std::io::Error::from)
        },
        |uid, gid| {
            chownat(
                sfd,
                "s",
                uid.map(Uid::from_raw),
                gid.map(Gid::from_raw),
                AtFlags::SYMLINK_NOFOLLOW,
            )
            .map_err(std::io::Error::from)
        },
    )?;
    let after = statat(sfd, "s", AtFlags::SYMLINK_NOFOLLOW).map_err(std::io::Error::from)?;
    let owner_ok = match owner {
        Some((uid, gid)) => {
            uid.is_none_or(|u| after.st_uid == u) && gid.is_none_or(|g| after.st_gid == g)
        }
        None => true,
    };
    if FileType::from_raw_mode(after.st_mode) != FileType::Socket
        || after.st_dev != before.st_dev
        || after.st_ino != before.st_ino
        || (after.st_mode & 0o7777) != 0o600
        || !owner_ok
    {
        return Err(std::io::Error::other(
            "staged socket changed or has unexpected mode/owner before publish",
        ));
    }

    renameat(sfd, "s", &parent_fd, sock_name).map_err(std::io::Error::from)?;
    guard.armed = false;
    drop(guard.stage_fd.take());
    let _ = unlinkat(&parent_fd, &stage_name, AtFlags::REMOVEDIR);
    Ok(listener)
}

fn write_key(cfg: &Config, key: &[u8]) -> std::io::Result<()> {
    if let Some(dir) = cfg.key_file.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = cfg.key_file.with_extension("tmp");
    let _ = std::fs::remove_file(&tmp);
    let owner = cfg
        .privileged
        .then_some(cfg.peer_uid)
        .flatten()
        .map(|uid| (Some(uid), Some(uid)));
    let write_res = (|| -> std::io::Result<()> {
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .custom_flags(rustix::fs::OFlags::NOFOLLOW.bits() as i32)
            .open(&tmp)?;
        set_fd_mode_then_fchown(&f, 0o400, owner)?;
        f.write_all(key)?;
        f.sync_all()
    })();
    if let Err(err) = write_res {
        let _ = std::fs::remove_file(&tmp);
        return Err(err);
    }
    std::fs::rename(&tmp, &cfg.key_file)
}

/// Starts serving: homes root, state, a fresh key, the socket. Then the background re-check.
pub async fn start(mut cfg: Config) -> std::io::Result<Handle> {
    if let Some(marker) = &cfg.homes_marker {
        if !cfg.homes.join(marker).is_file() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                "the homes volume is not mounted (its marker is missing)",
            ));
        }
    }
    // agy reads the git remote of the repository it runs in and contacts that host (home::git_ancestor). Its workspace
    // is `<homes>/.agy-workspace`, so a homes root inside a work tree would make every Gemini turn do that: refused
    // before anything is made.
    if let Some(repo) = home::git_ancestor(&cfg.homes)? {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!(
                "the homes root is inside a git work tree ({}): agy would contact its remote",
                repo.display()
            ),
        ));
    }
    home::ensure_root(&cfg.homes, &cfg.state_dir)?;
    let state = State::open(&cfg.state_dir, cfg.uid_base)?;
    // Slice 1b: each CLI's own grant at the cli-egress proxy (egress.rs).
    if let Some(path) = cfg.egress_grants.clone() {
        let (tokens, outcome) = egress::load_or_create(&path, cfg.egress_gid, cfg.privileged)?;
        if outcome == egress::Outcome::Written {
            eprintln!("cli-runner: new egress grants written; the cli-egress proxy must be recreated to read them");
        }
        cfg.egress_tokens = tokens;
    }
    let key = random_bytes::<KEY_LEN>()?;
    write_key(&cfg, &key)?;
    let sock_owner = cfg
        .privileged
        .then_some(cfg.peer_uid)
        .flatten()
        .map(|uid| (Some(uid), Some(uid)));
    let listener = bind_private_socket(&cfg.socket, sock_owner)?;
    let inner = Arc::new(Inner {
        gate: Gate::new(cfg.admission.clone()),
        cfg,
        key,
        state: Mutex::new(state),
        used: Mutex::new(HashMap::new()),
        logins: Mutex::new(HashMap::new()),
        waiting: Mutex::new(HashMap::new()),
        last_refresh: Mutex::new(HashMap::new()),
        in_flight: Mutex::new(HashSet::new()),
        versions: Mutex::new(HashMap::new()),
        sidecars: sidecar::Sidecars::default(),
        running: spawn::Running::default(),
        turns: Mutex::new(HashMap::new()),
        turn_seq: std::sync::atomic::AtomicU64::new(0),
        closing: Mutex::new(Vec::new()),
        removals: Mutex::new(HashMap::new()),
        turn_gate: tokio::sync::Mutex::new(()),
        probed: tokio::sync::watch::Sender::new(false),
    });
    let socket = inner.cfg.socket.clone();
    let key_file = inner.cfg.key_file.clone();
    let accept = {
        let inner = Arc::clone(&inner);
        tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    tokio::time::sleep(Duration::from_millis(50)).await;
                    continue;
                };
                let inner = Arc::clone(&inner);
                tokio::spawn(async move { inner.connection(stream).await });
            }
        })
    };
    // The version of each CLI is the same for every account: read once at start, as the reserved
    // probe uid (`uid_base` itself, never an account's). Never for agy, which unpacks ~1 GB on
    // each launch (contract §2: its version is read on refresh).
    let probe = {
        let inner = Arc::clone(&inner);
        tokio::spawn(async move {
            let _done = ProbesDone(Arc::clone(&inner));
            for cli in [Cli::Claude, Cli::Freebuff, Cli::Codex] {
                inner.probe_version(cli).await;
            }
        })
    };
    let upkeep = {
        let inner = Arc::clone(&inner);
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(Duration::from_secs(60));
            loop {
                tick.tick().await;
                inner.purge_logins();
                inner.sidecars.reap(sidecar::IDLE);
                inner.recheck().await;
            }
        })
    };
    Ok(Handle {
        socket,
        key_file,
        inner,
        tasks: vec![accept, probe, upkeep],
    })
}

/// Ends the wait for the version probes however their task ends, a panic included.
struct ProbesDone(Arc<Inner>);

impl Drop for ProbesDone {
    fn drop(&mut self) {
        self.0.probed.send_replace(true);
    }
}

/// Which output of a short CLI run is read (`codex login status` reports on stderr).
#[derive(Clone, Copy)]
enum Stream {
    Stdout,
    Stderr,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CaptureError {
    Spawn,
    TimedOut,
}

async fn write_line<T: serde::Serialize>(w: &mut (impl AsyncWriteExt + Unpin), v: &T) -> bool {
    let Ok(mut s) = serde_json::to_vec(v) else {
        return false;
    };
    s.push(b'\n');
    w.write_all(&s).await.is_ok() && w.flush().await.is_ok()
}

fn is_executable(p: &Path) -> bool {
    std::fs::metadata(p).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

/// Given before every `codex` subcommand (root `-c` overrides reach `login`, `login status` and `logout`): the sign-in
/// stays a file in its own home, only a ChatGPT sign-in is allowed (never an API key), and no update check, analytics
/// or feedback upload. Nothing is written into the home by the runner.
const CODEX_FLAGS: [&str; 10] = [
    "-c",
    "cli_auth_credentials_store=\"file\"",
    "-c",
    "forced_login_method=\"chatgpt\"",
    "-c",
    "check_for_update_on_startup=false",
    "-c",
    "analytics.enabled=false",
    "-c",
    "feedback.enabled=false",
];

fn codex_args<'a>(tail: &[&'a str]) -> Vec<&'a str> {
    CODEX_FLAGS
        .iter()
        .copied()
        .chain(tail.iter().copied())
        .collect()
}

/// `codex login status` (on stderr): exactly one line `Logged in using ChatGPT` (exit 0) is a subscription sign-in;
/// exactly `Not logged in` (exit 1) is signed out (codex 0.177.4 prints one line for each, cli/src/login.rs). Anything
/// else (an API key, an access token, an error, any extra line) is not a sign-in this page made: needs attention.
fn parse_codex_status(code: Option<i32>, stderr: &[u8]) -> Known {
    let text = String::from_utf8_lossy(stderr);
    let mut lines = text.lines().map(str::trim).filter(|l| !l.is_empty());
    let state = match (code, lines.next(), lines.next()) {
        (Some(0), Some("Logged in using ChatGPT"), None) => "signed_in",
        (Some(1), Some("Not logged in"), None) => "signed_out",
        _ => "needs_attention",
    };
    Known {
        state: state.into(),
        ..Known::default()
    }
}

/// `claude auth status`: `{loggedIn, email, subscriptionType}` and nothing else is read.
fn parse_claude_status(code: Option<i32>, stdout: &[u8]) -> Known {
    let text = String::from_utf8_lossy(stdout);
    let doc = text.find('{').and_then(|start| {
        let end = text.rfind('}')?;
        serde_json::from_str::<serde_json::Value>(text.get(start..=end)?).ok()
    });
    let mut k = Known::default();
    match doc
        .as_ref()
        .and_then(|d| d.get("loggedIn"))
        .and_then(serde_json::Value::as_bool)
    {
        Some(true) => {
            k.state = "signed_in".into();
            k.email = doc
                .as_ref()
                .and_then(|d| d.get("email"))
                .and_then(serde_json::Value::as_str)
                .filter(|e| e.len() <= 320)
                .map(str::to_owned);
            k.plan = doc
                .as_ref()
                .and_then(|d| d.get("subscriptionType"))
                .and_then(serde_json::Value::as_str)
                .filter(|p| {
                    !p.is_empty()
                        && p.len() <= 40
                        && p.bytes().all(|b| {
                            b.is_ascii_alphanumeric() || b == b'_' || b == b'-' || b == b' '
                        })
                })
                .map(|p| {
                    let mut c = p.chars();
                    c.next()
                        .map(|f| f.to_uppercase().chain(c).collect())
                        .unwrap_or_default()
                });
        }
        Some(false) => k.state = "signed_out".into(),
        None if code == Some(0) => k.state = "needs_attention".into(),
        None => k.state = "signed_out".into(),
    }
    k
}

/// `<cli> --version`: the first word that looks like a version.
fn parse_version(stdout: &[u8]) -> Option<String> {
    String::from_utf8_lossy(stdout)
        .split_whitespace()
        .map(|w| w.trim_start_matches('v'))
        .find(|w| {
            w.len() <= 32
                && w.chars().next().is_some_and(|c| c.is_ascii_digit())
                && w.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-' || b == b'+')
        })
        .map(str::to_owned)
}

fn login_id() -> std::io::Result<String> {
    let b = random_bytes::<16>()?;
    Ok(format!(
        "lg_{}",
        b.iter().map(|x| format!("{x:02x}")).collect::<String>()
    ))
}

/// Who may talk to the runner: web (its uid) or root, never an account's CLI (uid_base and up). SEC-1 R4: fail
/// closed, a peer whose credentials cannot be read is not served. Without privileges (the unprivileged test mode)
/// every peer that can open the 0600 socket is the test itself.
pub fn peer_allowed(cfg: &Config, peer_uid: std::io::Result<u32>) -> bool {
    let Ok(uid) = peer_uid else {
        return false;
    };
    if !cfg.privileged {
        return true;
    }
    (uid == 0 || cfg.peer_uid == Some(uid)) && uid < cfg.uid_base
}

impl Inner {
    async fn connection(self: Arc<Self>, stream: UnixStream) {
        // Only web (or root) may talk to the runner; never an account's CLI.
        if !peer_allowed(&self.cfg, stream.peer_cred().map(|c| c.uid())) {
            return;
        }
        let (read, mut write) = stream.into_split();
        let mut reader =
            BufReader::new(read.take(u64::try_from(MAX_REQUEST_LINE).unwrap_or(65536)));
        let mut line = String::new();
        let got = tokio::time::timeout(Duration::from_secs(10), reader.read_line(&mut line)).await;
        if !matches!(got, Ok(Ok(n)) if n > 0) {
            return;
        }
        let Ok(req) = serde_json::from_str::<Request>(line.trim_end()) else {
            write_line(&mut write, &Answer::refused(Refusal::BadRequest)).await;
            return;
        };
        // One time for both checks: what is still good for the first is remembered by the second.
        let now = now_ms();
        let cap = match cli_runner_proto::verify(&self.key, &req.cap, now) {
            Ok(c) if c.covers(&req) && self.first_use(&c, now) => c,
            _ => {
                write_line(&mut write, &Answer::refused(Refusal::Forbidden)).await;
                return;
            }
        };
        let started = Instant::now();
        let hash = account_hash(&cap.user_id);
        // What takes a process slot waits for the version probes, so that just after start it is not refused as busy.
        // Sign-out and account deletion do not: they never need a slot (#4073), so they are not delayed or refused.
        if matches!(cap.op, Op::Login | Op::Turn | Op::Refresh)
            && !self.probed_within(PROBE_WAIT).await
        {
            write_line(&mut write, &Answer::refused(Refusal::Starting)).await;
            log(&hash, cap.cli, op_name(cap.op), None, started, 0);
            return;
        }
        if cap.op == Op::Events {
            self.events(&mut write, &hash, &cap, &req).await;
            log(&hash, cap.cli, "events", None, started, 0);
            return;
        }
        if cap.op == Op::Turn {
            let bytes = req.turn.as_ref().map_or(0, |t| t.prompt.len());
            self.turn(&mut write, &hash, cap.cli, req).await;
            log(&hash, cap.cli, "turn", None, started, bytes);
            return;
        }
        let bytes = req.d.as_ref().map_or(0, String::len);
        let answer = self.dispatch(&hash, &cap, req).await;
        log(&hash, cap.cli, op_name(cap.op), None, started, bytes);
        write_line(&mut write, &answer).await;
    }

    /// Whether this capability was not used before (and marks it used). An expired one is refused anyway, so only those
    /// still good are remembered.
    fn first_use(&self, cap: &Capability, now: i64) -> bool {
        self.used.lock().is_ok_and(|mut used| {
            used.retain(|_, exp| *exp >= now);
            used.insert(cap.nonce.clone(), cap.exp).is_none()
        })
    }

    /// `false`: the start-up version probes have not finished within `limit`.
    async fn probed_within(&self, limit: Duration) -> bool {
        let mut done = self.probed.subscribe();
        let waited = tokio::time::timeout(limit, done.wait_for(|done| *done)).await;
        waited.is_ok()
    }

    async fn dispatch(self: &Arc<Self>, hash: &str, cap: &Capability, req: Request) -> Answer {
        match (cap.op, cap.cli) {
            (Op::Status, cli) => {
                let clis: Vec<Cli> = cli.map_or_else(|| Cli::ALL.to_vec(), |c| vec![c]);
                let providers = clis.into_iter().map(|c| self.facts(hash, c)).collect();
                Answer {
                    providers: Some(providers),
                    ..Answer::ok()
                }
            }
            (Op::Refresh, Some(cli)) => self.refresh_answer(hash, cli).await,
            (Op::TurnCancel, Some(Cli::Claude)) => {
                // A cancel naming a turn reaches the sidecar only while that turn is the account's turn; the gate
                // keeps the account's next turn from starting until this cancel is done (T2 #3975 L2).
                let _gate = self.turn_gate.lock().await;
                let active = self
                    .turns
                    .lock()
                    .ok()
                    .and_then(|t| t.get(hash).filter(|a| a.cli == Cli::Claude).map(|a| a.id));
                let this_turn = active.is_some_and(|a| req.turn_id.is_none_or(|id| id == a));
                if this_turn {
                    if let Some(ep) = self.uid_of(hash).and_then(|u| self.sidecars.running(u)) {
                        let sent = tokio::time::timeout(
                            TURN_CANCEL_TIMEOUT,
                            sidecar::request(&ep, "POST", "/turn/cancel", b"{}"),
                        )
                        .await;
                        if let Ok(Err(e)) = sent {
                            if e.kind() == std::io::ErrorKind::PermissionDenied {
                                self.sidecars.stop(ep.uid);
                            }
                        }
                    }
                }
                Answer::ok()
            }
            (Op::TurnCancel, Some(cli @ (Cli::Codex | Cli::Agy))) => {
                let _gate = self.turn_gate.lock().await;
                if let Ok(turns) = self.turns.lock() {
                    if let Some(a) = turns.get(hash) {
                        if a.cli == cli && req.turn_id.is_none_or(|id| id == a.id) {
                            a.cancel.notify_one();
                        }
                    }
                }
                Answer::ok()
            }
            (Op::Login, Some(cli)) => self.login(hash, cli).await,
            (Op::Input, Some(cli)) => {
                let Some(d) = req.d else {
                    return Answer::refused(Refusal::BadRequest);
                };
                if d.len() > MAX_INPUT_BYTES {
                    return Answer::refused(Refusal::TooLarge);
                }
                let Some(l) = self.find(hash, cli, req.login_id.as_deref()) else {
                    return Answer::refused(Refusal::NotFound);
                };
                // SEC-1 R1: agy's sign-in terminal is the stdin of `agy acp --login`, an ACP JSON-RPC channel. Only
                // what a person types or pastes for the sign-in code may reach it (login::agy_input). Keyed on the
                // login's own cli, not the request's (T2 N3).
                // codex's device-code sign-in reads nothing: whatever is typed never reaches it.
                if l.cli == Cli::Codex {
                    return Answer::refused(Refusal::BadRequest);
                }
                let bytes = if l.cli == Cli::Agy {
                    match login::agy_input(d.as_bytes()) {
                        Some(b) => b,
                        None => return Answer::refused(Refusal::BadRequest),
                    }
                } else {
                    d.into_bytes()
                };
                let res = tokio::task::spawn_blocking(move || l.input(&bytes)).await;
                match res {
                    Ok(Ok(())) => Answer::ok(),
                    Ok(Err(InputError::Ended)) => Answer::refused(Refusal::LoginEnded),
                    _ => Answer::refused(Refusal::LoginEnded),
                }
            }
            (Op::Resize, Some(cli)) => {
                let (Some(cols), Some(rows)) = (req.cols, req.rows) else {
                    return Answer::refused(Refusal::BadRequest);
                };
                if !(20..=400).contains(&cols) || !(5..=200).contains(&rows) {
                    return Answer::refused(Refusal::BadRequest);
                }
                let Some(l) = self.find(hash, cli, req.login_id.as_deref()) else {
                    return Answer::refused(Refusal::NotFound);
                };
                match l.resize(cols, rows) {
                    Ok(()) => Answer::ok(),
                    Err(_) => Answer::refused(Refusal::LoginEnded),
                }
            }
            (Op::Cancel, Some(cli)) => {
                let Some(id) = req.login_id.as_deref() else {
                    return Answer::refused(Refusal::BadRequest);
                };
                let found = self.logins.lock().ok().and_then(|m| m.get(id).cloned());
                match found {
                    // Unknown or finished: done (idempotent).
                    None => Answer::ok(),
                    Some(l) if l.owner == hash && l.cli == cli => {
                        l.cancel();
                        Answer::ok()
                    }
                    Some(_) => Answer::refused(Refusal::NotFound),
                }
            }
            (Op::Logout, Some(cli)) => self.logout(hash, cli).await,
            (Op::Wipe, None) => self.wipe(hash).await,
            _ => Answer::refused(Refusal::BadRequest),
        }
    }

    fn find(&self, hash: &str, cli: Cli, id: Option<&str>) -> Option<Arc<Login>> {
        let id = id?;
        let l = self.logins.lock().ok()?.get(id).cloned()?;
        (l.owner == hash && l.cli == cli).then_some(l)
    }

    fn live_login(&self, hash: &str, cli: Cli) -> Option<Arc<Login>> {
        self.logins
            .lock()
            .ok()?
            .values()
            .find(|l| l.owner == hash && l.cli == cli && !l.is_finished())
            .cloned()
    }

    fn uid_of(&self, hash: &str) -> Option<u32> {
        self.state.lock().ok()?.uid_of(hash)
    }

    fn uid_for(&self, hash: &str) -> Option<u32> {
        self.state.lock().ok()?.uid_for(hash).ok()
    }

    fn known(&self, uid: u32, cli: Cli) -> Option<Known> {
        self.state.lock().ok()?.known(uid, cli).cloned()
    }

    fn set_known(&self, uid: u32, cli: Cli, k: Known) {
        if let Ok(mut s) = self.state.lock() {
            if s.set_known(uid, cli, k).is_err() {
                eprintln!("cli-runner: the status could not be saved");
            }
        }
    }

    /// The cached status of one cli for one account (never starts a CLI for agy or freebuff; for
    /// claude with no reading yet, one refresh starts in the background).
    fn facts(self: &Arc<Self>, hash: &str, cli: Cli) -> Facts {
        let installed = is_executable(&self.cfg.bin(cli));
        let login_id = self.live_login(hash, cli).map(|l| l.id.clone());
        let global_version = self.versions.lock().ok().and_then(|v| v.get(&cli).cloned());
        let mut f = Facts {
            cli,
            installed,
            version: global_version,
            state: "not_installed".into(),
            plan: None,
            email: None,
            checked_at: None,
            login_id,
            turns: installed && matches!(cli, Cli::Claude | Cli::Codex | Cli::Agy),
            models: None,
        };
        if !installed {
            f.version = None;
            return f;
        }
        let uid = self.uid_of(hash);
        match uid.and_then(|u| self.known(u, cli)) {
            Some(k) => {
                f.state = k.state;
                // The program that runs now, not the one of the account's last status read.
                f.version = f.version.or(k.version);
                f.plan = k.plan;
                f.email = k.email;
                f.checked_at = k.checked_at;
                f.models = k.models;
            }
            None => {
                f.state = match (cli, uid) {
                    (Cli::Claude | Cli::Codex, Some(u)) => {
                        self.refresh_in_background(u, cli);
                        "checking".into()
                    }
                    // No home yet: never signed in here.
                    (Cli::Claude | Cli::Codex, None) => "signed_out".into(),
                    _ => "unknown".into(),
                };
            }
        }
        if cli == Cli::Agy {
            f.plan = None;
        }
        f
    }

    fn refresh_in_background(self: &Arc<Self>, uid: u32, cli: Cli) {
        let fresh = self
            .in_flight
            .lock()
            .map(|mut s| s.insert((uid, cli)))
            .unwrap_or(false);
        if !fresh {
            return;
        }
        let me = Arc::clone(self);
        tokio::spawn(async move {
            let _ = me.refresh(uid, cli).await;
            if let Ok(mut s) = me.in_flight.lock() {
                s.remove(&(uid, cli));
            }
        });
    }

    async fn refresh_answer(self: &Arc<Self>, hash: &str, cli: Cli) -> Answer {
        if !is_executable(&self.cfg.bin(cli)) {
            return Answer {
                providers: Some(vec![self.facts(hash, cli)]),
                ..Answer::ok()
            };
        }
        let Some(uid) = self.uid_for(hash) else {
            return Answer::refused(Refusal::Internal);
        };
        let now = now_ms();
        let recent = self
            .last_refresh
            .lock()
            .ok()
            .and_then(|m| m.get(&(uid, cli)).copied())
            .is_some_and(|t| now - t < REFRESH_EVERY_MS);
        if !recent {
            if let Ok(mut m) = self.last_refresh.lock() {
                m.insert((uid, cli), now);
            }
            if self.refresh(uid, cli).await.is_err() {
                return Answer::refused(Refusal::Busy);
            }
        }
        Answer {
            providers: Some(vec![self.facts(hash, cli)]),
            ..Answer::ok()
        }
    }

    /// Re-reads one cli's status from its own commands and keeps it. `Err` only when admission
    /// refused.
    async fn refresh(self: &Arc<Self>, uid: u32, cli: Cli) -> Result<(), ()> {
        let Ok(_permit) = self.gate.admit(cli) else {
            return Err(());
        };
        let owner = self.cfg.privileged.then_some(uid);
        let (removals, dir) = {
            // Under the turn gate: a removal's claim is either seen here, or comes after and deletes what this makes.
            let _gate = self.turn_gate.lock().await;
            if self.going_or_gone(uid, cli) {
                return Ok(());
            }
            let removals = self
                .removals
                .lock()
                .map_or(0, |r| r.get(&(uid, cli)).copied().unwrap_or(0));
            let Ok(dir) = home::ensure_cli_home(&self.cfg.homes, uid, cli.as_str(), owner) else {
                return Ok(());
            };
            (removals, dir)
        };
        let version = match self
            .run_capture(cli, uid, &dir, &["--version"], STATUS_TIMEOUT)
            .await
        {
            Some((Some(0), out)) => parse_version(&out),
            _ => None,
        };
        if let (Some(v), Ok(mut m)) = (&version, self.versions.lock()) {
            m.insert(cli, v.clone());
        }
        let mut k = match cli {
            Cli::Claude => match self
                .run_capture(cli, uid, &dir, &["auth", "status"], STATUS_TIMEOUT)
                .await
            {
                Some((code, out)) => parse_claude_status(code, &out),
                None => Known {
                    state: "unavailable".into(),
                    ..Known::default()
                },
            },
            Cli::Codex => match self
                .run_capture_from(
                    cli,
                    uid,
                    &dir,
                    &codex_args(&["login", "status"]),
                    STATUS_TIMEOUT,
                    Stream::Stderr,
                )
                .await
            {
                Some((code, err)) => parse_codex_status(code, &err),
                None => Known {
                    state: "unavailable".into(),
                    ..Known::default()
                },
            },
            // agy has no cheap status command: its state stays what the last login or logout said.
            _ => self.known(uid, cli).unwrap_or(Known {
                state: "unknown".into(),
                ..Known::default()
            }),
        };
        k.version = version.or(k.version);
        k.checked_at = Some(now_ms());
        // What was read is about a home that may be gone by now: saved only if none was removed or is being removed.
        // The lock is the one a removal records itself under, so neither can slip between the check and the save.
        if let Ok(now) = self.removals.lock() {
            if now.get(&(uid, cli)).copied().unwrap_or(0) == removals
                && !self.going_or_gone(uid, cli)
            {
                self.set_known(uid, cli, k);
            }
        }
        Ok(())
    }

    /// Whether the account of `uid` is deleted, or its `cli` home is being removed now.
    fn going_or_gone(&self, uid: u32, cli: Cli) -> bool {
        if !self.state.lock().is_ok_and(|s| s.is_live(uid)) {
            return true;
        }
        self.closing.lock().map_or(true, |c| {
            c.iter()
                .any(|(_, h, which)| which.is_none_or(|w| w == cli) && self.uid_of(h) == Some(uid))
        })
    }

    async fn probe_version(&self, cli: Cli) {
        if !is_executable(&self.cfg.bin(cli)) {
            return;
        }
        let Ok(_permit) = self.gate.admit(cli) else {
            return;
        };
        let uid = self.cfg.uid_base;
        let owner = self.cfg.privileged.then_some(uid);
        let Ok(dir) = home::ensure_cli_home(&self.cfg.homes, uid, cli.as_str(), owner) else {
            return;
        };
        if let Some((Some(0), out)) = self
            .run_capture(cli, uid, &dir, &["--version"], STATUS_TIMEOUT)
            .await
        {
            if let (Some(v), Ok(mut m)) = (parse_version(&out), self.versions.lock()) {
                m.insert(cli, v);
            }
        }
    }

    /// Runs a non-interactive CLI command as the account and returns its exit code and stdout
    /// (stderr is discarded: it is never shown, logged or kept). `None`: it could not start or ran
    /// too long.
    async fn run_capture(
        &self,
        cli: Cli,
        uid: u32,
        dir: &Path,
        args: &[&str],
        limit: Duration,
    ) -> Option<(Option<i32>, Vec<u8>)> {
        self.run_capture_from(cli, uid, dir, args, limit, Stream::Stdout)
            .await
    }

    /// One short CLI run; the exit code and the first [`STATUS_MAX`] bytes of `from` (the other stream goes nowhere).
    async fn run_capture_from(
        &self,
        cli: Cli,
        uid: u32,
        dir: &Path,
        args: &[&str],
        limit: Duration,
        from: Stream,
    ) -> Option<(Option<i32>, Vec<u8>)> {
        self.run_capture_from_result(cli, uid, dir, args, limit, from)
            .await
            .ok()
    }

    async fn run_capture_from_result(
        &self,
        cli: Cli,
        uid: u32,
        dir: &Path,
        args: &[&str],
        limit: Duration,
        from: Stream,
    ) -> Result<(Option<i32>, Vec<u8>), CaptureError> {
        let args: Vec<OsString> = args.iter().map(OsString::from).collect();
        let mut std_cmd = spawn::command(&self.cfg, cli, uid, dir, &args, false);
        let (out, err) = match from {
            Stream::Stdout => (std::process::Stdio::piped(), std::process::Stdio::null()),
            Stream::Stderr => (std::process::Stdio::null(), std::process::Stdio::piped()),
        };
        std_cmd
            .stdin(std::process::Stdio::null())
            .stdout(out)
            .stderr(err);
        let (mut child, mut entry) = self
            .running
            .spawn(std_cmd)
            .map_err(|_| CaptureError::Spawn)?;
        let pid = child.id();
        let mut stdout: Box<dyn tokio::io::AsyncRead + Unpin + Send> = match from {
            Stream::Stdout => Box::new(child.stdout.take().ok_or(CaptureError::Spawn)?),
            Stream::Stderr => Box::new(child.stderr.take().ok_or(CaptureError::Spawn)?),
        };
        let run = async {
            let mut out = Vec::new();
            let mut buf = [0u8; 4096];
            loop {
                match stdout.read(&mut buf).await {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        if out.len() < STATUS_MAX {
                            out.extend_from_slice(buf.get(..n).unwrap_or_default());
                        }
                    }
                }
            }
            let status = entry.reap(&mut child).await.ok();
            (status.and_then(|s| s.code()), out)
        };
        let res = tokio::time::timeout(limit, run)
            .await
            .map_err(|_| CaptureError::TimedOut);
        // Too long: the CLI's group is killed while the CLI is still unreaped (its pid cannot be reused yet), then it
        // is reaped here, never by the runtime later (T2 #4006 L3).
        if res.is_err() {
            if let Some(pid) = pid {
                spawn::kill_group(pid);
            }
            let _ = entry.reap(&mut child).await;
        }
        // Whatever it left behind in its group.
        if let Some(pid) = pid {
            spawn::kill_leftovers(pid);
        }
        res
    }

    async fn login(self: &Arc<Self>, hash: &str, cli: Cli) -> Answer {
        if cli == Cli::Freebuff {
            return Answer::refused(Refusal::TerminalOnly);
        }
        if !is_executable(&self.cfg.bin(cli)) {
            return Answer::refused(Refusal::NotInstalled);
        }
        // Held until the sign-in is registered: a removal either refuses it here or finds it and stops it.
        let _gate = self.turn_gate.lock().await;
        if self.closing(hash, cli) {
            return Answer::refused(Refusal::Busy);
        }
        if let Some(l) = self.live_login(hash, cli) {
            return Answer {
                ok: false,
                refusal: Some(Refusal::LoginInProgress),
                login_id: Some(l.id.clone()),
                ..Answer::default()
            };
        }
        let Some(uid) = self.uid_for(hash) else {
            return Answer::refused(Refusal::Internal);
        };
        let owner = self.cfg.privileged.then_some(uid);
        let Ok(dir) = home::ensure_cli_home(&self.cfg.homes, uid, cli.as_str(), owner) else {
            return Answer::refused(Refusal::Internal);
        };
        let permit = match self.sign_in_slot(hash, cli) {
            Some(permit) => permit,
            None => return Answer::refused(Refusal::Busy),
        };
        let args: Vec<OsString> = match cli {
            Cli::Claude => vec!["auth".into(), "login".into()],
            Cli::Agy => vec![
                "acp".into(),
                "--gemini-dir".into(),
                dir.clone().into_os_string(),
                "--app-data-dir".into(),
                "antigravity-acp".into(),
                "--login".into(),
            ],
            Cli::Freebuff => return Answer::refused(Refusal::TerminalOnly),
            // Device code: the page shows the link and the one-time code; nothing is typed into this terminal.
            Cli::Codex => codex_args(&["login", "--device-auth"])
                .into_iter()
                .map(OsString::from)
                .collect(),
        };
        let Ok((master, slave)) = spawn::open_pty(100, 30) else {
            return Answer::refused(Refusal::Internal);
        };
        let mut cmd = spawn::command(&self.cfg, cli, uid, &dir, &args, true);
        if spawn::on_pty(&mut cmd, slave).is_err() {
            return Answer::refused(Refusal::Internal);
        }
        let Ok(mut child) = cmd.spawn() else {
            return Answer::refused(Refusal::Internal);
        };
        // The slave's copies went with `cmd`; drop it so the master sees the end when the CLI exits.
        drop(cmd);
        let pid = child.id();
        let (Ok(reader), Ok(writer)) = (master.try_clone(), master.try_clone()) else {
            spawn::kill_group(pid);
            let _ = child.wait();
            return Answer::refused(Refusal::Internal);
        };
        drop(master);
        let Ok(id) = login_id() else {
            spawn::kill_group(pid);
            let _ = child.wait();
            return Answer::refused(Refusal::Internal);
        };
        let expires_at = now_ms() + self.cfg.login_ttl_ms;
        let l = Arc::new(Login::new(
            id.clone(),
            hash.to_owned(),
            uid,
            cli,
            expires_at,
            pid,
            std::fs::File::from(writer),
        ));
        if let Ok(mut m) = self.logins.lock() {
            m.insert(id.clone(), Arc::clone(&l));
        }
        // PTY reads on a thread (blocking), handed to the pump.
        let (tx, rx) = tokio::sync::mpsc::channel::<Vec<u8>>(64);
        std::thread::spawn(move || {
            use std::io::Read;
            let mut f = std::fs::File::from(reader);
            let mut buf = [0u8; 4096];
            loop {
                match f.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        if tx
                            .blocking_send(buf.get(..n).unwrap_or_default().to_vec())
                            .is_err()
                        {
                            break;
                        }
                    }
                }
            }
        });
        let (exit_tx, exit_rx) = tokio::sync::oneshot::channel::<i32>();
        let reaping = Arc::clone(&l);
        std::thread::spawn(move || {
            use std::os::unix::process::ExitStatusExt;
            let code = match reaping.reap(&mut child) {
                Ok(s) => s.code().unwrap_or_else(|| 128 + s.signal().unwrap_or(0)),
                Err(_) => -1,
            };
            let _ = exit_tx.send(code);
        });
        let me = Arc::clone(self);
        let pumped = Arc::clone(&l);
        tokio::spawn(async move {
            me.pump(pumped, rx, exit_rx, permit).await;
        });
        Answer {
            login_id: Some(id),
            expires_at: Some(expires_at),
            ..Answer::ok()
        }
    }

    /// A process slot for a sign-in. An account that finds none free is remembered as waiting for one.
    fn sign_in_slot(&self, hash: &str, cli: Cli) -> Option<admission::Permit> {
        let mut waiting = self.waiting.lock().ok()?;
        waiting.retain(|_, w| w.still_waits());
        let other = waiting.get(&cli).filter(|w| w.hash != hash);
        if other.is_some_and(|w| w.gave_way) {
            return None;
        }
        match self.gate.admit(cli) {
            Ok(permit) => {
                if other.is_none() {
                    waiting.remove(&cli);
                }
                Some(permit)
            }
            Err(admission::Busy::Processes) => {
                let asked = now_ms();
                waiting
                    .entry(cli)
                    .and_modify(|w| {
                        if w.hash == hash {
                            w.asked = asked;
                        }
                    })
                    .or_insert_with(|| Waiter {
                        hash: hash.to_owned(),
                        asked,
                        gave_way: false,
                    });
                None
            }
            Err(_) => None,
        }
    }

    /// Whether `l`, which had its share of time, ends now for another account that waits. One sign-in ends per waiter.
    fn gives_way(&self, l: &Login) -> bool {
        self.waiting.lock().is_ok_and(|mut waiting| {
            let waiter = waiting
                .get_mut(&l.cli)
                .filter(|w| w.still_waits() && w.hash != l.owner && !w.gave_way);
            waiter.map(|w| w.gave_way = true).is_some()
        })
    }

    async fn pump(
        self: Arc<Self>,
        l: Arc<Login>,
        mut rx: tokio::sync::mpsc::Receiver<Vec<u8>>,
        mut exit_rx: tokio::sync::oneshot::Receiver<i32>,
        permit: admission::Permit,
    ) {
        let started = Instant::now();
        let mut dec = Decoder::default();
        let mut bytes = 0usize;
        let expiry = tokio::time::Instant::now()
            + Duration::from_millis(u64::try_from((l.expires_at - now_ms()).max(0)).unwrap_or(0));
        let shared = tokio::time::Instant::now()
            + Duration::from_millis(u64::try_from(self.cfg.login_shared_ms).unwrap_or(0));
        let mut share = tokio::time::interval_at(shared, Duration::from_millis(500));
        let mut code: Option<i32> = None;
        let mut drain_until: Option<tokio::time::Instant> = None;
        let mut reader_open = true;
        loop {
            if !reader_open && code.is_some() {
                break;
            }
            if drain_until.is_some_and(|d| tokio::time::Instant::now() >= d) {
                break;
            }
            tokio::select! {
                c = rx.recv(), if reader_open => match c {
                    Some(b) => {
                        bytes += b.len();
                        dec.feed(&b);
                        let (text, urls) = dec.take(false);
                        l.output(&text, urls);
                    }
                    None => reader_open = false,
                },
                c = &mut exit_rx, if code.is_none() => {
                    code = Some(c.unwrap_or(-1));
                    // Read what is still in the PTY, briefly; a leftover process holding it is killed.
                    drain_until = Some(tokio::time::Instant::now() + Duration::from_millis(300));
                },
                () = tokio::time::sleep(Duration::from_millis(100)), if dec.has_pending() => {
                    let (text, urls) = dec.take(true);
                    l.output(&text, urls);
                },
                () = tokio::time::sleep_until(expiry), if code.is_none() && !l.timed_out.load(std::sync::atomic::Ordering::SeqCst) => {
                    l.timed_out.store(true, std::sync::atomic::Ordering::SeqCst);
                    l.kill();
                },
                _ = share.tick(), if code.is_none() && !l.timed_out.load(std::sync::atomic::Ordering::SeqCst) => {
                    if self.gives_way(&l) {
                        l.timed_out.store(true, std::sync::atomic::Ordering::SeqCst);
                        l.kill();
                    }
                },
                () = tokio::time::sleep(Duration::from_millis(50)), if drain_until.is_some() => {},
            }
        }
        let (text, urls) = dec.take(true);
        l.output(&text, urls);
        if code.is_some() {
            spawn::kill_leftovers(l.pid);
        } else {
            l.kill();
        }
        let code = code.unwrap_or(-1);
        let reason = l.exited(code);
        drop(permit);
        // The status the CLI itself reports now.
        if l.cli == Cli::Agy && reason == cli_runner_proto::ExitReason::Done {
            let mut k = self.known(l.uid, l.cli).unwrap_or_default();
            k.state = "signed_in".into();
            k.checked_at = Some(now_ms());
            // It may be another Google account, with other models: agy does not say which one signed in. Not known until
            // the next turn, and the server lets a pick through meanwhile (#4686).
            k.models = None;
            self.set_known(l.uid, l.cli, k);
        } else if matches!(l.cli, Cli::Claude | Cli::Codex) {
            let _ = self.refresh(l.uid, l.cli).await;
        }
        let mut facts = self.facts(&l.owner, l.cli);
        facts.login_id = None;
        l.status(facts);
        log(&l.owner, Some(l.cli), "login", Some(code), started, bytes);
    }

    /// Slice 3a: one owner-started turn. Answer line, then each relayed sidecar event, then `End`. A caller that goes
    /// away mid-turn closes the sidecar connection, and the sidecar aborts the turn.
    async fn turn(
        self: &Arc<Self>,
        w: &mut (impl AsyncWriteExt + Unpin),
        hash: &str,
        cli: Option<Cli>,
        req: Request,
    ) {
        if let Some(cli @ (Cli::Codex | Cli::Agy)) = cli {
            self.process_turn(w, hash, cli, req).await;
            return;
        }
        let refuse = |r| Answer::refused(r);
        let answer = 'pre: {
            if cli != Some(Cli::Claude) {
                break 'pre Err(refuse(Refusal::BadRequest));
            }
            let Some(turn) = req.turn.filter(cli_runner_proto::TurnRequest::is_valid) else {
                break 'pre Err(refuse(Refusal::BadRequest));
            };
            if !is_executable(&self.cfg.bin(Cli::Claude)) || !sidecar::installed(&self.cfg) {
                break 'pre Err(refuse(Refusal::NotInstalled));
            }
            // Registered before the home is touched: none is made while it is being removed.
            let Some(guard) = self.begin_turn(hash, Cli::Claude).await else {
                break 'pre Err(refuse(Refusal::Busy));
            };
            let Some(uid) = self.uid_for(hash) else {
                break 'pre Err(refuse(Refusal::Internal));
            };
            let owner = self.cfg.privileged.then_some(uid);
            let Ok(dir) = home::ensure_cli_home(&self.cfg.homes, uid, Cli::Claude.as_str(), owner)
            else {
                break 'pre Err(refuse(Refusal::Internal));
            };
            let Ok(permit) = self.gate.admit(Cli::Claude) else {
                break 'pre Err(refuse(Refusal::Busy));
            };
            let Ok(ep) = self.sidecars.ensure(&self.cfg, uid, &dir).await else {
                break 'pre Err(refuse(Refusal::Internal));
            };
            let Ok(body) = serde_json::to_vec(&turn) else {
                break 'pre Err(refuse(Refusal::Internal));
            };
            match sidecar::request(&ep, "POST", "/turn", &body).await {
                Ok((200, r)) => Ok((r, permit, uid, guard)),
                Ok((409, _)) => Err(refuse(Refusal::Busy)),
                Ok((503, _)) => Err(refuse(Refusal::Unavailable)),
                Ok((400, _)) => Err(refuse(Refusal::BadRequest)),
                // Not the account's sidecar on its socket (T2 #3966 H1): nothing was sent; stop it, so the next turn
                // starts a fresh one.
                Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
                    self.sidecars.stop(uid);
                    Err(refuse(Refusal::Internal))
                }
                _ => Err(refuse(Refusal::Internal)),
            }
        };
        let (mut r, permit, uid, guard) = match answer {
            Ok(x) => x,
            Err(a) => {
                write_line(w, &a).await;
                return;
            }
        };
        let ok = Answer {
            turn_id: Some(guard.id),
            ..Answer::ok()
        };
        if !write_line(w, &ok).await {
            return;
        }
        while let Ok(Some(line)) = sidecar::next_line(&mut r).await {
            self.sidecars.touch(uid);
            if let Some(ev) = sidecar::relay_line(&line) {
                if !write_line(w, &cli_runner_proto::TurnLine::Turn { ev }).await {
                    break;
                }
            }
        }
        drop(r);
        drop(permit);
        drop(guard);
        write_line(w, &cli_runner_proto::TurnLine::End).await;
    }

    /// Slice 3b: one owner-started turn of a CLI the runner drives itself, one process per turn: codex
    /// (codex_turn.rs) or agy (agy_turn.rs). Answer line, events, `End`, like a claude turn.
    async fn process_turn(
        self: &Arc<Self>,
        w: &mut (impl AsyncWriteExt + Unpin),
        hash: &str,
        cli: Cli,
        req: Request,
    ) {
        let refuse = |r| Answer::refused(r);
        let answer = 'pre: {
            let Some(turn) = req.turn.filter(cli_runner_proto::TurnRequest::is_valid) else {
                break 'pre Err(refuse(Refusal::BadRequest));
            };
            if !is_executable(&self.cfg.bin(cli)) {
                break 'pre Err(refuse(Refusal::NotInstalled));
            }
            // Like the claude sidecar: no egress grant (or test proxy), no turn.
            let proxied =
                self.cfg.https_proxy.is_some() || self.cfg.egress_tokens.contains_key(&cli);
            if !proxied && (self.cfg.privileged || !self.cfg.sidecar_allow_no_proxy) {
                break 'pre Err(refuse(Refusal::Unavailable));
            }
            let Some(guard) = self.begin_turn(hash, cli).await else {
                break 'pre Err(refuse(Refusal::Busy));
            };
            let Some(uid) = self.uid_for(hash) else {
                break 'pre Err(refuse(Refusal::Internal));
            };
            let owner = self.cfg.privileged.then_some(uid);
            // The permit comes before the home is emptied. codex's cap (and agy's) is one process over all accounts (config.rs),
            // and a sign-in, a status read and a turn each hold it for as long as their codex runs: that, and nothing
            // about this account's own state, is what keeps them off a home in use. Raising the cap needs a per-home
            // exclusion first. Sign-out and account deletion don't go by the permit: they claim the home.
            let Ok(permit) = self.gate.admit(cli) else {
                break 'pre Err(refuse(Refusal::Busy));
            };
            let fresh = match cli {
                Cli::Agy => home::fresh_agy_home,
                _ => home::fresh_codex_home,
            };
            let Ok(dirs) = fresh(&self.cfg.homes, uid, owner) else {
                break 'pre Err(refuse(Refusal::Internal));
            };
            Ok((turn, uid, dirs, permit, guard))
        };
        let (turn, uid, dirs, permit, guard) = match answer {
            Ok(x) => x,
            Err(a) => {
                write_line(w, &a).await;
                return;
            }
        };
        let ok = Answer {
            turn_id: Some(guard.id),
            ..Answer::ok()
        };
        if !write_line(w, &ok).await {
            return;
        }
        // Signed out, codex would fall back to the API host and retry without end.
        if !self.known(uid, cli).is_some_and(|k| k.state == "signed_in") {
            let ev = match cli {
                Cli::Agy => agy_turn::not_signed_in(),
                _ => codex_turn::not_signed_in(),
            };
            write_line(w, &cli_runner_proto::TurnLine::Turn { ev }).await;
        } else if cli == Cli::Agy {
            let args = agy_turn::args(&dirs.cli_home);
            let command = spawn::command(&self.cfg, cli, uid, &dirs.cli_home, &args, false);
            self.agy_run(w, command, turn, uid, &guard.cancel).await;
        } else {
            let args: Vec<OsString> = codex_turn::args(&dirs.scratch)
                .into_iter()
                .map(OsString::from)
                .collect();
            let mut command = spawn::command(&self.cfg, cli, uid, &dirs.cli_home, &args, false);
            command.current_dir(&dirs.work);
            let turn = codex_turn::Turn::new(turn, &dirs.work);
            codex_turn::run(w, command, &self.running, turn, &guard.cancel).await;
        }
        // Nothing of the turn stays behind.
        let sweep = match cli {
            Cli::Agy => home::sweep_agy_home,
            _ => home::sweep_codex_home,
        };
        if sweep(&dirs.cli_home, self.cfg.privileged.then_some(uid)).is_err() {
            eprintln!(
                "cli-runner: a {} home could not be emptied after a turn",
                cli.as_str()
            );
        }
        drop(permit);
        drop(guard);
        write_line(w, &cli_runner_proto::TurnLine::End).await;
    }

    /// agy's turn runs in the runner's own directory, which holds the hook that refuses its tools. The models
    /// agy offers the account are kept as soon as the session names them: the page may ask while the turn runs.
    async fn agy_run(
        self: &Arc<Self>,
        w: &mut (impl AsyncWriteExt + Unpin),
        mut command: std::process::Command,
        turn: cli_runner_proto::TurnRequest,
        uid: u32,
        cancel: &Notify,
    ) {
        let Ok(workspace) = agy_turn::workspace(&self.cfg.homes) else {
            let ev = codex_turn::Conversation::failed(&agy_turn::Turn::new(turn, &self.cfg.homes));
            write_line(w, &cli_runner_proto::TurnLine::Turn { ev }).await;
            return;
        };
        command.current_dir(&workspace);
        // Still under the turn's guard: a sign-out waits for it, so this never outlives the sign-in.
        let me = Arc::clone(self);
        let turn = agy_turn::Turn::new(turn, &workspace).telling(move |models| {
            if let Some(mut k) = me.known(uid, Cli::Agy) {
                if k.models.as_deref() != Some(models) {
                    k.models = Some(models.to_vec());
                    me.set_known(uid, Cli::Agy, k);
                }
            }
        });
        let Ok(mut turn) = turn.listening(self.cfg.privileged.then_some(uid)) else {
            let ev = codex_turn::Conversation::failed(&agy_turn::Turn::new(
                cli_runner_proto::TurnRequest::default(),
                &workspace,
            ));
            write_line(w, &cli_runner_proto::TurnLine::Turn { ev }).await;
            return;
        };
        codex_turn::run(w, command, &self.running, &mut turn, cancel).await;
        if let Some(tries) = turn.heard().await.summary() {
            eprintln!("cli-runner: a gemini turn ended after {tries}");
        }
    }

    /// Stops the account's turn on `cli` (`None`: on any), if one runs, and waits until it is gone: its home is about
    /// to be removed, and a CLI still running could write its sign-in there again. A claude turn is stopped by
    /// stopping the account's sidecar, again on each round: a turn that registered just before may start one late.
    async fn end_turn(&self, hash: &str, cli: Option<Cli>) -> bool {
        for _ in 0..500 {
            let running = self.turns.lock().ok().and_then(|t| {
                t.get(hash)
                    .filter(|a| cli.is_none_or(|c| c == a.cli))
                    .map(|a| (a.cli, Arc::clone(&a.cancel)))
            });
            let Some((running, cancel)) = running else {
                return true;
            };
            if running == Cli::Claude {
                if let Some(uid) = self.uid_of(hash) {
                    self.sidecars.stop(uid);
                }
            } else {
                cancel.notify_one();
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        false
    }

    /// Whether the account's `cli` home is being removed now.
    fn closing(&self, hash: &str, cli: Cli) -> bool {
        self.closing.lock().map_or(true, |c| {
            c.iter()
                .any(|(_, h, which)| h == hash && which.is_none_or(|w| w == cli))
        })
    }

    /// Claims the account's `cli` home (`None`: all of them) for removal. The claim is made under the turn gate, so
    /// it and the running turns are seen as one: from here no turn and no sign-in starts on the home, and a turn
    /// already running on it is stopped and waited for. `None`: it did not stop, so nothing may be removed.
    async fn claim_for_removal(self: &Arc<Self>, hash: &str, cli: Option<Cli>) -> Option<Removal> {
        let claim = {
            let _gate = self.turn_gate.lock().await;
            let id = self
                .turn_seq
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
                + 1;
            self.closing.lock().ok()?.push((id, hash.to_owned(), cli));
            Removal {
                inner: Arc::clone(self),
                id,
            }
        };
        if !self.end_turn(hash, cli).await {
            return None;
        }
        Some(claim)
    }

    /// The account's turn, unless it already runs one or the home of `cli` is being removed (then `None`: Busy).
    /// Registered under the turn gate, so it waits for a cancel that is still reaching the sidecar.
    async fn begin_turn(self: &Arc<Self>, hash: &str, cli: Cli) -> Option<TurnGuard> {
        let _gate = self.turn_gate.lock().await;
        if self.closing(hash, cli) {
            return None;
        }
        let mut turns = self.turns.lock().ok()?;
        if turns.contains_key(hash) {
            return None;
        }
        let id = self
            .turn_seq
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            + 1;
        let cancel = Arc::new(Notify::new());
        turns.insert(
            hash.to_owned(),
            Active {
                id,
                cli,
                cancel: Arc::clone(&cancel),
            },
        );
        Some(TurnGuard {
            inner: Arc::clone(self),
            hash: hash.to_owned(),
            id,
            cancel,
        })
    }

    async fn events(
        &self,
        w: &mut (impl AsyncWriteExt + Unpin),
        hash: &str,
        cap: &Capability,
        req: &Request,
    ) {
        let Some(cli) = cap.cli else {
            write_line(w, &Answer::refused(Refusal::BadRequest)).await;
            return;
        };
        let Some(l) = self.find(hash, cli, req.login_id.as_deref()) else {
            write_line(w, &Answer::refused(Refusal::NotFound)).await;
            return;
        };
        if !write_line(w, &Answer::ok()).await {
            return;
        }
        let mut tick = l.subscribe();
        let first = l.attach(req.after);
        for e in &first.events {
            if !write_line(w, e).await {
                return;
            }
        }
        let mut cursor = first.cursor;
        let mut done = first.done;
        while !done {
            if tick.changed().await.is_err() {
                break;
            }
            let next = l.since(cursor);
            for e in &next.events {
                if !write_line(w, e).await {
                    return;
                }
            }
            cursor = next.cursor;
            done = next.done;
        }
        write_line(w, &Event::End).await;
    }

    async fn logout(self: &Arc<Self>, hash: &str, cli: Cli) -> Answer {
        let Some(removal) = self.claim_for_removal(hash, Some(cli)).await else {
            return Answer::refused(Refusal::Busy);
        };
        if let Some(l) = self.live_login(hash, cli) {
            l.cancel();
        }
        let mut revoke = Ok(());
        if let Some(uid) = self.uid_of(hash) {
            if cli == Cli::Claude {
                self.sidecars.stop(uid);
            }
            revoke = self.cli_logout(uid, cli).await;
            // Local home is always deleted even when remote revoke failed or timed out (#4110).
            let owner = self.cfg.privileged.then_some(uid);
            if home::remove_cli_home(&self.cfg.homes, uid, cli.as_str(), owner).is_err() {
                return Answer::refused(Refusal::Internal);
            }
            let mut k = self.known(uid, cli).unwrap_or_default();
            k.state = "signed_out".into();
            k.plan = None;
            k.email = None;
            k.models = None;
            k.checked_at = Some(now_ms());
            if let Ok(mut removals) = self.removals.lock() {
                *removals.entry((uid, cli)).or_insert(0) += 1;
                self.set_known(uid, cli, k);
            }
        }
        drop(removal);
        let mut f = self.facts(hash, cli);
        if f.installed {
            f.state = "signed_out".into();
        }
        Answer {
            providers: Some(vec![f]),
            revoke_confirmed: Some(revoke.is_ok()),
            revoke_failure: revoke.err(),
            ..Answer::ok()
        }
    }

    /// Runs a CLI logout command and maps only exit code / timeout / spawn status (#4110).
    /// Stdout and stderr are discarded and never logged or returned.
    async fn run_logout_cmd(
        &self,
        cli: Cli,
        uid: u32,
        dir: &Path,
        args: &[&str],
    ) -> Result<(), RevokeFailure> {
        match self
            .run_capture_from_result(cli, uid, dir, args, self.cfg.logout_timeout, Stream::Stdout)
            .await
        {
            Ok((Some(0), _out)) => Ok(()),
            Ok((Some(_), _)) | Ok((None, _)) => Err(RevokeFailure::Failed),
            Err(CaptureError::TimedOut) => Err(RevokeFailure::TimedOut),
            Err(CaptureError::Spawn) => Err(RevokeFailure::Unavailable),
        }
    }

    /// The CLI's own logout, best effort (the home is deleted after it either way). It is what revokes the sign-in at
    /// the provider, so it never waits for, or is skipped for want of, a process slot: it counts in one if one is free.
    /// That also means it runs when memory admission (host or container) would refuse a new CLI process. The home is
    /// claimed, and a sign-out is one short run that a person asked for.
    ///
    /// Returns `Ok(())` when no local home existed or the CLI confirmed logout; returns `Err(RevokeFailure)` when a
    /// local home existed and the provider revoke did not complete cleanly (#4110).
    async fn cli_logout(&self, uid: u32, cli: Cli) -> Result<(), RevokeFailure> {
        let dir = home::cli_dir(&self.cfg.homes, uid, cli.as_str());
        let owner = self.cfg.privileged.then_some(uid);
        if !home::has_cli_home(&self.cfg.homes, uid, cli.as_str(), owner) {
            return Ok(());
        }
        if !is_executable(&self.cfg.bin(cli)) {
            return Err(RevokeFailure::Unavailable);
        }
        let _permit = self.gate.admit(cli).ok();
        match cli {
            Cli::Claude => {
                self.run_logout_cmd(cli, uid, &dir, &["auth", "logout"])
                    .await
            }
            Cli::Agy => self.agy_logout(uid, &dir).await,
            Cli::Freebuff => Err(RevokeFailure::Unavailable),
            Cli::Codex => {
                self.run_logout_cmd(cli, uid, &dir, &codex_args(&["logout"]))
                    .await
            }
        }
    }

    /// ACP `initialize`, then `logout` (as T3 does). Only the JSON-RPC answers are read; an ACP `error` object,
    /// unexpected EOF, or timeout reports revoke failure (#4110).
    async fn agy_logout(&self, uid: u32, dir: &Path) -> Result<(), RevokeFailure> {
        let args: Vec<OsString> = vec![
            "acp".into(),
            "--gemini-dir".into(),
            dir.as_os_str().to_owned(),
            "--app-data-dir".into(),
            "antigravity-acp".into(),
        ];
        let mut std_cmd = spawn::command(&self.cfg, Cli::Agy, uid, dir, &args, false);
        std_cmd
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null());
        let Ok((mut child, mut entry)) = self.running.spawn(std_cmd) else {
            return Err(RevokeFailure::Unavailable);
        };
        let pid = child.id();
        let (Some(mut stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
            return Err(RevokeFailure::Unavailable);
        };
        let talk = async {
            let init = serde_json::json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":1,"clientCapabilities":{"fs":{"readTextFile":false,"writeTextFile":false},"terminal":false}}});
            let out = serde_json::json!({"jsonrpc":"2.0","id":2,"method":"logout","params":{}});
            if !write_line(&mut stdin, &init).await || !write_line(&mut stdin, &out).await {
                return Err(RevokeFailure::Failed);
            }
            let mut lines = BufReader::new(stdout.take(1024 * 1024)).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                let Ok(v) = serde_json::from_str::<serde_json::Value>(&line) else {
                    continue;
                };
                if v.get("id").and_then(serde_json::Value::as_u64) == Some(2) {
                    if v.get("error").is_some_and(|e| !e.is_null()) {
                        return Err(RevokeFailure::Failed);
                    }
                    if v.get("result").is_some() {
                        return Ok(());
                    }
                    return Err(RevokeFailure::Failed);
                }
            }
            Err(RevokeFailure::Failed)
        };
        let outcome = match tokio::time::timeout(self.cfg.logout_timeout, talk).await {
            Ok(res) => res,
            Err(_) => Err(RevokeFailure::TimedOut),
        };
        if let Some(pid) = pid {
            spawn::kill_group(pid);
        }
        let _ = entry.reap(&mut child).await;
        if let Some(pid) = pid {
            spawn::kill_leftovers(pid);
        }
        outcome
    }

    async fn wipe(self: &Arc<Self>, hash: &str) -> Answer {
        let Some(_removal) = self.claim_for_removal(hash, None).await else {
            return Answer::refused(Refusal::Busy);
        };
        let mine: Vec<Arc<Login>> = self
            .logins
            .lock()
            .map(|m| m.values().filter(|l| l.owner == hash).cloned().collect())
            .unwrap_or_default();
        for l in &mine {
            l.cancel();
        }
        let mut unconfirmed: Vec<Cli> = Vec::new();
        if let Some(uid) = self.uid_of(hash) {
            self.sidecars.stop(uid);
            for cli in Cli::ALL {
                if self.cli_logout(uid, cli).await.is_err() {
                    unconfirmed.push(cli);
                }
            }
            let owner = self.cfg.privileged.then_some(uid);
            if home::remove_account(&self.cfg.homes, uid, owner).is_err() {
                return Answer::refused(Refusal::Internal);
            }
        }
        if let Ok(mut s) = self.state.lock() {
            if s.retire(hash).is_err() {
                return Answer::refused(Refusal::Internal);
            }
        }
        Answer {
            revoke_confirmed: Some(unconfirmed.is_empty()),
            unconfirmed_revokes: if unconfirmed.is_empty() {
                None
            } else {
                Some(unconfirmed)
            },
            ..Answer::ok()
        }
    }

    /// Finished logins are kept for reattach until a little after they expire (one that ran out of time ends right at
    /// that moment), then forgotten.
    fn purge_logins(&self) {
        let now = now_ms() - KEEP_FINISHED_MS;
        if let Ok(mut m) = self.logins.lock() {
            m.retain(|_, l| !l.is_finished() || l.expires_at > now);
        }
    }

    /// Contract §9: an idle signed-in claude or codex row is re-read every 30 minutes (agy has no status command).
    async fn recheck(self: &Arc<Self>) {
        let due: Vec<(u32, Cli)> = match self.state.lock() {
            Ok(s) => s
                .signed_in()
                .into_iter()
                .filter(|(_, cli, at)| {
                    matches!(*cli, Cli::Claude | Cli::Codex) && now_ms() - at > RECHECK_MS
                })
                .map(|(u, c, _)| (u, c))
                .collect(),
            Err(_) => return,
        };
        for (uid, cli) in due {
            let busy = self
                .logins
                .lock()
                .map(|m| {
                    m.values()
                        .any(|l| l.uid == uid && l.cli == cli && !l.is_finished())
                })
                .unwrap_or(true);
            if !busy {
                let _ = self.refresh(uid, cli).await;
            }
        }
    }
}

fn op_name(op: Op) -> &'static str {
    match op {
        Op::Status => "status",
        Op::Refresh => "refresh",
        Op::Login => "login",
        Op::Events => "events",
        Op::Input => "input",
        Op::Turn => "turn",
        Op::TurnCancel => "turn_cancel",
        Op::Resize => "resize",
        Op::Cancel => "cancel",
        Op::Logout => "logout",
        Op::Wipe => "wipe",
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn a_peer_without_readable_credentials_is_refused() {
        let mut cfg = Config::defaults(
            PathBuf::from("/h"),
            PathBuf::from("/r"),
            PathBuf::from("/b"),
        );
        let err = || Err(std::io::Error::other("no peer credentials"));
        // SEC-1 R4: an unreadable peer is refused, privileged or not.
        assert!(!peer_allowed(&cfg, err()));
        // Unprivileged test mode: any readable peer (only the socket's owner can open the 0600 socket).
        assert!(peer_allowed(&cfg, Ok(4242)));
        cfg.privileged = true;
        cfg.peer_uid = Some(1000);
        assert!(!peer_allowed(&cfg, err()));
        // Root and web's uid pass; another uid, and every account's uid, do not.
        assert!(peer_allowed(&cfg, Ok(0)));
        assert!(peer_allowed(&cfg, Ok(1000)));
        assert!(!peer_allowed(&cfg, Ok(1001)));
        assert!(!peer_allowed(&cfg, Ok(cfg.uid_base)));
        assert!(!peer_allowed(&cfg, Ok(cfg.uid_base + 1)));
        // A web uid set inside the account range is still refused.
        cfg.peer_uid = Some(cfg.uid_base + 5);
        assert!(!peer_allowed(&cfg, Ok(cfg.uid_base + 5)));
    }

    fn test_config(root: &Path) -> Config {
        let fixtures = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/bin");
        let mut cfg = Config::defaults(root.join("homes"), root.join("run"), fixtures);
        cfg.admission.meminfo = root.join("no-meminfo");
        cfg.admission.cgroup_dir = root.join("no-cgroup");
        cfg
    }

    async fn within(what: &str, mut done: impl AsyncFnMut() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(15);
        while !done().await {
            assert!(Instant::now() < deadline, "{what}");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_sign_in_that_ran_out_of_time_can_still_be_read() {
        let t = tempfile::tempdir().unwrap();
        let mut cfg = test_config(t.path());
        cfg.login_ttl_ms = 300;
        let runner = start(cfg).await.unwrap();
        let inner = Arc::clone(&runner.inner);
        assert!(inner.probed_within(Duration::from_secs(15)).await);
        let a = inner.login("a", Cli::Claude).await;
        let id = a.login_id.unwrap();
        let find = || inner.find("a", Cli::Claude, Some(&id));
        within("it did not end", async || find().unwrap().is_finished()).await;
        assert!(now_ms() > a.expires_at.unwrap());
        inner.purge_logins();
        let l = find().unwrap();
        assert!(l.attach(None).done);
        runner.shutdown();
    }

    /// agy and codex run one process at a time for everybody. A sign-in left waiting at its prompt ends for the next
    /// account once it had its share of time, not before, and does not take the slot back first.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_waiting_sign_in_gives_way_to_the_next_account() {
        let t = tempfile::tempdir().unwrap();
        let mut cfg = test_config(t.path());
        cfg.login_shared_ms = 2500;
        let runner = start(cfg).await.unwrap();
        let inner = Arc::clone(&runner.inner);
        assert!(inner.probed_within(Duration::from_secs(15)).await);
        let begun = Instant::now();
        let first = inner.login("a", Cli::Agy).await.login_id.unwrap();
        let first = inner.find("a", Cli::Agy, Some(&first)).unwrap();
        assert_eq!(
            inner.login("b", Cli::Agy).await.refusal,
            Some(Refusal::Busy)
        );
        within("the first never gave way", async || first.is_finished()).await;
        assert!(begun.elapsed() >= Duration::from_millis(2400), "too soon");
        let ended = first.attach(None).events;
        assert!(ended.iter().any(|e| matches!(
            e,
            Event::Exit {
                reason: cli_runner_proto::ExitReason::Timeout,
                ..
            }
        )));
        // The slot is free: neither the one that gave way nor a third gets it, the one that waits does.
        for other in ["a", "c"] {
            let answer = inner.login(other, Cli::Agy).await;
            assert_eq!(answer.refusal, Some(Refusal::Busy), "{other}");
        }
        let second = inner.login("b", Cli::Agy).await;
        assert!(second.ok, "{second:?}");
        // Nobody waits any more (the refusals above did not count as waiting): it keeps its time.
        tokio::time::sleep(Duration::from_millis(3500)).await;
        let second = inner.find("b", Cli::Agy, second.login_id.as_deref());
        assert!(!second.unwrap().is_finished());
        runner.shutdown();
    }

    /// T2 #4063 M1: sign-out and account deletion claim the home in one step, so neither a turn nor a sign-in can
    /// start on it between stopping codex and removing the files.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn nothing_starts_on_a_home_while_it_is_removed() {
        let t = tempfile::tempdir().unwrap();
        let fixtures = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/bin");
        let cfg = Config::defaults(t.path().join("homes"), t.path().join("run"), fixtures);
        let runner = start(cfg).await.unwrap();
        let inner = Arc::clone(&runner.inner);
        let uid = inner.uid_for("a").unwrap();
        let account = home::account_dir(&inner.cfg.homes, uid);
        let started = account.join("logout-started");

        for wipe in [false, true] {
            home::ensure_cli_home(&inner.cfg.homes, uid, "codex", None).unwrap();
            // The fake's own logout takes a second here.
            std::fs::write(account.join("slow-logout"), b"").unwrap();
            let _ = std::fs::remove_file(&started);
            let turn = inner.begin_turn("a", Cli::Codex).await.unwrap();
            let removal = tokio::spawn({
                let inner = Arc::clone(&inner);
                async move {
                    if wipe {
                        inner.wipe("a").await
                    } else {
                        inner.logout("a", Cli::Codex).await
                    }
                }
            });
            // Told to stop, and still running: no sign-in gets in.
            turn.cancel.notified().await;
            assert_eq!(
                inner.login("a", Cli::Codex).await.refusal,
                Some(Refusal::Busy)
            );
            drop(turn);
            // The turn is gone and the files are not yet: nothing may start on them.
            let deadline = std::time::Instant::now() + Duration::from_secs(10);
            while !started.exists() {
                assert!(
                    std::time::Instant::now() < deadline,
                    "codex logout did not run"
                );
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            assert!(inner.begin_turn("a", Cli::Codex).await.is_none());
            assert_eq!(
                inner.login("a", Cli::Codex).await.refusal,
                Some(Refusal::Busy)
            );
            // Deleting the account holds every CLI; signing out of codex holds codex only.
            assert_eq!(inner.begin_turn("a", Cli::Claude).await.is_none(), wipe);
            assert!(inner.begin_turn("b", Cli::Codex).await.is_some());
            assert!(removal.await.unwrap().ok);
            assert!(inner.begin_turn("a", Cli::Codex).await.is_some());
        }
        runner.shutdown();
    }

    /// T2 #4063 L9: a status read that overlaps a sign-out or an account deletion saves nothing and makes no home.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_status_read_that_overlaps_a_removal_leaves_nothing() {
        let t = tempfile::tempdir().unwrap();
        let fixtures = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/bin");
        let cfg = Config::defaults(t.path().join("homes"), t.path().join("run"), fixtures);
        let runner = start(cfg).await.unwrap();
        let inner = Arc::clone(&runner.inner);
        let uid = inner.uid_for("a").unwrap();
        let account = home::account_dir(&inner.cfg.homes, uid);
        let dir = home::ensure_cli_home(&inner.cfg.homes, uid, "codex", None).unwrap();
        std::fs::write(dir.join("auth.canary"), b"x").unwrap();
        // The fake answers "signed in" from what it saw, a second later.
        std::fs::write(account.join("slow-status"), b"").unwrap();
        let read = tokio::spawn({
            let inner = Arc::clone(&inner);
            async move {
                // Startup's own version probe may hold codex's one process for a moment.
                while inner.refresh(uid, Cli::Codex).await.is_err() {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            }
        });
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while !account.join("status-started").exists() {
            assert!(std::time::Instant::now() < deadline, "no status read ran");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(inner.logout("a", Cli::Codex).await.ok);
        read.await.unwrap();
        assert_eq!(inner.known(uid, Cli::Codex).unwrap().state, "signed_out");
        assert!(!dir.exists());

        // Claimed for removal: a read makes no home.
        let claim = inner
            .claim_for_removal("a", Some(Cli::Codex))
            .await
            .unwrap();
        inner.refresh(uid, Cli::Codex).await.unwrap();
        assert!(!dir.exists());
        drop(claim);

        // Deleted account (a cancelled sign-in's read can come this late): no home, no status.
        assert!(inner.wipe("a").await.ok);
        inner.refresh(uid, Cli::Codex).await.unwrap();
        assert!(!account.exists());
        assert!(inner.known(uid, Cli::Codex).is_none());
        runner.shutdown();
    }

    /// A probe that never finishes does not hold a request for ever: the wait ends, and the refusal says "starting".
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn the_wait_for_the_version_probes_ends() {
        let t = tempfile::tempdir().unwrap();
        let fixtures = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/bin");
        let cfg = Config::defaults(t.path().join("homes"), t.path().join("run"), fixtures);
        let runner = start(cfg).await.unwrap();
        let inner = Arc::clone(&runner.inner);
        assert!(inner.probed_within(Duration::from_secs(30)).await);
        inner.probed.send_replace(false);
        assert!(!inner.probed_within(Duration::from_millis(50)).await);
        // The probe task ending, however it ends, releases the waiters.
        drop(ProbesDone(Arc::clone(&inner)));
        assert!(inner.probed_within(Duration::from_millis(50)).await);
        inner.probed.send_replace(false);
        assert_eq!(
            serde_json::to_string(&Refusal::Starting).unwrap(),
            "\"starting\""
        );
        runner.shutdown();
    }

    /// After a new image the account's saved version is the old program's: the one read at start is reported.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn the_version_reported_is_the_installed_one() {
        let t = tempfile::tempdir().unwrap();
        let runner = start(test_config(t.path())).await.unwrap();
        let inner = Arc::clone(&runner.inner);
        assert!(inner.probed_within(Duration::from_secs(30)).await);
        let uid = inner.uid_for("h").unwrap();
        inner.set_known(
            uid,
            Cli::Claude,
            Known {
                state: "signed_in".into(),
                version: Some("0.0.1".into()),
                checked_at: Some(now_ms()),
                ..Known::default()
            },
        );
        let version = inner.facts("h", Cli::Claude).version;
        assert_eq!(version.as_deref(), Some("9.9.9"));
        runner.shutdown();
    }

    /// #4072: sign-out and account deletion wait for the account's Claude turn, registered or running, to end.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_removal_waits_for_the_accounts_claude_turn() {
        let t = tempfile::tempdir().unwrap();
        let fixtures = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/bin");
        let cfg = Config::defaults(t.path().join("homes"), t.path().join("run"), fixtures);
        let runner = start(cfg).await.unwrap();
        let inner = Arc::clone(&runner.inner);
        let uid = inner.uid_for("a").unwrap();
        for wipe in [false, true] {
            let dir = home::ensure_cli_home(&inner.cfg.homes, uid, "claude", None).unwrap();
            let turn = inner.begin_turn("a", Cli::Claude).await.unwrap();
            let removal = tokio::spawn({
                let inner = Arc::clone(&inner);
                async move {
                    if wipe {
                        inner.wipe("a").await
                    } else {
                        inner.logout("a", Cli::Claude).await
                    }
                }
            });
            tokio::time::sleep(Duration::from_millis(300)).await;
            assert!(!removal.is_finished(), "it waits for the turn");
            assert!(dir.exists(), "and removes nothing under it");
            drop(turn);
            assert!(removal.await.unwrap().ok);
            assert!(!dir.exists());
        }
        runner.shutdown();
    }

    /// #4073: codex's own logout, which revokes the sign-in, runs even while codex's one process is taken.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_sign_out_runs_the_clis_own_logout_with_every_slot_taken() {
        let t = tempfile::tempdir().unwrap();
        let fixtures = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/bin");
        let cfg = Config::defaults(t.path().join("homes"), t.path().join("run"), fixtures);
        let runner = start(cfg).await.unwrap();
        let inner = Arc::clone(&runner.inner);
        let uid = inner.uid_for("a").unwrap();
        home::ensure_cli_home(&inner.cfg.homes, uid, "codex", None).unwrap();
        // Another account's turn (startup's version probe may hold the one process for a moment).
        let _taken = loop {
            match inner.gate.admit(Cli::Codex) {
                Ok(permit) => break permit,
                Err(_) => tokio::time::sleep(Duration::from_millis(10)).await,
            }
        };
        assert!(inner.logout("a", Cli::Codex).await.ok);
        // The fake's logout leaves its flags beside the home.
        assert!(home::account_dir(&inner.cfg.homes, uid)
            .join("codex.logout")
            .exists());
        runner.shutdown();
    }

    #[test]
    fn codex_status_is_signed_in_only_for_a_chatgpt_sign_in() {
        let st = |code, err: &[u8]| parse_codex_status(code, err).state;
        assert_eq!(st(Some(0), b"Logged in using ChatGPT\n"), "signed_in");
        assert_eq!(st(Some(0), b"\nLogged in using ChatGPT\n"), "signed_in");
        assert_eq!(st(Some(1), b"Not logged in\n"), "signed_out");
        for (code, err) in [
            (Some(0), &b"API key configured - sk-proj-***ABCD\nAuthentication is checked when you send a request.\n"[..]),
            (Some(0), b"Logged in using access token\n"),
            (Some(1), b"Error checking login status: boom\n"),
            (Some(1), b"Logged in using ChatGPT\n"),
            (Some(0), b"Not logged in\n"),
            (None, b""),
            (Some(0), b"Logged in using ChatGPT (forged)\n"),
            (Some(0), b"Logged in using ChatGPT\nextra\n"),
            (Some(1), b"Not logged in\nextra\n"),
            (Some(0), b"Logged in using workload identity\nAccount email: Logged in using ChatGPT\n"),
            (Some(0), b"Logged in using ChatGPT\nLogged in using ChatGPT\n"),
        ] {
            assert_eq!(st(code, err), "needs_attention", "{code:?} {:?}", String::from_utf8_lossy(err));
        }
        let k = parse_codex_status(Some(0), b"Logged in using ChatGPT\n");
        assert_eq!((k.email, k.plan), (None, None));
    }

    #[test]
    fn claude_status_reads_only_its_three_fields() {
        let k = parse_claude_status(
            Some(0),
            br#"{"loggedIn":true,"authMethod":"claude.ai","email":"s@example.com","subscriptionType":"max","orgId":"x"}"#,
        );
        assert_eq!(k.state, "signed_in");
        assert_eq!(k.email.as_deref(), Some("s@example.com"));
        assert_eq!(k.plan.as_deref(), Some("Max"));
        assert_eq!(
            parse_claude_status(Some(1), br#"{"loggedIn":false}"#).state,
            "signed_out"
        );
        assert_eq!(
            parse_claude_status(Some(1), b"Not logged in").state,
            "signed_out"
        );
        assert_eq!(
            parse_claude_status(Some(0), b"???").state,
            "needs_attention"
        );
        assert_eq!(
            parse_version(b"2.1.40 (Claude Code)\n").as_deref(),
            Some("2.1.40")
        );
        assert_eq!(parse_version(b"agy v1.4.2").as_deref(), Some("1.4.2"));
        assert_eq!(parse_version(b"nothing"), None);
    }

    /// #4110: logout reports revokeConfirmed=true when CLI logout succeeds, and reports
    /// revokeConfirmed=false + structured failure kind (failed / timed_out / unavailable) while
    /// still deleting the local home and never leaking token text.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn logout_reports_revoke_outcome_and_never_leaks_tokens_4110() {
        let t = tempfile::tempdir().unwrap();
        let fixtures = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/bin");
        let mut cfg = Config::defaults(t.path().join("homes"), t.path().join("run"), fixtures);
        cfg.logout_timeout = Duration::from_millis(300);
        let runner = start(cfg).await.unwrap();
        let inner = Arc::clone(&runner.inner);
        let uid = inner.uid_for("u-4110").unwrap();
        let account = home::account_dir(&inner.cfg.homes, uid);

        // 1. Revoke OK for claude, codex, and agy -> revoke_confirmed=Some(true), no failure.
        for cli in [Cli::Claude, Cli::Codex, Cli::Agy] {
            let dir = home::ensure_cli_home(&inner.cfg.homes, uid, cli.as_str(), None).unwrap();
            std::fs::write(dir.join("token.canary"), b"SYNTH_CANARY_OK").unwrap();
            let ans = inner.logout("u-4110", cli).await;
            assert!(ans.ok, "{cli:?}: {ans:?}");
            assert_eq!(
                ans.revoke_confirmed,
                Some(true),
                "{cli:?} ok revoke must confirm"
            );
            assert_eq!(
                ans.revoke_failure, None,
                "{cli:?} ok revoke must have no failure"
            );
            assert!(!dir.exists(), "{cli:?} local home must be deleted");
        }

        // 2. Non-zero exit (claude, codex) and ACP JSON-RPC error (agy) -> Failed, home deleted, zero token leak.
        std::fs::write(account.join("fail-logout"), b"").unwrap();
        for cli in [Cli::Claude, Cli::Codex, Cli::Agy] {
            let dir = home::ensure_cli_home(&inner.cfg.homes, uid, cli.as_str(), None).unwrap();
            std::fs::write(dir.join("token.canary"), b"SECRETTOKEN4110").unwrap();
            let ans = inner.logout("u-4110", cli).await;
            assert!(ans.ok, "{cli:?} logout must still succeed locally: {ans:?}");
            assert_eq!(
                ans.revoke_confirmed,
                Some(false),
                "{cli:?} failed revoke must report false"
            );
            assert_eq!(
                ans.revoke_failure,
                Some(RevokeFailure::Failed),
                "{cli:?} must report Failed"
            );
            assert!(
                !dir.exists(),
                "{cli:?} local home must still be deleted on revoke failure"
            );
            let raw = serde_json::to_string(&ans).unwrap();
            assert!(
                !raw.contains("SECRETTOKEN4110"),
                "answer must never leak token text: {raw}"
            );
            assert!(
                !raw.contains("sk-ant-"),
                "answer must never leak token prefix: {raw}"
            );
            assert!(
                !raw.contains("sk-proj-"),
                "answer must never leak token prefix: {raw}"
            );
            assert!(
                !raw.contains("ya29."),
                "answer must never leak token prefix: {raw}"
            );
        }
        let _ = std::fs::remove_file(account.join("fail-logout"));

        // 3. Timeout (claude, codex, agy) -> TimedOut, home deleted, zero token leak.
        std::fs::write(account.join("hang-logout"), b"").unwrap();
        for cli in [Cli::Claude, Cli::Codex, Cli::Agy] {
            let dir = home::ensure_cli_home(&inner.cfg.homes, uid, cli.as_str(), None).unwrap();
            std::fs::write(dir.join("token.canary"), b"SECRETTOKEN4110").unwrap();
            let ans = inner.logout("u-4110", cli).await;
            assert!(
                ans.ok,
                "{cli:?} timed-out logout must still succeed locally: {ans:?}"
            );
            assert_eq!(
                ans.revoke_confirmed,
                Some(false),
                "{cli:?} timeout must report false"
            );
            assert_eq!(
                ans.revoke_failure,
                Some(RevokeFailure::TimedOut),
                "{cli:?} must report TimedOut"
            );
            assert!(
                !dir.exists(),
                "{cli:?} local home must still be deleted on timeout"
            );
            let raw = serde_json::to_string(&ans).unwrap();
            assert!(
                !raw.contains("SECRETTOKEN4110"),
                "timeout answer must never leak token text: {raw}"
            );
        }
        let _ = std::fs::remove_file(account.join("hang-logout"));

        // 4. Missing/unavailable CLI binary while local home exists -> Unavailable, home still deleted.
        runner.shutdown();
        let t2 = tempfile::tempdir().unwrap();
        let cfg2 = Config::defaults(
            t2.path().join("homes"),
            t2.path().join("run"),
            t2.path().join("empty-bin"),
        );
        let runner2 = start(cfg2).await.unwrap();
        let inner2 = Arc::clone(&runner2.inner);
        let uid2 = inner2.uid_for("u-missing").unwrap();
        let dir2 = home::ensure_cli_home(&inner2.cfg.homes, uid2, "claude", None).unwrap();
        let ans2 = inner2.logout("u-missing", Cli::Claude).await;
        assert!(ans2.ok);
        assert_eq!(ans2.revoke_confirmed, Some(false));
        assert_eq!(ans2.revoke_failure, Some(RevokeFailure::Unavailable));
        assert!(
            !dir2.exists(),
            "local home must still be deleted when binary is unavailable"
        );
        runner2.shutdown();
    }

    /// #4110: account wipe records which CLIs had unconfirmed revokes while still removing all homes.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn wipe_records_unconfirmed_revokes_and_deletes_homes_4110() {
        let t = tempfile::tempdir().unwrap();
        let fixtures = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/bin");
        let cfg = Config::defaults(t.path().join("homes"), t.path().join("run"), fixtures);
        let runner = start(cfg).await.unwrap();
        let inner = Arc::clone(&runner.inner);

        // Wipe with failing logout -> records unconfirmed CLIs, still deletes account dir.
        let uid_fail = inner.uid_for("u-wipe-fail").unwrap();
        let acct_fail = home::account_dir(&inner.cfg.homes, uid_fail);
        home::ensure_cli_home(&inner.cfg.homes, uid_fail, "claude", None).unwrap();
        home::ensure_cli_home(&inner.cfg.homes, uid_fail, "codex", None).unwrap();
        std::fs::write(acct_fail.join("fail-logout"), b"").unwrap();
        let ans_fail = inner.wipe("u-wipe-fail").await;
        assert!(ans_fail.ok);
        assert_eq!(ans_fail.revoke_confirmed, Some(false));
        let unconfirmed = ans_fail.unconfirmed_revokes.clone().unwrap_or_default();
        assert!(
            unconfirmed.contains(&Cli::Claude),
            "expected claude in {unconfirmed:?}"
        );
        assert!(
            unconfirmed.contains(&Cli::Codex),
            "expected codex in {unconfirmed:?}"
        );
        assert!(
            !acct_fail.exists(),
            "account directory must still be deleted"
        );
        let raw = serde_json::to_string(&ans_fail).unwrap();
        assert!(
            !raw.contains("SECRETTOKEN4110"),
            "wipe answer must never leak tokens: {raw}"
        );

        // Wipe with succeeding logout -> revoke_confirmed=Some(true), unconfirmed_revokes=None.
        let uid_ok = inner.uid_for("u-wipe-ok").unwrap();
        let acct_ok = home::account_dir(&inner.cfg.homes, uid_ok);
        home::ensure_cli_home(&inner.cfg.homes, uid_ok, "claude", None).unwrap();
        let ans_ok = inner.wipe("u-wipe-ok").await;
        assert!(ans_ok.ok);
        assert_eq!(ans_ok.revoke_confirmed, Some(true));
        assert_eq!(ans_ok.unconfirmed_revokes, None);
        assert!(!acct_ok.exists());
        runner.shutdown();
    }

    #[test]
    fn chmod_precedes_lchown_so_fowner_is_never_needed() {
        use std::cell::{Cell, RefCell};
        for (label, mode) in [("key", 0o400_u32), ("socket", 0o600_u32)] {
            let owner_uid = Cell::new(0_u32);
            let log = RefCell::new(Vec::new());
            let res = set_mode_then_owner_with(
                mode,
                Some((Some(10001), Some(10001))),
                |m| {
                    // Simulate kernel without CAP_FOWNER: chmod fails EPERM if file is no longer owned by euid 0.
                    if owner_uid.get() != 0 {
                        return Err(std::io::Error::from(rustix::io::Errno::PERM));
                    }
                    log.borrow_mut().push(format!("chmod:{m:04o}"));
                    Ok(())
                },
                |uid, gid| {
                    if let Some(u) = uid {
                        owner_uid.set(u);
                    }
                    log.borrow_mut().push(format!("lchown:{uid:?}:{gid:?}"));
                    Ok(())
                },
            );
            assert!(
                res.is_ok(),
                "{label}: expected chmod-before-lchown to succeed without FOWNER: {res:?}"
            );
            assert_eq!(
                log.into_inner(),
                vec![
                    format!("chmod:{mode:04o}"),
                    "lchown:Some(10001):Some(10001)".to_string(),
                ],
                "{label}: chmod must execute before lchown"
            );
            assert_eq!(owner_uid.get(), 10001);
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn start_sets_key_0400_and_socket_0600_with_privileged_self_uid() {
        let t = tempfile::tempdir().unwrap();
        let fixtures = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/bin");
        let mut cfg = Config::defaults(t.path().join("homes"), t.path().join("run"), fixtures);
        // Exercise the privileged peer_uid lchown branch without CAP_FOWNER by chowning to our own euid.
        let me = rustix::process::geteuid().as_raw();
        cfg.privileged = true;
        cfg.peer_uid = Some(me);
        let key_path = cfg.key_file.clone();
        let sock_path = cfg.socket.clone();
        let runner = start(cfg).await.unwrap();
        let key_mode = std::fs::symlink_metadata(&key_path)
            .unwrap()
            .permissions()
            .mode()
            & 0o7777;
        let sock_mode = std::fs::symlink_metadata(&sock_path)
            .unwrap()
            .permissions()
            .mode()
            & 0o7777;
        assert_eq!(key_mode, 0o400, "runner.key must be 0400");
        assert_eq!(sock_mode, 0o600, "runner.sock must be 0600");
        // Verify no private staging directories leaked next to runner.sock, and the
        // atomically renamed listener accepts real UnixStream connections.
        let run_dir = sock_path.parent().unwrap();
        let leftovers: Vec<_> = std::fs::read_dir(run_dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().starts_with(".b"))
            .collect();
        assert!(leftovers.is_empty(), "leftover staging dirs: {leftovers:?}");
        assert!(
            UnixStream::connect(&sock_path).await.is_ok(),
            "renamed private socket must accept connections"
        );
        runner.shutdown();
    }

    #[test]
    fn set_mode_then_owner_with_skips_owner_when_set_mode_fails() {
        use std::cell::Cell;
        let owner_called = Cell::new(false);
        let res = set_mode_then_owner_with(
            0o600,
            Some((Some(10001), Some(10001))),
            |_| Err(std::io::Error::from(rustix::io::Errno::PERM)),
            |_, _| {
                owner_called.set(true);
                Ok(())
            },
        );
        assert!(res.is_err(), "set_mode error must propagate");
        assert_eq!(
            res.unwrap_err().kind(),
            std::io::ErrorKind::PermissionDenied
        );
        assert!(
            !owner_called.get(),
            "set_owner must never be invoked after set_mode fails"
        );
    }

    #[test]
    fn set_mode_then_owner_with_propagates_owner_error_and_handles_none_owner() {
        use std::cell::Cell;
        let mode_called = Cell::new(false);
        let err_res = set_mode_then_owner_with(
            0o400,
            Some((Some(10001), Some(10001))),
            |_| {
                mode_called.set(true);
                Ok(())
            },
            |_, _| Err(std::io::Error::from(rustix::io::Errno::PERM)),
        );
        assert!(mode_called.get());
        assert!(err_res.is_err(), "set_owner error must propagate");
        assert_eq!(
            err_res.unwrap_err().kind(),
            std::io::ErrorKind::PermissionDenied
        );

        let owner_called = Cell::new(false);
        let none_res = set_mode_then_owner_with(
            0o400,
            None,
            |m| {
                assert_eq!(m, 0o400);
                Ok(())
            },
            |_, _| {
                owner_called.set(true);
                Ok(())
            },
        );
        assert!(none_res.is_ok());
        assert!(
            !owner_called.get(),
            "set_owner must not be called when owner is None"
        );
    }

    #[test]
    fn bind_private_socket_rejects_symlink_parent_directory() {
        let t = tempfile::tempdir().unwrap();
        let real_dir = t.path().join("real");
        std::fs::create_dir_all(&real_dir).unwrap();
        let sym_dir = t.path().join("sym");
        std::os::unix::fs::symlink(&real_dir, &sym_dir).unwrap();
        let res = bind_private_socket(&sym_dir.join("runner.sock"), None);
        assert!(
            res.is_err(),
            "bind_private_socket must refuse a symlinked parent directory"
        );
    }

    #[tokio::test]
    async fn bind_private_socket_replaces_existing_symlink_without_touching_target() {
        let t = tempfile::tempdir().unwrap();
        let run_dir = t.path().join("run");
        std::fs::create_dir_all(&run_dir).unwrap();
        std::fs::set_permissions(&run_dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        let target = t.path().join("untouched.txt");
        std::fs::write(&target, b"keep-me").unwrap();
        let sock_path = run_dir.join("runner.sock");
        std::os::unix::fs::symlink(&target, &sock_path).unwrap();

        let _listener = bind_private_socket(&sock_path, None).unwrap();
        use std::os::unix::fs::FileTypeExt;
        let meta = std::fs::symlink_metadata(&sock_path).unwrap();
        assert!(
            !meta.file_type().is_symlink(),
            "pre-existing symlink must be replaced"
        );
        assert!(
            meta.file_type().is_socket(),
            "published path must be a Unix socket"
        );
        assert_eq!(meta.permissions().mode() & 0o7777, 0o600);
        assert_eq!(
            std::fs::read(&target).unwrap(),
            b"keep-me",
            "symlink target must remain untouched"
        );
        let leftovers: Vec<_> = std::fs::read_dir(&run_dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().starts_with(".b"))
            .collect();
        assert!(leftovers.is_empty(), "leftover staging dirs: {leftovers:?}");
    }

    #[tokio::test]
    async fn bind_private_socket_fails_closed_on_existing_directory_and_cleans_stage() {
        let t = tempfile::tempdir().unwrap();
        let run_dir = t.path().join("run");
        std::fs::create_dir_all(&run_dir).unwrap();
        std::fs::set_permissions(&run_dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        let sock_dir = run_dir.join("runner.sock");
        std::fs::create_dir_all(&sock_dir).unwrap();

        let res = bind_private_socket(&sock_dir, None);
        assert!(
            res.is_err(),
            "pre-existing directory at socket_path must fail"
        );
        assert!(
            sock_dir.is_dir(),
            "pre-existing directory must remain intact"
        );
        let leftovers: Vec<_> = std::fs::read_dir(&run_dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().starts_with(".b"))
            .collect();
        assert!(leftovers.is_empty(), "leftover staging dirs: {leftovers:?}");
    }
}
