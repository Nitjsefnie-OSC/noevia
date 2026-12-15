//! SEC-1 R2: a deleted account's CLI sign-ins are wiped even when the runner cannot do it at once.
//!
//! The account's id is written to `cli-wipe-pending` in the data directory (one id per line, 0600; an id is an opaque
//! account id, never a credential) **before** the account row is deleted and before the first wipe try (write-ahead,
//! T2 F2): a restart, a cutover or a dropped request between the delete and the wipe can no longer lose it. A wipe the
//! runner acknowledges removes the line ([`forget`]); otherwise a sweep, at start and every 60 s, asks again. The sweep
//! never wipes an account whose row still exists (a deletion that was refused, or one still in flight), and it skips
//! an id when the database cannot answer.
//!
//! Every change to the file is one read-modify-write under [`LOCK`] (#3942), and a change never starts from a list it
//! could not read whole: any read error except a missing file fails the change, so a bad moment cannot erase the other
//! pending wipes (T2 F1). One undecodable line costs only that line. The rename is followed by an fsync of the
//! directory, so a power cut does not undo it (T2 F3).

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

/// An account id as the file keeps it (T2 F4): 1 to 128 of `[A-Za-z0-9_-]`.
pub fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// The ids in the file. `Ok(empty)` only when there is no file; any other read error is an error (T2 F1). A line that is
/// not a valid id (bad bytes included) is skipped on its own.
pub fn read_ids(dir: &Path) -> std::io::Result<Vec<String>> {
    let bytes = match std::fs::read(file(dir)) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e),
    };
    let mut ids: Vec<String> = bytes
        .split(|&b| b == b'\n')
        .filter_map(|l| std::str::from_utf8(l).ok())
        .map(str::trim)
        .filter(|l| valid_id(l))
        .map(str::to_owned)
        .collect();
    ids.sort();
    ids.dedup();
    Ok(ids)
}

/// The ids waiting, for the sweep (lenient: unreadable = nothing to do this round).
pub fn list(dir: &Path) -> Vec<String> {
    read_ids(dir).unwrap_or_default()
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
    std::fs::rename(tmp, target)?;
    // T2 F3: the rename itself is durable only once the directory is.
    std::fs::File::open(dir)?.sync_all()
}

/// Remembers `id` (write-ahead: before the account row is deleted). An invalid id is refused, never silently dropped.
pub fn record(dir: &Path, id: &str) -> std::io::Result<()> {
    if !valid_id(id) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "not an account id",
        ));
    }
    let _guard = locked();
    let mut ids = read_ids(dir)?;
    if !ids.iter().any(|i| i == id) {
        ids.push(id.to_owned());
    }
    write(dir, &ids)
}

/// Forgets `id`: its wipe was acknowledged, or its deletion did not happen.
pub fn forget(dir: &Path, id: &str) -> std::io::Result<()> {
    let _guard = locked();
    let ids: Vec<String> = read_ids(dir)?.into_iter().filter(|i| i != id).collect();
    write(dir, &ids)
}

/// The account deletion's CLI step (write-ahead, T2 F2): `id` is on disk before the first wipe try (the caller has
/// usually recorded it already, before the delete), every try is made, and only an acknowledged wipe forgets it.
pub async fn wipe_now<F, Fut>(dir: &Path, id: &str, mut wipe: F) -> bool
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = bool>,
{
    if let Err(e) = record(dir, id) {
        eprintln!("noevia-server: a deleted account's CLI wipe could not be remembered ({e}); trying it now");
    }
    for wait in [0u64, 200, 1000] {
        if wait > 0 {
            tokio::time::sleep(Duration::from_millis(wait)).await;
        }
        if wipe().await {
            if let Err(e) = forget(dir, id) {
                eprintln!("noevia-server: a CLI wipe was done but could not be crossed off ({e}); the sweep repeats it harmlessly");
            }
            return true;
        }
    }
    eprintln!("noevia-server: a deleted account's CLI sign-ins are not wiped yet; the sweep asks the runner again");
    false
}

/// One pass: for every waiting id whose account row is gone (`exists` = `Some(false)`), asks `wipe` and forgets the
/// ones it acknowledged. An account that still exists, or a database that cannot answer (`None`), is skipped. Returns
/// how many are still waiting.
pub async fn sweep_with<E, F, Fut>(dir: &Path, exists: E, mut wipe: F) -> usize
where
    E: Fn(&str) -> Option<bool>,
    F: FnMut(String) -> Fut,
    Fut: std::future::Future<Output = bool>,
{
    let mut left = 0;
    for id in list(dir) {
        if exists(&id) != Some(false) {
            left += 1;
            continue;
        }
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

/// Whether the account row exists: `None` when the database cannot answer.
fn account_exists(app: &crate::App, id: &str) -> Option<bool> {
    let w = app.writes.writer().ok()?;
    w.read(|r| {
        r.row("SELECT 1 FROM users WHERE id=?1", [id], |row| {
            row.get::<_, i64>(0)
        })
    })
    .ok()
    .map(|row| row.is_some())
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
                let probe = std::sync::Arc::clone(&app);
                let app2 = std::sync::Arc::clone(&app);
                let left = sweep_with(
                    &dir,
                    move |id| account_exists(&probe, id),
                    |id| {
                        let app = std::sync::Arc::clone(&app2);
                        async move { crate::cli_provider_routes::wipe(&app, &id).await.is_ok() }
                    },
                )
                .await;
                if left > 0 {
                    eprintln!("noevia-server: {left} account(s) still wait for the CLI runner to wipe their sign-ins");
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

    const GONE: fn(&str) -> Option<bool> = |_| Some(false);

    #[tokio::test]
    async fn a_failed_wipe_is_remembered_and_wiped_when_the_runner_answers() {
        let d = tempfile::tempdir().unwrap();
        record(d.path(), "u_alpha").unwrap();
        record(d.path(), "u_beta").unwrap();
        record(d.path(), "u_alpha").unwrap();
        assert_eq!(list(d.path()), vec!["u_alpha", "u_beta"], "deduplicated");
        assert_eq!(sweep_with(d.path(), GONE, |_| async { false }).await, 2);
        assert_eq!(list(d.path()).len(), 2);
        assert_eq!(
            sweep_with(d.path(), GONE, |id| async move { id == "u_alpha" }).await,
            1
        );
        assert_eq!(list(d.path()), vec!["u_beta"]);
        assert_eq!(sweep_with(d.path(), GONE, |_| async { true }).await, 0);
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

    /// T2 F1: one undecodable byte costs one line, never the whole list.
    #[test]
    fn a_bad_line_does_not_erase_the_other_pending_wipes() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(file(d.path()), b"u_old1\nu_\xff\xfebad\nu_old2\n").unwrap();
        record(d.path(), "u_new").unwrap();
        assert_eq!(list(d.path()), vec!["u_new", "u_old1", "u_old2"]);
    }

    /// T2 F1: a list that cannot be read is not rewritten: record and forget fail and the file stays as it was.
    #[test]
    fn an_unreadable_list_is_never_overwritten() {
        let d = tempfile::tempdir().unwrap();
        record(d.path(), "u_keep").unwrap();
        // A directory where the file should be: every read fails with something other than NotFound, as root too.
        std::fs::remove_file(file(d.path())).unwrap();
        std::fs::create_dir(file(d.path())).unwrap();
        assert!(read_ids(d.path()).is_err());
        assert!(
            record(d.path(), "u_new").is_err(),
            "record must not start from an empty list"
        );
        assert!(forget(d.path(), "u_keep").is_err());
        assert!(file(d.path()).is_dir(), "nothing was written over it");
        std::fs::remove_dir(file(d.path())).unwrap();
        assert!(
            read_ids(d.path()).unwrap().is_empty(),
            "a missing file is an empty list"
        );
    }

    /// T2 F1: a list that cannot be read (but could be replaced) is never replaced by a list that lost its ids.
    #[cfg(unix)]
    #[test]
    fn a_list_that_cannot_be_read_is_never_replaced() {
        use std::os::unix::fs::PermissionsExt;
        let d = tempfile::tempdir().unwrap();
        record(d.path(), "u_keep").unwrap();
        std::fs::set_permissions(file(d.path()), std::fs::Permissions::from_mode(0o000)).unwrap();
        if std::fs::read(file(d.path())).is_ok() {
            println!("SKIPPED (root reads a 0000 file; the directory case above still runs)");
            return;
        }
        assert!(record(d.path(), "u_new").is_err());
        assert!(forget(d.path(), "u_keep").is_err());
        std::fs::set_permissions(file(d.path()), std::fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(
            read_ids(d.path()).unwrap(),
            vec!["u_keep".to_string()],
            "the list was not replaced"
        );
    }

    /// T2 F4: an id the file would drop is refused, not silently lost.
    #[test]
    fn an_invalid_id_is_refused() {
        let d = tempfile::tempdir().unwrap();
        for bad in ["", "../etc", "a b", "u\n2", &"x".repeat(129)] {
            let e = record(d.path(), bad).unwrap_err();
            assert_eq!(e.kind(), std::io::ErrorKind::InvalidInput, "{bad:?}");
        }
        assert!(!file(d.path()).exists());
    }

    /// T2 F2: the id is on disk while the first wipe try is still running, and an acknowledged wipe crosses it off.
    #[tokio::test]
    async fn the_pending_wipe_is_written_before_the_first_try() {
        let d = tempfile::tempdir().unwrap();
        let dir = d.path().to_path_buf();
        let (tx, rx) = tokio::sync::oneshot::channel::<()>();
        let rx = std::sync::Arc::new(tokio::sync::Mutex::new(Some(rx)));
        let probe_dir = dir.clone();
        let task = tokio::spawn(async move {
            wipe_now(&dir, "u_gone", || {
                let rx = std::sync::Arc::clone(&rx);
                async move {
                    if let Some(rx) = rx.lock().await.take() {
                        let _ = rx.await;
                    }
                    true
                }
            })
            .await
        });
        // The wipe is blocked on the channel: the id must already be remembered.
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while list(&probe_dir) != vec!["u_gone"] {
            assert!(
                std::time::Instant::now() < deadline,
                "not recorded before the wipe"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        tx.send(()).unwrap();
        assert!(task.await.unwrap());
        assert!(
            list(&probe_dir).is_empty(),
            "the acknowledged wipe is crossed off"
        );
    }

    #[tokio::test]
    async fn three_failed_tries_leave_it_for_the_sweep() {
        let d = tempfile::tempdir().unwrap();
        assert!(!wipe_now(d.path(), "u_down", || async { false }).await);
        assert_eq!(list(d.path()), vec!["u_down"]);
    }

    /// Write-ahead's other side: the sweep never wipes an account whose row still exists, and skips when it cannot ask.
    #[tokio::test]
    async fn the_sweep_skips_live_accounts_and_an_unanswering_database() {
        let d = tempfile::tempdir().unwrap();
        record(d.path(), "u_live").unwrap();
        record(d.path(), "u_unknown").unwrap();
        let exists = |id: &str| match id {
            "u_live" => Some(true),
            _ => None,
        };
        let left = sweep_with(d.path(), exists, |id| async move {
            panic!("wiped {id}");
        })
        .await;
        assert_eq!(left, 2);
        assert_eq!(list(d.path()).len(), 2);
    }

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
            sweep_with(d.path(), GONE, |_| async { panic!("no wipe") }).await,
            0
        );
    }
}
