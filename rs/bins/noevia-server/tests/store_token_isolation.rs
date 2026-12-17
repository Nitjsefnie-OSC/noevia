//! End-to-end Linux secret isolation test for sbstndalton/noevia#4174.
//!
//! Starts the real `noevia-server` binary with the project store secret handed over an inherited
//! kernel pipe (`NOEVIA_PROJECT_STORE_TOKEN_FD`), verifies:
//!   1. `noevia-server` boots and opens its internal store listener authenticated by the FD secret.
//!   2. `/proc/<server_pid>/environ` contains ZERO bytes of the store secret.
//!   3. `/proc/<server_pid>/fd/<raw_fd>` is CLOSED after startup (never lingers for children).
//!   4. Spawning `noevia-server` with `CODE_HARNESS_COMMAND` (without `CODE_HARNESS_ENDPOINT`)
//!      alongside a store secret is refused with exit code 2.

use std::fs::File;
use std::io::Write;
use std::os::fd::{AsRawFd, OwnedFd};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use nix::fcntl::{fcntl, FcntlArg, FdFlag};
use nix::unistd::pipe;

const SECRET: &str = "a1b2c3d4e5f60718293a4b5c6d7e8f90a1b2c3d4e5f60718293a4b5c6d7e8f90";
const START_ID: &str = "0123456789abcdef0123456789abcdef";

fn open_secret_pipe(secret: &str) -> OwnedFd {
    let (r_fd, w_fd) = pipe().unwrap_or_else(|e| unreachable!("{e}"));
    {
        let mut w = File::from(w_fd);
        w.write_all(secret.as_bytes())
            .unwrap_or_else(|e| unreachable!("{e}"));
    }
    fcntl(&r_fd, FcntlArg::F_SETFD(FdFlag::empty())).unwrap_or_else(|e| unreachable!("{e}"));
    r_fd
}

fn free_port() -> u16 {
    let listener =
        std::net::TcpListener::bind("127.0.0.1:0").unwrap_or_else(|e| unreachable!("{e}"));
    listener
        .local_addr()
        .unwrap_or_else(|e| unreachable!("{e}"))
        .port()
}

#[test]
fn server_reads_store_secret_from_fd_closes_it_and_leaves_proc_environ_clean() {
    let dir = tempfile::tempdir().unwrap_or_else(|e| unreachable!("{e}"));
    let data_dir = dir.path().join("data");
    std::fs::create_dir_all(&data_dir).unwrap_or_else(|e| unreachable!("{e}"));

    // Bootstrap schema and secrets.key via the binary's own CLI helpers.
    for flag in ["--ensure-schema", "--ensure-secrets-key"] {
        let status = Command::new(env!("CARGO_BIN_EXE_noevia-server"))
            .arg(flag)
            .env_clear()
            .env("UI_DATA_DIR", &data_dir)
            .status()
            .unwrap_or_else(|e| unreachable!("{e}"));
        assert!(status.success(), "{flag} failed: {status}");
    }

    let ui_port = free_port();
    let store_port = free_port();
    let legacy_port = free_port();

    let secret_fd = open_secret_pipe(SECRET);
    let raw_fd = secret_fd.as_raw_fd();

    let mut child = Command::new(env!("CARGO_BIN_EXE_noevia-server"))
        .env_clear()
        .env("UI_HOST", "127.0.0.1")
        .env("UI_PORT", ui_port.to_string())
        .env("UI_DATA_DIR", &data_dir)
        .env(
            "NOEVIA_LEGACY_UPSTREAM",
            format!("http://127.0.0.1:{legacy_port}"),
        )
        .env("NOEVIA_PROJECT_STORE_PORT", store_port.to_string())
        .env("NOEVIA_PROJECT_STORE_TOKEN_FD", raw_fd.to_string())
        .env("NOEVIA_START_ID", START_ID)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap_or_else(|e| unreachable!("{e}"));
    // Close our parent copy right after spawn, exactly as web-supervisor does.
    drop(secret_fd);

    let pid = child.id();
    // Wait until the internal project-store listener accepts TCP connections.
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut ready = false;
    while Instant::now() < deadline {
        if let Ok(Some(status)) = child.try_wait() {
            let out = child
                .wait_with_output()
                .unwrap_or_else(|e| unreachable!("{e}"));
            unreachable!(
                "noevia-server exited early ({status}): {}",
                String::from_utf8_lossy(&out.stderr)
            );
        }
        if std::net::TcpStream::connect(("127.0.0.1", store_port)).is_ok() {
            ready = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(
        ready,
        "project store listener on 127.0.0.1:{store_port} did not open in time"
    );

    // 1. Verify PR_SET_DUMPABLE=0 + RLIMIT_CORE=0 and /proc/<pid> isolation.
    #[cfg(target_os = "linux")]
    {
        // /proc/<pid>/limits is world-readable even with PR_SET_DUMPABLE=0: verify RLIMIT_CORE is 0/0.
        let limits = std::fs::read_to_string(format!("/proc/{pid}/limits"))
            .unwrap_or_else(|e| unreachable!("read /proc/{pid}/limits: {e}"));
        let core_line = limits
            .lines()
            .find(|l| l.starts_with("Max core file size"))
            .unwrap_or_else(|| {
                unreachable!("missing Max core file size in /proc/{pid}/limits:\n{limits}")
            });
        let core_fields: Vec<&str> = core_line
            .strip_prefix("Max core file size")
            .unwrap_or("")
            .split_whitespace()
            .collect();
        assert!(
            core_fields.first() == Some(&"0") && core_fields.get(1) == Some(&"0"),
            "expected RLIMIT_CORE soft=0 hard=0, got: {core_line}"
        );

        if rustix::process::getuid().as_raw() != 0 {
            // Non-root same-UID process: PR_SET_DUMPABLE=0 makes /proc/<pid>/{mem,environ,fd}
            // owned by root:root, so every read must fail with PermissionDenied (EACCES).
            for entry in ["mem", "environ"] {
                let err = std::fs::File::open(format!("/proc/{pid}/{entry}"))
                    .err()
                    .unwrap_or_else(|| {
                        unreachable!(
                            "same-UID open of /proc/{pid}/{entry} succeeded despite PR_SET_DUMPABLE=0"
                        )
                    });
                assert_eq!(
                    err.kind(),
                    std::io::ErrorKind::PermissionDenied,
                    "expected PermissionDenied on /proc/{pid}/{entry}, got {err}"
                );
            }
            let fd_err = std::fs::read_dir(format!("/proc/{pid}/fd"))
                .err()
                .unwrap_or_else(|| {
                    unreachable!(
                        "same-UID read_dir of /proc/{pid}/fd succeeded despite PR_SET_DUMPABLE=0"
                    )
                });
            assert_eq!(
                fd_err.kind(),
                std::io::ErrorKind::PermissionDenied,
                "expected PermissionDenied on /proc/{pid}/fd, got {fd_err}"
            );
        } else {
            // Running as root (CAP_SYS_PTRACE bypasses PR_SET_DUMPABLE=0 on procfs):
            // still assert /proc/<pid>/environ has zero secret bytes and the pipe fd is closed.
            let environ = std::fs::read(format!("/proc/{pid}/environ"))
                .unwrap_or_else(|e| unreachable!("read /proc/{pid}/environ: {e}"));
            let env_text = String::from_utf8_lossy(&environ);
            assert!(
                env_text.contains(&format!("NOEVIA_PROJECT_STORE_PORT={store_port}")),
                "/proc/{pid}/environ must contain known sentinel var"
            );
            assert!(
                !env_text.contains(SECRET),
                "store secret must never appear in /proc/{pid}/environ"
            );
            assert!(
                !env_text.contains("NOEVIA_PROJECT_STORE_TOKEN="),
                "NOEVIA_PROJECT_STORE_TOKEN env var must be absent from /proc/{pid}/environ"
            );
            let fd_entry = std::path::PathBuf::from(format!("/proc/{pid}/fd/{raw_fd}"));
            if let Ok(target) = std::fs::read_link(&fd_entry) {
                let target_str = target.to_string_lossy();
                assert!(
                    !target_str.starts_with("pipe:"),
                    "inherited store secret pipe fd {raw_fd} must be closed, found {target_str}"
                );
            }
        }
    }

    // 3. Verify the store listener actually authenticates using the FD-delivered secret
    // (rejects wrong token with 403, accepts real token with non-403).
    let req_wrong = format!(
        "POST /v1/read HTTP/1.1\r\nHost: 127.0.0.1:{store_port}\r\nContent-Type: application/json\r\nContent-Length: 2\r\nx-noevia-store-token: wrong-token\r\nConnection: close\r\n\r\n{{}}"
    );
    let mut s1 = std::net::TcpStream::connect(("127.0.0.1", store_port))
        .unwrap_or_else(|e| unreachable!("{e}"));
    s1.write_all(req_wrong.as_bytes())
        .unwrap_or_else(|e| unreachable!("{e}"));
    let mut r1 = String::new();
    std::io::Read::read_to_string(&mut s1, &mut r1).unwrap_or_else(|e| unreachable!("{e}"));
    assert!(
        r1.starts_with("HTTP/1.1 403") || r1.starts_with("HTTP/1.1 401"),
        "wrong token must be rejected: {r1}"
    );

    let req_ok = format!(
        "POST /v1/read HTTP/1.1\r\nHost: 127.0.0.1:{store_port}\r\nContent-Type: application/json\r\nContent-Length: 2\r\nx-noevia-store-token: {SECRET}\r\nConnection: close\r\n\r\n{{}}"
    );
    let mut s2 = std::net::TcpStream::connect(("127.0.0.1", store_port))
        .unwrap_or_else(|e| unreachable!("{e}"));
    s2.write_all(req_ok.as_bytes())
        .unwrap_or_else(|e| unreachable!("{e}"));
    let mut r2 = String::new();
    std::io::Read::read_to_string(&mut s2, &mut r2).unwrap_or_else(|e| unreachable!("{e}"));
    assert!(
        !r2.starts_with("HTTP/1.1 403")
            && !r2.starts_with("HTTP/1.1 401")
            && r2.starts_with("HTTP/1.1 "),
        "FD-delivered store secret must authenticate store requests: {r2}"
    );

    let _ = child.kill();
    let _ = child.wait();
}

#[test]
fn server_refuses_code_spawn_mode_when_store_secret_exists() {
    let dir = tempfile::tempdir().unwrap_or_else(|e| unreachable!("{e}"));
    let data_dir = dir.path().join("data");
    std::fs::create_dir_all(&data_dir).unwrap_or_else(|e| unreachable!("{e}"));
    let secret_fd = open_secret_pipe(SECRET);
    let raw_fd = secret_fd.as_raw_fd();

    let out = Command::new(env!("CARGO_BIN_EXE_noevia-server"))
        .env_clear()
        .env("UI_HOST", "127.0.0.1")
        .env("UI_PORT", free_port().to_string())
        .env("UI_DATA_DIR", &data_dir)
        .env(
            "NOEVIA_LEGACY_UPSTREAM",
            format!("http://127.0.0.1:{}", free_port()),
        )
        .env("NOEVIA_PROJECT_STORE_PORT", free_port().to_string())
        .env("NOEVIA_PROJECT_STORE_TOKEN_FD", raw_fd.to_string())
        .env("NOEVIA_START_ID", START_ID)
        .env("CODE_HARNESS_COMMAND", "opencode")
        .stdin(Stdio::null())
        .output()
        .unwrap_or_else(|e| unreachable!("{e}"));
    drop(secret_fd);

    assert_eq!(out.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("CODE_HARNESS_ENDPOINT"), "{stderr}");
    assert!(
        stderr.contains("NOEVIA_ALLOW_UNSAFE_CODE_SPAWN=1"),
        "{stderr}"
    );
}

#[test]
fn budget_watch_core_bridge_receives_fd_delivered_store_secret() {
    use std::io::Read;

    let dir = tempfile::tempdir().unwrap_or_else(|e| unreachable!("{e}"));
    let data_dir = dir.path().join("data");
    std::fs::create_dir_all(&data_dir).unwrap_or_else(|e| unreachable!("{e}"));
    for flag in ["--ensure-schema", "--ensure-secrets-key"] {
        let status = Command::new(env!("CARGO_BIN_EXE_noevia-server"))
            .arg(flag)
            .env_clear()
            .env("UI_DATA_DIR", &data_dir)
            .status()
            .unwrap_or_else(|e| unreachable!("{e}"));
        assert!(status.success(), "{flag} failed: {status}");
    }

    // Synthetic Core listener on NOEVIA_LEGACY_UPSTREAM: captures the first /internal/models/facts
    // call from budget_watch's NodeBridge and verifies it carries x-noevia-store-token: <SECRET>.
    let core_listener =
        std::net::TcpListener::bind("127.0.0.1:0").unwrap_or_else(|e| unreachable!("{e}"));
    let legacy_port = core_listener
        .local_addr()
        .unwrap_or_else(|e| unreachable!("{e}"))
        .port();
    core_listener
        .set_nonblocking(true)
        .unwrap_or_else(|e| unreachable!("{e}"));

    // Synthetic llama.cpp router listener (only needs a reachable URL so maint.router is Some).
    let router_listener =
        std::net::TcpListener::bind("127.0.0.1:0").unwrap_or_else(|e| unreachable!("{e}"));
    let router_port = router_listener
        .local_addr()
        .unwrap_or_else(|e| unreachable!("{e}"))
        .port();

    let ui_port = free_port();
    let store_port = free_port();
    let secret_fd = open_secret_pipe(SECRET);
    let raw_fd = secret_fd.as_raw_fd();

    let mut child = Command::new(env!("CARGO_BIN_EXE_noevia-server"))
        .env_clear()
        .env("UI_HOST", "127.0.0.1")
        .env("UI_PORT", ui_port.to_string())
        .env("UI_DATA_DIR", &data_dir)
        .env(
            "NOEVIA_LEGACY_UPSTREAM",
            format!("http://127.0.0.1:{legacy_port}"),
        )
        .env("NOEVIA_PROJECT_STORE_PORT", store_port.to_string())
        .env("NOEVIA_PROJECT_STORE_TOKEN_FD", raw_fd.to_string())
        .env("NOEVIA_START_ID", START_ID)
        .env("MODEL_MANAGER_KIND", "llamacpp")
        .env(
            "INFERENCE_BASE_URL",
            format!("http://127.0.0.1:{router_port}"),
        )
        .env("INFERENCE_BUDGET_WATCH", "1")
        .env("INFERENCE_BUDGET_WATCH_INTERVAL_MS", "2000")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap_or_else(|e| unreachable!("{e}"));
    drop(secret_fd);

    let deadline = Instant::now() + Duration::from_secs(10);
    let mut captured_facts_req: Option<String> = None;
    while Instant::now() < deadline {
        if let Ok(Some(status)) = child.try_wait() {
            let out = child
                .wait_with_output()
                .unwrap_or_else(|e| unreachable!("{e}"));
            unreachable!(
                "noevia-server exited early ({status}): {}",
                String::from_utf8_lossy(&out.stderr)
            );
        }
        match core_listener.accept() {
            Ok((mut stream, _)) => {
                let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                let mut buf = [0u8; 4096];
                let n = stream.read(&mut buf).unwrap_or(0);
                let req = String::from_utf8_lossy(buf.get(..n).unwrap_or(&[])).into_owned();
                let resp = "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 14\r\nConnection: close\r\n\r\n{\"budget\":64}\n";
                let _ = stream.write_all(resp.as_bytes());
                if req.starts_with("POST /internal/models/facts ") {
                    captured_facts_req = Some(req);
                    break;
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(50));
            }
            Err(e) => unreachable!("core_listener accept: {e}"),
        }
    }

    let _ = child.kill();
    let _ = child.wait();
    drop(router_listener);

    let req = captured_facts_req.unwrap_or_else(|| {
        unreachable!("budget_watch did not call POST /internal/models/facts within 10 s")
    });
    let lower = req.to_ascii_lowercase();
    assert!(
        lower.contains(&format!("x-noevia-store-token: {SECRET}")),
        "budget_watch Core bridge request must carry the FD-delivered store secret:\n{req}"
    );
}

#[test]
fn harden_process_memory_sets_not_dumpable_and_zero_core_rlimit() {
    // Verify the hardening helper directly: sets RLIMIT_CORE=(0,0) and PR_SET_DUMPABLE=0,
    // and verify opening our own /proc/self/fd still succeeds afterwards (for FD token handoff).
    noevia_server::store_token::harden_process_memory()
        .unwrap_or_else(|e| unreachable!("harden_process_memory failed: {e}"));

    #[cfg(unix)]
    {
        let lim = rustix::process::getrlimit(rustix::process::Resource::Core);
        assert_eq!(lim.current, Some(0), "RLIMIT_CORE soft must be 0");
        assert_eq!(lim.maximum, Some(0), "RLIMIT_CORE hard must be 0");
    }
    #[cfg(target_os = "linux")]
    {
        let behavior = rustix::process::dumpable_behavior()
            .unwrap_or_else(|e| unreachable!("dumpable_behavior: {e}"));
        assert_eq!(
            behavior,
            rustix::process::DumpableBehavior::NotDumpable,
            "PR_GET_DUMPABLE must report NotDumpable (0)"
        );
        // Confirm FD-based store token handoff still works after PR_SET_DUMPABLE=0.
        let r_fd = open_secret_pipe(SECRET);
        let raw = std::os::fd::IntoRawFd::into_raw_fd(r_fd);
        let got = noevia_server::store_token::read_token_from_fd(&raw.to_string())
            .unwrap_or_else(|e| unreachable!("read_token_from_fd after PR_SET_DUMPABLE=0: {e}"));
        assert_eq!(got.as_str(), SECRET);
    }
}
