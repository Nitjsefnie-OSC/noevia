//! Native port of noevia `build/web-supervisor.sh`, the web image's entrypoint (inert: no image
//! starts this binary yet; the script stays the entrypoint until a release switches it).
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
pub mod supervise;

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use env::Env;
use pairing::{CoreView, Features, NodeOut, Refusal};

/// How long one `node -e` probe or the `--features` query may run before it is stopped (TERM, then
/// KILL two seconds later, as the script's `timeout -k 2 10`). The script bounded only some probes;
/// here every one is, so a hanging require cannot hold the container's start forever.
pub const PROBE_TIMEOUT: Duration = Duration::from_secs(10);
const PROBE_KILL_AFTER: Duration = Duration::from_secs(2);

/// Runs a command with the given environment, stdout captured, stderr dropped, bounded in time.
pub fn run_bounded(mut cmd: Command, env: &Env, cwd: &Path) -> NodeOut {
    cmd.env_clear()
        .envs(env.vars())
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let Ok(mut child) = cmd.spawn() else {
        return NodeOut::default();
    };
    let reader = child.stdout.take().map(|mut out| {
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = out.read_to_end(&mut buf);
            buf
        })
    });
    let started = Instant::now();
    let mut termed = false;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) => {}
            Err(_) => break None,
        }
        let elapsed = started.elapsed();
        if !termed && elapsed >= PROBE_TIMEOUT {
            supervise::signal(child.id(), nix::sys::signal::Signal::SIGTERM);
            termed = true;
        } else if elapsed >= PROBE_TIMEOUT + PROBE_KILL_AFTER {
            let _ = child.kill();
            let _ = child.wait();
            break None;
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    let stdout = reader.and_then(|r| r.join().ok()).unwrap_or_default();
    NodeOut {
        ok: status.is_some_and(|s| s.success()) && !termed,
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
        run_bounded(cmd, self.env, &self.dir)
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
    let mut cmd = Command::new(&bin);
    cmd.arg("--features");
    let features = Features::parse(&run_bounded(cmd, env, cwd).stdout);
    let core = FsCore {
        dir: cwd.to_path_buf(),
        env,
    };
    let paired = pairing::check(env, &bin, &features, &core, warn)?;
    // The secrets' raw bytes are wiped when this scope ends; the hex forms live in Launch's StoreTokens.
    let token_bytes = zeroize::Zeroizing::new(random(32));
    let loop_bytes =
        (env.get("NOEVIA_OWNER_LOOP") == "1").then(|| zeroize::Zeroizing::new(random(32)));
    let launch = plan::plan_with_loop_secret(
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
        "NOEVIA_OWNER_LOOP_SECRET",
        "NOEVIA_OWNER_LOOP_SECRET_FD",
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

/// [`run`] with the hardening step given, so a test can make it fail. For tests only: nothing but [`run`]
/// may call it with a step that can succeed without hardening.
#[doc(hidden)]
pub fn run_with(harden: impl FnOnce() -> Result<(), String>) -> i32 {
    // First, before the environment is read or any secret exists. Fail closed.
    if let Err(msg) = harden() {
        eprintln!("web-supervisor: {msg}; refusing to start");
        return 2;
    }
    let check_only = std::env::args_os().skip(1).any(|a| a == "--check");
    let mut env = Env::from_process();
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
    #[test]
    fn a_hardening_that_fails_ends_the_start_with_exit_2_before_anything_else() {
        // `run_with` returns before it reads the environment, makes a secret or starts a child.
        assert_eq!(super::run_with(|| Err("cannot set PR_SET_DUMPABLE=0: test".to_owned())), 2);
    }
}
