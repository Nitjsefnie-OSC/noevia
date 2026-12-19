//! The grant token: canonical encoding, MAC first, one encoding per grant, no authority fields.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use borrowed_intelligence::*;
use egress::{b64url_decode, b64url_encode};

const NOW: u64 = 1_800_000_000_000;

fn key() -> BorrowKey {
    BorrowKey::from_bytes([7u8; 32])
}

fn grant() -> BorrowGrant {
    BorrowGrant {
        account: "acct-1".into(),
        provider: "mockco".into(),
        intermediary: DIRECT.into(),
        model: "mock-large".into(),
        endpoint: "ep-main".into(),
        purpose: "review".into(),
        project: "proj-1".into(),
        categories: vec![Category::Goal, Category::Memory],
        usage: Usage::Once,
        iat: NOW,
        exp: NOW + 3_600_000,
        nonce: "nnnnnnnnnnnnnnnnnnnnnn".into(),
    }
}

#[test]
fn round_trip_and_canonical_form() {
    let t = mint(&key(), &grant(), NOW).unwrap();
    assert!(t.starts_with("nbi1."));
    assert_eq!(verify(&key(), t.as_bytes(), NOW + 1).unwrap(), grant());
    assert_eq!(
        canonical_payload(&grant()),
        r#"{"v":1,"acct":"acct-1","provider":"mockco","via":"direct","model":"mock-large","ep":"ep-main","purpose":"review","project":"proj-1","cats":["goal","memory"],"use":"once","iat":1800000000000,"exp":1800003600000,"nonce":"nnnnnnnnnnnnnnnnnnnnnn"}"#
    );
}

#[test]
fn field_rules_refuse_to_mint() {
    let bad = [
        BorrowGrant {
            categories: vec![],
            ..grant()
        },
        BorrowGrant {
            categories: vec![Category::Memory, Category::Goal],
            ..grant()
        },
        BorrowGrant {
            categories: vec![Category::Goal, Category::Goal],
            ..grant()
        },
        BorrowGrant {
            model: "a b".into(),
            ..grant()
        },
        BorrowGrant {
            provider: String::new(),
            ..grant()
        },
        BorrowGrant {
            exp: NOW,
            ..grant()
        },
        BorrowGrant {
            exp: NOW + MAX_LIFETIME_MS + 1,
            ..grant()
        },
        BorrowGrant {
            nonce: "short".into(),
            ..grant()
        },
    ];
    for g in bad {
        assert!(mint(&key(), &g, NOW).is_none(), "{g:?}");
    }
}

#[test]
fn window_and_clock_rules() {
    let t = mint(&key(), &grant(), NOW).unwrap();
    assert_eq!(
        verify(&key(), t.as_bytes(), NOW + 3_600_000),
        Err(GrantError::Expired)
    );
    assert_eq!(
        verify(&key(), t.as_bytes(), NOW - 120_000),
        Err(GrantError::NotYetValid)
    );
    assert!(verify(&key(), t.as_bytes(), NOW - 30_000).is_ok());
}

/// A validly signed token whose payload carries an extra field (a tool permission, say) is not a
/// grant: the payload must re-encode to the same bytes, so unknown fields are malformed. The test
/// signs with the real key to show it is the encoding rule, not the MAC, that refuses.
#[test]
fn a_tool_field_cannot_ride_in_a_signed_grant() {
    use hmac::{Hmac, Mac};
    let payload =
        canonical_payload(&grant()).replacen("\"v\":1,", "\"v\":1,\"tools\":[\"shell\"],", 1);
    let signed = format!("nbi1.{}", b64url_encode(payload.as_bytes()));
    let mut m = <Hmac<sha2::Sha256> as Mac>::new_from_slice(&[7u8; 32]).unwrap();
    m.update(signed.as_bytes());
    let tag = m.finalize().into_bytes();
    let token = format!("{signed}.{}", b64url_encode(&tag));
    assert_eq!(
        verify(&key(), token.as_bytes(), NOW + 1),
        Err(GrantError::Malformed)
    );
    // A "diary" category is just as unwritable.
    let payload = canonical_payload(&grant()).replace("\"memory\"", "\"diary\"");
    let signed = format!("nbi1.{}", b64url_encode(payload.as_bytes()));
    let mut m = <Hmac<sha2::Sha256> as Mac>::new_from_slice(&[7u8; 32]).unwrap();
    m.update(signed.as_bytes());
    let token = format!("{signed}.{}", b64url_encode(&m.finalize().into_bytes()));
    assert_eq!(
        verify(&key(), token.as_bytes(), NOW + 1),
        Err(GrantError::Malformed)
    );
    assert!(b64url_decode(b"").is_some());
}

#[test]
fn key_debug_is_redacted_and_hex_parses() {
    assert_eq!(format!("{:?}", key()), "BorrowKey(<redacted>)");
    let hex = "00".repeat(32);
    assert!(BorrowKey::from_hex(&format!("{hex}\n")).is_ok());
    assert!(BorrowKey::from_hex("abc").is_err());
}

#[test]
fn nonce_from_sixteen_bytes_is_a_valid_nonce() {
    let n = nonce_from(&[0xab; 16]);
    assert_eq!(n.len(), 22);
    let g = BorrowGrant {
        nonce: n,
        ..grant()
    };
    let t = mint(&key(), &g, NOW).unwrap();
    assert_eq!(verify(&key(), t.as_bytes(), NOW + 1).unwrap(), g);
}
