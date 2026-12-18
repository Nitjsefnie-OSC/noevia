//! sbstndalton/noevia#4190 follow-up: Core is started with `--disable-sigusr1`, so SIGUSR1 from any same-uid
//! process opens no inspector. A control run without the flag shows the check can see an inspector at all.
//! Needs a real `node` (22.14 or newer); without one the test says so and skips, except under CI.

use std::net::{SocketAddr, TcpStream};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use nix::sys::signal::{kill, Signal};
use nix::unistd::Pid;

const PORT: u16 = 9229;

fn node_supports_the_flag() -> bool {
    Command::new("node")
        .args(["--disable-sigusr1", "-e", ""])
        .output()
        .is_ok_and(|o| o.status.success())
}

fn listening() -> bool {
    let addr = SocketAddr::from(([127, 0, 0, 1], PORT));
    TcpStream::connect_timeout(&addr, Duration::from_millis(200)).is_ok()
}

fn spawn(args: &[&str]) -> Child {
    Command::new("node")
        .args(args)
        .args(["-e", "setInterval(() => {}, 1000)"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap_or_else(|e| unreachable!("{e}"))
}

fn usr1(child: &Child) {
    let pid = Pid::from_raw(i32::try_from(child.id()).unwrap_or_default());
    kill(pid, Signal::SIGUSR1).unwrap_or_else(|e| unreachable!("{e}"));
}

fn wait_until(limit: Duration, mut done: impl FnMut() -> bool) -> bool {
    let end = Instant::now() + limit;
    while Instant::now() < end {
        if done() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    false
}

#[test]
fn sigusr1_opens_an_inspector_without_the_flag_and_none_with_it() {
    if !node_supports_the_flag() {
        assert!(
            std::env::var_os("CI").is_none(),
            "this test needs node 22.14 or newer on PATH, and CI must run it"
        );
        eprintln!("skip - needs node >= 22.14 on PATH");
        return;
    }
    if listening() {
        assert!(
            std::env::var_os("CI").is_none(),
            "something already listens on 127.0.0.1:{PORT}, and CI must run this test"
        );
        eprintln!("skip - something already listens on 127.0.0.1:{PORT}");
        return;
    }
    // The flag Core is started with (the supervisor's own constant, so the two cannot drift).
    let hardening = web_supervisor::plan::NODE_HARDENING_ARGS;
    assert_eq!(hardening, ["--disable-sigusr1"]);

    // Control: without it, SIGUSR1 starts the inspector.
    let mut control = spawn(&[]);
    std::thread::sleep(Duration::from_millis(500));
    usr1(&control);
    let opened = wait_until(Duration::from_secs(5), listening);
    let _ = control.kill();
    let _ = control.wait();
    assert!(opened, "the control must show an inspector, or this test proves nothing");
    assert!(wait_until(Duration::from_secs(5), || !listening()), "the control's port is released");

    // With the flag: nothing listens, whatever the process does with the signal.
    let mut hardened = spawn(hardening);
    std::thread::sleep(Duration::from_millis(500));
    usr1(&hardened);
    let opened = wait_until(Duration::from_secs(2), listening);
    // Core must also still be running: a Core that dies of SIGUSR1 would take the container down with it.
    let alive = matches!(hardened.try_wait(), Ok(None));
    let _ = hardened.kill();
    let _ = hardened.wait();
    assert!(!opened, "SIGUSR1 must open no inspector on 127.0.0.1:{PORT}");
    assert!(alive, "Core must survive SIGUSR1 (it is ignored, not fatal)");

    // End-to-end through the real noevia-web-supervisor binary: Core runs as a real node with the
    // supervisor's argv, survives SIGUSR1, and opens no inspector on 127.0.0.1:9229.
    let dir = tempfile::tempdir().unwrap_or_else(|e| unreachable!("{e}"));
    let d = dir.path();
    std::fs::create_dir_all(d.join("server")).unwrap_or_else(|e| unreachable!("{e}"));
    std::fs::write(
        d.join("server/index.cjs"),
        format!(
            "require('node:fs').writeFileSync({}, String(process.pid)); process.on('SIGTERM', () => process.exit(0)); setInterval(() => {{}}, 1000);\n",
            js_quote(&d.join("core.pid").to_string_lossy())
        ),
    )
    .unwrap_or_else(|e| unreachable!("{e}"));
    let front_features = "code-net-guard rust-auth client-address-header rust-chatgpt-status rust-storage-reads rust-storage-browse rust-export rust-free-chats rust-usage rust-stats rust-routing-default rust-sampling-settings rust-reasoning-settings rust-routing-mode rust-projects rust-project-chats rust-project-writes project-store store-token-fd";
    let front_path = d.join("noevia-server");
    std::fs::write(
        &front_path,
        format!(
            "#!/usr/bin/env bash\nif [ \"${{1:-}}\" = --features ]; then printf '%s\\n' {front_features}; exit 0; fi\ntrap 'exit 0' TERM\nfor _ in $(seq 1 400); do sleep 0.05; done\n"
        ),
    )
    .unwrap_or_else(|e| unreachable!("{e}"));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&front_path, std::fs::Permissions::from_mode(0o755))
            .unwrap_or_else(|e| unreachable!("{e}"));
    }
    let mut sup = Command::new(env!("CARGO_BIN_EXE_noevia-web-supervisor"))
        .current_dir(d)
        .env_clear()
        .env("PATH", std::env::var("PATH").unwrap_or_default())
        .env("UI_DATA_DIR", d.join("server/ui-data"))
        .env("NOEVIA_SERVER_BIN", &front_path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap_or_else(|e| unreachable!("{e}"));
    assert!(
        wait_until(Duration::from_secs(10), || d.join("core.pid").exists()),
        "supervised Core must start and record its pid"
    );
    let core_pid_raw: i32 = std::fs::read_to_string(d.join("core.pid"))
        .unwrap_or_default()
        .trim()
        .parse()
        .unwrap_or(0);
    assert!(core_pid_raw > 0, "valid Core pid");
    std::thread::sleep(Duration::from_millis(500));
    kill(Pid::from_raw(core_pid_raw), Signal::SIGUSR1).unwrap_or_else(|e| unreachable!("{e}"));
    let sup_opened = wait_until(Duration::from_secs(2), listening);
    let sup_alive = matches!(sup.try_wait(), Ok(None));
    let core_alive = kill(Pid::from_raw(core_pid_raw), None).is_ok();
    let _ = kill(
        Pid::from_raw(i32::try_from(sup.id()).unwrap_or_default()),
        Signal::SIGTERM,
    );
    let _ = sup.wait();
    assert!(!sup_opened, "SIGUSR1 to supervised Core must open no inspector");
    assert!(core_alive, "supervised Core must survive SIGUSR1");
    assert!(sup_alive, "supervisor must remain alive after SIGUSR1 to Core");
}

fn js_quote(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            other => out.push(other),
        }
    }
    out.push('"');
    out
}
