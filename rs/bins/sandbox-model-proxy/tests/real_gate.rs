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

fn test_key(seed_byte: u8) -> std::sync::Arc<noevia_inference_gate::identity::IdentityKey> {
    std::sync::Arc::new(
        noevia_inference_gate::identity::IdentityKey::from_seed_bytes([seed_byte; 32]),
    )
}

async fn signed_gate(
    key: std::sync::Arc<noevia_inference_gate::identity::IdentityKey>,
) -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let mut cfg = GateConfig::defaults(address, "http://127.0.0.1:1".to_owned());
    cfg.agent_token = Some(AGENT.to_owned());
    cfg.user_token = Some("synthetic-user-secret".to_owned());
    cfg.identity_key = Some(key);
    tokio::spawn(run(listener, cfg, std::future::pending()));
    address
}

/// Stand-in that returns scripted headers/body for `/gate/v1/health` and `/gate/v1/user-active`
/// (and proper 401/403 refusals) so each failure mode of signature verification is tested.
async fn tampering_stand_in(
    mode: &'static str,
    key: std::sync::Arc<noevia_inference_gate::identity::IdentityKey>,
    wrong_key: std::sync::Arc<noevia_inference_gate::identity::IdentityKey>,
) -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            let mut buf = [0u8; 4096];
            let n = socket.read(&mut buf).await.unwrap_or(0);
            let req = String::from_utf8_lossy(buf.get(..n).unwrap_or_default()).into_owned();
            let first = req.lines().next().unwrap_or("");
            let nonce = req
                .lines()
                .find_map(|l| {
                    let (k, v) = l.split_once(':')?;
                    k.eq_ignore_ascii_case("x-noevia-gate-nonce")
                        .then(|| v.trim())
                })
                .unwrap_or("");
            let (status, body, sign_it) = if first.starts_with("GET /gate/v1/health ") {
                ("200 OK", r#"{"ok":true,"router_up":true}"#, true)
            } else if !req.to_ascii_lowercase().contains("x-noevia-class-token:") {
                (
                    "401 Unauthorized",
                    r#"{"error":{"code":"token_required"}}"#,
                    false,
                )
            } else if !req.contains(AGENT) {
                ("403 Forbidden", r#"{"error":{"code":"forbidden"}}"#, false)
            } else {
                ("200 OK", r#"{"userActive":false}"#, true)
            };
            let mut extra = String::new();
            if sign_it {
                match mode {
                    "missing" => {}
                    "wrong-key" => {
                        let sig = wrong_key.sign_body(nonce, body.as_bytes());
                        extra = format!(
                            "x-noevia-gate-pubkey: {}\r\nx-noevia-gate-sig: {sig}\r\n",
                            key.pubkey_hex()
                        );
                    }
                    "wrong-nonce" => {
                        let sig = key.sign_body(&"00".repeat(32), body.as_bytes());
                        extra = format!(
                            "x-noevia-gate-pubkey: {}\r\nx-noevia-gate-sig: {sig}\r\n",
                            key.pubkey_hex()
                        );
                    }
                    "tampered-body" => {
                        let sig = key.sign_body(nonce, br#"{"userActive":true}"#);
                        extra = format!(
                            "x-noevia-gate-pubkey: {}\r\nx-noevia-gate-sig: {sig}\r\n",
                            key.pubkey_hex()
                        );
                    }
                    "wrong-pubkey-header" => {
                        let sig = key.sign_body(nonce, body.as_bytes());
                        extra = format!(
                            "x-noevia-gate-pubkey: {}\r\nx-noevia-gate-sig: {sig}\r\n",
                            wrong_key.pubkey_hex()
                        );
                    }
                    _ => {}
                }
            }
            let answer = format!(
                "HTTP/1.1 {status}\r\ncontent-type: application/json\r\n{extra}content-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = socket.write_all(answer.as_bytes()).await;
        }
    });
    address
}

#[tokio::test(flavor = "multi_thread")]
async fn pinned_gate_pubkey_requires_valid_ed25519_challenge_signature() {
    let key = test_key(0x11);
    let wrong_key = test_key(0x22);
    let gate = signed_gate(std::sync::Arc::clone(&key)).await;
    let unsigned_gate = real_gate().await;

    // Matching pinned key passes.
    let mut cfg = config(gate, AGENT);
    cfg.gate_pubkey = Some(key.pubkey_bytes());
    assert_eq!(verify_gate(&cfg).await, Ok(()));

    // Wrong pinned key fails closed.
    let mut bad_pk = config(gate, AGENT);
    bad_pk.gate_pubkey = Some(wrong_key.pubkey_bytes());
    assert_eq!(
        verify_gate(&bad_pk).await,
        Err("the gate's identity signature is missing or invalid")
    );

    // Gate without identity key fails closed when proxy pins a pubkey.
    let mut unsigned_cfg = config(unsigned_gate, AGENT);
    unsigned_cfg.gate_pubkey = Some(key.pubkey_bytes());
    assert_eq!(
        verify_gate(&unsigned_cfg).await,
        Err("the gate's identity signature is missing or invalid")
    );

    // Without pinned key (opt-in), unsigned gate still passes.
    assert_eq!(verify_gate(&config(unsigned_gate, AGENT)).await, Ok(()));

    // Every tampering / downgrade mode fails closed.
    for mode in [
        "missing",
        "wrong-key",
        "wrong-nonce",
        "tampered-body",
        "wrong-pubkey-header",
    ] {
        let addr = tampering_stand_in(
            mode,
            std::sync::Arc::clone(&key),
            std::sync::Arc::clone(&wrong_key),
        )
        .await;
        let mut c = config(addr, AGENT);
        c.gate_pubkey = Some(key.pubkey_bytes());
        assert_eq!(
            verify_gate(&c).await,
            Err("the gate's identity signature is missing or invalid"),
            "mode={mode}"
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn proxy_poll_fails_closed_when_gate_signature_is_invalid() {
    let key = test_key(0x33);
    let wrong_key = test_key(0x44);

    // Stand-in gateway confirming local-only token and /v1/models.
    let gw_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let gw_addr = gw_listener.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((mut s, _)) = gw_listener.accept().await {
            let mut buf = [0u8; 2048];
            let n = s.read(&mut buf).await.unwrap_or(0);
            let req = String::from_utf8_lossy(buf.get(..n).unwrap_or_default());
            let body = if req.starts_with("GET /v1/token ") {
                r#"{"scopes":["inference:local"]}"#
            } else {
                r#"{"data":[{"id":"local-model"}]}"#
            };
            let reply = format!(
                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = s.write_all(reply.as_bytes()).await;
        }
    });

    let bad_gate = tampering_stand_in(
        "wrong-nonce",
        std::sync::Arc::clone(&key),
        std::sync::Arc::clone(&wrong_key),
    )
    .await;
    let proxy_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let proxy_addr = proxy_listener.local_addr().unwrap();
    let mut cfg = Config::new(
        gw_addr.to_string(),
        "synthetic-gw-token".to_owned(),
        bad_gate.to_string(),
        AGENT.to_owned(),
    );
    cfg.gate_pubkey = Some(key.pubkey_bytes());
    cfg.poll = std::time::Duration::from_millis(50);
    cfg.cloud_check = std::time::Duration::from_secs(60);
    tokio::spawn(sandbox_model_proxy::serve(proxy_listener, cfg));

    tokio::time::sleep(std::time::Duration::from_millis(250)).await;
    let mut sock = tokio::net::TcpStream::connect(proxy_addr).await.unwrap();
    sock.write_all(b"GET /v1/models HTTP/1.1\r\nhost: x\r\nconnection: close\r\n\r\n")
        .await
        .unwrap();
    let mut out = String::new();
    sock.read_to_string(&mut out).await.unwrap();
    assert!(out.starts_with("HTTP/1.1 503 "), "{out}");
    assert!(out.contains("owner_active"), "{out}");
}

#[test]
fn duplicate_valid_gate_identity_headers_are_rejected() {
    let key = test_key(0x55);
    let nonce = "cd".repeat(32);
    let body = br#"{"userActive":false}"#;
    let sig = key.sign_body(&nonce, body);

    let mut headers = hyper::header::HeaderMap::new();
    headers.insert(
        sandbox_model_proxy::GATE_PUBKEY_HEADER,
        hyper::header::HeaderValue::from_str(key.pubkey_hex()).unwrap(),
    );
    headers.insert(
        sandbox_model_proxy::GATE_SIG_HEADER,
        hyper::header::HeaderValue::from_str(&sig).unwrap(),
    );
    assert!(sandbox_model_proxy::verify_gate_signature(
        &key.pubkey_bytes(),
        &nonce,
        body,
        &headers
    ));

    let mut dup_pk = headers.clone();
    dup_pk.append(
        sandbox_model_proxy::GATE_PUBKEY_HEADER,
        hyper::header::HeaderValue::from_str(key.pubkey_hex()).unwrap(),
    );
    assert!(!sandbox_model_proxy::verify_gate_signature(
        &key.pubkey_bytes(),
        &nonce,
        body,
        &dup_pk
    ));

    let mut dup_sig = headers;
    dup_sig.append(
        sandbox_model_proxy::GATE_SIG_HEADER,
        hyper::header::HeaderValue::from_str(&sig).unwrap(),
    );
    assert!(!sandbox_model_proxy::verify_gate_signature(
        &key.pubkey_bytes(),
        &nonce,
        body,
        &dup_sig
    ));
}

#[tokio::test(flavor = "multi_thread")]
async fn gate_calls_send_x_noevia_client_sandbox_proxy() {
    use std::sync::{Arc, Mutex};

    let seen: Arc<Mutex<Vec<String>>> = Arc::default();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let seen_srv = Arc::clone(&seen);
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            let mut buf = [0u8; 4096];
            let n = socket.read(&mut buf).await.unwrap_or(0);
            let req = String::from_utf8_lossy(buf.get(..n).unwrap_or_default()).into_owned();
            seen_srv.lock().unwrap().push(req.clone());
            let (status, body) = if req.starts_with("GET /gate/v1/health ") {
                ("200 OK", r#"{"ok":true,"router_up":true}"#)
            } else if req.to_ascii_lowercase().contains(&format!(
                "{}: {AGENT}",
                sandbox_model_proxy::GATE_TOKEN_HEADER
            )) {
                ("200 OK", r#"{"userActive":false}"#)
            } else if req
                .to_ascii_lowercase()
                .contains(sandbox_model_proxy::GATE_TOKEN_HEADER)
            {
                ("403 Forbidden", r#"{"error":{"code":"forbidden"}}"#)
            } else {
                ("401 Unauthorized", r#"{"error":{"code":"token_required"}}"#)
            };
            let answer = format!(
                "HTTP/1.1 {status}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = socket.write_all(answer.as_bytes()).await;
        }
    });

    assert_eq!(verify_gate(&config(addr, AGENT)).await, Ok(()));
    let requests = seen.lock().unwrap().clone();
    assert_eq!(
        requests.len(),
        4,
        "expected health + user-active + 2 probes"
    );
    for req in &requests {
        let client_lines: Vec<String> = req
            .lines()
            .filter(|l| {
                l.to_ascii_lowercase()
                    .starts_with(&format!("{}:", sandbox_model_proxy::GATE_CLIENT_HEADER))
            })
            .map(str::to_ascii_lowercase)
            .collect();
        assert_eq!(
            client_lines,
            vec![format!(
                "{}: {}",
                sandbox_model_proxy::GATE_CLIENT_HEADER,
                sandbox_model_proxy::GATE_CLIENT_LABEL
            )],
            "expected exactly one x-noevia-client header in {req}"
        );
    }
}
