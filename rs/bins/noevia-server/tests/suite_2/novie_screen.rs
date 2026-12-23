//! `/api/novie-screen/live` (novie_screen.rs) against a made-up computer: who may look, what the computer hears,
//! and how a view ends. Synthetic accounts and pictures, loopback only.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

use super::workspace_proxy::{call, hex, seed, ws_open, A, ADMIN, MEMBER};
use futures_util::{SinkExt, StreamExt};
use noevia_server::config::Config;
use noevia_server::novie_screen::PATH;
use noevia_server::serve::{serve, Limits};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use screen_view::ask::Ask;
use screen_view::pin::Pin;
use server_store::rusqlite::Connection;
use std::collections::HashMap;
use std::net::SocketAddr;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio_tungstenite::tungstenite::protocol::Role;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::WebSocketStream;

const CERT: &[u8] = include_bytes!("../../../../crates/screen-view/tests/fixtures/screen.der");
const KEY: &[u8] = include_bytes!("../../../../crates/screen-view/tests/fixtures/screen.key.der");
const C: &str = "cccccccc-cccc-cccc-cccc-cccccccccccc";
const OTHER_ADMIN: &str = "cowork_session=other-admin-token; cowork_csrf=csrf";
/// The app's configured address. The tests' `Host` is another one on purpose.
const OURS: (&str, &str) = ("origin", "http://127.0.0.1:18021");
const SITE: (&str, &str) = ("sec-fetch-site", "same-origin");
const OPENING: &[u8] = b"RFB 003.008\n\x01\x01";
const PICTURE: &[u8] = b"\0\0\0\0MARKER-PICTURE";
const NAME: &[u8] = b"MARKER-HOST-NAME";

/// A made-up computer. Every connection is let in, gets one picture, and has what it says written down.
struct Computer {
    at: SocketAddr,
    calls: Arc<Mutex<usize>>,
    heard: Arc<Mutex<Vec<u8>>>,
}

async fn computer() -> Computer {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let at = listener.local_addr().unwrap();
    let (calls, heard) = (Arc::new(Mutex::new(0)), Arc::new(Mutex::new(Vec::new())));
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let config = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(
            vec![CertificateDer::from(CERT)],
            PrivateKeyDer::from(PrivatePkcs8KeyDer::from(KEY)),
        )
        .unwrap();
    let tls = tokio_rustls::TlsAcceptor::from(Arc::new(config));
    let out = Computer {
        at,
        calls: Arc::clone(&calls),
        heard: Arc::clone(&heard),
    };
    tokio::spawn(async move {
        while let Ok((io, _)) = listener.accept().await {
            *calls.lock().unwrap() += 1;
            tokio::spawn(let_in(io, tls.clone(), Arc::clone(&heard)));
        }
    });
    out
}

async fn let_in(
    mut io: TcpStream,
    tls: tokio_rustls::TlsAcceptor,
    heard: Arc<Mutex<Vec<u8>>>,
) -> std::io::Result<()> {
    io.write_all(b"RFB 003.008\n").await?;
    io.read_exact(&mut [0u8; 12]).await?;
    io.write_all(&[1, 19]).await?;
    io.read_u8().await?;
    io.write_u16(2).await?;
    io.read_u16().await?;
    io.write_all(&[0, 1]).await?;
    io.write_u32(261).await?;
    io.read_u32().await?;
    io.write_u8(1).await?;
    let mut io = tls.accept(io).await?;
    io.write_all(&[7u8; 16]).await?;
    io.flush().await?;
    io.read_exact(&mut [0u8; 16]).await?;
    io.write_u32(0).await?;
    io.flush().await?;
    io.read_u8().await?;
    io.write_all(&[0, 64, 0, 48]).await?;
    io.write_all(&[0u8; 16]).await?;
    io.write_u32(NAME.len() as u32).await?;
    io.write_all(NAME).await?;
    io.write_all(PICTURE).await?;
    io.flush().await?;
    let mut buf = [0u8; 1024];
    loop {
        let n = io.read(&mut buf).await?;
        if n == 0 {
            return Ok(());
        }
        heard.lock().unwrap().extend_from_slice(&buf[..n]);
    }
}

fn password_file(dir: &Path) -> String {
    let p = dir.join("screen-password");
    if !p.exists() {
        std::fs::write(&p, "MARKERpw").unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o400)).unwrap();
    }
    p.display().to_string()
}

/// The app; `screen` is the computer it watches, or nothing when the switch is off.
async fn front(data: &Path, screen: Option<SocketAddr>, pin: &str) -> SocketAddr {
    let mut env: HashMap<&str, String> = HashMap::from([
        ("NOEVIA_LEGACY_UPSTREAM", "http://127.0.0.1:9".into()),
        ("UI_PORT", "1".into()),
        ("UI_DATA_DIR", data.display().to_string()),
        ("NOEVIA_WEB_DIST", data.join("dist").display().to_string()),
        ("PUBLIC_ORIGIN", OURS.1.into()),
        ("NOEVIA_HERMES_DIARY_BRIDGE", "1".into()),
        ("NOEVIA_HERMES_DIARY_ALLOW_LOOPBACK", "1".into()),
        ("NOEVIA_HERMES_DIARY_ALLOWED_IPS", "127.0.0.1".into()),
    ]);
    if let Some(at) = screen {
        env.extend([
            ("NOEVIA_NOVIE_SCREEN", "1".into()),
            ("NOEVIA_NOVIE_SCREEN_ACCOUNT", A.into()),
            ("NOEVIA_NOVIE_SCREEN_TARGET", at.to_string()),
            ("NOEVIA_NOVIE_SCREEN_CERT_SHA256", pin.into()),
            ("NOEVIA_NOVIE_SCREEN_PASSWORD_FILE", password_file(data)),
            ("NOEVIA_NOVIE_SCREEN_RECHECK_MS", "100".into()),
        ]);
    }
    let app = noevia_server::App::new(Config::from_lookup(|k| env.get(k).cloned()).unwrap());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(serve(
        listener,
        app,
        Limits::default(),
        std::future::pending(),
    ));
    addr
}

fn pin() -> String {
    use sha2::{Digest, Sha256};
    let hex: String = Sha256::digest(CERT)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    assert_eq!(Pin::parse(&hex), Some(Pin::of(CERT)));
    hex
}

fn accounts(dir: &Path) {
    seed(dir);
    let db = Connection::open(dir.join("cowork.db")).unwrap();
    let now = noevia_server::identity::now_ms();
    db.execute(
        "INSERT INTO users(id,username,username_norm,display_name,role,password_hash,webauthn_user_id,created_at,updated_at) VALUES(?1,?1,?1,'Synthetic','admin','x',?1,1,1)",
        [C],
    )
    .unwrap();
    db.execute(
        "INSERT INTO sessions VALUES(?1,?2,?3,?4,?4,?5,'ua','127.0.0.1')",
        (
            hex("other-admin-token"),
            C,
            hex("csrf"),
            now,
            now + 86_400_000,
        ),
    )
    .unwrap();
}

type Page = WebSocketStream<TcpStream>;
type Headers<'a> = Vec<(&'a str, &'a str)>;

async fn watch(front: SocketAddr) -> Page {
    let (status, head, io) = ws_open(front, PATH, &[("cookie", ADMIN), OURS, SITE]).await;
    assert_eq!(status, 101, "{head}");
    assert!(head.contains("sec-websocket-accept: s3pplmbitxaq9kygzzhzrbk+xoo="));
    WebSocketStream::from_raw_socket(io, Role::Client, None).await
}

/// Reads until `n` bytes of picture and greeting came, or the end.
async fn read(page: &mut Page, n: usize) -> (Vec<u8>, Option<u16>) {
    let all = async {
        let mut got = Vec::new();
        while got.len() < n {
            match page.next().await {
                Some(Ok(Message::Binary(b))) => got.extend_from_slice(&b),
                Some(Ok(Message::Close(f))) => return (got, f.map(|f| f.code.into())),
                Some(Ok(_)) => {}
                Some(Err(_)) | None => return (got, None),
            }
        }
        (got, None)
    };
    tokio::time::timeout(Duration::from_secs(8), all)
        .await
        .expect("the page heard nothing")
}

#[tokio::test]
async fn he_sees_the_picture_and_nothing_he_sends_reaches_the_computer() {
    let data = tempfile::tempdir().unwrap();
    accounts(data.path());
    let her = computer().await;
    let front = front(data.path(), Some(her.at), &pin()).await;
    let mut page = watch(front).await;
    let hello = screen_view::page::greeting(64, 48);
    let (got, _) = read(&mut page, hello.len() + PICTURE.len()).await;
    assert_eq!(got, [hello.as_slice(), PICTURE].concat());

    let typed = b"MARKER-TYPED";
    let mut clipboard = vec![6, 0, 0, 0, 0, 0, 0, typed.len() as u8];
    clipboard.extend_from_slice(typed);
    for m in [
        OPENING.to_vec(),
        vec![4, 1, 0, 0, 0, 0, 0, b'M'],
        vec![5, 1, 0, 10, 0, 10],
        clipboard,
        vec![3, 0, 77, 77, 77, 77, 77, 77, 77, 77],
        vec![250, 1, 2], // "switch it off", which is no message we know
    ] {
        page.send(Message::binary(m)).await.unwrap();
    }
    assert_eq!(read(&mut page, usize::MAX).await.1, Some(1008));
    tokio::time::sleep(Duration::from_millis(100)).await;
    let ours: Vec<u8> = [Ask::Format, Ask::Encodings, Ask::Whole, Ask::Changes]
        .iter()
        .flat_map(|a| a.bytes(64, 48))
        .collect();
    let heard = her.heard.lock().unwrap().clone();
    // The last request may or may not have left before the page was closed.
    assert!(
        heard == ours || heard == ours[..ours.len() - 10],
        "{heard:?}"
    );

    // Nothing of it is on the app's disk.
    let mut files = vec![data.path().to_path_buf()];
    while let Some(p) = files.pop() {
        if p.is_dir() {
            files.extend(std::fs::read_dir(p).unwrap().map(|e| e.unwrap().path()));
        } else if !p.ends_with("screen-password") {
            let bytes = std::fs::read(&p).unwrap();
            let found = bytes.windows(6).any(|w| w == b"MARKER");
            assert!(!found, "{}", p.display());
        }
    }
}

#[tokio::test]
async fn the_diary_lock_does_not_close_his_view_and_opens_nothing_for_others() {
    let data = tempfile::tempdir().unwrap();
    accounts(data.path());
    let now = noevia_server::identity::now_ms();
    let lock = serde_json::json!({"version": 3, "taint": {
        "tainted": true, "firstTaintedAtMs": now - 60_000, "lastReadAtMs": now - 60_000,
        "minClearAtMs": now + 86_400_000, "lastGrantId": "g", "lastTokenId": "t", "clearedAtMs": null
    }});
    for account in [A, C] {
        let dir = data.path().join("users").join(account);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("hermes-diary-tainted.json"), lock.to_string()).unwrap();
    }
    let her = computer().await;
    let front = front(data.path(), Some(her.at), &pin()).await;
    let him = [("cookie", ADMIN), OURS, SITE];
    // The lock is really on: an address that may lead out is refused.
    let (status, head, _) = ws_open(front, "/api/novie-scream/live", &him).await;
    assert_eq!(status, 403, "{head}");
    let mut page = watch(front).await;
    let hello = screen_view::page::greeting(64, 48).len();
    let (got, _) = read(&mut page, hello + PICTURE.len()).await;
    assert_eq!(got.get(hello..), Some(PICTURE));
    let other = [("cookie", OTHER_ADMIN), OURS, SITE];
    assert_eq!(ws_open(front, PATH, &other).await.0, 403);
}

/// An answer without what differs from one call to the next.
fn same(head: &str) -> String {
    head.lines()
        .filter(|l| !l.starts_with("date:"))
        .collect::<Vec<_>>()
        .join("\n")
}

#[tokio::test]
async fn for_everybody_else_the_address_does_not_exist() {
    let data = tempfile::tempdir().unwrap();
    accounts(data.path());
    let db = Connection::open(data.path().join("cowork.db")).unwrap();
    let now = noevia_server::identity::now_ms();
    db.execute(
        "INSERT INTO device_grants VALUES('qa-dev',?1,'Phone',?2,?2,?3,'127.0.0.1','ua')",
        (A, now, now + 86_400_000),
    )
    .unwrap();
    db.execute(
        "INSERT INTO device_tokens VALUES(?1,'qa-dev','access',?2,?3,NULL,NULL)",
        (hex("nva_qa-device"), now, now + 86_400_000),
    )
    .unwrap();
    let her = computer().await;
    let on = front(data.path(), Some(her.at), &pin()).await;
    let off = front(data.path(), None, "").await;
    let device = ("authorization", "Bearer nva_qa-device");
    let elsewhere = ("origin", "https://evil.test");
    let by_host = ("origin", "http://front.test"); // the same as `Host`, but not an address of the app
    let cross = ("sec-fetch-site", "cross-site");
    let callers: Vec<(&str, SocketAddr, Headers)> = vec![
        ("signed out", on, vec![OURS, SITE]),
        ("a member", on, vec![("cookie", MEMBER), OURS, SITE]),
        (
            "another admin",
            on,
            vec![("cookie", OTHER_ADMIN), OURS, SITE],
        ),
        ("his phone's token", on, vec![device, OURS, SITE]),
        ("a page elsewhere", on, vec![("cookie", ADMIN), elsewhere]),
        (
            "a page that only looks like ours",
            on,
            vec![("cookie", ADMIN), by_host, SITE],
        ),
        ("a page that doesn't say", on, vec![("cookie", ADMIN), SITE]),
        (
            "from another site",
            on,
            vec![("cookie", ADMIN), OURS, cross],
        ),
        (
            "him, switched off",
            off,
            vec![("cookie", ADMIN), OURS, SITE],
        ),
    ];
    for (who, front, headers) in callers {
        let (status, head, _) = ws_open(front, PATH, &headers).await;
        assert!(status >= 400, "{who}: {head}");
        let (_, nowhere, _) = ws_open(front, "/api/novie-scream/live", &headers).await;
        assert_eq!(same(&head), same(&nowhere), "{who}");
    }
    // Without a WebSocket it is no address either, not even for him.
    let him = [("cookie", ADMIN), OURS, SITE];
    let plain = call(on, "GET", PATH, &him).await;
    let nowhere = call(on, "GET", "/api/novie-scream/live", &him).await;
    assert_eq!((plain.0, plain.2), (nowhere.0, nowhere.2));
    assert_eq!(*her.calls.lock().unwrap(), 0, "the computer was called");
}

#[tokio::test]
async fn signing_out_or_losing_the_role_ends_an_open_view() {
    for change in [
        "DELETE FROM sessions WHERE user_id=?1",
        "UPDATE users SET role='member' WHERE id=?1",
        "DELETE FROM users WHERE id=?1",
    ] {
        let data = tempfile::tempdir().unwrap();
        accounts(data.path());
        let her = computer().await;
        let front = front(data.path(), Some(her.at), &pin()).await;
        let mut page = watch(front).await;
        read(&mut page, 1).await;
        // It outlives several checks while nothing changed.
        let early = tokio::time::timeout(Duration::from_millis(450), read(&mut page, usize::MAX));
        assert!(early.await.is_err(), "{change}: closed too early");
        let db = Connection::open(data.path().join("cowork.db")).unwrap();
        db.busy_timeout(Duration::from_secs(5)).unwrap();
        db.execute(change, [A]).unwrap();
        assert_eq!(read(&mut page, usize::MAX).await.1, Some(4005), "{change}");
    }
}

#[tokio::test]
async fn three_may_look_at_once_and_a_place_comes_free_again() {
    let data = tempfile::tempdir().unwrap();
    accounts(data.path());
    let her = computer().await;
    let front = front(data.path(), Some(her.at), &pin()).await;
    let mut open = Vec::new();
    for _ in 0..3 {
        let mut page = watch(front).await;
        read(&mut page, 1).await;
        open.push(page);
    }
    let mut fourth = watch(front).await;
    assert_eq!(read(&mut fourth, usize::MAX).await.1, Some(4004));
    drop(open.pop());
    tokio::time::sleep(Duration::from_millis(300)).await;
    let mut again = watch(front).await;
    assert!(!read(&mut again, 1).await.0.is_empty());
}

#[tokio::test]
async fn the_page_is_told_why_there_is_no_picture() {
    let data = tempfile::tempdir().unwrap();
    accounts(data.path());
    // Nobody at that address.
    let gone = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let at = gone.local_addr().unwrap();
    drop(gone);
    let nobody = front(data.path(), Some(at), &pin()).await;
    let mut page = watch(nobody).await;
    assert_eq!(read(&mut page, usize::MAX).await, (vec![], Some(4001)));
    // Somebody else's certificate.
    let her = computer().await;
    let stranger = front(data.path(), Some(her.at), &"ab".repeat(32)).await;
    let mut page = watch(stranger).await;
    assert_eq!(read(&mut page, usize::MAX).await, (vec![], Some(4002)));
    assert!(her.heard.lock().unwrap().is_empty());
}
