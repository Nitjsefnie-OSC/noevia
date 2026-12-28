//! How a request of hers is signed (docs/novie-door-into-noevia.md): Ed25519 over six lines, at most 60 seconds old.
//! That each number counts only once is checked by the caller, after the signature.

use axum::http::HeaderMap;
use base64::{engine::general_purpose::STANDARD, Engine as _};
use ed25519_dalek::{Signature, VerifyingKey};
use sha2::{Digest, Sha256};

pub const FIRST_LINE: &str = "noevia-novie-1";
pub const TIME: &str = "x-novie-time";
pub const NONCE: &str = "x-novie-nonce";
pub const SIGNATURE: &str = "x-novie-signature";
/// How far her clock may be from ours, either way.
pub const WINDOW_S: i64 = 60;

/// What stands before the 32 bytes of an Ed25519 key in a SubjectPublicKeyInfo.
const SPKI: [u8; 12] = [
    0x30, 0x2a, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x03, 0x21, 0x00,
];

/// The public half out of a PEM file with exactly one key in it.
pub fn public_half(pem: &str) -> Option<VerifyingKey> {
    let inside = pem
        .trim()
        .strip_prefix("-----BEGIN PUBLIC KEY-----")?
        .strip_suffix("-----END PUBLIC KEY-----")?;
    let packed: String = inside.split_ascii_whitespace().collect();
    let der = STANDARD.decode(packed).ok()?;
    let key: [u8; 32] = der.strip_prefix(&SPKI)?.try_into().ok()?;
    VerifyingKey::from_bytes(&key).ok().filter(|k| !k.is_weak())
}

/// The six lines.
pub fn words(method: &str, target: &str, body: &[u8], time: &str, nonce: &str) -> String {
    let sum: String = Sha256::digest(body)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    format!("{FIRST_LINE}\n{method}\n{target}\n{sum}\n{time}\n{nonce}")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Bad {
    Signature,
    Late,
}

/// The number and the time of a request that this key signed as it arrived, now.
pub fn check(
    key: &VerifyingKey,
    method: &str,
    target: &str,
    body: &[u8],
    headers: &HeaderMap,
    now_s: i64,
) -> Result<(String, i64), Bad> {
    let one = |name: &str| {
        let mut all = headers.get_all(name).iter();
        match (all.next(), all.next()) {
            (Some(v), None) => v.to_str().map_err(|_| Bad::Signature),
            _ => Err(Bad::Signature),
        }
    };
    let (time, nonce) = (one(TIME)?, one(NONCE)?);
    let digits = (1..=12).contains(&time.len()) && time.bytes().all(|b| b.is_ascii_digit());
    let hex = |b: u8| matches!(b, b'0'..=b'9' | b'a'..=b'f');
    if !digits || nonce.len() != 32 || !nonce.bytes().all(hex) {
        return Err(Bad::Signature);
    }
    let signature = STANDARD
        .decode(one(SIGNATURE)?)
        .ok()
        .and_then(|raw| Signature::from_slice(&raw).ok())
        .ok_or(Bad::Signature)?;
    key.verify_strict(
        words(method, target, body, time, nonce).as_bytes(),
        &signature,
    )
    .map_err(|_| Bad::Signature)?;
    let at: i64 = time.parse().map_err(|_| Bad::Signature)?;
    if (now_s - at).abs() > WINDOW_S {
        return Err(Bad::Late);
    }
    Ok((nonce.to_owned(), at))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use axum::http::HeaderValue;

    // The two examples her command (novie#61) is tested against, too. The key is made up: the bytes 0 to 31.
    const PEM: &str = "-----BEGIN PUBLIC KEY-----\nMCowBQYDK2VwAyEAA6EHv/POEL4dcN0Y50vAmWfk1jCbpQ1fHdyGZBJVMbg=\n-----END PUBLIC KEY-----\n";
    const ONE: (&str, &str, &str, &str) = (
        "/api/novie/v1/projects",
        "1798100000",
        "000102030405060708090a0b0c0d0e0f",
        "4DLeTwBG3M5UXZt2rCc5o3SErR/wK7MqgYDA8qfckrbyzppK4tqySuFEQLVEcgoTAB0B37kpTrkBlYZgxnvKCA==",
    );
    const TWO: (&str, &str, &str, &str) = (
        "/api/novie/v1/projects/proj-lamp/items/chat%3Ac-17?after=200.0",
        "1798100007",
        "f0e1d2c3b4a5968778695a4b3c2d1e0f",
        "oWB5LwG+vG6Z68rH9F73Siy/mXPS4Xph0yrkZtT0RirhdWyH8B0U3ASd8GfJtZS7WT4XdxIXJ/MKfRNvAYp/CA==",
    );

    fn headers(time: &str, nonce: &str, signature: &str) -> HeaderMap {
        let mut h = HeaderMap::new();
        for (k, v) in [(TIME, time), (NONCE, nonce), (SIGNATURE, signature)] {
            h.insert(k, HeaderValue::from_str(v).unwrap());
        }
        h
    }

    #[test]
    fn the_two_worked_examples_hold_for_a_minute_either_way() {
        let key = public_half(PEM).unwrap();
        for (target, time, nonce, signature) in [ONE, TWO] {
            let at: i64 = time.parse().unwrap();
            let h = headers(time, nonce, signature);
            for (now, want) in [
                (at, Ok((nonce.to_owned(), at))),
                (at + 60, Ok((nonce.to_owned(), at))),
                (at - 60, Ok((nonce.to_owned(), at))),
                (at + 61, Err(Bad::Late)),
                (at - 61, Err(Bad::Late)),
            ] {
                assert_eq!(check(&key, "GET", target, b"", &h, now), want, "{now}");
            }
        }
    }

    #[test]
    fn anything_changed_on_the_way_is_no_signature() {
        let key = public_half(PEM).unwrap();
        let (target, time, nonce, signature) = ONE;
        let now = 1_798_100_000;
        let good = headers(time, nonce, signature);
        for (method, target, body) in [
            ("POST", target, &b""[..]),
            ("GET", "/api/novie/v1/waiting", b""),
            ("GET", "/api/novie/v1/projects?after=1.0", b""),
            ("GET", "/api/novie/v1/project%73", b""),
            ("GET", target, b"x"),
        ] {
            assert_eq!(
                check(&key, method, target, body, &good, now),
                Err(Bad::Signature)
            );
        }
        for h in [
            headers("1798100001", nonce, signature),
            headers("+1798100000", nonce, signature),
            headers(time, "100102030405060708090a0b0c0d0e0f", signature),
            headers(time, "000102030405060708090A0B0C0D0E0F", signature),
            headers(time, nonce, TWO.3),
            headers(time, nonce, "x"),
            HeaderMap::new(),
        ] {
            assert_eq!(
                check(&key, "GET", target, b"", &h, now),
                Err(Bad::Signature)
            );
        }
        let mut two = good.clone();
        two.append(TIME, HeaderValue::from_static("1798100000"));
        assert_eq!(
            check(&key, "GET", target, b"", &two, now),
            Err(Bad::Signature)
        );
    }

    #[test]
    fn only_one_plain_ed25519_key_is_a_key() {
        for bad in [
            "",
            "nonsense",
            "-----BEGIN PUBLIC KEY-----\n-----END PUBLIC KEY-----",
            &PEM.replace("PUBLIC", "PRIVATE"),
            &PEM.replace("MCowBQYDK2Vw", "MCowBQYDK2Vu"),
            &format!("{PEM}{PEM}"),
            // The neutral point: it "signs" everything.
            "-----BEGIN PUBLIC KEY-----\nMCowBQYDK2VwAyEAAQAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=\n-----END PUBLIC KEY-----",
        ] {
            assert!(public_half(bad).is_none(), "{bad}");
        }
    }
}
