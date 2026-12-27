//! The optional GPU lock: an exclusive flock on a shared file (for example the eval queue's), held
//! from just before a backend starts until it is stopped and its containers are verified gone.

use rustix::fs::{flock, FlockOperation};
use std::path::Path;
use std::time::Duration;
use tokio::time::{sleep, Instant};

/// Holding the lock, until it is dropped.
#[derive(Debug)]
pub struct GpuLock {
    _file: std::fs::File,
}

/// Unlocked by hand, then closed: a program that is being started has a copy of every open file until it runs,
/// and closing ours alone would leave the lock taken for that long (noevia#4754).
impl Drop for GpuLock {
    fn drop(&mut self) {
        let _ = flock(&self._file, FlockOperation::Unlock);
    }
}

/// Try the lock every 250 ms until `wait` passes. `Err` says why it was not taken.
pub async fn acquire(path: &Path, wait: Duration) -> Result<GpuLock, String> {
    let file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(path)
        .map_err(|e| format!("gpu lock {}: {e}", path.display()))?;
    let deadline = Instant::now() + wait;
    loop {
        match flock(&file, FlockOperation::NonBlockingLockExclusive) {
            Ok(()) => return Ok(GpuLock { _file: file }),
            Err(e) if e == rustix::io::Errno::WOULDBLOCK || e == rustix::io::Errno::INTR => {}
            Err(e) => return Err(format!("gpu lock {}: {e}", path.display())),
        }
        if Instant::now() >= deadline {
            return Err(format!(
                "gpu lock {} is held by another job (waited {:.0}s)",
                path.display(),
                wait.as_secs_f64()
            ));
        }
        sleep(Duration::from_millis(250)).await;
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]
    use super::*;

    /// noevia#4754: what a program that is just being started has: a copy of the lock's open file. The lock is free the
    /// moment its holder lets go, whatever such a copy does; while it is held, nobody else gets it.
    #[tokio::test]
    async fn the_lock_is_free_once_let_go_whoever_still_has_a_copy_of_its_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("gpu.lock");
        let held = acquire(&path, Duration::ZERO).await.unwrap();
        let copy = held._file.try_clone().unwrap();
        assert!(acquire(&path, Duration::ZERO).await.is_err());
        drop(held);
        acquire(&path, Duration::ZERO)
            .await
            .expect("free once let go");
        drop(copy);
    }
}
