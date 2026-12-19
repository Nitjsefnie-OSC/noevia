//! Table-driven parity test between `deploy/release-kit/prep-web-nonroot-apply.py`
//! secret-file ownership/mode policy and every secret reader's own permission checks.
//!
//! Fails immediately if the release kit plans or accepts a file mode that any reader
//! (`noevia-server`, `code-worktree-helper`, `tick-executor`, `egress-proxy`/`egress-issuer`)
//! would reject at runtime, or if a new secret category is added to the kit without a
//! corresponding reader parity check here.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeSet;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde::Deserialize;

#[derive(Debug, Deserialize)]
struct PolicyRow {
    category: String,
    policy_kind: String,
    readers: Vec<String>,
    writer: String,
    owner_uid: u32,
    owner_gid: u32,
    plan_mode: String,
    check_modes: Vec<String>,
    apply_modes: Vec<String>,
    min_size: Option<u64>,
    max_size: Option<u64>,
}

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .and_then(Path::parent)
        .expect("noevia-server manifest dir has 3 ancestors to repo root")
        .to_path_buf()
}

fn parse_octal(s: &str) -> u32 {
    u32::from_str_radix(s, 8).unwrap_or_else(|e| panic!("invalid octal mode {s:?}: {e}"))
}

fn load_kit_policy(want_uid: u32, want_gid: u32, egress_gid: u32) -> Vec<PolicyRow> {
    let script = repo_root().join("deploy/release-kit/prep-web-nonroot-apply.py");
    assert!(
        script.is_file(),
        "release-kit policy script missing at {}",
        script.display()
    );
    let out = Command::new("python3")
        .arg(&script)
        .args([
            "policy",
            "--uid",
            &want_uid.to_string(),
            "--gid",
            &want_gid.to_string(),
            "--egress-gid",
            &egress_gid.to_string(),
            "--format",
            "json",
        ])
        .output()
        .expect("failed to invoke prep-web-nonroot-apply.py policy");
    assert!(
        out.status.success(),
        "prep-web-nonroot-apply.py policy failed (rc={:?}): {}",
        out.status.code(),
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).expect("invalid JSON from prep-web-nonroot-apply.py policy")
}

fn verify_tick_executor_py_reads(path: &Path, expected_token: &str, expect_ok: bool) {
    let py_dir = repo_root().join("deploy/tick-executor");
    assert!(
        py_dir.join("tick_executor.py").is_file(),
        "tick_executor.py missing at {}",
        py_dir.display()
    );
    let out = Command::new("python3")
        .args([
            "-c",
            "import sys; sys.path.insert(0, sys.argv[1]); import tick_executor; print(tick_executor.load_token_file(sys.argv[2]))",
        ])
        .arg(&py_dir)
        .arg(path)
        .output()
        .expect("failed to run python3 tick_executor.load_token_file");
    if expect_ok {
        assert!(
            out.status.success(),
            "tick_executor.py rejected kit-planned token file {}: {}",
            path.display(),
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), expected_token);
    } else {
        assert!(
            !out.status.success(),
            "tick_executor.py unexpectedly accepted insecure token file {}",
            path.display()
        );
    }
}

#[test]
fn kit_secret_policy_matches_every_reader_permission_check() {
    let want_uid = 10001_u32;
    let want_gid = 10001_u32;
    let egress_gid = 1006_u32;
    let rows = load_kit_policy(want_uid, want_gid, egress_gid);
    assert!(
        !rows.is_empty(),
        "kit secret policy table must not be empty"
    );

    let tmp = tempfile::tempdir().expect("tempdir");
    let data_dir = tmp.path().join("ui-data");
    fs::create_dir_all(&data_dir).unwrap();
    let secrets_dir = tmp.path().join("secrets");
    fs::create_dir_all(&secrets_dir).unwrap();

    let token_64 = "a1b2c3d4e5f60718293a4b5c6d7e8f90a1b2c3d4e5f60718293a4b5c6d7e8f90";
    let key_64_hex = "ab".repeat(32);

    let mut covered = BTreeSet::new();

    for row in &rows {
        let plan_m = parse_octal(&row.plan_mode);
        let check_ms: Vec<u32> = row.check_modes.iter().map(|s| parse_octal(s)).collect();
        let apply_ms: Vec<u32> = row.apply_modes.iter().map(|s| parse_octal(s)).collect();

        // Universal invariants for every secret file in the policy table:
        assert_eq!(
            plan_m & 0o7007,
            0,
            "{}: plan_mode must have no special or world bits",
            row.category
        );
        assert!(
            check_ms.contains(&plan_m),
            "{}: plan_mode {:04o} must be accepted by check_modes {:?}",
            row.category,
            plan_m,
            row.check_modes
        );
        assert!(
            apply_ms.contains(&plan_m),
            "{}: plan_mode {:04o} must be accepted by apply_modes {:?}",
            row.category,
            plan_m,
            row.apply_modes
        );

        // Web-only secrets MUST always be owner-only (want_uid:want_gid, (mode & 0o077) == 0).
        if row.readers == ["web"] {
            assert_eq!(
                row.policy_kind, "web_only",
                "{}: single-reader web secret must use web_only policy",
                row.category
            );
            assert_eq!(
                (row.owner_uid, row.owner_gid),
                (want_uid, want_gid),
                "{}: web-only secret must be owned by web",
                row.category
            );
            assert_eq!(
                plan_m, 0o0400,
                "{}: web-only secret must plan 0400",
                row.category
            );
            for &m in &check_ms {
                assert_eq!(
                    m & 0o077,
                    0,
                    "{}: web-only check_mode {:04o} leaks group/world bits",
                    row.category,
                    m
                );
            }
            for &m in &apply_ms {
                assert_eq!(
                    m & 0o077,
                    0,
                    "{}: web-only apply_mode {:04o} leaks group/world bits",
                    row.category,
                    m
                );
            }
        }

        match row.category.as_str() {
            "offsite_backup_key" => {
                let p = secrets_dir.join("offsite-backup.key");
                fs::write(&p, format!("{key_64_hex}\n")).unwrap();
                for &m in &check_ms {
                    fs::set_permissions(&p, fs::Permissions::from_mode(m)).unwrap();
                    let p_str = p.to_str().unwrap().to_owned();
                    let settings = noevia_server::offsite_settings::Settings::from_lookup(
                        &|k| (k == "OFFSITE_BACKUP_KEY_FILE").then(|| p_str.clone()),
                        data_dir.clone(),
                    );
                    assert!(
                        settings.load_key().is_ok(),
                        "offsite_settings::load_key failed at kit mode {:04o}",
                        m
                    );
                }
                covered.insert(row.category.clone());
            }
            "hermes_dashboard_token" => {
                let p = secrets_dir.join("hermes-dashboard.token");
                fs::write(&p, format!("{token_64}\n")).unwrap();
                for &m in &check_ms {
                    fs::set_permissions(&p, fs::Permissions::from_mode(m)).unwrap();
                    assert!(
                        noevia_server::workspace_proxy::read_token_file(p.to_str().unwrap())
                            .is_ok(),
                        "workspace_proxy::read_token_file failed at kit mode {:04o}",
                        m
                    );
                }
                for bad in [0o0440_u32, 0o0640, 0o0444] {
                    fs::set_permissions(&p, fs::Permissions::from_mode(bad)).unwrap();
                    assert!(
                        noevia_server::workspace_proxy::read_token_file(p.to_str().unwrap())
                            .is_err(),
                        "workspace_proxy::read_token_file must reject mode {:04o}",
                        bad
                    );
                }
                covered.insert(row.category.clone());
            }
            "n8n_owner_login" => {
                let p = secrets_dir.join("n8n-owner-login.json");
                fs::write(
                    &p,
                    r#"{"email":"synth@example.invalid","password":"SyntheticPassword123456!"}"#,
                )
                .unwrap();
                for &m in &check_ms {
                    fs::set_permissions(&p, fs::Permissions::from_mode(m)).unwrap();
                    assert!(
                        noevia_server::workspace_proxy::read_n8n_login_file(p.to_str().unwrap())
                            .is_ok(),
                        "workspace_proxy::read_n8n_login_file failed at kit mode {:04o}",
                        m
                    );
                }
                for bad in [0o0440_u32, 0o0640, 0o0444] {
                    fs::set_permissions(&p, fs::Permissions::from_mode(bad)).unwrap();
                    assert!(
                        noevia_server::workspace_proxy::read_n8n_login_file(p.to_str().unwrap())
                            .is_err(),
                        "workspace_proxy::read_n8n_login_file must reject mode {:04o}",
                        bad
                    );
                }
                covered.insert(row.category.clone());
            }
            "project_store_token" => {
                let p = secrets_dir.join("project-store.token");
                fs::write(&p, format!("{token_64}\n")).unwrap();
                for &m in &check_ms {
                    fs::set_permissions(&p, fs::Permissions::from_mode(m)).unwrap();
                    assert!(
                        noevia_server::store_token::read_token_from_file(p.to_str().unwrap())
                            .is_ok(),
                        "store_token::read_token_from_file failed at kit mode {:04o}",
                        m
                    );
                }
                for bad in [0o0440_u32, 0o0640, 0o0444] {
                    fs::set_permissions(&p, fs::Permissions::from_mode(bad)).unwrap();
                    assert!(
                        noevia_server::store_token::read_token_from_file(p.to_str().unwrap())
                            .is_err(),
                        "store_token::read_token_from_file must reject mode {:04o}",
                        bad
                    );
                }
                covered.insert(row.category.clone());
            }
            "tick_executor_token" => {
                assert_eq!(row.policy_kind, "shared_root_web_gid");
                assert_eq!((row.owner_uid, row.owner_gid), (0, want_gid));
                assert_eq!(plan_m, 0o0440);
                let p = secrets_dir.join("tick-executor.token");
                fs::write(&p, format!("{token_64}\n")).unwrap();
                for &m in &check_ms {
                    fs::set_permissions(&p, fs::Permissions::from_mode(m)).unwrap();
                    assert!(
                        noevia_server::agents_tick::read_executor_token_file(p.to_str().unwrap())
                            .is_ok(),
                        "agents_tick::read_executor_token_file failed at kit mode {:04o}",
                        m
                    );
                    verify_tick_executor_py_reads(&p, token_64, true);
                }
                fs::set_permissions(&p, fs::Permissions::from_mode(0o0444)).unwrap();
                assert!(
                    noevia_server::agents_tick::read_executor_token_file(p.to_str().unwrap())
                        .is_err(),
                    "agents_tick::read_executor_token_file must reject world-readable 0444"
                );
                verify_tick_executor_py_reads(&p, token_64, false);
                covered.insert(row.category.clone());
            }
            "code_worktree_helper_token" => {
                assert_eq!(row.policy_kind, "shared_root_web_gid");
                assert_eq!((row.owner_uid, row.owner_gid), (0, want_gid));
                assert_eq!(plan_m, 0o0440);
                assert_eq!(check_ms, vec![0o0440]);
                assert_eq!((row.min_size, row.max_size), (Some(32), Some(4096)));
                let p = secrets_dir.join("code-worktree-helper.token");
                fs::write(&p, format!("{token_64}\n")).unwrap();
                for &m in &check_ms {
                    fs::set_permissions(&p, fs::Permissions::from_mode(m)).unwrap();
                    assert!(
                        noevia_server::code_worktree_helper::read_token_file(p.to_str().unwrap())
                            .is_ok(),
                        "code_worktree_helper::read_token_file failed at kit mode {:04o}",
                        m
                    );
                }
                for bad in [0o0640_u32, 0o0600, 0o0444] {
                    fs::set_permissions(&p, fs::Permissions::from_mode(bad)).unwrap();
                    assert!(
                        noevia_server::code_worktree_helper::read_token_file(p.to_str().unwrap())
                            .is_err(),
                        "code_worktree_helper::read_token_file must reject mode {:04o}",
                        bad
                    );
                }
                covered.insert(row.category.clone());
            }
            "egress_control" => {
                assert_eq!(row.policy_kind, "shared_web_egress_gid");
                assert_eq!(row.writer, "web");
                assert_eq!((row.owner_uid, row.owner_gid), (want_uid, egress_gid));
                // Matches rs/crates/egress-issuer/src/files.rs:154 and rs/bins/egress-proxy/src/control/keyfile.rs:109
                assert_eq!(plan_m, 0o0440);
                assert_eq!(check_ms, vec![0o0440]);
                let key_dir = tmp.path().join("egress-control");
                fs::create_dir_all(&key_dir).unwrap();
                fs::set_permissions(&key_dir, fs::Permissions::from_mode(0o750)).unwrap();
                let key_file = key_dir.join("current.key");
                fs::write(&key_file, format!("{key_64_hex}\n")).unwrap();
                fs::set_permissions(&key_file, fs::Permissions::from_mode(plan_m)).unwrap();
                let meta = fs::symlink_metadata(&key_file).unwrap();
                assert_eq!(meta.permissions().mode() & 0o7777, 0o0440);
                assert_eq!(meta.len(), 65);
                covered.insert(row.category.clone());
            }
            other => {
                panic!(
                    "untested secret category {other:?} in prep-web-nonroot-apply.py SECRET_FILE_TABLE — add a reader parity assertion in secret_mode_kit_parity.rs"
                );
            }
        }
    }

    let expected: BTreeSet<String> = rows.iter().map(|r| r.category.clone()).collect();
    assert_eq!(
        covered, expected,
        "every kit secret category must have a reader parity test"
    );
}
