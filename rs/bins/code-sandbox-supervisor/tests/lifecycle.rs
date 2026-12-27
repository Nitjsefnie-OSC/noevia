#![allow(clippy::unwrap_used, clippy::expect_used)]

use code_sandbox_supervisor::{serve, Config};
use std::path::PathBuf;
use std::time::Duration;
use tempfile::TempDir;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::watch;

struct Harness {
    _tmp: TempDir,
    work: PathBuf,
    port: u16,
    stop: watch::Sender<bool>,
    server: tokio::task::JoinHandle<std::io::Result<()>>,
}
impl Harness {
    async fn new(script: &str, cap: usize, wall: Duration) -> Self {
        Self::with_options(script, cap, wall, Duration::from_millis(30), false).await
    }
    async fn with_options(
        script: &str,
        cap: usize,
        wall: Duration,
        grace: Duration,
        rust_bridge: bool,
    ) -> Self {
        Self::with_session_helper(
            script,
            cap,
            wall,
            grace,
            rust_bridge,
            env!("CARGO_BIN_EXE_code-sandbox-session-exec").into(),
        )
        .await
    }
    async fn with_session_helper(
        script: &str,
        cap: usize,
        wall: Duration,
        grace: Duration,
        rust_bridge: bool,
        session_helper: PathBuf,
    ) -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("workspaces");
        let work = root.join("task");
        std::fs::create_dir_all(&work).unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let config = Config {
            command: "/bin/sh".into(),
            session_helper,
            args: vec!["-c".into(), script.into()],
            root,
            max_connections: cap,
            max_wall: wall,
            grace,
            fallback_home: Some("/sandbox-home".into()),
            rust_bridge,
        };
        let (stop, rx) = watch::channel(false);
        let server = tokio::spawn(serve(listener, config, rx));
        Self {
            _tmp: tmp,
            work,
            port,
            stop,
            server,
        }
    }
    async fn connect(&self) -> TcpStream {
        TcpStream::connect(("127.0.0.1", self.port)).await.unwrap()
    }
    fn start(&self, env: &str) -> String {
        format!(
            r#"{{"noevia":"start","cwd":"{}","env":{env}}}"#,
            self.work.display()
        ) + "\n"
    }
    async fn close(self) {
        self.stop.send(true).unwrap();
        tokio::time::timeout(Duration::from_secs(3), self.server)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
    }
}
// Only the synthetic escaped child carries this unique pid-file path in its
// command line. Kill that test-owned PID even if an assertion unwinds.
struct EscapedChildCleanup {
    pid_file: PathBuf,
}
impl Drop for EscapedChildCleanup {
    fn drop(&mut self) {
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        let marker = self.pid_file.to_string_lossy();
        loop {
            if let Ok(raw) = std::fs::read_to_string(&self.pid_file) {
                if let Ok(pid) = raw.trim().parse::<i32>() {
                    if let Ok(cmdline) = std::fs::read(format!("/proc/{pid}/cmdline")) {
                        if cmdline
                            .windows(marker.len())
                            .any(|part| part == marker.as_bytes())
                        {
                            let _ = nix::sys::signal::kill(
                                nix::unistd::Pid::from_raw(pid),
                                nix::sys::signal::Signal::SIGKILL,
                            );
                        }
                    }
                }
                break;
            }
            if std::time::Instant::now() >= deadline {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

async fn read_all(mut socket: TcpStream) -> String {
    let mut bytes = Vec::new();
    tokio::time::timeout(Duration::from_secs(3), socket.read_to_end(&mut bytes))
        .await
        .unwrap()
        .unwrap();
    String::from_utf8(bytes).unwrap()
}

#[tokio::test]
async fn forwards_start_remainder_and_later_acp_bytes() {
    let h = Harness::new("cat", 2, Duration::from_secs(2)).await;
    let mut socket = h.connect().await;
    socket
        .write_all((h.start("{}") + "first\n").as_bytes())
        .await
        .unwrap();
    let mut first = [0_u8; 6];
    socket.read_exact(&mut first).await.unwrap();
    assert_eq!(&first, b"first\n");
    socket.write_all(b"second\n").await.unwrap();
    let mut second = [0_u8; 7];
    socket.read_exact(&mut second).await.unwrap();
    assert_eq!(&second, b"second\n");
    drop(socket);
    h.close().await;
}

#[tokio::test]
async fn rejects_bad_start_escape_and_oversize() {
    let h = Harness::new("printf AGENT_STARTED", 2, Duration::from_secs(2)).await;
    for payload in [
        "not json\n".to_owned(),
        r#"{"method":"initialize"}"#.to_owned() + "\n",
        r#"{"noevia":"start","cwd":"/etc"}"#.to_owned() + "\n",
        "x".repeat(70 * 1024),
    ] {
        let mut socket = h.connect().await;
        socket.write_all(payload.as_bytes()).await.unwrap();
        let response = read_all(socket).await;
        assert!(response.contains("\"code\":-32000"), "{response}");
        assert!(!response.contains("AGENT_STARTED"));
    }
    h.close().await;
}

#[tokio::test]
async fn filters_environment_and_falls_back_home() {
    let h = Harness::new(
        "printf '%s|%s|%s' \"$HOME\" \"$PATH\" \"$(printenv LD_PRELOAD || printf unset)\"",
        1,
        Duration::from_secs(2),
    )
    .await;
    let mut socket = h.connect().await;
    socket
        .write_all(
            h.start(r#"{"PATH":"/bin","LD_PRELOAD":"/evil","HOME":5}"#)
                .as_bytes(),
        )
        .await
        .unwrap();
    assert_eq!(read_all(socket).await, "/sandbox-home|/bin|unset");
    h.close().await;
}

#[tokio::test]
async fn cap_releases_after_disconnect() {
    let h = Harness::new("cat", 1, Duration::from_secs(2)).await;
    let mut first = h.connect().await;
    first.write_all(h.start("{}").as_bytes()).await.unwrap();
    first.write_all(b"ready\n").await.unwrap();
    let mut echoed = [0_u8; 6];
    first.read_exact(&mut echoed).await.unwrap();
    assert_eq!(&echoed, b"ready\n");
    let response = read_all(h.connect().await).await;
    assert!(response.contains("already running 1 agents"));
    drop(first);
    tokio::time::sleep(Duration::from_millis(100)).await;
    let mut third = h.connect().await;
    third.write_all(h.start("{}").as_bytes()).await.unwrap();
    third.write_all(b"again\n").await.unwrap();
    third.read_exact(&mut echoed).await.unwrap();
    assert_eq!(&echoed, b"again\n");
    drop(third);
    h.close().await;
}

#[tokio::test]
async fn timeout_stops_descendant_and_returns_error() {
    let marker = tempfile::tempdir().unwrap();
    let path = marker.path().join("survived");
    let script = format!("(sleep 0.5; touch '{}') & wait", path.display());
    let h = Harness::new(&script, 1, Duration::from_millis(40)).await;
    let mut socket = h.connect().await;
    socket.write_all(h.start("{}").as_bytes()).await.unwrap();
    let response = read_all(socket).await;
    assert!(response.contains("time limit"), "{response}");
    tokio::time::sleep(Duration::from_millis(650)).await;
    assert!(!path.exists(), "descendant survived group stop");
    h.close().await;
}

#[tokio::test]
async fn shutdown_stops_active_connection() {
    let h = Harness::new("cat", 1, Duration::from_secs(5)).await;
    let mut socket = h.connect().await;
    socket.write_all(h.start("{}").as_bytes()).await.unwrap();
    socket.write_all(b"ready\n").await.unwrap();
    let mut echoed = [0_u8; 6];
    socket.read_exact(&mut echoed).await.unwrap();
    assert_eq!(&echoed, b"ready\n");
    h.close().await;
    let mut rest = Vec::new();
    tokio::time::timeout(Duration::from_secs(2), socket.read_to_end(&mut rest))
        .await
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn leader_exit_terminates_its_background_process_group() {
    let marker = tempfile::tempdir().unwrap();
    let path = marker.path().join("survived");
    let script = format!("(sleep 0.5; touch '{}') & exit 0", path.display());
    let h = Harness::new(&script, 1, Duration::from_secs(2)).await;
    let mut socket = h.connect().await;
    socket.write_all(h.start("{}").as_bytes()).await.unwrap();
    assert_eq!(read_all(socket).await, "");
    tokio::time::sleep(Duration::from_millis(650)).await;
    assert!(!path.exists(), "descendant survived leader exit");
    h.close().await;
}

/// Writes `text` as a program to run. A child process writes it, not this one: a program somebody still has open
/// for writing cannot be started ("Text file busy"), and a child that another test forks at that moment has
/// every open descriptor of this process until it execs (noevia#3168: "delayed helper did not enter").
fn write_program(path: &std::path::Path, text: impl AsRef<[u8]>) {
    use std::io::Write;
    let mut child = std::process::Command::new("/bin/sh")
        .args(["-c", "cat > \"$0\" && chmod 700 \"$0\""])
        .arg(path)
        .stdin(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(text.as_ref())
        .unwrap();
    assert!(child.wait().unwrap().success());
}

#[tokio::test]
async fn disconnect_before_session_ready_still_tears_down_descendants() {
    let files = tempfile::tempdir().unwrap();
    let wrapper = files.path().join("delayed-helper");
    let entered = files.path().join("helper-entered");
    let marker = files.path().join("descendant-survived");
    let real_helper = env!("CARGO_BIN_EXE_code-sandbox-session-exec");
    // noevia#2289: a shell wrapper, not Python: it starts in milliseconds even on a busy runner
    // (Python's start-up was the one slow step before the helper entered). Same steps: mark,
    // wait 250 ms, then exec the real helper with argv[0] = its path.
    write_program(
        &wrapper,
        format!(
            "#!/bin/sh\ntouch '{}'\nsleep 0.25\nexec '{}' \"$@\"\n",
            entered.display(),
            real_helper
        ),
    );
    let script = format!("(sleep 0.6; touch '{}') & cat", marker.display());
    let h = Harness::with_session_helper(
        &script,
        1,
        Duration::from_secs(3),
        Duration::from_millis(30),
        false,
        wrapper,
    )
    .await;
    let mut socket = h.connect().await;
    socket.write_all(h.start("{}").as_bytes()).await.unwrap();
    tokio::time::timeout(Duration::from_secs(10), async {
        while !entered.exists() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("delayed helper did not enter");
    drop(socket); // During the wrapper delay, the child is not yet a group leader.
    tokio::time::sleep(Duration::from_millis(1000)).await;
    assert!(!marker.exists(), "descendant survived early disconnect");
    h.close().await;
}

#[tokio::test]
async fn helper_readiness_timeout_reaps_unready_pid_without_group_signal() {
    let files = tempfile::tempdir().unwrap();
    let wrapper = files.path().join("unready-helper");
    let pid_file = files.path().join("unready.pid");
    write_program(
        &wrapper,
        format!(
            "#!/usr/bin/python3\nimport os, pathlib, time\npathlib.Path({:?}).write_text(str(os.getpid()))\ntime.sleep(5)\n",
            pid_file.display().to_string()
        ),
    );
    let h = Harness::with_session_helper(
        "printf NEVER_STARTED",
        1,
        Duration::from_secs(5),
        Duration::from_millis(30),
        false,
        wrapper,
    )
    .await;
    let mut socket = h.connect().await;
    socket.write_all(h.start("{}").as_bytes()).await.unwrap();
    let response = read_all(socket).await;
    assert!(response.contains("could not start"), "{response}");
    assert!(!response.contains("NEVER_STARTED"));
    let pid: i32 = std::fs::read_to_string(&pid_file).unwrap().parse().unwrap();
    assert!(
        !std::path::Path::new(&format!("/proc/{pid}")).exists(),
        "unready helper was not reaped"
    );
    h.close().await;
}

#[tokio::test]
async fn harness_exec_is_session_leader_and_cannot_rejoin_supervisor_group() {
    let files = tempfile::tempdir().unwrap();
    let script_path = files.path().join("session-probe.py");
    let pid_file = files.path().join("probe.pid");
    let marker = files.path().join("descendant-survived");
    std::fs::write(
        &script_path,
        r#"import errno, os, pathlib, sys, time
pid_file, marker, supervisor_group = sys.argv[1], sys.argv[2], int(sys.argv[3])
pid, group, session, parent = os.getpid(), os.getpgrp(), os.getsid(0), os.getppid()
pathlib.Path(pid_file).write_text(str(pid))
try:
    os.setpgid(0, supervisor_group)
    escape = 0
except OSError as error:
    escape = error.errno
if escape != errno.EPERM:
    print(f'{pid}|{group}|{session}|{parent}|{escape}', flush=True)
    time.sleep(5)
    sys.exit(0)
child = os.fork()
if child == 0:
    time.sleep(0.6)
    pathlib.Path(marker).touch()
    os._exit(0)
print(f'{pid}|{group}|{session}|{parent}|{escape}', flush=True)
time.sleep(5)
"#,
    )
    .unwrap();
    let cleanup = EscapedChildCleanup {
        pid_file: pid_file.clone(),
    };
    let script = format!(
        "exec /usr/bin/python3 {} {} {} {}",
        script_path.display(),
        pid_file.display(),
        marker.display(),
        nix::unistd::getpgrp().as_raw()
    );
    let h = Harness::new(&script, 1, Duration::from_secs(2)).await;
    let mut socket = h.connect().await;
    socket.write_all(h.start("{}").as_bytes()).await.unwrap();
    let mut reader = BufReader::new(socket);
    let mut line = String::new();
    tokio::time::timeout(Duration::from_secs(2), reader.read_line(&mut line))
        .await
        .unwrap()
        .unwrap();
    let fields: Vec<i32> = line
        .trim()
        .split('|')
        .map(|part| part.parse().unwrap())
        .collect();
    let [pid, group, session, parent, escape] =
        <[i32; 5]>::try_from(fields).expect("unexpected session probe");
    assert_eq!(pid, group, "harness must lead its process group");
    assert_eq!(pid, session, "harness must lead a distinct session");
    assert_ne!(
        parent,
        std::process::id() as i32,
        "harness must run under a per-session subreaper"
    );
    let reaper_stat = std::fs::read_to_string(format!("/proc/{parent}/stat")).unwrap();
    let reaper_ppid: i32 = reaper_stat
        .rsplit_once(')')
        .unwrap()
        .1
        .split_whitespace()
        .nth(1)
        .unwrap()
        .parse()
        .unwrap();
    assert_eq!(
        reaper_ppid,
        std::process::id() as i32,
        "per-session subreaper must be a direct child of the supervisor"
    );
    assert_eq!(
        escape,
        nix::errno::Errno::EPERM as i32,
        "harness rejoined supervisor group"
    );
    drop(reader);
    tokio::time::sleep(Duration::from_millis(750)).await;
    assert!(
        !marker.exists(),
        "ordinary descendant survived group teardown"
    );
    h.close().await;
    drop(cleanup);
}

#[tokio::test]
async fn disconnect_terminates_its_background_process_group() {
    let marker = tempfile::tempdir().unwrap();
    let path = marker.path().join("survived");
    let script = format!("(sleep 0.5; touch '{}') & cat", path.display());
    let h = Harness::new(&script, 1, Duration::from_secs(2)).await;
    let mut socket = h.connect().await;
    socket.write_all(h.start("{}").as_bytes()).await.unwrap();
    socket.write_all(b"ready\n").await.unwrap();
    let mut echoed = [0_u8; 6];
    socket.read_exact(&mut echoed).await.unwrap();
    assert_eq!(&echoed, b"ready\n");
    drop(socket);
    tokio::time::sleep(Duration::from_millis(650)).await;
    assert!(!path.exists(), "descendant survived disconnect");
    h.close().await;
}

#[tokio::test]
async fn empty_home_uses_supervisor_fallback() {
    let h = Harness::new("printf %s \"$HOME\"", 1, Duration::from_secs(2)).await;
    let mut socket = h.connect().await;
    socket
        .write_all(h.start(r#"{"HOME":""}"#).as_bytes())
        .await
        .unwrap();
    assert_eq!(read_all(socket).await, "/sandbox-home");
    h.close().await;
}

#[tokio::test]
async fn normal_exit_closes_socket_before_group_kill_grace() {
    let marker = tempfile::tempdir().unwrap();
    let path = marker.path().join("survived");
    let script = format!("(sleep 0.8; touch '{}') & printf done", path.display());
    let h = Harness::with_options(
        &script,
        1,
        Duration::from_secs(3),
        Duration::from_millis(600),
        false,
    )
    .await;
    let mut socket = h.connect().await;
    let start = tokio::time::Instant::now();
    socket.write_all(h.start("{}").as_bytes()).await.unwrap();
    assert_eq!(read_all(socket).await, "done");
    assert!(
        start.elapsed() < Duration::from_millis(350),
        "EOF waited for group grace"
    );
    tokio::time::sleep(Duration::from_millis(850)).await;
    assert!(!path.exists(), "descendant survived grace cleanup");
    h.close().await;
}

#[tokio::test]
async fn closed_child_stdin_does_not_cut_off_later_stdout() {
    let h = Harness::new(
        "exec 0<&-; printf ready; sleep 0.1; printf done",
        1,
        Duration::from_secs(2),
    )
    .await;
    let mut socket = h.connect().await;
    socket.write_all(h.start("{}").as_bytes()).await.unwrap();
    let mut first = [0_u8; 5];
    socket.read_exact(&mut first).await.unwrap();
    assert_eq!(&first, b"ready");
    socket.write_all(b"ignored input\n").await.unwrap();
    assert_eq!(read_all(socket).await, "done");
    h.close().await;
}

#[tokio::test]
async fn rust_bridge_mode_reaches_downstream_agent() {
    let h = Harness::with_options(
        "printf %s \"$SANDBOX_BRIDGE_IMPL\"",
        1,
        Duration::from_secs(2),
        Duration::from_millis(30),
        true,
    )
    .await;
    let mut socket = h.connect().await;
    socket
        .write_all(h.start(r#"{"SANDBOX_BRIDGE_IMPL":"fake"}"#).as_bytes())
        .await
        .unwrap();
    assert_eq!(read_all(socket).await, "rust");
    h.close().await;
}

#[tokio::test]
async fn many_short_connections_leave_listener_responsive() {
    let h = Harness::new("printf ok", 4, Duration::from_secs(2)).await;
    for _ in 0..120 {
        let mut socket = h.connect().await;
        socket.write_all(h.start("{}").as_bytes()).await.unwrap();
        assert_eq!(read_all(socket).await, "ok");
    }
    h.close().await;
}

#[tokio::test]
async fn large_final_output_survives_slow_reader_after_leader_exit() {
    let _orphan_guard = orphan_test_lock().await;
    const BYTES: usize = 8 * 1024 * 1024;
    let h = Harness::with_options(
        "/usr/bin/head -c 8388608 /dev/zero",
        1,
        Duration::from_secs(10),
        Duration::from_millis(600),
        false,
    )
    .await;
    let mut socket = h.connect().await;
    socket.write_all(h.start("{}").as_bytes()).await.unwrap();
    tokio::time::sleep(Duration::from_millis(250)).await;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    let mut total = 0_usize;
    let mut chunk = [0_u8; 16 * 1024];
    loop {
        let count = tokio::time::timeout_at(deadline, socket.read(&mut chunk))
            .await
            .unwrap()
            .unwrap();
        if count == 0 {
            break;
        }
        assert!(chunk.iter().take(count).all(|byte| *byte == 0));
        total += count;
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
    assert_eq!(total, BYTES, "final ACP bytes were truncated");
    h.close().await;
}

#[tokio::test]
async fn stalled_final_output_resets_instead_of_clean_eof() {
    let _orphan_guard = orphan_test_lock().await;
    // The leader exits immediately; an uncooperative descendant keeps the
    // pipe busy. A client that never reads must get a reset on the bounded
    // post-exit write stall, not a successful EOF on a partial ACP stream.
    let h = Harness::with_options(
        "trap '' TERM; (head -c 67108864 /dev/zero) & exit 0",
        1,
        Duration::from_secs(10),
        Duration::from_millis(600),
        false,
    )
    .await;
    let mut socket = h.connect().await;
    socket.write_all(h.start("{}").as_bytes()).await.unwrap();
    // Wait past reaper grace (600ms) + OUTPUT_WRITE_STALL (2s) with startup headroom,
    // still well below max_wall (10s).
    tokio::time::sleep(Duration::from_secs(4)).await;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(4);
    let mut chunk = [0_u8; 16 * 1024];
    loop {
        match tokio::time::timeout_at(deadline, socket.read(&mut chunk))
            .await
            .expect("stalled connection did not close")
        {
            Ok(count) => assert_ne!(count, 0, "partial ACP output ended with clean EOF"),
            Err(error) => {
                assert!(
                    matches!(
                        error.kind(),
                        std::io::ErrorKind::ConnectionReset | std::io::ErrorKind::ConnectionAborted
                    ),
                    "unexpected read error: {error}"
                );
                break;
            }
        }
    }
    h.close().await;
}

// Tests that deliberately kill a session reaper (creating rootless orphans under the shared
// test-binary PID while inspecting post-exit drain behavior) serialize via this test-only lock
// so another test's orphan sweep cannot reap their orphan before their drain window ends.
static ORPHAN_TEST_LOCK: std::sync::OnceLock<tokio::sync::Mutex<()>> = std::sync::OnceLock::new();

async fn orphan_test_lock() -> tokio::sync::MutexGuard<'static, ()> {
    let guard = ORPHAN_TEST_LOCK
        .get_or_init(|| tokio::sync::Mutex::new(()))
        .lock()
        .await;
    code_sandbox_supervisor::wait_for_cleanup_idle().await;
    guard
}

fn pid_is_alive(pid: i32) -> bool {
    // Any /proc/<pid> entry — including zombies (state Z) — counts as alive so
    // tests prove descendants/orphans are both killed AND reaped (#4293 R66).
    std::path::Path::new(&format!("/proc/{pid}")).exists()
}

async fn wait_pid_dead(pid: i32, timeout: Duration) -> bool {
    let deadline = tokio::time::Instant::now() + timeout;
    while tokio::time::Instant::now() < deadline {
        if !pid_is_alive(pid) {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    !pid_is_alive(pid)
}

async fn read_pid_file(path: &std::path::Path) -> i32 {
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            if let Ok(raw) = std::fs::read_to_string(path) {
                if raw.ends_with('\n') {
                    if let Ok(pid) = raw.trim().parse::<i32>() {
                        if pid > 0 {
                            break pid;
                        }
                    }
                }
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("child did not publish its PID")
}

#[tokio::test]
async fn escaped_group_writer_cannot_extend_post_exit_drain_forever() {
    let _orphan_guard = orphan_test_lock().await;
    let marker = tempfile::tempdir().unwrap();
    let pid_file = marker.path().join("escaped-writer.pid");
    let cleanup = EscapedChildCleanup {
        pid_file: pid_file.clone(),
    };
    // Hostile leader spawns a continuous setsid writer holding stdout open and
    // SIGKILLs its own session reaper so the supervisor sees abnormal reaper exit
    // while stdout is still flooded: connection must RST (never clean EOF) AND
    // the supervisor orphan sweep must kill and reap the writer.
    let script = format!(
        r#"setsid /bin/sh -c 'echo $$ > "{0}"; exec yes "{0}"' & while [ ! -s "{0}" ]; do sleep 0.01; done; kill -9 "$PPID"; exit 0"#,
        pid_file.display()
    );
    let h = Harness::with_options(
        &script,
        1,
        Duration::from_millis(700),
        Duration::from_millis(50),
        false,
    )
    .await;
    let mut socket = h.connect().await;
    socket.write_all(h.start("{}").as_bytes()).await.unwrap();

    let pid = read_pid_file(&pid_file).await;

    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    let mut chunk = [0_u8; 16 * 1024];
    let mut bytes = 0_usize;
    loop {
        match tokio::time::timeout_at(deadline, socket.read(&mut chunk))
            .await
            .expect("continuous escaped writer held the connection indefinitely")
        {
            Ok(count) => {
                assert_ne!(count, 0, "truncated stream ended with clean EOF");
                bytes += count;
            }
            Err(error) => {
                assert!(
                    matches!(
                        error.kind(),
                        std::io::ErrorKind::ConnectionReset | std::io::ErrorKind::ConnectionAborted
                    ),
                    "unexpected read error: {error}"
                );
                break;
            }
        }
    }
    assert!(bytes > 0, "escaped writer produced no output");
    assert!(
        wait_pid_dead(pid, Duration::from_secs(2)).await,
        "setsid writer (pid {pid}) was not killed and reaped after RST"
    );
    h.close().await;
    drop(cleanup);
}

#[tokio::test]
async fn quiet_escaped_stdout_pipe_resets_before_grace() {
    let _orphan_guard = orphan_test_lock().await;
    let marker = tempfile::tempdir().unwrap();
    let pid_file = marker.path().join("quiet-escaped.pid");
    let cleanup = EscapedChildCleanup {
        pid_file: pid_file.clone(),
    };
    // Hostile leader leaves a quiet setsid descendant holding stdout open and
    // SIGKILLs its own session reaper: supervisor must RST on idle (< 500ms,
    // before the 600ms grace) rather than clean EOF, then kill and reap it.
    let script = format!(
        r#"setsid /bin/sh -c 'echo $$ > "{0}"; exec tail -f "{0}"' & while [ ! -s "{0}" ]; do sleep 0.01; done; kill -9 "$PPID"; exit 0"#,
        pid_file.display()
    );
    let h = Harness::with_options(
        &script,
        1,
        Duration::from_secs(3),
        Duration::from_millis(600),
        false,
    )
    .await;
    let mut socket = h.connect().await;
    let started = tokio::time::Instant::now();
    socket.write_all(h.start("{}").as_bytes()).await.unwrap();
    let pid = read_pid_file(&pid_file).await;
    let mut chunk = [0_u8; 1024];
    loop {
        match tokio::time::timeout(Duration::from_secs(1), socket.read(&mut chunk))
            .await
            .expect("quiet escaped pipe did not close promptly")
        {
            Ok(count) => assert_ne!(count, 0, "open stdout pipe ended with clean EOF"),
            Err(error) => {
                assert_eq!(error.kind(), std::io::ErrorKind::ConnectionReset);
                break;
            }
        }
    }
    assert!(
        started.elapsed() < Duration::from_millis(500),
        "quiet escaped pipe waited for group grace"
    );
    assert!(
        wait_pid_dead(pid, Duration::from_secs(2)).await,
        "setsid tail (pid {pid}) was not killed and reaped after RST"
    );
    h.close().await;
    drop(cleanup);
}

fn quiet_config(root: PathBuf) -> Config {
    Config {
        command: "/bin/sh".into(),
        session_helper: env!("CARGO_BIN_EXE_code-sandbox-session-exec").into(),
        args: Vec::new(),
        root,
        max_connections: 1,
        max_wall: Duration::from_secs(5),
        grace: Duration::ZERO,
        fallback_home: None,
        rust_bridge: false,
    }
}

#[tokio::test]
async fn already_stopped_server_does_not_start_accepting() {
    let root = tempfile::tempdir().unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let (_stop, rx) = watch::channel(true);
    tokio::time::timeout(
        Duration::from_secs(1),
        serve(listener, quiet_config(root.path().into()), rx),
    )
    .await
    .expect("already-stopped server ignored shutdown")
    .unwrap();
}

#[tokio::test]
async fn direct_invalid_deadlines_fail_before_accepting() {
    let root = tempfile::tempdir().unwrap();
    for (wall, grace) in [
        (Duration::ZERO, Duration::ZERO),
        (Duration::MAX, Duration::ZERO),
        (Duration::from_secs(1), Duration::MAX),
    ] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let (_stop, rx) = watch::channel(false);
        let mut config = quiet_config(root.path().into());
        config.max_wall = wall;
        config.grace = grace;
        let error = tokio::time::timeout(Duration::from_secs(1), serve(listener, config, rx))
            .await
            .expect("invalid direct configuration entered accept loop")
            .expect_err("invalid deadline accepted");
        assert_eq!(error.kind(), std::io::ErrorKind::InvalidInput);
    }
}

#[tokio::test]
async fn aborting_server_closes_io_held_by_an_escaped_writer() {
    let _orphan_guard = orphan_test_lock().await;
    let files = tempfile::tempdir().unwrap();
    let pid_file = files.path().join("cancel-escaped.pid");
    let _cleanup = EscapedChildCleanup {
        pid_file: pid_file.clone(),
    };
    let script_path = files.path().join("cancel-escaped.py");
    std::fs::write(
        &script_path,
        r#"import os, pathlib, sys, time
if os.fork() == 0:
    os.setsid()
    pathlib.Path(sys.argv[1]).write_text(str(os.getpid()))
    time.sleep(5)
    os._exit(0)
print('ready', flush=True)
time.sleep(5)
"#,
    )
    .unwrap();
    let script = format!(
        "exec /usr/bin/python3 '{}' '{}'",
        script_path.display(),
        pid_file.display()
    );
    let mut h = Harness::new(&script, 1, Duration::from_secs(10)).await;
    let mut socket = h.connect().await;
    socket.write_all(h.start("{}").as_bytes()).await.unwrap();
    let mut ready = [0u8; 6];
    tokio::time::timeout(Duration::from_secs(2), socket.read_exact(&mut ready))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(&ready, b"ready\n");
    let pid = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if let Ok(text) = std::fs::read_to_string(&pid_file) {
                if let Ok(pid) = text.trim().parse::<i32>() {
                    break pid;
                }
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("escaped writer did not publish its test-owned PID");
    let pid = nix::unistd::Pid::from_raw(pid);
    assert_eq!(nix::unistd::getsid(Some(pid)).unwrap(), pid);
    h.server.abort();
    assert!((&mut h.server).await.unwrap_err().is_cancelled());
    let mut rest = Vec::new();
    let closed =
        match tokio::time::timeout(Duration::from_secs(1), socket.read_to_end(&mut rest)).await {
            Ok(Ok(_)) => true,
            Ok(Err(error)) => matches!(
                error.kind(),
                std::io::ErrorKind::ConnectionReset | std::io::ErrorKind::ConnectionAborted
            ),
            Err(_) => false,
        };
    assert!(
        closed,
        "cancelled connection retained its socket/escaped stdout"
    );
    assert!(
        wait_pid_dead(pid.as_raw(), Duration::from_secs(2)).await,
        "cancelled connection leaked its setsid descendant"
    );
    code_sandbox_supervisor::wait_for_cleanup_idle().await;
}

#[tokio::test]
async fn disconnect_kills_setsid_sleep() {
    let files = tempfile::tempdir().unwrap();
    let pid_file = files.path().join("setsid-sleep.pid");
    let _cleanup = EscapedChildCleanup {
        pid_file: pid_file.clone(),
    };
    let script = format!(
        r#"setsid /bin/sh -c 'echo $$ > "{0}"; exec /bin/sleep 600' </dev/null >/dev/null 2>&1 & printf 'ready
'; exec /bin/sleep 600"#,
        pid_file.display()
    );
    let h = Harness::with_options(
        &script,
        1,
        Duration::from_secs(10),
        Duration::from_millis(80),
        false,
    )
    .await;
    let mut socket = h.connect().await;
    socket
        .write_all(h.start(r#"{"PATH":"/usr/bin:/bin"}"#).as_bytes())
        .await
        .unwrap();
    let mut ready = [0_u8; 6];
    tokio::time::timeout(Duration::from_secs(2), socket.read_exact(&mut ready))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        &ready,
        b"ready
"
    );
    let sleep_pid = read_pid_file(&pid_file).await;
    assert!(
        pid_is_alive(sleep_pid),
        "setsid sleep must be running before stop"
    );
    assert_eq!(
        nix::unistd::getsid(Some(nix::unistd::Pid::from_raw(sleep_pid)))
            .unwrap()
            .as_raw(),
        sleep_pid,
        "sleep must lead its own setsid session"
    );

    drop(socket);

    assert!(
        wait_pid_dead(sleep_pid, Duration::from_secs(3)).await,
        "setsid sleep (pid {sleep_pid}) survived task stop"
    );
    h.close().await;
}

#[tokio::test]
async fn disconnect_kills_double_fork_daemon() {
    let files = tempfile::tempdir().unwrap();
    let pid_file = files.path().join("daemon.pid");
    let py_path = files.path().join("double-fork.py");
    let _cleanup = EscapedChildCleanup {
        pid_file: pid_file.clone(),
    };
    std::fs::write(
        &py_path,
        r#"import os, pathlib, sys, time
pid_file = sys.argv[1]
if os.fork() == 0:
    os.setsid()
    if os.fork() == 0:
        devnull = os.open(os.devnull, os.O_RDWR)
        for fd in (0, 1, 2):
            os.dup2(devnull, fd)
        if devnull > 2:
            os.close(devnull)
        pathlib.Path(pid_file).write_text(f"{os.getpid()}\n")
        os.execv("/bin/sleep", ["/bin/sleep", "600"])
    os._exit(0)
print("ready", flush=True)
time.sleep(600)
"#,
    )
    .unwrap();
    let script = format!(
        "exec /usr/bin/python3 '{}' '{}'",
        py_path.display(),
        pid_file.display()
    );
    let h = Harness::with_options(
        &script,
        1,
        Duration::from_secs(10),
        Duration::from_millis(80),
        false,
    )
    .await;
    let mut socket = h.connect().await;
    socket.write_all(h.start("{}").as_bytes()).await.unwrap();
    let mut ready = [0_u8; 6];
    tokio::time::timeout(Duration::from_secs(2), socket.read_exact(&mut ready))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        &ready,
        b"ready
"
    );
    let daemon_pid = read_pid_file(&pid_file).await;
    assert!(
        pid_is_alive(daemon_pid),
        "double-forked daemon must be running before stop"
    );

    drop(socket);

    assert!(
        wait_pid_dead(daemon_pid, Duration::from_secs(3)).await,
        "double-forked daemon (pid {daemon_pid}) survived task stop"
    );
    h.close().await;
}

#[tokio::test]
async fn sigterm_ignoring_setsid_and_double_fork_killed_after_grace() {
    let files = tempfile::tempdir().unwrap();
    let s_file = files.path().join("ignore-setsid.pid");
    let d_file = files.path().join("ignore-daemon.pid");
    let survived = files.path().join("survived");
    let py_path = files.path().join("ignore-term.py");
    let _c1 = EscapedChildCleanup {
        pid_file: s_file.clone(),
    };
    let _c2 = EscapedChildCleanup {
        pid_file: d_file.clone(),
    };
    std::fs::write(
        &py_path,
        r#"import os, pathlib, signal, sys, time
s_file, d_file, marker = sys.argv[1], sys.argv[2], sys.argv[3]
if os.fork() == 0:
    os.setsid()
    signal.signal(signal.SIGTERM, signal.SIG_IGN)
    pathlib.Path(s_file).write_text(f"{os.getpid()}\n")
    time.sleep(0.5)
    pathlib.Path(marker).write_text("setsid")
    os._exit(0)
if os.fork() == 0:
    os.setsid()
    if os.fork() == 0:
        signal.signal(signal.SIGTERM, signal.SIG_IGN)
        pathlib.Path(d_file).write_text(f"{os.getpid()}\n")
        time.sleep(0.5)
        pathlib.Path(marker).write_text("daemon")
        os._exit(0)
    os._exit(0)
print("ready", flush=True)
time.sleep(600)
"#,
    )
    .unwrap();
    let script = format!(
        "exec /usr/bin/python3 '{}' '{}' '{}' '{}'",
        py_path.display(),
        s_file.display(),
        d_file.display(),
        survived.display()
    );
    let h = Harness::with_options(
        &script,
        1,
        Duration::from_secs(10),
        Duration::from_millis(60),
        false,
    )
    .await;
    let mut socket = h.connect().await;
    socket.write_all(h.start("{}").as_bytes()).await.unwrap();
    let mut ready = [0_u8; 6];
    tokio::time::timeout(Duration::from_secs(2), socket.read_exact(&mut ready))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        &ready,
        b"ready
"
    );
    let s_pid = read_pid_file(&s_file).await;
    let d_pid = read_pid_file(&d_file).await;
    assert!(pid_is_alive(s_pid) && pid_is_alive(d_pid));

    drop(socket);

    assert!(
        wait_pid_dead(s_pid, Duration::from_secs(3)).await,
        "SIGTERM-ignoring setsid child survived stop"
    );
    assert!(
        wait_pid_dead(d_pid, Duration::from_secs(3)).await,
        "SIGTERM-ignoring double-fork child survived stop"
    );
    tokio::time::sleep(Duration::from_millis(600)).await;
    assert!(!survived.exists(), "descendant wrote marker after stop");
    h.close().await;
}

#[tokio::test]
async fn concurrent_task_isolation_on_setsid_teardown() {
    let files = tempfile::tempdir().unwrap();
    let p1_file = files.path().join("t1.pid");
    let p2_file = files.path().join("t2.pid");
    let _c1 = EscapedChildCleanup {
        pid_file: p1_file.clone(),
    };
    let _c2 = EscapedChildCleanup {
        pid_file: p2_file.clone(),
    };
    let script = format!(
        r#"read tag; setsid /bin/sh -c 'echo $$ > "$1"; exec /bin/sleep 600' _ "{0}/$tag.pid" </dev/null >/dev/null 2>&1 & printf 'ok
'; exec /bin/sleep 600"#,
        files.path().display()
    );
    let h = Harness::with_options(
        &script,
        2,
        Duration::from_secs(10),
        Duration::from_millis(60),
        false,
    )
    .await;
    let mut s1 = h.connect().await;
    let mut s2 = h.connect().await;
    s1.write_all(
        (h.start(r#"{"PATH":"/usr/bin:/bin"}"#)
            + "t1
")
        .as_bytes(),
    )
    .await
    .unwrap();
    s2.write_all(
        (h.start(r#"{"PATH":"/usr/bin:/bin"}"#)
            + "t2
")
        .as_bytes(),
    )
    .await
    .unwrap();
    let mut ok = [0_u8; 3];
    tokio::time::timeout(Duration::from_secs(2), s1.read_exact(&mut ok))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        &ok,
        b"ok
"
    );
    tokio::time::timeout(Duration::from_secs(2), s2.read_exact(&mut ok))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        &ok,
        b"ok
"
    );
    let pid1 = read_pid_file(&p1_file).await;
    let pid2 = read_pid_file(&p2_file).await;
    assert!(pid_is_alive(pid1) && pid_is_alive(pid2));

    drop(s1);
    assert!(
        wait_pid_dead(pid1, Duration::from_secs(3)).await,
        "task 1 setsid sleep survived stop"
    );
    assert!(pid_is_alive(pid2), "task 2 setsid sleep must stay alive");

    drop(s2);
    assert!(
        wait_pid_dead(pid2, Duration::from_secs(3)).await,
        "task 2 setsid sleep survived stop"
    );
    h.close().await;
}

#[tokio::test]
async fn hostile_reaper_kill_swept_by_supervisor() {
    let _orphan_guard = orphan_test_lock().await;
    let files = tempfile::tempdir().unwrap();
    let p1_file = files.path().join("hostile.pid");
    let p2_file = files.path().join("sibling.pid");
    let py_path = files.path().join("hostile-kill.py");
    let _c1 = EscapedChildCleanup {
        pid_file: p1_file.clone(),
    };
    let _c2 = EscapedChildCleanup {
        pid_file: p2_file.clone(),
    };
    std::fs::write(
        &py_path,
        r#"import os, pathlib, signal, sys, time
mode = sys.stdin.readline().strip()
target = sys.argv[1] if mode == "hostile" else sys.argv[2]
if os.fork() == 0:
    os.setsid()
    devnull = os.open(os.devnull, os.O_RDWR)
    for fd in (0, 1, 2):
        os.dup2(devnull, fd)
    if devnull > 2:
        os.close(devnull)
    pathlib.Path(target).write_text(f"{os.getpid()}\n")
    os.execv("/bin/sleep", ["/bin/sleep", "600"])
while not pathlib.Path(target).exists():
    time.sleep(0.01)
print("ok", flush=True)
if mode == "hostile":
    # Hostile task attempts to escape by SIGKILLing its own per-session subreaper.
    os.kill(os.getppid(), signal.SIGKILL)
time.sleep(600)
"#,
    )
    .unwrap();
    let script = format!(
        "exec /usr/bin/python3 '{}' '{}' '{}'",
        py_path.display(),
        p1_file.display(),
        p2_file.display()
    );
    let h = Harness::with_options(
        &script,
        2,
        Duration::from_secs(10),
        Duration::from_millis(60),
        false,
    )
    .await;
    let mut sibling = h.connect().await;
    sibling
        .write_all(
            (h.start("{}")
                + "sibling
")
            .as_bytes(),
        )
        .await
        .unwrap();
    let mut ok = [0_u8; 3];
    tokio::time::timeout(Duration::from_secs(2), sibling.read_exact(&mut ok))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        &ok,
        b"ok
"
    );
    let sibling_pid = read_pid_file(&p2_file).await;
    assert!(pid_is_alive(sibling_pid));

    let mut hostile = h.connect().await;
    hostile
        .write_all(
            (h.start("{}")
                + "hostile
")
            .as_bytes(),
        )
        .await
        .unwrap();
    let hostile_pid = read_pid_file(&p1_file).await;

    assert!(
        wait_pid_dead(hostile_pid, Duration::from_secs(3)).await,
        "orphan after hostile reaper SIGKILL (pid {hostile_pid}) was not swept by supervisor"
    );
    assert!(
        pid_is_alive(sibling_pid),
        "healthy sibling task was harmed by orphan sweep"
    );
    drop(hostile);
    drop(sibling);
    assert!(wait_pid_dead(sibling_pid, Duration::from_secs(3)).await);
    h.close().await;
}

#[tokio::test]
async fn disconnect_kills_fork_relay() {
    let files = tempfile::tempdir().unwrap();
    let marker = format!("NOEVIA_RS_RELAY_{}", std::process::id());
    let py_path = files.path().join("relay.py");
    std::fs::write(
        &py_path,
        r#"import os, sys, time
tag = sys.argv[1]
if os.fork() == 0:
    os.setsid()
    for _ in range(10000):
        pid = os.fork()
        if pid > 0:
            os._exit(0)
        time.sleep(0.002)
    os._exit(0)
print("ready", flush=True)
time.sleep(600)
"#,
    )
    .unwrap();
    let script = format!("exec /usr/bin/python3 '{}' '{}'", py_path.display(), marker);
    let h = Harness::with_options(
        &script,
        1,
        Duration::from_secs(10),
        Duration::from_millis(40),
        false,
    )
    .await;
    let mut socket = h.connect().await;
    socket.write_all(h.start("{}").as_bytes()).await.unwrap();
    let mut ready = [0_u8; 6];
    tokio::time::timeout(Duration::from_secs(2), socket.read_exact(&mut ready))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        &ready,
        b"ready
"
    );

    let count_relay = || -> usize {
        let Ok(entries) = std::fs::read_dir("/proc") else {
            return 0;
        };
        entries
            .flatten()
            .filter(|e| {
                e.file_name()
                    .to_str()
                    .is_some_and(|n| n.bytes().all(|b| b.is_ascii_digit()))
            })
            .filter(|e| {
                std::fs::read(e.path().join("cmdline"))
                    .map(|raw| raw.windows(marker.len()).any(|w| w == marker.as_bytes()))
                    .unwrap_or(false)
            })
            .count()
    };
    assert!(count_relay() >= 1, "fork relay must be running before stop");

    drop(socket);

    let deadline = tokio::time::Instant::now() + Duration::from_secs(4);
    while tokio::time::Instant::now() < deadline && count_relay() > 0 {
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    assert_eq!(count_relay(), 0, "fork relay survived task stop");
    h.close().await;
}

#[tokio::test]
async fn disconnect_kills_more_than_batch_size_setsid_children() {
    // Spawns 75 setsid sleep children (exceeding PIDFD_BATCH_SIZE=64) and proves
    // batched pidfd_open kills and reaps every single one with zero zombies.
    let files = tempfile::tempdir().unwrap();
    let pids_file = files.path().join("batch75.pids");
    let py_path = files.path().join("spawn75.py");
    std::fs::write(
        &py_path,
        r#"import os, pathlib, sys, time
pids = []
for _ in range(75):
    pid = os.fork()
    if pid == 0:
        os.setsid()
        devnull = os.open(os.devnull, os.O_RDWR)
        for fd in (0, 1, 2):
            os.dup2(devnull, fd)
        if devnull > 2:
            os.close(devnull)
        os.execv("/bin/sleep", ["/bin/sleep", "600"])
    pids.append(str(pid))
pathlib.Path(sys.argv[1]).write_text("\n".join(pids) + "\n")
print("ready", flush=True)
time.sleep(600)
"#,
    )
    .unwrap();
    let script = format!(
        "exec /usr/bin/python3 '{}' '{}'",
        py_path.display(),
        pids_file.display()
    );
    let h = Harness::with_options(
        &script,
        1,
        Duration::from_secs(10),
        Duration::from_millis(50),
        false,
    )
    .await;
    let mut socket = h.connect().await;
    socket.write_all(h.start("{}").as_bytes()).await.unwrap();
    let mut ready = [0u8; 6];
    tokio::time::timeout(Duration::from_secs(5), socket.read_exact(&mut ready))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(&ready, b"ready\n");

    let pids: Vec<i32> = std::fs::read_to_string(&pids_file)
        .unwrap()
        .lines()
        .filter_map(|line| line.trim().parse::<i32>().ok())
        .collect();
    assert_eq!(pids.len(), 75, "expected 75 spawned setsid PIDs");

    drop(socket);

    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while tokio::time::Instant::now() < deadline && pids.iter().any(|&p| pid_is_alive(p)) {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let survivors: Vec<i32> = pids.into_iter().filter(|&p| pid_is_alive(p)).collect();
    for &p in &survivors {
        let _ = nix::sys::signal::kill(
            nix::unistd::Pid::from_raw(p),
            nix::sys::signal::Signal::SIGKILL,
        );
    }
    assert!(
        survivors.is_empty(),
        "batched pidfd teardown leaked setsid children: {survivors:?}"
    );
    h.close().await;
}

#[tokio::test]
async fn concurrent_hostile_reaper_kills_both_swept_cleanly() {
    let _orphan_guard = orphan_test_lock().await;
    let files = tempfile::tempdir().unwrap();
    let p1_file = files.path().join("hostile1.pid");
    let p2_file = files.path().join("hostile2.pid");
    let py_path = files.path().join("hostile-pair.py");
    let _c1 = EscapedChildCleanup {
        pid_file: p1_file.clone(),
    };
    let _c2 = EscapedChildCleanup {
        pid_file: p2_file.clone(),
    };
    std::fs::write(
        &py_path,
        r#"import os, pathlib, signal, sys, time
out = sys.argv[1] if sys.stdin.readline().strip() == "1" else sys.argv[2]
if os.fork() == 0:
    os.setsid()
    if os.fork() == 0:
        devnull = os.open(os.devnull, os.O_RDWR)
        for fd in (0, 1, 2):
            os.dup2(devnull, fd)
        if devnull > 2:
            os.close(devnull)
        pathlib.Path(out).write_text(f"{os.getpid()}\n")
        os.execv("/bin/sleep", ["/bin/sleep", "600"])
    os._exit(0)
while not pathlib.Path(out).exists():
    time.sleep(0.01)
print("ok", flush=True)
os.kill(os.getppid(), signal.SIGKILL)
time.sleep(600)
"#,
    )
    .unwrap();
    let script = format!(
        "exec /usr/bin/python3 '{}' '{}' '{}'",
        py_path.display(),
        p1_file.display(),
        p2_file.display()
    );
    let h = Harness::with_options(
        &script,
        2,
        Duration::from_secs(10),
        Duration::from_millis(50),
        false,
    )
    .await;
    let mut s1 = h.connect().await;
    let mut s2 = h.connect().await;
    s1.write_all(format!("{}1\n", h.start("{}")).as_bytes())
        .await
        .unwrap();
    s2.write_all(format!("{}2\n", h.start("{}")).as_bytes())
        .await
        .unwrap();

    let pid1 = read_pid_file(&p1_file).await;
    let pid2 = read_pid_file(&p2_file).await;
    assert!(
        wait_pid_dead(pid1, Duration::from_secs(4)).await,
        "hostile task 1 orphan (pid {pid1}) survived coalesced sweep"
    );
    assert!(
        wait_pid_dead(pid2, Duration::from_secs(4)).await,
        "hostile task 2 orphan (pid {pid2}) survived coalesced sweep"
    );
    drop(s1);
    drop(s2);
    h.close().await;
}

#[tokio::test]
async fn rlimit_nofile_32_kills_all_escaped_setsid_sigterm_ignoring_orphans_without_killpg_rescue()
{
    let _orphan_guard = orphan_test_lock().await;
    // Runs code-sandbox-session-exec DIRECTLY (no supervisor fallback rescue) under RLIMIT_NOFILE=32
    // while the harness spawns 35 SIGTERM-ignoring setsid children (> 32 FDs) and exits cleanly
    // immediately (no killpg rescue). Asserts exit code 0 (no SIGABRT) and all 35 orphans dead & reaped.
    let files = tempfile::tempdir().unwrap();
    let pids_file = files.path().join("escaped35.pids");
    let spawner_py = files.path().join("spawn35-escaped.py");
    std::fs::write(
        &spawner_py,
        r#"import os, pathlib, signal, sys
pids = []
for _ in range(35):
    pid = os.fork()
    if pid == 0:
        signal.signal(signal.SIGTERM, signal.SIG_IGN)
        os.setsid()
        devnull = os.open(os.devnull, os.O_RDWR)
        for fd in (0, 1, 2):
            os.dup2(devnull, fd)
        if devnull > 2:
            os.close(devnull)
        os.execv("/bin/sleep", ["/bin/sleep", "600"])
    pids.append(str(pid))
pathlib.Path(sys.argv[1]).write_text("\n".join(pids) + "\n")
print("ready", flush=True)
os._exit(0)
"#,
    )
    .unwrap();

    let wrapper = files.path().join("rlimit32-session-exec");
    let real_helper = env!("CARGO_BIN_EXE_code-sandbox-session-exec");
    write_program(
        &wrapper,
        format!(
            "#!/usr/bin/python3 -IS\nimport os, resource, sys\nresource.setrlimit(resource.RLIMIT_NOFILE, (32, 32))\nos.execv({real_helper:?}, [{real_helper:?}] + sys.argv[1:])\n"
        ),
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&wrapper, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    let mut child = tokio::process::Command::new(&wrapper)
        .args([
            "--grace-ms",
            "40",
            "--",
            "/usr/bin/python3",
            spawner_py.to_str().unwrap(),
            pids_file.to_str().unwrap(),
        ])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();

    let mut stdin = child.stdin.take().unwrap();
    let mut stdout = child.stdout.take().unwrap();

    let mut marker = [0_u8; 21];
    tokio::time::timeout(Duration::from_secs(5), stdout.read_exact(&mut marker))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(&marker, b"NOEVIA-SESSION-READY\n");
    stdin.write_all(b"R").await.unwrap();

    let mut ready = [0_u8; 6];
    tokio::time::timeout(Duration::from_secs(5), stdout.read_exact(&mut ready))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(&ready, b"ready\n");

    let pids: Vec<i32> = std::fs::read_to_string(&pids_file)
        .unwrap()
        .lines()
        .filter_map(|line| line.trim().parse::<i32>().ok())
        .collect();
    assert_eq!(pids.len(), 35, "expected 35 escaped setsid PIDs");

    let status = tokio::time::timeout(Duration::from_secs(5), child.wait())
        .await
        .expect("code-sandbox-session-exec hung under RLIMIT_NOFILE=32")
        .unwrap();
    let survivors: Vec<i32> = pids.into_iter().filter(|&p| pid_is_alive(p)).collect();
    for &p in &survivors {
        let _ = nix::sys::signal::kill(
            nix::unistd::Pid::from_raw(p),
            nix::sys::signal::Signal::SIGKILL,
        );
    }
    assert!(
        status.success(),
        "code-sandbox-session-exec must exit cleanly (0) without SIGABRT under RLIMIT_NOFILE=32, got {status:?}"
    );
    assert!(
        survivors.is_empty(),
        "RLIMIT_NOFILE=32 escaped setsid teardown leaked children: {survivors:?}"
    );
}
