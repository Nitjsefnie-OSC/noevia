//! SEC-1 R2: a deleted account whose CLI sign-ins the runner could not wipe is remembered, and wiped later.
//!
//! `admin_user_routes::cleanup` asks the runner to wipe an account (its logins cancelled, each CLI's logout, its home
//! deleted, its uid retired) and gives up after three tries. If the runner was down or locked at that moment (the
//! nightly backup window, a volume not yet unlocked), the account's Claude or Google credentials would stay on the
//! volume for ever, under a hash nothing would ask for again. The id is now written to `cli-wipe-pending` in the data
//! directory (one account id per line, 0600; an id is an opaque account id, never a credential) and a sweep, at start
//! and every 60 s, asks again until the runner acknowledges. Removing a line is the only acknowledgement.
//!
//! Every change to the file is one read-modify-write under [`LOCK`]: an account deleted while the sweep forgets another
//! one is never dropped from the list (two unlocked writers would each rewrite the file from their own read, and the
//! later rename would lose the other's line).

use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// The sweep's period.
pub const TICK: Duration = Duration::from_secs(60);

/// Serialises every read-modify-write of the file (record, forget) in this process. The server is the only writer.
static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn locked() -> std::sync::MutexGuard<'static, ()> {
    // A panic while holding the lock leaves the file as it was (the rename is the commit), so a poisoned lock is safe.
    LOCK.lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn file(dir: &Path) -> PathBuf {
    dir.join("cli-wipe-pending")
}

/// The ids still waiting (an unreadable or missing file is an empty list).
pub fn list(dir: &Path) -> Vec<String> {
    std::fs::read_to_string(file(dir))
        .map(|t| {
            let mut ids: Vec<String> = t
                .lines()
                .map(str::trim)
                .filter(|l| {
                    !l.is_empty()
                        && l.bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
                })
                .map(str::to_owned)
                .collect();
            ids.sort();
            ids.dedup();
            ids
        })
        .unwrap_or_default()
}

fn write(dir: &Path, ids: &[String]) -> std::io::Result<()> {
    let target = file(dir);
    let tmp = dir.join("cli-wipe-pending.tmp");
    {
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create(true).truncate(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut opts, 0o600);
        let mut f = opts.open(&tmp)?;
        for id in ids {
            writeln!(f, "{id}")?;
        }
        f.sync_all()?;
    }
    std::fs::rename(tmp, target)
}

/// Remembers `id`. Fails closed only in the log: the account is already deleted, so the caller can do no more.
pub fn record(dir: &Path, id: &str) -> std::io::Result<()> {
    let _guard = locked();
    let mut ids = list(dir);
    if !ids.iter().any(|i| i == id) {
        ids.push(id.to_owned());
    }
    write(dir, &ids)
}

fn forget(dir: &Path, id: &str) -> std::io::Result<()> {
    let _guard = locked();
    let ids: Vec<String> = list(dir).into_iter().filter(|i| i != id).collect();
    write(dir, &ids)
}

/// One pass: asks `wipe` for every waiting id and forgets the ones it acknowledged. Returns how many are still waiting.
pub async fn sweep_with<F, Fut>(dir: &Path, mut wipe: F) -> usize
where
    F: FnMut(String) -> Fut,
    Fut: std::future::Future<Output = bool>,
{
    let mut left = 0;
    for id in list(dir) {
        if wipe(id.clone()).await {
            if forget(dir, &id).is_err() {
                left += 1;
            }
        } else {
            left += 1;
        }
    }
    left
}

/// The sweep the server runs: at start (after a short wait for the runner) and every [`TICK`].
pub fn spawn(app: &std::sync::Arc<crate::App>) {
    let (Some(dir), true) = (app.config.data_dir.clone(), app.config.cli_runner.is_some()) else {
        return;
    };
    let app = std::sync::Arc::clone(app);
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(5)).await;
        loop {
            let waiting = list(&dir).len();
            if waiting > 0 {
                let app = std::sync::Arc::clone(&app);
                let left = sweep_with(&dir, |id| {
                    let app = std::sync::Arc::clone(&app);
                    async move { crate::cli_provider_routes::wipe(&app, &id).await.is_ok() }
                })
                .await;
                if left > 0 {
                    eprintln!("noevia-server: {left} deleted account(s) still wait for the CLI runner to wipe their sign-ins");
                }
            }
            tokio::time::sleep(TICK).await;
        }
    });
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_failed_wipe_is_remembered_and_wiped_when_the_runner_answers() {
        let d = tempfile::tempdir().unwrap();
        record(d.path(), "u_alpha").unwrap();
        record(d.path(), "u_beta").unwrap();
        record(d.path(), "u_alpha").unwrap();
        assert_eq!(list(d.path()), vec!["u_alpha", "u_beta"], "deduplicated");
        // The runner is down: both stay.
        assert_eq!(sweep_with(d.path(), |_| async { false }).await, 2);
        assert_eq!(list(d.path()).len(), 2);
        // It answers for one account only: that one is forgotten.
        assert_eq!(
            sweep_with(d.path(), |id| async move { id == "u_alpha" }).await,
            1
        );
        assert_eq!(list(d.path()), vec!["u_beta"]);
        // Then for the other.
        assert_eq!(sweep_with(d.path(), |_| async { true }).await, 0);
        assert!(list(d.path()).is_empty());
    }

    #[test]
    fn the_file_is_private_and_junk_lines_are_ignored() {
        let d = tempfile::tempdir().unwrap();
        record(d.path(), "u_one").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(file(d.path()))
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(mode, 0o600);
        }
        std::fs::write(file(d.path()), "u_one\n../etc\n\n a b \nu_two\n").unwrap();
        assert_eq!(list(d.path()), vec!["u_one", "u_two"]);
    }

    /// SEC-1 R2 durability: accounts deleted at the same moment the sweep forgets acknowledged ones are all kept.
    /// Without the lock, concurrent read-modify-writes drop lines (and share one temporary file), so ids go missing
    /// or `record` fails.
    #[test]
    fn concurrent_records_and_forgets_lose_no_account() {
        let d = tempfile::tempdir().unwrap();
        let dir = d.path().to_path_buf();
        record(&dir, "u_gone").unwrap();
        let mut handles = Vec::new();
        for t in 0..8 {
            let dir = dir.clone();
            handles.push(std::thread::spawn(move || {
                for j in 0..40 {
                    record(&dir, &format!("u_t{t}_{j}")).unwrap();
                }
            }));
        }
        {
            let dir = dir.clone();
            handles.push(std::thread::spawn(move || {
                for _ in 0..200 {
                    forget(&dir, "u_gone").unwrap();
                }
            }));
        }
        for h in handles {
            h.join().unwrap();
        }
        let ids = list(&dir);
        assert_eq!(ids.len(), 8 * 40, "every deleted account is still waiting");
        assert!(!ids.iter().any(|i| i == "u_gone"));
    }

    #[tokio::test]
    async fn no_file_means_nothing_to_do() {
        let d = tempfile::tempdir().unwrap();
        assert_eq!(
            sweep_with(d.path(), |_| async { panic!("no wipe") }).await,
            0
        );
    }
}
