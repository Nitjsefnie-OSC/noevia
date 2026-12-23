//! sbstndalton/noevia#2828: the model pages come back by themselves once the model manager answers
//! again, whether it was away when the front started or a stall left a dead connection behind.
#![allow(clippy::indexing_slicing, clippy::unwrap_used)]
use super::mcp_support as support;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;
use support::*;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpSocket, TcpStream};

const PAGES: [&str; 4] = [
    "/api/models/idle-unload",
    "/api/model-manager/settings",
    "/api/model-manager/downloads",
    "/api/model-manager/models?fresh=1",
];
const BODY: &str = r#"{"seconds":1800,"source":"default","jobs":[],"models":[]}"#;

/// Reads one request's head; `false` once the peer has closed.
async fn head(s: &mut TcpStream) -> bool {
    let (mut seen, mut byte) = (Vec::new(), [0u8; 1]);
    while !seen.ends_with(b"\r\n\r\n") {
        match s.read(&mut byte).await {
            Ok(1) => seen.push(byte[0]),
            _ => return false,
        }
    }
    true
}

/// A model manager whose every connection answers once, offers to stay open and is then dead: what
/// is sent on it later is taken and never answered, as after a stall. New connections work.
fn serve(listener: TcpListener) -> Arc<AtomicUsize> {
    let answered = Arc::new(AtomicUsize::new(0));
    let count = Arc::clone(&answered);
    tokio::spawn(async move {
        while let Ok((mut s, _)) = listener.accept().await {
            let count = Arc::clone(&count);
            tokio::spawn(async move {
                if !head(&mut s).await {
                    return;
                }
                let text = format!(
                    "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n{BODY}",
                    BODY.len()
                );
                s.write_all(text.as_bytes()).await.unwrap();
                count.fetch_add(1, Ordering::SeqCst);
                while head(&mut s).await {}
            });
        }
    });
    answered
}

async fn front(dir: &std::path::Path, manager: std::net::SocketAddr) -> (Front, Upstream) {
    seed(dir);
    let node = upstream().await;
    node.set(|_| reply("200 OK", r#"{"seconds":1800}"#));
    let env = [
        ("NOEVIA_LEGACY_UPSTREAM", node.base()),
        ("NOEVIA_PROJECT_STORE_TOKEN", STORE_TOKEN.into()),
        ("MODEL_LOADER_URL", format!("http://{manager}")),
        ("MODEL_LOADER_TOKEN", "synthetic-loader-key".into()),
    ];
    (front_env(dir, true, &env).await, node)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_start_while_the_manager_is_away_does_not_outlive_the_outage() {
    // Bound and not listening: the port is this test's, and a connection to it is refused.
    let socket = TcpSocket::new_v4().unwrap();
    socket.bind("127.0.0.1:0".parse().unwrap()).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let (f, _node) = front(dir.path(), socket.local_addr().unwrap()).await;
    for _ in 0..2 {
        for page in PAGES {
            assert_eq!(get(f.addr, page, ADMIN).await.0, 502, "{page}");
        }
    }
    serve(socket.listen(16).unwrap());
    for page in PAGES {
        let (status, body) = get(f.addr, page, ADMIN).await;
        assert_eq!(status, 200, "{page}: {body}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_connection_that_died_in_a_stall_is_not_asked_again() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let answered = serve(listener);
    let dir = tempfile::tempdir().unwrap();
    let (f, _node) = front(dir.path(), addr).await;
    for round in 0..3 {
        for page in PAGES {
            let before = answered.load(Ordering::SeqCst);
            // On a dead connection the idle timer's read waits 30 s for its 502, the folder scan's 10 min.
            let (status, body) =
                tokio::time::timeout(Duration::from_secs(10), get(f.addr, page, ADMIN))
                    .await
                    .unwrap_or_else(|_| panic!("round {round}: {page} asked a dead connection"));
            assert_eq!(status, 200, "round {round}: {page}: {body}");
            assert!(answered.load(Ordering::SeqCst) > before, "{page}");
        }
    }
}
