//! `check-gate` against the real inference gate and against stand-ins.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::net::SocketAddr;

use noevia_inference_gate::{run, GateConfig};
use sandbox_model_proxy::{verify_gate, Config};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

const AGENT: &str = "synthetic-agent-secret";

fn config(gate: SocketAddr, token: &str) -> Config {
    Config::new(
        "127.0.0.1:1".to_owned(),
        "unused".to_owned(),
        gate.to_string(),
        token.to_owned(),
    )
}

async fn real_gate() -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    // No router behind it: what is asked here does not need one.
    let mut cfg = GateConfig::defaults(address, "http://127.0.0.1:1".to_owned());
    cfg.agent_token = Some(AGENT.to_owned());
    cfg.user_token = Some("synthetic-user-secret".to_owned());
    tokio::spawn(run(listener, cfg, std::future::pending()));
    address
}

/// Says the right things to anyone who asks.
async fn stand_in() -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            let mut request = [0u8; 2048];
            let n = socket.read(&mut request).await.unwrap_or(0);
            let body = if String::from_utf8_lossy(request.get(..n).unwrap_or_default())
                .starts_with("GET /gate/v1/health ")
            {
                r#"{"ok":true,"router_up":true}"#
            } else {
                r#"{"userActive":false}"#
            };
            let answer = format!(
                "HTTP/1.1 200 OK\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = socket.write_all(answer.as_bytes()).await;
        }
    });
    address
}

#[tokio::test(flavor = "multi_thread")]
async fn only_the_inference_gate_with_this_token_passes() {
    let gate = real_gate().await;
    assert_eq!(verify_gate(&config(gate, AGENT)).await, Ok(()));
    assert_eq!(
        verify_gate(&config(gate, "another-token")).await,
        Err("the gate does not accept this agent-lane token")
    );
    assert_eq!(
        verify_gate(&config(stand_in().await, AGENT)).await,
        Err("the gate does not refuse a caller without the token")
    );
    let nothing = TcpListener::bind("127.0.0.1:0")
        .await
        .unwrap()
        .local_addr()
        .unwrap();
    assert!(verify_gate(&config(nothing, AGENT)).await.is_err());
}
