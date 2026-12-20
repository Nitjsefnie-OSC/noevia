//! `sandbox-model-proxy`: the only network peer of an autonomous agent sandbox (see the library).
//!
//! Environment: `SMP_LISTEN` (`host:port`, the sandbox-side address, never a wildcard),
//! `SMP_GATEWAY` and `SMP_GATE` (`host:port`), `SMP_GATEWAY_TOKEN_FILE` (a service token holding
//! `inference:local` and nothing wider) and `SMP_GATE_TOKEN_FILE` (the gate's agent-lane token).
//! `sandbox-model-proxy check` asks the gateway about the token, and `check-gate` asks whether
//! `SMP_GATE` behaves as the inference gate; both exit without listening.
#![forbid(unsafe_code)]

use std::process::ExitCode;

use sandbox_model_proxy::{listen_address, parse_gate_pubkey, serve, verify, verify_gate, Config};

fn var(name: &str) -> Result<String, String> {
    std::env::var(name)
        .ok()
        .filter(|v| !v.trim().is_empty())
        .ok_or_else(|| format!("{name} is required"))
}

fn secret(name: &str) -> Result<String, String> {
    let value = std::fs::read_to_string(var(name)?)
        .map_err(|_| format!("{name}: the file cannot be read"))?;
    let value = value.trim();
    if value.is_empty() || value.len() > 512 || !value.bytes().all(|b| b.is_ascii_graphic()) {
        return Err(format!("{name}: not a token"));
    }
    Ok(value.to_owned())
}

async fn run() -> Result<(), String> {
    let mut cfg = Config::new(
        var("SMP_GATEWAY")?,
        secret("SMP_GATEWAY_TOKEN_FILE")?,
        var("SMP_GATE")?,
        secret("SMP_GATE_TOKEN_FILE")?,
    );
    cfg.gate_pubkey = match std::env::var("SMP_GATE_PUBKEY") {
        Ok(raw) if !raw.trim().is_empty() => Some(parse_gate_pubkey(raw.trim())?),
        _ => None,
    };
    match std::env::args().nth(1).as_deref() {
        None => {}
        Some("check") => {
            verify(&cfg).await.map_err(str::to_owned)?;
            println!("token: inference:local only");
            return Ok(());
        }
        Some("check-gate") => {
            verify_gate(&cfg).await.map_err(str::to_owned)?;
            println!("gate: answers as the inference gate");
            return Ok(());
        }
        Some(_) => return Err("usage: sandbox-model-proxy [check|check-gate]".to_owned()),
    }
    let address = listen_address(&var("SMP_LISTEN")?).await?;
    let listener = tokio::net::TcpListener::bind(address)
        .await
        .map_err(|_| "cannot listen".to_owned())?;
    serve(listener, cfg).await.map_err(|_| "stopped".to_owned())
}

#[tokio::main]
async fn main() -> ExitCode {
    match run().await {
        Ok(()) => ExitCode::SUCCESS,
        Err(why) => {
            eprintln!("sandbox-model-proxy: {why}");
            ExitCode::FAILURE
        }
    }
}
