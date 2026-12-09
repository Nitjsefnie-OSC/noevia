//! The phone-app listener's rules: where it may listen, who may connect to it, and the switch.
//!
//! The listener serves Hermes's unprefixed paths to apps that hold an `nvh_` key
//! ([`crate::api_keys`]). It is off unless [`SWITCH_ENV`] is exactly `1`, and it listens only on
//! loopback (behind `tailscale serve`) or on the one Tailscale address the operator names.
//!
//! The address check is a statement by the operator plus a range check: it cannot prove which
//! interface carries the address. The tailnet ACL and the host firewall are still needed.

use std::collections::BTreeSet;
use std::net::{IpAddr, Ipv4Addr, SocketAddrV4};

/// Exactly `1` turns the phone listener on (the gateway switch must be on too).
pub const SWITCH_ENV: &str = "NOEVIA_HERMES_APP_LISTENER";

/// Tailscale's IPv4 range, `100.64.0.0/10`. `100.100.100.100` is Tailscale's own resolver.
pub fn tailnet(ip: Ipv4Addr) -> bool {
    let [a, b, ..] = ip.octets();
    a == 100 && (64..=127).contains(&b) && ip != Ipv4Addr::new(100, 100, 100, 100)
}

/// Whether the phone listener may bind here. `tailscale` is the configured Tailscale address.
pub fn check_bind(bind: SocketAddrV4, tailscale: Option<Ipv4Addr>) -> Result<(), &'static str> {
    if tailscale.is_some_and(|ip| !tailnet(ip)) {
        return Err("NOEVIA_HERMES_TAILSCALE_ADDR is not a Tailscale address (100.64.0.0/10)");
    }
    if bind.port() == 0 {
        return Err("NOEVIA_HERMES_APP_BIND needs a port");
    }
    if bind.ip().is_loopback() || tailscale == Some(*bind.ip()) {
        Ok(())
    } else {
        Err("NOEVIA_HERMES_APP_BIND must be loopback or the configured Tailscale address")
    }
}

/// Addresses the Hermes host appears as. Requests from them are refused on both listeners, so
/// nothing running beside the agent can answer for the user. `127.0.0.1` cannot be listed: every
/// local client comes from it.
pub fn parse_agent_addrs(list: &str) -> Option<BTreeSet<Ipv4Addr>> {
    list.split(',')
        .map(|item| {
            item.trim()
                .parse::<Ipv4Addr>()
                .ok()
                .filter(|ip| *ip != Ipv4Addr::LOCALHOST && !ip.is_unspecified())
        })
        .collect()
}

/// Who may connect to the phone listener at all: loopback or a tailnet peer.
pub fn peer_on_tailnet(peer: IpAddr) -> bool {
    match peer {
        IpAddr::V4(ip) => ip.is_loopback() || tailnet(ip),
        IpAddr::V6(_) => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(s: &str) -> SocketAddrV4 {
        s.parse()
            .unwrap_or_else(|_| SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, 0))
    }

    #[test]
    fn only_loopback_or_the_configured_tailscale_address_may_be_bound() {
        let ts = Some(Ipv4Addr::new(100, 101, 102, 103));
        assert!(check_bind(at("127.0.0.1:8643"), None).is_ok());
        assert!(check_bind(at("127.0.0.1:8643"), ts).is_ok());
        assert!(check_bind(at("100.101.102.103:8643"), ts).is_ok());
        for (bind, configured) in [
            ("0.0.0.0:8643", ts),
            ("192.168.1.10:8643", ts),
            ("10.70.0.1:8643", ts),
            ("8.8.8.8:8643", ts),
            ("100.101.102.103:8643", None),
            ("100.101.102.104:8643", ts),
            ("127.0.0.1:0", None),
        ] {
            assert!(check_bind(at(bind), configured).is_err(), "{bind}");
        }
        // A "Tailscale address" outside Tailscale's range is refused even when it matches.
        for ip in [
            "192.168.1.10",
            "100.63.0.1",
            "100.128.0.1",
            "100.100.100.100",
        ] {
            let configured = ip.parse().ok();
            assert!(
                check_bind(at(&format!("{ip}:8643")), configured).is_err(),
                "{ip}"
            );
        }
    }

    #[test]
    fn peers_and_agent_addresses() {
        for ok in ["127.0.0.1", "100.64.0.1", "100.127.255.254"] {
            assert!(ok.parse().is_ok_and(peer_on_tailnet), "{ok}");
        }
        for bad in ["192.168.1.5", "10.0.0.1", "8.8.8.8", "::1"] {
            assert!(bad.parse().is_ok_and(|ip| !peer_on_tailnet(ip)), "{bad}");
        }
        assert_eq!(
            parse_agent_addrs("100.64.0.9, 10.70.0.2").map(|s| s.len()),
            Some(2)
        );
        for bad in ["", "127.0.0.1", "0.0.0.0", "modelhost", "100.64.0.9,"] {
            assert!(parse_agent_addrs(bad).is_none(), "{bad:?}");
        }
    }
}
