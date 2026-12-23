//! What a Diary lock does to the server's own jobs: the off-site backup goes on, the clean-up of deleted
//! accounts' Google connections waits, and a Code task still starts. Synthetic data and servers only.
//!
//! A binary of its own: work without a context asks every server alive in the process whether it is
//! locked, so a locked one here would refuse calls of unrelated tests.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]
#[path = "egress_support/mod.rs"]
mod egress_support;
#[path = "gdrive_support/mod.rs"]
mod support;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;
use support::*;

/// The owner's decision of 2026-12-22: the nightly copy keeps running while a service token holds a
/// Diary lock. `NOEVIA_DIARY_BACKGROUND_JOBS=block` and a whole-account lock both stop it. The
/// destination is an outside name that hangs up, so what counts is whether it was called at all.
#[tokio::test]
async fn the_nightly_copy_outlives_a_tokens_diary_lock_but_not_block_or_an_account_lock() {
    for (lock, jobs, called) in [
        (None, "", true),
        (Some(false), "", true),
        (Some(false), "block", false),
        (Some(true), "", false),
    ] {
        let (data, outside) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let key = outside.path().join("backup.key");
        std::fs::write(&key, BACKUP_KEY_HEX).unwrap();
        seed(data.path());
        if let Some(whole_account) = lock {
            diary_lock(data.path(), whole_account);
        }
        let outer = tokio::net::TcpListener::bind("[::1]:0").await.unwrap();
        let endpoint = format!(
            "https://ip6-localhost:{}",
            outer.local_addr().unwrap().port()
        );
        let calls = Arc::new(AtomicUsize::new(0));
        let count = Arc::clone(&calls);
        tokio::spawn(async move {
            while outer.accept().await.is_ok() {
                count.fetch_add(1, Ordering::SeqCst);
            }
        });
        let env = [
            ("OFFSITE_BACKUP_S3_ENDPOINT", endpoint),
            ("OFFSITE_BACKUP_S3_BUCKET", "b".to_string()),
            ("OFFSITE_BACKUP_S3_ACCESS_KEY_ID", "AKIASYNTHETIC".into()),
            ("OFFSITE_BACKUP_S3_SECRET_ACCESS_KEY", "synthetic".into()),
            ("OFFSITE_BACKUP_KEY_FILE", key.display().to_string()),
            ("NOEVIA_FEATURE_OFFSITE_BACKUP", "1".to_string()),
            ("OFFSITE_BACKUP_HOUR", "3".into()),
            ("OFFSITE_BACKUP_TIMEZONE", "UTC".into()),
            ("NOEVIA_DIARY_TAINT_SCOPE", "token".into()),
            ("NOEVIA_DIARY_BACKGROUND_JOBS", jobs.into()),
        ];
        let f = front(data.path(), "http://127.0.0.1:9", &env).await;
        let service = Arc::clone(f.app.offsite.as_ref().unwrap());
        let night = offsite_backup_format::days_from_civil(2026, 10, 30) * 86_400_000 + 12_600_000;
        assert!(
            service.tick_at(&f.app, Arc::new(move || night)).await,
            "due"
        );
        assert_eq!(
            calls.load(Ordering::SeqCst) > 0,
            called,
            "{lock:?} {jobs:?}"
        );
    }
}

/// At start a deleted account's connection is revoked at Google and then forgotten. Under a Diary
/// lock that call would be refused, so the record stays until it can be made.
#[tokio::test]
async fn a_diary_lock_postpones_the_clean_up_instead_of_losing_the_revoke() {
    let ghost = "dddddddd-dddd-dddd-dddd-dddddddddddd";
    for locked in [true, false] {
        let d = tempfile::tempdir().unwrap();
        let _db = seed(d.path());
        if locked {
            diary_lock(d.path(), false);
        }
        let up = upstream().await;
        install_oauth(&up, "x@example.test", Duration::ZERO);
        let scope = [("NOEVIA_DIARY_TAINT_SCOPE", "token".to_string())];
        let f = front(d.path(), &up.base(), &scope).await;
        let record = r#"{"refreshToken":"r-ghost","connectedAt":5}"#;
        plant_account_file(d.path(), ghost, record);
        let drive = Arc::clone(f.app.drive.as_ref().unwrap());
        drive.spawn_background(&f.app);
        for _ in 0..40 {
            if read_account_file(d.path(), ghost).is_none() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert_eq!(read_account_file(d.path(), ghost).is_some(), locked);
        let revoked = up.seen().iter().any(|s| s.path == "/revoke");
        assert_eq!(revoked, !locked);
    }
}

/// A Code task with the network asks for its grant on another thread. That thread knew no caller, so after
/// the first Diary read no such task started any more (503), for the owner's own browser too. The answer
/// core gives here is only its tune state; the sandbox is a dead port, so the run itself ends at once.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_owners_code_task_starts_under_a_tokens_diary_lock_and_not_under_an_account_lock() {
    for (lock, status) in [(None, 202), (Some(false), 202), (Some(true), 403)] {
        let Some(mut rig) = egress_support::rig(None) else {
            return;
        };
        let proxy = egress_issuer::testing::FakeProxy::new(rig.key_file.clone());
        let port = egress_support::serve_proxy(proxy).await;
        rig.env.insert("CODE_EGRESS_PORT".into(), port.to_string());
        let _db = seed(&rig.data);
        let home = rig.data.join("users").join(A);
        std::fs::create_dir_all(&home).unwrap();
        let project = r#"{"projects":[{"id":"qa","name":"QA","goal":"g","instructions":"i","pinned":false,"archived":false,"sourceFolders":[],"memories":[],"files":[],"routing":"auto","modes":["chat","code"],"toolboxes":["core"],"toolsMode":"auto","chats":[],"createdAt":1,"updatedAt":2}]}"#;
        std::fs::write(home.join("projects.json"), project).unwrap();
        if let Some(whole_account) = lock {
            diary_lock(&rig.data, whole_account);
        }
        let repo = rig.data.join("qa-repo");
        for args in [
            &["init", "-q", "-b", "main", repo.to_str().unwrap()][..],
            &[
                "-C",
                repo.to_str().unwrap(),
                "-c",
                "user.name=QA",
                "-c",
                "user.email=qa@example.invalid",
                "commit",
                "-q",
                "--allow-empty",
                "-m",
                "QA first",
            ],
        ] {
            let git = std::process::Command::new("git").args(args).status();
            assert!(git.unwrap().success());
        }
        let core = upstream().await;
        core.set(|_| {
            reply(
                "200 OK",
                r#"{"engine":null,"machine":false,"paused":false,"context":""}"#,
            )
        });
        let mut env: Vec<(&str, String)> = vec![
            ("NOEVIA_DIARY_TAINT_SCOPE", "token".into()),
            ("NOEVIA_LEGACY_UPSTREAM", core.base()),
            ("NOEVIA_FEATURE_CODE_HARNESS", "true".into()),
            ("CODE_REPOS", format!("qa-repo|{}", repo.display())),
            ("CODE_HARNESS_ENDPOINT", "127.0.0.1:9".into()),
            ("CODE_HARNESS_VERSION", "0.0.0-qa".into()),
            ("INFERENCE_BASE_URL", "http://127.0.0.1:9".into()),
        ];
        let kept = ["NOEVIA_START_ID", "NOEVIA_PROJECT_STORE_TOKEN"];
        env.extend(
            rig.env
                .iter()
                .filter(|(k, _)| k.starts_with("CODE_") || kept.contains(&k.as_str()))
                .map(|(k, v)| (k.as_str(), v.clone())),
        );
        let f = front(&rig.data, "http://127.0.0.1:9", &env).await;
        let egress = Arc::clone(f.app.code_egress.as_ref().unwrap());
        egress.start();
        for _ in 0..200 {
            if egress.status()["available"] == true {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert_eq!(egress.status()["available"], true);

        let task = r#"{"repository":"qa-repo","prompt":"QA","capabilities":["read_repository","network"],"domains":["example.com"]}"#;
        let r = send(f.addr, "POST", "/api/projects/qa/code", ADMIN, task).await;
        assert_eq!(r.status, status, "{lock:?}: {}", r.text);
        // Whoever asks without being known gets no grant while anything is locked. (Unlocked says nothing
        // here: such a call asks every server alive in this process.)
        let unknown = egress
            .grant("qa:unknown", &["example.com".to_string()])
            .await;
        assert!(unknown.is_err() || lock.is_none(), "{lock:?}");
    }
}

/// At start the server looks up its own name on the sandbox's network. With a Diary lock on file that was
/// refused: the Code relay fell back to loopback, out of the sandbox's reach, and the guard that keeps the
/// sandbox out of the app would have had no address to guard.
#[tokio::test]
async fn a_start_with_a_diary_lock_still_finds_the_servers_own_names() {
    let d = tempfile::tempdir().unwrap();
    let _db = seed(d.path());
    diary_lock(d.path(), false);
    let own = "ip6-localhost"; // a name the lock's own list of local ones doesn't have
    let port = std::net::TcpListener::bind("[::1]:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let env = [
        ("NOEVIA_DIARY_TAINT_SCOPE", "token".to_string()),
        ("NOEVIA_RUST_CODE_RELAY", "1".into()),
        ("CODE_EGRESS_HOST", own.into()),
        ("CODE_ENGINE_RELAY_PORT", port.to_string()),
    ];
    let f = front(d.path(), "http://127.0.0.1:9", &env).await;
    let other = noevia_server::egress::lookup_host(own, 0).await;
    assert!(
        other.is_err(),
        "the lock is there: every other lookup is refused"
    );

    let log: Arc<std::sync::Mutex<Vec<String>>> = Arc::default();
    let sink = Arc::clone(&log);
    noevia_server::code_relay::boot_with_log(
        &f.app,
        &|k: &str| env.iter().find(|(n, _)| *n == k).map(|(_, v)| v.clone()),
        || vec!["::1".to_string()],
        Arc::new(move |e| sink.lock().unwrap().extend(js_json::wtf16::stringify(&e))),
    )
    .await;
    let log = log.lock().unwrap().join("\n");
    assert!(
        log.contains("relay.listening") && log.contains("::1"),
        "{log}"
    );
    assert!(!log.contains("fallback"), "{log}");
    let guarded = noevia_server::code_net::system_lookup()(own.to_string()).await;
    assert_eq!(guarded, Ok(vec!["::1".to_string()]));
}
