//! Where each account's Hermes instance listens. The only targets the gateway ever dials are the
//! ones listed here by the operator; nothing in a client request selects or changes one.
//!
//! * `allowed` is the explicit list of IPv4 addresses (the Hermes host's end of the point-to-point
//!   link). Loopback or RFC 1918 private only: never public, unspecified, link-local or multicast.
//! * the table is `upstreams.tsv` as `provision.sh` writes it: `<profile> <ipv4>:<port>` per line.
//!
//! One instance per account, so a profile or a target listed twice is an error. Any bad line refuses
//! the whole file. Names are never resolved: only IPv4 literals.

use std::collections::{BTreeMap, BTreeSet};
use std::net::{Ipv4Addr, SocketAddrV4};

/// More than `provision.sh` can create.
pub const MAX_TABLE_BYTES: u64 = 64 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpstreamError {
    /// No allowed address, or one that is not loopback or private.
    BadAddress,
    /// A line that is not `<profile> <ipv4>:<port>` (1-based line number).
    BadLine(usize),
    /// An address that is not on the allowed list (line number).
    NotAllowed(usize),
    /// A profile or a target listed twice (line number).
    Duplicate(usize),
    /// Nothing listed.
    Empty,
}

/// The operator-configured targets, by Hermes profile name.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Upstreams {
    by_profile: BTreeMap<String, SocketAddrV4>,
}

/// An address the gateway may be pointed at or bound to.
pub fn local_only(ip: Ipv4Addr) -> bool {
    ip.is_loopback() || ip.is_private()
}

/// A comma-separated list of IPv4 literals, each loopback or private.
pub fn parse_allowed(list: &str) -> Result<BTreeSet<Ipv4Addr>, UpstreamError> {
    let mut out = BTreeSet::new();
    for item in list.split(',') {
        let ip: Ipv4Addr = item.trim().parse().map_err(|_| UpstreamError::BadAddress)?;
        if !local_only(ip) {
            return Err(UpstreamError::BadAddress);
        }
        out.insert(ip);
    }
    Ok(out)
}

fn is_profile(name: &str) -> bool {
    name.strip_prefix("nv-").is_some_and(|hex| {
        hex.len() == 24
            && hex
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    })
}

impl Upstreams {
    pub fn parse(table: &str, allowed: &BTreeSet<Ipv4Addr>) -> Result<Upstreams, UpstreamError> {
        let mut by_profile = BTreeMap::new();
        let mut targets = BTreeSet::new();
        for (index, line) in table.lines().enumerate() {
            let n = index + 1;
            if line.is_empty() {
                continue;
            }
            let mut parts = line.split(' ');
            let (Some(profile), Some(target), None) = (parts.next(), parts.next(), parts.next())
            else {
                return Err(UpstreamError::BadLine(n));
            };
            let target: SocketAddrV4 = target.parse().map_err(|_| UpstreamError::BadLine(n))?;
            if !is_profile(profile) || target.port() == 0 {
                return Err(UpstreamError::BadLine(n));
            }
            if !allowed.contains(target.ip()) {
                return Err(UpstreamError::NotAllowed(n));
            }
            if !targets.insert(target) || by_profile.insert(profile.to_string(), target).is_some() {
                return Err(UpstreamError::Duplicate(n));
            }
        }
        if by_profile.is_empty() {
            return Err(UpstreamError::Empty);
        }
        Ok(Upstreams { by_profile })
    }

    pub fn target(&self, profile: &str) -> Option<SocketAddrV4> {
        self.by_profile.get(profile).copied()
    }

    pub fn target_addresses(&self) -> impl Iterator<Item = SocketAddrV4> + '_ {
        self.by_profile.values().copied()
    }

    pub fn len(&self) -> usize {
        self.by_profile.len()
    }

    pub fn is_empty(&self) -> bool {
        self.by_profile.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: &str = "nv-aaaaaaaaaaaaaaaaaaaaaaaa";
    const B: &str = "nv-bbbbbbbbbbbbbbbbbbbbbbbb";

    fn allowed() -> BTreeSet<Ipv4Addr> {
        BTreeSet::from([Ipv4Addr::new(10, 70, 0, 2)])
    }

    #[test]
    fn only_listed_profiles_on_allowed_addresses() {
        let table = format!("{A} 10.70.0.2:18800\n{B} 10.70.0.2:18801\n");
        let u = Upstreams::parse(&table, &allowed());
        let u = u.unwrap_or_default();
        assert_eq!(u.len(), 2);
        assert_eq!(
            u.target(A),
            Some(SocketAddrV4::new(Ipv4Addr::new(10, 70, 0, 2), 18800))
        );
        assert_eq!(u.target("nv-cccccccccccccccccccccccc"), None);
        assert_eq!(u.target("default"), None);
    }

    #[test]
    fn allowed_addresses_are_local_literals_only() {
        assert!(parse_allowed("10.70.0.2").is_ok());
        assert!(parse_allowed("127.0.0.1, 192.168.1.2,172.16.0.9").is_ok());
        for bad in [
            "",
            "0.0.0.0",
            "8.8.8.8",
            "255.255.255.255",
            "224.0.0.1",
            "169.254.1.1",
            "100.64.0.1",
            "hermes.local",
            "::1",
            "10.70.0.2,",
            "10.70.0.2:80",
        ] {
            assert_eq!(parse_allowed(bad), Err(UpstreamError::BadAddress), "{bad}");
        }
    }

    #[test]
    fn any_bad_line_refuses_the_whole_table() {
        let ok = format!("{A} 10.70.0.2:18800\n");
        for (bad, why) in [
            (
                format!("{B} 10.250.0.133:18801"),
                UpstreamError::NotAllowed(2),
            ),
            (format!("{B} 8.8.8.8:80"), UpstreamError::NotAllowed(2)),
            (format!("{B} hermes:18801"), UpstreamError::BadLine(2)),
            (format!("{B} 10.70.0.2:0"), UpstreamError::BadLine(2)),
            (format!("{B}  10.70.0.2:18801"), UpstreamError::BadLine(2)),
            (format!("{B} 10.70.0.2:18801 x"), UpstreamError::BadLine(2)),
            (
                "default 10.70.0.2:18801".to_string(),
                UpstreamError::BadLine(2),
            ),
            (format!("{B} 10.70.0.2:18800"), UpstreamError::Duplicate(2)),
            (format!("{A} 10.70.0.2:18801"), UpstreamError::Duplicate(2)),
        ] {
            assert_eq!(
                Upstreams::parse(&format!("{ok}{bad}\n"), &allowed()),
                Err(why),
                "{bad}"
            );
        }
        assert_eq!(
            Upstreams::parse("\n", &allowed()),
            Err(UpstreamError::Empty)
        );
    }
}
