//! The pair's lifetime: the pair lock, both children, the first exit or a stop signal, and the
//! ordered stop (the front joined first, bounded, then Core).

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::os::fd::{AsRawFd, OwnedFd};
use std::path::Path;
use std::process::{Command, ExitStatus};
use std::time::Duration;

use tokio::process::Child;

use nix::fcntl::{fcntl, FcntlArg, FdFlag, Flock, FlockArg};
use nix::sys::signal::{kill, Signal};
use nix::unistd::{pipe, Pid};

use crate::env::Env;
use crate::plan::{ChildSpec, Launch, OwnerLoopKeypair, StoreToken};

/// The front's share of Docker's default 10 s stop: Core keeps 2 s for its shutdown hooks (#3276). The
/// front drains in-flight requests for 5 s itself (noevia-server main.rs `DRAIN`), so it gets a
/// second more before it is killed (sbstndalton/noevia#2362): a deadline equal to the drain killed
/// every stop that ran the full drain.
pub const FRONT_STOP_DEADLINE: Duration = Duration::from_secs(6);

/// The front's own drain (noevia-server main.rs `DRAIN`) and Core's shutdown-hook budget
/// (core shutdown-hooks.cjs), which the deadline is checked against.
#[cfg(test)]
const FRONT_DRAIN: Duration = Duration::from_secs(5);
#[cfg(test)]
const CORE_HOOKS: Duration = Duration::from_secs(2);

/// Best-effort signal to one process id.
pub fn signal(pid: u32, sig: Signal) {
    if let Ok(pid) = i32::try_from(pid) {
        let _ = kill(Pid::from_raw(pid), sig);
    }
}

/// The exit code `wait` reports: the code, or 128 + the signal that ended it.
pub fn status_code(status: ExitStatus) -> i32 {
    use std::os::unix::process::ExitStatusExt;
    status
        .code()
        .unwrap_or_else(|| 128 + status.signal().unwrap_or(0))
}

/// Takes `<data>/embedding-pair.lock` without waiting and leaves it open, inheritable, for the
/// container's life: both children hold it, so a replacement pair cannot start before both exit.
/// The file is never unlinked and the lock never released explicitly.
pub fn take_pair_lock(data: &Path) -> Result<(), String> {
    std::fs::create_dir_all(data)
        .map_err(|e| format!("web-supervisor: cannot create {}: {e}", data.display()))?;
    let path = data.join("embedding-pair.lock");
    let file = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .open(&path)
        .map_err(|e| format!("web-supervisor: cannot open {}: {e}", path.display()))?;
    let lock = Flock::lock(file, FlockArg::LockExclusiveNonblock)
        .map_err(|_| "web-supervisor: previous Core/front pair is not quiescent".to_owned())?;
    fcntl(&*lock, FcntlArg::F_SETFD(FdFlag::empty()))
        .map_err(|e| format!("web-supervisor: cannot share the pair lock: {e}"))?;
    // Dropping the guard would unlock the shared open file the children inherit.
    std::mem::forget(lock);
    Ok(())
}

/// Creates a one-shot anonymous kernel pipe holding `secret` and returns its read end, close-on-exec
/// until `share` hands it to one child. The write end is closed before returning so the child reads
/// EOF immediately after the secret (#4174).
fn open_secret_pipe(secret: &str) -> Result<OwnedFd, String> {
    let (read_fd, write_fd) =
        pipe().map_err(|e| format!("web-supervisor: cannot create store secret pipe: {e}"))?;
    fcntl(&read_fd, FcntlArg::F_SETFD(FdFlag::FD_CLOEXEC))
        .map_err(|e| format!("web-supervisor: cannot protect store secret pipe: {e}"))?;
    fcntl(&write_fd, FcntlArg::F_SETFD(FdFlag::FD_CLOEXEC))
        .map_err(|e| format!("web-supervisor: cannot protect store secret pipe: {e}"))?;
    {
        let mut writer = File::from(write_fd);
        writer
            .write_all(secret.as_bytes())
            .map_err(|e| format!("web-supervisor: cannot write store secret pipe: {e}"))?;
    }
    Ok(read_fd)
}

/// Lets the next child started inherit this pipe's read end (and no other child: the other pipe stays
/// close-on-exec until its own child starts).
fn share(fd: &OwnedFd) -> Result<(), String> {
    fcntl(fd, FcntlArg::F_SETFD(FdFlag::empty()))
        .map(|_| ())
        .map_err(|e| format!("web-supervisor: cannot share store secret pipe: {e}"))
}

/// One pipe for Core and one for the front, both written now; the token is consumed and wiped on return,
/// so the supervisor (which lives as long as the container) keeps no copy of the secret. What is left is in
/// the kernel's pipe buffers until each child reads and closes its end.
pub(crate) fn open_secret_pipes(token: StoreToken) -> Result<(OwnedFd, OwnedFd), String> {
    let node = open_secret_pipe(token.as_str())?;
    let front = open_secret_pipe(token.as_str())?;
    Ok((node, front))
}

/// Opens two distinct FD_CLOEXEC anonymous pipes for Option (c) C1:
/// - `front_signing_fd` carries the 64-hex Ed25519 private signing seed (shared ONLY with front).
/// - `node_verify_fd` carries the 64-hex Ed25519 public verifying key (shared ONLY with Core).
///
/// `signing_seed_hex` is dropped/zeroized immediately after its pipe write completes.
pub(crate) fn open_owner_loop_key_pipes(
    keypair: OwnerLoopKeypair,
) -> Result<(OwnedFd, OwnedFd), String> {
    let OwnerLoopKeypair {
        signing_seed_hex,
        verify_key_hex,
    } = keypair;
    let front_signing_fd = open_secret_pipe(signing_seed_hex.as_str())?;
    drop(signing_seed_hex);
    let node_verify_fd = open_secret_pipe(&verify_key_hex)?;
    Ok((node_verify_fd, front_signing_fd))
}

pub(crate) fn verify_supervisor_hardened() -> Result<(), String> {
    let (soft, hard) = nix::sys::resource::getrlimit(nix::sys::resource::Resource::RLIMIT_CORE)
        .map_err(|e| {
            format!(
                "web-supervisor: cannot verify RLIMIT_CORE before creating loop secret pipe: {e}"
            )
        })?;
    if soft != 0 || hard != 0 {
        return Err(
            "web-supervisor: refusing to create owner-loop secret pipe without RLIMIT_CORE=0/0"
                .to_owned(),
        );
    }
    #[cfg(target_os = "linux")]
    {
        let dumpable = nix::sys::prctl::get_dumpable().map_err(|e| {
            format!("web-supervisor: cannot verify PR_GET_DUMPABLE before creating loop secret pipe: {e}")
        })?;
        if dumpable {
            return Err(
                "web-supervisor: refusing to create owner-loop secret pipe while process is dumpable"
                    .to_owned(),
            );
        }
    }
    Ok(())
}

fn command(
    spec: &ChildSpec,
    env: &Env,
    secret_fd: &OwnedFd,
    loop_fd: Option<(&str, &OwnedFd)>,
) -> tokio::process::Command {
    let mut cmd = Command::new(&spec.program);
    // stdin from /dev/null, as bash gives its background jobs.
    cmd.args(&spec.args)
        .stdin(std::process::Stdio::null())
        .env_clear()
        .envs(env.vars())
        .envs(spec.set.iter().map(|(k, v)| (k, v)))
        .env(
            "NOEVIA_PROJECT_STORE_TOKEN_FD",
            secret_fd.as_raw_fd().to_string(),
        );
    if let Some((env_name, lfd)) = loop_fd {
        cmd.env(env_name, lfd.as_raw_fd().to_string());
    }
    tokio::process::Command::from(cmd)
}

fn pid_of(child: &Child) -> Option<u32> {
    child.id()
}

/// Front first: TERM, join within FRONT_STOP_DEADLINE or KILL it, and only then TERM Core, so two
/// owners never overlap (revoking the proof cannot retract a batch the front already admitted).
async fn stop(front: &mut Child, node: &mut Child) {
    if let (Ok(None), Some(pid)) = (front.try_wait(), pid_of(front)) {
        signal(pid, Signal::SIGTERM);
        if tokio::time::timeout(FRONT_STOP_DEADLINE, front.wait())
            .await
            .is_err()
        {
            eprintln!("web-supervisor: front stop deadline reached; killing the front before stopping Core");
            let _ = front.kill().await;
        }
    }
    let _ = front.wait().await;
    if let (Ok(None), Some(pid)) = (node.try_wait(), pid_of(node)) {
        signal(pid, Signal::SIGTERM);
    }
}

/// Starts Node, then the front, and supervises both. Returns the container's exit code: 0 after
/// SIGTERM/SIGINT, otherwise the first exit's code (1 when that was 0).
pub fn supervise(env: &Env, data: &Path, launch: &mut Launch) -> i32 {
    if let Err(msg) = take_pair_lock(data) {
        eprintln!("{msg}");
        return 2;
    }
    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            eprintln!("web-supervisor: cannot start the runtime: {e}");
            return 2;
        }
    };
    runtime.block_on(run_pair(env, launch))
}

async fn run_pair(env: &Env, launch: &mut Launch) -> i32 {
    use tokio::signal::unix::{signal as listen, SignalKind};
    // The stop signals are taken before either child exists (the script's trap came first too).
    let (mut term, mut int) = match (
        listen(SignalKind::terminate()),
        listen(SignalKind::interrupt()),
    ) {
        (Ok(t), Ok(i)) => (t, i),
        _ => {
            eprintln!("web-supervisor: cannot listen for the stop signals");
            return 2;
        }
    };
    // Take the secret out of the Launch, write both pipes and wipe it: nothing below holds it.
    let Some(token) = launch.store_token.take() else {
        eprintln!("web-supervisor: no store secret for this start");
        return 2;
    };
    let (node_secret_fd, front_secret_fd) = match open_secret_pipes(token) {
        Ok(fds) => fds,
        Err(msg) => {
            eprintln!("{msg}");
            return 2;
        }
    };
    // Option (c) C1: the owner-loop keypair pipes are created ONLY after the supervisor's own
    // memory hardening (RLIMIT_CORE=0/0 + PR_SET_DUMPABLE=0) has succeeded. Core receives ONLY
    // the public verifying key (NOEVIA_OWNER_LOOP_VERIFY_KEY_FD); only non-dumpable noevia-server
    // receives the private signing seed (NOEVIA_OWNER_LOOP_SIGNING_KEY_FD), which is zeroized
    // immediately before either child spawns.
    let (node_verify_fd, front_signing_fd) = match launch.owner_loop_keypair.take() {
        Some(keypair) => {
            if let Err(msg) = verify_supervisor_hardened() {
                eprintln!("{msg}");
                return 2;
            }
            match open_owner_loop_key_pipes(keypair) {
                Ok((n, f)) => (Some(n), Some(f)),
                Err(msg) => {
                    eprintln!("{msg}");
                    return 2;
                }
            }
        }
        None => (None, None),
    };
    if let Err(msg) = share(&node_secret_fd) {
        eprintln!("{msg}");
        return 2;
    }
    if let Some(ref vfd) = node_verify_fd {
        if let Err(msg) = share(vfd) {
            eprintln!("{msg}");
            return 2;
        }
    }
    let node_spawn = command(
        &launch.node,
        env,
        &node_secret_fd,
        node_verify_fd
            .as_ref()
            .map(|fd| ("NOEVIA_OWNER_LOOP_VERIFY_KEY_FD", fd)),
    )
    .spawn();
    // Drop the supervisor's copies before starting the front so the front never inherits Node's fds.
    drop(node_verify_fd);
    drop(node_secret_fd);
    let mut node = match node_spawn {
        Ok(child) => child,
        Err(e) => {
            // The script's `node … &` would exit 127 at once and stop the front it started next.
            eprintln!("web-supervisor: cannot start node: {e}");
            eprintln!("web-supervisor: node exited (127); stopping the other");
            return 127;
        }
    };
    if let Err(msg) = share(&front_secret_fd) {
        eprintln!("{msg}");
        if let Some(pid) = pid_of(&node) {
            signal(pid, Signal::SIGTERM);
        }
        let _ = node.wait().await;
        return 2;
    }
    if let Some(ref sfd) = front_signing_fd {
        if let Err(msg) = share(sfd) {
            eprintln!("{msg}");
            if let Some(pid) = pid_of(&node) {
                signal(pid, Signal::SIGTERM);
            }
            let _ = node.wait().await;
            return 2;
        }
    }
    let front_spawn = command(
        &launch.front,
        env,
        &front_secret_fd,
        front_signing_fd
            .as_ref()
            .map(|fd| ("NOEVIA_OWNER_LOOP_SIGNING_KEY_FD", fd)),
    )
    .spawn();
    drop(front_signing_fd);
    drop(front_secret_fd);
    let mut front = match front_spawn {
        Ok(child) => child,
        Err(e) => {
            let code = spawn_failure_code(&e);
            eprintln!("web-supervisor: cannot start {}: {e}", launch.front.program);
            eprintln!("web-supervisor: noevia-server exited ({code}); stopping the other");
            if let Some(pid) = pid_of(&node) {
                signal(pid, Signal::SIGTERM);
            }
            let _ = node.wait().await;
            return code;
        }
    };
    // Whichever exits first (or a signal) ends the wait.
    let first = tokio::select! {
        s = node.wait() => Some(s.map(status_code).unwrap_or(1)),
        s = front.wait() => Some(s.map(status_code).unwrap_or(1)),
        _ = term.recv() => None,
        _ = int.recv() => None,
    };
    if let Some(code) = first {
        let which = if matches!(node.try_wait(), Ok(None)) {
            "noevia-server"
        } else {
            "node"
        };
        eprintln!("web-supervisor: {which} exited ({code}); stopping the other");
    }
    stop(&mut front, &mut node).await;
    let _ = node.wait().await;
    let _ = front.wait().await;
    // The script's trap still marks a docker stop that lands during a crash's stop sequence, and
    // then exits 0: a stop signal received by now counts as signalled.
    let late_signal = tokio::select! {
        biased;
        _ = term.recv() => true,
        _ = int.recv() => true,
        () = std::future::ready(()) => false,
    };
    let first = if late_signal { None } else { first };
    // docker stop: a clean exit. Anything else: non-zero, even when the process that left said 0.
    match first {
        None => 0,
        Some(0) => 1,
        Some(code) => code,
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]
mod tests {
    use super::*;

    #[test]
    fn a_second_pair_lock_on_the_same_directory_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        // The first lock is held by this test process (leaked like the supervisor's own).
        take_pair_lock(dir.path()).unwrap();
        // flock locks belong to the open file: a second open in the same process conflicts too.
        let err = take_pair_lock(dir.path()).unwrap_err();
        assert!(err.contains("not quiescent"), "{err}");
        assert!(dir.path().join("embedding-pair.lock").exists());
    }

    #[test]
    fn both_pipes_carry_the_secret_and_stay_close_on_exec_until_shared() {
        use std::io::Read;
        use std::os::fd::AsFd;
        let token = "ab".repeat(32);
        let (node, front) = open_secret_pipes(StoreToken::new(token.clone())).unwrap();
        for fd in [&node, &front] {
            let flags = fcntl(fd.as_fd(), FcntlArg::F_GETFD).unwrap();
            assert!(
                FdFlag::from_bits_truncate(flags).contains(FdFlag::FD_CLOEXEC),
                "not inherited by a child it is not for"
            );
        }
        share(&node).unwrap();
        let flags = fcntl(node.as_fd(), FcntlArg::F_GETFD).unwrap();
        assert!(!FdFlag::from_bits_truncate(flags).contains(FdFlag::FD_CLOEXEC));
        for fd in [node, front] {
            let mut got = String::new();
            File::from(fd).read_to_string(&mut got).unwrap();
            assert_eq!(got, token, "the whole secret, then EOF");
        }
    }

    #[test]
    fn the_supervisor_keeps_no_copy_of_the_secret() {
        // Production code (above the tests) never reads the token after the pipes are written.
        let source = include_str!("supervise.rs");
        let production = source.split("mod tests {").next().unwrap();
        let (reread, take, consume) = (
            concat!("store_token", ".as_str()"),
            concat!("launch.store_token", ".take()"),
            concat!("open_secret_pipes", "(token)"),
        );
        assert!(!production.contains(reread), "no re-read of the secret");
        assert!(production.contains(take), "taken out of the Launch once");
        assert!(production.contains(consume), "consumed and wiped there");
        assert!(
            production.contains("launch.owner_loop_keypair.take()"),
            "owner-loop keypair taken once"
        );
        assert!(
            production.contains("open_owner_loop_key_pipes(keypair)"),
            "owner-loop keypair consumed in pipe helper"
        );
        assert!(
            production.contains("drop(signing_seed_hex);"),
            "signing seed dropped/zeroized immediately"
        );
        assert!(
            !production.contains("NOEVIA_OWNER_LOOP_SECRET_FD"),
            "legacy shared loop secret FD must never be set on children"
        );
    }

    #[test]
    fn owner_loop_key_pipes_separate_public_verify_key_and_private_signing_seed() {
        use std::io::Read;
        use std::os::fd::AsFd;
        let seed_hex = "42".repeat(32);
        let sk = ed25519_dalek::SigningKey::from_bytes(&[0x42u8; 32]);
        let verify_hex = crate::plan::hex(sk.verifying_key().as_bytes());
        let (node_fd, front_fd) = open_owner_loop_key_pipes(OwnerLoopKeypair {
            signing_seed_hex: StoreToken::new(seed_hex.clone()),
            verify_key_hex: verify_hex.clone(),
        })
        .unwrap();
        for fd in [&node_fd, &front_fd] {
            let flags = fcntl(fd.as_fd(), FcntlArg::F_GETFD).unwrap();
            assert!(FdFlag::from_bits_truncate(flags).contains(FdFlag::FD_CLOEXEC));
        }
        let mut node_got = String::new();
        let mut front_got = String::new();
        File::from(node_fd).read_to_string(&mut node_got).unwrap();
        File::from(front_fd).read_to_string(&mut front_got).unwrap();
        assert_eq!(node_got, verify_hex);
        assert_eq!(front_got, seed_hex);
        assert_ne!(node_got, front_got);
    }

    #[test]
    fn exit_codes_follow_wait() {
        use std::os::unix::process::ExitStatusExt;
        assert_eq!(status_code(ExitStatus::from_raw(3 << 8)), 3);
        assert_eq!(status_code(ExitStatus::from_raw(15)), 143);
    }
}

/// The exit status bash gives a command it could not start: 127 when the file is not there, 126
/// when it is there but cannot be executed (noevia#2702).
pub fn spawn_failure_code(e: &std::io::Error) -> i32 {
    if e.kind() == std::io::ErrorKind::NotFound {
        127
    } else {
        126
    }
}

#[cfg(test)]
mod spawn_failure_tests {
    use super::spawn_failure_code;

    #[test]
    fn a_missing_file_is_127_anything_else_126() {
        let missing = std::process::Command::new("/nonexistent/qa-web-supervisor-front")
            .spawn()
            .err();
        assert_eq!(missing.as_ref().map(spawn_failure_code), Some(127));
        let dir = std::env::temp_dir().join(format!("qa-web-supervisor-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let not_executable = dir.join("qa-front");
        let _ = std::fs::write(&not_executable, "not a program");
        let denied = std::process::Command::new(&not_executable).spawn().err();
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(denied.as_ref().map(spawn_failure_code), Some(126));
    }
}

#[cfg(test)]
mod stop_budget_tests {
    use super::*;

    /// sbstndalton/noevia#2362: the front is not killed before its own drain is over, and Core
    /// still gets its shutdown hooks inside Docker's default 10 s stop.
    #[test]
    fn the_front_stop_deadline_outlasts_its_drain_and_leaves_core_its_hooks() {
        assert!(FRONT_STOP_DEADLINE > FRONT_DRAIN);
        assert!(FRONT_STOP_DEADLINE + CORE_HOOKS < Duration::from_secs(10));
    }
}
