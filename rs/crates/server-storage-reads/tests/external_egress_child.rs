#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! Real child-process integration test for R6-1 (`ChildTransport` + `isolated.rs::env_clear()`):
//!
//! Spawns the actual `private-request-child` binary through `ChildTransport` against a local mock
//! HTTP WebDAV server reached under `ip6-localhost` (which resolves locally via `/etc/hosts` to
//! `::1` without external DNS, yet is NOT in `child_domain_is_strictly_local` — only `localhost`
//! and the Docker host alias are).
//!
//! 1. Untainted (`with_external_egress(true)`): `--allow-external` survives `isolated.rs`
//!    `command.env_clear()` and the child fetches the file cleanly (HTTP 200).
//! 2. Tainted / default (`ChildTransport::new`, `allow_external == false`): the child refuses
//!    pre-DNS (`TransportFailure::Dns`) and sends ZERO requests to the mock server.
use server_storage_reads::{
    protocol::{Connection, Kind, Operation},
    transport::ChildTransport,
};
use std::{
    io::{Read, Write},
    net::{Ipv6Addr, SocketAddr, TcpListener},
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        Arc,
    },
    thread,
    time::Duration,
};
use zeroize::Zeroizing;

fn child_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_private-request-child"))
}

fn mock_webdav_v6(body: &'static str) -> (u16, Arc<AtomicUsize>, Arc<AtomicBool>) {
    let listener = TcpListener::bind(SocketAddr::from((Ipv6Addr::LOCALHOST, 0)))
        .unwrap_or_else(|_| unreachable!());
    let _ = listener.set_nonblocking(true);
    let port = listener
        .local_addr()
        .unwrap_or_else(|_| unreachable!())
        .port();
    let hits = Arc::new(AtomicUsize::new(0));
    let stop = Arc::new(AtomicBool::new(false));
    let hits_c = Arc::clone(&hits);
    let stop_c = Arc::clone(&stop);
    thread::spawn(move || {
        while !stop_c.load(Ordering::Acquire) {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    hits_c.fetch_add(1, Ordering::SeqCst);
                    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                    let mut buf = [0u8; 4096];
                    let _ = stream.read(&mut buf);
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    );
                    let _ = stream.write_all(resp.as_bytes());
                    let _ = stream.flush();
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(5));
                }
                Err(_) => break,
            }
        }
    });
    (port, hits, stop)
}

fn webdav_conn(base_url: String) -> Connection {
    Connection {
        kind: Kind::WebDav,
        base_url,
        bucket: String::new(),
        region: String::new(),
        username: "u".to_owned(),
        secret: Zeroizing::new(b"p".to_vec()),
        corpus_root: "/Diary".to_owned(),
    }
}

#[test]
fn real_child_with_external_egress_survives_env_clear_and_tainted_child_refuses() {
    let (port, hits, stop) = mock_webdav_v6("r6-1-real-child-webdav-ok");
    let conn = webdav_conn(format!("http://ip6-localhost:{port}/dav"));
    let cancelled = AtomicBool::new(false);
    let units: Vec<u16> = "note.txt".encode_utf16().collect();

    // 1. Default / tainted (`allow_external == false`): child MUST refuse pre-DNS with 0 server hits.
    let mut tainted_transport = ChildTransport::new(child_bin(), &[], &cancelled);
    let tainted_err = server_storage_reads::protocol::execute(
        &conn,
        &units,
        Operation::Read,
        &mut tainted_transport,
    );
    assert!(
        tainted_err.is_err(),
        "default/tainted child must refuse non-strictly-local hostname ip6-localhost"
    );
    assert_eq!(
        hits.load(Ordering::SeqCst),
        0,
        "tainted child must NOT contact mock server"
    );

    // 2. Untainted (`with_external_egress(true)`): `--allow-external` survives `isolated::pump`'s
    //    `env_clear()`, so the real child reaches the mock WebDAV server and returns the file!
    let mut allowed_transport =
        ChildTransport::new(child_bin(), &[], &cancelled).with_external_egress(true);
    let ok_body = server_storage_reads::protocol::execute(
        &conn,
        &units,
        Operation::Read,
        &mut allowed_transport,
    )
    .unwrap_or_else(|e| panic!("untainted real child must reach mock WebDAV: {e:?}"));
    assert!(
        ok_body.contains("r6-1-real-child-webdav-ok"),
        "expected file body from real child, got: {ok_body}"
    );
    assert_eq!(
        hits.load(Ordering::SeqCst),
        1,
        "untainted child must hit mock WebDAV server once"
    );

    stop.store(true, Ordering::Release);
}
