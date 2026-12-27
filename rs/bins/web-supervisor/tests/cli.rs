//! The binary end to end with shell stubs (bash only, no node): `--check`, refusals before any
//! start, the first exit's code, and docker stop.

use std::fs;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const FEATURES: &str = "code-net-guard rust-auth client-address-header rust-chatgpt-status rust-storage-reads rust-storage-browse rust-export rust-free-chats rust-usage rust-stats rust-routing-default rust-sampling-settings rust-reasoning-settings rust-routing-mode rust-projects rust-project-chats rust-project-writes project-store store-token-fd";

fn write_exec(path: &Path, body: &str) {
    use std::os::unix::fs::PermissionsExt;
    fs::write(path, body).unwrap_or_else(|e| unreachable!("{e}"));
    fs::set_permissions(path, fs::Permissions::from_mode(0o755))
        .unwrap_or_else(|e| unreachable!("{e}"));
}

/// A Core directory with stub `node` (on PATH) and front; each child logs its environment and
/// lives until its die file appears or it is signalled.
/// True when this test process is root (root with CAP_SYS_PTRACE is not refused by a non-dumpable target).
#[cfg(target_os = "linux")]
fn running_as_root() -> bool {
    use std::os::unix::fs::MetadataExt;
    fs::metadata("/proc/self")
        .map(|m| m.uid() == 0)
        .unwrap_or(false)
}

fn work() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap_or_else(|e| unreachable!("{e}"));
    let d = dir.path();
    fs::create_dir_all(d.join("bin")).unwrap_or_else(|e| unreachable!("{e}"));
    let stub = |name: &str| {
        format!(
            r#"#!/usr/bin/env bash
[ "${{1:-}}" = -e ] && exit 0
if [ "${{1:-}}" = --features ]; then printf '%s\n' ${{STUB_FEATURES-{FEATURES}}}; exit 0; fi
stok=""
if [ -n "${{NOEVIA_PROJECT_STORE_TOKEN_FD:-}}" ]; then
  IFS= read -r -u "$NOEVIA_PROJECT_STORE_TOKEN_FD" stok || true
  exec {{NOEVIA_PROJECT_STORE_TOKEN_FD}}<&- 2>/dev/null || true
fi
echo "{name} UI_HOST=${{UI_HOST:-}} UI_PORT=${{UI_PORT:-}} UPSTREAM=${{NOEVIA_LEGACY_UPSTREAM:-}} SPORT=${{NOEVIA_PROJECT_STORE_PORT:-}} TOKENV=${{NOEVIA_PROJECT_STORE_TOKEN-unset}} TOK=${{#stok}} START=${{#NOEVIA_START_ID}} KCONF=${{NOEVIA_FRONT_CLIENT_IP-unset}} RETIRED=${{NOEVIA_RUST_AUTH-unset}} PCORE=$(awk '/Max core file size/{{print $5"/"$6}}' /proc/$PPID/limits 2>/dev/null) CCORE=$(ulimit -c) PENV=$([ -r /proc/$PPID/environ ] && echo readable || echo denied) NODEARGS=${{*:-}}" >> "{log}"
trap 'echo "{name} TERM" >> "{log}"; exit 0' TERM
for _ in $(seq 1 400); do [ -f "{die}" ] && exit 3; sleep 0.05; done
"#,
            log = d.join("log").display(),
            die = d.join(format!("die-{name}")).display(),
        )
    };
    write_exec(&d.join("bin/node"), &stub("node"));
    write_exec(&d.join("noevia-server"), &stub("front"));
    dir
}

fn supervisor(dir: &Path) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_noevia-web-supervisor"));
    let path = format!(
        "{}:{}",
        dir.join("bin").display(),
        std::env::var("PATH").unwrap_or_default()
    );
    cmd.current_dir(dir)
        .env_clear()
        .env("PATH", path)
        .env("NOEVIA_SERVER_BIN", dir.join("noevia-server"))
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    cmd
}

fn log(dir: &Path) -> String {
    fs::read_to_string(dir.join("log")).unwrap_or_default()
}

fn wait_for(dir: &Path, needle: &str) -> bool {
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        if log(dir).contains(needle) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    false
}

/// noevia#2702: after a stall of the machine an answer may take longer than 10 s; the start waits for it.
#[test]
fn a_front_that_answers_after_eleven_seconds_still_starts() {
    let w = work();
    let front = w.path().join("noevia-server");
    let body = fs::read_to_string(&front).unwrap_or_else(|e| unreachable!("{e}"));
    let slow = "if [ \"${1:-}\" = --features ]; then sleep 11; fi";
    write_exec(&front, &body.replacen('\n', &format!("\n{slow}\n"), 1));
    let out = supervisor(w.path())
        .arg("--check")
        .output()
        .unwrap_or_else(|e| unreachable!("{e}"));
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(String::from_utf8_lossy(&out.stdout).contains("pair ok"));
}

/// A value the supervisor cannot read as text ends the start before anything runs.
#[test]
fn a_value_that_is_not_text_ends_the_start() {
    use std::os::unix::ffi::OsStrExt;
    let w = work();
    let out = supervisor(w.path())
        .arg("--check")
        .env("UI_DATA_DIR", std::ffi::OsStr::from_bytes(b"/qa/\xff"))
        .output()
        .unwrap_or_else(|e| unreachable!("{e}"));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(2), "{stderr}");
    assert!(stderr.contains("UI_DATA_DIR is not valid text"), "{stderr}");
}

/// A front that dies half-way through its list, or fails there, has crashed; its version is not wrong.
#[test]
fn a_front_that_crashes_on_features_is_not_a_wrong_version() {
    for end in ["kill -9 $$", "exit 3"] {
        let w = work();
        write_exec(
            &w.path().join("noevia-server"),
            &format!("#!/usr/bin/env bash\necho rust-auth\n{end}\n"),
        );
        let out = supervisor(w.path())
            .arg("--check")
            .output()
            .unwrap_or_else(|e| unreachable!("{e}"));
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(2), "{end}: {stderr}");
        assert!(
            stderr.contains("crashed during a start check"),
            "{end}: {stderr}"
        );
        assert!(!stderr.contains("update the"), "{end}: {stderr}");
    }
}

/// A flag that lets a debugger in is refused before any start check runs `node` with it: such a `node` waits for its
/// debugger, and the start would end minutes later as "too slow" (noevia#2702).
#[test]
fn a_forbidden_node_flag_is_refused_before_node_runs() {
    let w = work();
    let ran = w.path().join("ran");
    for program in ["bin/node", "noevia-server"] {
        write_exec(
            &w.path().join(program),
            &format!("#!/usr/bin/env bash\ntouch \"{}\"\n", ran.display()),
        );
    }
    let out = supervisor(w.path())
        .arg("--check")
        .env("NODE_OPTIONS", "--inspect-brk=9230")
        .output()
        .unwrap_or_else(|e| unreachable!("{e}"));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(2), "{stderr}");
    assert!(
        stderr.contains("NODE_OPTIONS carries --inspect-brk"),
        "{stderr}"
    );
    assert!(!ran.exists(), "nothing ran");
}

#[test]
fn check_prints_the_plan_without_secrets_and_starts_nothing() {
    let w = work();
    let out = supervisor(w.path())
        .arg("--check")
        .env("UI_PORT", "8021")
        .output()
        .unwrap_or_else(|e| unreachable!("{e}"));
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert_eq!(
        out.status.code(),
        Some(0),
        "{stdout} {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(stdout.contains("pair ok"));
    assert!(stdout.contains(
        "node node --disable-sigusr1 server/index.cjs UI_HOST=127.0.0.1 UI_PORT=9021 NOEVIA_FRONT_CLIENT_IP=1"
    ));
    // The kernel's own answer, read back by --check, not an assumption.
    assert!(
        stdout.contains("web-supervisor: memory: RLIMIT_CORE=0/0"),
        "{stdout}"
    );
    #[cfg(target_os = "linux")]
    assert!(stdout.contains("dumpable=0"), "{stdout}");
    assert!(stdout.contains("NOEVIA_LEGACY_UPSTREAM=http://127.0.0.1:9021"));
    assert!(stdout.contains("NOEVIA_PROJECT_STORE_PORT=10021"));
    assert!(
        !stdout.contains("TOKEN") && !stdout.contains("START_ID"),
        "{stdout}"
    );
    assert_eq!(log(w.path()), "", "nothing started");
    assert!(
        !w.path().join("server/ui-data/embedding-pair.lock").exists(),
        "no lock taken"
    );
}

#[test]
fn refusals_exit_2_before_anything_starts() {
    let w = work();
    for (key, value, want) in [
        (
            "NOEVIA_FRONT",
            "node",
            "NOEVIA_FRONT=node is no longer supported",
        ),
        (
            "NOEVIA_FRONT",
            "bogus",
            "NOEVIA_FRONT must be rust, got 'bogus'",
        ),
        (
            "STUB_FEATURES",
            "rust-auth",
            "lacks the front route feature(s): rust-chatgpt-status",
        ),
        ("UI_PORT", "64536", "leaves no room for the legacy port"),
        (
            "NODE_OPTIONS",
            "--max-old-space-size=100 --inspect=0.0.0.0:9229",
            "NODE_OPTIONS carries --inspect",
        ),
        (
            "NODE_OPTIONS",
            "--report-on-signal",
            "NODE_OPTIONS carries --report-on-signal",
        ),
        (
            "NODE_OPTIONS",
            "--heapsnapshot-signal=SIGUSR2",
            "NODE_OPTIONS carries --heapsnapshot-signal",
        ),
        (
            "NODE_OPTIONS",
            "--diagnostic-dir=/tmp/d",
            "NODE_OPTIONS carries --diagnostic-dir",
        ),
        // Node drops every `"` inside a flag: these are the inspector and the reports (r1 A1).
        (
            "NODE_OPTIONS",
            "--ins\"pect\"",
            "NODE_OPTIONS carries a double quote or a backslash",
        ),
        (
            "NODE_OPTIONS",
            "\"--report\"-on-signal",
            "NODE_OPTIONS carries a double quote or a backslash",
        ),
        // A startup snapshot replaces Core's entry script; an OpenSSL config can load a native library.
        (
            "NODE_OPTIONS",
            "--snapshot-blob=./s.blob",
            "NODE_OPTIONS carries --snapshot-blob",
        ),
        (
            "NODE_OPTIONS",
            "--build-snapshot",
            "NODE_OPTIONS carries --build-snapshot",
        ),
        (
            "NODE_OPTIONS",
            "--openssl-config=./o.cnf",
            "NODE_OPTIONS carries --openssl-config",
        ),
        (
            "OPENSSL_CONF",
            "/etc/ssl/openssl.cnf",
            "OPENSSL_CONF is set",
        ),
        // A preload can open the inspector itself.
        (
            "NODE_OPTIONS",
            "--require=./preload.cjs",
            "NODE_OPTIONS carries --require",
        ),
        (
            "NODE_OPTIONS",
            "-r ./preload.cjs",
            "NODE_OPTIONS carries -r",
        ),
        (
            "NODE_OPTIONS",
            "--import=./preload.mjs",
            "NODE_OPTIONS carries --import",
        ),
        (
            "NODE_OPTIONS",
            "--experimental-loader=./l.mjs",
            "NODE_OPTIONS carries --experimental-loader",
        ),
        (
            "STUB_FEATURES",
            "code-net-guard rust-auth client-address-header rust-chatgpt-status rust-storage-reads rust-storage-browse rust-export rust-free-chats rust-usage rust-stats rust-routing-default rust-sampling-settings rust-reasoning-settings rust-routing-mode rust-projects rust-project-chats rust-project-writes project-store",
            "update the paired image",
        ),
    ] {
        let out = supervisor(w.path())
            .env(key, value)
            .output()
            .unwrap_or_else(|e| unreachable!("{e}"));
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(2), "{key}={value}: {stderr}");
        assert!(stderr.contains(want), "{key}={value}: {stderr}");
        assert_eq!(log(w.path()), "", "{key}={value}: nothing started");
    }
    let out = supervisor(w.path())
        .env("NOEVIA_SERVER_BIN", w.path().join("missing"))
        .output()
        .unwrap_or_else(|e| unreachable!("{e}"));
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).contains("has no noevia-server"));
}

#[test]
fn the_front_exiting_stops_node_and_the_container_takes_its_code() {
    let w = work();
    let child = supervisor(w.path())
        .env("NOEVIA_RUST_AUTH", "1")
        .env("NOEVIA_START_ID", "spoofed")
        .env("NOEVIA_FRONT_CLIENT_IP", "spoofed")
        .spawn()
        .unwrap_or_else(|e| unreachable!("{e}"));
    assert!(
        wait_for(w.path(), "front UI_HOST") && wait_for(w.path(), "node UI_HOST"),
        "{}",
        log(w.path())
    );
    fs::write(w.path().join("die-front"), "").unwrap_or_else(|e| unreachable!("{e}"));
    let out = child
        .wait_with_output()
        .unwrap_or_else(|e| unreachable!("{e}"));
    let l = log(w.path());
    assert_eq!(out.status.code(), Some(3), "{l}");
    assert!(l.contains("node TERM"), "{l}");
    assert!(l.contains("node UI_HOST=127.0.0.1 UI_PORT=9021 UPSTREAM= SPORT=10021 TOKENV=unset TOK=64 START=32 KCONF=1 RETIRED=unset"), "{l}");
    assert!(l.contains("front UI_HOST= UI_PORT= UPSTREAM=http://127.0.0.1:9021 SPORT=10021 TOKENV=unset TOK=64 START=32 KCONF=unset RETIRED=unset"), "{l}");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("noevia-server exited (3); stopping the other"),
        "{stderr}"
    );
    assert!(stderr.contains("NOEVIA_RUST_AUTH is retired"), "{stderr}");
}

#[test]
fn sigterm_stops_the_front_then_node_and_exits_0() {
    let w = work();
    let child = supervisor(w.path())
        .spawn()
        .unwrap_or_else(|e| unreachable!("{e}"));
    assert!(
        wait_for(w.path(), "front UI_HOST") && wait_for(w.path(), "node UI_HOST"),
        "{}",
        log(w.path())
    );
    let pid = nix::unistd::Pid::from_raw(i32::try_from(child.id()).unwrap_or_default());
    nix::sys::signal::kill(pid, nix::sys::signal::Signal::SIGTERM)
        .unwrap_or_else(|e| unreachable!("{e}"));
    let out = child
        .wait_with_output()
        .unwrap_or_else(|e| unreachable!("{e}"));
    let l = log(w.path());
    assert_eq!(out.status.code(), Some(0), "{l}");
    let front = l.find("front TERM");
    let node = l.find("node TERM");
    assert!(
        front.is_some() && node.is_some() && front < node,
        "front joined before Core: {l}"
    );
}

#[test]
fn a_second_pair_on_the_same_data_directory_is_refused_while_the_first_lives() {
    let w = work();
    let first = supervisor(w.path())
        .spawn()
        .unwrap_or_else(|e| unreachable!("{e}"));
    assert!(
        wait_for(w.path(), "front UI_HOST") && wait_for(w.path(), "node UI_HOST"),
        "{}",
        log(w.path())
    );
    let out = supervisor(w.path())
        .output()
        .unwrap_or_else(|e| unreachable!("{e}"));
    assert_eq!(out.status.code(), Some(2));
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("previous Core/front pair is not quiescent")
    );
    fs::write(w.path().join("die-node"), "").unwrap_or_else(|e| unreachable!("{e}"));
    let out = first
        .wait_with_output()
        .unwrap_or_else(|e| unreachable!("{e}"));
    assert_eq!(out.status.code(), Some(3));
    assert!(String::from_utf8_lossy(&out.stderr).contains("node exited (3)"));
}

#[test]
fn child_of_web_process_cannot_read_store_secret_from_proc_environ_or_fds() {
    let dir = tempfile::tempdir().unwrap_or_else(|e| unreachable!("{e}"));
    let d = dir.path();
    fs::create_dir_all(d.join("bin")).unwrap_or_else(|e| unreachable!("{e}"));

    // Child probe: runs as the same UID as the web process (simulating a Code-mode child).
    // Dumps its own env, its parent's /proc/<ppid>/environ, its grandparent's (supervisor)
    // /proc/<gppid>/environ, and tries to read the closed token fd from /proc/self/fd and
    // /proc/<ppid>/fd.
    write_exec(
        &d.join("probe-child"),
        &format!(
            r#"#!/usr/bin/env bash
set -u
out="{out}"
parent_pid="$1"
sup_pid="$2"
orig_fd="$3"
{{
  echo "=== CHILD_ENV ==="
  env
  echo "=== PARENT_ENVIRON ==="
  tr '\0' '\n' < "/proc/$parent_pid/environ"
  echo "=== SUP_ENVIRON ==="
  tr '\0' '\n' < "/proc/$sup_pid/environ"
  echo "=== CHILD_ORIG_FD ==="
  if [ -e "/proc/self/fd/$orig_fd" ]; then
    cat "/proc/self/fd/$orig_fd" 2>&1 || echo "FD_READ_ERR"
  else
    echo "CLOSED"
  fi
  echo "=== PARENT_ORIG_FD ==="
  if [ -e "/proc/$parent_pid/fd/$orig_fd" ]; then
    cat "/proc/$parent_pid/fd/$orig_fd" 2>&1 || echo "FD_READ_ERR"
  else
    echo "CLOSED"
  fi
  echo "=== DONE ==="
}} > "$out"
"#,
            out = d.join("probe.out").display()
        ),
    );

    let stub = |name: &str, run_probe: bool| {
        let probe_call = if run_probe {
            format!(
                r#"
"{probe}" "$$" "$PPID" "$tfd"
exit 3
"#,
                probe = d.join("probe-child").display()
            )
        } else {
            String::from("trap 'exit 0' TERM\nfor _ in $(seq 1 400); do sleep 0.05; done\n")
        };
        format!(
            r#"#!/usr/bin/env bash
[ "${{1:-}}" = -e ] && exit 0
if [ "${{1:-}}" = --features ]; then printf '%s\n' {FEATURES}; exit 0; fi
tfd="${{NOEVIA_PROJECT_STORE_TOKEN_FD:-}}"
stok=""
if [ -n "$tfd" ]; then
  IFS= read -r -u "$tfd" stok || true
  exec {{tfd}}<&- 2>/dev/null || true
fi
printf '%s' "$stok" > "{tok}"
{probe_call}
"#,
            tok = d.join(format!("token-{name}")).display(),
            probe_call = probe_call,
        )
    };
    write_exec(&d.join("bin/node"), &stub("node", false));
    write_exec(&d.join("noevia-server"), &stub("front", true));

    let out = supervisor(d)
        .env("NOEVIA_TEST_SENTINEL", "sentinel-4174-readable")
        .output()
        .unwrap_or_else(|e| unreachable!("{e}"));
    assert_eq!(
        out.status.code(),
        Some(3),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let front_tok = fs::read_to_string(d.join("token-front")).unwrap_or_default();
    let node_tok = fs::read_to_string(d.join("token-node")).unwrap_or_default();
    assert_eq!(
        front_tok.len(),
        64,
        "front must receive 64-char secret over fd"
    );
    assert_eq!(
        front_tok, node_tok,
        "node and front must receive the same per-start secret"
    );
    let probe = fs::read_to_string(d.join("probe.out")).unwrap_or_default();
    assert!(
        probe.contains("=== DONE ==="),
        "probe ran to completion: {probe}"
    );
    // Non-vacuous check: prove /proc/<pid>/environ was genuinely readable for both parent and supervisor.
    let parent_sec = probe
        .split("=== PARENT_ENVIRON ===")
        .nth(1)
        .and_then(|s| s.split("=== SUP_ENVIRON ===").next())
        .unwrap_or("");
    let sup_sec = probe
        .split("=== SUP_ENVIRON ===")
        .nth(1)
        .and_then(|s| s.split("=== CHILD_ORIG_FD ===").next())
        .unwrap_or("");
    assert!(
        parent_sec.contains("NOEVIA_TEST_SENTINEL=sentinel-4174-readable"),
        "parent /proc/<pid>/environ must be readable and contain sentinel:
{probe}"
    );
    // The supervisor itself is not dumpable (it holds the secrets longest), so a same-uid reader is refused its
    // `/proc/<pid>/environ`. Root with CAP_SYS_PTRACE is not refused, so the refusal is only asserted when the
    // test does not run as root (the parent section above stays the non-vacuous proof that environ is readable
    // for a dumpable process).
    #[cfg(target_os = "linux")]
    if !running_as_root() {
        assert!(
            !sup_sec.contains("NOEVIA_TEST_SENTINEL"),
            "a non-dumpable supervisor must refuse a same-uid read of /proc/<pid>/environ:
{probe}"
        );
    }
    #[cfg(not(target_os = "linux"))]
    let _ = sup_sec;
    assert!(
        !probe.contains(&front_tok),
        "store secret must never be readable by child process via env, /proc/*/environ, or /proc/*/fd:\n{probe}"
    );
    assert!(
        probe.contains("=== CHILD_ORIG_FD ===\nCLOSED"),
        "child must not inherit the token fd:\n{probe}"
    );
    assert!(
        probe.contains("=== PARENT_ORIG_FD ===\nCLOSED"),
        "parent must have closed the token fd before spawning child:\n{probe}"
    );
    assert!(
        !probe.contains("NOEVIA_PROJECT_STORE_TOKEN="),
        "NOEVIA_PROJECT_STORE_TOKEN env var must not exist anywhere in /proc/*/environ:\n{probe}"
    );
}

/// The supervisor is the longest-lived holder of the secrets it hands out. Read from a child (a same-uid
/// process, as any Code or helper process would be): its core limit is 0, it is not dumpable (a same-uid reader
/// is refused `/proc/<pid>/environ`), and Core's limit is inherited. Linux only (needs /proc).
#[cfg(target_os = "linux")]
#[test]
fn the_supervisor_is_not_dumpable_has_no_core_limit_and_core_inherits_the_limit() {
    let w = work();
    let child = supervisor(w.path())
        .spawn()
        .unwrap_or_else(|e| unreachable!("{e}"));
    assert!(
        wait_for(w.path(), "front UI_HOST") && wait_for(w.path(), "node UI_HOST"),
        "{}",
        log(w.path())
    );
    let l = log(w.path());
    for who in ["node", "front"] {
        let line = l
            .lines()
            .find(|line| line.starts_with(&format!("{who} UI_HOST")))
            .unwrap_or_else(|| unreachable!("{who}: {l}"));
        assert!(
            line.contains(" PCORE=0/0 "),
            "the supervisor's limit, read from /proc by {who}: {line}"
        );
        assert!(
            line.contains(" CCORE=0 "),
            "{who} inherits RLIMIT_CORE 0: {line}"
        );
        if !running_as_root() {
            assert!(
                line.contains(" PENV=denied "),
                "a same-uid {who} cannot read the supervisor's environ: {line}"
            );
        }
    }
    fs::write(w.path().join("die-front"), "").unwrap_or_else(|e| unreachable!("{e}"));
    let _ = child.wait_with_output();
}

/// A hardening that fails ends the start with exit 2 before anything is read, made or started (a test build
/// forces the failure; the hook exists only under the `tests` feature, which this package's own test builds turn on).
#[cfg(feature = "tests")]
#[test]
fn a_hardening_that_fails_refuses_to_start_and_starts_nothing() {
    let w = work();
    let out = supervisor(w.path())
        .env("WEB_SUPERVISOR_TEST_FAIL_HARDENING", "1")
        .output()
        .unwrap_or_else(|e| unreachable!("{e}"));
    assert_eq!(out.status.code(), Some(2));
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(
        err.contains("hardening forced to fail; refusing to start"),
        "{err}"
    );
    assert!(
        log(w.path()).is_empty(),
        "nothing may have started: {}",
        log(w.path())
    );
    // And without the variable the same binary starts (so the failure above is the hook's doing).
    let ok = supervisor(w.path())
        .arg("--check")
        .output()
        .unwrap_or_else(|e| unreachable!("{e}"));
    assert_eq!(
        ok.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&ok.stderr)
    );
}

/// Core is started with --disable-sigusr1 first and its script last, and with nothing from the environment
/// added to its arguments.
#[test]
fn core_is_started_with_sigusr1_disabled() {
    let w = work();
    let child = supervisor(w.path())
        .env("NODE_OPTIONS", "--max-old-space-size=4096")
        .spawn()
        .unwrap_or_else(|e| unreachable!("{e}"));
    assert!(
        wait_for(w.path(), "front UI_HOST") && wait_for(w.path(), "node UI_HOST"),
        "{}",
        log(w.path())
    );
    let l = log(w.path());
    let node = l
        .lines()
        .find(|line| line.starts_with("node UI_HOST"))
        .unwrap_or_else(|| unreachable!("{l}"));
    assert!(
        node.ends_with("NODEARGS=--disable-sigusr1 server/index.cjs"),
        "{node}"
    );
    fs::write(w.path().join("die-front"), "").unwrap_or_else(|e| unreachable!("{e}"));
    let _ = child.wait_with_output();
}

/// `--health` probes loopback `GET /api/setup/status` with no `node` or `curl` on PATH:
/// 0 on HTTP 2xx, 1 on non-2xx, connection refused, or invalid `UI_PORT`.
#[test]
fn health_probe_checks_loopback_setup_status_without_node_or_curl() {
    use std::io::{Read, Write};
    use std::net::TcpListener;

    let w = work();
    // Connection refused on an unbound ephemeral port (grab and drop a listener).
    let closed_port = {
        let l = TcpListener::bind("127.0.0.1:0").unwrap_or_else(|e| unreachable!("{e}"));
        l.local_addr()
            .unwrap_or_else(|e| unreachable!("{e}"))
            .port()
    };
    let out = Command::new(env!("CARGO_BIN_EXE_noevia-web-supervisor"))
        .arg("--health")
        .env_clear()
        .env("UI_PORT", closed_port.to_string())
        .output()
        .unwrap_or_else(|e| unreachable!("{e}"));
    assert_eq!(out.status.code(), Some(1), "unbound port must fail health");

    // Invalid UI_PORT fails closed (exit 1).
    for bad in ["0", "70000", "abc", "00000008021"] {
        let out = Command::new(env!("CARGO_BIN_EXE_noevia-web-supervisor"))
            .arg("--health")
            .env_clear()
            .env("UI_PORT", bad)
            .output()
            .unwrap_or_else(|e| unreachable!("{e}"));
        assert_eq!(out.status.code(), Some(1), "UI_PORT={bad} must fail health");
    }

    // Minimal one-shot HTTP servers for 200 (pass) and 503 (fail), with empty PATH.
    for (status_line, want_rc) in [
        ("HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{}", 0),
        (
            "HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\n\r\n",
            1,
        ),
    ] {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap_or_else(|e| unreachable!("{e}"));
        let port = listener
            .local_addr()
            .unwrap_or_else(|e| unreachable!("{e}"))
            .port();
        let reply = status_line.to_owned();
        let handle = std::thread::spawn(move || {
            if let Ok((mut conn, _)) = listener.accept() {
                let mut req = [0u8; 512];
                let _ = conn.read(&mut req);
                let text = String::from_utf8_lossy(&req);
                let resp = if text.starts_with("GET /api/setup/status HTTP/1.") {
                    reply
                } else {
                    "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n".to_owned()
                };
                let _ = conn.write_all(resp.as_bytes());
            }
        });
        let out = Command::new(env!("CARGO_BIN_EXE_noevia-web-supervisor"))
            .arg("--health")
            .current_dir(w.path())
            .env_clear()
            .env("UI_PORT", port.to_string())
            .output()
            .unwrap_or_else(|e| unreachable!("{e}"));
        let _ = handle.join();
        assert_eq!(
            out.status.code(),
            Some(want_rc),
            "status_line={status_line} stderr={}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
}

/// An inherited `NOEVIA_FRONT_ONLY=1` is scrubbed so a front running beside Node never skips Core on `/api/ready`.
#[test]
fn inherited_front_only_is_scrubbed_before_children_start() {
    let w = work();
    write_exec(
        &w.path().join("noevia-server"),
        &format!(
            r#"#!/usr/bin/env bash
if [ "${{1:-}}" = --features ]; then printf '%s\n' {FEATURES}; exit 0; fi
echo "front FONLY=${{NOEVIA_FRONT_ONLY-unset}}" >> "{log}"
exit 3
"#,
            log = w.path().join("log").display(),
        ),
    );
    let out = supervisor(w.path())
        .env("NOEVIA_FRONT_ONLY", "1")
        .output()
        .unwrap_or_else(|e| unreachable!("{e}"));
    assert_eq!(
        out.status.code(),
        Some(3),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        log(w.path()).contains("front FONLY=unset"),
        "{}",
        log(w.path())
    );
}

/// #4250 L3: health probe parity on HTTP redirects. If `/api/setup/status` redirects (302) to a
/// 200 endpoint, BOTH the Rust binary (`--health`) and `build/web-supervisor.sh --health` (node
/// fetch path) must reject the redirect (exit 1), matching `curl -fsS` and `/dev/tcp`.
#[test]
fn health_probe_redirect_parity_rejects_302_to_200_4250() {
    use std::io::{Read, Write};
    use std::net::TcpListener;

    let live_script =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../build/web-supervisor.sh");
    let listener = TcpListener::bind("127.0.0.1:0").unwrap_or_else(|e| unreachable!("{e}"));
    let port = listener
        .local_addr()
        .unwrap_or_else(|e| unreachable!("{e}"))
        .port();
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let stop_srv = std::sync::Arc::clone(&stop);
    let handle = std::thread::spawn(move || {
        let _ = listener.set_nonblocking(true);
        while !stop_srv.load(std::sync::atomic::Ordering::Relaxed) {
            if let Ok((mut conn, _)) = listener.accept() {
                let _ = conn.set_nonblocking(false);
                let mut req = [0u8; 512];
                let n = conn.read(&mut req).unwrap_or(0);
                let text = String::from_utf8_lossy(req.get(..n).unwrap_or_default());
                let resp = if text.starts_with("GET /api/setup/status ") {
                    format!(
                        "HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1:{port}/ok\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    )
                } else if text.starts_with("GET /ok ") {
                    "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}".to_owned()
                } else {
                    "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                        .to_owned()
                };
                let _ = conn.write_all(resp.as_bytes());
            } else {
                std::thread::sleep(Duration::from_millis(5));
            }
        }
    });

    // 1. Rust --health rejects 302->200 (exit 1)
    let rust_out = Command::new(env!("CARGO_BIN_EXE_noevia-web-supervisor"))
        .arg("--health")
        .env_clear()
        .env("UI_PORT", port.to_string())
        .output()
        .unwrap_or_else(|e| unreachable!("{e}"));
    assert_eq!(
        rust_out.status.code(),
        Some(1),
        "Rust --health must reject 302 redirect to 200"
    );

    let have_bin = |name: &str| {
        Command::new(name)
            .arg("--version")
            .output()
            .is_ok_and(|o| o.status.success())
    };
    let in_ci = std::env::var_os("CI").is_some();

    // 2. Shell --health (node fetch path) also rejects 302->200 (exit 1).
    if have_bin("node") {
        let sh_out = Command::new("bash")
            .arg(&live_script)
            .arg("--health")
            .env("UI_PORT", port.to_string())
            .env_remove("NOEVIA_WEB_SUPERVISOR_RUST")
            .env_remove("NOEVIA_RUST_SUPERVISOR")
            .output()
            .unwrap_or_else(|e| unreachable!("{e}"));
        assert_eq!(
            sh_out.status.code(),
            Some(1),
            "Shell --health (node) must reject 302 redirect to 200 (parity with Rust): stderr={}",
            String::from_utf8_lossy(&sh_out.stderr)
        );
    } else {
        assert!(
            !in_ci,
            "node is required under CI to verify shell --health redirect parity"
        );
    }

    // 3. Shell --health (curl path, reached when NOEVIA_RUST_SUPERVISOR=1) also rejects 302->200 (exit 1).
    if have_bin("curl") {
        let sh_curl = Command::new("bash")
            .arg(&live_script)
            .arg("--health")
            .env("UI_PORT", port.to_string())
            .env("NOEVIA_RUST_SUPERVISOR", "1")
            .env_remove("NOEVIA_WEB_SUPERVISOR_RUST")
            .output()
            .unwrap_or_else(|e| unreachable!("{e}"));
        assert_eq!(
            sh_curl.status.code(),
            Some(1),
            "Shell --health (curl) must reject 302 redirect to 200 (parity with Rust): stderr={}",
            String::from_utf8_lossy(&sh_curl.stderr)
        );
    } else {
        assert!(
            !in_ci,
            "curl is required under CI to verify shell --health redirect parity"
        );
    }

    stop.store(true, std::sync::atomic::Ordering::Relaxed);
    let _ = handle.join();

    // Positive 200 check for both shell paths (node and curl) so status parsing accepts 2xx.
    let ok_listener = TcpListener::bind("127.0.0.1:0").unwrap_or_else(|e| unreachable!("{e}"));
    let ok_port = ok_listener
        .local_addr()
        .unwrap_or_else(|e| unreachable!("{e}"))
        .port();
    let ok_stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let ok_stop_srv = std::sync::Arc::clone(&ok_stop);
    let ok_handle = std::thread::spawn(move || {
        let _ = ok_listener.set_nonblocking(true);
        while !ok_stop_srv.load(std::sync::atomic::Ordering::Relaxed) {
            if let Ok((mut conn, _)) = ok_listener.accept() {
                let _ = conn.set_nonblocking(false);
                let mut req = [0u8; 512];
                let _ = conn.read(&mut req);
                let _ = conn.write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}",
                );
            } else {
                std::thread::sleep(Duration::from_millis(5));
            }
        }
    });
    if have_bin("node") {
        let out = Command::new("bash")
            .arg(&live_script)
            .arg("--health")
            .env("UI_PORT", ok_port.to_string())
            .env_remove("NOEVIA_WEB_SUPERVISOR_RUST")
            .env_remove("NOEVIA_RUST_SUPERVISOR")
            .output()
            .unwrap_or_else(|e| unreachable!("{e}"));
        assert_eq!(
            out.status.code(),
            Some(0),
            "Shell --health (node) must pass on 200"
        );
    }
    if have_bin("curl") {
        let out = Command::new("bash")
            .arg(&live_script)
            .arg("--health")
            .env("UI_PORT", ok_port.to_string())
            .env("NOEVIA_RUST_SUPERVISOR", "1")
            .env_remove("NOEVIA_WEB_SUPERVISOR_RUST")
            .output()
            .unwrap_or_else(|e| unreachable!("{e}"));
        assert_eq!(
            out.status.code(),
            Some(0),
            "Shell --health (curl) must pass on 200"
        );
    }
    ok_stop.store(true, std::sync::atomic::Ordering::Relaxed);
    let _ = ok_handle.join();
}
