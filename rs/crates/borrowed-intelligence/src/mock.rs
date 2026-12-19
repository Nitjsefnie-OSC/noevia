//! The mock remote model endpoint: a loopback test fixture. No real provider, no key, no network
//! beyond 127.0.0.1. It records every byte it receives, so a test can assert what did, and above
//! all did not, leave the boundary.

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

/// What the mock answers.
#[derive(Debug, Clone)]
pub enum Behaviour {
    /// 200 with this text and these proposed tool calls (name, JSON arguments).
    Reply {
        text: String,
        tool_calls: Vec<(String, String)>,
    },
    /// 429 `quota_exceeded`.
    Quota,
    /// 503.
    Unavailable,
}

pub struct MockRemote {
    addr: SocketAddr,
    received: Arc<Mutex<Vec<Vec<u8>>>>,
    stop: Arc<std::sync::atomic::AtomicBool>,
    connections: Arc<std::sync::atomic::AtomicUsize>,
    thread: Option<JoinHandle<()>>,
}

impl MockRemote {
    pub fn start(behaviour: Behaviour) -> std::io::Result<Self> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        listener.set_nonblocking(true)?;
        let addr = listener.local_addr()?;
        let received: Arc<Mutex<Vec<Vec<u8>>>> = Arc::default();
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (r, st) = (received.clone(), stop.clone());
        let connections = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let conns = connections.clone();
        let thread = std::thread::spawn(move || {
            while !st.load(std::sync::atomic::Ordering::SeqCst) {
                match listener.accept() {
                    Ok((mut s, _)) => {
                        let _ = s.set_nonblocking(false);
                        let _ = s.set_read_timeout(Some(Duration::from_secs(5)));
                        conns.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                        let raw = read_request(&mut s);
                        if raw.is_empty() {
                            // A connection that sent nothing (the sender was stopped before it
                            // wrote) is counted as a connection, not as a request.
                            continue;
                        }
                        if let Ok(mut g) = r.lock() {
                            g.push(raw);
                        }
                        let (status, body) = answer(&behaviour);
                        let resp = format!(
                            "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        );
                        let _ = s.write_all(resp.as_bytes());
                    }
                    Err(_) => std::thread::sleep(Duration::from_millis(5)),
                }
            }
        });
        Ok(Self {
            addr,
            received,
            stop,
            connections,
            thread: Some(thread),
        })
    }

    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    /// Every request received, raw (request line, headers and body).
    pub fn received(&self) -> Vec<Vec<u8>> {
        self.received.lock().map(|g| g.clone()).unwrap_or_default()
    }

    /// All received bytes joined.
    pub fn all_bytes(&self) -> Vec<u8> {
        self.received().concat()
    }

    /// Connections accepted, including ones that sent nothing.
    pub fn connection_count(&self) -> usize {
        self.connections.load(std::sync::atomic::Ordering::SeqCst)
    }

    pub fn request_count(&self) -> usize {
        self.received().len()
    }
}

impl Drop for MockRemote {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::SeqCst);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn answer(b: &Behaviour) -> (&'static str, String) {
    match b {
        Behaviour::Reply { text, tool_calls } => {
            let calls: Vec<serde_json::Value> = tool_calls
                .iter()
                .map(|(n, a)| {
                    serde_json::json!({"name": n, "arguments": serde_json::from_str::<serde_json::Value>(a).unwrap_or_default()})
                })
                .collect();
            (
                "200 OK",
                serde_json::json!({"text": text, "tool_calls": calls}).to_string(),
            )
        }
        Behaviour::Quota => (
            "429 Too Many Requests",
            r#"{"error":"quota_exceeded"}"#.to_owned(),
        ),
        Behaviour::Unavailable => (
            "503 Service Unavailable",
            r#"{"error":"unavailable"}"#.to_owned(),
        ),
    }
}

/// Reads head plus `Content-Length` body bytes.
fn read_request(s: &mut std::net::TcpStream) -> Vec<u8> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        let n = match s.read(&mut chunk) {
            Ok(0) | Err(_) => break,
            Ok(n) => n,
        };
        buf.extend_from_slice(chunk.get(..n).unwrap_or_default());
        if let Some(end) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            let head = String::from_utf8_lossy(buf.get(..end).unwrap_or_default()).to_lowercase();
            let want = head
                .lines()
                .find_map(|l| l.strip_prefix("content-length:"))
                .and_then(|v| v.trim().parse::<usize>().ok())
                .unwrap_or(0);
            if buf.len() >= end + 4 + want {
                break;
            }
        }
    }
    buf
}
