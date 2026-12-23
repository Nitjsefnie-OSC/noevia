//! Signing in to the screen: RFB 3.8, VeNCrypt 0.2 with `X509Vnc` (TLS first, then the VNC password), and nothing
//! weaker. A screen that offers only something else is refused. Every length the screen names has a small limit.

use crate::{pin, pin::Pin, Why};
use des::cipher::{generic_array::GenericArray, BlockEncrypt, KeyInit};
use std::io;
use std::net::IpAddr;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio_rustls::{client::TlsStream, TlsConnector};
use zeroize::Zeroizing;

const VERSION: &[u8; 12] = b"RFB 003.008\n";
const VENCRYPT: u8 = 19;
const VENCRYPT_VERSION: u16 = 2; // 0.2
const X509_VNC: u32 = 261;
/// Longest name a screen may give itself; it is read past and forgotten.
const NAME_MAX: u32 = 4096;

/// The view-only VNC password: exactly eight printable characters, since VNC uses no more than that. Wiped when
/// dropped.
pub struct Password(Zeroizing<[u8; 8]>);

impl std::fmt::Debug for Password {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Password(..)")
    }
}

impl Password {
    pub fn new(raw: &[u8]) -> Option<Password> {
        let eight = Zeroizing::new(<[u8; 8]>::try_from(raw).ok()?);
        let printable = eight.iter().all(u8::is_ascii_graphic);
        printable.then_some(Password(eight))
    }

    /// The screen's challenge, encrypted with the password the way VNC does it (DES, each byte's bits reversed).
    fn answer(&self, challenge: [u8; 16]) -> [u8; 16] {
        let mut key = Zeroizing::new([0u8; 8]);
        for (k, p) in key.iter_mut().zip(self.0.iter()) {
            *k = p.reverse_bits();
        }
        let cipher = des::Des::new(GenericArray::from_slice(&*key));
        let mut out = challenge;
        for block in out.as_chunks_mut::<8>().0 {
            cipher.encrypt_block(GenericArray::from_mut_slice(block));
        }
        out
    }
}

/// A screen that let us in.
pub struct Screen<S> {
    pub(crate) io: S,
    pub(crate) width: u16,
    pub(crate) height: u16,
}

/// Lost on the way: the computer isn't there (or no longer).
fn gone(_: io::Error) -> Why {
    Why::Unreachable
}

fn must(ok: bool) -> Result<(), Why> {
    if ok {
        Ok(())
    } else {
        Err(Why::Refused)
    }
}

/// TLS to the one computer with this certificate, or nothing.
pub async fn pinned<S>(io: S, address: IpAddr, pin: Pin) -> Result<TlsStream<S>, Why>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let config = pin::client(pin).map_err(|_| Why::Refused)?;
    let connecting = TlsConnector::from(config).connect(address.into(), io);
    connecting.await.map_err(|e| match e.kind() {
        io::ErrorKind::InvalidData => Why::Refused,
        _ => Why::Unreachable,
    })
}

/// Signs in over a fresh connection. The caller puts a time limit around it.
pub async fn sign_in<S>(
    mut tcp: S,
    address: IpAddr,
    pin: Pin,
    password: Password,
) -> Result<Screen<TlsStream<S>>, Why>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let mut version = [0u8; 12];
    tcp.read_exact(&mut version).await.map_err(gone)?;
    must(&version == VERSION)?;
    tcp.write_all(VERSION).await.map_err(gone)?;

    // The kinds of sign-in it offers: at most 255 bytes. A screen that is fed up with us offers none.
    let mut offered = vec![0u8; usize::from(tcp.read_u8().await.map_err(gone)?)];
    tcp.read_exact(&mut offered).await.map_err(gone)?;
    must(offered.contains(&VENCRYPT))?;
    tcp.write_u8(VENCRYPT).await.map_err(gone)?;
    must(tcp.read_u16().await.map_err(gone)? == VENCRYPT_VERSION)?;
    tcp.write_u16(VENCRYPT_VERSION).await.map_err(gone)?;
    must(tcp.read_u8().await.map_err(gone)? == 0)?;
    let mut encrypted = false;
    for _ in 0..tcp.read_u8().await.map_err(gone)? {
        encrypted |= tcp.read_u32().await.map_err(gone)? == X509_VNC;
    }
    must(encrypted)?;
    tcp.write_u32(X509_VNC).await.map_err(gone)?;
    must(tcp.read_u8().await.map_err(gone)? == 1)?;

    let mut tls = pinned(tcp, address, pin).await?;

    // Only now, inside TLS with the right computer, does anything made from the password leave.
    let mut challenge = [0u8; 16];
    tls.read_exact(&mut challenge).await.map_err(gone)?;
    let answer = password.answer(challenge);
    drop(password);
    tls.write_all(&answer).await.map_err(gone)?;
    tls.flush().await.map_err(gone)?;
    must(tls.read_u32().await.map_err(gone)? == 0)?;

    // Shared, so that nobody else watching is thrown out.
    tls.write_u8(1).await.map_err(gone)?;
    tls.flush().await.map_err(gone)?;
    let width = tls.read_u16().await.map_err(gone)?;
    let height = tls.read_u16().await.map_err(gone)?;
    let mut format = [0u8; 16];
    tls.read_exact(&mut format).await.map_err(gone)?;
    let name = tls.read_u32().await.map_err(gone)?;
    must(width > 0 && height > 0 && name <= NAME_MAX)?;
    let mut name = vec![0u8; name as usize];
    tls.read_exact(&mut name).await.map_err(gone)?;
    Ok(Screen {
        io: tls,
        width,
        height,
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn the_answer_is_the_one_openssl_gives() {
        // The bytes 00 to 0f through `openssl enc -des-ecb -nopad -provider legacy -provider default` with the key
        // 2ea6ce2e0e86cece: "testpass", the bits of each byte reversed.
        let p = Password::new(b"testpass").unwrap();
        let mut challenge = [0u8; 16];
        for (i, b) in challenge.iter_mut().enumerate() {
            *b = i as u8;
        }
        let hex: String = p
            .answer(challenge)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        assert_eq!(hex, "cb15988006ca0c81bcf3fdefab2c0c58");
    }

    #[test]
    fn a_password_is_eight_printable_characters_and_never_shown() {
        for bad in [&b""[..], b"short", b"ninechars", b"new\nline", b"with spc"] {
            assert!(Password::new(bad).is_none(), "{bad:?}");
        }
        let p = Password::new(b"testpass").unwrap();
        assert_eq!(format!("{p:?}"), "Password(..)");
    }
}
