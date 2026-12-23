//! The program itself, running, and a caller like the web server.
#![allow(dead_code)]

#[path = "../../../../crates/screen-hand/tests/phone/mod.rs"]
pub mod phone;

use phone::{Phone, Says, ORIGIN, RIGHT, RP};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{ClientConfig, ClientConnection, DigitallySignedStruct, SignatureScheme, StreamOwned};
use screen_hand::wire::{FromHand, Offer, Over, Reader, ToHand, Wire};
use std::io::{ErrorKind, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::process::{Child, Command, Output, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

const CERT: &[u8] = include_bytes!("../../../../crates/screen-view/tests/fixtures/screen.der");
const KEY: &[u8] = include_bytes!("../../../../crates/screen-view/tests/fixtures/screen.key.der");

fn pem(kind: &str, der: &[u8]) -> String {
    let mut text = passkey::b64::from_buffer(der)
        .replace('-', "+")
        .replace('_', "/");
    while !text.len().is_multiple_of(4) {
        text.push('=');
    }
    let lines: Vec<&str> = text
        .as_bytes()
        .chunks(64)
        .map(|c| std::str::from_utf8(c).unwrap())
        .collect();
    format!(
        "-----BEGIN {kind}-----\n{}\n-----END {kind}-----\n",
        lines.join("\n")
    )
}

pub struct Hand {
    pub dir: tempfile::TempDir,
    pub at: SocketAddr,
    pub phone: Phone,
    child: Option<Child>,
    display: Option<String>,
}

impl Hand {
    /// Starts it with these extra settings, on this display (`None`: there is none).
    pub fn start(extra: serde_json::Value, display: Option<&str>) -> Hand {
        let dir = tempfile::tempdir().unwrap();
        let at = {
            let l = TcpListener::bind("127.0.0.1:0").unwrap();
            l.local_addr().unwrap()
        };
        std::fs::write(dir.path().join("cert.pem"), pem("CERTIFICATE", CERT)).unwrap();
        std::fs::write(dir.path().join("key.pem"), pem("PRIVATE KEY", KEY)).unwrap();
        let phone = Phone::new(1);
        let e = phone.entry(0);
        let mut settings = serde_json::json!({
            "listen": at.to_string(),
            "cert": dir.path().join("cert.pem"), "key": dir.path().join("key.pem"),
            "state": dir.path().join("state"),
            "rpId": RP, "origins": [ORIGIN],
            "passkeys": [{"name": e.name, "id": e.id, "publicKey": e.public_key}],
        });
        for (k, v) in extra.as_object().unwrap() {
            settings[k] = v.clone();
        }
        std::fs::write(dir.path().join("settings.json"), settings.to_string()).unwrap();
        let mut hand = Hand {
            dir,
            at,
            phone,
            child: None,
            display: display.map(str::to_owned),
        };
        hand.run();
        hand
    }

    pub fn settings(&self) -> PathBuf {
        self.dir.path().join("settings.json")
    }

    fn command(&self) -> Command {
        // `NOVIE_HAND_BIN`: another build of it, for example the one for her computer's processor under an emulator.
        let bin = std::env::var_os("NOVIE_HAND_BIN");
        let mut c = Command::new(bin.unwrap_or(env!("CARGO_BIN_EXE_novie-hand").into()));
        c.env_remove("DISPLAY");
        if let Some(d) = &self.display {
            c.env("DISPLAY", d);
        }
        c
    }

    pub fn run(&mut self) {
        let log = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.dir.path().join("log"))
            .unwrap();
        let mut c = self.command();
        c.arg(self.settings()).stderr(Stdio::from(log));
        self.child = Some(c.spawn().unwrap());
        let until = Instant::now() + Duration::from_secs(10);
        while TcpStream::connect(self.at).is_err() {
            assert!(Instant::now() < until, "it doesn't start: {}", self.log());
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Runs one of its other commands.
    pub fn once(&self, word: &str) -> Output {
        self.command()
            .arg(word)
            .arg(self.settings())
            .output()
            .unwrap()
    }

    pub fn kill(&mut self) {
        if let Some(mut c) = self.child.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }

    pub fn log(&self) -> String {
        std::fs::read_to_string(self.dir.path().join("log")).unwrap_or_default()
    }

    pub fn state(&self) -> String {
        std::fs::read_to_string(self.dir.path().join("state")).unwrap_or_default()
    }

    pub fn call(&self) -> (Caller, Offer) {
        let mut c = Caller::new(self.at);
        match c.next() {
            Some(FromHand::Offer(o)) => (c, o),
            other => panic!("no offer: {other:?}"),
        }
    }

    pub fn answer(&self, offer: &Offer) -> ToHand {
        ToHand::Answer(self.phone.answer(&Says {
            challenge: offer.challenge,
            ..RIGHT
        }))
    }

    /// Calls, shows the passkey, and has the computer.
    pub fn take_over(&self) -> Caller {
        let (mut c, offer) = self.call();
        c.say(&self.answer(&offer));
        match c.next() {
            Some(FromHand::Yours { .. }) => c,
            other => panic!("not let in: {other:?} {}", self.log()),
        }
    }
}

impl Drop for Hand {
    fn drop(&mut self) {
        self.kill();
    }
}

#[derive(Debug)]
struct OnlyHers;

impl ServerCertVerifier for OnlyHers {
    fn verify_server_cert(
        &self,
        cert: &CertificateDer<'_>,
        _: &[CertificateDer<'_>],
        _: &ServerName<'_>,
        _: &[u8],
        _: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        assert_eq!(cert.as_ref(), CERT, "another certificate than the screen's");
        Ok(ServerCertVerified::assertion())
    }
    fn verify_tls12_signature(
        &self,
        _: &[u8],
        _: &CertificateDer<'_>,
        _: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        panic!("TLS 1.2")
    }
    fn verify_tls13_signature(
        &self,
        _: &[u8],
        _: &CertificateDer<'_>,
        _: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        Ok(HandshakeSignatureValid::assertion())
    }
    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        rustls::crypto::ring::default_provider()
            .signature_verification_algorithms
            .supported_schemes()
    }
}

/// The web server's end of the line.
pub struct Caller {
    io: StreamOwned<ClientConnection, TcpStream>,
    reader: Reader<FromHand>,
}

impl Caller {
    pub fn new(at: SocketAddr) -> Caller {
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let config = ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .unwrap()
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(OnlyHers))
            .with_no_client_auth();
        let name = ServerName::from(at.ip());
        let tcp = TcpStream::connect(at).unwrap();
        tcp.set_nodelay(true).unwrap();
        tcp.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
        let tls = ClientConnection::new(Arc::new(config), name).unwrap();
        Caller {
            io: StreamOwned::new(tls, tcp),
            reader: Reader::default(),
        }
    }

    pub fn say(&mut self, m: &ToHand) {
        self.raw(&m.bytes());
    }

    /// May fail: the other side can be gone already.
    pub fn raw(&mut self, bytes: &[u8]) {
        let _ = self.io.write_all(bytes).and_then(|()| self.io.flush());
    }

    /// What the hand says next; `None` when the line is closed.
    pub fn next(&mut self) -> Option<FromHand> {
        let mut piece = [0u8; 1024];
        loop {
            if let Some(m) = self.reader.next_message().unwrap() {
                return Some(m);
            }
            match self.io.read(&mut piece) {
                Ok(0) => return None,
                Ok(n) => self.reader.feed(&piece[..n]),
                Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
                    panic!("the hand says nothing")
                }
                Err(_) => return None,
            }
        }
    }

    /// Everything until the line closes.
    pub fn rest(&mut self) -> Vec<FromHand> {
        std::iter::from_fn(|| self.next()).collect()
    }

    pub fn ends(&mut self, why: Over) {
        assert_eq!(self.rest(), [FromHand::Over(why)]);
    }

    /// Cuts the line without a goodbye, like a cable.
    pub fn cut(self) {
        let _ = self.io.sock.shutdown(std::net::Shutdown::Both);
    }
}
