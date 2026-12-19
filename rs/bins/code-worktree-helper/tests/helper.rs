#![forbid(unsafe_code)]

use code_workspace::Ids;
use code_worktree_helper::{
    bind_listener, read_token_file, serve, validate_run_id, validate_safe_abs_path, HelperConfig,
    WorktreeHelper, MAX_REQUEST_BYTES,
};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::{symlink, MetadataExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use zeroize::Zeroizing;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const TEST_TOKEN: &str = "0123456789abcdef0123456789abcdef0123456789abcdef";
const RUN_ID: &str = "11111111-2222-4333-8444-555555555555";
const OTHER_ID: &str = "aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee";

fn self_ids() -> Ids {
    let uid = rustix::process::getuid().as_raw();
    let gid = rustix::process::getgid().as_raw();
    Ids {
        uid: if uid == 0 { 1000 } else { uid },
        gid: if gid == 0 { 1000 } else { gid },
    }
}

fn setup() -> Result<(tempfile::TempDir, HelperConfig, WorktreeHelper), Box<dyn std::error::Error>> {
    let td = tempfile::tempdir()?;
    let root = td.path().join("workspaces");
    fs::create_dir(&root)?;
    fs::set_permissions(&root, fs::Permissions::from_mode(0o755))?;
    let sock_dir = td.path().join("sock");
    fs::create_dir(&sock_dir)?;
    fs::set_permissions(&sock_dir, fs::Permissions::from_mode(0o750))?;
    let sock = sock_dir.join("helper.sock");
    let ids = self_ids();
    let cfg = HelperConfig::new(
        sock,
        0o660,
        Some(rustix::process::geteuid().as_raw()),
        Zeroizing::new(TEST_TOKEN.to_string()),
        root,
        ids,
        ids,
    )?;
    let helper = WorktreeHelper::open(cfg.clone())?;
    Ok((td, cfg, helper))
}

fn mk_worktree(
    root: &Path,
    run_id: &str,
) -> Result<(std::path::PathBuf, std::path::PathBuf), Box<dyn std::error::Error>> {
    let tree = root.join(run_id);
    let git_dir = tree.join(".git");
    let home = root.join(".harness-home").join(run_id);
    fs::create_dir_all(&git_dir)?;
    fs::create_dir_all(&home)?;
    fs::write(tree.join("hello.txt"), "hello\n")?;
    fs::write(git_dir.join("config"), "[core]\n")?;
    fs::write(home.join("cfg.json"), "{}")?;
    Ok((tree, home))
}

fn call_raw(helper: &WorktreeHelper, value: Value) -> Result<Value, Box<dyn std::error::Error>> {
    let raw = serde_json::to_vec(&value)?;
    Ok(serde_json::to_value(helper.handle_raw(&raw))?)
}

fn send_line(sock: &Path, line: &[u8]) -> Result<Value, Box<dyn std::error::Error>> {
    let mut stream = UnixStream::connect(sock)?;
    stream.write_all(line)?;
    stream.flush()?;
    let mut resp = String::new();
    BufReader::new(stream).read_line(&mut resp)?;
    Ok(serde_json::from_str(&resp)?)
}

fn mkfifo(path: &Path) -> TestResult {
    let status = Command::new("mkfifo").arg(path).status()?;
    assert!(status.success(), "mkfifo failed for {path:?}");
    Ok(())
}

#[test]
fn allowed_ops_chown_seal_and_cleanup_succeed() -> TestResult {
    let (_td, cfg, helper) = setup()?;
    let (tree, home) = mk_worktree(&cfg.workspace_root, RUN_ID)?;
    fs::set_permissions(tree.join(".git/config"), fs::Permissions::from_mode(0o666))?;
    fs::set_permissions(tree.join(".git"), fs::Permissions::from_mode(0o777))?;

    let r = call_raw(
        &helper,
        json!({"schema_version": 1, "op": "chown_worktree", "token": TEST_TOKEN, "run_id": RUN_ID}),
    )?;
    assert_eq!(r.get("ok"), Some(&json!(true)));
    assert_eq!(r.get("op"), Some(&json!("chown_worktree")));
    assert_eq!(r.get("touched"), Some(&json!(2)));

    let r = call_raw(
        &helper,
        json!({"schema_version": 1, "op": "seal_git", "token": TEST_TOKEN, "run_id": RUN_ID, "scope": "git"}),
    )?;
    assert_eq!(r.get("ok"), Some(&json!(true)));
    let git_mode = fs::metadata(tree.join(".git"))?.permissions().mode() & 0o777;
    let cfg_mode = fs::metadata(tree.join(".git/config"))?.permissions().mode() & 0o777;
    assert_eq!(git_mode & 0o022, 0);
    assert_eq!(cfg_mode & 0o022, 0);

    fs::set_permissions(tree.join("hello.txt"), fs::Permissions::from_mode(0o666))?;
    let r = call_raw(
        &helper,
        json!({"schema_version": 1, "op": "seal_git", "token": TEST_TOKEN, "run_id": RUN_ID, "scope": "tree"}),
    )?;
    assert_eq!(r.get("ok"), Some(&json!(true)));
    let f_mode = fs::metadata(tree.join("hello.txt"))?.permissions().mode() & 0o777;
    assert_eq!(f_mode & 0o022, 0);

    assert!(tree.exists());
    assert!(home.exists());
    let r = call_raw(
        &helper,
        json!({"schema_version": 1, "op": "cleanup_worktree", "token": TEST_TOKEN, "run_id": RUN_ID}),
    )?;
    assert_eq!(r.get("ok"), Some(&json!(true)));
    assert_eq!(r.get("touched"), Some(&json!(2)));
    assert!(!tree.exists());
    assert!(!home.exists());

    let r = call_raw(
        &helper,
        json!({"schema_version": 1, "op": "cleanup_worktree", "token": TEST_TOKEN, "run_id": RUN_ID}),
    )?;
    assert_eq!(r.get("ok"), Some(&json!(true)));
    assert_eq!(r.get("touched"), Some(&json!(0)));
    Ok(())
}

#[test]
fn disallowed_ops_extra_fields_and_bad_schema_refused() -> TestResult {
    let (_td, cfg, helper) = setup()?;
    let (_tree, _home) = mk_worktree(&cfg.workspace_root, RUN_ID)?;

    for bad_op in ["chown", "chmod", "exec", "shell", "rm", "sweep_orphans", ""] {
        let r = call_raw(
            &helper,
            json!({"schema_version": 1, "op": bad_op, "token": TEST_TOKEN, "run_id": RUN_ID}),
        )?;
        assert_eq!(r.get("ok"), Some(&json!(false)), "op {bad_op:?}");
        assert_eq!(r.get("error"), Some(&json!("unsupported_op")));
    }

    for extra in [
        json!({"schema_version": 1, "op": "chown_worktree", "token": TEST_TOKEN, "run_id": RUN_ID, "path": "/tmp/x"}),
        json!({"schema_version": 1, "op": "chown_worktree", "token": TEST_TOKEN, "run_id": RUN_ID, "uid": 0}),
        json!({"schema_version": 1, "op": "chown_worktree", "token": TEST_TOKEN, "run_id": RUN_ID, "gid": 0}),
        json!({"schema_version": 1, "op": "seal_git", "token": TEST_TOKEN, "run_id": RUN_ID, "cmd": "id"}),
    ] {
        let r = call_raw(&helper, extra)?;
        assert_eq!(r.get("ok"), Some(&json!(false)));
        assert_eq!(r.get("error"), Some(&json!("invalid_request")));
    }

    let r = call_raw(
        &helper,
        json!({"schema_version": 1, "op": "chown_worktree", "token": TEST_TOKEN, "run_id": RUN_ID, "scope": "git"}),
    )?;
    assert_eq!(r.get("error"), Some(&json!("unexpected_field")));
    let r = call_raw(
        &helper,
        json!({"schema_version": 1, "op": "seal_git", "token": TEST_TOKEN, "run_id": RUN_ID, "target": "home"}),
    )?;
    assert_eq!(r.get("error"), Some(&json!("unexpected_field")));

    for ver in [0, 2, 99] {
        let r = call_raw(
            &helper,
            json!({"schema_version": ver, "op": "chown_worktree", "token": TEST_TOKEN, "run_id": RUN_ID}),
        )?;
        assert_eq!(r.get("error"), Some(&json!("unsupported_schema_version")));
    }

    let trail = format!(
        "{} {}",
        json!({"schema_version": 1, "op": "seal_git", "token": TEST_TOKEN, "run_id": RUN_ID}),
        "{}"
    );
    let r: Value = serde_json::to_value(helper.handle_raw(trail.as_bytes()))?;
    assert_eq!(r.get("error"), Some(&json!("trailing_data")));

    let huge = vec![b'a'; MAX_REQUEST_BYTES + 1];
    let r: Value = serde_json::to_value(helper.handle_raw(&huge))?;
    assert_eq!(r.get("error"), Some(&json!("invalid_request_size")));
    Ok(())
}

#[test]
fn token_auth_strict_modes_and_ancestor_symlinks_enforced() -> TestResult {
    let (td, cfg, helper) = setup()?;
    let (_tree, _home) = mk_worktree(&cfg.workspace_root, RUN_ID)?;

    let r = call_raw(
        &helper,
        json!({"schema_version": 1, "op": "chown_worktree", "run_id": RUN_ID}),
    )?;
    assert_eq!(r.get("ok"), Some(&json!(false)));

    for bad_tok in [
        "",
        "short",
        "0123456789abcdef0123456789abcdef0123456789abcde0",
        "0123456789abcdef0123456789abcdef0123456789abcdefX",
    ] {
        let r = call_raw(
            &helper,
            json!({"schema_version": 1, "op": "chown_worktree", "token": bad_tok, "run_id": RUN_ID}),
        )?;
        assert_eq!(r.get("error"), Some(&json!("unauthorized")));
    }

    let r = call_raw(
        &helper,
        json!({"schema_version": 1, "op": "chown_worktree", "token": "wrong", "run_id": "../etc"}),
    )?;
    assert_eq!(r.get("error"), Some(&json!("unauthorized")));

    // M3: exact 0400 and 0440 only
    let tok_file = td.path().join("helper.tok");
    fs::write(&tok_file, format!("{TEST_TOKEN}\n"))?;
    for good_mode in [0o400, 0o440] {
        fs::set_permissions(&tok_file, fs::Permissions::from_mode(good_mode))?;
        let got = read_token_file(tok_file.to_str().ok_or("utf8")?)?;
        assert_eq!(got.as_str(), TEST_TOKEN, "mode {good_mode:o}");
    }
    for bad_mode in [0o600, 0o640, 0o660, 0o644, 0o444, 0o2440, 0o4440] {
        fs::set_permissions(&tok_file, fs::Permissions::from_mode(bad_mode))?;
        assert_eq!(
            read_token_file(tok_file.to_str().ok_or("utf8")?)
                .err()
                .map(|e| e.code),
            Some("insecure_token_mode"),
            "mode {bad_mode:o}"
        );
    }
    fs::set_permissions(&tok_file, fs::Permissions::from_mode(0o400))?;

    // Leaf symlink refused
    let link = td.path().join("link.tok");
    symlink(&tok_file, &link)?;
    assert_eq!(
        read_token_file(link.to_str().ok_or("utf8")?)
            .err()
            .map(|e| e.code),
        Some("unreadable_token_file")
    );

    // M3: Intermediate ancestor symlink refused
    let real_dir = td.path().join("real-tok-dir");
    let sym_dir = td.path().join("sym-tok-dir");
    fs::create_dir(&real_dir)?;
    let nested = real_dir.join("nested.tok");
    fs::write(&nested, TEST_TOKEN)?;
    fs::set_permissions(&nested, fs::Permissions::from_mode(0o400))?;
    symlink(&real_dir, &sym_dir)?;
    assert_eq!(
        read_token_file(sym_dir.join("nested.tok").to_str().ok_or("utf8")?)
            .err()
            .map(|e| e.code),
        Some("unreadable_token_file")
    );

    let short = td.path().join("short.tok");
    fs::write(&short, "too-short")?;
    fs::set_permissions(&short, fs::Permissions::from_mode(0o400))?;
    assert_eq!(
        read_token_file(short.to_str().ok_or("utf8")?)
            .err()
            .map(|e| e.code),
        Some("weak_token")
    );
    Ok(())
}

#[test]
fn h1_hardlinks_fifos_sockets_and_swap_race_never_escape() -> TestResult {
    let (td, cfg, helper) = setup()?;
    let outside = td.path().join("outside");
    fs::create_dir(&outside)?;
    let victim_reg = outside.join("victim.txt");
    fs::write(&victim_reg, "keep\n")?;
    fs::set_permissions(&victim_reg, fs::Permissions::from_mode(0o666))?;
    let victim_fifo = outside.join("victim.fifo");
    mkfifo(&victim_fifo)?;
    fs::set_permissions(&victim_fifo, fs::Permissions::from_mode(0o666))?;

    // 1. Hardlinked regular file refused for both chown_worktree and seal_git
    let (tree, _home) = mk_worktree(&cfg.workspace_root, RUN_ID)?;
    fs::hard_link(&victim_reg, tree.join("hl-reg"))?;
    for op in ["chown_worktree", "seal_git"] {
        let r = call_raw(
            &helper,
            json!({"schema_version": 1, "op": op, "token": TEST_TOKEN, "run_id": RUN_ID}),
        )?;
        assert_eq!(r.get("ok"), Some(&json!(false)), "hardlinked reg must fail in {op}");
    }
    assert_eq!(fs::metadata(&victim_reg)?.permissions().mode() & 0o777, 0o666);
    fs::remove_file(tree.join("hl-reg"))?;

    // 2. Hardlinked FIFO refused for both chown_worktree and seal_git (H1 repro)
    fs::hard_link(&victim_fifo, tree.join("hl-fifo"))?;
    thread::sleep(std::time::Duration::from_millis(15));
    let before_fifo_ctime = fs::metadata(&victim_fifo)?.ctime_nsec();
    for op in ["chown_worktree", "seal_git"] {
        let r = call_raw(
            &helper,
            json!({"schema_version": 1, "op": op, "token": TEST_TOKEN, "run_id": RUN_ID}),
        )?;
        assert_eq!(r.get("ok"), Some(&json!(false)), "hardlinked fifo must fail in {op}");
    }
    assert_eq!(fs::metadata(&victim_fifo)?.ctime_nsec(), before_fifo_ctime);
    fs::remove_file(tree.join("hl-fifo"))?;

    // 3. Single-link FIFO and Unix socket refused outright in strict helper mode
    mkfifo(&tree.join("single.fifo"))?;
    let r = call_raw(
        &helper,
        json!({"schema_version": 1, "op": "chown_worktree", "token": TEST_TOKEN, "run_id": RUN_ID}),
    )?;
    assert_eq!(r.get("ok"), Some(&json!(false)));
    fs::remove_file(tree.join("single.fifo"))?;

    let _sock = UnixListener::bind(tree.join("single.sock"))?;
    let r = call_raw(
        &helper,
        json!({"schema_version": 1, "op": "seal_git", "token": TEST_TOKEN, "run_id": RUN_ID}),
    )?;
    assert_eq!(r.get("ok"), Some(&json!(false)));
    fs::remove_file(tree.join("single.sock"))?;

    // 4. Multi-threaded race: stage hardlink and symlink OUTSIDE `tree` so the walk always
    // reaches `race-entry` (not `.staging-hl` sorted before `r`), and assert both ok and err counts.
    let target_name = tree.join("race-entry");
    let staging_hl = outside.join(".staging-hl");
    let staging_sym = outside.join(".staging-sym");
    fs::hard_link(&victim_reg, &staging_hl)?;
    symlink(&outside, &staging_sym)?;
    fs::rename(&staging_sym, &target_name)?;

    let before_reg_meta = fs::metadata(&victim_reg)?;
    let before_reg_mode = before_reg_meta.permissions().mode() & 0o777;
    let before_reg_uid = before_reg_meta.uid();
    let before_reg_gid = before_reg_meta.gid();
    thread::sleep(std::time::Duration::from_millis(15));

    let stop_race = Arc::new(AtomicBool::new(false));
    let stop_flag = Arc::clone(&stop_race);
    let race_entry = target_name.clone();
    let race_hl = staging_hl;
    let race_sym = staging_sym;
    let swapper = thread::spawn(move || {
        while !stop_flag.load(Ordering::Relaxed) {
            let _ = fs::rename(&race_entry, &race_sym);
            let _ = fs::rename(&race_hl, &race_entry);
            let _ = fs::rename(&race_entry, &race_hl);
            let _ = fs::rename(&race_sym, &race_entry);
        }
    });

    let mut ok_count = 0usize;
    let mut err_count = 0usize;
    for _ in 0..500 {
        for payload in [
            json!({"schema_version": 1, "op": "chown_worktree", "token": TEST_TOKEN, "run_id": RUN_ID, "target": "tree"}),
            json!({"schema_version": 1, "op": "seal_git", "token": TEST_TOKEN, "run_id": RUN_ID, "scope": "tree"}),
        ] {
            if let Ok(resp) = call_raw(&helper, payload) {
                if resp.get("ok") == Some(&json!(true)) {
                    ok_count += 1;
                } else {
                    err_count += 1;
                }
            }
        }
    }
    assert!(
        ok_count > 0 && err_count > 0,
        "expected race to hit both symlink (ok) and hardlink (err) states, got ok={ok_count} err={err_count}"
    );
    stop_race.store(true, Ordering::Relaxed);
    swapper.join().map_err(|_| "swapper thread panicked")?;

    // Note: POSIX rename() itself updates the renamed inode's ctime in the swapper thread,
    // so assert ownership, mode (0666 — seal_git would strip 0o022 if it ever touched victim_reg),
    // and content are completely unchanged after 500 concurrent chown_worktree + seal_git cycles.
    let after_reg = fs::metadata(&victim_reg)?;
    assert_eq!(
        after_reg.permissions().mode() & 0o777,
        before_reg_mode,
        "external victim mode changed during race"
    );
    assert_eq!(after_reg.uid(), before_reg_uid, "external victim uid changed");
    assert_eq!(after_reg.gid(), before_reg_gid, "external victim gid changed");
    assert_eq!(fs::read_to_string(&victim_reg)?, "keep\n");
    Ok(())
}

#[test]
fn path_escapes_canonical_uuid_and_symlinks_refused() -> TestResult {
    let (td, cfg, helper) = setup()?;
    let outside = td.path().join("outside");
    fs::create_dir(&outside)?;
    let secret = outside.join("victim.txt");
    fs::write(&secret, "untouched\n")?;
    fs::set_permissions(&secret, fs::Permissions::from_mode(0o666))?;

    for bad_id in [
        "../outside",
        "..",
        ".",
        "/etc/passwd",
        ".harness-home",
        "11111111-2222-4333-8444-55555555555/",
        "11111111-2222-4333-8444-55555555555A",
        "------------------------------------",
        "a----------------------------------a",
        "11111111222243338444555555555555aaaa",
        "short-id",
    ] {
        assert!(validate_run_id(bad_id).is_err(), "{bad_id:?}");
        let r = call_raw(
            &helper,
            json!({"schema_version": 1, "op": "chown_worktree", "token": TEST_TOKEN, "run_id": bad_id}),
        )?;
        assert_eq!(r.get("error"), Some(&json!("invalid_run_id")));
    }

    for bad_root in [
        "/",
        "/etc",
        "/etc/passwd",
        "/proc/1",
        "/var/lib/noevia-diary",
        "/state/diary",
        "/backup-src/diary",
        "/tmp/diary_ro",
        "/tmp/../etc",
    ] {
        assert!(validate_safe_abs_path(bad_root, "bad").is_err(), "{bad_root}");
    }

    let sym_root = td.path().join("sym-root");
    symlink(&outside, &sym_root)?;
    let sym_cfg = HelperConfig::new(
        cfg.socket_path.clone(),
        0o660,
        None,
        Zeroizing::new(TEST_TOKEN.to_string()),
        sym_root,
        self_ids(),
        self_ids(),
    )?;
    assert_eq!(
        WorktreeHelper::open(sym_cfg).err().map(|e| e.code),
        Some("root_is_alias")
    );

    symlink(&outside, cfg.workspace_root.join(RUN_ID))?;
    for op in ["chown_worktree", "seal_git", "cleanup_worktree"] {
        let r = call_raw(
            &helper,
            json!({"schema_version": 1, "op": op, "token": TEST_TOKEN, "run_id": RUN_ID}),
        )?;
        assert_eq!(r.get("error"), Some(&json!("symlink_or_not_dir")), "{op}");
    }
    assert!(secret.exists());
    assert_eq!(fs::metadata(&secret)?.permissions().mode() & 0o777, 0o666);

    let (tree2, _home2) = mk_worktree(&cfg.workspace_root, OTHER_ID)?;
    fs::remove_dir_all(cfg.workspace_root.join(".harness-home").join(OTHER_ID))?;
    symlink(
        &outside,
        cfg.workspace_root.join(".harness-home").join(OTHER_ID),
    )?;
    let r = call_raw(
        &helper,
        json!({"schema_version": 1, "op": "chown_worktree", "token": TEST_TOKEN, "run_id": OTHER_ID}),
    )?;
    assert_eq!(r.get("error"), Some(&json!("symlink_or_not_dir")));
    let r = call_raw(
        &helper,
        json!({"schema_version": 1, "op": "cleanup_worktree", "token": TEST_TOKEN, "run_id": OTHER_ID, "target": "home"}),
    )?;
    assert_eq!(r.get("error"), Some(&json!("symlink_or_not_dir")));
    assert!(secret.exists());

    fs::remove_dir_all(tree2.join(".git"))?;
    symlink(&outside, tree2.join(".git"))?;
    let r = call_raw(
        &helper,
        json!({"schema_version": 1, "op": "seal_git", "token": TEST_TOKEN, "run_id": OTHER_ID, "scope": "git"}),
    )?;
    assert_eq!(r.get("error"), Some(&json!("symlink_or_not_dir")));
    assert_eq!(fs::metadata(&secret)?.permissions().mode() & 0o777, 0o666);

    let inner_link = tree2.join("escape");
    symlink(&outside, &inner_link)?;
    let r = call_raw(
        &helper,
        json!({"schema_version": 1, "op": "cleanup_worktree", "token": TEST_TOKEN, "run_id": OTHER_ID, "target": "tree"}),
    )?;
    assert_eq!(r.get("ok"), Some(&json!(true)));
    assert!(!tree2.exists());
    assert!(secret.exists());
    Ok(())
}

#[test]
fn m1_from_lookup_requires_peer_uid_and_bind_listener_checks_parent() -> TestResult {
    let (td, cfg, _helper) = setup()?;
    let tok = td.path().join("t.tok");
    fs::write(&tok, TEST_TOKEN)?;
    fs::set_permissions(&tok, fs::Permissions::from_mode(0o400))?;

    let mut base: HashMap<&str, String> = HashMap::new();
    base.insert("WORKTREE_HELPER_SOCKET", cfg.socket_path.to_string_lossy().into_owned());
    base.insert("WORKTREE_HELPER_TOKEN_FILE", tok.to_string_lossy().into_owned());
    base.insert("WORKTREE_HELPER_ROOT", cfg.workspace_root.to_string_lossy().into_owned());

    // Unset WORKTREE_HELPER_PEER_UID fails closed
    assert_eq!(
        HelperConfig::from_lookup(|k| base.get(k).cloned())
            .err()
            .map(|e| e.code),
        Some("missing_peer_uid")
    );
    // Blank / whitespace WORKTREE_HELPER_PEER_UID fails closed
    for blank in ["", "   "] {
        let mut m = base.clone();
        m.insert("WORKTREE_HELPER_PEER_UID", blank.to_string());
        assert_eq!(
            HelperConfig::from_lookup(|k| m.get(k).cloned())
                .err()
                .map(|e| e.code),
            Some("missing_peer_uid")
        );
    }
    // Valid WORKTREE_HELPER_PEER_UID succeeds
    let mut good = base;
    good.insert("WORKTREE_HELPER_PEER_UID", "10001".to_string());
    assert_eq!(
        HelperConfig::from_lookup(|k| good.get(k).cloned())?.peer_uid,
        Some(10001)
    );

    // Reject insecure socket parent modes (0770, 0755, 0777) and symlinked parent
    let sock_dir = td.path().join("bad-sock");
    fs::create_dir(&sock_dir)?;
    for bad_mode in [0o770, 0o755, 0o777] {
        fs::set_permissions(&sock_dir, fs::Permissions::from_mode(bad_mode))?;
        let mut c = cfg.clone();
        c.socket_path = sock_dir.join("h.sock");
        assert_eq!(
            bind_listener(&c).err().map(|e| e.code),
            Some("socket_parent_insecure"),
            "mode {bad_mode:o}"
        );
    }
    let sym_parent = td.path().join("sym-sock");
    symlink(&sock_dir, &sym_parent)?;
    let mut c = cfg;
    c.socket_path = sym_parent.join("h.sock");
    assert_eq!(
        bind_listener(&c).err().map(|e| e.code),
        Some("socket_parent_alias")
    );
    Ok(())
}

#[test]
fn unix_socket_round_trip_mode_and_peercred() -> TestResult {
    let (_td, cfg, helper) = setup()?;
    let (_tree, _home) = mk_worktree(&cfg.workspace_root, RUN_ID)?;
    let listener = bind_listener(&cfg)?;
    let mode = fs::metadata(&cfg.socket_path)?.permissions().mode() & 0o777;
    assert_eq!(mode, 0o660);

    let stop = Arc::new(AtomicBool::new(false));
    let stop_srv = Arc::clone(&stop);
    let h = Arc::new(helper);
    let srv = thread::spawn(move || serve(h, listener, stop_srv));

    let req = format!(
        "{}\n",
        json!({"schema_version": 1, "op": "chown_worktree", "token": TEST_TOKEN, "run_id": RUN_ID})
    );
    let resp = send_line(&cfg.socket_path, req.as_bytes())?;
    assert_eq!(resp.get("ok"), Some(&json!(true)));

    let bad = format!(
        "{}\n",
        json!({"schema_version": 1, "op": "seal_git", "token": "bad", "run_id": RUN_ID})
    );
    let resp = send_line(&cfg.socket_path, bad.as_bytes())?;
    assert_eq!(resp.get("ok"), Some(&json!(false)));
    assert_eq!(resp.get("error"), Some(&json!("unauthorized")));

    stop.store(true, Ordering::Release);
    let join_res = srv.join().map_err(|_| "server thread panicked")?;
    join_res?;
    assert!(!cfg.socket_path.exists());

    let mut wrong_cfg = cfg;
    let self_uid = rustix::process::geteuid().as_raw();
    wrong_cfg.peer_uid = Some(if self_uid == 12345 { 12346 } else { 12345 });
    let wrong_helper = Arc::new(WorktreeHelper::open(wrong_cfg.clone())?);
    let wrong_listener = bind_listener(&wrong_cfg)?;
    let stop2 = Arc::new(AtomicBool::new(false));
    let stop2_srv = Arc::clone(&stop2);
    let srv2 = thread::spawn(move || serve(wrong_helper, wrong_listener, stop2_srv));
    let resp = send_line(&wrong_cfg.socket_path, req.as_bytes())?;
    assert_eq!(resp.get("error"), Some(&json!("peer_uid_mismatch")));
    stop2.store(true, Ordering::Release);
    let join_res2 = srv2.join().map_err(|_| "server2 thread panicked")?;
    join_res2?;
    Ok(())
}

#[test]
fn config_rejects_zero_ids_and_stale_regular_file_socket() -> TestResult {
    let (td, cfg, _helper) = setup()?;
    let root = cfg.workspace_root.clone();
    let sock = cfg.socket_path.clone();
    assert!(HelperConfig::new(
        sock.clone(),
        0o660,
        None,
        Zeroizing::new(TEST_TOKEN.into()),
        root.clone(),
        Ids { uid: 0, gid: 1000 },
        self_ids(),
    )
    .is_err());
    assert!(HelperConfig::new(
        sock.clone(),
        0o660,
        None,
        Zeroizing::new(TEST_TOKEN.into()),
        root.clone(),
        self_ids(),
        Ids { uid: 10001, gid: 0 },
    )
    .is_err());
    assert!(HelperConfig::new(
        sock,
        0o666,
        None,
        Zeroizing::new(TEST_TOKEN.into()),
        root,
        self_ids(),
        self_ids(),
    )
    .is_err());

    let fake_sock = td.path().join("sock/regular.sock");
    fs::write(&fake_sock, "not a socket")?;
    let mut bad_cfg = cfg;
    bad_cfg.socket_path = fake_sock;
    assert_eq!(
        bind_listener(&bad_cfg).err().map(|e| e.code),
        Some("stale_socket_unsafe")
    );
    Ok(())
}

#[test]
fn m2_replaced_socket_is_not_unlinked_on_shutdown() -> TestResult {
    let (_td, cfg, helper) = setup()?;
    let bound = bind_listener(&cfg)?;
    let orig_ino = bound.ino();
    let stop = Arc::new(AtomicBool::new(false));
    let stop_srv = Arc::clone(&stop);
    let h = Arc::new(helper);
    let srv = thread::spawn(move || serve(h, bound, stop_srv));

    // Simulate a replacement process atomically replacing helper.sock with a new socket inode.
    let replacement = cfg.socket_path.with_extension("replacement");
    let _new_listener = UnixListener::bind(&replacement)?;
    let new_ino = fs::symlink_metadata(&replacement)?.ino();
    assert_ne!(orig_ino, new_ino);
    fs::rename(&replacement, &cfg.socket_path)?;

    stop.store(true, Ordering::Release);
    let res = srv.join().map_err(|_| "server thread panicked")?;
    res?;

    assert!(
        cfg.socket_path.exists(),
        "stopping old helper must NOT unlink replacement socket"
    );
    assert_eq!(fs::symlink_metadata(&cfg.socket_path)?.ino(), new_ino);
    Ok(())
}

#[test]
fn h1_peer_gid_mismatch_is_refused() -> TestResult {
    let (_td, mut cfg, _helper) = setup()?;
    let self_gid = rustix::process::getegid().as_raw();
    cfg.peer_gid = Some(if self_gid == 12345 { 12346 } else { 12345 });
    let helper = Arc::new(WorktreeHelper::open(cfg.clone())?);
    let bound = bind_listener(&cfg)?;
    let stop = Arc::new(AtomicBool::new(false));
    let stop_srv = Arc::clone(&stop);
    let srv = thread::spawn(move || serve(helper, bound, stop_srv));

    let req = format!(
        "{}\n",
        json!({"schema_version": 1, "op": "chown_worktree", "token": TEST_TOKEN, "run_id": RUN_ID})
    );
    let resp = send_line(&cfg.socket_path, req.as_bytes())?;
    assert_eq!(resp.get("error"), Some(&json!("peer_gid_mismatch")));
    stop.store(true, Ordering::Release);
    let res = srv.join().map_err(|_| "server thread panicked")?;
    res?;
    Ok(())
}

#[test]
fn l1_stale_bind_dirs_cleaned_without_following_symlinks() -> TestResult {
    let (_td, cfg, _helper) = setup()?;
    let sock_dir = cfg.socket_path.parent().ok_or("no socket parent")?;

    // Stale staging dir (`.bind-1-0`) with a leftover socket owned by us must be removed.
    let stale = sock_dir.join(".bind-1-0");
    fs::create_dir(&stale)?;
    fs::set_permissions(&stale, fs::Permissions::from_mode(0o700))?;
    let _stale_sock = UnixListener::bind(stale.join("s"))?;
    drop(_stale_sock);

    // Symlink named `.bind-link` pointing to an outside directory must NOT be removed or followed.
    let outside = tempfile::tempdir()?;
    let keep_file = outside.path().join("keep");
    fs::write(&keep_file, "ok")?;
    let sym = sock_dir.join(".bind-link");
    std::os::unix::fs::symlink(outside.path(), &sym)?;

    // Non-empty `.bind-extra` containing a regular file must be left untouched.
    let nonempty = sock_dir.join(".bind-extra");
    fs::create_dir(&nonempty)?;
    fs::set_permissions(&nonempty, fs::Permissions::from_mode(0o700))?;
    fs::write(nonempty.join("note"), "leave-me")?;

    let bound = bind_listener(&cfg)?;
    assert!(!stale.exists(), "stale .bind-1-0 staging dir should be removed");
    assert!(
        sym.symlink_metadata().is_ok(),
        "symlink .bind-* must not be removed"
    );
    assert!(keep_file.exists(), "symlink target must not be touched");
    assert!(
        nonempty.join("note").exists(),
        "non-empty .bind-* with regular file must be left untouched"
    );
    bound.unlink_if_same();
    Ok(())
}

#[test]
fn l2_peer_gid_checked_independently_when_peer_uid_is_none() -> TestResult {
    let (_td, mut cfg, _helper) = setup()?;
    let self_gid = rustix::process::getegid().as_raw();
    cfg.peer_uid = None;
    cfg.peer_gid = Some(if self_gid == 12345 { 12346 } else { 12345 });
    let helper = Arc::new(WorktreeHelper::open(cfg.clone())?);
    let bound = bind_listener(&cfg)?;
    let stop = Arc::new(AtomicBool::new(false));
    let stop_srv = Arc::clone(&stop);
    let srv = thread::spawn(move || serve(helper, bound, stop_srv));

    let req = format!(
        "{}\n",
        json!({"schema_version": 1, "op": "chown_worktree", "token": TEST_TOKEN, "run_id": RUN_ID})
    );
    let resp = send_line(&cfg.socket_path, req.as_bytes())?;
    assert_eq!(resp.get("error"), Some(&json!("peer_gid_mismatch")));
    stop.store(true, Ordering::Release);
    let res = srv.join().map_err(|_| "server thread panicked")?;
    res?;
    Ok(())
}
