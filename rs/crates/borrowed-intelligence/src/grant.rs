//! The signed borrow grant (BORROWED-INTELLIGENCE.md, "Owner-controlled access").
//!
//! Same pattern as the egress proxy's `ngr1` grants (`egress::grant`, docs/egress-grant-contract.md):
//!
//! ```text
//! token   = "nbi1." base64url(payload) "." base64url(HMAC-SHA256(key, "nbi1." base64url(payload)))
//! payload = {"v":1,"acct":…,"provider":…,"via":…,"model":…,"ep":…,"purpose":…,"project":…,
//!            "cats":[…],"use":"once"|"window","iat":…,"exp":…,"nonce":…}
//! ```
//!
//! The payload is canonical JSON: exactly those keys in that order, no whitespace, every string
//! restricted to characters that need no escaping. [`verify`] checks the MAC (constant time)
//! **before** it parses anything, then requires the payload to re-encode to the very same bytes,
//! so there is exactly one valid encoding of a grant and an extra field (for example a tool
//! permission) makes the token malformed rather than ignored.
//!
//! A grant binds one account, provider, intermediary (`direct` when there is none), model, the
//! endpoint id (`ep`, resolved to an address by the host's trusted registry, so a label alone never
//! selects where bytes go), purpose, project and set of data categories, plus an expiry. It never carries tool, action or
//! payment authority: the design separates read access from those, and there is no field for them.
//! A different prefix and key label from `ngr1` keep an egress grant from ever passing here.

use egress::{b64url_decode, b64url_encode};
use hmac::{Hmac, Mac};
use serde_json::Value;
use sha2::Sha256;

pub const GRANT_PREFIX: &str = "nbi1.";
/// HKDF label the host derives the key with (`secretStore.derive(BORROW_KEY_LABEL)`), as
/// `egress::GRANT_KEY_LABEL` does for the egress proxy.
pub const BORROW_KEY_LABEL: &str = "borrowed-intelligence-grant";
pub const MAX_CLOCK_SKEW_MS: u64 = 60_000;
/// Longest `exp - iat`: one day. "Always until revoked" is a renewed window, never an immortal token.
pub const MAX_LIFETIME_MS: u64 = 24 * 60 * 60 * 1000;
pub const MAX_TOKEN_LEN: usize = 4096;
pub const MAX_IDENT_LEN: usize = 128;
/// `via` when no intermediary serves the model.
pub const DIRECT: &str = "direct";

/// The 32-byte HMAC key. Never printed: `Debug` is redacted.
#[derive(Clone)]
pub struct BorrowKey([u8; 32]);

impl std::fmt::Debug for BorrowKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("BorrowKey(<redacted>)")
    }
}

impl BorrowKey {
    pub fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    /// Exactly 64 hex digits, optionally followed by one newline (the egress key file format).
    pub fn from_hex(text: &str) -> Result<Self, String> {
        let t = text.strip_suffix('\n').unwrap_or(text);
        let t = t.strip_suffix('\r').unwrap_or(t);
        if t.len() != 64 {
            return Err("borrow key must be 64 hex digits".into());
        }
        let mut out = [0u8; 32];
        for (i, slot) in out.iter_mut().enumerate() {
            let pair = t
                .get(i * 2..i * 2 + 2)
                .ok_or("borrow key must be 64 hex digits")?;
            *slot = u8::from_str_radix(pair, 16).map_err(|_| "borrow key must be 64 hex digits")?;
        }
        Ok(Self(out))
    }

    fn mac(&self, signed: &[u8]) -> Option<Hmac<Sha256>> {
        let mut m = <Hmac<Sha256> as Mac>::new_from_slice(&self.0).ok()?;
        m.update(signed);
        Some(m)
    }
}

/// What a grant lets a model be sent. Closed list: a Diary category does not exist, so a grant for
/// Diary data cannot be written down, let alone minted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Category {
    Goal,
    Evidence,
    Constraints,
    PriorAttempts,
    ExpectedResult,
    Attachment,
    Memory,
    ToolOutput,
}

impl Category {
    pub const ALL: [Category; 8] = [
        Category::Goal,
        Category::Evidence,
        Category::Constraints,
        Category::PriorAttempts,
        Category::ExpectedResult,
        Category::Attachment,
        Category::Memory,
        Category::ToolOutput,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Category::Goal => "goal",
            Category::Evidence => "evidence",
            Category::Constraints => "constraints",
            Category::PriorAttempts => "prior_attempts",
            Category::ExpectedResult => "expected_result",
            Category::Attachment => "attachment",
            Category::Memory => "memory",
            Category::ToolOutput => "tool_output",
        }
    }

    pub fn parse(s: &str) -> Option<Category> {
        Category::ALL.iter().copied().find(|c| c.as_str() == s)
    }
}

/// `once` is consumed by its first successful send; `window` is good until `exp` (or revocation),
/// and is still re-checked on every send.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Usage {
    Once,
    Window,
}

impl Usage {
    fn as_str(self) -> &'static str {
        match self {
            Usage::Once => "once",
            Usage::Window => "window",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BorrowGrant {
    pub account: String,
    pub provider: String,
    /// The intermediary serving the model, or [`DIRECT`].
    pub intermediary: String,
    pub model: String,
    /// The registered endpoint this grant is for (see `boundary::Registry`).
    pub endpoint: String,
    pub purpose: String,
    pub project: String,
    /// Sorted, unique, non-empty.
    pub categories: Vec<Category>,
    pub usage: Usage,
    /// Issued at, Unix milliseconds.
    pub iat: u64,
    /// Absolute expiry, Unix milliseconds.
    pub exp: u64,
    /// 16 random bytes, base64url without padding (22 characters).
    pub nonce: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GrantError {
    Malformed,
    WrongVersion,
    BadSignature,
    NotYetValid,
    Expired,
    NotAGrant,
}

impl GrantError {
    /// The refusal reason; it never contains the token.
    pub fn reason(self) -> &'static str {
        match self {
            GrantError::Malformed => "grant is malformed",
            GrantError::WrongVersion => "grant version is not supported",
            GrantError::BadSignature => "grant signature is invalid",
            GrantError::NotYetValid => "grant is not valid yet",
            GrantError::Expired => "grant has expired",
            GrantError::NotAGrant => "token is not a borrow grant",
        }
    }
}

pub(crate) fn valid_ident(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= MAX_IDENT_LEN
        && s.bytes().all(|c| {
            c.is_ascii_alphanumeric() || matches!(c, b'.' | b'_' | b':' | b'-' | b'/' | b'@')
        })
}

fn valid_nonce(n: &str) -> bool {
    n.len() == 22
        && n.bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_')
}

/// Field rules that hold for every grant regardless of the clock.
fn well_formed(g: &BorrowGrant) -> bool {
    let cats_ok = !g.categories.is_empty()
        && g.categories
            .windows(2)
            .all(|w| matches!(w, [a, b] if a < b));
    valid_ident(&g.account)
        && valid_ident(&g.provider)
        && valid_ident(&g.intermediary)
        && valid_ident(&g.model)
        && valid_ident(&g.endpoint)
        && valid_ident(&g.purpose)
        && valid_ident(&g.project)
        && cats_ok
        && valid_nonce(&g.nonce)
        && g.iat > 0
        && g.exp > g.iat
        && g.exp - g.iat <= MAX_LIFETIME_MS
}

/// The one canonical payload encoding.
pub fn canonical_payload(g: &BorrowGrant) -> String {
    let cats = g
        .categories
        .iter()
        .map(|c| format!("\"{}\"", c.as_str()))
        .collect::<Vec<_>>()
        .join(",");
    format!(
        "{{\"v\":1,\"acct\":\"{}\",\"provider\":\"{}\",\"via\":\"{}\",\"model\":\"{}\",\"ep\":\"{}\",\"purpose\":\"{}\",\"project\":\"{}\",\"cats\":[{}],\"use\":\"{}\",\"iat\":{},\"exp\":{},\"nonce\":\"{}\"}}",
        g.account,
        g.provider,
        g.intermediary,
        g.model,
        g.endpoint,
        g.purpose,
        g.project,
        cats,
        g.usage.as_str(),
        g.iat,
        g.exp,
        g.nonce
    )
}

/// A grant nonce from 16 random bytes: base64url without padding, 22 characters, the same shape
/// the egress issuer gives `ngr1` nonces. The caller supplies the randomness (the server's
/// injected source), so tests stay deterministic.
pub fn nonce_from(random: &[u8; 16]) -> String {
    b64url_encode(random)
}

/// Signs a grant. Returns None when the grant breaks a field rule, or carries an `iat` later than
/// `now_ms`. A grant is therefore never issued ahead of time: its `exp` is at most
/// `now + lifetime`, which is what the ledger's revocation and pruning rules depend on
/// ("revoke-all" covers every grant that exists, and a nonce revocation outlives the grant it
/// names). The minter's own clock gets no skew allowance: [`MAX_CLOCK_SKEW_MS`] is the budget for
/// the difference between the minter's clock and the ledger's, and the ledger spends all of it
/// (a revocation covers `iat <= at + skew`), so a grant minted at the limit of a clock that runs
/// ahead would otherwise escape a revoke made just after. Any other minter, such as the
/// server-side one, must refuse the same way.
/// The noevia server mints in production (as for `ngr1`); here minting serves the settings flow
/// and the tests.
pub fn mint(key: &BorrowKey, g: &BorrowGrant, now_ms: u64) -> Option<String> {
    if !well_formed(g) || g.iat > now_ms {
        return None;
    }
    let signed = format!(
        "{GRANT_PREFIX}{}",
        b64url_encode(canonical_payload(g).as_bytes())
    );
    let tag = key.mac(signed.as_bytes())?.finalize().into_bytes();
    Some(format!("{signed}.{}", b64url_encode(&tag)))
}

/// Verifies a token's MAC, encoding, fields and validity window at `now_ms` (Unix ms).
/// Stateless: single use and revocation are [`crate::Ledger`]'s job.
pub fn verify(key: &BorrowKey, token: &[u8], now_ms: u64) -> Result<BorrowGrant, GrantError> {
    if token.len() > MAX_TOKEN_LEN {
        return Err(GrantError::Malformed);
    }
    if !token.starts_with(GRANT_PREFIX.as_bytes()) {
        return Err(if token.starts_with(b"nbi") || token.starts_with(b"ngr") {
            GrantError::WrongVersion
        } else {
            GrantError::NotAGrant
        });
    }
    let dot = token
        .iter()
        .rposition(|&c| c == b'.')
        .ok_or(GrantError::Malformed)?;
    let (signed, tag) = token.split_at(dot);
    let tag = tag.get(1..).ok_or(GrantError::Malformed)?;
    if signed.len() <= GRANT_PREFIX.len() {
        return Err(GrantError::Malformed);
    }
    let tag = b64url_decode(tag).ok_or(GrantError::Malformed)?;
    key.mac(signed)
        .ok_or(GrantError::BadSignature)?
        .verify_slice(&tag)
        .map_err(|_| GrantError::BadSignature)?;
    let body = signed
        .get(GRANT_PREFIX.len()..)
        .ok_or(GrantError::Malformed)?;
    let payload = b64url_decode(body).ok_or(GrantError::Malformed)?;
    let g = parse_payload(&payload)?;
    if canonical_payload(&g).as_bytes() != payload.as_slice() || !well_formed(&g) {
        return Err(GrantError::Malformed);
    }
    if g.iat > now_ms.saturating_add(MAX_CLOCK_SKEW_MS) {
        return Err(GrantError::NotYetValid);
    }
    if now_ms >= g.exp {
        return Err(GrantError::Expired);
    }
    Ok(g)
}

fn parse_payload(bytes: &[u8]) -> Result<BorrowGrant, GrantError> {
    let v: Value = serde_json::from_slice(bytes).map_err(|_| GrantError::Malformed)?;
    let o = v.as_object().ok_or(GrantError::Malformed)?;
    match o.get("v").and_then(Value::as_u64) {
        Some(1) => {}
        Some(_) => return Err(GrantError::WrongVersion),
        None => return Err(GrantError::Malformed),
    }
    let s = |k: &str| {
        o.get(k)
            .and_then(Value::as_str)
            .map(str::to_owned)
            .ok_or(GrantError::Malformed)
    };
    let n = |k: &str| {
        o.get(k)
            .and_then(Value::as_u64)
            .ok_or(GrantError::Malformed)
    };
    let usage = match s("use")?.as_str() {
        "once" => Usage::Once,
        "window" => Usage::Window,
        _ => return Err(GrantError::Malformed),
    };
    let categories = o
        .get("cats")
        .and_then(Value::as_array)
        .ok_or(GrantError::Malformed)?
        .iter()
        .map(|c| c.as_str().and_then(Category::parse))
        .collect::<Option<Vec<_>>>()
        .ok_or(GrantError::Malformed)?;
    Ok(BorrowGrant {
        account: s("acct")?,
        provider: s("provider")?,
        intermediary: s("via")?,
        model: s("model")?,
        endpoint: s("ep")?,
        purpose: s("purpose")?,
        project: s("project")?,
        categories,
        usage,
        iat: n("iat")?,
        exp: n("exp")?,
        nonce: s("nonce")?,
    })
}
