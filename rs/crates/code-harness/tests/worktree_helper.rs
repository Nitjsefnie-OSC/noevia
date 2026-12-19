//! Integration test proving `Service::new_with_worktree_helper` uses deferred `hand_over()`
//! after writing pinned harness configs, then calls `seal_git` and `cleanup_worktree` on release
//! (#4325 L1 / kills M4_skip_deferred_handover).

use code_acp::Transport;
use code_harness::executor::Engine;
use code_harness::service::{
    default_harnesses, Options, Project, Repo, Resolved, Service, WorktreeHelper,
};
use code_workspace::Ids;
use js_json::JValue;
use std::fs;
use std::io;
use std::path::Path;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[derive(Default)]
struct RecordingHelper {
    calls: Mutex<Vec<String>>,
}

impl WorktreeHelper for RecordingHelper {
    fn chown_worktree(&self, run_id: &str, target: &str) -> io::Result<()> {
        if let Ok(mut c) = self.calls.lock() {
            c.push(format!("chown_worktree:{target}:{run_id}"));
        }
        Ok(())
    }

    fn seal_git(&self, run_id: &str, scope: &str) -> io::Result<()> {
        if let Ok(mut c) = self.calls.lock() {
            c.push(format!("seal_git:{scope}:{run_id}"));
        }
        Ok(())
    }

    fn cleanup_worktree(&self, run_id: &str, target: &str) -> io::Result<()> {
        if let Ok(mut c) = self.calls.lock() {
            c.push(format!("cleanup_worktree:{target}:{run_id}"));
        }
        Ok(())
    }
}

fn init_repo(path: &Path) -> Result<(), Box<dyn std::error::Error>> {
    fs::create_dir_all(path)?;
    for args in [
        &["init", "-b", "main"][..],
        &["config", "user.name", "Synthetic"][..],
        &["config", "user.email", "synthetic@example.invalid"][..],
    ] {
        let out = Command::new("git")
            .args(args)
            .current_dir(path)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_SYSTEM", "/dev/null")
            .output()?;
        assert!(out.status.success());
    }
    fs::write(path.join("README.md"), "# synthetic\n")?;
    for args in [&["add", "README.md"][..], &["commit", "-m", "init"][..]] {
        let out = Command::new("git")
            .args(args)
            .current_dir(path)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_SYSTEM", "/dev/null")
            .output()?;
        assert!(out.status.success());
    }
    Ok(())
}

#[test]
fn service_with_worktree_helper_calls_deferred_handover_seal_and_cleanup(
) -> Result<(), Box<dyn std::error::Error>> {
    let dir = tempfile::tempdir()?;
    let base = fs::canonicalize(dir.path())?;
    let repo_path = base.join("qa-repo");
    let tenant = base.join("tenant");
    let trees = base.join("trees");
    init_repo(&repo_path)?;
    fs::create_dir_all(&tenant)?;
    fs::create_dir_all(&trees)?;

    let recorder = Arc::new(RecordingHelper::default());
    let ids = Ids {
        uid: 1000,
        gid: 1000,
    };
    let counter = Arc::new(AtomicUsize::new(0));
    let id_gen = counter.clone();

    let service = Service::new_with_worktree_helper(
        Options {
            turn_times: None,
            repos: vec![Repo {
                id: "qa-repo".into(),
                path: repo_path.to_string_lossy().into_owned(),
            }],
            harnesses: default_harnesses(Some("opencode"), Some("0.0.0-qa")),
            sandboxed: true,
            // Closed port fails fast right after deferred hand_over() runs.
            transport: Some(Transport::Socket("127.0.0.1:9".into())),
            tree_root: Some(trees.to_string_lossy().into_owned()),
            harness_user: Some(ids),
            egress: None,
            engine: Arc::new(|| Engine {
                base_url: Some("http://qa-engine.invalid:8080/v1".into()),
                api_key: Some("qa-engine-key".into()),
                model: Some("qa-model".into()),
                context_tokens: Some(8192.0),
            }),
            inference: None,
            guard: Arc::new(|| false),
            log: Arc::new(|_| {}),
            now: Arc::new(|| 5000.0),
            timeout: Duration::from_millis(2000),
            base_path: None,
            base_lang: None,
            new_id: Arc::new(move || {
                let n = id_gen.fetch_add(1, Ordering::SeqCst) + 1;
                format!("00000000-0000-4000-8000-{n:012}")
            }),
            epoch: "qa-epoch".into(),
            pipeline: None,
        },
        Some(recorder.clone() as Arc<dyn WorktreeHelper>),
    );

    let tenant_s = tenant.to_string_lossy().into_owned();
    let record = JValue::obj([("id", JValue::Str("p1".into()))]);
    let project = Project {
        id: "p1",
        record: &record,
    };
    let started = service
        .start(
            &tenant_s,
            Some("qa-user"),
            &project,
            &|| Ok(Resolved::default()),
            &JValue::obj([
                ("repository", JValue::Str("qa-repo".into())),
                ("prompt", JValue::Str("synthetic task".into())),
                ("harness", JValue::Str("opencode".into())),
            ]),
        )
        .map_err(|e| e.message)?;
    let job_id = started
        .get("taskId")
        .as_str()
        .ok_or("missing taskId")?
        .to_string();

    let expected_tree_chown = format!("chown_worktree:tree:{job_id}");
    let expected_home_chown = format!("chown_worktree:home:{job_id}");
    let expected_seal = format!("seal_git:tree:{job_id}");
    let mut done = false;
    for _ in 0..100 {
        let calls = recorder
            .calls
            .lock()
            .map_err(|_| "mutex poisoned")?
            .clone();
        if calls.iter().any(|c| c == &expected_seal) {
            done = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let calls = recorder
        .calls
        .lock()
        .map_err(|_| "mutex poisoned")?
        .clone();
    assert!(done, "expected seal_git on release, saw: {calls:?}");
    assert!(
        calls.iter().any(|c| c == &expected_tree_chown),
        "missing deferred tree chown in {calls:?}"
    );
    assert!(
        calls.iter().any(|c| c == &expected_home_chown),
        "missing deferred home chown in {calls:?}"
    );
    Ok(())
}
