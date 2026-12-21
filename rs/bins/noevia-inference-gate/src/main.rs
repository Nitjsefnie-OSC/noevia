//! `noevia-inference-gate`: see the library docs. Configuration comes from the environment
//! (`GATE_*` / `INFERENCE_GATE_*`, see `env.rs`); an invalid value — including any value other
//! than exact `"1"`, `"0"`, `""`, or unset for the four strict persistence/prefix boolean flags,
//! or non-UTF-8 bytes — stops the process with exit code 2 before it listens.

#[tokio::main]
async fn main() {
    let config = match noevia_inference_gate::env::from_env_os(|key| std::env::var_os(key)) {
        Ok(config) => config,
        Err(message) => {
            eprintln!("noevia-inference-gate: {message}");
            std::process::exit(2);
        }
    };
    let listener = match tokio::net::TcpListener::bind(config.listen).await {
        Ok(listener) => listener,
        Err(err) => {
            eprintln!(
                "noevia-inference-gate: cannot listen on {}: {err}",
                config.listen
            );
            std::process::exit(1);
        }
    };
    // Opaque to the compiler, so each path stays in the binary: see `ROUTES`.
    let routes = std::hint::black_box(&noevia_inference_gate::ROUTES);
    eprintln!("noevia-inference-gate: routes {}", routes.join(" "));
    let shutdown = async {
        let ctrl_c = tokio::signal::ctrl_c();
        #[cfg(unix)]
        {
            let mut term =
                match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
                    Ok(term) => term,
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
    };
    if let Err(err) = noevia_inference_gate::run(listener, config, shutdown).await {
        eprintln!("noevia-inference-gate: {err}");
        std::process::exit(1);
    }
}
