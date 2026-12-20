//! Optional Ed25519 challenge-response identity proof for the inference gate (`noevia#4143`).
//!
//! When `INFERENCE_GATE_IDENTITY_KEY_FILE` is configured, the gate signs responses to
//! challenge-carrying health and owner-activity requests with a domain-separated payload:
//!
//! ```text
//! b"noevia-gate-v1\n" || nonce_ascii_bytes || b"\n" || raw_response_body_bytes
//! ```
//!
//! Unlike an HMAC keyed by the agent-lane token (which a stand-in learns from the request header),
//! only the real gate holds the Ed25519 private seed. Callers pin the public key and fail closed
//! when a signature is missing, invalid, or bound to a different nonce or body.

use crate::Gate;
use axum::body::Body;
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::Response;
use ed25519_dalek::{Signer, SigningKey};
use std::io::Read;
use std::path::Path;
use zeroize::Zeroizing;

/// Domain separation prefix bound into every signature.
pub const DOMAIN: &[u8] = b"noevia-gate-v1\n";
/// Request header carrying the client challenge nonce (even-length lowercase hex, 32..=128 chars).
pub const NONCE_HEADER: &str = "x-noevia-gate-nonce";
/// Response header carrying the lowercase hex Ed25519 signature (128 chars).
pub const SIG_HEADER: &str = "x-noevia-gate-sig";
/// Response header carrying the lowercase hex Ed25519 public key (64 chars).
pub const PUBKEY_HEADER: &str = "x-noevia-gate-pubkey";

/// The gate's Ed25519 signing identity. Never prints key material in `Debug`.
#[derive(Clone)]
pub struct IdentityKey {
    signing: SigningKey,
    pubkey_bytes: [u8; 32],
    pubkey_hex: String,
}

impl std::fmt::Debug for IdentityKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("IdentityKey")
            .field("pubkey", &self.pubkey_hex)
            .field("signing", &"<redacted>")
            .finish()
    }
}

impl IdentityKey {
    /// Build an identity key from a 32-byte Ed25519 secret seed encoded as 64 hex characters.
    ///
    /// # Errors
    /// Returns a static message that never echoes the secret input.
    pub fn from_seed_hex(raw: &str) -> Result<Self, &'static str> {
        let trimmed = raw.trim();
        let bytes =
            decode_hex_32(trimmed).ok_or("must be exactly 64 hex characters (32-byte seed)")?;
        Ok(Self::from_seed_bytes(*bytes))
    }

    /// Build an identity key from raw 32-byte seed material.
    #[must_use]
    pub fn from_seed_bytes(seed: [u8; 32]) -> Self {
        let signing = SigningKey::from_bytes(&seed);
        let pubkey_bytes = signing.verifying_key().to_bytes();
        let pubkey_hex = encode_hex(&pubkey_bytes);
        Self {
            signing,
            pubkey_bytes,
            pubkey_hex,
        }
    }

    /// Read a 32-byte Ed25519 seed (64 hex chars, trimmed) from `path`.
    ///
    /// # Errors
    /// Returns a static message naming the failure kind, never the file contents.
    pub fn from_file(path: &Path) -> Result<Self, &'static str> {
        let pre = std::fs::symlink_metadata(path).map_err(|_| "cannot read key file")?;
        if pre.file_type().is_symlink() || !pre.is_file() {
            return Err("key file must be a regular file");
        }
        let file = std::fs::File::open(path).map_err(|_| "cannot read key file")?;
        let meta = file.metadata().map_err(|_| "cannot read key file")?;
        if !meta.is_file() {
            return Err("key file must be a regular file");
        }
        if meta.len() > 256 {
            return Err("key file is unexpectedly large");
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if meta.permissions().mode() & 0o077 != 0 {
                return Err("key file must not be accessible by group or others");
            }
        }
        let mut content = Zeroizing::new(String::new());
        file.take(257)
            .read_to_string(&mut content)
            .map_err(|_| "cannot read key file")?;
        if content.len() > 256 {
            return Err("key file is unexpectedly large");
        }
        Self::from_seed_hex(&content)
    }

    /// The raw 32-byte Ed25519 verifying key.
    #[must_use]
    pub fn pubkey_bytes(&self) -> [u8; 32] {
        self.pubkey_bytes
    }

    /// The lowercase hex-encoded 32-byte Ed25519 verifying key.
    #[must_use]
    pub fn pubkey_hex(&self) -> &str {
        &self.pubkey_hex
    }

    /// Sign `DOMAIN || nonce || b"\n" || body` and return the 128-char lowercase hex signature.
    #[must_use]
    pub fn sign_body(&self, nonce: &str, body: &[u8]) -> String {
        let mut payload = Vec::with_capacity(DOMAIN.len() + nonce.len() + 1 + body.len());
        payload.extend_from_slice(DOMAIN);
        payload.extend_from_slice(nonce.as_bytes());
        payload.push(b'\n');
        payload.extend_from_slice(body);
        let sig = self.signing.sign(&payload);
        encode_hex(&sig.to_bytes())
    }
}

/// Extract a valid single challenge nonce from `headers`: strictly lowercase hex, even length in
/// `32..=128` (16..=64 bytes). Duplicate, malformed, or out-of-range headers return `None` so no
/// signature is emitted and pinned clients fail closed.
pub(crate) fn valid_nonce(headers: &HeaderMap) -> Option<&str> {
    let mut values = headers.get_all(NONCE_HEADER).iter();
    let first = values.next()?;
    if values.next().is_some() {
        return None;
    }
    let nonce = first.to_str().ok()?;
    let len = nonce.len();
    if !(32..=128).contains(&len) || !len.is_multiple_of(2) {
        return None;
    }
    if !nonce
        .bytes()
        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return None;
    }
    Some(nonce)
}

/// Build a 200 JSON response and, when the gate has an identity key and the caller sent a valid
/// challenge nonce, attach `x-noevia-gate-sig` and `x-noevia-gate-pubkey` over the exact body.
pub(crate) fn signed_json(gate: &Gate, headers: &HeaderMap, value: &serde_json::Value) -> Response {
    let body = value.to_string();
    let mut response = Response::new(Body::from(body.clone()));
    *response.status_mut() = StatusCode::OK;
    response
        .headers_mut()
        .insert("content-type", HeaderValue::from_static("application/json"));
    if let (Some(key), Some(nonce)) = (gate.cfg.identity_key.as_ref(), valid_nonce(headers)) {
        let sig = key.sign_body(nonce, body.as_bytes());
        if let (Ok(sig_val), Ok(pk_val)) = (
            HeaderValue::from_str(&sig),
            HeaderValue::from_str(key.pubkey_hex()),
        ) {
            response.headers_mut().insert(SIG_HEADER, sig_val);
            response.headers_mut().insert(PUBKEY_HEADER, pk_val);
        }
    }
    response
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn decode_hex_32(s: &str) -> Option<Zeroizing<[u8; 32]>> {
    if s.len() != 64 {
        return None;
    }
    let mut out = Zeroizing::new([0u8; 32]);
    let (pairs, remainder) = s.as_bytes().as_chunks::<2>();
    if !remainder.is_empty() {
        return None;
    }
    for (slot, &[hi, lo]) in out.iter_mut().zip(pairs) {
        *slot = (hex_nibble(hi)? << 4) | hex_nibble(lo)?;
    }
    Some(out)
}

fn encode_hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        if let (Some(&hi), Some(&lo)) = (
            DIGITS.get(usize::from(b >> 4)),
            DIGITS.get(usize::from(b & 0x0f)),
        ) {
            out.push(char::from(hi));
            out.push(char::from(lo));
        }
    }
    out
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;
    use ed25519_dalek::{Signature, VerifyingKey};

    #[test]
    fn identity_key_signs_domain_separated_nonce_and_body() {
        let seed_hex = "01".repeat(32);
        let key = IdentityKey::from_seed_hex(&seed_hex).unwrap();
        let nonce = "ab".repeat(32);
        let body = br#"{"userActive":false}"#;
        let sig_hex = key.sign_body(&nonce, body);
        assert_eq!(sig_hex.len(), 128);
        assert_eq!(key.pubkey_hex().len(), 64);
        assert!(!format!("{key:?}").contains(&seed_hex));

        let mut sig_bytes = [0u8; 64];
        let (pairs, rem) = sig_hex.as_bytes().as_chunks::<2>();
        assert!(rem.is_empty());
        for (slot, &[hi, lo]) in sig_bytes.iter_mut().zip(pairs) {
            *slot = (hex_nibble(hi).unwrap() << 4) | hex_nibble(lo).unwrap();
        }
        let vk = VerifyingKey::from_bytes(&key.pubkey_bytes()).unwrap();
        let sig = Signature::from_bytes(&sig_bytes);
        let mut msg = Vec::new();
        msg.extend_from_slice(DOMAIN);
        msg.extend_from_slice(nonce.as_bytes());
        msg.push(b'\n');
        msg.extend_from_slice(body);
        assert!(vk.verify_strict(&msg, &sig).is_ok());

        // Different nonce, body, or domain must not verify.
        let mut wrong_nonce = msg.clone();
        wrong_nonce[DOMAIN.len()] ^= 1;
        assert!(vk.verify_strict(&wrong_nonce, &sig).is_err());

        let mut wrong_body = msg.clone();
        *wrong_body.last_mut().unwrap() ^= 1;
        assert!(vk.verify_strict(&wrong_body, &sig).is_err());

        let mut wrong_domain = msg;
        wrong_domain[0] = b'x';
        assert!(vk.verify_strict(&wrong_domain, &sig).is_err());
    }

    #[test]
    fn valid_nonce_enforces_format_bounds_and_uniqueness() {
        let mut h = HeaderMap::new();
        assert_eq!(valid_nonce(&h), None);
        let ok = "0123456789abcdef".repeat(2);
        h.insert(NONCE_HEADER, HeaderValue::from_str(&ok).unwrap());
        assert_eq!(valid_nonce(&h), Some(ok.as_str()));

        h.append(NONCE_HEADER, HeaderValue::from_str(&ok).unwrap());
        assert_eq!(valid_nonce(&h), None, "duplicate nonce header");

        for bad in [
            "ab".repeat(15),
            "ab".repeat(65),
            "a".repeat(33),
            "AB".repeat(16),
            "zz".repeat(16),
        ] {
            let mut h = HeaderMap::new();
            h.insert(NONCE_HEADER, HeaderValue::from_str(&bad).unwrap());
            assert_eq!(valid_nonce(&h), None, "{bad}");
        }
    }

    #[test]
    fn seed_hex_rejects_bad_input() {
        assert!(IdentityKey::from_seed_hex("").is_err());
        assert!(IdentityKey::from_seed_hex(&"00".repeat(31)).is_err());
        assert!(IdentityKey::from_seed_hex(&"00".repeat(33)).is_err());
        assert!(IdentityKey::from_seed_hex(&"gg".repeat(32)).is_err());
    }
}
