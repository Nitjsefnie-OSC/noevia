//! Slice 3a: owner-started Claude turns through the sidecar (deploy/cli-runner/sidecar, the Claude Agent SDK glue).
//!
//! - One sidecar process per account, started on that account's first turn under the account's own uid (the same
//!   `__exec` wrapper as every CLI: no new privileges, its own session and process group). It listens on a unix socket
//!   in the account's claude home (0600, owned by the account); only this runner (root, as web's relay) talks to it.
//!   Web never sees the homes. That path is the account's to write (T2 #3966 H1): the runner never follows it blindly.
//!   It is looked at with lstat (a symlink or anything but a socket is not the sidecar's), and after connecting the
//!   peer must be the tracked sidecar process (SO_PEERCRED: its pid, and its uid when CLIs run under their own uids).
//!   Anything else is refused, logged, and the account's sidecar is stopped (the next turn starts a fresh one).
//! - Its environment is built here from a fixed list (nothing inherited): the claude home, the pinned `claude`
//!   binary, and claude's own egress grant (slice 1b). No API key, no other CLI's grant.
//! - A sidecar idle for [`IDLE`] is stopped; logout and account deletion stop it before the home is deleted.
//! - Address space is not capped for it (`RLIMIT_AS` 0): Node's V8 reserves several GiB of address space it does not
//!   use, and the claude child inherits the rlimits. Memory is bounded by the container's cgroup and the admission
//!   rule; open files and processes keep their caps.
//! - The runner speaks HTTP/1.0 to it (one request per connection; Node then streams the NDJSON body without chunked
//!   framing and closes), and relays only the event kinds the glue emits ([`relay_line`]).

use crate::config::Config;
use crate::home::as_account;
use cli_runner_proto::Cli;
use std::collections::HashMap;
use std::os::unix::fs::FileTypeExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;

/// A sidecar unused this long is stopped.
pub const IDLE: Duration = Duration::from_secs(10 * 60);
/// How long a new sidecar may take to listen on its socket.
const START_WAIT: Duration = Duration::from_secs(15);
/// The event kinds turn-claude.mjs emits; anything else is dropped.
pub const EVENT_KINDS: [&str; 6] = ["init", "text", "tool_use", "rate_limit", "result", "error"];
/// The longest event line relayed.
pub const MAX_EVENT_LINE: usize = 64 * 1024;

/// The socket in an account's claude home.
pub fn socket_path(home: &Path) -> PathBuf {
    home.join(".sidecar.sock")
}

/// Where an account's sidecar listens, and which process must be listening there.
#[derive(Debug, Clone)]
pub struct Endpoint {
    pub socket: PathBuf,
    /// The account.
    pub uid: u32,
    /// The sidecar's pid (the `__exec` wrapper execs node, so it is the spawned child's).
    pub pid: u32,
    /// Whether the peer's uid must be the account's (CLIs run under their own uids).
    pub check_uid: bool,
}

impl Endpoint {
    /// Whose file rights reach the socket ([`as_account`]).
    fn owner(&self) -> Option<u32> {
        self.check_uid.then_some(self.uid)
    }

    /// Connects with the account's own rights. Never waits: an account that does not accept gets an error at once.
    fn connect(&self) -> std::io::Result<UnixStream> {
        use rustix::net::{connect, socket_with, AddressFamily, SocketFlags, SocketType};
        let addr = rustix::net::SocketAddrUnix::new(&self.socket)?;
        let socket = as_account(self.owner(), || {
            let flags = SocketFlags::NONBLOCK | SocketFlags::CLOEXEC;
            let socket = socket_with(AddressFamily::UNIX, SocketType::STREAM, flags, None)?;
            connect(&socket, &addr)?;
            Ok(socket)
        })?;
        UnixStream::from_std(socket.into())
    }

    /// Whether somebody listens on the socket yet. Its file is there from `bind`, but until `listen` a connection is
    /// refused. Nothing is sent, and who listens is still checked by [`request`].
    fn listens(&self) -> bool {
        !matches!(self.connect(), Err(e) if e.kind() == std::io::ErrorKind::ConnectionRefused)
    }
}

/// Whether `path` is itself a socket: lstat, so a symlink the account put there is never followed.
fn is_socket(path: &Path, owner: Option<u32>) -> bool {
    as_account(owner, || std::fs::symlink_metadata(path)).is_ok_and(|m| m.file_type().is_socket())
}

/// Whether the peer of a connection to `ep` is that account's sidecar.
pub fn peer_is_sidecar(peer_pid: Option<i32>, peer_uid: u32, ep: &Endpoint) -> bool {
    peer_pid.and_then(|p| u32::try_from(p).ok()) == Some(ep.pid)
        && (!ep.check_uid || peer_uid == ep.uid)
}

/// The sidecar's environment: a fixed list, nothing inherited.
pub fn sidecar_env(cfg: &Config, home: &Path) -> Vec<(String, String)> {
    let h = home.display().to_string();
    let tmp = home.join(".tmp").display().to_string();
    let mut env = vec![
        ("PATH".to_owned(), cfg.child_path()),
        ("LANG".to_owned(), "C.UTF-8".to_owned()),
        ("HOME".to_owned(), h.clone()),
        ("TMPDIR".to_owned(), tmp.clone()),
        ("SIDECAR_HOME".to_owned(), h),
        ("SIDECAR_TMP".to_owned(), tmp),
        (
            "SIDECAR_SOCKET".to_owned(),
            socket_path(home).display().to_string(),
        ),
        (
            "SIDECAR_CLAUDE_BIN".to_owned(),
            cfg.bin(Cli::Claude).display().to_string(),
        ),
    ];
    // claude's own egress grant (slice 1b) or the single test proxy; none = the sidecar refuses turns.
    let proxy = match &cfg.egress_proxy {
        Some(base) => cfg
            .egress_tokens
            .get(&Cli::Claude)
            .map(|t| crate::egress::proxy_url(base, t)),
        None => cfg.https_proxy.clone(),
    };
    if let Some(p) = proxy {
        env.push(("SIDECAR_PROXY".to_owned(), p));
    }
    if cfg.sidecar_allow_no_proxy && !cfg.privileged {
        env.push(("SIDECAR_ALLOW_NO_PROXY".to_owned(), "1".to_owned()));
    }
    env
}

/// Whether the sidecar can run at all (its interpreter and script are in the image).
pub fn installed(cfg: &Config) -> bool {
    cfg.sidecar_node.is_file() && cfg.sidecar_script.is_file()
}

fn command(cfg: &Config, uid: u32, home: &Path) -> Command {
    let limits = cfg.limits(Cli::Claude);
    let nproc = if cfg.privileged { limits.nproc } else { 0 };
    let mut cmd = match &cfg.exec_helper {
        Some(helper) => {
            let mut c = Command::new(helper);
            c.arg(crate::spawn::EXEC_ARG)
                .arg("0")
                .arg(limits.nofile.to_string())
                .arg(nproc.to_string())
                .arg("0")
                .arg("--")
                .arg(&cfg.sidecar_node)
                .arg(&cfg.sidecar_script);
            c
        }
        None => {
            let mut c = Command::new(&cfg.sidecar_node);
            c.arg(&cfg.sidecar_script).process_group(0);
            c
        }
    };
    cmd.env_clear()
        .envs(sidecar_env(cfg, home))
        .current_dir(home)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    if cfg.privileged {
        cmd.uid(uid).gid(uid);
    }
    cmd
}

struct Proc {
    child: Child,
    socket: PathBuf,
    check_uid: bool,
    last_used: Instant,
}

impl Proc {
    /// Stops it: SIGKILL to its process group only while the child is not yet reaped (a reaped child's pid may already
    /// belong to someone else; T2 #3966 round 2), then reaps it.
    fn end(&mut self) {
        if matches!(self.child.try_wait(), Ok(None)) {
            crate::spawn::kill_group(self.child.id());
        }
        let _ = self.child.wait();
    }

    fn endpoint(&self, uid: u32) -> Endpoint {
        Endpoint {
            socket: self.socket.clone(),
            uid,
            pid: self.child.id(),
            check_uid: self.check_uid,
        }
    }
}

#[derive(Default)]
pub struct Sidecars {
    procs: Mutex<HashMap<u32, Proc>>,
}

impl Sidecars {
    /// The account's running sidecar, starting one when there is none, it died, or its socket is not a socket (a
    /// symlink or anything else the account put in its place).
    pub async fn ensure(&self, cfg: &Config, uid: u32, home: &Path) -> std::io::Result<Endpoint> {
        let socket = socket_path(home);
        let owner = cfg.privileged.then_some(uid);
        let started;
        {
            let mut procs = self
                .procs
                .lock()
                .map_err(|_| std::io::Error::other("lock"))?;
            if let Some(p) = procs.get_mut(&uid) {
                if matches!(p.child.try_wait(), Ok(None)) && is_socket(&p.socket, owner) {
                    p.last_used = Instant::now();
                    return Ok(p.endpoint(uid));
                }
                let mut old = procs
                    .remove(&uid)
                    .ok_or_else(|| std::io::Error::other("gone"))?;
                old.end();
            }
            let _ = as_account(owner, || std::fs::remove_file(&socket));
            let child = command(cfg, uid, home).spawn()?;
            started = child.id();
            procs.insert(
                uid,
                Proc {
                    child,
                    socket: socket.clone(),
                    check_uid: cfg.privileged,
                    last_used: Instant::now(),
                },
            );
        }
        let deadline = Instant::now() + START_WAIT;
        let ep = Endpoint {
            socket: socket.clone(),
            uid,
            pid: started,
            check_uid: cfg.privileged,
        };
        while !(is_socket(&socket, owner) && ep.listens()) {
            if Instant::now() > deadline {
                self.stop(uid);
                return Err(std::io::Error::new(
                    std::io::ErrorKind::TimedOut,
                    "the sidecar did not start",
                ));
            }
            // Stopped while it starts (sign-out, deletion): nothing to wait for any more.
            let wanted = self
                .procs
                .lock()
                .is_ok_and(|m| m.get(&uid).is_some_and(|p| p.child.id() == started));
            if !wanted {
                return Err(std::io::Error::other("the sidecar was stopped"));
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        self.procs
            .lock()
            .ok()
            .and_then(|m| m.get(&uid).map(|p| p.endpoint(uid)))
            .ok_or_else(|| std::io::Error::other("the sidecar went away"))
    }

    /// The running sidecar, if any (a cancel never starts one).
    pub fn running(&self, uid: u32) -> Option<Endpoint> {
        let mut procs = self.procs.lock().ok()?;
        let p = procs.get_mut(&uid)?;
        matches!(p.child.try_wait(), Ok(None)).then(|| p.endpoint(uid))
    }

    /// The pid of an account's sidecar (tests and logs only).
    pub fn pid(&self, uid: u32) -> Option<u32> {
        self.procs.lock().ok()?.get(&uid).map(|p| p.child.id())
    }

    pub fn touch(&self, uid: u32) {
        if let Ok(mut procs) = self.procs.lock() {
            if let Some(p) = procs.get_mut(&uid) {
                p.last_used = Instant::now();
            }
        }
    }

    /// Stops an account's sidecar (logout, deletion, idle).
    pub fn stop(&self, uid: u32) {
        let p = self.procs.lock().ok().and_then(|mut m| m.remove(&uid));
        if let Some(mut p) = p {
            p.end();
            let owner = p.check_uid.then_some(uid);
            let _ = as_account(owner, || std::fs::remove_file(&p.socket));
        }
    }

    /// Stops every sidecar idle longer than `idle` (and forgets dead ones).
    pub fn reap(&self, idle: Duration) {
        let stale: Vec<u32> = self
            .procs
            .lock()
            .map(|mut m| {
                m.iter_mut()
                    .filter_map(|(u, p)| {
                        (!matches!(p.child.try_wait(), Ok(None)) || p.last_used.elapsed() > idle)
                            .then_some(*u)
                    })
                    .collect()
            })
            .unwrap_or_default();
        for uid in stale {
            self.stop(uid);
        }
    }

    pub fn stop_all(&self) {
        let uids: Vec<u32> = self
            .procs
            .lock()
            .map(|m| m.keys().copied().collect())
            .unwrap_or_default();
        for uid in uids {
            self.stop(uid);
        }
    }
}

/// One HTTP/1.0 request to the account's sidecar. Returns the status and the body reader (positioned after the
/// headers). A socket path that is not a socket, or a peer that is not the tracked sidecar, is refused with
/// `PermissionDenied` before a byte is sent (T2 #3966 H1).
pub async fn request(
    ep: &Endpoint,
    method: &str,
    path: &str,
    body: &[u8],
) -> std::io::Result<(u16, BufReader<UnixStream>)> {
    if !is_socket(&ep.socket, ep.owner()) {
        eprintln!(
            "cli-runner: refusing the sidecar socket of uid {}: it is not a socket (a symlink or something else)",
            ep.uid
        );
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "not the sidecar's socket",
        ));
    }
    let mut s = ep.connect()?;
    let cred = s.peer_cred()?;
    if !peer_is_sidecar(cred.pid(), cred.uid(), ep) {
        eprintln!(
            "cli-runner: refusing the sidecar socket of uid {}: its peer (pid {:?}, uid {}) is not that account's sidecar (pid {})",
            ep.uid,
            cred.pid(),
            cred.uid(),
            ep.pid
        );
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "not the sidecar",
        ));
    }
    let head = format!(
        "{method} {path} HTTP/1.0\r\nHost: sidecar\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n",
        body.len()
    );
    s.write_all(head.as_bytes()).await?;
    s.write_all(body).await?;
    s.flush().await?;
    let mut r = BufReader::new(s);
    let mut status_line = String::new();
    r.read_line(&mut status_line).await?;
    let status = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|c| c.parse::<u16>().ok())
        .ok_or_else(|| std::io::Error::other("bad status line"))?;
    loop {
        let mut h = String::new();
        if r.read_line(&mut h).await? == 0 || h == "\r\n" || h == "\n" {
            break;
        }
        if h.len() > 8192 {
            return Err(std::io::Error::other("header too long"));
        }
    }
    Ok((status, r))
}

/// Reads the next body line (at most [`MAX_EVENT_LINE`] bytes; a longer one is skipped whole). `None` at the end.
pub async fn next_line(r: &mut BufReader<UnixStream>) -> std::io::Result<Option<Vec<u8>>> {
    next_line_max(r, MAX_EVENT_LINE).await
}

/// [`next_line`] for any reader, with the longest line kept.
pub async fn next_line_max(
    r: &mut (impl tokio::io::AsyncBufRead + Unpin),
    max: usize,
) -> std::io::Result<Option<Vec<u8>>> {
    let mut buf = Vec::new();
    let mut too_long = false;
    loop {
        let mut chunk = Vec::new();
        let n = (&mut *r)
            .take(u64::try_from(max + 1).unwrap_or(u64::MAX))
            .read_until(b'\n', &mut chunk)
            .await?;
        if n == 0 {
            return Ok(if buf.is_empty() || too_long {
                None
            } else {
                Some(buf)
            });
        }
        let ended = chunk.last() == Some(&b'\n');
        if !too_long {
            buf.extend_from_slice(&chunk);
            if buf.len() > max + 1 {
                too_long = true;
                buf.clear();
            }
        }
        if ended {
            if too_long {
                too_long = false;
                continue;
            }
            return Ok(Some(buf));
        }
    }
}

/// The event to relay for one sidecar line: a JSON object whose `type` is one the glue emits; `None` otherwise.
pub fn relay_line(line: &[u8]) -> Option<serde_json::Value> {
    if line.len() > MAX_EVENT_LINE + 1 {
        return None;
    }
    let v: serde_json::Value = serde_json::from_slice(line).ok()?;
    let kind = v.as_object()?.get("type")?.as_str()?;
    EVENT_KINDS.contains(&kind).then_some(v)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    #[test]
    fn only_the_tracked_sidecar_is_its_peer() {
        let ep = |check_uid| super::Endpoint {
            socket: "/homes/20001/claude/.sidecar.sock".into(),
            uid: 20001,
            pid: 4242,
            check_uid,
        };
        assert!(super::peer_is_sidecar(Some(4242), 20001, &ep(true)));
        assert!(
            !super::peer_is_sidecar(Some(4243), 20001, &ep(true)),
            "another process"
        );
        assert!(!super::peer_is_sidecar(None, 20001, &ep(true)), "no pid");
        assert!(
            !super::peer_is_sidecar(Some(-1), 20001, &ep(true)),
            "a bad pid"
        );
        assert!(
            !super::peer_is_sidecar(Some(4242), 20002, &ep(true)),
            "another account's uid"
        );
        assert!(
            super::peer_is_sidecar(Some(4242), 1000, &ep(false)),
            "unprivileged: everything runs as one uid"
        );
    }

    use super::*;

    #[test]
    fn only_the_glue_s_event_kinds_are_relayed() {
        assert!(relay_line(br#"{"type":"text","text":"hi"}"#).is_some());
        assert!(relay_line(br#"{"type":"result","usage":{}}"#).is_some());
        for bad in [
            &br#"{"type":"bogus"}"#[..],
            br#"{"text":"no type"}"#,
            br#"["type","text"]"#,
            b"not json",
            b"",
        ] {
            assert!(
                relay_line(bad).is_none(),
                "{}",
                String::from_utf8_lossy(bad)
            );
        }
        let long = format!(
            r#"{{"type":"text","text":"{}"}}"#,
            "x".repeat(MAX_EVENT_LINE + 10)
        );
        assert!(relay_line(long.as_bytes()).is_none());
    }

    #[test]
    fn the_environment_is_a_fixed_list_with_claude_s_grant_only() {
        let mut cfg = Config::defaults(
            PathBuf::from("/h"),
            PathBuf::from("/r"),
            PathBuf::from("/b"),
        );
        cfg.egress_proxy = Some("http://cli-egress:8041".into());
        cfg.egress_tokens.insert(Cli::Claude, "c".repeat(64));
        cfg.egress_tokens.insert(Cli::Agy, "a".repeat(64));
        let env = sidecar_env(&cfg, Path::new("/h/20001/claude"));
        let get = |k: &str| env.iter().find(|(n, _)| n == k).map(|(_, v)| v.clone());
        assert_eq!(get("SIDECAR_HOME").as_deref(), Some("/h/20001/claude"));
        assert_eq!(
            get("SIDECAR_SOCKET").as_deref(),
            Some("/h/20001/claude/.sidecar.sock")
        );
        assert_eq!(get("SIDECAR_CLAUDE_BIN").as_deref(), Some("/b/claude"));
        assert_eq!(
            get("SIDECAR_PROXY"),
            Some(format!("http://cli:{}@cli-egress:8041", "c".repeat(64)))
        );
        assert!(
            !env.iter().any(|(_, v)| v.contains(&"a".repeat(64))),
            "never agy's grant"
        );
        assert!(!env
            .iter()
            .any(|(k, _)| k.starts_with("ANTHROPIC") || k.contains("KEY")));
        assert_eq!(get("SIDECAR_ALLOW_NO_PROXY"), None);
        // The test flag passes only in the unprivileged test mode.
        cfg.sidecar_allow_no_proxy = true;
        cfg.privileged = true;
        assert_eq!(
            sidecar_env(&cfg, Path::new("/h/1/claude"))
                .iter()
                .find(|(k, _)| k == "SIDECAR_ALLOW_NO_PROXY"),
            None
        );
    }
}
