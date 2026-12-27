use server_storage_reads::{
    admission::Admission,
    isolated::{attempt, Error, INPUT, READY_WINDOW},
};
use std::{
    process::Command,
    sync::atomic::AtomicBool,
    time::{Duration, Instant},
};
use zeroize::Zeroizing;
fn command(mode: &str) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_private-child-proof"));
    command.arg(mode);
    command
}
fn invoke(mode: &str, bytes: Vec<u8>, cap: usize, cancelled: bool) -> Result<Vec<u8>, Error> {
    // Far more than any of these takes: a child that a busy machine starts late has to meet the rule under
    // test, not this limit (noevia#4512). The tests of the limit itself name a short one.
    invoke_within(mode, bytes, cap, cancelled, Duration::from_secs(20))
}
fn invoke_briefly(mode: &str, bytes: Vec<u8>) -> Result<Vec<u8>, Error> {
    invoke_within(mode, bytes, 10, false, Duration::from_millis(300))
}
fn invoke_within(
    mode: &str,
    bytes: Vec<u8>,
    cap: usize,
    cancelled: bool,
    deadline: Duration,
) -> Result<Vec<u8>, Error> {
    let admission = Admission::default();
    let permit = admission
        .try_acquire("synthetic-owner")
        .map_err(|_| Error::Setup)?;
    let result = attempt(
        command(mode),
        Zeroizing::new(bytes),
        cap,
        deadline,
        &AtomicBool::new(cancelled),
        permit,
    );
    // A completed call must have reaped its owned child before admission releases.
    assert!(admission.try_acquire("synthetic-owner").is_ok());
    result
}
#[test]
fn finite_ipc_and_byte_properties() {
    for size in [0, 1, 4095, 4096, 4097, 32768] {
        let bytes: Vec<u8> = (0..size).map(|n| (n % 256) as u8).collect();
        assert_eq!(
            invoke("fixture-echo", bytes.clone(), 32768, false),
            Ok(bytes)
        );
    }
    assert_eq!(
        invoke("fixture-echo", vec![0; INPUT + 1], 1, false),
        Err(Error::Input)
    );
    assert_eq!(
        invoke("fixture-echo", vec![0; 21], 20, false),
        Err(Error::Output)
    );
}
#[test]
fn readiness_noise_deadline_cancel_and_exit_controls() {
    assert_eq!(
        invoke("fixture-bad-ready", vec![0; 10], 10, false),
        Err(Error::Protocol)
    );
    assert_eq!(
        invoke("fixture-noise", vec![0; 10], 10, false),
        Err(Error::Output)
    );
    assert_eq!(
        invoke("fixture-extra", vec![0; 10], 10, false),
        Err(Error::Output)
    );
    assert_eq!(
        invoke("fixture-exit", vec![0; 10], 10, false),
        Err(Error::Exit)
    );
    assert_eq!(
        invoke("fixture-echo", vec![0; 10], 10, true),
        Err(Error::Cancelled)
    );
    // 1 MiB: far more than a pipe holds, so the writer is stuck; not INPUT, whose zeroing on drop
    // alone took 13 s on a loaded debug host (noevia#3153).
    let start = Instant::now();
    assert_eq!(
        invoke_briefly("fixture-stall", vec![0; 1 << 20]),
        Err(Error::Deadline)
    );
    // The stalled child sleeps 30 s: well under that proves the group kill, with room for a
    // loaded host's spawn, kill and reap (noevia#3153; 3 s failed under load on main).
    assert!(start.elapsed() < Duration::from_secs(10));
    assert_eq!(
        invoke_briefly("fixture-no-ready", vec![0; 10]),
        Err(Error::Deadline)
    );
}
#[test]
fn platform_limit_boundary() {
    let result = invoke("linux-echo", b"fixed synthetic bytes".to_vec(), 128, false);
    #[cfg(not(target_os = "linux"))]
    assert_eq!(result, Err(Error::Protocol));
    // Actual Linux limit/readback proof must run on Linux CI; never infer from Mac.
    #[cfg(target_os = "linux")]
    assert_eq!(result, Ok(b"fixed synthetic bytes".to_vec()));
}
#[test]
fn readiness_window_admits_a_slow_start_and_still_bounds_a_silent_child() {
    // noevia#3153: a child that needs 1.5 s to say READY (a loaded host) is served.
    assert_eq!(
        invoke_within(
            "fixture-late-ready",
            vec![7; 10],
            10,
            false,
            Duration::from_secs(20)
        ),
        Ok(vec![7; 10])
    );
    // One that never says READY (it sleeps 30 s) is cut off at the window, long before the
    // attempt's deadline; the margin is a loaded host's spawn, kill and reap.
    let start = Instant::now();
    assert_eq!(
        invoke_within(
            "fixture-no-ready",
            vec![0; 10],
            10,
            false,
            Duration::from_secs(60)
        ),
        Err(Error::Deadline)
    );
    let took = start.elapsed();
    assert!(
        took >= READY_WINDOW && took < READY_WINDOW + Duration::from_secs(10),
        "{took:?}"
    );
}
