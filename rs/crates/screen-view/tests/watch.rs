//! A made-up computer and a made-up page on the two sides, every byte written down.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

use futures_util::{SinkExt, StreamExt};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use rustls::server::{ClientHello, ResolvesServerCert};
use rustls::sign::CertifiedKey;
use screen_view::ask::Ask;
use screen_view::pin::Pin;
use screen_view::{page_socket, show, sign_in, Pace, Password, Screen, Why};
use std::net::{IpAddr, Ipv4Addr};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{duplex, AsyncReadExt, AsyncWriteExt, DuplexStream};
use tokio_rustls::{server, TlsAcceptor};
use tokio_tungstenite::tungstenite::protocol::Role;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::WebSocketStream;

// Expired on purpose (one day in 2020): only the fingerprint and the key count.
const CERT: &[u8] = include_bytes!("fixtures/screen.der");
const KEY: &[u8] = include_bytes!("fixtures/screen.key.der");
const OTHER_KEY: &[u8] = include_bytes!("fixtures/other.key.der");
const HERE: IpAddr = IpAddr::V4(Ipv4Addr::LOCALHOST);
const MARKER_NAME: &[u8] = b"MARKER-HOST-NAME";
const OPENING: &[u8] = b"RFB 003.008\n\x01\x01";
const READY: [u8; 10] = [3, 1, 0, 0, 0, 0, 0, 64, 0, 48];

#[derive(Debug)]
struct Fixed(Arc<CertifiedKey>);
impl ResolvesServerCert for Fixed {
    fn resolve(&self, _: ClientHello<'_>) -> Option<Arc<CertifiedKey>> {
        Some(Arc::clone(&self.0))
    }
}

/// What the made-up computer does.
#[derive(Clone)]
struct Computer {
    version: &'static [u8],
    kinds: Vec<u8>,
    subtypes: Vec<u32>,
    key: &'static [u8],
    tls13: bool,
    verdict: u32,
    name: u32,
}

impl Default for Computer {
    fn default() -> Self {
        Computer {
            version: b"RFB 003.008\n",
            kinds: vec![2, 19],
            subtypes: vec![258, 261],
            key: KEY,
            tls13: true,
            verdict: 0,
            name: MARKER_NAME.len() as u32,
        }
    }
}

type Inside = server::TlsStream<DuplexStream>;

impl Computer {
    /// Lets a viewer in. The answer to the challenge comes back too.
    async fn receive(self, mut io: DuplexStream) -> Option<(Inside, [u8; 16])> {
        io.write_all(self.version).await.ok()?;
        let mut version = [0u8; 12];
        io.read_exact(&mut version).await.ok()?;
        assert_eq!(&version, b"RFB 003.008\n");
        io.write_u8(self.kinds.len() as u8).await.ok()?;
        io.write_all(&self.kinds).await.ok()?;
        assert_eq!(io.read_u8().await.ok()?, 19);
        io.write_u16(2).await.ok()?;
        assert_eq!(io.read_u16().await.ok()?, 2);
        io.write_all(&[0, self.subtypes.len() as u8]).await.ok()?;
        for s in &self.subtypes {
            io.write_u32(*s).await.ok()?;
        }
        assert_eq!(io.read_u32().await.ok()?, 261);
        io.write_u8(1).await.ok()?;

        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let key = PrivateKeyDer::from(PrivatePkcs8KeyDer::from(self.key));
        let signer = provider.key_provider.load_private_key(key).unwrap();
        // No check here that key and certificate belong together: that is what one test needs.
        let certified = CertifiedKey::new(vec![CertificateDer::from(CERT)], signer);
        let version = if self.tls13 {
            &rustls::version::TLS13
        } else {
            &rustls::version::TLS12
        };
        let config = rustls::ServerConfig::builder_with_provider(provider)
            .with_protocol_versions(&[version])
            .unwrap()
            .with_no_client_auth()
            .with_cert_resolver(Arc::new(Fixed(Arc::new(certified))));
        let mut tls = TlsAcceptor::from(Arc::new(config)).accept(io).await.ok()?;
        tls.write_all(&[7u8; 16]).await.ok()?;
        tls.flush().await.ok()?;
        let mut answer = [0u8; 16];
        tls.read_exact(&mut answer).await.ok()?;
        tls.write_u32(self.verdict).await.ok()?;
        tls.flush().await.ok()?;
        if self.verdict != 0 {
            return None;
        }
        assert_eq!(tls.read_u8().await.ok()?, 1, "always shared");
        tls.write_all(&[0, 64, 0, 48]).await.ok()?;
        tls.write_all(&[9u8; 16]).await.ok()?;
        tls.write_u32(self.name).await.ok()?;
        tls.write_all(MARKER_NAME).await.ok()?;
        tls.flush().await.ok()?;
        Some((tls, answer))
    }
}

fn password() -> Password {
    Password::new(b"testpass").unwrap()
}

async fn try_in(computer: Computer, pin: Pin) -> Result<(), Why> {
    let (ours, theirs) = duplex(4096);
    let there = tokio::spawn(computer.receive(theirs));
    let got = sign_in(ours, HERE, pin, password()).await.map(|_| ());
    let _ = there.await.unwrap();
    got
}

#[tokio::test]
async fn it_signs_in_over_tls_with_the_pinned_certificate_even_an_expired_one() {
    for tls13 in [true, false] {
        let computer = Computer {
            tls13,
            ..Computer::default()
        };
        assert_eq!(try_in(computer, Pin::of(CERT)).await, Ok(()), "{tls13}");
    }
}

#[tokio::test]
async fn it_refuses_everything_that_is_not_exactly_that_computer() {
    let ok = Computer::default;
    let refused = [
        (
            "plain VNC only",
            Computer {
                kinds: vec![2],
                ..ok()
            },
        ),
        (
            "no password at all",
            Computer {
                kinds: vec![1],
                ..ok()
            },
        ),
        (
            "fed up with us",
            Computer {
                kinds: vec![],
                ..ok()
            },
        ),
        (
            "TLS without a certificate",
            Computer {
                subtypes: vec![258, 260],
                ..ok()
            },
        ),
        (
            "an old version",
            Computer {
                version: b"RFB 003.003\n",
                ..ok()
            },
        ),
        ("wrong password", Computer { verdict: 1, ..ok() }),
        (
            "a name without end",
            Computer {
                name: u32::MAX,
                ..ok()
            },
        ),
        (
            "the right certificate, another key",
            Computer {
                key: OTHER_KEY,
                ..ok()
            },
        ),
        (
            "the same under TLS 1.2",
            Computer {
                key: OTHER_KEY,
                tls13: false,
                ..ok()
            },
        ),
    ];
    for (what, computer) in refused {
        let got = try_in(computer, Pin::of(CERT)).await;
        assert_eq!(got, Err(Why::Refused), "{what}");
    }
    let other = Pin::of(b"another certificate");
    assert_eq!(try_in(ok(), other).await, Err(Why::Refused));
}

#[tokio::test]
async fn a_computer_that_hangs_up_is_unreachable() {
    let (ours, theirs) = duplex(64);
    drop(theirs);
    let got = sign_in(ours, HERE, Pin::of(CERT), password()).await;
    assert_eq!(got.map(|_| ()), Err(Why::Unreachable));
}

fn quick() -> Pace {
    Pace {
        between: Duration::from_millis(5),
        quiet: Duration::from_secs(5),
        stuck: Duration::from_secs(5),
    }
}

type Page = WebSocketStream<DuplexStream>;

/// An open view: the computer's end, the page's end, and how it ended.
async fn open(pace: Pace, pipe: usize) -> (Inside, Page, tokio::task::JoinHandle<Why>) {
    let (ours, theirs) = duplex(pipe);
    let there = tokio::spawn(Computer::default().receive(theirs));
    let screen: Screen<_> = sign_in(ours, HERE, Pin::of(CERT), password())
        .await
        .map_err(|w| w.word())
        .unwrap();
    let (inside, _) = there.await.unwrap().unwrap();
    let (server_end, page_end) = duplex(pipe);
    let page = page_socket(server_end).await;
    let view = tokio::spawn(show(screen, page, pace, std::future::pending()));
    let page = WebSocketStream::from_raw_socket(page_end, Role::Client, None).await;
    (inside, page, view)
}

/// Everything the page gets until it is closed, and the close code.
async fn rest_of(page: &mut Page) -> (Vec<u8>, Option<u16>) {
    let mut got = Vec::new();
    while let Some(Ok(m)) = page.next().await {
        match m {
            Message::Binary(b) => got.extend_from_slice(&b),
            Message::Close(f) => return (got, f.map(|f| f.code.into())),
            _ => {}
        }
    }
    (got, None)
}

fn opening_requests() -> Vec<u8> {
    [Ask::Format, Ask::Encodings, Ask::Whole]
        .iter()
        .flat_map(|a| a.bytes(64, 48))
        .collect()
}

#[tokio::test]
async fn whatever_the_page_sends_the_computer_only_ever_gets_our_own_five_messages() {
    let (mut computer, mut page, view) = open(quick(), 1 << 16).await;
    let typed = b"MARKER-TYPED";
    let mut clipboard = vec![6, 0, 0, 0, 0, 0, 0, typed.len() as u8];
    clipboard.extend_from_slice(typed);
    let hostile: Vec<Vec<u8>> = vec![
        OPENING.to_vec(),
        vec![4, 1, 0, 0, 0, 0, 0, b'M'], // a key
        vec![5, 1, 0, 10, 0, 10],        // a click
        clipboard,
        vec![
            0, 0, 0, 0, 77, 77, 77, 77, 77, 77, 77, 77, 77, 77, 77, 77, 77, 77, 77, 77,
        ],
        vec![2, 0, 0, 1, 77, 77, 77, 77], // its own encodings
        vec![3, 0, 77, 77, 77, 77, 77, 77, 77, 77], // "ready" with numbers of its own
    ];
    for round in 0..20 {
        for m in &hostile[usize::from(round > 0)..] {
            page.send(Message::binary(m.clone())).await.unwrap();
        }
        tokio::time::sleep(Duration::from_millis(6)).await;
    }
    page.send(Message::binary(vec![251u8, 0, 0, 0]))
        .await
        .unwrap(); // resize: not a message we know
    let (_, code) = rest_of(&mut page).await;
    assert_eq!(code, Some(1008));
    assert_eq!(view.await.unwrap(), Why::BadPage);

    let mut heard = Vec::new();
    let _ = computer.read_to_end(&mut heard).await;
    let (first, more) = heard.split_at(opening_requests().len());
    assert_eq!(first, opening_requests());
    let changes = Ask::Changes.bytes(64, 48);
    let asked = more.chunks(changes.len()).count();
    assert!((1..=20).contains(&asked), "{asked}");
    for m in more.chunks(changes.len()) {
        assert_eq!(m, changes);
    }
}

#[tokio::test]
async fn a_page_that_floods_is_heard_twenty_times_a_second_at_most() {
    let pace = Pace {
        between: Duration::from_millis(50),
        ..quick()
    };
    let (mut computer, mut page, view) = open(pace, 1 << 16).await;
    page.send(Message::binary(OPENING.to_vec())).await.unwrap();
    let start = std::time::Instant::now();
    for _ in 0..400 {
        page.send(Message::binary(READY.repeat(10))).await.unwrap();
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
    let took = start.elapsed().as_millis() as usize;
    page.close(None).await.unwrap();
    assert_eq!(view.await.unwrap(), Why::PageLeft);
    let mut heard = Vec::new();
    let _ = computer.read_to_end(&mut heard).await;
    let asked = (heard.len() - opening_requests().len()) / 10;
    assert!(asked > 1 && asked <= took / 50 + 2, "{asked} in {took} ms");
}

#[tokio::test]
async fn the_picture_arrives_unchanged_and_the_computers_name_does_not() {
    let (mut computer, mut page, view) = open(quick(), 1 << 16).await;
    let picture: Vec<u8> = (0..200_000u32).map(|i| (i % 251) as u8).collect();
    let sent = picture.clone();
    let there = tokio::spawn(async move {
        computer.write_all(&sent).await.unwrap();
        computer.shutdown().await.unwrap();
        computer
    });
    let (got, code) = rest_of(&mut page).await;
    let hello = screen_view::page::greeting(64, 48);
    assert_eq!(got[..hello.len()], hello);
    assert!(got[hello.len()..] == picture, "the picture changed");
    let has_name = got.windows(MARKER_NAME.len()).any(|w| w == MARKER_NAME);
    assert!(!has_name);
    assert_eq!(code, Some(4003));
    assert_eq!(view.await.unwrap(), Why::ScreenClosed);
    drop(there.await.unwrap());
}

#[tokio::test]
async fn a_page_that_stops_reading_stops_the_computer_and_nothing_piles_up() {
    let pace = Pace {
        stuck: Duration::from_millis(600),
        ..quick()
    };
    let (mut computer, page, view) = open(pace, 32 * 1024).await;
    let block = vec![1u8; 16 * 1024];
    let mut taken = 0usize;
    // The computer writes as fast as it may; the page never reads.
    while let Ok(Ok(())) =
        tokio::time::timeout(Duration::from_millis(200), computer.write_all(&block)).await
    {
        taken += block.len();
        assert!(taken < 1 << 20, "a megabyte went somewhere");
    }
    assert!(taken < 512 * 1024, "{taken}");
    assert_eq!(view.await.unwrap(), Why::PageLeft);
    drop(page);
}

#[tokio::test]
async fn a_silent_computer_is_asked_for_one_pixel_and_then_given_up() {
    let pace = Pace {
        quiet: Duration::from_millis(100),
        ..quick()
    };
    let (mut computer, mut page, view) = open(pace, 1 << 16).await;
    let mut heard = vec![0u8; opening_requests().len() + 10];
    computer.read_exact(&mut heard).await.unwrap();
    assert_eq!(heard[opening_requests().len()..], Ask::Pulse.bytes(64, 48));
    // It answers once: the view goes on and asks again later.
    computer.write_all(&[2]).await.unwrap();
    computer.flush().await.unwrap();
    let mut again = [0u8; 10];
    computer.read_exact(&mut again).await.unwrap();
    assert_eq!(again[..], Ask::Pulse.bytes(64, 48));
    // And soon, not when some buffer is full after minutes.
    let end = tokio::time::timeout(Duration::from_secs(2), rest_of(&mut page)).await;
    assert_eq!(end.expect("it went on waiting").1, Some(4003));
    assert_eq!(view.await.unwrap(), Why::ScreenClosed);
}

#[tokio::test]
async fn the_caller_can_end_it_and_the_page_hears_why() {
    let (ours, theirs) = duplex(1 << 16);
    let there = tokio::spawn(Computer::default().receive(theirs));
    let screen = sign_in(ours, HERE, Pin::of(CERT), password()).await;
    let _computer = there.await.unwrap().unwrap();
    let (server_end, page_end) = duplex(1 << 16);
    let page = page_socket(server_end).await;
    let stop = async {
        tokio::time::sleep(Duration::from_millis(50)).await;
        Why::Ended
    };
    let Ok(screen) = screen else {
        panic!("not let in")
    };
    let view = tokio::spawn(show(screen, page, quick(), stop));
    let mut page = WebSocketStream::from_raw_socket(page_end, Role::Client, None).await;
    assert_eq!(rest_of(&mut page).await.1, Some(4005));
    assert_eq!(view.await.unwrap(), Why::Ended);
}
