//! The `Authorization` value of an outgoing request that carries a key (sbstndalton/noevia-rs#843
//! R-c): the text `Bearer <key>` is built in one exact-size allocation held in [`Zeroizing`], so it is
//! wiped as soon as the header value is made, and the value is marked sensitive (reqwest and hyper
//! leave it out of `Debug` output and HTTP/2 header compression tables).
//!
//! The header value's own bytes (a `bytes::Bytes` inside reqwest's `HeaderValue`) belong to reqwest
//! until the request is sent and dropped; no public API lets this code wipe them, so the key's
//! lifetime in memory ends with the request, not with this call.

use crate::egress::RequestBuilder;
use reqwest::header::{HeaderValue, AUTHORIZATION};
use zeroize::Zeroizing;

const BEARER: &str = "Bearer ";

/// `Bearer <key>`, wiped on drop; one allocation of exactly its length.
pub fn bearer_text(key: &str) -> Zeroizing<String> {
    let mut text = Zeroizing::new(String::with_capacity(BEARER.len() + key.len()));
    text.push_str(BEARER);
    text.push_str(key);
    text
}

/// `value` as a sensitive header value; `None` when it is not a valid header value.
pub fn sensitive(value: &str) -> Option<HeaderValue> {
    let mut v = HeaderValue::from_str(value).ok()?;
    v.set_sensitive(true);
    Some(v)
}

/// `Bearer <key>` as a sensitive header value; `None` when it is not a valid header value.
pub fn bearer(key: &str) -> Option<HeaderValue> {
    sensitive(&bearer_text(key))
}

/// `rb` with `Authorization: <value>` (a whole value, such as `Bearer <key>`) marked sensitive. A value
/// that is not a valid header value is handed to reqwest as text, so the request fails at send exactly
/// as it did before (reqwest records the error, not the value).
pub fn with_authorization(rb: RequestBuilder, value: &str) -> RequestBuilder {
    match sensitive(value) {
        Some(v) => rb.header(AUTHORIZATION, v),
        None => rb.header(AUTHORIZATION, value),
    }
}

/// `rb` with `Authorization: Bearer <key>`, as [`with_authorization`].
pub fn with_bearer(rb: RequestBuilder, key: &str) -> RequestBuilder {
    with_authorization(rb, &bearer_text(key))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn the_bearer_text_is_one_exact_allocation() {
        let t = bearer_text("sk-qa-843");
        assert_eq!(t.as_str(), "Bearer sk-qa-843");
        assert_eq!(t.capacity(), t.len());
    }

    /// A request or header value built in `src` takes its bearer from this module: no other file makes
    /// one from a plain string. (Header lists passed on as text pairs are not looked at.)
    #[test]
    fn no_other_file_builds_a_bearer_header_value() {
        fn walk(dir: &std::path::Path, found: &mut Vec<String>) -> usize {
            let mut files = 0;
            for entry in std::fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                let name = path.to_string_lossy().into_owned();
                if path.is_dir() {
                    files += walk(&path, found);
                } else if name.ends_with(".rs") && !name.ends_with("tests.rs") {
                    files += 1;
                    let text = std::fs::read_to_string(&path).unwrap();
                    let code = text.split("#[cfg(test)]\nmod ").next().unwrap();
                    let code: String = code.split_whitespace().collect::<String>().to_lowercase();
                    for made in [
                        "headervalue::from_str(&format!(\"bearer",
                        "authorization,format!(\"bearer",
                        "\"authorization\",format!(\"bearer",
                    ] {
                        if code.contains(made) {
                            found.push(format!("{name}: {made}"));
                        }
                    }
                }
            }
            files
        }
        let mut found = Vec::new();
        let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        assert!(walk(&src, &mut found) > 100, "the source was read");
        assert!(found.is_empty(), "{found:#?}");
    }

    #[test]
    fn the_header_value_is_sensitive_and_redacted_from_debug() {
        let v = bearer("sk-qa-843").unwrap();
        assert!(v.is_sensitive());
        assert_eq!(v.to_str().unwrap(), "Bearer sk-qa-843");
        assert!(!format!("{v:?}").contains("sk-qa-843"));
        assert!(bearer("bad\nkey").is_none());
    }

    #[test]
    fn the_built_request_carries_it_sensitive_and_once() {
        let c = crate::egress::Client::new();
        let req = with_bearer(c.post("http://127.0.0.1:9/x"), "sk-qa-843")
            .build()
            .unwrap();
        let all: Vec<_> = req.headers().get_all(AUTHORIZATION).iter().collect();
        assert_eq!(all.len(), 1);
        let a = all.first().unwrap();
        assert!(a.is_sensitive());
        assert_eq!(a.to_str().unwrap(), "Bearer sk-qa-843");
        // An invalid value still fails the request, as a plain `.header(...)` did.
        assert!(with_bearer(c.post("http://127.0.0.1:9/x"), "bad\nkey")
            .build()
            .is_err());
    }
}
