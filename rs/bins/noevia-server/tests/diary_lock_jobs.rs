//! What a Diary lock does to the server's own jobs: the off-site backup goes on, the clean-up of deleted
//! accounts' Google connections waits. Synthetic data and servers only.
//!
//! A binary of its own: work without a context asks every server alive in the process whether it is
//! locked, so a locked one here would refuse calls of unrelated tests.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]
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
