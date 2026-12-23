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
    front_env(data, screen, pin, None, &[]).await
}

async fn front_env(
    data: &Path,
    screen: Option<SocketAddr>,
    pin: &str,
    hand: Option<u16>,
    more: &[(&'static str, &str)],
) -> SocketAddr {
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
        if let Some(port) = hand {
            env.insert("NOEVIA_NOVIE_SCREEN_HAND_PORT", port.to_string());
        }
    }
    env.extend(more.iter().map(|(k, v)| (*k, (*v).to_owned())));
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
    lock_diary(data.path(), &[A, C]);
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

// ---- Taking over (novie_hand.rs), against a made-up hand. The real one and its rules: crates/screen-hand, bins/novie-hand.

use noevia_server::novie_hand::PATH as HAND;
use screen_hand::wire::{FromHand, Offer, Over, Reader, ToHand, Wire};

/// A made-up hand: lets everybody in who sends an answer, and writes down what it hears.
struct MadeUpHand {
    port: u16,
    /// The bytes it offers.
    challenge: Arc<Mutex<[u8; 32]>>,
    calls: Arc<Mutex<usize>>,
    heard: Arc<Mutex<Vec<ToHand>>>,
    /// Lines closed on it.
    lost: Arc<Mutex<usize>>,
    /// What it says without being asked.
    say: tokio::sync::broadcast::Sender<FromHand>,
}

impl MadeUpHand {
    fn heard(&self) -> Vec<ToHand> {
        self.heard.lock().unwrap().clone()
    }

    async fn hears(&self, n: usize) -> Vec<ToHand> {
        for _ in 0..300 {
            if self.heard().len() >= n {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        self.heard()
    }
}

async fn made_up_hand(key: &'static [u8]) -> MadeUpHand {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let config = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(
            vec![CertificateDer::from(CERT)],
            PrivateKeyDer::from(PrivatePkcs8KeyDer::from(key)),
        )
        .unwrap();
    let tls = tokio_rustls::TlsAcceptor::from(Arc::new(config));
    let hand = MadeUpHand {
        port,
        challenge: Arc::new(Mutex::new([251; 32])),
        calls: Arc::default(),
        heard: Arc::default(),
        lost: Arc::default(),
        say: tokio::sync::broadcast::channel(8).0,
    };
    let (calls, heard, lost) = (
        Arc::clone(&hand.calls),
        Arc::clone(&hand.heard),
        Arc::clone(&hand.lost),
    );
    let (say, challenge) = (hand.say.clone(), Arc::clone(&hand.challenge));
    tokio::spawn(async move {
        while let Ok((io, _)) = listener.accept().await {
            *calls.lock().unwrap() += 1;
            let challenge = *challenge.lock().unwrap();
            let (tls, heard, lost, mut say) = (
                tls.clone(),
                Arc::clone(&heard),
                Arc::clone(&lost),
                say.subscribe(),
            );
            tokio::spawn(async move {
                let Ok(mut io) = tls.accept(io).await else {
                    return;
                };
                let offer = FromHand::Offer(Offer {
                    challenge,
                    rp_id: "app.example.test".into(),
                    passkeys: vec!["AAAA".into()],
                });
                let _ = io.write_all(&offer.bytes()).await;
                let _ = io.flush().await;
                let (mut reader, mut piece) = (Reader::<ToHand>::default(), [0u8; 1024]);
                loop {
                    let out = tokio::select! {
                        n = io.read(&mut piece) => {
                            let Some(n) = n.ok().filter(|n| *n > 0) else { break };
                            reader.feed(&piece[..n]);
                            let mut out = Vec::new();
                            while let Some(m) = reader.next_message().unwrap() {
                                match &m {
                                    ToHand::Answer(_) => out.push(FromHand::Yours { idle: 300 }),
                                    ToHand::GiveBack => out.push(FromHand::Over(Over::GaveBack)),
                                    _ => {}
                                }
                                heard.lock().unwrap().push(m);
                            }
                            out
                        }
                        said = say.recv() => said.into_iter().collect(),
                    };
                    for m in out {
                        let _ = io.write_all(&m.bytes()).await;
                        let _ = io.flush().await;
                    }
                }
                *lost.lock().unwrap() += 1;
            });
        }
    });
    hand
}

/// The app with a screen nobody asks for and this hand.
async fn front_with_hand(data: &Path, port: u16) -> SocketAddr {
    front_with_hand_and(data, port, &[]).await
}

async fn front_with_hand_and(data: &Path, port: u16, more: &[(&'static str, &str)]) -> SocketAddr {
    let screen = SocketAddr::from(([127, 0, 0, 1], 1));
    front_env(data, Some(screen), &pin(), Some(port), more).await
}

async fn reach(front: SocketAddr) -> Page {
    let (status, head, io) = ws_open(front, HAND, &[("cookie", ADMIN), OURS, SITE]).await;
    assert_eq!(status, 101, "{head}");
    WebSocketStream::from_raw_socket(io, Role::Client, None).await
}

/// The next thing the page is told; `None` when the line is closed.
async fn told(page: &mut Page) -> Option<serde_json::Value> {
    let next = async {
        loop {
            match page.next().await {
                Some(Ok(Message::Text(t))) => return serde_json::from_str(&t).ok(),
                Some(Ok(Message::Ping(_) | Message::Pong(_))) => {}
                other => {
                    assert!(!matches!(other, Some(Ok(Message::Binary(_)))), "raw bytes");
                    return None;
                }
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(8), next)
        .await
        .expect("the page hears nothing")
}

async fn send(page: &mut Page, m: &ToHand) {
    page.send(Message::binary(m.bytes())).await.unwrap();
}

async fn taken_over(front: SocketAddr) -> Page {
    let mut page = reach(front).await;
    assert!(told(&mut page).await.unwrap()["offer"].is_object());
    send(&mut page, &ToHand::Answer("{}".into())).await;
    assert_eq!(
        told(&mut page).await,
        Some(serde_json::json!({"yours": 300}))
    );
    page
}

fn typed(s: &str) -> ToHand {
    ToHand::Text(zeroize::Zeroizing::new(s.to_owned()))
}

/// Turns the Diary lock of these accounts on.
fn lock_diary(data: &Path, accounts: &[&str]) {
    let now = noevia_server::identity::now_ms();
    let lock = serde_json::json!({"version": 3, "taint": {
        "tainted": true, "firstTaintedAtMs": now - 60_000, "lastReadAtMs": now - 60_000,
        "minClearAtMs": now + 86_400_000, "lastGrantId": "g", "lastTokenId": "t", "clearedAtMs": null
    }});
    for account in accounts {
        let dir = data.join("users").join(account);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("hermes-diary-tainted.json"), lock.to_string()).unwrap();
    }
}

#[tokio::test]
async fn he_takes_over_and_what_he_does_arrives_and_is_kept_nowhere() {
    let data = tempfile::tempdir().unwrap();
    accounts(data.path());
    let hand = made_up_hand(KEY).await;
    let front = front_with_hand(data.path(), hand.port).await;
    let mut page = reach(front).await;
    assert_eq!(
        told(&mut page).await,
        Some(serde_json::json!({"offer": {
            "challenge": "q2yzOAeCGssGTyx7W1hjaTEe3XHg1u0ZiJFYvjPLG1s",
            "rpId": "app.example.test", "passkeys": ["AAAA"],
        }}))
    );
    let acts = [
        ToHand::Answer(r#"{"id":"AAAA"}"#.into()),
        ToHand::Pointer {
            x: 7,
            y: 9,
            buttons: 1,
        },
        ToHand::Key {
            sym: 65,
            down: true,
        },
        typed("MARKER-TYPED"),
        ToHand::StillHere,
    ];
    for m in &acts {
        send(&mut page, m).await;
    }
    assert_eq!(hand.hears(5).await, acts);
    assert_eq!(told(&mut page).await.unwrap()["yours"], 300);
    hand.say.send(FromHand::Soon(30)).unwrap();
    assert_eq!(told(&mut page).await, Some(serde_json::json!({"soon": 30})));
    send(&mut page, &ToHand::GiveBack).await;
    assert_eq!(
        told(&mut page).await,
        Some(serde_json::json!({"over": "gave-back"}))
    );
    assert_eq!(told(&mut page).await, None);
    nothing_kept(data.path());
}

/// No marker in any file of the app.
fn nothing_kept(data: &Path) {
    let mut files = vec![data.to_path_buf()];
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
async fn with_the_diary_lock_on_he_cannot_take_over() {
    let data = tempfile::tempdir().unwrap();
    accounts(data.path());
    lock_diary(data.path(), &[A]);
    let hand = made_up_hand(KEY).await;
    let front = front_with_hand(data.path(), hand.port).await;
    let him = [("cookie", ADMIN), OURS, SITE];
    let (status, head, _) = ws_open(front, HAND, &him).await;
    assert_eq!(status, 403, "{head}");
    assert_eq!(*hand.calls.lock().unwrap(), 0, "the computer was called");
}

#[tokio::test]
async fn a_lock_that_comes_on_in_the_middle_ends_it_before_the_next_key() {
    let data = tempfile::tempdir().unwrap();
    accounts(data.path());
    let hand = made_up_hand(KEY).await;
    let front = front_with_hand(data.path(), hand.port).await;
    let mut page = taken_over(front).await;
    send(&mut page, &typed("before")).await;
    assert_eq!(hand.hears(2).await.len(), 2);
    lock_diary(data.path(), &[A]);
    send(&mut page, &typed("MARKER-AFTER")).await;
    assert_eq!(
        told(&mut page).await,
        Some(serde_json::json!({"over": "diary"}))
    );
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(hand.heard().len(), 2, "something came through");
    assert_eq!(*hand.lost.lock().unwrap(), 1, "the line is still open");
    nothing_kept(data.path());
}

#[tokio::test]
async fn for_everybody_else_there_is_nothing_to_take_over() {
    let data = tempfile::tempdir().unwrap();
    accounts(data.path());
    let hand = made_up_hand(KEY).await;
    let with = front_with_hand(data.path(), hand.port).await;
    let watch_only = front(
        data.path(),
        Some(SocketAddr::from(([127, 0, 0, 1], 1))),
        &pin(),
    )
    .await;
    let off = front(data.path(), None, "").await;
    let him = ("cookie", ADMIN);
    let callers: Vec<(&str, SocketAddr, Headers)> = vec![
        ("signed out", with, vec![OURS, SITE]),
        ("a member", with, vec![("cookie", MEMBER), OURS, SITE]),
        (
            "another admin",
            with,
            vec![("cookie", OTHER_ADMIN), OURS, SITE],
        ),
        (
            "a page elsewhere",
            with,
            vec![him, ("origin", "https://evil.test")],
        ),
        ("a page that doesn't say", with, vec![him, SITE]),
        ("him, watching only", watch_only, vec![him, OURS, SITE]),
        ("him, switched off", off, vec![him, OURS, SITE]),
    ];
    for (who, front, headers) in callers {
        let (status, head, _) = ws_open(front, HAND, &headers).await;
        assert!(status >= 400, "{who}: {head}");
        let (_, nowhere, _) = ws_open(front, "/api/novie-scream/hand", &headers).await;
        assert_eq!(same(&head), same(&nowhere), "{who}");
    }
    assert_eq!(*hand.calls.lock().unwrap(), 0, "the computer was called");
}

#[tokio::test]
async fn signing_out_leaving_or_nonsense_gives_it_back() {
    let data = tempfile::tempdir().unwrap();
    accounts(data.path());
    let hand = made_up_hand(KEY).await;
    let front = front_with_hand(data.path(), hand.port).await;
    let gone = async |n: usize| {
        for _ in 0..300 {
            if *hand.lost.lock().unwrap() == n {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("the hand still has a line, end {n}");
    };
    drop(taken_over(front).await);
    gone(1).await;
    let nonsense = [
        Message::binary(vec![9u8, 0, 0]),
        Message::binary([ToHand::StillHere.bytes(), ToHand::StillHere.bytes()].concat()),
        Message::binary(Vec::new()),
        Message::text("{}"),
    ];
    for (i, m) in nonsense.into_iter().enumerate() {
        let mut page = taken_over(front).await;
        page.send(m).await.unwrap();
        assert_eq!(told(&mut page).await.unwrap()["over"], "bad", "{i}");
        gone(i + 2).await;
    }
    let mut page = taken_over(front).await;
    let db = Connection::open(data.path().join("cowork.db")).unwrap();
    db.busy_timeout(Duration::from_secs(5)).unwrap();
    db.execute("DELETE FROM sessions WHERE user_id=?1", [A])
        .unwrap();
    assert_eq!(told(&mut page).await.unwrap()["over"], "ended");
    gone(6).await;
}

#[tokio::test]
async fn he_is_told_when_there_is_no_hand_or_not_hers() {
    let data = tempfile::tempdir().unwrap();
    accounts(data.path());
    let nobody = {
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        l.local_addr().unwrap().port()
    };
    let front = front_with_hand(data.path(), nobody).await;
    let mut page = reach(front).await;
    assert_eq!(told(&mut page).await.unwrap()["over"], "unreachable");
    // Another computer: the certificate the settings name is not the one it shows.
    let hand = made_up_hand(KEY).await;
    let screen = SocketAddr::from(([127, 0, 0, 1], 1));
    let front = front_env(
        data.path(),
        Some(screen),
        &"ab".repeat(32),
        Some(hand.port),
        &[],
    )
    .await;
    let mut page = reach(front).await;
    assert_eq!(told(&mut page).await.unwrap()["over"], "not-her");
    assert!(hand.heard().is_empty());
}

/// A lock on one key of this account, as on the live server; `whole`: on the account itself.
fn lock_v4(data: &Path, account: &str, whole: bool) {
    let (now, token) = (noevia_server::identity::now_ms(), "a".repeat(32));
    let times = |on: bool| {
        let at = if on { now - 60_000 } else { 0 };
        serde_json::json!({"tainted": on, "firstTaintedAtMs": at, "lastReadAtMs": at, "minClearAtMs": at,
            "lastGrantId": null, "clearedAtMs": null})
    };
    let mut acc = times(whole);
    acc["lastTokenId"] = serde_json::Value::Null;
    acc["migratedFromV3"] = false.into();
    let mut one = times(true);
    one["tokenId"] = token.clone().into();
    one["labelSnapshot"] = "novie".into();
    one["readCount"] = 1.into();
    let dir = data.join("users").join(account);
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("hermes-diary-tainted.json");
    let doc = serde_json::json!({"version": 4, "accountTaint": acc, "tokens": {token: one}, "sessionLineages": {}});
    std::fs::write(&file, doc.to_string()).unwrap();
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600)).unwrap();
}

#[tokio::test]
async fn with_only_her_key_locked_he_takes_over_and_with_his_account_locked_he_does_not() {
    for (scope, whole, opens) in [
        ("token", false, true),
        ("token", true, false),
        ("account", false, false),
    ] {
        let data = tempfile::tempdir().unwrap();
        accounts(data.path());
        lock_v4(data.path(), A, whole);
        let hand = made_up_hand(KEY).await;
        let front = front_with_hand_and(
            data.path(),
            hand.port,
            &[("NOEVIA_DIARY_TAINT_SCOPE", scope)],
        )
        .await;
        let (status, _, _) = ws_open(front, HAND, &[("cookie", ADMIN), OURS, SITE]).await;
        assert_eq!(status == 101, opens, "{scope} {whole}");
        if opens {
            let mut page = taken_over(front).await;
            send(&mut page, &typed("hello")).await;
            assert_eq!(hand.hears(2).await.last(), Some(&typed("hello")));
            // The lock is real: something without a sign-in is refused.
            let (status, _, _) = call(front, "GET", "/api/providers", &[]).await;
            assert_eq!(status, 403);
            // And his whole account locked in the middle ends it.
            lock_v4(data.path(), A, true);
            send(&mut page, &typed("after")).await;
            assert_eq!(
                told(&mut page).await,
                Some(serde_json::json!({"over": "diary"}))
            );
        }
    }
}

async fn post(front: SocketAddr, path: &str, body: &str) -> (u16, String) {
    let mut s = TcpStream::connect(front).await.unwrap();
    let ask = format!("POST {path} HTTP/1.1\r\nhost: front.test\r\nconnection: close\r\norigin: https://app.example.test\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n{body}", body.len());
    s.write_all(ask.as_bytes()).await.unwrap();
    let mut all = Vec::new();
    let _ = s.read_to_end(&mut all).await;
    let all = String::from_utf8_lossy(&all).into_owned();
    (all.split(' ').nth(1).unwrap().parse().unwrap(), all)
}

/// What he signs to take over is good for that alone: the same passkey also signs in to the app, and there it is refused.
#[tokio::test]
async fn what_he_signs_here_is_good_for_nothing_else() {
    use p256::ecdsa::{signature::Signer, Signature, SigningKey};
    use passkey::{
        b64,
        cbor::{encode, Cbor},
    };
    use sha2::{Digest, Sha256};
    let data = tempfile::tempdir().unwrap();
    accounts(data.path());
    let key = SigningKey::random(&mut rand_core::OsRng);
    let point = key.verifying_key().to_encoded_point(false);
    let cose = encode(&Cbor::Map(vec![
        (Cbor::Num(1.0), Cbor::Num(2.0)),
        (Cbor::Num(3.0), Cbor::Num(-7.0)),
        (Cbor::Num(-1.0), Cbor::Num(1.0)),
        (Cbor::Num(-2.0), Cbor::Bytes(point.x().unwrap().to_vec())),
        (Cbor::Num(-3.0), Cbor::Bytes(point.y().unwrap().to_vec())),
    ]));
    let id = b64::from_buffer(&[7; 16]);
    Connection::open(data.path().join("cowork.db")).unwrap().execute(
        "INSERT INTO passkeys VALUES(?1,?2,'Phone',?3,?2,0,'singleDevice',0,'[]',1,NULL,'app.example.test')", (&id, A, &cose)).unwrap();
    let hand = made_up_hand(KEY).await;
    let front = front_with_hand_and(
        data.path(),
        hand.port,
        &[("PUBLIC_ORIGIN", "https://app.example.test")],
    )
    .await;
    // The app's own sign-in hands out bytes of the same length.
    let (status, all) = post(
        front,
        "/api/auth/login/passkey/options",
        &format!(r#"{{"username":"{A}"}}"#),
    )
    .await;
    assert_eq!(status, 200, "{all}");
    let body: serde_json::Value =
        serde_json::from_str(all.split_once("\r\n\r\n").unwrap().1).unwrap();
    let wanted = body["options"]["challenge"].as_str().unwrap().to_owned();
    let bytes: [u8; 32] = b64::to_buffer(&wanted).try_into().unwrap();
    *hand.challenge.lock().unwrap() = bytes;
    // He presses "Take over" and touches his phone, which signs what the page was told.
    let ours = [
        ("cookie", ADMIN),
        ("origin", "https://app.example.test"),
        SITE,
    ];
    let (status, head, io) = ws_open(front, HAND, &ours).await;
    assert_eq!(status, 101, "{head}");
    let mut page = WebSocketStream::from_raw_socket(io, Role::Client, None).await;
    let offer = told(&mut page).await.unwrap()["offer"].clone();
    let told_challenge = offer["challenge"].as_str().unwrap();
    let client = format!(
        r#"{{"type":"webauthn.get","challenge":"{told_challenge}","origin":"https://app.example.test","crossOrigin":false}}"#
    );
    let mut auth = Sha256::digest(b"app.example.test").to_vec();
    auth.push(0x05);
    auth.extend([0, 0, 0, 0]);
    let mut signed = auth.clone();
    signed.extend(Sha256::digest(client.as_bytes()));
    let signature: Signature = key.sign(&signed);
    let answer = serde_json::json!({"id": id, "rawId": id, "type": "public-key", "clientExtensionResults": {}, "response": {
        "clientDataJSON": b64::from_buffer(client.as_bytes()), "authenticatorData": b64::from_buffer(&auth),
        "signature": b64::from_buffer(signature.to_der().as_bytes())}}).to_string();
    send(&mut page, &ToHand::Answer(answer)).await;
    let ToHand::Answer(caught) = hand.hears(1).await[0].clone() else {
        panic!()
    };
    let caught: serde_json::Value = serde_json::from_str(&caught).unwrap();
    let (status, all) = post(
        front,
        "/api/auth/login/passkey/verify",
        &serde_json::json!({"challengeToken": body["challengeToken"], "response": caught})
            .to_string(),
    )
    .await;
    assert_eq!(status, 401, "{all}");
    assert!(!all.to_ascii_lowercase().contains("set-cookie: "));
}
