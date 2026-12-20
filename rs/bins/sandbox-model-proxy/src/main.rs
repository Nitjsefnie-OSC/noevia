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

fn parse_gate_pubkey_env(
    value: Result<String, std::env::VarError>,
) -> Result<Option<[u8; 32]>, String> {
    match value {
        Ok(raw) => parse_gate_pubkey(raw.trim())
            .map(Some)
            .map_err(str::to_owned),
        Err(std::env::VarError::NotPresent) => Ok(None),
        Err(std::env::VarError::NotUnicode(_)) => {
            Err("SMP_GATE_PUBKEY must be valid UTF-8".to_owned())
        }
    }
}

async fn run() -> Result<(), String> {
    let mut cfg = Config::new(
        var("SMP_GATEWAY")?,
        secret("SMP_GATEWAY_TOKEN_FILE")?,
        var("SMP_GATE")?,
        secret("SMP_GATE_TOKEN_FILE")?,
    );
    cfg.gate_pubkey = parse_gate_pubkey_env(std::env::var("SMP_GATE_PUBKEY"))?;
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

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use std::ffi::OsString;
    use std::os::unix::ffi::OsStringExt;

    #[test]
    fn gate_pubkey_env_fails_closed_on_not_unicode_and_empty() {
        assert_eq!(
            parse_gate_pubkey_env(Err(std::env::VarError::NotPresent)),
            Ok(None)
        );
        let bad_utf8 = OsString::from_vec(vec![0xff, 0xfe]);
        assert_eq!(
            parse_gate_pubkey_env(Err(std::env::VarError::NotUnicode(bad_utf8))),
            Err("SMP_GATE_PUBKEY must be valid UTF-8".to_owned())
        );
        assert!(parse_gate_pubkey_env(Ok(String::new())).is_err());
        assert!(parse_gate_pubkey_env(Ok("   ".to_owned())).is_err());
        assert!(parse_gate_pubkey_env(Ok("not-hex".to_owned())).is_err());
        let valid_pk = "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a";
        assert!(parse_gate_pubkey_env(Ok(valid_pk.to_owned()))
            .unwrap()
            .is_some());
    }
}
