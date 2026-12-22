//! End-to-end tests exercising the real compiled `noevia-inference-gate` binary startup path
//! (`main.rs` -> `env::from_env_os` -> `stderr` / exit code `2` / `gate.start` stdout JSON).
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::io::{BufRead, BufReader, Read};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const BIN: &str = env!("CARGO_BIN_EXE_noevia-inference-gate");
const STRICT_FLAGS: &[&str] = &[
    "INFERENCE_GATE_EMIT_NO_PERSIST",
    "INFERENCE_GATE_LANE_SLOT_AFFINITY",
    "INFERENCE_GATE_RESERVE_USER_SLOT",
    "INFERENCE_GATE_LOG_CACHE_STATS",
];

fn base_cmd() -> Command {
    let mut cmd = Command::new(BIN);
    cmd.env_clear();
    cmd.env("GATE_UPSTREAM", "http://127.0.0.1:1");
    cmd.env("GATE_LISTEN", "127.0.0.1:0");
    cmd
}

fn run_with_timeout(mut cmd: Command, limit: Duration) -> (Option<i32>, Vec<u8>, Vec<u8>) {
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = cmd.spawn().unwrap();
    let mut stdout = child.stdout.take().unwrap();
    let mut stderr = child.stderr.take().unwrap();
    let out_t = std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = stdout.read_to_end(&mut buf);
        buf
    });
    let err_t = std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = stderr.read_to_end(&mut buf);
        buf
    });
    let deadline = Instant::now() + limit;
    let status = loop {
        if let Some(st) = child.try_wait().unwrap() {
            break Some(st.code());
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            break None;
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    let out = out_t.join().unwrap_or_default();
    let err = err_t.join().unwrap_or_default();
    let code = status
        .expect("binary did not exit before timeout (may have booted instead of failing closed)");
    (code, out, err)
}

#[test]
fn real_binary_exits_2_with_content_free_stderr_for_invalid_strict_flags() {
    let ansi_newline = "\x1b[31m1\nnoevia-inference-gate: injected\r\n";
    let cases: &[(&str, &str)] = &[
        ("true", "legacy_truthy"),
        ("false", "legacy_falsy"),
        ("1 ", "whitespace"),
        (" 1", "whitespace"),
        ("1\r", "whitespace"),
        ("maybe", "invalid"),
        ("\x1b[31msecret-canary\x07!", "invalid"),
        (ansi_newline, "whitespace"),
    ];
    for flag in STRICT_FLAGS {
        for &(raw, reason) in cases {
            let mut cmd = base_cmd();
            cmd.env(flag, raw);
            let (code, stdout, stderr_bytes) = run_with_timeout(cmd, Duration::from_secs(5));
            assert_eq!(code, Some(2), "{flag}={raw:?}");
            assert!(
                stdout.is_empty(),
                "{flag}={raw:?} stdout={:?}",
                String::from_utf8_lossy(&stdout)
            );
            let stderr = String::from_utf8(stderr_bytes).unwrap();
            let want = format!(
                "noevia-inference-gate: flag_invalid flag={flag} reason={reason} len={}\n",
                raw.len()
            );
            assert_eq!(stderr, want, "{flag}={raw:?}");
            assert!(!stderr.contains("secret-canary"));
            assert!(!stderr.contains("injected"));
            assert!(!stderr.trim_end_matches('\n').chars().any(char::is_control));
        }
    }
}

#[cfg(unix)]
#[test]
fn real_binary_exits_2_with_non_utf8_reason_for_raw_bytes() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;
    for flag in STRICT_FLAGS {
        for bytes in [b"\xff1".as_slice(), b"1\xff".as_slice()] {
            let mut cmd = base_cmd();
            cmd.env(flag, OsStr::from_bytes(bytes));
            let (code, stdout, stderr_bytes) = run_with_timeout(cmd, Duration::from_secs(5));
            assert_eq!(code, Some(2), "{flag}={bytes:?}");
            assert!(stdout.is_empty());
            let stderr = String::from_utf8(stderr_bytes).unwrap();
            let want = format!(
                "noevia-inference-gate: flag_invalid flag={flag} reason=non_utf8 len={}\n",
                bytes.len()
            );
            assert_eq!(stderr, want, "{flag}={bytes:?}");
        }
    }
}

fn spawn_until_gate_start(mut cmd: Command) -> (serde_json::Value, String) {
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = cmd.spawn().unwrap();
    let stdout = child.stdout.take().unwrap();
    let stderr = child.stderr.take().unwrap();

    let (tx, rx) = std::sync::mpsc::channel();
    let stdout_thread = std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines() {
            let Ok(line) = line else { break };
            if let Ok(val) = serde_json::from_str::<serde_json::Value>(&line) {
                if val.get("event").and_then(|v| v.as_str()) == Some("gate.start") {
                    let _ = tx.send(val);
                    return;
                }
            }
        }
    });

    let err_thread = std::thread::spawn(move || {
        let mut buf = String::new();
        for line in BufReader::new(stderr).lines() {
            let Ok(line) = line else { break };
            buf.push_str(&line);
            buf.push('\n');
            if line.starts_with("noevia-inference-gate: routes ") {
                break;
            }
        }
        buf
    });

    let deadline = Instant::now() + Duration::from_secs(10);
    let start = rx.recv_timeout(deadline.saturating_duration_since(Instant::now()));
    let _ = child.kill();
    let _ = child.wait();
    let stderr_text = err_thread.join().unwrap_or_default();
    let _ = stdout_thread.join();
    (start.expect("expected gate.start JSON line"), stderr_text)
}

#[test]
fn real_binary_logs_all_strict_flags_on_gate_start_and_warns_ignored_map() {
    // 1. All strict flags OFF (unset) + map configured => ignored-map line, no raw leak,
    //    and gate.start contains every strict flag set to false.
    let mut cmd = base_cmd();
    cmd.env("INFERENCE_GATE_LANE_SLOT_MAP", "secret-map-canary=0");
    let (start_off, stderr_off) = spawn_until_gate_start(cmd);
    assert!(
        stderr_off.contains("noevia-inference-gate: lane_slot_map_ignored_affinity_off\n"),
        "stderr={stderr_off:?}"
    );
    assert!(!stderr_off.contains("secret-map-canary"));
    for k in [
        "reserve_user_slot",
        "lane_slot_affinity",
        "log_cache_stats",
        "emit_no_persist",
    ] {
        assert_eq!(
            start_off.get(k),
            Some(&serde_json::json!(false)),
            "gate.start must always include {k}=false: {start_off}"
        );
    }
    assert_eq!(
        start_off.get("lane_slot_map_entries"),
        Some(&serde_json::json!(2)),
        "{start_off}"
    );
    assert_eq!(
        start_off.get("eof_watch_ms"),
        Some(&serde_json::json!(0)),
        "{start_off}"
    );

    // 2. All strict flags ON + valid map => NO ignored-map line, all strict flags true.
    let mut cmd = base_cmd();
    for flag in STRICT_FLAGS {
        cmd.env(flag, "1");
    }
    cmd.env("INFERENCE_GATE_LANE_SLOT_MAP", "user=0,hermes-agent=1");
    cmd.env("INFERENCE_GATE_EOF_WATCH_MS", "100");
    let (start_on, stderr_on) = spawn_until_gate_start(cmd);
    assert!(
        !stderr_on.contains("lane_slot_map_ignored_affinity_off"),
        "stderr={stderr_on:?}"
    );
    for k in [
        "reserve_user_slot",
        "lane_slot_affinity",
        "log_cache_stats",
        "emit_no_persist",
    ] {
        assert_eq!(
            start_on.get(k),
            Some(&serde_json::json!(true)),
            "gate.start must include {k}=true: {start_on}"
        );
    }
    assert_eq!(
        start_on.get("lane_slot_map_entries"),
        Some(&serde_json::json!(2)),
        "{start_on}"
    );
    assert_eq!(
        start_on.get("eof_watch_ms"),
        Some(&serde_json::json!(100)),
        "{start_on}"
    );
}

#[test]
fn real_binary_exits_2_with_content_free_stderr_for_invalid_eof_watch_ms() {
    let flag = "INFERENCE_GATE_EOF_WATCH_MS";
    let cases: &[(&str, &str)] = &[
        (" 50", "whitespace"),
        ("50 ", "whitespace"),
        ("0\r", "whitespace"),
        ("49", "out_of_range"),
        ("501", "out_of_range"),
        ("050", "invalid"),
        ("+50", "invalid"),
        ("true", "invalid"),
        ("\x1b[31msecret-canary\x07!", "invalid"),
    ];
    for &(raw, reason) in cases {
        let mut cmd = base_cmd();
        cmd.env(flag, raw);
        let (code, stdout, stderr_bytes) = run_with_timeout(cmd, Duration::from_secs(5));
        assert_eq!(code, Some(2), "{flag}={raw:?}");
        assert!(stdout.is_empty());
        let stderr = String::from_utf8(stderr_bytes).unwrap();
        let want = format!(
            "noevia-inference-gate: flag_invalid flag={flag} reason={reason} len={}\n",
            raw.len()
        );
        assert_eq!(stderr, want, "{flag}={raw:?}");
        assert!(!stderr.contains("secret-canary"));
        assert!(!stderr.trim_end_matches('\n').chars().any(char::is_control));
    }

    #[cfg(unix)]
    {
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt;
        for bytes in [b"\xff50".as_slice(), b"50\xff".as_slice()] {
            let mut cmd = base_cmd();
            cmd.env(flag, OsStr::from_bytes(bytes));
            let (code, stdout, stderr_bytes) = run_with_timeout(cmd, Duration::from_secs(5));
            assert_eq!(code, Some(2), "{flag}={bytes:?}");
            assert!(stdout.is_empty());
            let stderr = String::from_utf8(stderr_bytes).unwrap();
            assert_eq!(
                stderr,
                format!(
                    "noevia-inference-gate: flag_invalid flag={flag} reason=non_utf8 len={}\n",
                    bytes.len()
                )
            );
        }
    }
}

#[test]
fn real_binary_exits_2_before_binding_when_port_already_occupied() {
    // Kills R2M13: even when GATE_LISTEN is already occupied, an invalid strict flag must fail
    // closed with exit code 2 (and content-free flag_invalid stderr) BEFORE attempting to bind.
    let occupied = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = occupied.local_addr().unwrap();
    for flag in STRICT_FLAGS {
        for &(raw, reason) in &[("true", "legacy_truthy"), ("1 ", "whitespace")] {
            let mut cmd = base_cmd();
            cmd.env("GATE_LISTEN", addr.to_string());
            cmd.env(flag, raw);
            let (code, stdout, stderr_bytes) = run_with_timeout(cmd, Duration::from_secs(5));
            assert_eq!(code, Some(2), "{flag}={raw:?} on occupied port {addr}");
            assert!(stdout.is_empty(), "{flag}={raw:?} stdout={stdout:?}");
            let stderr = String::from_utf8(stderr_bytes).unwrap();
            let want = format!(
                "noevia-inference-gate: flag_invalid flag={flag} reason={reason} len={}\n",
                raw.len()
            );
            assert_eq!(stderr, want, "{flag}={raw:?}");
        }
    }
    drop(occupied);
}

#[test]
fn real_binary_suppresses_ignored_map_notice_when_later_strict_flag_invalid() {
    // Affinity is OFF and a lane slot map is set, which normally emits
    // `lane_slot_map_ignored_affinity_off`. When a later strict flag is invalid, exit 2 must emit
    // only the `flag_invalid` line and suppress the ignored-map notice.
    let occupied = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = occupied.local_addr().unwrap();
    let mut cmd = base_cmd();
    cmd.env("GATE_LISTEN", addr.to_string());
    cmd.env("INFERENCE_GATE_LANE_SLOT_MAP", "secret-map-canary=0");
    cmd.env("INFERENCE_GATE_EMIT_NO_PERSIST", "true");
    let (code, stdout, stderr_bytes) = run_with_timeout(cmd, Duration::from_secs(5));
    drop(occupied);
    assert_eq!(code, Some(2));
    assert!(stdout.is_empty());
    let stderr = String::from_utf8(stderr_bytes).unwrap();
    assert_eq!(
        stderr,
        "noevia-inference-gate: flag_invalid flag=INFERENCE_GATE_EMIT_NO_PERSIST reason=legacy_truthy len=4\n"
    );
    assert!(!stderr.contains("lane_slot_map_ignored_affinity_off"));
    assert!(!stderr.contains("secret-map-canary"));
}
