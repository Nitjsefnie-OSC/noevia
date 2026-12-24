//! `NOEVIA_TRUSTED_PROXIES` at the front's door (sbstndalton/noevia#4561; the rules are in
//! `server_account::proxies`).
//!
//! The visitor's address is worked out once, before anything else reads the request, and
//! `X-Forwarded-For` is rewritten to that one address. Everything behind the door keeps its rule (with
//! `TRUST_PROXY`, the rightmost entry): sign-in, sessions, limits, the workspaces, webhooks and Node all
//! see the same address, and a route added later can't get it wrong.

use crate::App;
use axum::http::{HeaderMap, HeaderValue};
use server_account::proxies::TrustedProxies;
use std::net::IpAddr;

const FORWARDED: &str = "x-forwarded-for";

/// Does nothing while the setting is unset. A request without the header gets none: the Hermes Diary
/// bridge refuses whatever came through a proxy by the header being there, so that has to stay true.
pub(crate) fn settle(app: &App, peer: IpAddr, headers: &mut HeaderMap) {
    if let Some(proxies) = app.config.trusted_proxies.as_ref() {
        rewrite(proxies, peer, headers);
    }
}

fn rewrite(proxies: &TrustedProxies, peer: IpAddr, headers: &mut HeaderMap) {
    if !headers.contains_key(FORWARDED) {
        return;
    }
    let lines: Vec<&[u8]> = headers
        .get_all(FORWARDED)
        .iter()
        .map(HeaderValue::as_bytes)
        .collect();
    let visitor = proxies.visitor(peer, lines.into_iter()).to_string();
    // An address in text is always a valid value; if it weren't, no header is the safe answer.
    match HeaderValue::from_str(&visitor) {
        Ok(value) => {
            headers.insert(FORWARDED, value);
        }
        Err(_) => {
            headers.remove(FORWARDED);
        }
    }
}

/// The address a limit counts by: see `server_account::proxies::limit_address`.
pub(crate) fn limit_key(app: &App, peer: IpAddr, headers: &HeaderMap) -> String {
    let address = crate::legacy_proxy::client_address(app.config.trust_proxy, peer, headers);
    if app.config.trusted_proxies.is_some() {
        server_account::proxies::limit_address(&address)
    } else {
        address
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn after(peer: &str, lines: &[&str]) -> Vec<String> {
        let proxies = TrustedProxies::from_lookup(|k| match k {
            "TRUST_PROXY" => Some("true".into()),
            _ => Some("192.0.2.10,192.0.2.20".into()),
        })
        .unwrap()
        .unwrap();
        let mut headers = HeaderMap::new();
        for line in lines {
            headers.append(FORWARDED, HeaderValue::from_str(line).unwrap());
        }
        rewrite(&proxies, peer.parse().unwrap(), &mut headers);
        headers
            .get_all(FORWARDED)
            .iter()
            .map(|v| v.to_str().unwrap().to_owned())
            .collect()
    }

    #[test]
    fn exactly_one_address_is_left() {
        assert_eq!(
            after(
                "192.0.2.10",
                &["198.51.100.1", "203.0.113.7, 192.0.2.20"]
            ),
            ["203.0.113.7"]
        );
    }

    /// The Diary bridge refuses by the header being there: one that was sent stays, one that wasn't
    /// isn't made up.
    #[test]
    fn a_direct_caller_can_neither_choose_an_address_nor_lose_the_header() {
        assert_eq!(after("203.0.113.9", &["198.51.100.1"]), ["203.0.113.9"]);
        assert_eq!(after("203.0.113.9", &[""]), ["203.0.113.9"]);
        assert!(after("203.0.113.9", &[]).is_empty());
        assert!(after("192.0.2.10", &[]).is_empty());
    }
}
