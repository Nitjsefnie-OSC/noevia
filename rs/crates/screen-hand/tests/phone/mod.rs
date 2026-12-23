//! A made-up phone with a passkey, for the tests of the rules and of the program.

use p256::ecdsa::{signature::Signer, Signature, SigningKey};
use passkey::b64;
use passkey::cbor::{encode, Cbor};
use screen_hand::keyring::Entry;
use screen_hand::wire::to_sign;
use sha2::{Digest, Sha256};

pub const RP: &str = "app.example.test";
pub const ORIGIN: &str = "https://app.example.test";
pub const CHALLENGE: [u8; 32] = [42; 32];

/// A phone with one passkey.
pub struct Phone {
    pub key: SigningKey,
    pub id: String,
}

/// What the phone signs. The default is what the hand wants.
#[derive(Clone)]
pub struct Says {
    /// The hand's bytes.
    pub challenge: [u8; 32],
    /// Signs them for taking over, as the page asks; otherwise just as they are.
    pub for_this: bool,
    pub origin: &'static str,
    pub rp: &'static str,
    pub flags: u8,
    pub counter: u32,
    pub kind: &'static str,
}

pub const RIGHT: Says = Says {
    challenge: CHALLENGE,
    for_this: true,
    origin: ORIGIN,
    rp: RP,
    flags: 0x05, // present and verified
    counter: 0,
    kind: "webauthn.get",
};

impl Phone {
    pub fn new(id: u8) -> Phone {
        Phone {
            key: SigningKey::random(&mut rand_core::OsRng),
            id: b64::from_buffer(&[id; 16]),
        }
    }

    pub fn entry(&self, counter: u32) -> Entry {
        let point = self.key.verifying_key().to_encoded_point(false);
        let cose = encode(&Cbor::Map(vec![
            (Cbor::Num(1.0), Cbor::Num(2.0)),
            (Cbor::Num(3.0), Cbor::Num(-7.0)),
            (Cbor::Num(-1.0), Cbor::Num(1.0)),
            (Cbor::Num(-2.0), Cbor::Bytes(point.x().unwrap().to_vec())),
            (Cbor::Num(-3.0), Cbor::Bytes(point.y().unwrap().to_vec())),
        ]));
        Entry {
            name: "Made-up phone".into(),
            id: self.id.clone(),
            public_key: cose.iter().map(|b| format!("{b:02x}")).collect(),
            counter,
        }
    }

    pub fn answer(&self, says: &Says) -> String {
        let client = format!(
            r#"{{"type":"{}","challenge":"{}","origin":"{}","crossOrigin":false}}"#,
            says.kind,
            b64::from_buffer(&if says.for_this {
                to_sign(&says.challenge)
            } else {
                says.challenge
            }),
            says.origin
        );
        let mut data = Sha256::digest(says.rp.as_bytes()).to_vec();
        data.push(says.flags);
        data.extend(says.counter.to_be_bytes());
        let mut signed = data.clone();
        signed.extend(Sha256::digest(client.as_bytes()));
        let signature: Signature = self.key.sign(&signed);
        serde_json::json!({"id": self.id, "rawId": self.id, "type": "public-key", "response": {
            "clientDataJSON": b64::from_buffer(client.as_bytes()),
            "authenticatorData": b64::from_buffer(&data),
            "signature": b64::from_buffer(signature.to_der().as_bytes()),
        }})
        .to_string()
    }
}
