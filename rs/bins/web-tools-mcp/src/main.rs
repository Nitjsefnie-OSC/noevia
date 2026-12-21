//! `web-tools-mcp` server entrypoint.
//!
//! Configuration is strictly validated before binding (exit code 2 on any invalid/unknown flag,
//! missing/weak token, or when `WEB_TOOLS_ENABLED` is not exact `"1"`).
//! Supports `--healthcheck` for distroless/slim container healthchecks without `curl`.

use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpStream};
use std::time::Duration;

fn run_healthcheck() -> i32 {
    let raw = std::env::var("WEB_TOOLS_LISTEN")
        .unwrap_or_else(|_| web_tools_mcp::config::DEFAULT_LISTEN.to_owned());
    let Ok(parsed) = raw.parse::<SocketAddr>() else {
        return 1;
    };
    let ip = match parsed.ip() {
        IpAddr::V4(v4) if v4.is_unspecified() => IpAddr::V4(Ipv4Addr::LOCALHOST),
        IpAddr::V6(v6) if v6.is_unspecified() => IpAddr::V6(Ipv6Addr::LOCALHOST),
        other => other,
    };
    let target = SocketAddr::new(ip, parsed.port());
    let Ok(mut stream) = TcpStream::connect_timeout(&target, Duration::from_secs(3)) else {
        return 1;
    };
    let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(3)));
    let req = format!(
        "GET /healthz HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nConnection: close\r\n\r\n",
        parsed.port()
    );
    if stream.write_all(req.as_bytes()).is_err() {
        return 1;
    }
    let mut buf = [0u8; 256];
    let Ok(n) = stream.read(&mut buf) else {
        return 1;
    };
    let text = std::str::from_utf8(buf.get(..n).unwrap_or(&[])).unwrap_or("");
    if text.starts_with("HTTP/1.1 200") || text.starts_with("HTTP/1.0 200") {
        0
    } else {
        1
    }
}

#[tokio::main]
async fn main() {
    if std::env::args().nth(1).as_deref() == Some("--healthcheck") {
        std::process::exit(run_healthcheck());
    }
    let config = match web_tools_mcp::config::from_env() {
        Ok(cfg) => cfg,
        Err(err) => {
            eprintln!("web-tools-mcp: {err}");
            std::process::exit(2);
        }
    };
    let listen = config.listen;
    let state = match web_tools_mcp::build_state(config) {
        Ok(st) => st,
        Err(err) => {
            eprintln!("web-tools-mcp: init_failed {err}");
            std::process::exit(2);
        }
    };
    let listener = match tokio::net::TcpListener::bind(listen).await {
        Ok(l) => l,
        Err(_) => {
            eprintln!("web-tools-mcp: bind_failed addr={listen}");
            std::process::exit(1);
        }
    };
    eprintln!("web-tools-mcp: listening addr={listen} endpoint=/mcp js=false cookies=false");

    if web_tools_mcp::mcp::serve_with_limits(listener, state, shutdown_signal())
        .await
        .is_err()
    {
        eprintln!("web-tools-mcp: server_error");
        std::process::exit(1);
    }
}

async fn shutdown_signal() {
    let ctrl_c = tokio::signal::ctrl_c();
    #[cfg(unix)]
    {
        let mut term =
            match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
                Ok(t) => t,
                Err(_) => {
                    let _ = ctrl_c.await;
                    return;
                }
            };
        tokio::select! {
            _ = ctrl_c => {}
            _ = term.recv() => {}
        }
    }
    #[cfg(not(unix))]
    {
        let _ = ctrl_c.await;
    }
}
