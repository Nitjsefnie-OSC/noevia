//! Credential envelopes (noevia#979): the Rust port of noevia-core's `server/secret-envelope.cjs`
//! (`versionOf`, `decryptWith`, `open`, `encrypt`, moved there unchanged from `secrets.cjs`).
//!
//! Formats (the text after the prefix is base64url of `iv(12) | tag(16) | body`):
//! - `enc:v1:` AES-256-GCM with no associated data (legacy, still opens);
//! - `enc:v2:` AES-256-GCM with AAD `noevia:user:<userId>`, so a value copied to another account
//!   fails to open. The user field may instead be a [`Binding`] context (`bind1|...`, built only
//!   by [`Binding::provider_key`]; noevia#2996): the value then opens only for that account's (or
//!   the shared file's) row with that id, read with [`open_bound`] and written with [`seal_bound`].
//!
//! Key derivation and storage stay in Node: every call takes the key bytes (and, for [`seal`], the
//! 12-byte nonce from Node's `crypto.randomBytes`), so this crate needs no RNG and the WebAssembly
//! module keeps zero imports. AES-GCM, including the constant-time tag check, is RustCrypto's
//! `aes-gcm`; nothing here implements a cipher mode.
//!
//! Compatibility with Node, for every stored value:
//! - an envelope is read as UTF-16 code units, exactly as JS sees the string: the prefix test is
//!   on units, and the base64url text is decoded like Node's `Buffer.from(s, 'base64url')`
//!   ([`decode_base64_node`]: the low byte of each unit, either alphabet, other characters
//!   skipped, `=` ends the data, a trailing partial group kept);
//! - plaintext crosses as bytes (Node encodes it to UTF-8 and decodes the result, so lossy
//!   conversion of lone surrogates or invalid UTF-8 happens on the Node side, identically).
//!
//! One deliberate difference: a decoded envelope shorter than 28 bytes (a tag shorter than 16
//! bytes) is refused. Node would check such a truncated tag; Node never writes one.
//!
//! Failures carry only a fixed code ([`Error::code`]); no key, plaintext or ciphertext is ever in
//! an error. Decrypted plaintext is held in [`Zeroizing`] buffers, so a failed tag check (and every
//! intermediate copy) is wiped.
#![forbid(unsafe_code)]

use aes_gcm::aead::{AeadInPlace, KeyInit};
use aes_gcm::{Aes256Gcm, Key, Nonce, Tag};
use std::fmt;
use zeroize::Zeroizing;

pub use zeroize;

/// Key length (AES-256).
pub const KEY_BYTES: usize = 32;
/// Nonce (IV) length.
pub const NONCE_BYTES: usize = 12;
/// GCM tag length.
pub const TAG_BYTES: usize = 16;
/// Largest plaintext [`seal`] accepts: 8 MiB (credentials are kilobytes).
pub const MAX_PLAIN_BYTES: usize = 8 * 1024 * 1024;
/// Largest value [`open`] accepts, in UTF-16 units: room for any [`seal`] output plus slack.
pub const MAX_ENVELOPE_UNITS: usize = 12 * 1024 * 1024;
/// Largest user id (UTF-8 bytes).
pub const MAX_USER_BYTES: usize = 64 * 1024;

const AAD_PREFIX: &[u8] = b"noevia:user:";

/// Why a call failed. Codes are fixed and say nothing about the inputs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    /// A `enc:v2:` value without a user id (JS: 'credential is bound to an account').
    Bound,
    /// No key opens the value: wrong key, wrong user, truncated, tampered or malformed.
    Unopenable,
    /// An input over its cap.
    TooLarge,
    /// A key or nonce of the wrong length.
    Input,
}

impl Error {
    /// A stable machine-readable code, used across the WebAssembly boundary.
    pub fn code(&self) -> &'static str {
        match self {
            Error::Bound => "bound",
            Error::Unopenable => "unopenable",
            Error::TooLarge => "too_large",
            Error::Input => "input",
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.code())
    }
}

/// JS `versionOf`: 2 for `enc:v2:`, 1 for `enc:v1:`, else 0.
pub fn version_of(units: &[u16]) -> u8 {
    let starts =
        |p: &[u8]| units.len() >= p.len() && units.iter().zip(p).all(|(u, b)| *u == u16::from(*b));
    if starts(b"enc:v2:") {
        2
    } else if starts(b"enc:v1:") {
        1
    } else {
        0
    }
}

fn b64_value(c: u8) -> Option<u32> {
    match c {
        b'A'..=b'Z' => Some(u32::from(c - b'A')),
        b'a'..=b'z' => Some(u32::from(c - b'a') + 26),
        b'0'..=b'9' => Some(u32::from(c - b'0') + 52),
        b'+' | b'-' => Some(62),
        b'/' | b'_' => Some(63),
        _ => None,
    }
}

/// Node's `Buffer.from(s, 'base64url')` on a JS string given as UTF-16 units.
pub fn decode_base64_node(units: &[u16]) -> Vec<u8> {
    let mut out = Vec::with_capacity(units.len() / 4 * 3 + 3);
    let (mut acc, mut n) = (0u32, 0u8);
    for &u in units {
        // Node reads a two-byte string's units through their low byte.
        let c = (u & 0xff) as u8;
        if c == b'=' {
            break;
        }
        let Some(v) = b64_value(c) else { continue };
        acc = (acc << 6) | v;
        n += 1;
        if n == 4 {
            out.extend_from_slice(&[(acc >> 16) as u8, (acc >> 8) as u8, acc as u8]);
            (acc, n) = (0, 0);
        }
    }
    match n {
        2 => out.push((acc >> 4) as u8),
        3 => out.extend_from_slice(&[(acc >> 10) as u8, (acc >> 2) as u8]),
        _ => {}
    }
    out
}

/// Canonical unpadded base64url (Node's `toString('base64url')`).
pub fn encode_base64url(bytes: &[u8]) -> String {
    const A: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let ch = |v: u32| char::from(A.get((v & 63) as usize).copied().unwrap_or(b'A'));
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b = |i: usize| u32::from(chunk.get(i).copied().unwrap_or(0));
        let v = (b(0) << 16) | (b(1) << 8) | b(2);
        out.push(ch(v >> 18));
        out.push(ch(v >> 12));
        if chunk.len() > 1 {
            out.push(ch(v >> 6));
        }
        if chunk.len() > 2 {
            out.push(ch(v));
        }
    }
    out
}

fn aad(version: u8, user: Option<&[u8]>) -> Zeroizing<Vec<u8>> {
    let mut a = Zeroizing::new(Vec::new());
    if version == 2 {
        if let Some(u) = user {
            a.extend_from_slice(AAD_PREFIX);
            a.extend_from_slice(u);
        }
    }
    a
}

fn cipher(key: &[u8]) -> Result<Aes256Gcm, Error> {
    if key.len() != KEY_BYTES {
        return Err(Error::Input);
    }
    Ok(Aes256Gcm::new(Key::<Aes256Gcm>::from_slice(key)))
}

/// JS `decryptWith`: open the decoded envelope `raw` (`iv | tag | body`) under `key`. `user` is
/// the AAD's user id, used only for version 2.
///
/// Private (sbstndalton/noevia-rs#843 R-a): it has no `bind1|` refusal, so the only ways in are
/// [`open`] (which refuses a binding context first) and [`open_bound`] (whose context is a
/// [`Binding`]).
fn decrypt_with(
    key: &[u8],
    raw: &[u8],
    version: u8,
    user: Option<&[u8]>,
) -> Result<Zeroizing<Vec<u8>>, Error> {
    let gcm = cipher(key)?;
    let (Some(iv), Some(tag), Some(body)) = (
        raw.get(..NONCE_BYTES),
        raw.get(NONCE_BYTES..NONCE_BYTES + TAG_BYTES),
        raw.get(NONCE_BYTES + TAG_BYTES..),
    ) else {
        return Err(Error::Unopenable);
    };
    // Wrapped before decrypting: a failed tag check must not leave bytes behind.
    let mut buf = Zeroizing::new(body.to_vec());
    gcm.decrypt_in_place_detached(
        Nonce::from_slice(iv),
        &aad(version, user),
        &mut buf,
        Tag::from_slice(tag),
    )
    .map_err(|_| Error::Unopenable)?;
    Ok(buf)
}

/// Which key opened a value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyUsed {
    /// Not an envelope: the caller keeps the value as it is.
    None,
    Current,
    Previous,
}

impl KeyUsed {
    /// Wire tag.
    pub fn tag(self) -> u8 {
        match self {
            KeyUsed::None => 0,
            KeyUsed::Current => 1,
            KeyUsed::Previous => 2,
        }
    }
}

/// JS `open`: `units` is the stored value as UTF-16 units; `user` is `Some(String(userId))` when
/// the JS `hasUser(userId)`. Tries `current`, then `previous`. Plaintext is empty for
/// [`KeyUsed::None`].
///
/// A `user` that starts with [`BIND_PREFIX`] is refused ([`Error::Unopenable`]) before anything
/// is read (noevia#2996): a binding context names a row's provider key, and a bound value opens
/// only through [`open_bound`], so no caller can open another row's key by passing its context
/// as an account id.
///
/// There is no public decrypt that skips this check (sbstndalton/noevia-rs#843 R-a): the raw
/// primitive under `open` is private, so this does not compile.
///
/// ```compile_fail
/// let _ = secret_envelope::decrypt_with(&[0; 32], &[0; 28], 2, Some(b"bind1|x"));
/// ```
pub fn open(
    current: &[u8],
    previous: Option<&[u8]>,
    units: &[u16],
    user: Option<&[u8]>,
) -> Result<(KeyUsed, Zeroizing<Vec<u8>>), Error> {
    if user.is_some_and(is_binding_context) {
        return Err(Error::Unopenable);
    }
    open_unchecked(current, previous, units, user)
}

/// [`open`] without the binding-context refusal: [`open_bound`]'s path, whose `user` is a
/// [`Binding`]'s context.
fn open_unchecked(
    current: &[u8],
    previous: Option<&[u8]>,
    units: &[u16],
    user: Option<&[u8]>,
) -> Result<(KeyUsed, Zeroizing<Vec<u8>>), Error> {
    if units.len() > MAX_ENVELOPE_UNITS || user.is_some_and(|u| u.len() > MAX_USER_BYTES) {
        return Err(Error::TooLarge);
    }
    if current.len() != KEY_BYTES || previous.is_some_and(|k| k.len() != KEY_BYTES) {
        return Err(Error::Input);
    }
    let version = version_of(units);
    if version == 0 {
        return Ok((KeyUsed::None, Zeroizing::new(Vec::new())));
    }
    if version == 2 && user.is_none() {
        return Err(Error::Bound);
    }
    let raw = decode_base64_node(units.get(7..).unwrap_or(&[]));
    match decrypt_with(current, &raw, version, user) {
        Ok(plain) => Ok((KeyUsed::Current, plain)),
        Err(e) => match previous {
            Some(prev) => decrypt_with(prev, &raw, version, user).map(|p| (KeyUsed::Previous, p)),
            None => Err(e),
        },
    }
}

/// JS `encrypt` after its empty-value check: `enc:v2:` (AAD bound to `user`) when `user` is
/// `Some`, else `enc:v1:`. `nonce` must be 12 fresh random bytes from the caller's CSPRNG.
///
/// A `user` that starts with [`BIND_PREFIX`] is refused ([`Error::Input`]): a binding context is
/// built only by [`Binding`] and sealed only by [`seal_bound`], so no account id can forge one.
pub fn seal(key: &[u8], nonce: &[u8], plain: &[u8], user: Option<&[u8]>) -> Result<String, Error> {
    if user.is_some_and(is_binding_context) {
        return Err(Error::Input);
    }
    seal_unchecked(key, nonce, plain, user)
}

fn seal_unchecked(
    key: &[u8],
    nonce: &[u8],
    plain: &[u8],
    user: Option<&[u8]>,
) -> Result<String, Error> {
    if plain.len() > MAX_PLAIN_BYTES || user.is_some_and(|u| u.len() > MAX_USER_BYTES) {
        return Err(Error::TooLarge);
    }
    if nonce.len() != NONCE_BYTES {
        return Err(Error::Input);
    }
    let gcm = cipher(key)?;
    let version = if user.is_some() { 2 } else { 1 };
    let mut raw = Vec::with_capacity(NONCE_BYTES + TAG_BYTES + plain.len());
    raw.extend_from_slice(nonce);
    raw.extend_from_slice(&[0; TAG_BYTES]);
    raw.extend_from_slice(plain);
    let tag = {
        let body = raw.get_mut(NONCE_BYTES + TAG_BYTES..).ok_or(Error::Input)?;
        gcm.encrypt_in_place_detached(Nonce::from_slice(nonce), &aad(version, user), body)
            .map_err(|_| Error::TooLarge)?
    };
    if let Some(slot) = raw.get_mut(NONCE_BYTES..NONCE_BYTES + TAG_BYTES) {
        slot.copy_from_slice(&tag);
    }
    Ok(format!("enc:v{version}:{}", encode_base64url(&raw)))
}

// ---------------------------------------------------------------------------------------------
// Bindings (sbstndalton/noevia#2996): a sealed value bound to where it lives, not only to an account.

/// The start of every binding context. No account id (`^[0-9a-f-]{36}$`) can start with it, so a
/// binding never equals an account-only `enc:v2` user, in either direction.
pub const BIND_PREFIX: &[u8] = b"bind1|";
/// Largest row id a binding names (bytes).
pub const MAX_ROW_ID_BYTES: usize = 128;

/// Where a sealed value lives; the only way to build a `bind1|` context.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Owner<'a> {
    /// An account's own file (`users/<id>/...`): the account id, any ASCII case.
    Account(&'a str),
    /// The shared file every account reads.
    Shared,
}

/// A binding context: the bytes used as the `enc:v2` user field (AAD `noevia:user:<context>`).
/// Not secret (an account id and a row id), but wiped on drop like every AAD here.
#[derive(Clone, PartialEq, Eq)]
pub struct Binding(Zeroizing<Vec<u8>>);

impl fmt::Debug for Binding {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("Binding")
            .field(&String::from_utf8_lossy(&self.0))
            .finish()
    }
}

/// `^[0-9a-f-]{36}$` after ASCII lower-casing, lower-cased.
fn account_id(id: &str) -> Option<String> {
    let lower = id.to_ascii_lowercase();
    (lower.len() == 36 && lower.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-'))
        .then_some(lower)
}

/// `^[A-Za-z0-9._:-]{1,128}$`.
fn row_id_ok(id: &str) -> bool {
    (1..=MAX_ROW_ID_BYTES).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'-'))
}

impl Binding {
    /// A provider API key's binding:
    /// `bind1|provider-api-key|account:<accountId>|row:<rowId>` for an account's file,
    /// `bind1|provider-api-key|shared|row:<rowId>` for the shared file. [`Error::Input`] when the
    /// account id or the row id is outside the rules (the caller keeps such a row `enc:v1`).
    pub fn provider_key(owner: Owner<'_>, row_id: &str) -> Result<Binding, Error> {
        if !row_id_ok(row_id) {
            return Err(Error::Input);
        }
        let scope = match owner {
            Owner::Account(id) => format!("account:{}", account_id(id).ok_or(Error::Input)?),
            Owner::Shared => "shared".to_owned(),
        };
        let mut ctx = Zeroizing::new(Vec::with_capacity(64 + row_id.len()));
        ctx.extend_from_slice(BIND_PREFIX);
        ctx.extend_from_slice(b"provider-api-key|");
        ctx.extend_from_slice(scope.as_bytes());
        ctx.extend_from_slice(b"|row:");
        ctx.extend_from_slice(row_id.as_bytes());
        Ok(Binding(ctx))
    }

    /// The context bytes (the `enc:v2` user field).
    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }
}

/// Whether an account-only `user` would forge a binding (it starts with [`BIND_PREFIX`]).
pub fn is_binding_context(user: &[u8]) -> bool {
    user.starts_with(BIND_PREFIX)
}

/// Version-dispatched open of a value that may be bound: `enc:v1` opens with no AAD (the binding
/// is ignored), `enc:v2` opens only with exactly `binding` (`None`: [`Error::Bound`]), anything
/// else is not an envelope ([`KeyUsed::None`], empty plaintext). Current key first, then previous.
pub fn open_bound(
    current: &[u8],
    previous: Option<&[u8]>,
    units: &[u16],
    binding: Option<&Binding>,
) -> Result<(KeyUsed, Zeroizing<Vec<u8>>), Error> {
    match version_of(units) {
        2 => match binding {
            Some(b) => open_unchecked(current, previous, units, Some(b.as_bytes())),
            None => {
                if units.len() > MAX_ENVELOPE_UNITS {
                    return Err(Error::TooLarge);
                }
                Err(Error::Bound)
            }
        },
        _ => open_unchecked(current, previous, units, None),
    }
}

/// `enc:v2` sealed to `binding` (AAD `noevia:user:<context>`).
pub fn seal_bound(
    key: &[u8],
    nonce: &[u8],
    plain: &[u8],
    binding: &Binding,
) -> Result<String, Error> {
    seal_unchecked(key, nonce, plain, Some(binding.as_bytes()))
}

/// UTF-16LE bytes to units (the wire form of a JS string); `None` for an odd length.
pub fn units_from_le(bytes: &[u8]) -> Option<Vec<u16>> {
    let (pairs, rest) = bytes.as_chunks::<2>();
    if !rest.is_empty() {
        return None;
    }
    Some(pairs.iter().map(|p| u16::from_le_bytes(*p)).collect())
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;

    fn u(s: &str) -> Vec<u16> {
        s.encode_utf16().collect()
    }

    #[test]
    fn versions_and_base64() {
        assert_eq!(version_of(&u("enc:v2:x")), 2);
        assert_eq!(version_of(&u("enc:v1:")), 1);
        assert_eq!(version_of(&u("enc:v3:x")), 0);
        assert_eq!(version_of(&u("enc:v1")), 0);
        assert_eq!(decode_base64_node(&u("YQ")), b"a");
        assert_eq!(decode_base64_node(&u("aGVsb=G8")), b"hel");
        assert_eq!(
            decode_base64_node(&u("aGVs\u{161}bG8")),
            [0x68, 0x65, 0x6c, 0x69, 0xb1, 0xbc]
        );
        assert_eq!(encode_base64url(b"hello world!!"), "aGVsbG8gd29ybGQhIQ");
    }

    #[test]
    fn round_trip_and_refusals() {
        let k = [7u8; 32];
        let other = [8u8; 32];
        let n = [1u8; 12];
        let v2 = seal(&k, &n, "s\u{e9}cret".as_bytes(), Some(b"u1")).unwrap();
        assert!(v2.starts_with("enc:v2:"));
        let (used, p) = open(&k, None, &u(&v2), Some(b"u1")).unwrap();
        assert_eq!(
            (used, p.as_slice()),
            (KeyUsed::Current, "s\u{e9}cret".as_bytes())
        );
        assert_eq!(
            open(&k, None, &u(&v2), Some(b"u2")).unwrap_err(),
            Error::Unopenable
        );
        assert_eq!(open(&k, None, &u(&v2), None).unwrap_err(), Error::Bound);
        assert_eq!(
            open(&other, Some(&k), &u(&v2), Some(b"u1")).unwrap().0,
            KeyUsed::Previous
        );
        assert_eq!(
            open(&other, None, &u(&v2), Some(b"u1")).unwrap_err(),
            Error::Unopenable
        );
        let v1 = seal(&k, &n, b"", None).unwrap();
        assert_eq!(open(&k, None, &u(&v1), Some(b"x")).unwrap().1.len(), 0);
        assert_eq!(open(&k, None, &u("plain"), None).unwrap().0, KeyUsed::None);
        assert_eq!(
            open(&k, None, &u("enc:v1:"), None).unwrap_err(),
            Error::Unopenable
        );
        assert_eq!(seal(&k, &[0; 11], b"a", None).unwrap_err(), Error::Input);
        assert_eq!(seal(&k[..31], &n, b"a", None).unwrap_err(), Error::Input);
    }

    fn raw_of(envelope: &str) -> Vec<u8> {
        decode_base64_node(&u(envelope)[7..])
    }

    fn v1_of(raw: &[u8]) -> Vec<u16> {
        u(&format!("enc:v1:{}", encode_base64url(raw)))
    }

    #[test]
    fn a_text_without_an_exact_enc_v1_or_v2_prefix_is_never_decrypted() {
        let k = [7u8; 32];
        for text in ["enc:v3:AAAA", "enc:v0:AAAA", "enc:v1", "ENC:V1:AAAA", " enc:v1:AAAA", "enc:v:AAAA", "enc::AAAA", ""] {
            let (used, plain) = open(&k, None, &u(text), Some(b"u")).unwrap();
            assert_eq!(used, KeyUsed::None, "{text:?}");
            assert!(plain.is_empty(), "{text:?}");
        }
    }

    #[test]
    fn an_envelope_with_an_empty_body_is_refused_for_both_versions() {
        let k = [7u8; 32];
        assert_eq!(open(&k, None, &u("enc:v1:"), None).unwrap_err(), Error::Unopenable);
        assert_eq!(open(&k, None, &u("enc:v2:"), Some(b"u")).unwrap_err(), Error::Unopenable);
    }

    #[test]
    fn a_27_byte_raw_envelope_is_refused_even_when_it_is_a_valid_one_cut_short() {
        let k = [7u8; 32];
        let good = seal(&k, &[1u8; 12], b"", None).unwrap();
        let raw = raw_of(&good);
        assert_eq!(raw.len(), 28, "an empty plaintext seals to exactly iv + tag");
        assert!(open(&k, None, &u(&good), None).is_ok(), "the 28-byte boundary opens");
        assert_eq!(open(&k, None, &v1_of(&raw[..27]), None).unwrap_err(), Error::Unopenable);
        assert_eq!(open(&k, None, &v1_of(&[0u8; 27]), None).unwrap_err(), Error::Unopenable);
        assert_eq!(open(&k, None, &v1_of(&raw[..12]), None).unwrap_err(), Error::Unopenable);
    }

    #[test]
    fn a_28_byte_raw_envelope_with_a_wrong_tag_is_refused() {
        let k = [7u8; 32];
        let mut raw = raw_of(&seal(&k, &[1u8; 12], b"", None).unwrap());
        raw[12] ^= 1;
        assert_eq!(open(&k, None, &v1_of(&raw), None).unwrap_err(), Error::Unopenable);
        assert_eq!(open(&k, None, &v1_of(&[0u8; 28]), None).unwrap_err(), Error::Unopenable);
    }

    #[test]
    fn a_tampered_body_or_a_wrong_tag_on_a_longer_envelope_is_refused() {
        let k = [7u8; 32];
        let good = raw_of(&seal(&k, &[1u8; 12], b"hello world", Some(b"u")).unwrap());
        for at in [0, 12, 28, good.len() - 1] {
            let mut raw = good.clone();
            raw[at] ^= 0x80;
            let text = u(&format!("enc:v2:{}", encode_base64url(&raw)));
            assert_eq!(open(&k, None, &text, Some(b"u")).unwrap_err(), Error::Unopenable, "byte {at}");
        }
    }

    #[test]
    fn an_envelope_over_the_size_cap_is_refused_as_too_large() {
        let k = [7u8; 32];
        let mut units = u("enc:v1:");
        units.resize(MAX_ENVELOPE_UNITS + 1, u16::from(b'A'));
        assert_eq!(open(&k, None, &units, None).unwrap_err(), Error::TooLarge);
    }

    #[test]
    fn an_envelope_whose_body_is_not_base64_is_refused() {
        let k = [7u8; 32];
        for text in ["enc:v1:!!!!!!!!", "enc:v1:====", "enc:v1:  \n ", "enc:v2:\u{1F512}\u{1F512}"] {
            assert_eq!(open(&k, None, &u(text), Some(b"u")).unwrap_err(), Error::Unopenable, "{text:?}");
        }
    }

    #[test]
    fn a_key_of_the_wrong_length_is_refused_before_any_envelope_is_read() {
        let good = seal(&[7u8; 32], &[1u8; 12], b"x", None).unwrap();
        assert_eq!(open(&[7u8; 31], None, &u(&good), None).unwrap_err(), Error::Input);
        assert_eq!(open(&[7u8; 33], None, &u(&good), None).unwrap_err(), Error::Input);
        assert_eq!(open(&[7u8; 32], Some(&[7u8; 16]), &u(&good), None).unwrap_err(), Error::Input);
    }
}
