#![forbid(unsafe_code)]

use code_workspace::Ids;
use code_worktree_helper::{
    bind_listener, read_token_file, serve, validate_run_id, validate_safe_abs_path, HelperConfig,
    WorktreeHelper, MAX_REQUEST_BYTES,
};
use serde_json::{json, Value};
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::{symlink, PermissionsExt};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;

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
        TEST_TOKEN.to_string(),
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
fn token_auth_and_token_file_guards_enforced() -> TestResult {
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

    let good = td.path().join("good.tok");
    fs::write(&good, format!("{TEST_TOKEN}\n"))?;
    fs::set_permissions(&good, fs::Permissions::from_mode(0o640))?;
    assert_eq!(
        read_token_file(good.to_str().ok_or("utf8")?)?,
        TEST_TOKEN
    );

    let world = td.path().join("world.tok");
    fs::write(&world, TEST_TOKEN)?;
    fs::set_permissions(&world, fs::Permissions::from_mode(0o644))?;
    assert_eq!(
        read_token_file(world.to_str().ok_or("utf8")?)
            .err()
            .map(|e| e.code),
        Some("insecure_token_mode")
    );

    let link = td.path().join("link.tok");
    symlink(&good, &link)?;
    assert_eq!(
        read_token_file(link.to_str().ok_or("utf8")?)
            .err()
            .map(|e| e.code),
        Some("unreadable_token_file")
    );

    let short = td.path().join("short.tok");
    fs::write(&short, "too-short")?;
    fs::set_permissions(&short, fs::Permissions::from_mode(0o600))?;
    assert_eq!(
        read_token_file(short.to_str().ok_or("utf8")?)
            .err()
            .map(|e| e.code),
        Some("weak_token")
    );
    Ok(())
}

#[test]
fn path_escapes_and_symlinks_refused_and_never_followed() -> TestResult {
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
        "-1111111-2222-4333-8444-555555555555",
        "11111111-2222-4333-8444-55555555555-",
        "short-id",
    ] {
        assert!(validate_run_id(bad_id).is_err(), "{bad_id:?}");
        let r = call_raw(
            &helper,
            json!({"schema_version": 1, "op": "chown_worktree", "token": TEST_TOKEN, "run_id": bad_id}),
        )?;
        assert_eq!(r.get("error"), Some(&json!("invalid_run_id")));
    }

    for bad_root in ["/", "/etc", "/etc/passwd", "/proc/1", "/var/lib/noevia-diary", "/tmp/../etc"] {
        assert!(validate_safe_abs_path(bad_root, "bad").is_err(), "{bad_root}");
    }

    let sym_root = td.path().join("sym-root");
    symlink(&outside, &sym_root)?;
    let sym_cfg = HelperConfig::new(
        cfg.socket_path.clone(),
        0o660,
        None,
        TEST_TOKEN.to_string(),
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
        TEST_TOKEN.into(),
        root.clone(),
        Ids { uid: 0, gid: 1000 },
        self_ids(),
    )
    .is_err());
    assert!(HelperConfig::new(
        sock.clone(),
        0o660,
        None,
        TEST_TOKEN.into(),
        root.clone(),
        self_ids(),
        Ids { uid: 10001, gid: 0 },
    )
    .is_err());
    assert!(HelperConfig::new(
        sock,
        0o666,
        None,
        TEST_TOKEN.into(),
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
