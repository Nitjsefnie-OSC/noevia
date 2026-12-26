//! `cli-runner`: see the library (`src/lib.rs`). `cli-runner __exec …` is the wrapper the runner
//! starts each CLI through (spawn.rs); it is not for people.

use tokio::signal::unix::{signal, Signal, SignalKind};

/// Waits for the signal, for ever when it cannot be listened for.
async fn told(signal: &mut std::io::Result<Signal>) {
    match signal {
        Ok(s) => {
            s.recv().await;
        }
        Err(_) => std::future::pending().await,
    }
}

fn main() {
    let args: Vec<std::ffi::OsString> = std::env::args_os().skip(1).collect();
    if args
        .first()
        .is_some_and(|a| a == cli_runner::spawn::EXEC_ARG)
    {
        std::process::exit(cli_runner::spawn::exec_child(
            args.get(1..).unwrap_or_default(),
        ));
    }
    // Nothing the runner starts may inherit a descriptor its own parent left open (spawn.rs).
    match cli_runner::spawn::inheritable_fds() {
        Ok(fds) if fds.is_empty() => {}
        Ok(fds) => {
            // Loud and specific (this goes to the container log, never to a member): each number
            // and what it points to, so a start refused in production says exactly what to fix.
            for fd in &fds {
                let target = std::fs::read_link(format!("/proc/self/fd/{fd}"))
                    .map(|p| p.display().to_string())
                    .unwrap_or_else(|e| format!("<unreadable: {}>", e.kind()));
                eprintln!("cli-runner: inherited descriptor {fd} -> {target} is not close-on-exec");
            }
            eprintln!(
                "cli-runner: refusing to start: inherited descriptors {fds:?} are not close-on-exec, \
                 so every CLI would inherit them (start the runner with only stdin, stdout and stderr open)"
            );
            std::process::exit(2);
        }
        Err(e) => {
            eprintln!("cli-runner: cannot list open descriptors: {}", e.kind());
            std::process::exit(2);
        }
    }
    let cfg = match cli_runner::config::Config::from_env(|k| std::env::var(k).ok()) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("cli-runner: {e}");
            std::process::exit(2);
        }
    };
    // Every CLI is started through this process; nothing it starts may gain privileges by exec.
    if let Err(e) = rustix::thread::set_no_new_privs(true) {
        eprintln!("cli-runner: no_new_privs failed: {e}");
        std::process::exit(2);
    }
    // Before any other thread starts, so that none has it: the runner does its work on an account's files with that
    // account's own rights (home.rs) and needs none over everybody's.
    if cfg.privileged {
        if let Err(e) = cli_runner::home::give_up_file_override() {
            eprintln!("cli-runner: could not give up CAP_DAC_OVERRIDE: {e}");
            std::process::exit(2);
        }
    }
    let rt = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            eprintln!("cli-runner: {e}");
            std::process::exit(2);
        }
    };
    let privileged = cfg.privileged;
    let code = rt.block_on(async move {
        // Both are listened for before the socket is there: whoever sees it may stop the runner at once, and a runner that dies of
        // the signal leaves its socket and its CLIs behind.
        let mut term = signal(SignalKind::terminate());
        let mut interrupt = signal(SignalKind::interrupt());
        let handle = match cli_runner::start(cfg).await {
            Ok(h) => h,
            Err(e) => {
                // The message is fixed text of this crate or the kind; never a path's contents.
                eprintln!("cli-runner: could not start: {e}");
                return 1;
            }
        };
        eprintln!("cli-runner: listening");
        // Unprivileged test mode only: a runner whose test went away (killed, timed out) stops,
        // and with it every CLI it started, instead of living on as an orphan.
        let orphaned = async {
            if privileged {
                std::future::pending::<()>().await;
            }
            let parent = rustix::process::getppid();
            loop {
                tokio::time::sleep(std::time::Duration::from_millis(200)).await;
                if rustix::process::getppid() != parent {
                    eprintln!("cli-runner: the test that started it is gone; stopping");
                    break;
                }
            }
        };
        tokio::select! {
            () = told(&mut term) => {},
            () = told(&mut interrupt) => {},
            () = orphaned => {},
        }
        handle.shutdown();
        0
    });
    std::process::exit(code);
}
