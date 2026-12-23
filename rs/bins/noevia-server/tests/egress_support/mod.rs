//! A stand-in for the egress proxy, for the tests that need a real grant: suite_0/code_egress.rs and
//! diary_lock_jobs.rs. Synthetic keys only.
#![allow(
    dead_code,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]
use egress_issuer::testing::{FakeProxy, ProxyTransport};
use egress_issuer::transport::{Transport, TransportRequest};
use std::collections::HashMap;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

pub const TOKEN: &str = "synthetic-egress-issuer-secret-0000000";
pub const START: &str = "0123456789abcdef0123456789abcdef";

/// Serves the fake proxy on loopback: one request per connection, `connection: close`.
pub async fn serve_proxy(proxy: Arc<FakeProxy>) -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else {
                return;
            };
            let proxy = Arc::clone(&proxy);
            tokio::spawn(async move {
                let mut data = Vec::new();
                let mut chunk = [0u8; 4096];
                let end = loop {
                    let n = sock.read(&mut chunk).await.unwrap_or(0);
                    if n == 0 {
                        return;
                    }
                    data.extend_from_slice(&chunk[..n]);
                    if let Some(at) = data.windows(4).position(|w| w == b"\r\n\r\n") {
                        break at;
                    }
                };
                let head = String::from_utf8_lossy(&data[..end]).to_string();
                let mut lines = head.split("\r\n");
                let route = lines.next().unwrap().split(' ').nth(1).unwrap().to_string();
                let headers: Vec<(String, String)> = lines
                    .filter_map(|l| l.split_once(':'))
                    .map(|(n, v)| (n.to_string(), v.trim().to_string()))
                    .filter(|(n, _)| n != "host")
                    .collect();
                let length: usize = headers
                    .iter()
                    .find(|(n, _)| n == "content-length")
                    .unwrap()
                    .1
                    .parse()
                    .unwrap();
                let mut body = data[end + 4..].to_vec();
                while body.len() < length {
                    let n = sock.read(&mut chunk).await.unwrap_or(0);
                    if n == 0 {
                        return;
                    }
                    body.extend_from_slice(&chunk[..n]);
                }
                let route: &'static str = Box::leak(route.into_boxed_str());
                let reply = ProxyTransport(proxy)
                    .post(TransportRequest {
                        endpoint: String::new(),
                        route,
                        headers,
                        body,
                        timeout_ms: 5000.0,
                    })
                    .await;
                // A transport failure hangs up.
                if let Ok(r) = reply {
                    let mut out = format!("HTTP/1.1 {} X\r\n", r.status);
                    for (n, v) in &r.raw_headers {
                        out.push_str(&format!("{n}: {v}\r\n"));
                    }
                    out.push_str("\r\n");
                    let _ = sock.write_all(out.as_bytes()).await;
                    let _ = sock.write_all(&r.body).await;
                }
            });
        }
    });
    port
}

/// A private data folder, a key folder as the proxy shares it, and the settings that name them.
pub struct Rig {
    _root: tempfile::TempDir,
    pub data: PathBuf,
    pub key_file: PathBuf,
    pub env: HashMap<String, String>,
}

pub fn rig(proxy_port: Option<u16>) -> Option<Rig> {
    let uid = rustix::process::getuid().as_raw();
    let gid = rustix::process::getgid().as_raw();
    if gid == 0 {
        eprintln!("skipped: the 0440 key needs a non-root group");
        return None;
    }
    let root = tempfile::tempdir().unwrap();
    let base = std::fs::canonicalize(root.path()).unwrap();
    let (data, keydir) = (base.join("data"), base.join("key"));
    // The private issuer state lives in `data`: its chain must be the issuer's own and not writable
    // by group or other.
    std::fs::set_permissions(&base, std::fs::Permissions::from_mode(0o700)).unwrap();
    std::fs::create_dir(&data).unwrap();
    std::fs::set_permissions(&data, std::fs::Permissions::from_mode(0o700)).unwrap();
    std::fs::create_dir(&keydir).unwrap();
    std::os::unix::fs::chown(&keydir, Some(uid), Some(gid)).unwrap();
    std::fs::set_permissions(&keydir, std::fs::Permissions::from_mode(0o750)).unwrap();
    std::fs::write(data.join("secrets.key"), [3u8; 32]).unwrap();
    let key_file = keydir.join("current.key");
    let mut env: HashMap<String, String> = [
        ("NOEVIA_LEGACY_UPSTREAM", "http://127.0.0.1:9".to_string()),
        ("UI_DATA_DIR", data.display().to_string()),
        ("PUBLIC_ORIGIN", "http://127.0.0.1:1".to_string()),
        ("NOEVIA_PROJECT_STORE_PORT", "19021".to_string()),
        ("NOEVIA_PROJECT_STORE_TOKEN", TOKEN.to_string()),
        ("NOEVIA_START_ID", START.to_string()),
        ("CODE_EGRESS_PORT", proxy_port.unwrap_or(9).to_string()),
        ("CODE_EGRESS_IMPL", "rust".to_string()),
        ("CODE_EGRESS_RUST_HOST", "127.0.0.1".to_string()),
        (
            "CODE_EGRESS_CONTROL_KEY_FILE",
            key_file.display().to_string(),
        ),
        ("CODE_EGRESS_KEY_UID", uid.to_string()),
        ("CODE_EGRESS_KEY_GID", gid.to_string()),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_string(), v))
    .collect();
    env.insert("HOME".into(), base.display().to_string());
    Some(Rig {
        _root: root,
        data,
        key_file,
        env,
    })
}
