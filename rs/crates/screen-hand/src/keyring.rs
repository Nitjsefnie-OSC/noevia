//! Whose passkey opens the hand. The list, the app's address and the rpId come from the hand's own settings file,
//! put there by a person; the web server can neither read nor change them.

use crate::wire::to_sign;
use passkey::{b64, Expected, Stored};
use serde::Deserialize;
use std::sync::{Mutex, PoisonError};

/// One passkey, as it stands in the settings file.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Entry {
    /// For people reading the file: which device this is.
    pub name: String,
    /// Credential id, base64url.
    pub id: String,
    /// The public key as the app stores it (COSE), in hex.
    pub public_key: String,
    /// The signature counter as the app last saw it.
    #[serde(default)]
    pub counter: u32,
}

struct Key {
    id: String,
    public_key: Vec<u8>,
    counter: u32,
}

/// The passkeys that count, and where they must have been used.
pub struct Keyring {
    rp_id: String,
    origins: Vec<String>,
    keys: Mutex<Vec<Key>>,
}

/// Not good enough. Why is nobody's business but a debugger's.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct No;

fn hex(text: &str) -> Option<Vec<u8>> {
    let digits: Vec<u8> = text
        .chars()
        .map(|c| c.to_digit(16).and_then(|d| u8::try_from(d).ok()))
        .collect::<Option<_>>()?;
    let (pairs, rest) = digits.as_chunks::<2>();
    rest.is_empty()
        .then(|| pairs.iter().map(|[hi, lo]| hi << 4 | lo).collect())
}

/// An address passkeys work on: https, or this very machine for tests. No path, no port games beyond `:digits`.
fn host_of(origin: &str) -> Option<&str> {
    let rest = match origin.strip_prefix("https://") {
        Some(rest) => rest,
        None => origin
            .strip_prefix("http://")
            .filter(|r| r.split(':').next() == Some("localhost"))?,
    };
    let (host, port) = rest.split_once(':').unwrap_or((rest, "443"));
    let plain = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '.' || c == '-';
    (!host.is_empty() && host.chars().all(plain) && port.parse::<u16>().is_ok()).then_some(host)
}

impl Keyring {
    /// Refuses a list that could not work, or would let in more than meant.
    pub fn new(rp_id: &str, origins: &[String], entries: &[Entry]) -> Result<Keyring, String> {
        if rp_id.is_empty() || origins.is_empty() {
            return Err("origins and rpId: both are needed".into());
        }
        for origin in origins {
            let host = host_of(origin).ok_or("origins: want https://<name>, nothing behind it")?;
            if host != rp_id && !host.ends_with(&format!(".{rp_id}")) {
                return Err("origins: an address that doesn't belong to the rpId".into());
            }
        }
        if entries.is_empty() || entries.len() > 20 {
            return Err("passkeys: want 1 to 20".into());
        }
        let mut keys: Vec<Key> = Vec::new();
        for e in entries {
            let wrong = |what: &str| format!("passkeys: {:?}: {what}", e.name);
            if e.id.is_empty() || e.id.len() > 1400 || !b64::is_base64url(&e.id) {
                return Err(wrong("id: want base64url"));
            }
            if keys.iter().any(|k| k.id == e.id) {
                return Err(wrong("the same id twice"));
            }
            let public_key = hex(&e.public_key).filter(|k| !k.is_empty());
            let public_key = public_key.ok_or_else(|| wrong("publicKey: want hex"))?;
            if !matches!(
                passkey::cbor::decode_first(&public_key),
                Ok((passkey::cbor::Cbor::Map(_), _))
            ) {
                return Err(wrong("publicKey: this is no passkey's public key"));
            }
            keys.push(Key {
                id: e.id.clone(),
                public_key,
                counter: e.counter,
            });
        }
        Ok(Keyring {
            rp_id: rp_id.to_owned(),
            origins: origins.to_vec(),
            keys: Mutex::new(keys),
        })
    }

    pub fn rp_id(&self) -> &str {
        &self.rp_id
    }

    /// The ids of the passkeys, for the browser to pick from.
    pub fn ids(&self) -> Vec<String> {
        let keys = self.keys.lock().unwrap_or_else(PoisonError::into_inner);
        keys.iter().map(|k| k.id.clone()).collect()
    }

    /// Whether `answer` (the browser's JSON) is one of these passkeys, used by a verified person on the app's own
    /// address, for taking over ([`to_sign`]) with exactly this challenge.
    pub fn check(&self, challenge: &[u8; 32], answer: &str) -> Result<(), No> {
        let answer = js_json::parse(answer).map_err(|_| No)?;
        let id = answer.get("id").as_str().ok_or(No)?;
        let mut keys = self.keys.lock().unwrap_or_else(PoisonError::into_inner);
        let key = keys.iter_mut().find(|k| k.id == id).ok_or(No)?;
        let counter = passkey::verify_authentication(
            &answer,
            Expected {
                challenge: &b64::from_buffer(&to_sign(challenge)),
                origins: &self.origins,
                rp_id: &self.rp_id,
            },
            Stored {
                public_key: &key.public_key,
                counter: f64::from(key.counter),
            },
        )
        .map_err(|_| No)?;
        key.counter = counter;
        Ok(())
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn entry(id: &str, key: &str) -> Entry {
        Entry {
            name: "Phone".into(),
            id: id.into(),
            public_key: key.into(),
            counter: 0,
        }
    }

    #[test]
    fn a_list_that_would_let_in_too_much_or_nobody_is_refused() {
        let ok = [entry("AAAA", "a10102")];
        let new = |rp: &str, origins: &[&str], entries: &[Entry]| {
            let origins: Vec<String> = origins.iter().map(|o| (*o).to_owned()).collect();
            Keyring::new(rp, &origins, entries).map(|_| ())
        };
        let app = "https://app.example.test";
        assert_eq!(new("app.example.test", &[app], &ok), Ok(()));
        assert_eq!(new("example.test", &[app], &ok), Ok(()));
        assert_eq!(new("localhost", &["http://localhost:18021"], &ok), Ok(()));
        for (rp, origin) in [
            ("", app),
            ("other.test", app),
            ("ample.test", app), // the end of the name, but not a parent of it
            ("app.example.test", "http://app.example.test"),
            ("app.example.test", "https://app.example.test/"),
            ("app.example.test", "https://app.example.test@evil.test"),
            ("app.example.test", "https://*.example.test"),
            ("localhost", "http://localhost.evil.test"),
        ] {
            assert!(new(rp, &[origin], &ok).is_err(), "{rp} {origin}");
        }
        assert!(new("app.example.test", &[], &ok).is_err());
        for entries in [
            vec![],
            vec![entry("", "a10102")],
            vec![entry("not base64", "a10102")],
            vec![entry("AAAA", "")],
            vec![entry("AAAA", "a1010")],
            vec![entry("AAAA", "zz")],
            vec![entry("AAAA", "01")],
            vec![entry("AAAA", "a10102"), entry("AAAA", "a10102")],
        ] {
            assert!(new("app.example.test", &[app], &entries).is_err());
        }
    }
}
