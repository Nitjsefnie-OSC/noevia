//! `web-tools-mcp` server entrypoint.
//!
//! Configuration is strictly validated before binding (exit code 2 on any invalid/unknown flag,
//! missing/weak token, or when `WEB_TOOLS_ENABLED` is not exact `"1"`).

#[tokio::main]
async fn main() {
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

    let app = web_tools_mcp::mcp::router(state);
    if axum::serve(listener, app)
        .with_graceful_shutdown(shutdown_signal())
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
