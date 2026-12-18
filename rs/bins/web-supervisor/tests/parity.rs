//! Parity with build/web-supervisor.sh: the script's own suite (tests/parity/test-web-supervisor.sh,
//! copied with the script at noevia 11bf2da7, plus the #2362 stop budget) drives this binary through stub `node` and front
//! processes, then the bash reference, in the same environment. Both must pass every check.
//! Needs bash >= 5.0 (the suite times stops with `EPOCHREALTIME`) and a real `node` (the stubs hand `node -e` probes to it); without node the
//! test says so and skips, except under CI (`CI` set), where it fails. The suite's check count is
//! pinned, so a partial run cannot pass.

use std::path::Path;
use std::process::Command;

const SUITE_CHECKS: u32 = 430;

fn have(program: &str) -> bool {
    Command::new(program)
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success())
}

fn suite(supervisor: Option<&str>) -> (bool, String) {
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/parity/test-web-supervisor.sh");
    let mut cmd = Command::new("bash");
    cmd.arg(&script);
    match supervisor {
        Some(bin) => cmd.env("WEB_SUPERVISOR_BIN", bin),
        None => cmd.env_remove("WEB_SUPERVISOR_BIN"),
    };
    let out = match cmd.output() {
        Ok(out) => out,
        Err(e) => return (false, format!("cannot run bash: {e}")),
    };
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    (out.status.success(), text)
}

fn summary(text: &str) -> Option<(u32, u32)> {
    let line = text.lines().rev().find(|l| l.starts_with("passed "))?;
    let mut words = line.split_whitespace();
    let passed = words.nth(1)?.trim_end_matches(',').parse().ok()?;
    let failed = words.nth(1)?.parse().ok()?;
    Some((passed, failed))
}

#[test]
fn the_script_suite_passes_against_the_native_supervisor_and_the_reference() {
    if !have("node") || !have("bash") {
        assert!(
            std::env::var_os("CI").is_none(),
            "the parity suite needs bash and node on PATH, and CI must run it"
        );
        eprintln!("skip - the parity suite needs bash and node on PATH");
        return;
    }
    let ((native_ok, native), (reference_ok, reference)) = std::thread::scope(|scope| {
        let native_h = scope.spawn(|| suite(Some(env!("CARGO_BIN_EXE_noevia-web-supervisor"))));
        let reference_res = suite(None);
        let native_res = native_h
            .join()
            .unwrap_or_else(|_| (false, "native suite thread panicked".into()));
        (native_res, reference_res)
    });
    let failures: Vec<&str> = native.lines().filter(|l| l.starts_with("FAIL")).collect();
    let native_counts = summary(&native);
    let reference_counts = summary(&reference);
    assert!(
        reference_ok,
        "the bash reference fails its own suite here:\n{reference}"
    );
    assert!(
        native_ok,
        "native supervisor failures:\n{}\n\nfull output:\n{native}",
        failures.join("\n")
    );
    assert_eq!(
        native_counts, reference_counts,
        "both runs must make the same number of checks"
    );
    let (passed, failed) = native_counts.unwrap_or_default();
    assert_eq!(failed, 0);
    // 370 baseline checks + 60 parity checks (#2690/#3512 UI_PORT, #2436 core_requires tokenizer,
    // turn-fence, owner-loop/front-only scrubbing, #4204 NODE_OPTIONS/OPENSSL_CONF/--disable-sigusr1/RLIMIT_CORE,
    // and --health without node/curl).
    assert_eq!(passed, SUITE_CHECKS, "the suite ran {passed} checks");
}

/// #4250 L5: the parity copy (`tests/parity/web-supervisor.sh`) must equal the live
/// `build/web-supervisor.sh` byte-for-byte except for the single documented #2362 6 s stop-deadline hunk.
#[test]
fn parity_reference_script_equals_live_script_except_stop_deadline_4250() {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    let live_path = manifest.join("../../../build/web-supervisor.sh");
    let copy_path = manifest.join("tests/parity/web-supervisor.sh");
    let live = std::fs::read_to_string(&live_path)
        .unwrap_or_else(|e| unreachable!("read {}: {e}", live_path.display()));
    let copy = std::fs::read_to_string(&copy_path)
        .unwrap_or_else(|e| unreachable!("read {}: {e}", copy_path.display()));

    const LIVE_HUNK: &str = "    local front_deadline=$((SECONDS + 5))\n    while kill -0 \"$front_pid\" 2>/dev/null; do\n      if [ \"$SECONDS\" -ge \"$front_deadline\" ]; then";
    const COPY_HUNK: &str = "    # sbstndalton/noevia#2362: the front drains for 5 s itself, so it gets 6 s of wall time\n    # (EPOCHREALTIME, microseconds; SECONDS counts whole seconds, so a +5 deadline could fire at 4 s).\n    # EPOCHREALTIME formats with LC_NUMERIC's decimal separator; pin LC_ALL=C so ${EPOCHREALTIME/./} stays an integer.\n    local LC_ALL=C\n    local front_deadline_us=$(( ${EPOCHREALTIME/./} + 6000000 ))\n    while kill -0 \"$front_pid\" 2>/dev/null; do\n      if [ \"${EPOCHREALTIME/./}\" -ge \"$front_deadline_us\" ]; then";

    assert_eq!(
        live.matches(LIVE_HUNK).count(),
        1,
        "live build/web-supervisor.sh must contain the documented stop-deadline hunk exactly once"
    );
    let expected_copy = live.replacen(LIVE_HUNK, COPY_HUNK, 1);
    assert_eq!(
        copy, expected_copy,
        "tests/parity/web-supervisor.sh has drifted from build/web-supervisor.sh beyond the documented #2362 6 s stop deadline"
    );
}
