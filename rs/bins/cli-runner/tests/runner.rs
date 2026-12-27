//! The runner binary end to end, with the fake CLIs in `tests/fixtures/bin` (synthetic only).
//!
//! Without root these run in the runner's unprivileged test mode (every account's CLI runs as the
//! test's own uid, through the real `__exec` wrapper). The kernel-isolation test needs root and says
//! `SKIPPED (needs root)` without it: it is never reported as a pass when it did not run.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

use cli_runner_proto::{
    sign, Answer, Capability, Cli, Event, Op, Refusal, Request, TurnLine, TurnRequest,
};
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

const A: &str = "aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaaaa";
const B: &str = "bbbbbbbb-bbbb-bbbb-bbbb-bbbbbbbbbbbb";

fn fixtures() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/bin")
}

fn is_root() -> bool {
    rustix::process::geteuid().is_root()
}

/// The runner is started through bash with every descriptor above stderr closed: cargo and the test
/// binary hold some without close-on-exec (the build-slot lock among them), and the runner refuses
/// to start with one, so nothing it starts can hold them.
const CLOSE_FDS: &str = r#"for f in /proc/$$/fd/*; do n=${f##*/}; if [ "$n" -gt 2 ] 2>/dev/null; then eval "exec $n>&-" 2>/dev/null; fi; done; "#;

/// Whether `pid` is a live process (a zombie counts as gone).
fn alive(pid: u32) -> bool {
    match std::fs::read_to_string(format!("/proc/{pid}/stat")) {
        Ok(s) => !s
            .rsplit(')')
            .next()
            .unwrap_or_default()
            .trim_start()
            .starts_with('Z'),
        Err(_) => false,
    }
}

fn gone_within(pid: u32, d: Duration) -> bool {
    let deadline = Instant::now() + d;
    while Instant::now() < deadline {
        if !alive(pid) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    !alive(pid)
}

/// How a child ended; `None` when it still runs after `d`.
fn ended_within(child: &mut Child, d: Duration) -> Option<ExitStatus> {
    let deadline = Instant::now() + d;
    loop {
        let ended = child.try_wait().unwrap();
        if ended.is_some() || Instant::now() >= deadline {
            return ended;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// SIGKILLs the recorded pids that are still alive when dropped, so a test that fails half way (a
/// mutant, a panic) never leaves its runner or CLI behind on the build host.
struct KillOnDrop(Vec<u32>);

impl Drop for KillOnDrop {
    fn drop(&mut self) {
        for &pid in &self.0 {
            if alive(pid) {
                if let Some(p) = i32::try_from(pid)
                    .ok()
                    .and_then(rustix::process::Pid::from_raw)
                {
                    let _ = rustix::process::kill_process(p, rustix::process::Signal::KILL);
                }
            }
        }
    }
}

/// The file `name` in account `uid`'s claude home.
fn claude_file(root: &Path, uid: u32, name: &str) -> PathBuf {
    root.join(format!("homes/{uid}/claude/{name}"))
}

/// In a request's `cap`: not signed yet, and for whom ([`Runner::ready`]).
const SIGN_FOR: &str = "sign for ";

/// The capability for `req` as it is now, with a one-time value of its own.
fn capability(user: &str, req: &Request, exp: i64) -> Capability {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let nonce = u128::from(NEXT.fetch_add(1, Ordering::Relaxed)).to_be_bytes();
    Capability::for_request(user, req, nonce, exp).unwrap()
}

struct Runner {
    child: Child,
    root: PathBuf,
    log: PathBuf,
}

impl Runner {
    fn start(root: &Path) -> Runner {
        Runner::start_with(root, &[])
    }

    fn command(root: &Path, log: &Path, extra: &[(&str, &str)]) -> Command {
        Runner::command_via(root, log, extra, r#"exec "$0""#)
    }

    /// `then`: the bash that starts the runner (`$0`), after it closed every descriptor above stderr.
    fn command_via(root: &Path, log: &Path, extra: &[(&str, &str)], then: &str) -> Command {
        let mut cmd = Command::new("/bin/bash");
        cmd.arg("-c")
            .arg(format!("{CLOSE_FDS}{then}"))
            .arg(env!("CARGO_BIN_EXE_cli-runner"));
        cmd.env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("CLI_RUNNER_HOMES", root.join("homes"))
            .env("CLI_RUNNER_RUN_DIR", root.join("run"))
            .env("CLI_RUNNER_BIN_DIR", fixtures())
            .env("CLI_RUNNER_MEMINFO", root.join("meminfo"))
            .env("CLI_RUNNER_CGROUP_DIR", root.join("cg"))
            // Stray credentials in the runner's own environment must never reach a CLI.
            .env(
                "ANTHROPIC_API_KEY",
                "sk-ant-api03-RUNNER-ENV-SHOULD-NOT-PASS",
            )
            .env("GOOGLE_API_KEY", "runner-env-google-key")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(std::fs::File::create(log).unwrap());
        if !is_root() {
            cmd.env("CLI_RUNNER_UNPRIVILEGED_TEST", "1");
        }
        for (k, v) in extra {
            cmd.env(k, v);
        }
        cmd
    }

    fn start_with(root: &Path, extra: &[(&str, &str)]) -> Runner {
        Runner::start_via(root, extra, r#"exec "$0""#)
    }

    /// Returns once this very runner serves: it says so in its log, which is empty at its start, after its key and its
    /// socket are in place. That the two files are there says nothing in a folder used before: a runner that was killed
    /// leaves both behind.
    fn start_via(root: &Path, extra: &[(&str, &str)], then: &str) -> Runner {
        let log = root.join(format!("runner-{}.log", std::process::id()));
        let child = Runner::command_via(root, &log, extra, then)
            .spawn()
            .unwrap();
        let r = Runner {
            child,
            root: root.to_path_buf(),
            log,
        };
        let deadline = Instant::now() + Duration::from_secs(10);
        while !r.log_text().contains("cli-runner: listening\n") {
            assert!(
                Instant::now() < deadline,
                "the runner did not start: {}",
                r.log_text()
            );
            std::thread::sleep(Duration::from_millis(20));
        }
        r
    }

    fn sock(&self) -> PathBuf {
        self.root.join("run/runner.sock")
    }

    fn key_path(&self) -> PathBuf {
        self.root.join("run/cap.key")
    }

    fn key(&self) -> Vec<u8> {
        std::fs::read(self.key_path()).unwrap()
    }

    fn log_text(&self) -> String {
        std::fs::read_to_string(&self.log).unwrap_or_default()
    }

    /// `req`, signed for `user` as it is now.
    fn signed(&self, user: &str, req: &Request) -> Request {
        let cap = capability(user, req, now_ms() + 30_000);
        Request {
            cap: sign(&self.key(), &cap).unwrap(),
            ..req.clone()
        }
    }

    /// `req` as it goes out: one made by [`Runner::req`] is signed now, with what the test put in it since.
    fn ready(&self, req: &Request) -> Request {
        match req.cap.strip_prefix(SIGN_FOR) {
            Some(user) => self.signed(user, req),
            None => req.clone(),
        }
    }

    /// One request, its answer line, and (for events) every event line until `End`.
    fn call(&self, req: &Request) -> (Answer, Vec<Event>, String) {
        let req = &self.ready(req);
        let mut s = UnixStream::connect(self.sock()).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
        let mut line = serde_json::to_vec(req).unwrap();
        line.push(b'\n');
        s.write_all(&line).unwrap();
        let mut r = BufReader::new(s);
        let mut raw = String::new();
        r.read_line(&mut raw).unwrap();
        let answer: Answer = serde_json::from_str(raw.trim_end()).unwrap();
        let mut events = Vec::new();
        if req.op == Some(Op::Events) && answer.ok {
            loop {
                let mut l = String::new();
                if r.read_line(&mut l).unwrap_or(0) == 0 {
                    break;
                }
                raw.push_str(&l);
                let e: Event = serde_json::from_str(l.trim_end()).unwrap();
                if e == Event::End {
                    break;
                }
                events.push(e);
            }
        }
        (answer, events, raw)
    }

    fn req(&self, user: &str, op: Op, cli: Option<Cli>) -> Request {
        Request {
            cap: format!("{SIGN_FOR}{user}"),
            op: Some(op),
            cli,
            ..Request::default()
        }
    }

    fn stop(mut self) -> String {
        let _ = rustix::process::kill_process(
            rustix::process::Pid::from_child(&self.child),
            rustix::process::Signal::TERM,
        );
        let _ = self.child.wait();
        self.log_text()
    }
}

impl Drop for Runner {
    /// SIGTERM first, so the runner stops every CLI it started (a SIGKILLed runner cannot), then
    /// SIGKILL if it has not exited within 5 s. Never signals a pid that was already reaped.
    fn drop(&mut self) {
        if !matches!(self.child.try_wait(), Ok(None)) {
            return;
        }
        let _ = rustix::process::kill_process(
            rustix::process::Pid::from_child(&self.child),
            rustix::process::Signal::TERM,
        );
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if !matches!(self.child.try_wait(), Ok(None)) {
                return;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn now_ms() -> i64 {
    cli_runner::now_ms()
}

/// Signs `user` in to `cli` with the fake: login, wait for its prompt, the good code, all events.
fn sign_in(r: &Runner, user: &str, cli: Cli) -> (String, Vec<Event>, String) {
    let (a, _, raw0) = r.call(&r.req(user, Op::Login, Some(cli)));
    assert!(a.ok, "login: {raw0}");
    let id = a.login_id.unwrap();
    let mut transcript = raw0;
    // Wait for the prompt before answering it.
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let mut q = r.req(user, Op::Events, Some(cli));
        q.login_id = Some(id.clone());
        let mut s = UnixStream::connect(r.sock()).unwrap();
        let mut line = serde_json::to_vec(&r.ready(&q)).unwrap();
        line.push(b'\n');
        s.write_all(&line).unwrap();
        let got = read_for(&mut s, Duration::from_millis(500));
        if got.contains("code") && got.contains("> ") || got.contains("code: ") {
            break;
        }
        assert!(Instant::now() < deadline, "no prompt: {got}");
        std::thread::sleep(Duration::from_millis(100));
    }
    let mut input = r.req(user, Op::Input, Some(cli));
    input.login_id = Some(id.clone());
    input.d = Some("good-code\n".into());
    let (a, _, raw) = r.call(&input);
    assert!(a.ok, "input: {raw}");
    transcript.push_str(&raw);
    let mut ev = r.req(user, Op::Events, Some(cli));
    ev.login_id = Some(id.clone());
    let (a, events, raw) = r.call(&ev);
    assert!(a.ok);
    transcript.push_str(&raw);
    (id, events, transcript)
}

/// What arrives on `s` within `d`.
fn read_for(s: &mut UnixStream, d: Duration) -> String {
    s.set_read_timeout(Some(Duration::from_millis(50))).unwrap();
    let end = Instant::now() + d;
    let mut got = Vec::new();
    let mut buf = [0u8; 4096];
    while Instant::now() < end {
        match s.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => got.extend_from_slice(&buf[..n]),
            Err(_) => {}
        }
    }
    String::from_utf8_lossy(&got).into_owned()
}

fn token(root: &Path, uid: u32, cli: &str) -> String {
    std::fs::read_to_string(root.join(format!("homes/{uid}/{cli}/token.canary"))).unwrap()
}

#[test]
fn unsigned_forged_expired_and_mismatched_capabilities_are_refused() {
    let t = tempfile::tempdir().unwrap();
    let r = Runner::start(t.path());
    let forbidden = |req: Request| {
        let (a, _, raw) = r.call(&req);
        assert!(!a.ok, "{raw}");
        assert_eq!(a.refusal, Some(Refusal::Forbidden), "{raw}");
    };
    // Unsigned.
    forbidden(Request {
        op: Some(Op::Status),
        ..Request::default()
    });
    let status = r.req(A, Op::Status, None);
    let login = r.req(A, Op::Login, Some(Cli::Claude));
    // `sent` under a capability made for `signed`.
    let with = |sent: &Request, signed: &Request, key: &[u8], exp: i64| Request {
        cap: sign(key, &capability(A, signed, exp)).unwrap(),
        ..sent.clone()
    };
    let soon = now_ms() + 30_000;
    // Forged: signed with a key of our own.
    forbidden(with(&status, &status, &[9u8; 32], soon));
    // Expired, and good for longer than a minute.
    forbidden(with(&status, &status, &r.key(), now_ms() - 1));
    forbidden(with(&status, &status, &r.key(), now_ms() + 90_000));
    // A status capability used for a wipe, and a claude one for agy.
    forbidden(with(&r.req(A, Op::Wipe, None), &status, &r.key(), soon));
    let agy = r.req(A, Op::Login, Some(Cli::Agy));
    forbidden(with(&agy, &login, &r.key(), soon));
    // One made for a sign-in used for another, or with other input.
    let input = |id: &str, d: &str| Request {
        login_id: Some(id.into()),
        d: Some(d.into()),
        ..r.req(A, Op::Input, Some(Cli::Claude))
    };
    let made_for = input("lg_1", "code");
    forbidden(with(&input("lg_2", "code"), &made_for, &r.key(), soon));
    forbidden(with(&input("lg_1", "other"), &made_for, &r.key(), soon));
    // As it was made it is taken (there is no such sign-in), once.
    let once = with(&made_for, &made_for, &r.key(), soon);
    assert_eq!(r.call(&once).0.refusal, Some(Refusal::NotFound));
    forbidden(once);
    // A request line that is not JSON.
    let mut s = UnixStream::connect(r.sock()).unwrap();
    s.write_all(b"hello\n").unwrap();
    let mut got = String::new();
    BufReader::new(s).read_line(&mut got).unwrap();
    assert!(got.contains("bad_request"), "{got}");
    // And the real thing works.
    let (a, _, _) = r.call(&r.req(A, Op::Status, None));
    assert!(a.ok);
    assert_eq!(a.providers.unwrap().len(), Cli::ALL.len());
}

/// Stopped the very moment its socket is there, a runner still stops in order: the socket is gone with it.
#[test]
fn a_runner_stopped_at_once_leaves_no_socket() {
    for _ in 0..20 {
        let t = tempfile::tempdir().unwrap();
        let log = t.path().join("runner.log");
        let mut child = Runner::command(t.path(), &log, &[]).spawn().unwrap();
        let _cleanup = KillOnDrop(vec![child.id()]);
        let sock = t.path().join("run/runner.sock");
        let deadline = Instant::now() + Duration::from_secs(10);
        while !sock.exists() {
            assert!(Instant::now() < deadline, "the runner did not start");
            std::hint::spin_loop();
        }
        let _ = rustix::process::kill_process(
            rustix::process::Pid::from_child(&child),
            rustix::process::Signal::TERM,
        );
        let ended = ended_within(&mut child, Duration::from_secs(10));
        assert!(ended.is_some_and(|e| e.success()), "{ended:?}");
        assert!(!sock.exists(), "the socket was left");
    }
}

#[test]
fn a_restarted_runner_has_a_new_key_and_refuses_the_old_one() {
    let t = tempfile::tempdir().unwrap();
    let r = Runner::start(t.path());
    let old = r.ready(&r.req(A, Op::Status, None));
    let old_key = r.key();
    r.stop();
    let r2 = Runner::start(t.path());
    assert_ne!(old_key, r2.key());
    let (a, _, _) = r2.call(&old);
    assert_eq!(a.refusal, Some(Refusal::Forbidden));
}

/// A runner that was killed leaves its key and its socket behind. The next one in that folder, slow to start, is waited
/// for: what is read then is its key, and it is the one that answers.
#[test]
fn a_start_waits_for_its_own_runner_not_for_the_files_of_the_one_before() {
    let t = tempfile::tempdir().unwrap();
    let mut r = Runner::start(t.path());
    let old = r.ready(&r.req(A, Op::Status, None));
    let old_key = r.key();
    r.child.kill().unwrap();
    r.child.wait().unwrap();
    assert!(r.sock().exists() && r.key_path().exists());
    let r2 = Runner::start_via(t.path(), &[], r#"sleep 1; exec "$0""#);
    assert_ne!(old_key, r2.key());
    let (a, _, _) = r2.call(&old);
    assert_eq!(a.refusal, Some(Refusal::Forbidden));
}

#[test]
fn the_canary_never_leaves_the_home_and_the_cli_gets_a_clean_environment() {
    let t = tempfile::tempdir().unwrap();
    let r = Runner::start(t.path());
    let (_, events, mut transcript) = sign_in(&r, A, Cli::Claude);
    let canary = token(t.path(), 20001, "claude");
    assert_eq!(canary.len(), 24, "the fake wrote its canary");
    let out: String = events
        .iter()
        .filter_map(|e| match e {
            Event::Out { d, .. } => Some(d.clone()),
            _ => None,
        })
        .collect();
    // The fake printed `sk-ant-oat01-<canary>` to stderr, i.e. into the PTY: redacted.
    assert!(out.contains("[redacted]"), "{out}");
    assert!(
        out.contains("ENVCHECK anthropic=[] google=[] nnp=[1]"),
        "{out}"
    );
    assert!(events
        .iter()
        .any(|e| matches!(e, Event::Exit { code: 0, .. })));
    let status = events.iter().find_map(|e| match e {
        Event::Status { facts, .. } => Some(facts.clone()),
        _ => None,
    });
    let status = status.expect("a status event after exit");
    assert_eq!(status.state, "signed_in");
    assert_eq!(status.plan.as_deref(), Some("Max"));
    // Refresh and status run `auth status`, which also prints the canary to stderr.
    for op in [Op::Refresh, Op::Status, Op::Logout] {
        let (a, _, raw) = r.call(&r.req(A, op, Some(Cli::Claude)));
        assert!(a.ok, "{raw}");
        transcript.push_str(&raw);
    }
    // /proc/<runner>/environ.
    let environ = std::fs::read(format!("/proc/{}/environ", r.child.id())).unwrap();
    let log = r.stop();
    for (what, text) in [
        ("socket answers and events", transcript.as_str()),
        ("runner log", log.as_str()),
        ("runner environ", &String::from_utf8_lossy(&environ)),
    ] {
        assert!(!text.contains(&canary), "the canary is in the {what}");
    }
    // The log line shape: an account hash, never the id.
    assert!(!log.contains(A));
    assert!(log.contains("\"op\":\"login\""));
}

#[test]
fn logout_deletes_the_home_without_reading_it() {
    let t = tempfile::tempdir().unwrap();
    let r = Runner::start(t.path());
    sign_in(&r, A, Cli::Agy);
    let home = t.path().join("homes/20001/agy");
    // A file nobody may read and a FIFO a reader would block on.
    let locked = home.join("locked");
    std::fs::write(&locked, b"x").unwrap();
    std::fs::set_permissions(&locked, std::os::unix::fs::PermissionsExt::from_mode(0o000)).unwrap();
    let fifo = home.join("fifo");
    assert!(Command::new("mkfifo")
        .arg(&fifo)
        .status()
        .unwrap()
        .success());
    let (a, _, raw) = r.call(&r.req(A, Op::Logout, Some(Cli::Agy)));
    assert!(a.ok, "{raw}");
    assert_eq!(a.providers.unwrap()[0].state, "signed_out");
    assert!(!home.exists());
}

#[test]
fn a_busy_host_refuses_a_new_cli_process() {
    let t = tempfile::tempdir().unwrap();
    std::fs::write(
        t.path().join("meminfo"),
        "MemTotal: 1000 kB\nMemAvailable: 100 kB\n",
    )
    .unwrap();
    let r = Runner::start(t.path());
    let (a, _, raw) = r.call(&r.req(A, Op::Login, Some(Cli::Claude)));
    assert_eq!(a.refusal, Some(Refusal::Busy), "{raw}");
    std::fs::write(
        t.path().join("meminfo"),
        "MemTotal: 1000 kB\nMemAvailable: 900 kB\n",
    )
    .unwrap();
    std::fs::create_dir_all(t.path().join("cg")).unwrap();
    std::fs::write(t.path().join("cg/memory.current"), "900\n").unwrap();
    std::fs::write(t.path().join("cg/memory.max"), "1000\n").unwrap();
    let (a, _, _) = r.call(&r.req(A, Op::Login, Some(Cli::Claude)));
    assert_eq!(a.refusal, Some(Refusal::Busy));
    std::fs::write(t.path().join("cg/memory.current"), "100\n").unwrap();
    let (a, _, raw) = r.call(&r.req(A, Op::Login, Some(Cli::Claude)));
    assert!(a.ok, "{raw}");
}

#[test]
fn a_sign_in_survives_a_runner_restart() {
    let t = tempfile::tempdir().unwrap();
    let r = Runner::start(t.path());
    sign_in(&r, A, Cli::Claude);
    sign_in(&r, A, Cli::Agy);
    r.stop();
    // A new runner process (a recreated container keeps only the homes volume).
    let _ = std::fs::remove_dir_all(t.path().join("run"));
    let r2 = Runner::start(t.path());
    let (a, _, raw) = r2.call(&r2.req(A, Op::Status, None));
    let p = a.providers.unwrap();
    let state = |c: Cli| p.iter().find(|f| f.cli == c).unwrap().state.clone();
    assert_eq!(state(Cli::Claude), "signed_in", "{raw}");
    assert_eq!(state(Cli::Agy), "signed_in", "{raw}");
    // The CLI itself agrees.
    let (a, _, raw) = r2.call(&r2.req(A, Op::Refresh, Some(Cli::Claude)));
    assert_eq!(a.providers.unwrap()[0].state, "signed_in", "{raw}");
    // Another account is not.
    let (a, _, _) = r2.call(&r2.req(B, Op::Status, Some(Cli::Claude)));
    assert_eq!(a.providers.unwrap()[0].state, "signed_out");
}

#[test]
fn another_accounts_login_is_not_found() {
    let t = tempfile::tempdir().unwrap();
    let r = Runner::start(t.path());
    let (a, _, _) = r.call(&r.req(A, Op::Login, Some(Cli::Claude)));
    let id = a.login_id.unwrap();
    for op in [Op::Events, Op::Input, Op::Resize, Op::Cancel] {
        let mut q = r.req(B, op, Some(Cli::Claude));
        q.login_id = Some(id.clone());
        q.d = Some("x".into());
        q.cols = Some(80);
        q.rows = Some(24);
        let (a, _, raw) = r.call(&q);
        assert_eq!(a.refusal, Some(Refusal::NotFound), "{op:?}: {raw}");
    }
    // The same id under another cli of the owner is not found either.
    let mut q = r.req(A, Op::Input, Some(Cli::Agy));
    q.login_id = Some(id);
    q.d = Some("x".into());
    assert_eq!(r.call(&q).0.refusal, Some(Refusal::NotFound));
}

/// Starts `user`'s login to `cli` and waits for the fake's code prompt. Returns the login id.
fn start_login_at_prompt(r: &Runner, user: &str, cli: Cli) -> String {
    let (a, _, raw0) = r.call(&r.req(user, Op::Login, Some(cli)));
    assert!(a.ok, "login: {raw0}");
    let id = a.login_id.unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let mut q = r.req(user, Op::Events, Some(cli));
        q.login_id = Some(id.clone());
        let mut s = UnixStream::connect(r.sock()).unwrap();
        let mut line = serde_json::to_vec(&r.ready(&q)).unwrap();
        line.push(b'\n');
        s.write_all(&line).unwrap();
        let got = read_for(&mut s, Duration::from_millis(500));
        if got.contains("code") && got.contains("> ") || got.contains("code: ") {
            return id;
        }
        assert!(Instant::now() < deadline, "no prompt: {got}");
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// SEC-1 R1: the agy sign-in terminal is `agy acp --login`'s JSON-RPC stdin. A JSON-RPC message (or anything but a
/// sign-in code) is refused before it reaches agy; the code itself still signs in. The fake agy reads the first line
/// it gets as the code: had the JSON reached it, it would answer "Invalid code." and exit, and the good code after it
/// would find the login ended.
#[test]
fn the_agy_sign_in_terminal_takes_a_code_only() {
    let t = tempfile::tempdir().unwrap();
    let r = Runner::start(t.path());
    let id = start_login_at_prompt(&r, A, Cli::Agy);
    for bad in [
        "{\"jsonrpc\":\"2.0\",\"id\":3,\"method\":\"session/new\",\"params\":{\"cwd\":\"/\",\"mcpServers\":[]}}\n",
        "{\"jsonrpc\":\"2.0\",\"id\":4,\"method\":\"session/prompt\",\"params\":{}}\n",
        "good code\n",
        "\u{1b}[200~{\"id\":5}\u{1b}[201~",
    ] {
        let mut q = r.req(A, Op::Input, Some(Cli::Agy));
        q.login_id = Some(id.clone());
        q.d = Some(bad.into());
        let (a, _, raw) = r.call(&q);
        assert_eq!(a.refusal, Some(Refusal::BadRequest), "{bad:?}: {raw}");
    }
    let mut q = r.req(A, Op::Input, Some(Cli::Agy));
    q.login_id = Some(id.clone());
    q.d = Some("good-code\n".into());
    let (a, _, raw) = r.call(&q);
    assert!(a.ok, "the code itself is accepted: {raw}");
    let mut ev = r.req(A, Op::Events, Some(Cli::Agy));
    ev.login_id = Some(id);
    let (_, events, raw) = r.call(&ev);
    assert!(
        events
            .iter()
            .any(|e| matches!(e, Event::Exit { code: 0, .. })),
        "agy signed in with the code, so nothing refused reached it: {raw}"
    );
    let (a, _, raw) = r.call(&r.req(A, Op::Status, Some(Cli::Agy)));
    assert_eq!(a.providers.unwrap()[0].state, "signed_in", "{raw}");
}

/// T2 N2: a real paste arrives wrapped in bracketed-paste markers when agy turns that mode on; the wrapper (and padding)
/// is removed and the code signs in.
#[test]
fn a_bracketed_paste_of_the_agy_code_signs_in() {
    let t = tempfile::tempdir().unwrap();
    let r = Runner::start(t.path());
    let id = start_login_at_prompt(&r, A, Cli::Agy);
    let mut q = r.req(A, Op::Input, Some(Cli::Agy));
    q.login_id = Some(id.clone());
    q.d = Some("\u{1b}[200~ good-code \u{1b}[201~".into());
    let (a, _, raw) = r.call(&q);
    assert!(a.ok, "{raw}");
    q.d = Some("\r".into());
    let (a, _, raw) = r.call(&q);
    assert!(a.ok, "{raw}");
    let mut ev = r.req(A, Op::Events, Some(Cli::Agy));
    ev.login_id = Some(id);
    let (_, events, raw) = r.call(&ev);
    assert!(
        events
            .iter()
            .any(|e| matches!(e, Event::Exit { code: 0, .. })),
        "the unwrapped code signed in: {raw}"
    );
}

/// The filter is agy's only: Claude's sign-in terminal still takes any text (the CLI's own prompt reads it).
#[test]
fn the_claude_sign_in_terminal_is_not_filtered() {
    let t = tempfile::tempdir().unwrap();
    let r = Runner::start(t.path());
    let id = start_login_at_prompt(&r, A, Cli::Claude);
    let mut q = r.req(A, Op::Input, Some(Cli::Claude));
    q.login_id = Some(id);
    q.d = Some("{\"x\": 1} with spaces\n".into());
    let (a, _, raw) = r.call(&q);
    assert!(a.ok, "{raw}");
}

/// Slice 1b: with the cli-egress settings the runner writes the proxy's grants (one per CLI with hosts; the proxy's
/// own parser accepts them; its host rule lets claude's grant reach Anthropic only and agy's Google only), keeps them
/// across a restart, and starts claude with its own grant in the proxy URL. The token never shows in the terminal.
#[test]
fn each_cli_goes_out_through_cli_egress_with_its_own_grant() {
    let t = tempfile::tempdir().unwrap();
    let grants = t.path().join("egress/grants.json");
    let g = grants.display().to_string();
    let env = [
        ("CLI_RUNNER_EGRESS_PROXY", "http://cli-egress:8041"),
        ("CLI_RUNNER_EGRESS_GRANTS", g.as_str()),
    ];
    let r = Runner::start_with(t.path(), &env);
    let text = std::fs::read_to_string(&grants).unwrap();
    let parsed = egress_proxy::parse_grants(&text).expect("the proxy accepts the grants file");
    assert_eq!(
        parsed.len(),
        3,
        "claude, agy and codex; freebuff has no egress"
    );
    let codex = parsed
        .iter()
        .find(|x| x.task_id == "cli-codex")
        .unwrap()
        .clone();
    // Codex: the sign-in host and the ChatGPT backend, nothing else.
    assert_eq!(
        codex.domains,
        vec!["=auth.openai.com".to_owned(), "=chatgpt.com".to_owned()]
    );
    for grant in &parsed {
        for rule in &grant.domains {
            let host = rule
                .strip_prefix('=')
                .expect("runner must write exact-host rules");
            assert!(egress::host_allowed(host, &grant.domains), "{host}");
            let subdomain = format!("child.{host}");
            assert!(
                !egress::host_allowed(&subdomain, &grant.domains),
                "{} reaches {subdomain}",
                grant.task_id
            );
        }
    }
    for host in ["auth.openai.com", "chatgpt.com"] {
        assert!(egress::host_allowed(host, &codex.domains), "{host}");
        for other in parsed.iter().filter(|g| g.task_id != "cli-codex") {
            assert!(
                !egress::host_allowed(host, &other.domains),
                "{} reaches {host}",
                other.task_id
            );
        }
    }
    for host in [
        "api.openai.com",
        "evilchatgpt.com",
        "chatgpt.com.evil.example",
        "github.com",
        "openai.com",
        "auth.openai.com.evil.example",
        "evil-auth.openai.com.example",
        "api.anthropic.com",
        "accounts.google.com",
    ] {
        assert!(
            !egress::host_allowed(host, &codex.domains),
            "codex reaches {host}"
        );
    }
    let grant = |task: &str| parsed.iter().find(|x| x.task_id == task).unwrap().clone();
    let (claude, agy) = (grant("cli-claude"), grant("cli-agy"));
    assert_ne!(claude.token, agy.token);
    assert!(codex.token != claude.token && codex.token != agy.token);
    assert!(
        !egress::host_allowed("auth.openai.com", &claude.domains)
            && !egress::host_allowed("auth.openai.com", &agy.domains),
        "auth.openai.com is codex's only"
    );
    for host in [
        "api.anthropic.com",
        "claude.ai",
        "platform.claude.com",
        "console.anthropic.com",
    ] {
        assert!(egress::host_allowed(host, &claude.domains), "{host}");
        assert!(
            !egress::host_allowed(host, &agy.domains),
            "agy reaches {host}"
        );
    }
    for host in [
        "accounts.google.com",
        "oauth2.googleapis.com",
        "daily-cloudcode-pa.googleapis.com",
        "antigravity.google",
    ] {
        assert!(egress::host_allowed(host, &agy.domains), "{host}");
        assert!(
            !egress::host_allowed(host, &claude.domains),
            "claude reaches {host}"
        );
    }
    for host in [
        "example.com",
        "storage.googleapis.com",
        // Not needed to sign agy in (release-gate row R-AGY-HOSTS): a change must be deliberate.
        "www.googleapis.com",
        // agy asks for it when Google's switches say so, and does without it.
        "aicode.googleapis.com",
        "cloudcode-pa.googleapis.com",
        "x.daily-cloudcode-pa.googleapis.com",
        "evil-anthropic.com",
        "anthropic.com.evil.example",
        "localhost",
    ] {
        assert!(
            !egress::host_allowed(host, &claude.domains)
                && !egress::host_allowed(host, &agy.domains),
            "{host}"
        );
    }
    assert!(
        claude.idle_ttl_ms >= 365 * 24 * 60 * 60 * 1000,
        "a static grant must not expire while idle"
    );
    let mode =
        std::os::unix::fs::PermissionsExt::mode(&std::fs::metadata(&grants).unwrap().permissions())
            & 0o777;
    assert_eq!(mode, 0o640);

    // claude starts with its own grant; the terminal never shows the token.
    let (_, events, transcript) = sign_in(&r, A, Cli::Claude);
    let seen = std::fs::read_to_string(t.path().join("homes/20001/claude/proxy.seen")).unwrap();
    assert_eq!(seen, format!("http://cli:{}@cli-egress:8041", claude.token));
    let out: String = events
        .iter()
        .filter_map(|e| match e {
            Event::Out { d, .. } => Some(d.clone()),
            _ => None,
        })
        .collect();
    assert!(
        out.contains("PROXYCHECK https=[http:[redacted]cli-egress:8041]"),
        "{out}"
    );
    assert!(!transcript.contains(&claude.token) && !transcript.contains(&agy.token));
    // codex goes out under its own grant (the fake records the proxy it was given), never another CLI's.
    let (a, _, raw) = r.call(&r.req(A, Op::Login, Some(Cli::Codex)));
    assert!(a.ok, "{raw}");
    let seen = t.path().join("homes/20001/codex/proxy.seen");
    let deadline = Instant::now() + Duration::from_secs(10);
    while !seen.exists() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(50));
    }
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(
        std::fs::read_to_string(&seen).unwrap(),
        format!("http://cli:{}@cli-egress:8041", codex.token)
    );
    let mut c = r.req(A, Op::Cancel, Some(Cli::Codex));
    c.login_id = a.login_id;
    let _ = r.call(&c);
    let log = r.stop();
    assert!(
        !log.contains(&claude.token) && !log.contains(&codex.token),
        "a token is in the runner log"
    );

    // A restart keeps the grants the running proxy has.
    let r2 = Runner::start_with(t.path(), &env);
    assert_eq!(std::fs::read_to_string(&grants).unwrap(), text);
    drop(r2);
}

/// Without a grant a CLI gets no proxy at all (no egress), never an unauthenticated one: a grants file the runner
/// cannot use is replaced at start, and a broken setting refuses to start.
#[test]
fn a_broken_egress_setting_stops_the_runner() {
    let t = tempfile::tempdir().unwrap();
    let log = t.path().join("bad.log");
    let status = Runner::command(
        t.path(),
        &log,
        &[("CLI_RUNNER_EGRESS_PROXY", "http://cli-egress:8041")],
    )
    .status()
    .unwrap();
    assert!(!status.success());
    assert!(std::fs::read_to_string(&log)
        .unwrap()
        .contains("go together"));
}

// ---------------- slice 3a: owner-started turns through the account's sidecar ----------------

fn python3() -> Option<String> {
    let out = Command::new("sh")
        .args(["-c", "command -v python3"])
        .output()
        .ok()?;
    let p = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    (!p.is_empty()).then_some(p)
}

fn fake_sidecar() -> String {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/sidecar/fake-sidecar.py")
        .display()
        .to_string()
}

/// One `turn` request: the answer and every relayed event until `End`.
fn turn(
    r: &Runner,
    user: &str,
    cli: Cli,
    t: TurnRequest,
) -> (Answer, Vec<serde_json::Value>, bool) {
    let mut q = r.req(user, Op::Turn, Some(cli));
    q.turn = Some(t);
    let mut s = UnixStream::connect(r.sock()).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
    let mut line = serde_json::to_vec(&r.ready(&q)).unwrap();
    line.push(b'\n');
    s.write_all(&line).unwrap();
    let mut rd = BufReader::new(s);
    let mut raw = String::new();
    rd.read_line(&mut raw).unwrap();
    let answer: Answer = serde_json::from_str(raw.trim_end()).unwrap();
    let (mut evs, mut ended) = (Vec::new(), false);
    if answer.ok {
        loop {
            let mut l = String::new();
            if rd.read_line(&mut l).unwrap_or(0) == 0 {
                break;
            }
            match serde_json::from_str::<TurnLine>(l.trim_end()).unwrap() {
                TurnLine::Turn { ev } => evs.push(ev),
                TurnLine::End => {
                    ended = true;
                    break;
                }
            }
        }
    }
    (answer, evs, ended)
}

fn prompt(p: &str) -> TurnRequest {
    TurnRequest {
        prompt: p.into(),
        ..TurnRequest::default()
    }
}

fn sidecar_facts(root: &Path, uid: u32) -> serde_json::Value {
    let p = root.join(format!("homes/{uid}/claude/sidecar-env.json"));
    serde_json::from_str(&std::fs::read_to_string(p).unwrap()).unwrap()
}

fn sidecar_pid(root: &Path, uid: u32) -> u32 {
    u32::try_from(sidecar_facts(root, uid)["pid"].as_u64().unwrap()).unwrap()
}

/// A turn runs in the account's own sidecar (its claude home, the pinned binary, claude's own egress grant, nothing
/// inherited), relays only the glue's event kinds, ends with `End`, and the next turn reuses the same sidecar. Another
/// account gets its own.
#[test]
fn an_owner_started_turn_runs_in_the_account_s_sidecar() {
    let Some(py) = python3() else {
        panic!("python3 is needed for the sidecar tests");
    };
    let t = tempfile::tempdir().unwrap();
    let grants = t.path().join("egress/grants.json").display().to_string();
    let side = fake_sidecar();
    let env = [
        ("CLI_RUNNER_NODE", py.as_str()),
        ("CLI_RUNNER_SIDECAR", side.as_str()),
        ("CLI_RUNNER_EGRESS_PROXY", "http://cli-egress:8041"),
        ("CLI_RUNNER_EGRESS_GRANTS", grants.as_str()),
    ];
    let r = Runner::start_with(t.path(), &env);
    let (a, evs, ended) = turn(
        &r,
        A,
        Cli::Claude,
        TurnRequest {
            prompt: "hello".into(),
            model: Some("sonnet".into()),
            effort: Some("low".into()),
        },
    );
    assert!(a.ok, "{a:?} {}", r.log_text());
    assert!(ended, "the stream ends with End");
    let kinds: Vec<&str> = evs.iter().map(|e| e["type"].as_str().unwrap()).collect();
    assert_eq!(
        kinds,
        ["init", "text", "result"],
        "the unknown kind is dropped"
    );
    assert_eq!(evs[1]["text"], "echo:hello");
    assert_eq!(evs[0]["model"], "sonnet", "model reaches the sidecar");
    let f = sidecar_facts(t.path(), 20001);
    let sc = &f["sidecar"];
    let home = t.path().join("homes/20001/claude").display().to_string();
    assert_eq!(sc["SIDECAR_HOME"], home.as_str());
    assert_eq!(
        sc["SIDECAR_SOCKET"],
        format!("{home}/.sidecar.sock").as_str()
    );
    assert_eq!(
        sc["SIDECAR_CLAUDE_BIN"],
        fixtures().join("claude").display().to_string().as_str()
    );
    let text = std::fs::read_to_string(&grants).unwrap();
    let parsed = egress_proxy::parse_grants(&text).unwrap();
    let claude = parsed.iter().find(|g| g.task_id == "cli-claude").unwrap();
    let agy = parsed.iter().find(|g| g.task_id == "cli-agy").unwrap();
    assert_eq!(
        sc["SIDECAR_PROXY"],
        format!("http://cli:{}@cli-egress:8041", claude.token).as_str()
    );
    let names: Vec<&str> = f["names"]
        .as_array()
        .unwrap()
        .iter()
        .map(|n| n.as_str().unwrap())
        .collect();
    assert!(
        !names
            .iter()
            .any(|n| n.starts_with("ANTHROPIC") || n.starts_with("GOOGLE")),
        "{names:?}"
    );
    assert!(!f.to_string().contains(&agy.token), "never agy's grant");
    let pid = sidecar_pid(t.path(), 20001);
    let mut cleanup = KillOnDrop(vec![pid]);

    // The next turn reuses the sidecar.
    let (a, evs, _) = turn(&r, A, Cli::Claude, prompt("again"));
    assert!(a.ok);
    assert_eq!(evs[1]["text"], "echo:again");
    assert_eq!(sidecar_pid(t.path(), 20001), pid);
    // Another account: its own sidecar, its own home.
    let (a, _, _) = turn(&r, B, Cli::Claude, prompt("b"));
    assert!(a.ok);
    let fb = sidecar_facts(t.path(), 20002);
    let pid_b = sidecar_pid(t.path(), 20002);
    cleanup.0.push(pid_b);
    assert_ne!(pid_b, pid);
    assert_eq!(
        fb["sidecar"]["SIDECAR_HOME"],
        t.path()
            .join("homes/20002/claude")
            .display()
            .to_string()
            .as_str()
    );
    // The prompt is not in the runner's log.
    let log = r.stop();
    assert!(!log.contains("hello") && !log.contains("again"), "{log}");
    assert!(log.contains("\"op\":\"turn\""));
    // The runner stops and reaps them before it exits: no grace here (the fixture's own watchdog would take 200 ms).
    assert!(
        !alive(pid) && !alive(pid_b),
        "the sidecars stop with the runner"
    );
}

/// Refusals: a turn already running (409 from the sidecar) is Busy; a bad or empty prompt, a bad effort and any CLI
/// but claude are BadRequest; without the sidecar in the image a turn is NotInstalled.
#[test]
fn bad_busy_and_uninstalled_turns_are_refused() {
    let py = python3().expect("python3 is needed for the sidecar tests");
    let t = tempfile::tempdir().unwrap();
    let side = fake_sidecar();
    let r = Runner::start_with(
        t.path(),
        &[
            ("CLI_RUNNER_NODE", py.as_str()),
            ("CLI_RUNNER_SIDECAR", side.as_str()),
            ("CLI_RUNNER_SIDECAR_ALLOW_NO_PROXY", "1"),
        ],
    );
    assert_eq!(
        turn(&r, A, Cli::Claude, prompt("busy")).0.refusal,
        Some(Refusal::Busy)
    );
    assert_eq!(
        turn(&r, A, Cli::Claude, prompt("")).0.refusal,
        Some(Refusal::BadRequest)
    );
    let mut bad = prompt("x");
    bad.effort = Some("ultra".into());
    assert_eq!(
        turn(&r, A, Cli::Claude, bad).0.refusal,
        Some(Refusal::BadRequest)
    );
    let mut bad = prompt("x");
    bad.model = Some("a b".into());
    assert_eq!(
        turn(&r, A, Cli::Claude, bad).0.refusal,
        Some(Refusal::BadRequest)
    );
    assert_eq!(
        turn(&r, A, Cli::Freebuff, prompt("x")).0.refusal,
        Some(Refusal::BadRequest)
    );
    let big = "x".repeat(cli_runner_proto::MAX_TURN_PROMPT + 1);
    assert_eq!(
        turn(&r, A, Cli::Claude, prompt(&big)).0.refusal,
        Some(Refusal::BadRequest)
    );
    drop(r);

    let t2 = tempfile::tempdir().unwrap();
    let r2 = Runner::start_with(
        t2.path(),
        &[
            ("CLI_RUNNER_NODE", py.as_str()),
            ("CLI_RUNNER_SIDECAR", "/nonexistent/server.mjs"),
        ],
    );
    assert_eq!(
        turn(&r2, A, Cli::Claude, prompt("x")).0.refusal,
        Some(Refusal::NotInstalled)
    );
}

/// A runner killed outright (SIGKILL, so it cannot stop anything) leaves no sidecar fixture behind: the fake exits by
/// itself once its runner is gone.
#[test]
fn a_killed_runner_leaves_no_sidecar_fixture_behind() {
    let py = python3().expect("python3 is needed for the sidecar tests");
    let t = tempfile::tempdir().unwrap();
    let side = fake_sidecar();
    let env = [
        ("CLI_RUNNER_NODE", py.as_str()),
        ("CLI_RUNNER_SIDECAR", side.as_str()),
        ("CLI_RUNNER_SIDECAR_ALLOW_NO_PROXY", "1"),
    ];
    let mut r = Runner::start_with(t.path(), &env);
    let (a, _, ended) = turn(&r, A, Cli::Claude, prompt("hello"));
    assert!(a.ok && ended, "{a:?}");
    let pid = sidecar_pid(t.path(), 20001);
    let _cleanup = KillOnDrop(vec![pid]);
    assert!(alive(pid));
    r.child.kill().unwrap();
    r.child.wait().unwrap();
    assert!(
        gone_within(pid, Duration::from_secs(5)),
        "the sidecar fixture outlived its runner"
    );
}

fn sidecar_env_for_tests(py: &str, side: &str) -> [(&'static str, String); 3] {
    [
        ("CLI_RUNNER_NODE", py.to_owned()),
        ("CLI_RUNNER_SIDECAR", side.to_owned()),
        ("CLI_RUNNER_SIDECAR_ALLOW_NO_PROXY", "1".to_owned()),
    ]
}

fn start_with_sidecar(root: &Path) -> Runner {
    let py = python3().expect("python3 is needed for the sidecar tests");
    let env = sidecar_env_for_tests(&py, &fake_sidecar());
    let env: Vec<(&str, &str)> = env.iter().map(|(k, v)| (*k, v.as_str())).collect();
    Runner::start_with(root, &env)
}

/// T2 #3966 H1 (regression): account A replaces its sidecar socket with a symlink to account B's. The runner never
/// follows it: A's turn runs in a fresh sidecar of A's own, and B's sidecar never sees A's prompt.
#[test]
fn a_symlinked_sidecar_socket_never_reaches_another_account() {
    let t = tempfile::tempdir().unwrap();
    let r = start_with_sidecar(t.path());
    assert!(turn(&r, A, Cli::Claude, prompt("a-first")).0.ok);
    assert!(turn(&r, B, Cli::Claude, prompt("b-first")).0.ok);
    let (pid_a, pid_b) = (sidecar_pid(t.path(), 20001), sidecar_pid(t.path(), 20002));
    let mut cleanup = KillOnDrop(vec![pid_a, pid_b]);
    let a_sock = t.path().join("homes/20001/claude/.sidecar.sock");
    let b_sock = t.path().join("homes/20002/claude/.sidecar.sock");
    std::fs::remove_file(&a_sock).unwrap();
    std::os::unix::fs::symlink(&b_sock, &a_sock).unwrap();
    let (a, evs, _) = turn(&r, A, Cli::Claude, prompt("a-steals"));
    let new_a = sidecar_pid(t.path(), 20001);
    cleanup.0.push(new_a);
    let b_log = std::fs::read_to_string(t.path().join("homes/20002/claude/turns.jsonl")).unwrap();
    assert!(
        !b_log.contains("a-steals"),
        "A's prompt reached B's sidecar"
    );
    assert!(a.ok, "{a:?}");
    assert_eq!(evs[1]["text"], "echo:a-steals", "A's own sidecar answered");
    assert_ne!(new_a, pid_a, "a fresh sidecar of A's own");
    assert!(
        gone_within(pid_a, Duration::from_secs(5)),
        "the old one is stopped"
    );
    assert!(alive(pid_b), "B's sidecar is untouched");
    assert!(!std::fs::symlink_metadata(&a_sock)
        .unwrap()
        .file_type()
        .is_symlink());
}

/// T2 #3966 H1: a socket on the account's path that is not its sidecar (another process listening there, as after a
/// swap between the runner's check and its connect) is refused before a byte is sent, logged, and the account's
/// sidecar is stopped; the next turn starts a fresh one.
#[test]
fn a_socket_whose_peer_is_not_the_sidecar_gets_nothing() {
    use std::os::unix::net::UnixListener;
    let t = tempfile::tempdir().unwrap();
    let r = start_with_sidecar(t.path());
    assert!(turn(&r, A, Cli::Claude, prompt("a-first")).0.ok);
    let pid_a = sidecar_pid(t.path(), 20001);
    let mut cleanup = KillOnDrop(vec![pid_a]);
    let a_sock = t.path().join("homes/20001/claude/.sidecar.sock");
    std::fs::remove_file(&a_sock).unwrap();
    let impostor = UnixListener::bind(&a_sock).unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        if let Ok((mut s, _)) = impostor.accept() {
            s.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
            let mut buf = [0u8; 256];
            let _ = tx.send(s.read(&mut buf).unwrap_or(0));
        }
    });
    let (a, _, _) = turn(&r, A, Cli::Claude, prompt("a-secret"));
    assert!(!a.ok, "{a:?}");
    let got = rx
        .recv_timeout(Duration::from_secs(5))
        .expect("the runner connected");
    assert_eq!(got, 0, "the impostor received part of the request");
    assert!(
        gone_within(pid_a, Duration::from_secs(5)),
        "the account's sidecar is stopped"
    );
    let (a, evs, _) = turn(&r, A, Cli::Claude, prompt("a-again"));
    cleanup.0.push(sidecar_pid(t.path(), 20001));
    assert!(a.ok && evs[1]["text"] == "echo:a-again", "{a:?}");
    let log = r.stop();
    assert!(log.contains("is not that account's sidecar"), "{log}");
    assert!(!log.contains("a-secret"), "the prompt is never logged");
}

/// T2 #3966 X1: deleting an account stops its sidecar before the home goes.
#[test]
fn a_wipe_stops_the_account_s_sidecar() {
    let t = tempfile::tempdir().unwrap();
    let r = start_with_sidecar(t.path());
    assert!(turn(&r, A, Cli::Claude, prompt("hello")).0.ok);
    let pid = sidecar_pid(t.path(), 20001);
    let _cleanup = KillOnDrop(vec![pid]);
    assert!(alive(pid));
    let (a, _, raw) = r.call(&r.req(A, Op::Wipe, None));
    assert!(a.ok, "{raw}");
    assert!(
        gone_within(pid, Duration::from_secs(2)),
        "the wipe left the sidecar running"
    );
    assert!(
        !t.path().join("homes/20001").exists(),
        "the home is deleted"
    );
}

/// Cancel reaches the running turn's sidecar; logout stops the account's sidecar before its home is deleted.
#[test]
fn cancel_reaches_the_sidecar_and_logout_stops_it() {
    let py = python3().expect("python3 is needed for the sidecar tests");
    let t = tempfile::tempdir().unwrap();
    let side = fake_sidecar();
    let env = [
        ("CLI_RUNNER_NODE", py.as_str()),
        ("CLI_RUNNER_SIDECAR", side.as_str()),
        ("CLI_RUNNER_SIDECAR_ALLOW_NO_PROXY", "1"),
    ];
    let r = std::sync::Arc::new(Runner::start_with(t.path(), &env));
    let r2 = std::sync::Arc::clone(&r);
    let slow = std::thread::spawn(move || turn(&r2, A, Cli::Claude, prompt("slow")));
    let cancelled = t.path().join("homes/20001/claude/cancelled");
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut sent = false;
    while !cancelled.exists() {
        assert!(
            Instant::now() < deadline,
            "the cancel never reached the sidecar"
        );
        if t.path().join("homes/20001/claude/turns.jsonl").exists() && !sent {
            let (a, _, raw) = r.call(&r.req(A, Op::TurnCancel, Some(Cli::Claude)));
            assert!(a.ok, "{raw}");
            sent = true;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let (a, evs, ended) = slow.join().unwrap();
    assert!(a.ok && ended);
    assert_eq!(evs.last().unwrap()["type"], "error");
    let pid = sidecar_pid(t.path(), 20001);
    let _cleanup = KillOnDrop(vec![pid]);
    assert!(alive(pid));
    let (a, _, raw) = r.call(&r.req(A, Op::Logout, Some(Cli::Claude)));
    assert!(a.ok, "{raw}");
    let deadline = Instant::now() + Duration::from_secs(5);
    while alive(pid) {
        assert!(Instant::now() < deadline, "logout left the sidecar running");
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(
        !t.path().join("homes/20001/claude").exists(),
        "the home is deleted"
    );
}

#[test]
fn sign_out_during_a_running_claude_turn_ends_it_and_then_removes_the_home() {
    let py = python3().expect("python3 is needed for the sidecar tests");
    let t = tempfile::tempdir().unwrap();
    let side = fake_sidecar();
    let env = [
        ("CLI_RUNNER_NODE", py.as_str()),
        ("CLI_RUNNER_SIDECAR", side.as_str()),
        ("CLI_RUNNER_SIDECAR_ALLOW_NO_PROXY", "1"),
    ];
    let r = std::sync::Arc::new(Runner::start_with(t.path(), &env));
    let r2 = std::sync::Arc::clone(&r);
    let slow = std::thread::spawn(move || turn(&r2, A, Cli::Claude, prompt("slow")));
    let started = t.path().join("homes/20001/claude/turns.jsonl");
    let deadline = Instant::now() + Duration::from_secs(10);
    while !started.exists() {
        assert!(Instant::now() < deadline, "the turn never started");
        std::thread::sleep(Duration::from_millis(50));
    }
    let pid = sidecar_pid(t.path(), 20001);
    let _cleanup = KillOnDrop(vec![pid]);
    let asked = Instant::now();
    let (a, _, raw) = r.call(&r.req(A, Op::Logout, Some(Cli::Claude)));
    assert!(a.ok, "{raw}");
    // The turn is stopped, not waited out: left alone, the fake's slow turn lasts 10 s.
    assert!(
        asked.elapsed() < Duration::from_secs(4),
        "sign-out took {:?}",
        asked.elapsed()
    );
    let (_, evs, ended) = slow.join().unwrap();
    // The sidecar is stopped under it: the stream ends with no `done` (the front reports that as interrupted).
    assert!(ended, "the turn's stream ends");
    assert!(evs.iter().all(|e| e["type"] != "done"), "{evs:?}");
    let deadline = Instant::now() + Duration::from_secs(5);
    while alive(pid) {
        assert!(Instant::now() < deadline, "logout left the sidecar running");
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(
        !t.path().join("homes/20001/claude").exists(),
        "the home is deleted and stays deleted"
    );
}

/// The socket's file is there before the sidecar listens on it: a turn that comes in between waits for it.
#[test]
fn a_turn_waits_until_its_new_sidecar_listens() {
    let t = tempfile::tempdir().unwrap();
    let account = t.path().join("homes/20001");
    std::fs::create_dir_all(&account).unwrap();
    std::fs::set_permissions(
        &account,
        std::os::unix::fs::PermissionsExt::from_mode(0o700),
    )
    .unwrap();
    std::fs::write(account.join("slow-listen"), b"").unwrap();
    let r = start_with_sidecar(t.path());
    let (a, evs, ended) = turn(&r, A, Cli::Claude, prompt("hello"));
    assert!(a.ok, "{a:?} {}", r.log_text());
    assert!(ended, "the stream ends with End");
    assert_eq!(evs[1]["text"], "echo:hello");
}

/// Sign-out while the account's sidecar is still starting: the turn gives up on it at once, and sign-out is not "busy".
#[test]
fn sign_out_while_the_sidecar_is_still_starting_does_not_wait_for_it() {
    remove_while_the_sidecar_is_starting(Op::Logout, Some(Cli::Claude), "homes/20001/claude");
}

/// The same for deleting the account.
#[test]
fn a_wipe_while_the_sidecar_is_still_starting_does_not_wait_for_it() {
    remove_while_the_sidecar_is_starting(Op::Wipe, None, "homes/20001");
}

/// Sends `op` while a turn waits for its sidecar to come up: it answers at once, the sidecar dies, and `removed` is
/// gone and stays gone.
fn remove_while_the_sidecar_is_starting(op: Op, cli: Option<Cli>, removed: &str) {
    let py = python3().expect("python3 is needed for the sidecar tests");
    let t = tempfile::tempdir().unwrap();
    let account = t.path().join("homes/20001");
    std::fs::create_dir_all(&account).unwrap();
    std::fs::set_permissions(
        &account,
        std::os::unix::fs::PermissionsExt::from_mode(0o700),
    )
    .unwrap();
    std::fs::write(account.join("slow-start"), b"").unwrap();
    let side = fake_sidecar();
    let env = [
        ("CLI_RUNNER_NODE", py.as_str()),
        ("CLI_RUNNER_SIDECAR", side.as_str()),
        ("CLI_RUNNER_SIDECAR_ALLOW_NO_PROXY", "1"),
    ];
    let r = std::sync::Arc::new(Runner::start_with(t.path(), &env));
    let r2 = std::sync::Arc::clone(&r);
    let slow = std::thread::spawn(move || turn(&r2, A, Cli::Claude, prompt("hello")));
    assert!(appears_within(
        &account.join("starting"),
        Duration::from_secs(10)
    ));
    let pid: u32 = read(account.join("starting")).trim().parse().unwrap();
    let _cleanup = KillOnDrop(vec![pid]);
    assert!(alive(pid));
    let asked = Instant::now();
    let (a, _, raw) = r.call(&r.req(A, op, cli));
    assert!(a.ok, "{raw}");
    assert!(
        asked.elapsed() < Duration::from_secs(4),
        "it took {:?}",
        asked.elapsed()
    );
    let (turned, _, _) = slow.join().unwrap();
    assert!(!turned.ok, "no turn runs on a removed home");
    assert!(
        gone_within(pid, Duration::from_secs(2)),
        "the starting sidecar was left running"
    );
    // Nothing comes back and makes the home again.
    std::thread::sleep(Duration::from_secs(1));
    assert!(!t.path().join(removed).exists(), "the home stays deleted");
}

/// Starts a turn and returns its answer and the open stream (for a turn the test ends itself).
fn start_turn(r: &Runner, user: &str, t: TurnRequest) -> (Answer, BufReader<UnixStream>) {
    let mut q = r.req(user, Op::Turn, Some(Cli::Claude));
    q.turn = Some(t);
    let mut s = UnixStream::connect(r.sock()).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
    let mut line = serde_json::to_vec(&r.ready(&q)).unwrap();
    line.push(b'\n');
    s.write_all(&line).unwrap();
    let mut rd = BufReader::new(s);
    let mut raw = String::new();
    rd.read_line(&mut raw).unwrap();
    (serde_json::from_str(raw.trim_end()).unwrap(), rd)
}

/// The rest of a started turn: its events until `End`.
fn finish_turn(mut rd: BufReader<UnixStream>) -> (Vec<serde_json::Value>, bool) {
    let mut evs = Vec::new();
    loop {
        let mut l = String::new();
        if rd.read_line(&mut l).unwrap_or(0) == 0 {
            return (evs, false);
        }
        match serde_json::from_str::<TurnLine>(l.trim_end()).unwrap() {
            TurnLine::Turn { ev } => evs.push(ev),
            TurnLine::End => return (evs, true),
        }
    }
}

fn cancel_turn(r: &Runner, user: &str, id: Option<u64>) {
    let mut q = r.req(user, Op::TurnCancel, Some(Cli::Claude));
    q.turn_id = id;
    let (a, _, raw) = r.call(&q);
    assert!(a.ok, "{raw}");
}

fn appears_within(p: &Path, d: Duration) -> bool {
    let end = Instant::now() + d;
    while Instant::now() < end {
        if p.exists() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    p.exists()
}

/// T2 #3975 L4 and L2: the runner itself runs one turn per account (a second is Busy and never reaches the sidecar;
/// another account is not held up), each turn has an id, and a cancel naming a turn stops that turn only: one for a
/// turn that already ended never reaches the account's next turn.
#[test]
fn one_turn_per_account_and_a_cancel_stops_only_the_turn_it_names() {
    let py = python3().expect("python3 is needed for the sidecar tests");
    let t = tempfile::tempdir().unwrap();
    let side = fake_sidecar();
    let env = [
        ("CLI_RUNNER_NODE", py.as_str()),
        ("CLI_RUNNER_SIDECAR", side.as_str()),
        ("CLI_RUNNER_SIDECAR_ALLOW_NO_PROXY", "1"),
    ];
    let r = Runner::start_with(t.path(), &env);
    let home = t.path().join("homes/20001/claude");
    let cancelled = home.join("cancelled");
    let (a, first) = start_turn(&r, A, prompt("slow"));
    assert!(a.ok, "{a:?}");
    let first_id = a.turn_id.expect("a turn has an id");
    let mut cleanup = KillOnDrop(vec![sidecar_pid(t.path(), 20001)]);
    // L4: the account's second turn is Busy in the runner; the sidecar only ever saw the first.
    assert_eq!(
        turn(&r, A, Cli::Claude, prompt("hello")).0.refusal,
        Some(Refusal::Busy)
    );
    let seen = || {
        std::fs::read_to_string(home.join("turns.jsonl"))
            .unwrap()
            .lines()
            .count()
    };
    assert_eq!(seen(), 1);
    // Another account is not held up.
    let (b, evs, ended) = turn(&r, B, Cli::Claude, prompt("b"));
    assert!(b.ok && ended && evs[1]["text"] == "echo:b", "{b:?} {evs:?}");
    cleanup.0.push(sidecar_pid(t.path(), 20002));
    // L2: a cancel naming another turn does nothing; the one naming this turn stops it.
    cancel_turn(&r, A, Some(first_id + 1000));
    assert!(
        !appears_within(&cancelled, Duration::from_millis(400)),
        "a cancel for another turn reached the sidecar"
    );
    cancel_turn(&r, A, Some(first_id));
    assert!(appears_within(&cancelled, Duration::from_secs(5)));
    let (evs, ended) = finish_turn(first);
    assert!(ended);
    assert_eq!(evs.last().unwrap()["type"], "error");
    // The account is free again; a late cancel for the ended turn never reaches its next one.
    std::fs::remove_file(&cancelled).unwrap();
    let (a, second) = start_turn(&r, A, prompt("slow"));
    assert!(a.ok, "{a:?}");
    let second_id = a.turn_id.unwrap();
    assert_ne!(second_id, first_id);
    cancel_turn(&r, A, Some(first_id));
    assert!(
        !appears_within(&cancelled, Duration::from_millis(400)),
        "the ended turn's cancel stopped the next turn"
    );
    // Without an id (the owner's own stop), whatever turn the account runs now.
    cancel_turn(&r, A, None);
    assert!(appears_within(&cancelled, Duration::from_secs(5)));
    assert!(finish_turn(second).1);
}

/// The runner works without CAP_DAC_OVERRIDE, which it gives up at start: it signs in, runs turns, signs out and deletes
/// an account whose files it has no right to itself, one that took its own rights away included. Needs root.
#[test]
fn a_privileged_runner_needs_no_right_over_other_users_files() {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    if !is_root() {
        eprintln!(
            "SKIPPED (needs root): a_privileged_runner_needs_no_right_over_other_users_files"
        );
        return;
    }
    let t = tempfile::tempdir().unwrap();
    let open = |p: &Path, mode| {
        std::fs::set_permissions(p, std::fs::Permissions::from_mode(mode)).unwrap();
    };
    open(t.path(), 0o755);
    let py = python3().expect("python3 is needed for the sidecar test");
    let r = Runner::start_with(
        t.path(),
        &[
            ("CLI_RUNNER_NODE", py.as_str()),
            ("CLI_RUNNER_SIDECAR", fake_sidecar().as_str()),
            ("CLI_RUNNER_HTTPS_PROXY", "http://127.0.0.1:9"),
        ],
    );
    // Not one of its threads has it (CAP_DAC_OVERRIDE is bit 1, CAP_DAC_READ_SEARCH bit 2).
    let mut threads = 0;
    for task in std::fs::read_dir(format!("/proc/{}/task", r.child.id())).unwrap() {
        let status = std::fs::read_to_string(task.unwrap().path().join("status")).unwrap();
        for set in ["CapEff:", "CapPrm:"] {
            let caps = status.lines().find_map(|l| l.strip_prefix(set)).unwrap();
            assert_eq!(u64::from_str_radix(caps.trim(), 16).unwrap() & 0b110, 0);
        }
        threads += 1;
    }
    assert!(threads > 1);
    sign_in(&r, A, Cli::Claude);
    sign_in(&r, A, Cli::Agy);
    let account = t.path().join("homes/20001");
    for dir in [
        account.clone(),
        account.join("claude"),
        account.join("agy/.tmp"),
    ] {
        let meta = std::fs::metadata(&dir).unwrap();
        assert_eq!((meta.uid(), meta.gid()), (20001, 20001), "{dir:?}");
        assert_eq!(meta.mode() & 0o7777, 0o700, "{dir:?}");
    }
    // A turn through the account's own sidecar, and one the runner drives.
    let (a, evs, _) = turn(&r, A, Cli::Claude, prompt("hello"));
    assert!(a.ok && evs[1]["text"] == "echo:hello", "{a:?} {evs:?}");
    let (a, evs, _) = turn(&r, A, Cli::Agy, prompt("hello"));
    assert!(a.ok, "{a:?}");
    assert!(evs.iter().any(|e| e["text"] == "from agy"), "{evs:?}");
    // Read-only and closed directories of the account's own, and a link to somebody else's.
    let other = t.path().join("other");
    std::fs::create_dir(&other).unwrap();
    std::fs::write(other.join("keep"), b"x").unwrap();
    for cli in ["claude", "agy"] {
        let shut = account.join(cli).join("shut");
        std::fs::create_dir_all(shut.join("in")).unwrap();
        std::fs::write(shut.join("in/file"), b"x").unwrap();
        std::os::unix::fs::symlink(&other, account.join(cli).join("link")).unwrap();
        for p in [shut.join("in/file"), shut.join("in"), shut.clone()] {
            std::os::unix::fs::chown(&p, Some(20001), Some(20001)).unwrap();
        }
        open(&shut.join("in"), 0o000);
        open(&shut, 0o500);
    }
    let (a, _, raw) = r.call(&r.req(A, Op::Logout, Some(Cli::Claude)));
    assert!(a.ok && a.revoke_confirmed == Some(true), "{raw}");
    assert!(!account.join("claude").exists());
    // Its CLI cannot start in a home closed like this, so the sign-out at the provider is not confirmed; the home goes.
    open(&account.join("agy"), 0o000);
    let (a, _, raw) = r.call(&r.req(A, Op::Wipe, None));
    assert!(a.ok, "{raw}");
    assert_eq!(a.unconfirmed_revokes, Some(vec![Cli::Agy]), "{raw}");
    assert!(!account.exists());
    assert!(other.join("keep").exists());
}

/// A directory the runner made and did not get to give away is given to the account when it is met, so the account signs
/// in and is deleted as usual. One that is another account's is left alone. Needs root.
#[test]
fn a_directory_left_with_the_runner_is_given_to_its_account() {
    use std::os::unix::fs::{chown, MetadataExt, PermissionsExt};
    if !is_root() {
        eprintln!("SKIPPED (needs root): a_directory_left_with_the_runner_is_given_to_its_account");
        return;
    }
    let t = tempfile::tempdir().unwrap();
    std::fs::set_permissions(t.path(), PermissionsExt::from_mode(0o755)).unwrap();
    let r = Runner::start(t.path());
    sign_in(&r, A, Cli::Claude);
    let account = t.path().join("homes/20001");
    let owner = |p: &Path| std::fs::metadata(p).unwrap().uid();
    // `mode`: closed to the account, or open to look at.
    let leave = |p: &Path, mode| {
        std::fs::create_dir_all(p).unwrap();
        std::fs::set_permissions(p, PermissionsExt::from_mode(mode)).unwrap();
        chown(p, Some(0), Some(0)).unwrap();
    };
    leave(&account.join("agy"), 0o700);
    leave(&account.join("agy/.tmp"), 0o755);
    sign_in(&r, A, Cli::Agy);
    for dir in ["agy", "agy/.tmp"] {
        assert_eq!(owner(&account.join(dir)), 20001, "{dir}");
    }
    // The whole home of a CLI that is signed in: the sign-in in it is still ended at the provider.
    leave(&account.join("claude"), 0o700);
    let (a, _, raw) = r.call(&r.req(A, Op::Refresh, Some(Cli::Claude)));
    assert!(a.ok && raw.contains("signed_in"), "{raw}");
    assert_eq!(owner(&account.join("claude")), 20001);
    // Another account's directory is not given away, and nothing starts in it.
    let theirs = account.join("codex");
    std::fs::create_dir(&theirs).unwrap();
    chown(&theirs, Some(20002), Some(20002)).unwrap();
    let (a, _, raw) = r.call(&r.req(A, Op::Login, Some(Cli::Codex)));
    assert_eq!(a.refusal, Some(Refusal::Internal), "{raw}");
    assert_eq!(owner(&theirs), 20002);
    std::fs::remove_dir(&theirs).unwrap();
    // Deletion meets one inside a home.
    leave(&account.join("claude/x"), 0o700);
    leave(&account.join("claude/x/y"), 0o700);
    std::fs::write(account.join("claude/x/y/file"), b"x").unwrap();
    let (a, _, raw) = r.call(&r.req(A, Op::Wipe, None));
    assert!(a.ok && a.revoke_confirmed == Some(true), "{raw}");
    assert!(!account.exists());
}

/// Kernel isolation (plan §E4): account B's process cannot read account A's home. Needs root (the
/// runner must setuid); without it this test does not run and says so.
#[test]
fn another_accounts_process_gets_eacces_on_a_home() {
    if !is_root() {
        eprintln!("SKIPPED (needs root): another_accounts_process_gets_eacces_on_a_home");
        return;
    }
    let t = tempfile::tempdir().unwrap();
    // Only the homes may stop B, not the test's own directory.
    std::fs::set_permissions(
        t.path(),
        std::os::unix::fs::PermissionsExt::from_mode(0o755),
    )
    .unwrap();
    let r = Runner::start(t.path());
    sign_in(&r, A, Cli::Claude);
    let (b, _, _) = r.call(&r.req(B, Op::Refresh, Some(Cli::Claude)));
    assert!(b.ok);
    let a_home = t.path().join("homes/20001");
    let a_token = a_home.join("claude/token.canary");
    use std::os::unix::fs::MetadataExt;
    assert_eq!(std::fs::metadata(&a_home).unwrap().uid(), 20001);
    assert_eq!(std::fs::metadata(&a_home).unwrap().mode() & 0o777, 0o700);
    for (prog, arg) in [("cat", &a_token), ("ls", &a_home)] {
        use std::os::unix::process::CommandExt;
        let out = Command::new(prog)
            .arg(arg)
            .uid(20002)
            .gid(20002)
            .output()
            .unwrap();
        assert!(!out.status.success(), "{prog} as B succeeded");
        assert!(
            String::from_utf8_lossy(&out.stderr).contains("Permission denied"),
            "{prog}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
}

/// Contract §13: the homes live on the encrypted volume. Unmounted, its mount point is an empty
/// directory: the runner refuses to start rather than make plain-text homes there.
#[test]
fn a_runner_without_its_mounted_homes_volume_refuses_to_start() {
    let t = tempfile::tempdir().unwrap();
    let homes = t.path().join("homes");
    std::fs::create_dir_all(&homes).unwrap();
    let log = t.path().join("refused.log");
    let out = Runner::command(
        t.path(),
        &log,
        &[("CLI_RUNNER_HOMES_MARKER", ".noevia-cli-homes")],
    )
    .status()
    .unwrap();
    assert_eq!(out.code(), Some(1));
    assert!(std::fs::read_to_string(&log)
        .unwrap()
        .contains("not mounted"));
    assert_eq!(
        std::fs::read_dir(&homes).unwrap().count(),
        0,
        "nothing was made in it"
    );
    assert!(!t.path().join("run/cap.key").exists());
    // Mounted (the marker is there): it starts.
    std::fs::write(homes.join(".noevia-cli-homes"), b"").unwrap();
    let r = Runner::start_with(
        t.path(),
        &[("CLI_RUNNER_HOMES_MARKER", ".noevia-cli-homes")],
    );
    let (a, _, _) = r.call(&r.req(A, Op::Status, None));
    assert!(a.ok);
}

/// The pinned agy contacts the git remote of the repository it runs in (found against 1.5.31), and its workspace is in
/// the homes root: a root inside a work tree is refused before anything is made, and starts once it is not.
#[test]
fn a_runner_whose_homes_root_is_inside_a_git_work_tree_refuses_to_start() {
    let t = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(t.path().join(".git")).unwrap();
    let log = t.path().join("refused.log");
    let out = Runner::command(t.path(), &log, &[]).status().unwrap();
    assert_eq!(out.code(), Some(1));
    assert!(std::fs::read_to_string(&log)
        .unwrap()
        .contains("git work tree"));
    assert!(!t.path().join("homes").exists(), "nothing was made");
    assert!(!t.path().join("run/cap.key").exists());
    std::fs::remove_dir(t.path().join(".git")).unwrap();
    let r = Runner::start(t.path());
    let (a, _, _) = r.call(&r.req(A, Op::Status, None));
    assert!(a.ok);
}

/// A runner holding a descriptor without close-on-exec refuses to start: whatever it started would
/// inherit it (the build-slot lock once kept the build host's slots held by test fixtures).
#[test]
fn a_runner_holding_an_inheritable_descriptor_refuses_to_start() {
    let t = tempfile::tempdir().unwrap();
    let log = t.path().join("leak.log");
    let mut child = Runner::command_via(t.path(), &log, &[], r#"exec 7</dev/null; exec "$0""#)
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    let status = loop {
        if let Some(s) = child.try_wait().unwrap() {
            break s;
        }
        if Instant::now() > deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!("the runner started with an inheritable descriptor instead of refusing");
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    assert_eq!(status.code(), Some(2));
    let text = std::fs::read_to_string(&log).unwrap();
    assert!(
        text.contains("[7]") && text.contains("close-on-exec"),
        "{text}"
    );
    assert!(
        text.contains("inherited descriptor 7 -> /dev/null is not close-on-exec"),
        "the refusal names the descriptor and its target: {text}"
    );
    assert!(!t.path().join("run/runner.sock").exists());
}

/// A CLI gets stdin, stdout and stderr only, and stopping the runner stops it: no fixture outlives
/// the test that started it.
#[test]
fn a_cli_inherits_no_descriptor_and_never_outlives_its_runner() {
    let t = tempfile::tempdir().unwrap();
    let r = Runner::start(t.path());
    start_login_at_prompt(&r, A, Cli::Claude);
    let pid: u32 = std::fs::read_to_string(claude_file(t.path(), 20001, "login.pid"))
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    let _cleanup = KillOnDrop(vec![pid]);
    assert!(alive(pid));
    let fds = std::fs::read_to_string(claude_file(t.path(), 20001, "login.fds")).unwrap();
    // Above stderr the fake's shell may hold its own descriptors (its script, a saved stdout), all
    // close-on-exec; one without that flag came through the exec, from the runner.
    for line in fds.lines() {
        let mut parts = line.splitn(3, ' ');
        let n: u32 = parts.next().unwrap().parse().unwrap();
        let flags = u32::from_str_radix(parts.next().unwrap(), 8).unwrap();
        assert!(n > 2);
        assert!(
            flags & 0o2_000_000 != 0,
            "the CLI inherited descriptor {line}: {fds}"
        );
    }
    r.stop();
    assert!(
        gone_within(pid, Duration::from_secs(5)),
        "the CLI outlived its runner"
    );
}

/// A CLI that ignores the hangup when its terminal goes away is still stopped when the runner
/// stops: the runner kills its process group, it does not rely on the hangup.
#[test]
fn a_cli_that_ignores_the_hangup_still_never_outlives_its_runner() {
    let t = tempfile::tempdir().unwrap();
    let r = Runner::start(t.path());
    start_login_at_prompt(&r, A, Cli::Claude);
    let pid: u32 = std::fs::read_to_string(claude_file(t.path(), 20001, "login.pid"))
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    let _cleanup = KillOnDrop(vec![pid]);
    std::fs::write(claude_file(t.path(), 20001, "stubborn"), "").unwrap();
    assert!(alive(pid));
    r.stop();
    assert!(
        gone_within(pid, Duration::from_secs(5)),
        "a CLI that ignores the hangup outlived its runner"
    );
}

/// Unprivileged test mode: when the test that started the runner dies (killed, timed out), the
/// runner stops and takes its CLIs with it.
#[test]
fn an_orphaned_test_runner_stops_with_its_clis() {
    if is_root() {
        println!("SKIPPED (the orphan watch is for the unprivileged test mode)");
        return;
    }
    let t = tempfile::tempdir().unwrap();
    let pid_file = t.path().join("runner.pid");
    // The runner's parent is a bash that then becomes `sleep`; killing it orphans the runner.
    let mut r = Runner::start_via(
        t.path(),
        &[],
        &format!(
            r#""$0" & echo $! > '{}'; exec sleep 600"#,
            pid_file.display()
        ),
    );
    start_login_at_prompt(&r, A, Cli::Claude);
    let runner: u32 = std::fs::read_to_string(&pid_file)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    let cli: u32 = std::fs::read_to_string(claude_file(t.path(), 20001, "login.pid"))
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    let _cleanup = KillOnDrop(vec![cli, runner]);
    assert!(alive(runner) && alive(cli));
    r.child.kill().unwrap();
    r.child.wait().unwrap();
    assert!(
        gone_within(runner, Duration::from_secs(5)),
        "the orphaned runner lives on: {}",
        r.log_text()
    );
    assert!(gone_within(cli, Duration::from_secs(5)), "its CLI lives on");
    assert!(r.log_text().contains("is gone; stopping"));
}

/// Codex own-login: the official CLI's device-code sign-in under the account's own home. The page gets the
/// auth.openai.com link and the one-time code; nothing typed reaches codex; the key-shaped canary codex prints is
/// redacted; the runner's flags keep the sign-in a file and ChatGPT-only; status reads codex's stderr; logout runs
/// codex's own logout (same flags) and deletes the home.
#[test]
fn codex_signs_in_with_a_device_code_and_reads_its_own_status() {
    let t = tempfile::tempdir().unwrap();
    let r = Runner::start(t.path());
    let (a, _, raw) = r.call(&r.req(A, Op::Status, Some(Cli::Codex)));
    assert_eq!(
        a.providers.unwrap()[0].state,
        "signed_out",
        "no home yet: {raw}"
    );
    let (a, _, raw0) = r.call(&r.req(A, Op::Login, Some(Cli::Codex)));
    assert!(a.ok, "login: {raw0}");
    let id = a.login_id.unwrap();
    let home = t.path().join("homes/20001/codex");
    // Wait for the code before approving it.
    let deadline = Instant::now() + Duration::from_secs(10);
    let shown = loop {
        let mut q = r.req(A, Op::Events, Some(Cli::Codex));
        q.login_id = Some(id.clone());
        let mut s = UnixStream::connect(r.sock()).unwrap();
        let mut line = serde_json::to_vec(&r.ready(&q)).unwrap();
        line.push(b'\n');
        s.write_all(&line).unwrap();
        let got = read_for(&mut s, Duration::from_millis(500));
        if got.contains("SYNT-H3TIC") {
            break got;
        }
        assert!(Instant::now() < deadline, "no code: {got}");
        std::thread::sleep(Duration::from_millis(100));
    };
    assert!(
        shown.contains("https://auth.openai.com/codex/device"),
        "{shown}"
    );
    // Typing into the terminal is refused: codex's device sign-in reads nothing.
    let mut q = r.req(A, Op::Input, Some(Cli::Codex));
    q.login_id = Some(id.clone());
    q.d = Some("SYNT-H3TIC\n".into());
    let (a, _, raw) = r.call(&q);
    assert_eq!(a.refusal, Some(Refusal::BadRequest), "{raw}");
    std::fs::write(home.join("approve"), b"").unwrap();
    let mut ev = r.req(A, Op::Events, Some(Cli::Codex));
    ev.login_id = Some(id);
    let (_, events, raw) = r.call(&ev);
    assert!(
        events.iter().any(|e| matches!(e, Event::Url { href, .. } if href == "https://auth.openai.com/codex/device")),
        "the device link is a sign-in link: {raw}"
    );
    assert!(
        events
            .iter()
            .any(|e| matches!(e, Event::Exit { code: 0, .. })),
        "{raw}"
    );
    let canary = std::fs::read_to_string(home.join("auth.canary")).unwrap();
    assert_eq!(canary.len(), 24);
    for text in [&raw, &shown, &raw0] {
        assert!(
            !text.contains(&canary),
            "the sign-in never reaches the page"
        );
    }
    // The runner's own log never holds the sign-in or the one-time code (that is for the owner's page only).
    let log = r.log_text();
    assert!(
        !log.contains(&canary) && !log.contains("SYNT-H3TIC"),
        "{log}"
    );
    assert!(raw.contains("[redacted]"), "{raw}");
    assert_eq!(
        std::fs::read_to_string(home.join("flags.seen")).unwrap(),
        " cli_auth_credentials_store=\"file\" forced_login_method=\"chatgpt\" check_for_update_on_startup=false analytics.enabled=false feedback.enabled=false"
    );
    let (a, _, raw) = r.call(&r.req(A, Op::Status, Some(Cli::Codex)));
    let f = &a.providers.unwrap()[0];
    assert_eq!(f.state, "signed_in", "{raw}");
    assert!(
        !raw.contains(&canary),
        "status output on stdout is never read"
    );
    // B never sees A's sign-in.
    let (a, _, raw) = r.call(&r.req(B, Op::Status, Some(Cli::Codex)));
    assert_eq!(a.providers.unwrap()[0].state, "signed_out", "{raw}");
    // An API key in codex's home is not a subscription sign-in.
    std::fs::remove_file(home.join("auth.canary")).unwrap();
    std::fs::write(home.join("apikey"), b"").unwrap();
    let (a, _, raw) = r.call(&r.req(A, Op::Refresh, Some(Cli::Codex)));
    assert!(a.ok, "{raw}");
    let (a, _, raw) = r.call(&r.req(A, Op::Status, Some(Cli::Codex)));
    assert_eq!(a.providers.unwrap()[0].state, "needs_attention", "{raw}");
    let (a, _, raw) = r.call(&r.req(A, Op::Logout, Some(Cli::Codex)));
    assert!(a.ok, "{raw}");
    assert_eq!(a.providers.unwrap()[0].state, "signed_out");
    assert!(!home.exists());
    assert!(
        std::fs::read_to_string(t.path().join("homes/20001/codex.logout"))
            .unwrap()
            .contains("forced_login_method=\"chatgpt\""),
        "codex's own logout ran with the runner's flags"
    );
}

/// The runner with a test proxy, `user` signed in to codex through the fake.
fn codex_runner(root: &Path) -> Runner {
    Runner::start_with(root, &[("CLI_RUNNER_HTTPS_PROXY", "http://127.0.0.1:9")])
}

fn codex_sign_in(r: &Runner, user: &str, home: &Path) {
    let (a, _, raw) = r.call(&r.req(user, Op::Login, Some(Cli::Codex)));
    assert!(a.ok, "login: {raw}");
    let id = a.login_id.unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while !home.join("flags.seen").exists() {
        assert!(Instant::now() < deadline, "codex login did not start");
        std::thread::sleep(Duration::from_millis(50));
    }
    std::fs::write(home.join("approve"), b"").unwrap();
    let mut ev = r.req(user, Op::Events, Some(Cli::Codex));
    ev.login_id = Some(id);
    let (_, events, raw) = r.call(&ev);
    assert!(
        events
            .iter()
            .any(|e| matches!(e, Event::Exit { code: 0, .. })),
        "{raw}"
    );
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let (a, _, raw) = r.call(&r.req(user, Op::Status, Some(Cli::Codex)));
        if a.providers.unwrap()[0].state == "signed_in" {
            break;
        }
        assert!(Instant::now() < deadline, "not signed in: {raw}");
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn read(p: PathBuf) -> String {
    std::fs::read_to_string(&p).unwrap_or_else(|e| panic!("{}: {e}", p.display()))
}

/// A codex turn: the runner drives `app-server` itself in the account's swept home, with codex's own grant (here the
/// test proxy), tools off and nothing inherited, and leaves only what the next turn needs. An account that is not
/// signed in gets a fixed sentence and no process.
#[test]
fn an_owner_started_codex_turn_is_text_only_and_leaves_nothing() {
    let t = tempfile::tempdir().unwrap();
    let r = codex_runner(t.path());
    let account = t.path().join("homes/20001");
    let home = account.join("codex");
    codex_sign_in(&r, A, &home);
    std::fs::write(home.join("config.toml"), b"[mcp_servers.x]").unwrap();
    std::fs::write(home.join(".env"), b"HTTPS_PROXY=x").unwrap();
    std::fs::create_dir_all(home.join("rules")).unwrap();

    let (a, evs, ended) = turn(&r, A, Cli::Codex, prompt("hello-owner"));
    assert!(a.ok, "{a:?} {}", r.log_text());
    assert!(a.turn_id.is_some() && ended);
    let kinds: Vec<&str> = evs.iter().map(|e| e["type"].as_str().unwrap()).collect();
    assert_eq!(kinds, ["init", "text", "result"], "{evs:?}");
    assert_eq!(evs[0]["model"], "fake-model");
    assert_eq!(evs[1]["text"], "from codex");
    assert_eq!(evs[2]["usage"]["input"], 5);

    let seen = read(account.join("codex.homeseen"));
    for gone in ["config.toml", ".env", "rules", "auth.canary"] {
        assert!(
            !seen.lines().any(|l| l == gone),
            "codex found {gone}: {seen}"
        );
    }
    let args = read(account.join("codex.args"));
    let args: Vec<&str> = args.lines().collect();
    assert_eq!(args[0], "app-server");
    for pair in [
        ["--disable", "shell_tool"],
        ["--disable", "unified_exec"],
        ["-c", "sandbox_mode=\"read-only\""],
        ["-c", "approval_policy=\"never\""],
        ["-c", "forced_login_method=\"chatgpt\""],
    ] {
        assert!(args.windows(2).any(|w| w == pair), "{pair:?}: {args:?}");
    }
    let thread: serde_json::Value =
        serde_json::from_str(&read(account.join("codex.thread"))).unwrap();
    assert_eq!(thread["params"]["ephemeral"], true);
    assert_eq!(thread["params"]["sandbox"], "read-only");
    assert_eq!(thread["params"]["approvalPolicy"], "never");
    let asked: serde_json::Value = serde_json::from_str(&read(account.join("codex.turn"))).unwrap();
    assert_eq!(asked["params"]["input"][0]["text"], "hello-owner");
    assert_eq!(read(account.join("codex.proxy")), "http://127.0.0.1:9");
    let env = read(account.join("codex.env"));
    assert!(
        !env.lines().any(|n| n.starts_with("ANTHROPIC")
            || n.starts_with("GOOGLE")
            || n.starts_with("OPENAI")),
        "{env}"
    );
    assert!(!home.join(".tmp").exists(), "the turn's scratch is gone");
    let log = r.log_text();
    assert!(!log.contains("hello-owner"), "{log}");

    // B is not signed in: one fixed sentence, and codex is not started.
    let (a, evs, ended) = turn(&r, B, Cli::Codex, prompt("b"));
    assert!(a.ok && ended, "{a:?}");
    assert_eq!(evs.len(), 1);
    assert_eq!(evs[0]["kind"], "not_signed_in");
    assert!(!t.path().join("homes/20002/codex.args").exists());
}

/// #4100: the version probe holds codex's one process just after start. A sign-in then waits for it, not "busy".
#[test]
fn a_codex_sign_in_right_after_start_waits_for_the_version_probe() {
    let t = tempfile::tempdir().unwrap();
    let probe = t.path().join("homes/20000");
    std::fs::create_dir_all(&probe).unwrap();
    std::fs::set_permissions(&probe, std::os::unix::fs::PermissionsExt::from_mode(0o700)).unwrap();
    std::fs::write(probe.join("slow-version"), b"").unwrap();
    let r = codex_runner(t.path());
    assert!(appears_within(
        &probe.join("version-started"),
        Duration::from_secs(10)
    ));
    let (a, _, raw) = r.call(&r.req(A, Op::Login, Some(Cli::Codex)));
    assert!(a.ok, "{raw}");
}

/// A sign-in still waiting for its code holds codex's one process: no turn empties the home under it, whosever.
#[test]
fn no_codex_turn_runs_while_a_sign_in_waits() {
    let t = tempfile::tempdir().unwrap();
    let r = codex_runner(t.path());
    let home = t.path().join("homes/20001/codex");
    let (a, _, raw) = r.call(&r.req(A, Op::Login, Some(Cli::Codex)));
    assert!(a.ok, "{raw}");
    assert!(appears_within(
        &home.join("flags.seen"),
        Duration::from_secs(10)
    ));
    for user in [A, B] {
        let (a, _, _) = turn(&r, user, Cli::Codex, prompt("x"));
        assert_eq!(a.refusal, Some(Refusal::Busy));
    }
    assert!(
        home.join("flags.seen").exists(),
        "the sign-in's files stayed"
    );
}

/// No egress grant and no proxy: no turn.
#[test]
fn a_codex_turn_without_egress_is_unavailable() {
    let t = tempfile::tempdir().unwrap();
    let r = Runner::start(t.path());
    let (a, _, _) = turn(&r, A, Cli::Codex, prompt("x"));
    assert_eq!(a.refusal, Some(Refusal::Unavailable));
    let (a, _, _) = turn(&r, A, Cli::Agy, prompt("x"));
    assert_eq!(a.refusal, Some(Refusal::Unavailable));
    let (a, _, _) = turn(&r, A, Cli::Freebuff, prompt("x"));
    assert_eq!(a.refusal, Some(Refusal::BadRequest));
}

fn agy_sign_in(r: &Runner, user: &str) {
    let id = start_login_at_prompt(r, user, Cli::Agy);
    let mut q = r.req(user, Op::Input, Some(Cli::Agy));
    q.login_id = Some(id.clone());
    q.d = Some("good-code\n".into());
    assert!(r.call(&q).0.ok);
    let mut ev = r.req(user, Op::Events, Some(Cli::Agy));
    ev.login_id = Some(id);
    let (_, events, raw) = r.call(&ev);
    assert!(
        events
            .iter()
            .any(|e| matches!(e, Event::Exit { code: 0, .. })),
        "{raw}"
    );
}

/// A saved sign-in agy cannot take up leaves `authenticate` waiting for a browser: the turn gives that seconds only.
#[test]
fn a_gemini_sign_in_that_does_not_answer_is_not_signed_in() {
    let t = tempfile::tempdir().unwrap();
    let r = codex_runner(t.path());
    agy_sign_in(&r, A);
    std::fs::write(t.path().join("homes/20001/agy.hang-auth"), b"").unwrap();
    let (a, evs, ended) = turn(&r, A, Cli::Agy, prompt("hi"));
    assert!(a.ok && ended, "{a:?} {}", r.log_text());
    assert_eq!(evs.len(), 1, "{evs:?}");
    assert_eq!(evs[0]["kind"], "not_signed_in");
}

/// A Gemini turn: the runner drives `agy acp` itself in the account's swept home, from its own directory with the hook
/// that refuses every tool, under agy's grant (here the test proxy). An account that is not signed in gets a fixed
/// sentence and no process.
#[test]
fn an_owner_started_gemini_turn_is_text_only_and_leaves_nothing() {
    let t = tempfile::tempdir().unwrap();
    let r = codex_runner(t.path());
    let account = t.path().join("homes/20001");
    let home = account.join("agy");
    agy_sign_in(&r, A);
    let store = home.join("antigravity-acp");
    std::fs::create_dir_all(home.join("config")).unwrap();
    std::fs::create_dir_all(&store).unwrap();
    std::fs::write(home.join("config/hooks.json"), b"{}").unwrap();
    std::fs::write(home.join("config/mcp_config.json"), b"{}").unwrap();
    std::fs::write(store.join("antigravity-oauth-token"), b"synthetic").unwrap();
    std::fs::write(store.join("conversation_summaries.db"), b"old").unwrap();

    let (a, evs, ended) = turn(&r, A, Cli::Agy, prompt("hello-owner"));
    assert!(a.ok, "{a:?} {}", r.log_text());
    assert!(a.turn_id.is_some() && ended);
    let kinds: Vec<&str> = evs.iter().map(|e| e["type"].as_str().unwrap()).collect();
    assert_eq!(kinds, ["init", "text", "result"], "{evs:?}");
    assert_eq!(evs[0]["model"], "fake-model");
    assert_eq!(evs[1]["text"], "from agy");
    assert_eq!(evs[2]["usage"]["input"], 5);

    assert_eq!(
        read(account.join("agy.homeseen")).trim(),
        "./antigravity-acp/antigravity-oauth-token"
    );
    let args = read(account.join("agy.args"));
    let args: Vec<&str> = args.lines().collect();
    assert_eq!(args[0], "acp");
    for flag in [
        "--disable-telemetry",
        "--include-default-customizations=false",
    ] {
        assert!(args.contains(&flag), "{args:?}");
    }
    assert!(!args.contains(&"--dangerously-skip-permissions"));
    let workspace = t.path().join("homes/.agy-workspace");
    assert_eq!(
        read(account.join("agy.cwd")).trim(),
        workspace.canonicalize().unwrap().to_str().unwrap()
    );
    assert_eq!(read(account.join("agy.hooks")), cli_runner::agy_turn::HOOKS);
    let session: serde_json::Value =
        serde_json::from_str(&read(account.join("agy.session"))).unwrap();
    assert_eq!(session["params"]["mcpServers"], serde_json::json!([]));
    let asked: serde_json::Value = serde_json::from_str(&read(account.join("agy.prompt"))).unwrap();
    assert_eq!(asked["params"]["prompt"][1]["text"], "hello-owner");
    assert_eq!(read(account.join("agy.proxy")), "http://127.0.0.1:9");
    let env = read(account.join("agy.env"));
    assert!(
        !env.lines().any(|n| n.starts_with("ANTHROPIC")
            || n.starts_with("GOOGLE")
            || n.starts_with("OPENAI")),
        "{env}"
    );
    assert!(!home.join(".tmp").exists(), "the turn's scratch is gone");
    assert!(store.join("antigravity-oauth-token").exists());
    assert!(!r.log_text().contains("hello-owner"));

    // B is not signed in: one fixed sentence, and agy is not started.
    let (a, evs, ended) = turn(&r, B, Cli::Agy, prompt("b"));
    assert!(a.ok && ended, "{a:?}");
    assert_eq!(evs.len(), 1);
    assert_eq!(evs[0]["kind"], "not_signed_in");
    assert!(!t.path().join("homes/20002/agy.args").exists());
}

/// The models agy names in a turn's session are the account's own from then on: kept over a restart and a status read,
/// nobody else's, and gone with the sign-in.
#[test]
fn the_models_agy_offers_are_reported_after_a_turn_until_the_sign_out() {
    let t = tempfile::tempdir().unwrap();
    let models = |r: &Runner, user: &str| {
        let (a, _, raw) = r.call(&r.req(user, Op::Status, Some(Cli::Agy)));
        assert!(a.ok, "{raw}");
        let mut facts = a.providers.unwrap();
        let ids = facts.remove(0).models;
        ids.map(|l| l.into_iter().map(|m| m.id).collect::<Vec<_>>())
    };
    let offered = Some(vec!["fake-model".to_owned(), "fake-pro".to_owned()]);
    {
        let r = codex_runner(t.path());
        agy_sign_in(&r, A);
        assert_eq!(models(&r, A), None, "nothing said yet");
        let (a, _, ended) = turn(&r, A, Cli::Agy, prompt("hi"));
        assert!(a.ok && ended, "{a:?} {}", r.log_text());
        assert_eq!(models(&r, A), offered);
        assert_eq!(models(&r, B), None);
    }
    let r = codex_runner(t.path());
    assert!(r.call(&r.req(A, Op::Refresh, Some(Cli::Agy))).0.ok);
    assert_eq!(models(&r, A), offered);
    assert!(r.call(&r.req(A, Op::Logout, Some(Cli::Agy))).0.ok);
    assert_eq!(models(&r, A), None);
    agy_sign_in(&r, A);
    assert_eq!(models(&r, A), None, "a new sign-in has not said yet");
}

/// A permission request (the hook did not refuse) is answered "cancelled" and stops the turn, as does a tool call that
/// completed: agy is killed both times.
#[test]
fn a_gemini_turn_whose_tool_gets_through_is_stopped() {
    let t = tempfile::tempdir().unwrap();
    let r = codex_runner(t.path());
    let account = t.path().join("homes/20001");
    agy_sign_in(&r, A);
    for script in ["ask-please", "ran-please"] {
        let (a, evs, ended) = turn(&r, A, Cli::Agy, prompt(script));
        assert!(a.ok && ended, "{a:?}");
        assert_eq!(evs.last().unwrap()["type"], "error", "{evs:?}");
        let pid: u32 = read(account.join("agy.pid")).parse().unwrap();
        let _cleanup = KillOnDrop(vec![pid]);
        assert!(gone_within(pid, Duration::from_secs(5)), "agy still runs");
    }
}

/// The names a session gave are there while its turn still runs, and stay when it never answered and was stopped. The
/// runner's log says with which number Google's service refused, and nothing else of what agy wrote.
#[test]
fn a_stopped_gemini_turn_leaves_the_models_its_session_named() {
    let t = tempfile::tempdir().unwrap();
    let r = std::sync::Arc::new(codex_runner(t.path()));
    let account = t.path().join("homes/20001");
    agy_sign_in(&r, A);
    let r2 = std::sync::Arc::clone(&r);
    let hanging = std::thread::spawn(move || turn(&r2, A, Cli::Agy, prompt("say-nothing-please")));
    assert!(appears_within(
        &account.join("agy.refused"),
        Duration::from_secs(10)
    ));
    let names = |when: &str| {
        let (a, _, raw) = r.call(&r.req(A, Op::Status, Some(Cli::Agy)));
        assert!(a.ok, "{raw}");
        let names = a.providers.unwrap().remove(0).models;
        assert_eq!(names.map(|l| l.len()), Some(2), "{when}: {raw}");
    };
    names("while it runs");
    let (a, _, raw) = r.call(&r.req(A, Op::TurnCancel, Some(Cli::Agy)));
    assert!(a.ok, "{raw}");
    let (a, evs, ended) = hanging.join().unwrap();
    assert!(a.ok && ended, "{a:?}");
    assert_eq!(evs.len(), 1, "only the start: {evs:?}");
    names("after it was stopped");
    let log = r.log_text();
    assert!(log.contains("tries in vain: 1, last HTTP 503"), "{log}");
    assert!(!log.contains("its-words"), "{log}");
}

/// Signing out stops a running Gemini turn before the home goes.
#[test]
fn sign_out_stops_a_running_gemini_turn() {
    let t = tempfile::tempdir().unwrap();
    let r = codex_runner(t.path());
    let account = t.path().join("homes/20001");
    agy_sign_in(&r, A);
    let mut q = r.req(A, Op::Turn, Some(Cli::Agy));
    q.turn = Some(prompt("wait-please"));
    let mut s = UnixStream::connect(r.sock()).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
    let mut line = serde_json::to_vec(&r.ready(&q)).unwrap();
    line.push(b'\n');
    s.write_all(&line).unwrap();
    let mut rd = BufReader::new(s);
    loop {
        let mut l = String::new();
        assert!(rd.read_line(&mut l).unwrap() > 0, "the turn ended early");
        if l.contains("waiting") {
            break;
        }
    }
    let pid: u32 = read(account.join("agy.pid")).parse().unwrap();
    let _cleanup = KillOnDrop(vec![pid]);
    let (a, _, raw) = r.call(&r.req(A, Op::Logout, Some(Cli::Agy)));
    assert!(a.ok, "{raw}");
    assert!(gone_within(pid, Duration::from_secs(5)), "agy still runs");
    assert!(!account.join("agy").exists());
}

/// The live processes of a group.
fn group(leader: u32) -> Vec<u32> {
    let pids = std::fs::read_dir("/proc").unwrap().filter_map(|e| {
        let pid: u32 = e.ok()?.file_name().to_str()?.parse().ok()?;
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
        // After the name: state, parent, group.
        let of = stat.rsplit(')').next()?.split_whitespace().nth(2)?;
        (of == leader.to_string() && alive(pid)).then_some(pid)
    });
    pids.collect()
}

/// Told to stop in the middle of a turn or a sign-out, the runner takes the CLI with it, and what the CLI started.
#[test]
fn a_stopped_runner_leaves_no_turn_and_no_short_run_behind() {
    use rustix::process::{kill_process, Pid, Signal};
    for (cli, op, signal) in [
        (Cli::Codex, Op::Turn, Signal::TERM),
        (Cli::Agy, Op::Turn, Signal::INT),
        (Cli::Codex, Op::Logout, Signal::INT),
        (Cli::Agy, Op::Logout, Signal::TERM),
    ] {
        let t = tempfile::tempdir().unwrap();
        let mut r = codex_runner(t.path());
        let account = t.path().join("homes/20001");
        if cli == Cli::Agy {
            agy_sign_in(&r, A);
        } else {
            codex_sign_in(&r, A, &account.join("codex"));
        }
        std::fs::write(account.join("hang-logout"), "").unwrap();
        let mut q = r.req(A, op, Some(cli));
        q.turn = (op == Op::Turn).then(|| prompt("wait-please"));
        let mut line = serde_json::to_vec(&r.ready(&q)).unwrap();
        line.push(b'\n');
        // Held open: a caller that went away would end the turn by itself.
        let mut caller = UnixStream::connect(r.sock()).unwrap();
        caller.write_all(&line).unwrap();
        let file = account.join(format!("{}.pid", cli.as_str()));
        let deadline = Instant::now() + Duration::from_secs(10);
        // The CLI and the `sleep` it hangs in.
        let leader = loop {
            let leader = std::fs::read_to_string(&file).unwrap_or_default().parse();
            if let Some(pid) = leader.ok().filter(|pid| group(*pid).len() > 1) {
                break pid;
            }
            assert!(Instant::now() < deadline, "{cli:?} {op:?} did not start");
            std::thread::sleep(Duration::from_millis(20));
        };
        let _cleanup = KillOnDrop(group(leader));
        let _ = kill_process(Pid::from_child(&r.child), signal);
        let ended = ended_within(&mut r.child, Duration::from_secs(10));
        assert!(ended.is_some_and(|e| e.success()), "{signal:?}: {ended:?}");
        let deadline = Instant::now() + Duration::from_secs(5);
        while !group(leader).is_empty() {
            assert!(Instant::now() < deadline, "{cli:?} {op:?} outlived it");
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

/// An approval request is refused, and a command starting stops the turn and kills codex.
#[test]
fn a_codex_turn_that_runs_something_is_stopped() {
    let t = tempfile::tempdir().unwrap();
    let r = codex_runner(t.path());
    let account = t.path().join("homes/20001");
    codex_sign_in(&r, A, &account.join("codex"));
    let (a, evs, ended) = turn(&r, A, Cli::Codex, prompt("tool-please"));
    assert!(a.ok && ended, "{a:?}");
    assert_eq!(evs.last().unwrap()["type"], "error", "{evs:?}");
    let reply: serde_json::Value =
        serde_json::from_str(&read(account.join("codex.reply"))).unwrap();
    assert_eq!(reply["id"], 9);
    assert!(reply.get("result").is_none() && reply.get("error").is_some());
    let pid: u32 = read(account.join("codex.pid")).parse().unwrap();
    let _cleanup = KillOnDrop(vec![pid]);
    assert!(gone_within(pid, Duration::from_secs(5)), "codex still runs");
}

/// Stop kills the codex turn it names and no other; signing out stops a running turn before the home goes.
#[test]
fn cancel_and_sign_out_stop_a_running_codex_turn() {
    let t = tempfile::tempdir().unwrap();
    let r = codex_runner(t.path());
    let account = t.path().join("homes/20001");
    let home = account.join("codex");
    codex_sign_in(&r, A, &home);

    let start = || {
        let mut q = r.req(A, Op::Turn, Some(Cli::Codex));
        q.turn = Some(prompt("wait-please"));
        let mut s = UnixStream::connect(r.sock()).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
        let mut line = serde_json::to_vec(&r.ready(&q)).unwrap();
        line.push(b'\n');
        s.write_all(&line).unwrap();
        let mut rd = BufReader::new(s);
        let mut raw = String::new();
        rd.read_line(&mut raw).unwrap();
        let a: Answer = serde_json::from_str(raw.trim_end()).unwrap();
        assert!(a.ok, "{raw}");
        // Wait for its first piece: the process is up.
        loop {
            let mut l = String::new();
            assert!(rd.read_line(&mut l).unwrap() > 0, "the turn ended early");
            if l.contains("waiting") {
                break;
            }
        }
        let pid: u32 = read(account.join("codex.pid")).parse().unwrap();
        (a.turn_id.unwrap(), pid, rd)
    };
    let cancel = |id: u64| {
        let mut q = r.req(A, Op::TurnCancel, Some(Cli::Codex));
        q.turn_id = Some(id);
        assert!(r.call(&q).0.ok);
    };

    let (id, pid, rd) = start();
    let mut cleanup = KillOnDrop(vec![pid]);
    let (a, _, _) = turn(&r, A, Cli::Codex, prompt("second"));
    assert_eq!(a.refusal, Some(Refusal::Busy), "one turn at a time");
    // The turn holds codex's one process: no sign-in writes into the home while it runs.
    let (a, _, raw) = r.call(&r.req(A, Op::Login, Some(Cli::Codex)));
    assert_eq!(a.refusal, Some(Refusal::Busy), "{raw}");
    cancel(id + 1);
    std::thread::sleep(Duration::from_millis(300));
    assert!(alive(pid), "a cancel for another turn does nothing");
    cancel(id);
    let (_, ended) = finish_turn(rd);
    assert!(ended);
    assert!(gone_within(pid, Duration::from_secs(5)), "codex still runs");

    codex_sign_in(&r, A, &home);
    let (_, pid, rd) = start();
    cleanup.0.push(pid);
    let (a, _, raw) = r.call(&r.req(A, Op::Logout, Some(Cli::Codex)));
    assert!(a.ok, "{raw}");
    let (_, ended) = finish_turn(rd);
    assert!(ended);
    assert!(gone_within(pid, Duration::from_secs(5)), "codex still runs");
    assert!(!home.exists(), "the home stays gone");
}
