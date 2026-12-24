//! Whose address a request carries, when the operator names the proxies in front
//! ([`SETTING`], sbstndalton/noevia#4561).
//!
//! Every proxy appends the address it was called from to `X-Forwarded-For`, so the list is read from
//! the right, starting at the connection itself: an address that is one of ours vouches for the entry
//! left of it, and the first one that is not ours is the visitor. What stands further left is what the
//! visitor sent, and is never looked at.
//!
//! Addresses, not a number of hops: with a number, somebody who reaches the inner proxy without the
//! outer one (from the home network, say) moves the count by one, and then an entry they wrote
//! themselves is taken for their address.

use std::net::{IpAddr, Ipv6Addr};

/// Comma separated addresses or narrow networks. Unset or empty: `TRUST_PROXY` alone decides, as before.
pub const SETTING: &str = "NOEVIA_TRUSTED_PROXIES";

/// The widest networks accepted. Everybody inside one can name any address as theirs.
const WIDEST_V4: u32 = 24;
const WIDEST_V6: u32 = 64;
const MOST_ENTRIES: usize = 16;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrustedProxies(Vec<Network>);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Network {
    V4 { start: u32, mask: u32 },
    V6 { start: u128, mask: u128 },
}

impl Network {
    fn holds(self, ip: IpAddr) -> bool {
        match (self, ip) {
            (Network::V4 { start, mask }, IpAddr::V4(ip)) => u32::from(ip) & mask == start,
            (Network::V6 { start, mask }, IpAddr::V6(ip)) => u128::from(ip) & mask == start,
            _ => false,
        }
    }

    fn parse(entry: &str) -> Result<Self, &'static str> {
        let (address, prefix) = match entry.split_once('/') {
            Some((address, prefix)) => (address, Some(prefix)),
            None => (entry, None),
        };
        let ip: IpAddr = address.parse().map_err(|_| "is not an IP address")?;
        let whole = if ip.is_ipv4() { 32 } else { 128 };
        let prefix = match prefix {
            None => whole,
            Some(p) if !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()) => p
                .parse::<u32>()
                .ok()
                .filter(|p| *p <= whole)
                .ok_or("has a network size that does not exist")?,
            Some(_) => return Err("has a network size that is not a number"),
        };
        if ip.is_unspecified() || ip.is_multicast() {
            return Err("is not the address of a proxy");
        }
        match ip {
            IpAddr::V4(ip) => {
                if prefix < WIDEST_V4 {
                    return Err("is a network wider than /24");
                }
                let (start, mask) = (u32::from(ip), u32::MAX << (32 - prefix));
                if start & !mask != 0 {
                    return Err("is not the first address of its network");
                }
                Ok(Network::V4 { start, mask })
            }
            IpAddr::V6(ip) => {
                if ip.to_ipv4_mapped().is_some() {
                    return Err("is an IPv4 address in IPv6 form: write it as IPv4");
                }
                if prefix < WIDEST_V6 {
                    return Err("is a network wider than /64");
                }
                let (start, mask) = (u128::from(ip), u128::MAX << (128 - prefix));
                if start & !mask != 0 {
                    return Err("is not the first address of its network");
                }
                Ok(Network::V6 { start, mask })
            }
        }
    }
}

impl TrustedProxies {
    /// `Ok(None)`: not set. An error names the entry by its place, never by its text.
    pub fn from_lookup(get: impl Fn(&str) -> Option<String>) -> Result<Option<Self>, String> {
        let Some(text) = get(SETTING).filter(|v| !v.is_empty()) else {
            return Ok(None);
        };
        if get("TRUST_PROXY").as_deref() != Some("true") {
            return Err(format!("{SETTING} needs TRUST_PROXY=true"));
        }
        let entries: Vec<&str> = text.split(',').map(str::trim).collect();
        if entries.len() > MOST_ENTRIES {
            return Err(format!("{SETTING}: more than {MOST_ENTRIES} entries"));
        }
        let networks = entries
            .iter()
            .enumerate()
            .map(|(i, entry)| {
                Network::parse(entry).map_err(|why| format!("{SETTING}: entry {} {why}", i + 1))
            })
            .collect::<Result<_, _>>()?;
        Ok(Some(TrustedProxies(networks)))
    }

    fn ours(&self, ip: IpAddr) -> bool {
        self.0.iter().any(|n| n.holds(ip))
    }

    /// The visitor's address. `peer` is the connection's other end, `forwarded` the values of the
    /// request's `X-Forwarded-For` lines in their order.
    ///
    /// An entry that is no address ends the walk at the proxy that vouched for it, as does a list with
    /// nothing but proxies: the limits are then shared, never chosen by the visitor.
    pub fn visitor<'a>(
        &self,
        peer: IpAddr,
        forwarded: impl DoubleEndedIterator<Item = &'a [u8]>,
    ) -> IpAddr {
        let mut known = peer.to_canonical();
        let entries = forwarded
            .rev()
            .flat_map(|line| line.rsplit(|b| *b == b','))
            .map(<[u8]>::trim_ascii)
            .filter(|entry| !entry.is_empty());
        for entry in entries {
            if !self.ours(known) {
                break;
            }
            let next = std::str::from_utf8(entry)
                .ok()
                .and_then(|s| s.parse::<IpAddr>().ok());
            match next {
                Some(ip) => known = ip.to_canonical(),
                None => break,
            }
        }
        known
    }
}

/// What a per-address limit counts by. One household or rented server has a whole IPv6 /64, 2^64
/// addresses to try passwords from, so those count as one. Anything else counts as itself.
pub fn limit_address(address: &str) -> String {
    match address.parse::<IpAddr>().map(|ip| ip.to_canonical()) {
        Ok(IpAddr::V6(ip)) => {
            let network = Ipv6Addr::from(u128::from(ip) & (u128::MAX << 64));
            format!("{network}/64")
        }
        Ok(IpAddr::V4(ip)) => ip.to_string(),
        Err(_) => address.to_owned(),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    const TLS: &str = "192.0.2.10";
    const TUNNEL: &str = "192.0.2.20";
    const VISITOR: &str = "203.0.113.7";

    fn read(value: &str) -> Result<Option<TrustedProxies>, String> {
        TrustedProxies::from_lookup(|k| match k {
            SETTING => Some(value.to_owned()),
            "TRUST_PROXY" => Some("true".into()),
            _ => None,
        })
    }

    fn visitor(setting: &str, peer: &str, lines: &[&str]) -> String {
        read(setting)
            .unwrap()
            .unwrap()
            .visitor(peer.parse().unwrap(), lines.iter().map(|l| l.as_bytes()))
            .to_string()
    }

    #[test]
    fn one_proxy() {
        assert_eq!(visitor(TLS, TLS, &[VISITOR]), VISITOR);
        for sent in ["198.51.100.1", "198.51.100.1, 198.51.100.2", "junk", TLS, ""] {
            let line = format!("{sent}, {VISITOR}");
            assert_eq!(visitor(TLS, TLS, &[&line]), VISITOR, "{sent}");
            // The proxy may also add a line of its own instead of extending the visitor's.
            assert_eq!(visitor(TLS, TLS, &[sent, VISITOR]), VISITOR, "{sent}");
        }
    }

    #[test]
    fn two_proxies() {
        let both = format!("{TLS},{TUNNEL}");
        let line = format!("{VISITOR}, {TUNNEL}");
        assert_eq!(visitor(&both, TLS, &[&line]), VISITOR);
        for sent in ["198.51.100.1", "198.51.100.1, 198.51.100.2", "junk", TUNNEL, TLS] {
            let line = format!("{sent}, {VISITOR}, {TUNNEL}");
            assert_eq!(visitor(&both, TLS, &[&line]), VISITOR, "{sent}");
            assert_eq!(
                visitor(&both, TLS, &[sent, VISITOR, TUNNEL]),
                VISITOR,
                "{sent}"
            );
        }
        // The outer one not named: its address, as today, never the visitor's own words.
        assert_eq!(visitor(TLS, TLS, &[&line]), TUNNEL);
    }

    /// Past the tunnel, straight to the TLS proxy: a count of two hops would take the entry they wrote.
    #[test]
    fn a_way_around_the_outer_proxy_gives_no_choice_of_address() {
        let both = format!("{TLS},{TUNNEL}");
        let line = format!("198.51.100.1, {VISITOR}");
        assert_eq!(visitor(&both, TLS, &[&line]), VISITOR);
    }

    #[test]
    fn a_direct_connection_is_its_own_address_whatever_it_sends() {
        for lines in [
            &[][..],
            &["198.51.100.1"],
            &["198.51.100.1, 192.0.2.10"],
            &["192.0.2.10"],
        ] {
            assert_eq!(visitor(TLS, VISITOR, lines), VISITOR, "{lines:?}");
        }
    }

    #[test]
    fn a_broken_or_missing_list_stops_at_the_proxy() {
        assert_eq!(visitor(TLS, TLS, &[]), TLS);
        assert_eq!(visitor(TLS, TLS, &["", " , ,"]), TLS);
        for broken in [
            "unknown",
            "203.0.113.7:4711",
            "[2001:db8::7]",
            "2001:db8::7%eth0",
            "203.0.113.007",
            "203.0.113",
        ] {
            let line = format!("198.51.100.1, {broken}");
            assert_eq!(visitor(TLS, TLS, &[&line]), TLS, "{broken}");
        }
        let trusted = read(TLS).unwrap().unwrap();
        let bytes: [&[u8]; 1] = [b"198.51.100.1, \xff\xfe"];
        assert_eq!(
            trusted.visitor(TLS.parse().unwrap(), bytes.into_iter()),
            TLS.parse::<IpAddr>().unwrap()
        );
        // Only proxies: the outermost of them.
        let both = format!("{TLS},{TUNNEL}");
        assert_eq!(visitor(&both, TLS, &[TUNNEL]), TUNNEL);
    }

    #[test]
    fn a_very_long_list_changes_nothing() {
        let line = format!("{}{VISITOR}", "198.51.100.1, ".repeat(50_000));
        assert_eq!(visitor(TLS, TLS, &[&line]), VISITOR);
        let line = format!("{}, {VISITOR}", "9".repeat(500_000));
        assert_eq!(visitor(TLS, TLS, &[&line]), VISITOR);
    }

    #[test]
    fn ipv6_and_networks() {
        let set = "2001:db8:a::/64, 192.0.2.0/24";
        assert_eq!(
            visitor(set, "2001:db8:a::5", &["2001:DB8:0:0::7, 192.0.2.99"]),
            "2001:db8::7"
        );
        assert_eq!(visitor(set, "2001:db8:b::5", &[VISITOR]), "2001:db8:b::5");
        // A listener for both families reports IPv4 in IPv6 form.
        assert_eq!(visitor(TLS, "::ffff:192.0.2.10", &[VISITOR]), VISITOR);
        assert_eq!(visitor(TLS, TLS, &["::ffff:203.0.113.7"]), VISITOR);
    }

    #[test]
    fn a_wrong_setting_is_refused_by_place_not_by_text() {
        assert_eq!(read("").unwrap(), None);
        for bad in [
            " ",
            ",",
            "192.0.2.10,",
            "192.0.2.10,,192.0.2.20",
            "192.0.2.10 192.0.2.20",
            "proxy.example",
            "2",
            "true",
            "*",
            "192.0.2.10:443",
            "192.0.2.10/",
            "192.0.2.10/33",
            "192.0.2.10/+32",
            "192.0.2.10/24",
            "192.0.0.0/16",
            "0.0.0.0/0",
            "0.0.0.0",
            "::/0",
            "::",
            "2001:db8::/48",
            "2001:db8::1/64",
            "::ffff:192.0.2.10",
        ] {
            let why = read(bad).unwrap_err();
            assert!(why.starts_with("NOEVIA_TRUSTED_PROXIES: entry "), "{why}");
            assert!(!why.contains("192.0.2"), "{why}");
        }
        assert!(read("192.0.2.10,nope").unwrap_err().contains("entry 2 "));
        assert!(read(&vec!["192.0.2.10"; 17].join(",")).is_err());
        for trust in [None, Some("false"), Some("1")] {
            let why = TrustedProxies::from_lookup(|k| match k {
                SETTING => Some(TLS.into()),
                _ => trust.map(str::to_owned),
            });
            assert_eq!(
                why.unwrap_err(),
                "NOEVIA_TRUSTED_PROXIES needs TRUST_PROXY=true"
            );
        }
        assert_eq!(TrustedProxies::from_lookup(|_| None).unwrap(), None);
    }

    #[test]
    fn limits_count_an_ipv6_network_once() {
        assert_eq!(limit_address("2001:db8:1:2:aaaa::1"), "2001:db8:1:2::/64");
        assert_eq!(limit_address("2001:db8:1:2:bbbb::9"), "2001:db8:1:2::/64");
        assert_eq!(limit_address("2001:db8:1:3::1"), "2001:db8:1:3::/64");
        assert_eq!(limit_address("::ffff:203.0.113.7"), VISITOR);
        assert_eq!(limit_address(VISITOR), VISITOR);
        assert_eq!(limit_address("unknown"), "unknown");
    }
}
