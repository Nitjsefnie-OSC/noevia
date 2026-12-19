#![forbid(unsafe_code)]

use code_workspace::{git::Git, Claim, Ids, Options, Workspaces};
use code_worktree_helper::{bind_listener, serve, HelperConfig, WorktreeHelper};
use zeroize::Zeroizing;
use serde_json::{json, Value};
use std::fs;
use std::io::{self, BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const TEST_TOKEN: &str = "fedcba9876543210fedcba9876543210fedcba9876543210";
const TASK_ID: &str = "22222222-3333-4444-8555-666666666666";

fn self_ids() -> Ids {
    let uid = rustix::process::getuid().as_raw();
    let gid = rustix::process::getgid().as_raw();
    Ids {
        uid: if uid == 0 { 1000 } else { uid },
        gid: if gid == 0 { 1000 } else { gid },
    }
}

fn helper_rpc(sock: &Path, payload: Value) -> io::Result<()> {
    let mut stream = UnixStream::connect(sock)?;
    let mut bytes = serde_json::to_vec(&payload).map_err(io::Error::other)?;
    bytes.push(b'\n');
    stream.write_all(&bytes)?;
    stream.flush()?;
    let mut line = String::new();
    BufReader::new(stream).read_line(&mut line)?;
    let resp: Value = serde_json::from_str(&line).map_err(io::Error::other)?;
    if resp.get("ok") != Some(&json!(true)) {
        return Err(io::Error::other(format!("helper RPC failed: {resp}")));
    }
    Ok(())
}

fn run_git(dir: &Path, args: &[&str]) -> TestResult {
    let out = Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_SYSTEM", "/dev/null")
        .output()?;
    assert!(
        out.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    Ok(())
}

#[test]
fn unprivileged_synthetic_code_task_lifecycle_via_helper_socket() -> TestResult {
    let td = tempfile::tempdir()?;
    let repo = td.path().join("repo");
    let state = td.path().join("state");
    let trees = td.path().join("trees");
    let sock_dir = td.path().join("sock");
    fs::create_dir_all(&repo)?;
    fs::create_dir_all(&state)?;
    fs::create_dir_all(&trees)?;
    fs::create_dir_all(&sock_dir)?;
    fs::set_permissions(&sock_dir, fs::Permissions::from_mode(0o750))?;

    run_git(&repo, &["init", "-b", "main"])?;
    run_git(&repo, &["config", "user.name", "Synthetic"])?;
    run_git(&repo, &["config", "user.email", "synthetic@example.invalid"])?;
    fs::write(repo.join("README.md"), "# synthetic\n")?;
    run_git(&repo, &["add", "README.md"])?;
    run_git(&repo, &["commit", "-m", "initial"])?;

    let ids = self_ids();
    let sock = sock_dir.join("helper.sock");
    let cfg = HelperConfig::new(
        sock.clone(),
        0o660,
        Some(rustix::process::geteuid().as_raw()),
        Zeroizing::new(TEST_TOKEN.to_string()),
        trees.clone(),
        ids,
        ids,
    )?;
    let helper = Arc::new(WorktreeHelper::open(cfg.clone())?);
    let listener = bind_listener(&cfg)?;
    let stop = Arc::new(AtomicBool::new(false));
    let stop_srv = Arc::clone(&stop);
    let srv = thread::spawn(move || serve(helper, listener, stop_srv));

    let sock_chown = sock.clone();
    let sock_seal = sock.clone();
    let sock_clean = sock;
    let trees_chown = trees.clone();
    let trees_seal = trees.clone();
    let trees_clean = trees.clone();

    let ws = Workspaces::with(
        Options {
            dir: state.to_string_lossy().into_owned(),
            tree_root: Some(trees.to_string_lossy().into_owned()),
            owner: Some(ids),
            noevia: Some(ids),
            mode: None,
            epoch: "e2e-epoch".to_string(),
            change_max_buffer: None,
        },
        Box::new(|| 1_700_000_000_000.0),
        Git::default(),
        Box::new(move |target, _ids| {
            let parent = target
                .parent()
                .ok_or_else(|| io::Error::other("missing parent"))?;
            let run_id = target
                .file_name()
                .and_then(|n| n.to_str())
                .ok_or_else(|| io::Error::other("missing run_id"))?;
            let kind = if parent == trees_chown.as_path() {
                "tree"
            } else {
                assert_eq!(parent, trees_chown.join(".harness-home").as_path());
                "home"
            };
            helper_rpc(
                &sock_chown,
                json!({"schema_version": 1, "op": "chown_worktree", "token": TEST_TOKEN, "run_id": run_id, "target": kind}),
            )
        }),
    )
    .with_seal(Box::new(move |target, _ids| {
        assert_eq!(target.parent(), Some(trees_seal.as_path()));
        let run_id = target
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or_else(|| io::Error::other("missing run_id"))?;
        helper_rpc(
            &sock_seal,
            json!({"schema_version": 1, "op": "seal_git", "token": TEST_TOKEN, "run_id": run_id, "scope": "tree"}),
        )
    }))
    .with_cleaner(Box::new(move |target| {
        let parent = target
            .parent()
            .ok_or_else(|| io::Error::other("missing parent"))?;
        let run_id = target
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or_else(|| io::Error::other("missing run_id"))?;
        let kind = if parent == trees_clean.as_path() {
            "tree"
        } else {
            assert_eq!(parent, trees_clean.join(".harness-home").as_path());
            "home"
        };
        helper_rpc(
            &sock_clean,
            json!({"schema_version": 1, "op": "cleanup_worktree", "token": TEST_TOKEN, "run_id": run_id, "target": kind}),
        )
    }))
    .with_defer_handover(true);

    let claimed = ws.claim(Claim {
        task_id: TASK_ID,
        repo_path: repo.to_str().ok_or("utf8")?,
        branch: Some("task/e2e-helper"),
        capabilities: &[],
        domains: &[],
        pinned: &[],
    })
    .map_err(|e| e.message)?;
    let tree_path = claimed
        .get("path")
        .as_str()
        .ok_or("missing path")?
        .to_string();
    let home_path = claimed
        .get("home")
        .as_str()
        .ok_or("missing home")?
        .to_string();
    assert!(Path::new(&tree_path).is_dir());
    assert!(Path::new(&home_path).is_dir());

    fs::write(
        Path::new(&home_path).join("harness.json"),
        "{\"synthetic\":true}",
    )?;
    ws.hand_over(&tree_path, Some(&home_path))?;

    fs::write(
        Path::new(&tree_path).join("README.md"),
        "# synthetic\nupdated\n",
    )?;
    fs::set_permissions(
        Path::new(&tree_path).join(".git/config"),
        fs::Permissions::from_mode(0o666),
    )?;

    let released = ws.release(TASK_ID, false).map_err(|e| e.message)?;
    assert_eq!(released.get("status").as_str(), Some("released"));
    assert!(!Path::new(&tree_path).exists());
    assert!(!Path::new(&home_path).exists());

    let out = Command::new("git")
        .args(["show", "task/e2e-helper:README.md"])
        .current_dir(&repo)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_SYSTEM", "/dev/null")
        .output()?;
    assert!(out.status.success());
    assert_eq!(
        String::from_utf8_lossy(&out.stdout),
        "# synthetic\nupdated\n"
    );

    stop.store(true, Ordering::Release);
    let join_res = srv.join().map_err(|_| "server thread panicked")?;
    join_res?;
    Ok(())
}
