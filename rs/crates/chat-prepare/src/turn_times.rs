//! #3867: the times a model turn carries: when the prompt was SENT (the client's clock), RECEIVED
//! (the server took the request) and PROCESSED (the model request was built), in the user's zone
//! with its UTC offset. The line goes in the per-turn block of the latest user message (never the
//! system prompt, so the prefix cache is unchanged); earlier turns carry a compact stamp that is the
//! same bytes on every replay.

use chrono::{FixedOffset, TimeZone};
use chrono_tz::Tz;

use crate::time::{zone, Zone};

/// A client clock further than this from the server's is ignored (5 minutes).
pub const MAX_SKEW_MS: i64 = 300_000;

/// What the server made of the client's send time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sent {
    Ok(i64),
    Missing,
    Skewed,
}

/// The client's send time (epoch ms) checked against the server's receive time: kept within
/// [`MAX_SKEW_MS`] either way, else ignored.
pub fn check_sent(client_ms: Option<i64>, received_ms: i64) -> Sent {
    match client_ms {
        None => Sent::Missing,
        Some(c) if c <= 0 || c.abs_diff(received_ms) > MAX_SKEW_MS.unsigned_abs() => Sent::Skewed,
        Some(c) => Sent::Ok(c),
    }
}

/// The zone and the name stated for it: an unknown zone is UTC.
fn resolve(name: &str) -> (Zone, String) {
    match zone(name) {
        Some(z) => (z, name.to_string()),
        None => (Zone::Named(Tz::UTC), "UTC".to_string()),
    }
}

fn render(ms: i64, z: Zone, pattern: &str) -> Option<String> {
    match z {
        Zone::Named(tz) => Some(tz.timestamp_millis_opt(ms).single()?.format(pattern).to_string()),
        Zone::Offset(min) => {
            let off = FixedOffset::east_opt(i32::try_from(min.checked_mul(60)?).ok()?)?;
            Some(off.timestamp_millis_opt(ms).single()?.format(pattern).to_string())
        }
    }
}

/// `2026-12-14 09:21:03 +10:00`, or `None` for an instant this port cannot state. An unknown zone
/// is stated in UTC.
pub fn fmt(ms: i64, zone: &str) -> Option<String> {
    render(ms, resolve(zone).0, "%Y-%m-%d %H:%M:%S %:z")
}

/// The per-turn time line.
pub fn line(sent: Sent, received_ms: i64, processing_ms: i64, zone: &str) -> Option<String> {
    let (z, name) = resolve(zone);
    let at = |ms: i64| render(ms, z, "%Y-%m-%d %H:%M:%S %:z");
    let offset = render(received_ms, z, "%:z")?;
    let sent = match sent {
        Sent::Ok(ms) => format!("sent {}", at(ms)?),
        Sent::Missing => "sent not stated (the client sent no time)".to_string(),
        Sent::Skewed => {
            "sent not stated (the client clock is more than 5 minutes off the server's)".to_string()
        }
    };
    Some(format!(
        "Turn times ({name}, UTC{offset}): {sent}; received {}; processing started {}.",
        at(received_ms)?,
        at(processing_ms)?
    ))
}

/// The compact stamp for a stored message: `[2026-12-14 09:21 +10:00]`, minute precision.
pub fn stamp(at_ms: i64, zone: &str) -> Option<String> {
    render(at_ms, resolve(zone).0, "[%Y-%m-%d %H:%M %:z]")
}

#[cfg(test)]
mod tests {
    use super::*;

    // 2026-12-14T09:21:03Z, a fixed clock.
    const RECEIVED: i64 = 1_797_240_063_000;

    #[test]
    fn sent_within_five_minutes_is_kept() {
        assert_eq!(check_sent(Some(RECEIVED - 1_200), RECEIVED), Sent::Ok(RECEIVED - 1_200));
        assert_eq!(check_sent(Some(RECEIVED - MAX_SKEW_MS), RECEIVED), Sent::Ok(RECEIVED - MAX_SKEW_MS));
    }

    #[test]
    fn sent_missing_or_skewed_is_ignored() {
        assert_eq!(check_sent(None, RECEIVED), Sent::Missing);
        assert_eq!(check_sent(Some(RECEIVED - MAX_SKEW_MS - 1), RECEIVED), Sent::Skewed);
        assert_eq!(check_sent(Some(RECEIVED + MAX_SKEW_MS + 1), RECEIVED), Sent::Skewed);
        assert_eq!(check_sent(Some(-5), RECEIVED), Sent::Skewed);
    }

    #[test]
    fn fmt_states_the_zone_offset_incl_dst() {
        assert_eq!(fmt(RECEIVED, "UTC").as_deref(), Some("2026-12-14 09:21:03 +00:00"));
        assert_eq!(fmt(RECEIVED, "Australia/Sydney").as_deref(), Some("2026-12-14 20:21:03 +11:00"));
        assert_eq!(fmt(RECEIVED, "America/New_York").as_deref(), Some("2026-12-14 04:21:03 -05:00"));
        // June in the northern zone: summer time.
        assert_eq!(fmt(1_781_000_000_000, "Europe/Berlin").as_deref(), Some("2026-06-09 12:13:20 +02:00"));
        assert_eq!(fmt(RECEIVED, "+05:30").as_deref(), Some("2026-12-14 14:51:03 +05:30"));
        // Unknown zone: UTC.
        assert_eq!(fmt(RECEIVED, "Not/AZone").as_deref(), Some("2026-12-14 09:21:03 +00:00"));
    }

    #[test]
    fn line_has_the_three_times_zone_and_offset() {
        let l = line(Sent::Ok(RECEIVED - 1_000), RECEIVED, RECEIVED + 2_000, "America/New_York").unwrap();
        assert_eq!(
            l,
            "Turn times (America/New_York, UTC-05:00): sent 2026-12-14 04:21:02 -05:00; received 2026-12-14 04:21:03 -05:00; processing started 2026-12-14 04:21:05 -05:00."
        );
    }

    #[test]
    fn line_says_so_when_the_client_time_is_missing_or_skewed() {
        let m = line(Sent::Missing, RECEIVED, RECEIVED, "UTC").unwrap();
        assert!(m.contains("sent not stated (the client sent no time)"), "{m}");
        let s = line(Sent::Skewed, RECEIVED, RECEIVED, "UTC").unwrap();
        assert!(s.contains("sent not stated (the client clock is more than 5 minutes off the server's)"), "{s}");
        assert!(s.contains("received 2026-12-14 09:21:03 +00:00"), "{s}");
    }

    #[test]
    fn unknown_zone_falls_back_to_utc() {
        let l = line(Sent::Missing, RECEIVED, RECEIVED, "Not/AZone").unwrap();
        assert!(l.starts_with("Turn times (UTC, UTC+00:00)"), "{l}");
    }

    #[test]
    fn stamp_is_compact_and_stable() {
        let a = stamp(RECEIVED, "Australia/Sydney").unwrap();
        assert_eq!(a, "[2026-12-14 20:21 +11:00]");
        assert_eq!(a, stamp(RECEIVED + 40_000, "Australia/Sydney").unwrap());
        assert_eq!(stamp(RECEIVED, "Not/AZone").unwrap(), "[2026-12-14 09:21 +00:00]");
    }
}
