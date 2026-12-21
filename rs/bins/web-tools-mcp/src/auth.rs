//! Constant-time bearer token authentication for `web-tools-mcp`.
//!
//! Compares SHA-256 digests of the expected and presented token using `subtle::ConstantTimeEq`
//! so neither byte content nor token length leaks through timing. Raw token bytes are never
//! stored for logging or included in `Debug` output or error messages.

use axum::http::HeaderMap;
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

/// Minimum accepted bearer token length (32 bytes = 256 bits for ASCII tokens).
pub const MIN_TOKEN_LEN: usize = 32;
/// Maximum accepted bearer token length to bound hashing work on hostile headers.
pub const MAX_TOKEN_LEN: usize = 512;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TokenError {
    TooShort(usize),
    InvalidChar(usize),
}

/// Digest-backed bearer token wrapper. Never holds the raw secret in `Debug`.
#[derive(Clone)]
pub struct AuthToken {
    digest: [u8; 32],
    raw: String,
}

impl std::fmt::Debug for AuthToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("AuthToken(<redacted>)")
    }
}

impl AuthToken {
    /// Validates and constructs an [`AuthToken`].
    /// Requires printable ASCII (`0x21..=0x7E`, no whitespace or control bytes) and length
    /// between [`MIN_TOKEN_LEN`] and [`MAX_TOKEN_LEN`].
    pub fn parse(raw: &str) -> Result<Self, TokenError> {
        let len = raw.len();
        if len < MIN_TOKEN_LEN {
            return Err(TokenError::TooShort(len));
        }
        if len > MAX_TOKEN_LEN || !raw.bytes().all(|b| (0x21..=0x7e).contains(&b)) {
            return Err(TokenError::InvalidChar(len));
        }
        let digest = sha256_bytes(raw.as_bytes());
        Ok(Self {
            digest,
            raw: raw.to_owned(),
        })
    }

    /// Raw token reference solely for egress scrubbing so the service never echoes its own
    /// token in outgoing queries or URLs. Never log this value.
    pub(crate) fn as_scrub_secret(&self) -> &str {
        &self.raw
    }

    /// SHA-256 digest of the token, safe for keying per-token concurrency limits without
    /// retaining or logging raw secret bytes.
    pub fn digest(&self) -> [u8; 32] {
        self.digest
    }

    /// Constant-time check against a presented bearer secret string.
    /// Returns `false` if length is outside `[MIN_TOKEN_LEN, MAX_TOKEN_LEN]`.
    pub fn verify_secret(&self, presented: &str) -> bool {
        let bytes = presented.as_bytes();
        // Always hash to keep branches minimal; enforce printable bounds afterward in constant-ish way.
        let bounded = bytes.get(..MAX_TOKEN_LEN.min(bytes.len())).unwrap_or(&[]);
        let presented_digest = sha256_bytes(bounded);
        let eq = bool::from(self.digest.ct_eq(&presented_digest));
        let len_ok = bytes.len() >= MIN_TOKEN_LEN && bytes.len() <= MAX_TOKEN_LEN;
        let printable_ok = bytes.iter().all(|b| (0x21..=0x7e).contains(b));
        // Bitwise `&` avoids short-circuiting across the three checks.
        #[allow(clippy::needless_bitwise_bool)]
        {
            eq & len_ok & printable_ok
        }
    }

    /// Extracts and verifies a single `Authorization: Bearer <token>` header.
    /// Rejects missing headers, duplicate `Authorization` headers, non-Bearer schemes,
    /// extra whitespace/parameters, short tokens, and mismatched tokens.
    pub fn verify_headers(&self, headers: &HeaderMap) -> bool {
        let mut iter = headers.get_all(axum::http::header::AUTHORIZATION).iter();
        let Some(first) = iter.next() else {
            return false;
        };
        // Reject duplicate Authorization headers (request smuggling / ambiguity defense).
        if iter.next().is_some() {
            return false;
        }
        let Ok(value) = first.to_str() else {
            return false;
        };
        // RFC 6750 scheme match (case-insensitive "Bearer") followed by exactly one ASCII space.
        let Some((scheme, rest)) = value.split_once(' ') else {
            return false;
        };
        if !scheme.eq_ignore_ascii_case("bearer") || rest.is_empty() {
            return false;
        }
        self.verify_secret(rest)
    }
}

fn sha256_bytes(input: &[u8]) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(input);
    let out = hasher.finalize();
    let mut buf = [0u8; 32];
    buf.copy_from_slice(out.as_slice());
    buf
}
