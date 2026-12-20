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

type ProfileCase<'a> = (&'a str, bool, &'a [(&'a str, &'a str)]);

/// Behavioural parity: compares `web_supervisor::profile::{worktree_helper_configured, profile_gate}`
/// directly against the frozen shell reference `tests/parity/web-supervisor.sh` across unset,
/// partially set, fully set, and invalid worktree helper configurations, every `code_mode_detect`
/// branch, and both unprivileged and reduced-root profiles.
#[test]
fn profile_gate_and_worktree_helper_match_reference_shell_script() -> Result<(), String> {
    if !have("bash") {
        assert!(
            std::env::var_os("CI").is_none(),
            "the profile parity test needs bash on PATH"
        );
        eprintln!("skip - the profile parity test needs bash on PATH");
        return Ok(());
    }
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/parity/web-supervisor.sh");
    let sock = "/run/noevia-worktree-helper/helper.sock";
    let tok = "/run/noevia-worktree-helper/helper.token";

    let cases: &[ProfileCase<'_>] = &[
        // Helper unset, empty, whitespace-only.
        ("unset-unpriv", false, &[]),
        ("unset-root", true, &[]),
        (
            "empty-helper-flag-on",
            false,
            &[
                ("NOEVIA_FEATURE_CODE_HARNESS", "true"),
                ("NOEVIA_CODE_WORKTREE_HELPER_SOCKET", ""),
                ("NOEVIA_CODE_WORKTREE_HELPER_TOKEN_FILE", ""),
            ],
        ),
        (
            "ws-helper-flag-on",
            false,
            &[
                ("NOEVIA_FEATURE_CODE_HARNESS", "true"),
                ("NOEVIA_CODE_WORKTREE_HELPER_SOCKET", " \t\n "),
                ("NOEVIA_CODE_WORKTREE_HELPER_TOKEN_FILE", "\r\x0b\x0c "),
            ],
        ),
        // Helper partially set.
        (
            "partial-sock-only",
            false,
            &[
                ("NOEVIA_FEATURE_CODE_HARNESS", "true"),
                ("NOEVIA_CODE_WORKTREE_HELPER_SOCKET", sock),
            ],
        ),
        (
            "partial-tok-only",
            false,
            &[
                ("NOEVIA_FEATURE_CODE_HARNESS", "true"),
                ("NOEVIA_CODE_WORKTREE_HELPER_TOKEN_FILE", tok),
            ],
        ),
        // Helper invalid values (must fail closed identically to shell).
        (
            "invalid-rel-sock",
            false,
            &[
                ("NOEVIA_FEATURE_CODE_HARNESS", "true"),
                ("NOEVIA_CODE_WORKTREE_HELPER_SOCKET", "relative/helper.sock"),
                ("NOEVIA_CODE_WORKTREE_HELPER_TOKEN_FILE", tok),
            ],
        ),
        (
            "invalid-rel-tok",
            false,
            &[
                ("NOEVIA_FEATURE_CODE_HARNESS", "true"),
                ("NOEVIA_CODE_WORKTREE_HELPER_SOCKET", sock),
                ("NOEVIA_CODE_WORKTREE_HELPER_TOKEN_FILE", "./helper.token"),
            ],
        ),
        (
            "invalid-dotdot-sock",
            false,
            &[
                ("NOEVIA_FEATURE_CODE_HARNESS", "true"),
                ("NOEVIA_CODE_WORKTREE_HELPER_SOCKET", "/run/../etc/helper.sock"),
                ("NOEVIA_CODE_WORKTREE_HELPER_TOKEN_FILE", tok),
            ],
        ),
        (
            "invalid-dotdot-substring-tok",
            false,
            &[
                ("NOEVIA_FEATURE_CODE_HARNESS", "true"),
                ("NOEVIA_CODE_WORKTREE_HELPER_SOCKET", sock),
                ("NOEVIA_CODE_WORKTREE_HELPER_TOKEN_FILE", "/run/a..b/helper.token"),
            ],
        ),
        (
            "invalid-unicode-space-sock",
            false,
            &[
                ("NOEVIA_FEATURE_CODE_HARNESS", "true"),
                ("NOEVIA_CODE_WORKTREE_HELPER_SOCKET", "\u{00a0}/run/h/sock"),
                ("NOEVIA_CODE_WORKTREE_HELPER_TOKEN_FILE", tok),
            ],
        ),
        // Helper fully set (and trimmed) with every code_mode=on source.
        (
            "on-flag-helper-ok",
            false,
            &[
                ("NOEVIA_FEATURE_CODE_HARNESS", " Yes "),
                ("NOEVIA_CODE_WORKTREE_HELPER_SOCKET", " \t/run/h/sock\r "),
                ("NOEVIA_CODE_WORKTREE_HELPER_TOKEN_FILE", "\n/run/h/tok\x0c"),
            ],
        ),
        (
            "on-endpoint-no-helper",
            false,
            &[("CODE_HARNESS_ENDPOINT", "http://sandbox:8030")],
        ),
        (
            "on-endpoint-helper-ok",
            false,
            &[
                ("CODE_HARNESS_ENDPOINT", "http://sandbox:8030"),
                ("NOEVIA_CODE_WORKTREE_HELPER_SOCKET", sock),
                ("NOEVIA_CODE_WORKTREE_HELPER_TOKEN_FILE", tok),
            ],
        ),
        (
            "on-user-no-helper",
            false,
            &[("CODE_HARNESS_USER", "sandbox")],
        ),
        (
            "on-user-helper-ok",
            false,
            &[
                ("CODE_HARNESS_USER", "sandbox"),
                ("NOEVIA_CODE_WORKTREE_HELPER_SOCKET", sock),
                ("NOEVIA_CODE_WORKTREE_HELPER_TOKEN_FILE", tok),
            ],
        ),
        // Unknown code mode still refuses even when helper is configured.
        (
            "unknown-unset-helper-ok",
            false,
            &[
                ("NOEVIA_CODE_WORKTREE_HELPER_SOCKET", sock),
                ("NOEVIA_CODE_WORKTREE_HELPER_TOKEN_FILE", tok),
            ],
        ),
        (
            "unknown-unparsed-helper-ok",
            false,
            &[
                ("NOEVIA_FEATURE_CODE_HARNESS", "maybe"),
                ("NOEVIA_CODE_WORKTREE_HELPER_SOCKET", sock),
                ("NOEVIA_CODE_WORKTREE_HELPER_TOKEN_FILE", tok),
            ],
        ),
        (
            "unknown-unicode-space-flag",
            false,
            &[("NOEVIA_FEATURE_CODE_HARNESS", "\u{00a0}false")],
        ),
        // Code off and reduced root cases.
        (
            "off-flag-unpriv",
            false,
            &[
                ("NOEVIA_FEATURE_CODE_HARNESS", "false"),
                ("CODE_HARNESS_ENDPOINT", "http://sandbox:8030"),
            ],
        ),
        (
            "off-flag-helper-ok",
            false,
            &[
                ("NOEVIA_FEATURE_CODE_HARNESS", "0"),
                ("NOEVIA_CODE_WORKTREE_HELPER_SOCKET", sock),
                ("NOEVIA_CODE_WORKTREE_HELPER_TOKEN_FILE", tok),
            ],
        ),
        (
            "on-flag-root-no-helper",
            true,
            &[("NOEVIA_FEATURE_CODE_HARNESS", "1")],
        ),
        (
            "off-flag-root-helper-ok",
            true,
            &[
                ("NOEVIA_FEATURE_CODE_HARNESS", "off"),
                ("NOEVIA_CODE_WORKTREE_HELPER_SOCKET", sock),
                ("NOEVIA_CODE_WORKTREE_HELPER_TOKEN_FILE", tok),
            ],
        ),
    ];

    for (name, reduced_root, pairs) in cases {
        let env = web_supervisor::env::Env::from_pairs(pairs.iter().copied());
        let rs_helper = web_supervisor::profile::worktree_helper_configured(&env);
        let rs_out = web_supervisor::profile::profile_gate(&env, *reduced_root);

        let mut rs_stderr = rs_out.profile_line.clone();
        rs_stderr.push('\n');
        if let Some(ref msg) = rs_out.refusal {
            rs_stderr.push_str(msg);
            rs_stderr.push('\n');
        }
        if let Some(ref msg) = rs_out.warning {
            rs_stderr.push_str(msg);
            rs_stderr.push('\n');
        }

        let root_arg = if *reduced_root { "1" } else { "0" };
        let mut cmd = Command::new("bash");
        cmd.env_clear()
            .env("LC_ALL", "C")
            .env("PATH", "/usr/bin:/bin")
            .envs(pairs.iter().copied())
            .arg("-c")
            .arg(format!(
                "source \"$1\"; worktree_helper_configured && echo helper=1 || echo helper=0; profile_gate {root_arg}"
            ))
            .arg("--")
            .arg(&script);
        let out = cmd
            .output()
            .map_err(|e| format!("failed to run bash for case {name}: {e}"))?;
        let sh_stdout = String::from_utf8_lossy(&out.stdout);
        let sh_stderr = String::from_utf8_lossy(&out.stderr);
        let sh_helper = sh_stdout.trim() == "helper=1";

        assert_eq!(
            rs_helper, sh_helper,
            "case {name}: worktree_helper_configured mismatch (stdout={sh_stdout:?})"
        );
        assert_eq!(
            rs_out.allowed,
            out.status.success(),
            "case {name}: profile_gate exit status mismatch (rs_allowed={}, sh_status={:?}, sh_stderr={sh_stderr:?})",
            rs_out.allowed,
            out.status.code()
        );
        assert_eq!(
            rs_stderr, sh_stderr,
            "case {name}: profile_gate stderr mismatch"
        );
    }
    Ok(())
}
