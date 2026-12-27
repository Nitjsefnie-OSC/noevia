//! Proof v2: a read under the owner's switch names the chat that asks, under the same signature.
//! The key, the chats and the Diary behind it are made up.
use super::*;
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use noevia_server::hermes_diary_bridge::{
    pickup_message, proof_message, proof_message_v2, SWITCH_SESSION_ID,
};
use p256::ecdsa::{signature::Signer as _, signature::Verifier as _, Signature, SigningKey};
use std::sync::atomic::{AtomicU64, Ordering};

pub(super) const READ_DAY: &str = "/api/internal/hermes-diary/v1/day";
const CHAT: &str = "api_1766361000_0a1b2c3d";

fn key() -> SigningKey {
    SigningKey::from_slice(&[7; 32]).unwrap()
}

fn sign(text: &str) -> String {
    let sig: Signature = key().sign(text.as_bytes());
    URL_SAFE_NO_PAD.encode(sig.to_der().as_bytes())
}

pub(super) fn nonce() -> String {
    static N: AtomicU64 = AtomicU64::new(0);
    format!("synthetic-v2-nonce-{:08}", N.fetch_add(1, Ordering::SeqCst))
}

/// The proof header of one read of `target`: v2 with a chat number, v1 without.
fn proof(target: &str, bearer: &str, chat: Option<&str>, nonce: &str) -> String {
    let at = now_ms();
    let (version, text) = match chat {
        None => ("v1", proof_message("GET", target, at, nonce, b"", bearer)),
        Some(id) => (
            "v2",
            proof_message_v2("GET", target, at, nonce, id, b"", bearer),
        ),
    };
    format!(
        "X-Noevia-Grant-Proof: {version}.{at}.{nonce}.{}",
        sign(&text)
    )
}

pub(super) fn chat_header(id: &str) -> String {
    format!("X-Novie-Chat-Id: {id}")
}

/// The switch of `OWNER_A`, on and collected by the made-up key.
pub(super) async fn collected(b: &Booted) -> String {
    let on = json!({"confirmed": true, "serviceTokenId": TOK_A_LOCAL});
    let r = owner_call(b, "POST", "novie-switch/enable", COOKIE_A, on).await;
    assert_eq!(r.status, 200, "{}", r.body);
    let public = URL_SAFE_NO_PAD.encode(key().verifying_key().to_encoded_point(false).as_bytes());
    let (at, nonce) = (now_ms(), nonce());
    let signature = sign(&pickup_message(SVC_A_LOCAL, &public, at, &nonce));
    let body =
        json!({"publicKey": public, "timestampMs": at, "nonce": nonce, "signature": signature});
    let headers = [
        format!("X-Noevia-Service-Token: {SVC_A_LOCAL}"),
        "Content-Type: application/json".to_owned(),
    ];
    let pickup = "/api/internal/hermes-diary/v1/switch/pickup";
    let r = send(b.internal_addr, "POST", pickup, &headers, &body.to_string()).await;
    assert_eq!(r.status, 200, "{}", r.body);
    r.json()["grantToken"].as_str().unwrap().to_owned()
}

async fn send_read(b: &Booted, bearer: &str, extra: &[String]) -> Reply {
    let mut headers = bridge_hdrs(bearer, SWITCH_SESSION_ID, SVC_A_LOCAL);
    headers.extend_from_slice(extra);
    send(b.internal_addr, "GET", READ_DAY, &headers, "").await
}

/// One read of the made-up day, as her updated program sends it (`chat`) or as the old one does.
pub(super) async fn read(b: &Booted, bearer: &str, chat: Option<&str>) -> Reply {
    let mut extra = vec![proof(READ_DAY, bearer, chat, &nonce())];
    extra.extend(chat.map(chat_header));
    send_read(b, bearer, &extra).await
}

pub(super) async fn started(dir: &Path) -> Booted {
    seed(dir);
    boot_with_grants(dir, Some("token"), None, true).await
}

#[tokio::test]
async fn both_proofs_read_and_a_number_counts_only_when_v2_signed_it() {
    let d = tempfile::tempdir().unwrap();
    let b = started(d.path()).await;
    let bearer = collected(&b).await;
    for chat in [None, Some(CHAT)] {
        let r = read(&b, &bearer, chat).await;
        assert_eq!(r.status, 200, "{chat:?}: {}", r.body);
        assert!(r.body.contains(DIARY_MARKER));
    }
    let v1 = || proof(READ_DAY, &bearer, None, &nonce());
    let v2 = |id: &str| proof(READ_DAY, &bearer, Some(id), &nonce());
    let long = "a".repeat(129);
    let v3 = v2(CHAT).replace(" v2.", " v3.");
    let as_v1 = v2(CHAT).replace(" v2.", " v1.");
    let cases = [
        ("v1 beside a number", vec![v1(), chat_header(CHAT)]),
        ("v1 beside an empty number", vec![v1(), chat_header("")]),
        ("v2 without a number", vec![v2(CHAT)]),
        (
            "v2 with the number twice",
            vec![v2(CHAT), chat_header(CHAT), chat_header(CHAT)],
        ),
        (
            "v2 with another number",
            vec![v2(CHAT), chat_header("api_1766361000_ffffffff")],
        ),
        ("v2 with an empty number", vec![v2(""), chat_header("")]),
        ("v2 with a space", vec![v2("a b"), chat_header("a b")]),
        ("v2 with a slash", vec![v2("a/b"), chat_header("a/b")]),
        ("v2 too long", vec![v2(&long), chat_header(&long)]),
        ("v2 sold as v1", vec![as_v1]),
        ("a version nobody made", vec![v3, chat_header(CHAT)]),
    ];
    for (what, extra) in cases {
        let r = send_read(&b, &bearer, &extra).await;
        assert_eq!(r.status, 403, "{what}: {}", r.body);
        assert_eq!(r.json()["error"], "grant_proof_invalid", "{what}");
        assert!(!r.body.contains(DIARY_MARKER), "{what}");
    }
    let longest = "a".repeat(128);
    assert_eq!(read(&b, &bearer, Some(&longest)).await.status, 200);
}

#[tokio::test]
async fn a_nonce_is_used_up_for_both_versions() {
    let d = tempfile::tempdir().unwrap();
    let b = started(d.path()).await;
    let bearer = collected(&b).await;
    for (first, second) in [(None, Some(CHAT)), (Some(CHAT), None)] {
        let nonce = nonce();
        for (chat, status) in [(first, 200), (second, 403)] {
            let mut extra = vec![proof(READ_DAY, &bearer, chat, &nonce)];
            extra.extend(chat.map(chat_header));
            let r = send_read(&b, &bearer, &extra).await;
            assert_eq!(r.status, status, "{chat:?}: {}", r.body);
            if status == 403 {
                assert_eq!(r.json()["error"], "grant_proof_replayed");
            }
        }
    }
}

/// The vector her side is tested against as well. Everything in it is made up.
#[test]
fn the_shared_v2_vector_verifies() {
    let text = |chat: &str| {
        proof_message_v2(
            "GET",
            "/api/internal/hermes-diary/v1/day?date=2026-12-20",
            1_766_361_600_000,
            "synthetic-nonce-02",
            chat,
            b"",
            "ndb1.synthetic",
        )
    };
    assert_eq!(
        text(CHAT),
        "noevia-diary-proof-v2\nGET\n/api/internal/hermes-diary/v1/day?date=2026-12-20\n\
         1766361600000\nsynthetic-nonce-02\napi_1766361000_0a1b2c3d\n\
         e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855\n\
         ec9538a9f3d7d3003c76632b534d8cd23a11d81e12b9f0c13bb935b6a7d076aa"
    );
    let public =
        "BB4YUy_UdUwC8wQdnHXOszuD_9gax85P6ILMscmLxYlupGwxHE4v9A3ZajZT5uRURdMt_khuztdcepDGoYiBwKM";
    assert_eq!(
        URL_SAFE_NO_PAD.encode(key().verifying_key().to_encoded_point(false).as_bytes()),
        public
    );
    let sig = URL_SAFE_NO_PAD
        .decode("MEQCIF9s3kx1P3t2heGQ4XAY-vmvmrgzINieWIcmRs0tQYvKAiAFILokUr2PDG7zzM24bMROf9qm-9JSMVy86RSkRLQg_w")
        .unwrap();
    let sig = Signature::from_der(&sig).unwrap();
    let key = key();
    let key = key.verifying_key();
    assert!(key.verify(text(CHAT).as_bytes(), &sig).is_ok());
    let other = text("api_1766361000_0a1b2c3e");
    assert!(key.verify(other.as_bytes(), &sig).is_err());
}
