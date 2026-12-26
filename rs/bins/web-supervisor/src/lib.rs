//! Native port of noevia `build/web-supervisor.sh`, the web image's entrypoint (shipped in the web
//! image at `/usr/local/bin/noevia-web-supervisor`; enabled by `NOEVIA_WEB_SUPERVISOR_RUST=1`,
//! default OFF until the release cutover).
//!
//! noevia-server faces the network on UI_HOST:UI_PORT with Node behind it on UI_PORT+1000. Before
//! either starts, the selected front's `--features` is paired with the installed Core (its files and
//! exported markers): old/old and new/new start, a mix exits 2. Then both run under one pair lock
//! with a per-start store secret and start id; if either exits the other is stopped (the front
//! first, bounded, then Core) and the container exits non-zero; SIGTERM/SIGINT exit 0.
//!
//! Behaviour oracle: tests/parity/test-web-supervisor.sh (the script's own suite, copied with the
//! script at noevia 11bf2da7) runs against this binary in tests/parity.rs.

pub mod env;
pub mod pairing;
pub mod plan;
pub mod profile;
pub mod supervise;

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use env::Env;
use pairing::{CoreView, End, NodeOut, Refusal};

/// How long one `node -e` probe or the `--features` query may run before it is stopped (TERM, then
/// KILL two seconds later). Every one is bounded, so a hanging require cannot hold the container's start
/// forever. A machine that has just stalled needs much longer than the script's 10 s (noevia#2702), and a
/// probe that is stopped is reported as slow ([`pairing::End::Slow`]), never read as a wrong version.
pub const PROBE_TIMEOUT: Duration = Duration::from_secs(60);
const PROBE_KILL_AFTER: Duration = Duration::from_secs(2);

/// Runs a command with the given environment, stdout captured, stderr dropped, bounded in time (`limit`).
pub fn run_bounded(mut cmd: Command, env: &Env, cwd: &Path, limit: Duration) -> NodeOut {
    cmd.env_clear()
        .envs(env.vars())
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        // A group of its own, so what the probe started ends with it.
        .process_group(0);
    let Ok(mut child) = cmd.spawn() else {
        return NodeOut {
            end: End::NotStarted,
            ..NodeOut::default()
        };
    };
    let group = i32::try_from(child.id()).map(nix::unistd::Pid::from_raw);
    let signal_group = |signal| {
        if let Ok(group) = group {
            let _ = nix::sys::signal::killpg(group, signal);
        }
    };
    let (send, printed) = std::sync::mpsc::channel();
    if let Some(mut out) = child.stdout.take() {
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = out.read_to_end(&mut buf);
            let _ = send.send(buf);
        });
    }
    let started = Instant::now();
    let mut termed = false;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) => {}
            Err(_) => break None,
        }
        let elapsed = started.elapsed();
        if !termed && elapsed >= limit {
            signal_group(nix::sys::signal::Signal::SIGTERM);
            termed = true;
        } else if elapsed >= limit + PROBE_KILL_AFTER {
            let _ = child.kill();
            let _ = child.wait();
            break None;
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    signal_group(nix::sys::signal::Signal::SIGKILL);
    // Whoever left the group and still holds the output cannot hold the start.
    let printed = printed.recv_timeout(PROBE_KILL_AFTER);
    let ended = status.is_some_and(|s| s.signal().is_none());
    let end = match (termed || printed.is_err(), ended) {
        (true, _) => End::Slow,
        (false, true) => End::Ran,
        (false, false) => End::Crashed,
    };
    let stdout = printed.unwrap_or_default();
    NodeOut {
        ok: end == End::Ran && status.is_some_and(|s| s.success()),
        end,
        stdout: String::from_utf8_lossy(&stdout).into_owned(),
    }
}

/// The installed Core in the working directory.
pub struct FsCore<'a> {
    pub dir: PathBuf,
    pub env: &'a Env,
}

impl FsCore<'_> {
    fn path(&self, rel: &str) -> PathBuf {
        self.dir.join(rel)
    }
}

impl CoreView for FsCore<'_> {
    fn read(&self, rel: &str) -> Option<String> {
        std::fs::read(self.path(rel))
            .ok()
            .map(|b| String::from_utf8_lossy(&b).into_owned())
    }
    fn exists(&self, rel: &str) -> bool {
        self.path(rel).exists()
    }
    fn is_file(&self, rel: &str) -> bool {
        self.path(rel).is_file()
    }
    fn node(&self, script: &str, args: &[String]) -> NodeOut {
        let mut cmd = Command::new("node");
        cmd.arg("-e").arg(script).args(args);
        run_bounded(cmd, self.env, &self.dir, PROBE_TIMEOUT)
    }
    fn has_node(&self) -> bool {
        on_path(self.env.get("PATH"), "node")
    }
    fn abs(&self, rel: &str) -> String {
        self.path(rel).to_string_lossy().into_owned()
    }
}

/// `command -v <name>` for a plain name: an executable file in one PATH directory.
pub fn on_path(path: &str, name: &str) -> bool {
    path.split(':')
        .map(|d| if d.is_empty() { "." } else { d })
        .any(|d| executable(&Path::new(d).join(name)))
}

/// `[ -x path ]`.
pub fn executable(path: &Path) -> bool {
    nix::unistd::access(path, nix::unistd::AccessFlags::X_OK).is_ok()
}

/// Hardens this process against core dumps and same-uid memory inspection before any secret is made
/// (same two calls as noevia-server's `harden_process_memory`, #4190, which the front already makes):
/// `RLIMIT_CORE` 0/0 so a crash writes no core file, and `PR_SET_DUMPABLE=0` so `/proc/<pid>/{mem,environ,fd}`
/// and `ptrace`/`process_vm_readv` of this process are refused to a same-uid process. The core limit is
/// inherited by both children (Core included); the dumpable flag is not (`execve` resets it).
/// Fails closed: the caller exits 2.
///
/// Note: `RLIMIT_CORE` 0 does not stop a host that pipes core dumps to a helper (core(5): the limit is ignored
/// for a pipe pattern); only the dumpable flag does, and Core (Node) cannot set it. That host setting is the
/// operator's to check (owner-loop spec AT-25).
pub fn harden_process_memory() -> Result<(), String> {
    nix::sys::resource::setrlimit(nix::sys::resource::Resource::RLIMIT_CORE, 0, 0)
        .map_err(|e| format!("cannot disable core dumps (RLIMIT_CORE=0): {e}"))?;
    #[cfg(target_os = "linux")]
    nix::sys::prctl::set_dumpable(false)
        .map_err(|e| format!("cannot set PR_SET_DUMPABLE=0: {e}"))?;
    Ok(())
}

/// What the kernel says about this process now (read back, not assumed), for `--check` and the tests.
pub fn memory_hardening_state() -> String {
    let core = nix::sys::resource::getrlimit(nix::sys::resource::Resource::RLIMIT_CORE)
        .map_or_else(
            |e| format!("unknown ({e})"),
            |(soft, hard)| format!("{soft}/{hard}"),
        );
    #[cfg(target_os = "linux")]
    let dumpable = nix::sys::prctl::get_dumpable().map_or_else(
        |e| format!("unknown ({e})"),
        |d| if d { "1" } else { "0" }.to_owned(),
    );
    #[cfg(not(target_os = "linux"))]
    let dumpable = "n/a".to_owned();
    format!("RLIMIT_CORE={core} dumpable={dumpable}")
}

fn random(n: usize) -> Vec<u8> {
    let mut buf = vec![0u8; n];
    match std::fs::File::open("/dev/urandom").and_then(|mut f| f.read_exact(&mut buf)) {
        Ok(()) => buf,
        Err(_) => {
            zeroize::Zeroize::zeroize(&mut buf);
            Vec::new()
        }
    }
}

/// Everything before the launch: the refusal (exit 2) or the plan.
pub fn prepare(
    env: &mut Env,
    cwd: &Path,
    warn: &mut dyn FnMut(String),
) -> Result<plan::Launch, Refusal> {
    for w in env.scrub() {
        warn(w);
    }
    let env: &Env = env;
    // Rust is the only front (#1071, #2094): unset or empty means rust.
    match env.get_or("NOEVIA_FRONT", "rust") {
        "rust" => {}
        "node" => return Err(Refusal("web-supervisor: NOEVIA_FRONT=node is no longer supported: the Rust front owns sign-in and routes Node no longer has (sbstndalton/noevia#1071); set NOEVIA_FRONT=rust".to_owned())),
        other => return Err(Refusal(format!("web-supervisor: NOEVIA_FRONT must be rust, got '{other}'"))),
    }
    let bin = env
        .get_or("NOEVIA_SERVER_BIN", "/usr/local/bin/noevia-server")
        .to_owned();
    if !executable(Path::new(&bin)) {
        return Err(Refusal("web-supervisor: NOEVIA_FRONT=rust but this image has no noevia-server (its NOEVIA_RS_REF predates bins/noevia-server); update the image".to_owned()));
    }
    plan::node_args(env)?;
    let mut cmd = Command::new(&bin);
    cmd.arg("--features");
    let features = pairing::front_features(&run_bounded(cmd, env, cwd, PROBE_TIMEOUT))?;
    let core = FsCore {
        dir: cwd.to_path_buf(),
        env,
    };
    let paired = pairing::check(env, &bin, &features, &core, warn)?;
    // The secrets' raw bytes are wiped when this scope ends; the hex forms live in Launch's StoreTokens.
    let token_bytes = zeroize::Zeroizing::new(random(32));
    let loop_bytes = if env.get("NOEVIA_OWNER_LOOP") == "1" {
        supervise::verify_supervisor_hardened().map_err(Refusal)?;
        Some(zeroize::Zeroizing::new(random(32)))
    } else {
        None
    };
    let launch = plan::plan_with_loop_keypair(
        env,
        &bin,
        &paired,
        &token_bytes,
        &random(16),
        loop_bytes.as_deref().map(Vec::as_slice),
    )?;
    for w in &launch.warnings {
        warn(w.clone());
    }
    Ok(launch)
}

/// The secret-free summary `--check` prints: what each child would be told, never the store
/// secret or the start id.
pub fn describe(launch: &plan::Launch) -> String {
    const SECRET: &[&str] = &[
        "NOEVIA_PROJECT_STORE_TOKEN",
        "NOEVIA_OWNER_LOOP_SIGNING_KEY",
        "NOEVIA_OWNER_LOOP_SIGNING_KEY_FD",
        "NOEVIA_OWNER_LOOP_SIGNING_KEY_FILE",
        "NOEVIA_OWNER_LOOP_VERIFY_KEY",
        "NOEVIA_OWNER_LOOP_VERIFY_KEY_FD",
        "NOEVIA_OWNER_LOOP_VERIFY_KEY_FILE",
        "NOEVIA_OWNER_LOOP_SECRET",
        "NOEVIA_OWNER_LOOP_SECRET_FD",
        "NOEVIA_OWNER_LOOP_SECRET_FILE",
        "NOEVIA_START_ID",
    ];
    let mut out = String::from("web-supervisor: pair ok\n");
    for (name, spec) in [("node", &launch.node), ("front", &launch.front)] {
        out.push_str(format!("{name} {} {}", spec.program, spec.args.join(" ")).trim_end());
        for (k, v) in spec
            .set
            .iter()
            .filter(|(k, _)| !SECRET.contains(&k.as_str()))
        {
            out.push_str(&format!(" {k}={v}"));
        }
        out.push('\n');
    }
    out
}

/// Total wall-time budget for the `--health` probe (matches `build/web-supervisor.sh`'s 5 s bound).
pub const HEALTH_TIMEOUT: Duration = Duration::from_secs(5);
const HEALTH_MAX_BYTES: usize = 1024;

/// True when `line` is an HTTP/1.0 or HTTP/1.1 2xx status line (`HTTP/1.[01] 2[0-9][0-9]`).
pub fn is_http_2xx_status_line(line: &str) -> bool {
    let Some(rest) = line
        .strip_prefix("HTTP/1.0 ")
        .or_else(|| line.strip_prefix("HTTP/1.1 "))
    else {
        return false;
    };
    let bytes = rest.as_bytes();
    matches!(bytes.first(), Some(b'2'))
        && bytes.get(1).is_some_and(u8::is_ascii_digit)
        && bytes.get(2).is_some_and(u8::is_ascii_digit)
        && bytes
            .get(3)
            .is_none_or(|b| matches!(b, b' ' | b'\r' | b'\n'))
}

/// Image `HEALTHCHECK` probe (`--health`): HTTP/1.0 `GET /api/setup/status` on loopback
/// `127.0.0.1:${UI_PORT:-8021}`, bounded at 5 s total wall time. Returns 0 on HTTP 2xx, 1
/// otherwise. Runs with no `node` or `curl` dependency.
pub fn health_probe(env: &Env) -> i32 {
    let raw = env.get_or("UI_PORT", "8021");
    if raw.is_empty() || raw.len() > 5 || !raw.bytes().all(|b| b.is_ascii_digit()) {
        return 1;
    }
    let Ok(port) = raw.parse::<u16>() else {
        return 1;
    };
    if port == 0 {
        return 1;
    }
    let deadline = Instant::now() + HEALTH_TIMEOUT;
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let Ok(mut stream) = TcpStream::connect_timeout(&addr, HEALTH_TIMEOUT) else {
        return 1;
    };
    let Some(rem) = deadline.checked_duration_since(Instant::now()) else {
        return 1;
    };
    if stream.set_write_timeout(Some(rem)).is_err() {
        return 1;
    }
    if stream
        .write_all(b"GET /api/setup/status HTTP/1.0\r\nHost: 127.0.0.1\r\n\r\n")
        .is_err()
    {
        return 1;
    }
    let mut buf = Vec::with_capacity(128);
    let mut chunk = [0u8; 128];
    while buf.len() < HEALTH_MAX_BYTES {
        let Some(rem) = deadline.checked_duration_since(Instant::now()) else {
            return 1;
        };
        if stream.set_read_timeout(Some(rem)).is_err() {
            return 1;
        }
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                let take = n.min(HEALTH_MAX_BYTES.saturating_sub(buf.len()));
                if let Some(slice) = chunk.get(..take) {
                    buf.extend_from_slice(slice);
                }
                if buf.contains(&b'\n') {
                    break;
                }
            }
            Err(_) => return 1,
        }
    }
    let first_line = String::from_utf8_lossy(&buf);
    let line = first_line.split('\n').next().unwrap_or("");
    if is_http_2xx_status_line(line) {
        0
    } else {
        1
    }
}

/// The entrypoint: the exit code the container ends with. With `--check` it runs every pre-launch
/// check, prints the plan and exits (0 paired, 2 refused) without taking the lock or starting
/// anything; any other argument is ignored, as the script ignored its arguments.
pub fn run() -> i32 {
    // Test builds (feature `tests`) can force the hardening to fail, to prove the supervisor then refuses to
    // start (exit 2) before it reads the environment or makes a secret. The hook does not exist otherwise.
    #[cfg(feature = "tests")]
    if std::env::var_os("WEB_SUPERVISOR_TEST_FAIL_HARDENING").is_some() {
        return run_with(|| Err("test hook: hardening forced to fail".to_owned()));
    }
    run_with(harden_process_memory)
}

/// Parse `--require-hardened [--root] [MASK]` from process arguments.
/// Returns `Ok(None)` when `--require-hardened` is absent, or `Ok(Some((reduced_root, mask_hex)))`.
pub fn parse_require_hardened(
    args: &[std::ffi::OsString],
) -> Result<Option<(bool, String)>, Refusal> {
    let Some(pos) = args.iter().position(|a| a == "--require-hardened") else {
        return Ok(None);
    };
    if args
        .get(..pos)
        .unwrap_or(&[])
        .iter()
        .any(|a| a != "--check" && a != "--health")
    {
        return Err(Refusal(
            "web-supervisor: hardening check: unexpected argument before --require-hardened"
                .to_owned(),
        ));
    }
    let mut idx = pos + 1;
    let mut reduced_root = false;
    if args.get(idx).is_some_and(|a| a == "--root") {
        reduced_root = true;
        idx += 1;
    }
    let mask_hex = if let Some(raw) = args.get(idx) {
        if raw == "--check" || raw == "--health" {
            "0".to_owned()
        } else {
            let Some(s) = raw.to_str() else {
                return Err(Refusal(
                    "web-supervisor: hardening check: the capability mask is not hex".to_owned(),
                ));
            };
            if s.is_empty() || s.len() > 16 || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Err(Refusal(
                    "web-supervisor: hardening check: the capability mask is not hex".to_owned(),
                ));
            }
            idx += 1;
            s.to_owned()
        }
    } else {
        "0".to_owned()
    };
    if args
        .get(idx..)
        .unwrap_or(&[])
        .iter()
        .any(|a| a != "--check" && a != "--health")
    {
        return Err(Refusal(
            "web-supervisor: hardening check: unexpected argument after --require-hardened"
                .to_owned(),
        ));
    }
    Ok(Some((reduced_root, mask_hex)))
}

/// Rust mirror of `hardening_verdict()` in `build/web-supervisor.sh`.
/// Returns `(exit_code, stderr_lines)`: `0` hardened, `1` not hardened, `2` malformed/unreadable.
pub fn hardening_verdict(status: &str, allow_root: bool, mask_hex: &str) -> (i32, Vec<String>) {
    let mut lines = Vec::new();
    if mask_hex.is_empty()
        || mask_hex.len() > 16
        || !mask_hex.bytes().all(|b| b.is_ascii_hexdigit())
    {
        lines.push("web-supervisor: hardening check: the capability mask is not hex".to_owned());
        return (2, lines);
    }
    let Ok(mask) = u64::from_str_radix(mask_hex, 16) else {
        lines.push("web-supervisor: hardening check: the capability mask is not hex".to_owned());
        return (2, lines);
    };
    let field = |name: &str| -> Option<Vec<&str>> {
        status.lines().find_map(|line| {
            let mut it = line.split_whitespace();
            if it.next()? == name {
                Some(it.collect())
            } else {
                None
            }
        })
    };
    let (Some(uids_s), Some(gids_s), Some(nnp_s)) =
        (field("Uid:"), field("Gid:"), field("NoNewPrivs:"))
    else {
        lines.push(
            "web-supervisor: hardening check: the process status is not readable as expected; refusing"
                .to_owned(),
        );
        return (2, lines);
    };
    let (Some(nnp_raw), 4, 4) = (nnp_s.first().copied(), uids_s.len(), gids_s.len()) else {
        lines.push(
            "web-supervisor: hardening check: the process status is not readable as expected; refusing"
                .to_owned(),
        );
        return (2, lines);
    };
    let nnp = match nnp_raw {
        "0" => 0u8,
        "1" => 1u8,
        _ => {
            lines.push(
                "web-supervisor: hardening check: the process status is not readable as expected; refusing"
                    .to_owned(),
            );
            return (2, lines);
        }
    };
    let parse_ids = |vals: &[&str]| -> Option<Vec<u64>> {
        vals.iter()
            .map(|v| {
                if !v.is_empty() && v.bytes().all(|b| b.is_ascii_digit()) {
                    v.parse::<u64>().ok()
                } else {
                    None
                }
            })
            .collect()
    };
    let (Some(uids), Some(gids)) = (parse_ids(&uids_s), parse_ids(&gids_s)) else {
        lines.push(
            "web-supervisor: hardening check: the process status is not readable as expected; refusing"
                .to_owned(),
        );
        return (2, lines);
    };
    let Some(groups_s) = field("Groups:") else {
        lines.push(
            "web-supervisor: hardening check: the group list is missing; refusing".to_owned(),
        );
        return (2, lines);
    };
    let Some(groups) = parse_ids(&groups_s) else {
        lines.push(
            "web-supervisor: hardening check: the group list is malformed; refusing".to_owned(),
        );
        return (2, lines);
    };
    let mut bad = false;
    let mut caps_summary = String::new();
    for key in ["CapPrm", "CapEff", "CapAmb", "CapBnd"] {
        let val_str = field(&format!("{key}:"))
            .and_then(|v| v.first().copied())
            .unwrap_or("");
        if val_str.is_empty()
            || val_str.len() > 16
            || !val_str.bytes().all(|b| b.is_ascii_hexdigit())
        {
            lines.push(format!(
                "web-supervisor: hardening check: {key} is missing or malformed; refusing"
            ));
            return (2, lines);
        }
        let Ok(val) = u64::from_str_radix(val_str, 16) else {
            lines.push(format!(
                "web-supervisor: hardening check: {key} is missing or malformed; refusing"
            ));
            return (2, lines);
        };
        caps_summary.push_str(&format!(" {}={val_str}", key.to_ascii_lowercase()));
        if (val & !mask) != 0 {
            bad = true;
            lines.push(format!(
                "web-supervisor: not hardened: {key} holds capabilities beyond the allowed set"
            ));
        }
    }
    let uid_text = uids
        .iter()
        .map(u64::to_string)
        .collect::<Vec<_>>()
        .join("/");
    let gid_text = gids
        .iter()
        .map(u64::to_string)
        .collect::<Vec<_>>()
        .join("/");
    let grp_text = groups
        .iter()
        .map(u64::to_string)
        .collect::<Vec<_>>()
        .join(" ");
    lines.push(format!(
        "web-supervisor: hardening: uid={uid_text} gid={gid_text} groups=[{grp_text}]{caps_summary} nonewprivs={nnp}"
    ));
    if !allow_root {
        if uids.contains(&0) {
            lines.push("web-supervisor: not hardened: running as root (a uid is 0)".to_owned());
            bad = true;
        }
        if gids.contains(&0) {
            lines.push("web-supervisor: not hardened: gid 0 (the root group)".to_owned());
            bad = true;
        }
        if groups.contains(&0) {
            lines.push("web-supervisor: not hardened: a supplementary group is 0".to_owned());
            bad = true;
        }
    }
    if nnp != 1 {
        lines.push("web-supervisor: not hardened: no-new-privileges is not set".to_owned());
        bad = true;
    }
    (if bad { 1 } else { 0 }, lines)
}

/// #4250 L6: refuses to supervise children as PID 1 without an init reaper (`init: true` / `--init`).
/// One-shot probes (`--check`, `--health`) do not supervise children and remain permitted under PID 1.
pub fn check_pid_1_guard(pid: u32, check_only: bool) -> Result<(), Refusal> {
    if !check_only && pid == 1 {
        return Err(Refusal(
            "web-supervisor: refusing to start as PID 1 without an init reaper (set init: true in compose or pass docker run --init)"
                .to_owned(),
        ));
    }
    Ok(())
}

/// [`run`] with the hardening step given, so a test can make it fail. For tests only: nothing but [`run`]
/// may call it with a step that can succeed without hardening.
#[doc(hidden)]
pub fn run_with(harden: impl FnOnce() -> Result<(), String>) -> i32 {
    run_with_pid(std::process::id(), harden)
}

/// [`run_with`] with the process id supplied so tests can exercise the PID 1 guard (#4250 L6).
#[doc(hidden)]
pub fn run_with_pid(pid: u32, harden: impl FnOnce() -> Result<(), String>) -> i32 {
    let args: Vec<std::ffi::OsString> = std::env::args_os().skip(1).collect();
    run_with_pid_and_args(pid, &args, harden)
}

/// [`run_with_pid`] with explicit CLI arguments (used by tests to avoid mutating process argv).
#[doc(hidden)]
pub fn run_with_pid_and_args(
    pid: u32,
    args: &[std::ffi::OsString],
    harden: impl FnOnce() -> Result<(), String>,
) -> i32 {
    // First, before the environment is read or any secret exists. Fail closed.
    if let Err(msg) = harden() {
        eprintln!("web-supervisor: {msg}; refusing to start");
        return 2;
    }
    let require_hardened = match parse_require_hardened(args) {
        Ok(cfg) => cfg,
        Err(Refusal(msg)) => {
            eprintln!("{msg}");
            return 2;
        }
    };
    let is_health = args.iter().any(|a| a == "--health");
    let check_only = args.iter().any(|a| a == "--check");
    if is_health && require_hardened.is_none() {
        return health_probe(&Env::from_process());
    }
    // #4250 L6: when supervising children, PID 1 must be an init reaper (compose `init: true` or
    // `docker run --init`) so orphaned grandchildren are reaped. `--check` and `--health` are
    // one-shot probes that do not supervise children and remain allowed under PID 1.
    if let Err(Refusal(msg)) = check_pid_1_guard(pid, check_only || is_health) {
        eprintln!("{msg}");
        return 2;
    }
    let mut env = Env::from_process();
    if let Err(msg) = env.readable() {
        eprintln!("{msg}");
        return 2;
    }
    if let Some((reduced_root, mask_hex)) = require_hardened {
        let status_text = match std::fs::read_to_string("/proc/self/status") {
            Ok(text) => text,
            Err(_) => {
                eprintln!(
                    "web-supervisor: hardening check: cannot read the process status; refusing"
                );
                return 2;
            }
        };
        let (code, lines) = hardening_verdict(&status_text, reduced_root, &mask_hex);
        for line in lines {
            eprintln!("{line}");
        }
        if code != 0 {
            return code;
        }
        let outcome = profile::profile_gate(&env, reduced_root);
        eprintln!("{}", outcome.profile_line);
        if let Some(warning) = outcome.warning {
            eprintln!("{warning}");
        }
        if !outcome.allowed {
            if let Some(refusal) = outcome.refusal {
                eprintln!("{refusal}");
            }
            return 1;
        }
    }
    if is_health {
        return health_probe(&env);
    }
    let Ok(cwd) = std::env::current_dir() else {
        eprintln!("web-supervisor: no working directory");
        return 2;
    };
    let mut warn = |w: String| eprintln!("{w}");
    let mut launch = match prepare(&mut env, &cwd, &mut warn) {
        Ok(launch) => launch,
        Err(Refusal(msg)) => {
            eprintln!("{msg}");
            return 2;
        }
    };
    if check_only {
        print!("{}", describe(&launch));
        println!("web-supervisor: memory: {}", memory_hardening_state());
        return 0;
    }
    let data = match env.get("UI_DATA_DIR") {
        "" => cwd.join("server/ui-data"),
        dir => PathBuf::from(dir),
    };
    supervise::supervise(&env, &data, &mut launch)
}

#[cfg(test)]
mod tests {
    /// noevia#2702: slow, not started and answered are three different ends.
    #[test]
    fn a_probe_tells_slow_from_missing_from_answered() {
        use super::{run_bounded, Duration, End, Env};
        let env = Env::from_process();
        let cwd = std::env::temp_dir();
        let run = |program: &str, script: &str, limit: u64| {
            let mut cmd = std::process::Command::new(program);
            cmd.arg("-c").arg(script);
            run_bounded(cmd, &env, &cwd, Duration::from_millis(limit))
        };
        let slow = run("sh", "echo rust-auth; exec sleep 20", 200);
        assert_eq!((slow.ok, slow.end), (false, End::Slow));
        let missing = run("/qa/no-such-program", "", 200);
        assert_eq!((missing.ok, missing.end), (false, End::NotStarted));
        let done = run("sh", "echo rust-auth", 20_000);
        assert_eq!((done.ok, done.end), (true, End::Ran));
        assert_eq!(done.stdout, "rust-auth\n");
        let crashed = run("sh", "echo rust-auth; kill -9 $$", 20_000);
        assert_eq!((crashed.ok, crashed.end), (false, End::Crashed));
        let failed = run("sh", "echo rust-auth; exit 3", 20_000);
        assert_eq!((failed.ok, failed.end), (false, End::Ran));
    }

    /// What a probe started and left behind cannot hold the start by keeping the output open.
    #[test]
    fn a_program_left_behind_by_a_probe_does_not_hold_the_start() {
        use super::{run_bounded, Duration, End, Env, Instant};
        let env = Env::from_process();
        let cwd = std::env::temp_dir();
        for (script, limit, end) in [
            ("sleep 30 & echo rust-auth", 20_000, End::Ran),
            ("sleep 30 & exec sleep 30", 200, End::Slow),
            // In a session of its own the group's end does not reach it.
            #[cfg(target_os = "linux")]
            ("setsid sleep 12 & sleep 0.3", 20_000, End::Slow),
        ] {
            let began = Instant::now();
            let mut cmd = std::process::Command::new("sh");
            cmd.arg("-c").arg(script);
            let out = run_bounded(cmd, &env, &cwd, Duration::from_millis(limit));
            assert_eq!(out.end, end, "{script}");
            assert!(began.elapsed() < Duration::from_secs(10), "{script}");
        }
    }

    #[test]
    fn a_hardening_that_fails_ends_the_start_with_exit_2_before_anything_else() {
        // `run_with` returns before it reads the environment, makes a secret or starts a child.
        assert_eq!(
            super::run_with(|| Err("cannot set PR_SET_DUMPABLE=0: test".to_owned())),
            2
        );
    }

    #[test]
    fn http_2xx_status_line_parser_accepts_only_http_1_2xx() {
        for ok in [
            "HTTP/1.0 200 OK\r",
            "HTTP/1.1 200 OK\r",
            "HTTP/1.1 204 No Content\r",
            "HTTP/1.0 299",
        ] {
            assert!(super::is_http_2xx_status_line(ok), "{ok}");
        }
        for bad in [
            "",
            "HTTP/1.1 404 Not Found\r",
            "HTTP/1.1 500 Internal Server Error\r",
            "HTTP/1.1 302 Found\r",
            "HTTP/1.1 2000 OK\r",
            "HTTP/2 200 OK\r",
            "GARBAGE",
        ] {
            assert!(!super::is_http_2xx_status_line(bad), "{bad}");
        }
    }

    #[test]
    fn refuses_to_supervise_as_pid_1_4250() {
        match super::check_pid_1_guard(1, false) {
            Err(err) => assert!(err.0.contains("PID 1"), "unexpected refusal: {}", err.0),
            Ok(()) => unreachable!("supervising as PID 1 must be refused"),
        }
        assert!(
            super::check_pid_1_guard(1, true).is_ok(),
            "--check under PID 1 remains permitted"
        );
        assert!(
            super::check_pid_1_guard(42, false).is_ok(),
            "non-PID-1 supervision is permitted"
        );
        assert_eq!(super::run_with_pid(1, || Ok(())), 2);
    }

    #[test]
    fn parse_require_hardened_supports_root_mask_and_rejects_bad_args() {
        use std::ffi::OsString;
        let args = |xs: &[&str]| xs.iter().map(OsString::from).collect::<Vec<_>>();
        assert_eq!(super::parse_require_hardened(&args(&[])), Ok(None));
        assert_eq!(
            super::parse_require_hardened(&args(&["--require-hardened"])),
            Ok(Some((false, "0".to_owned())))
        );
        assert_eq!(
            super::parse_require_hardened(&args(&["--require-hardened", "--root", "b"])),
            Ok(Some((true, "b".to_owned())))
        );
        assert_eq!(
            super::parse_require_hardened(&args(&["--require-hardened", "--check"])),
            Ok(Some((false, "0".to_owned())))
        );
        assert_eq!(
            super::parse_require_hardened(&args(&["--require-hardened", "--root", "b", "--check"])),
            Ok(Some((true, "b".to_owned())))
        );
        assert!(super::parse_require_hardened(&args(&["--require-hardened", "not-hex"])).is_err());
        assert!(super::parse_require_hardened(&args(&[
            "--require-hardened",
            "--root",
            "b",
            "extra"
        ]))
        .is_err());
    }

    #[test]
    fn hardening_verdict_matches_unprivileged_and_reduced_root_rules() {
        let unpriv = "Uid:\t10001\t10001\t10001\t10001\nGid:\t10001\t10001\t10001\t10001\nGroups:\t10001\nNoNewPrivs:\t1\nCapPrm:\t0000000000000000\nCapEff:\t0000000000000000\nCapAmb:\t0000000000000000\nCapBnd:\t0000000000000000\n";
        assert_eq!(super::hardening_verdict(unpriv, false, "0").0, 0);

        let root_ok = "Uid:\t0\t0\t0\t0\nGid:\t0\t0\t0\t0\nGroups:\t0\nNoNewPrivs:\t1\nCapPrm:\t000000000000000b\nCapEff:\t000000000000000b\nCapAmb:\t0000000000000000\nCapBnd:\t000000000000000b\n";
        assert_eq!(super::hardening_verdict(root_ok, false, "0").0, 1);
        assert_eq!(super::hardening_verdict(root_ok, true, "b").0, 0);
        assert_eq!(super::hardening_verdict(root_ok, true, "0").0, 1);

        let bad_nnp = unpriv.replace("NoNewPrivs:\t1", "NoNewPrivs:\t0");
        assert_eq!(super::hardening_verdict(&bad_nnp, false, "0").0, 1);

        let bad_cap = unpriv.replace("CapEff:\t0000000000000000", "CapEff:\t0000000000000001");
        assert_eq!(super::hardening_verdict(&bad_cap, false, "0").0, 1);

        let missing_cap = unpriv.replace("CapBnd:\t0000000000000000\n", "");
        assert_eq!(super::hardening_verdict(&missing_cap, false, "0").0, 2);
        assert_eq!(super::hardening_verdict(unpriv, false, "zz").0, 2);

        let empty_groups = unpriv.replace("Groups:\t10001\n", "Groups:\t\n");
        assert_eq!(super::hardening_verdict(&empty_groups, false, "0").0, 0);

        let missing_groups = unpriv.replace("Groups:\t10001\n", "");
        assert_eq!(super::hardening_verdict(&missing_groups, false, "0").0, 2);
    }

    #[test]
    fn require_hardened_rejects_unexpected_prefix_args_and_runs_before_health() {
        use std::ffi::OsString;
        let args = |xs: &[&str]| xs.iter().map(OsString::from).collect::<Vec<_>>();
        assert!(super::parse_require_hardened(&args(&["--bogus", "--require-hardened"])).is_err());
        assert!(super::parse_require_hardened(&args(&["--root", "--require-hardened"])).is_err());
        assert_eq!(
            super::parse_require_hardened(&args(&["--health", "--require-hardened"])),
            Ok(Some((false, "0".to_owned())))
        );
        assert_eq!(
            super::parse_require_hardened(&args(&["--require-hardened", "--health"])),
            Ok(Some((false, "0".to_owned())))
        );
        // Must enforce --require-hardened (invalid mask -> exit 2) instead of short-circuiting on --health.
        let rc = super::run_with_pid_and_args(
            42,
            &args(&["--require-hardened", "not-hex", "--health"]),
            || Ok(()),
        );
        assert_eq!(rc, 2);
        // Must enforce --require-hardened before --health (unprivileged /proc/self/status check or profile gate
        // fails closed with 1 when running without container hardening/flag, never reaching health_probe).
        let rc2 =
            super::run_with_pid_and_args(1, &args(&["--require-hardened", "--health"]), || Ok(()));
        assert!(rc2 == 1 || rc2 == 2, "expected refusal, got {rc2}");
    }
}
