//! Owner-account loop, slice 3a: when a run may start and how often. Pure: no I/O and no clock, time is
//! always a parameter (Unix milliseconds, UTC), so tests step the clock. Default-off: nothing calls this
//! until slice 3d's runner path; today only the enable action asks it whether the backup zone is valid.
//!
//! Spec: owner-account loop v2.1 section 6.1 (limits), 6.3 (quiet windows), v2.3 addendum sections 4 and 5
//! (the ledger, the zone key), v2.6 (a line up to 60 s ahead is a start now).
//!
//! * [`may_start`] / [`in_window`]: the quiet windows, both inclusive at both ends: `07:20:00-09:30:00Z`
//!   and the Appdata backup window `04:05:00-04:35:00` in the zone of `NOEVIA_BACKUP_WINDOW_TZ` (no default).
//!   A run may start only if `start + run_s` does not touch a window; a fresh start passes
//!   [`START_MARGIN_S`], a retry after a yield the remaining working budget.
//! * [`count_ok`] / [`prune`] / [`parse_ledger`]: at most 4 starts in any rolling 24 h, at least 60 min
//!   apart, from the ledger's lines (one start per line).

use std::str::FromStr;

use chrono::{DateTime, LocalResult, NaiveDate, NaiveTime, Offset, TimeZone};
use chrono_tz::Tz;

/// The only config key for the backup window's zone: the host zone of the daily 04:10 backup (an IANA name).
pub const BACKUP_ZONE_ENV: &str = "NOEVIA_BACKUP_WINDOW_TZ";

/// A fresh start must clear every window for this long (10 minutes).
pub const START_MARGIN_S: i64 = 600;
/// At most this many starts in any rolling 24 hours.
pub const MAX_STARTS_IN_24H: usize = 4;
/// The rolling window of the count.
pub const ROLLING_WINDOW_MS: i64 = 86_400_000;
/// At least this long between two starts (60 minutes; exactly 60 minutes is allowed).
pub const MIN_SPACING_MS: i64 = 3_600_000;
/// A ledger line at most this far ahead of the clock is a start now; further ahead is refused.
pub const FUTURE_TOLERANCE_MS: i64 = 60_000;
/// A ledger larger than this, or with more lines, is corrupt (it holds at most a few lines a day).
const MAX_LEDGER_BYTES: usize = 64 * 1024;
const MAX_LEDGER_LINES: usize = 4096;

const DAY_MS: i64 = 86_400_000;
/// More local dates than this to look at means a run budget no one set: treat the interval as a hit.
const MAX_DAYS_SCANNED: i64 = 400;

/// Why a start is refused. `as_str` is the fixed reason code (`skipped:<reason>`, spec section 6.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reason {
    QuietWindow,
    MaxPerDay,
    MinSpacing,
    /// The start ledger is unusable (corrupt, a line more than 60 s ahead): fail closed.
    Ledger,
}

impl Reason {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::QuietWindow => "quiet-window",
            Self::MaxPerDay => "max-per-day",
            Self::MinSpacing => "min-spacing",
            Self::Ledger => "ledger",
        }
    }
}

/// Why the backup zone key is not usable (the loop refuses to enable: `failed:config`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ZoneError {
    Unset,
    NotAZone,
}

/// The validated zone of the backup window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Zone(Tz);

impl Zone {
    /// `NOEVIA_BACKUP_WINDOW_TZ` as read: unset, empty or not an IANA zone name is an error (no default).
    pub fn parse(raw: Option<&str>) -> Result<Self, ZoneError> {
        let name = raw
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .ok_or(ZoneError::Unset)?;
        Tz::from_str(name)
            .map(Self)
            .map_err(|_| ZoneError::NotAZone)
    }

    pub fn name(&self) -> &'static str {
        self.0.name()
    }
}

#[derive(Clone, Copy)]
enum Widest {
    Earliest,
    Latest,
}

fn time(h: u32, m: u32, s: u32) -> NaiveTime {
    NaiveTime::from_hms_opt(h, m, s).unwrap_or(NaiveTime::MIN)
}

fn utc_from_ms(ms: i64) -> Option<DateTime<chrono::Utc>> {
    DateTime::from_timestamp_millis(ms)
}

/// The instant of local `date` `at` in `tz`, as Unix ms. A time that happens twice (clocks go back) reads
/// as the earliest or the latest of the two, and a time that does not happen (clocks go forward) as the
/// earliest or latest reading either offset gives: always the widest, so a window never shrinks on a
/// transition day.
fn local_to_utc_ms(tz: Tz, date: NaiveDate, at: NaiveTime, widest: Widest) -> Option<i64> {
    let naive = date.and_time(at);
    match tz.from_local_datetime(&naive) {
        LocalResult::Single(dt) => Some(dt.timestamp_millis()),
        LocalResult::Ambiguous(a, b) => {
            let (x, y) = (a.timestamp_millis(), b.timestamp_millis());
            Some(match widest {
                Widest::Earliest => x.min(y),
                Widest::Latest => x.max(y),
            })
        }
        LocalResult::None => {
            let as_utc = naive.and_utc().timestamp_millis();
            let offset_ms = |shift: i64| -> Option<i64> {
                let probe = utc_from_ms(as_utc.checked_add(shift)?)?.naive_utc();
                Some(i64::from(tz.offset_from_utc_datetime(&probe).fix().local_minus_utc()) * 1000)
            };
            let (before, after) = (offset_ms(-DAY_MS)?, offset_ms(DAY_MS)?);
            let offset = match widest {
                Widest::Earliest => before.max(after),
                Widest::Latest => before.min(after),
            };
            as_utc.checked_sub(offset)
        }
    }
}

/// Whether the closed interval `[a_ms, b_ms]` touches the closed daily window `from..=to` of `tz`.
/// Fails closed (true) on anything it cannot compute.
fn touches_daily_window(tz: Tz, from: NaiveTime, to: NaiveTime, a_ms: i64, b_ms: i64) -> bool {
    let (Some(a), Some(b)) = (utc_from_ms(a_ms), utc_from_ms(b_ms)) else {
        return true;
    };
    let first = a.with_timezone(&tz).date_naive();
    let last = b.with_timezone(&tz).date_naive();
    let days = last.signed_duration_since(first).num_days();
    if !(0..=MAX_DAYS_SCANNED).contains(&days) {
        return true;
    }
    // One local date either side of the interval's own dates: the offset can move a window across midnight.
    let mut date = first.pred_opt().unwrap_or(first);
    let end = last.succ_opt().unwrap_or(last);
    loop {
        let (Some(ws), Some(we)) = (
            local_to_utc_ms(tz, date, from, Widest::Earliest),
            local_to_utc_ms(tz, date, to, Widest::Latest),
        ) else {
            return true;
        };
        if ws <= b_ms && we >= a_ms {
            return true;
        }
        if date >= end {
            return false;
        }
        let Some(next) = date.succ_opt() else {
            return true;
        };
        date = next;
    }
}

/// Whether a run that starts at `start_ms` and works for `run_s` seconds touches a quiet window (inclusive).
pub fn overlaps_quiet_window(start_ms: i64, run_s: i64, zone: &Zone) -> bool {
    let run_ms = run_s.max(0).saturating_mul(1000);
    let end_ms = start_ms.saturating_add(run_ms);
    touches_daily_window(
        chrono_tz::UTC,
        time(7, 20, 0),
        time(9, 30, 0),
        start_ms,
        end_ms,
    ) || touches_daily_window(zone.0, time(4, 5, 0), time(4, 35, 0), start_ms, end_ms)
}

/// May a run start now? `run_s` is [`START_MARGIN_S`] for a fresh start, or the remaining working budget on
/// a retry after a yield (it may continue only if it still clears the windows).
pub fn may_start(now_ms: i64, run_s: i64, zone: &Zone) -> Result<(), Reason> {
    if overlaps_quiet_window(now_ms, run_s, zone) {
        Err(Reason::QuietWindow)
    } else {
        Ok(())
    }
}

/// Is `now_ms` inside a quiet window? A run in flight is closed at once when this turns true (`quiet-window`).
pub fn in_window(now_ms: i64, zone: &Zone) -> bool {
    overlaps_quiet_window(now_ms, 0, zone)
}

/// A line's start time for counting. Up to [`FUTURE_TOLERANCE_MS`] ahead of the clock is a start NOW;
/// further ahead is `None` (refused). Lines in the past are as written.
fn effective_start(ts_ms: i64, now_ms: i64) -> Option<i64> {
    if ts_ms.saturating_sub(now_ms) > FUTURE_TOLERANCE_MS {
        None
    } else {
        Some(ts_ms.min(now_ms))
    }
}

/// May another start be made, given the ledger's lines (Unix ms, any order)? Lines are read with saturating
/// arithmetic: an unsigned or wrapping `now - ts` on a line that is ahead would make it look old.
///
/// * a line more than 60 s ahead of the clock: [`Reason::Ledger`] (fail closed);
/// * 4 lines or more less than 24 h old: [`Reason::MaxPerDay`] (rolling, no midnight rotation);
/// * the latest line less than 60 min ago: [`Reason::MinSpacing`] (exactly 60 min is allowed).
///
/// Evaluate this **before** pruning (a line is pruned only after the rule has been evaluated).
pub fn count_ok(lines_ms: &[i64], now_ms: i64) -> Result<(), Reason> {
    let mut recent = 0usize;
    let mut latest: Option<i64> = None;
    for &ts in lines_ms {
        let eff = effective_start(ts, now_ms).ok_or(Reason::Ledger)?;
        if now_ms.saturating_sub(eff) < ROLLING_WINDOW_MS {
            recent += 1;
        }
        latest = Some(latest.map_or(eff, |l| l.max(eff)));
    }
    if recent >= MAX_STARTS_IN_24H {
        return Err(Reason::MaxPerDay);
    }
    if latest.is_some_and(|l| now_ms.saturating_sub(l) < MIN_SPACING_MS) {
        return Err(Reason::MinSpacing);
    }
    Ok(())
}

/// The lines worth keeping: those less than 24 h old. A line up to 60 s ahead is a start now and is kept;
/// one further ahead is kept too (it is a ledger failure for [`count_ok`], never silently dropped).
pub fn prune(lines_ms: &[i64], now_ms: i64) -> Vec<i64> {
    let mut kept: Vec<i64> = lines_ms
        .iter()
        .copied()
        .filter(|&ts| match effective_start(ts, now_ms) {
            Some(eff) => now_ms.saturating_sub(eff) < ROLLING_WINDOW_MS,
            None => true,
        })
        .collect();
    kept.sort_unstable();
    kept
}

/// The ledger text: one start per line, a decimal Unix-millisecond timestamp and `\n`, nothing else.
pub fn ledger_line(ts_ms: i64) -> String {
    format!("{ts_ms}\n")
}

/// Reads the ledger text. Empty is valid (no starts). Anything else that is not exactly one positive decimal
/// timestamp per `\n`-terminated line is [`Reason::Ledger`]: a partial last line (no newline: a write cut
/// short), blank lines, signs, spaces, `\r`, text, zero or negative values, or a file that is too large.
pub fn parse_ledger(text: &str) -> Result<Vec<i64>, Reason> {
    if text.len() > MAX_LEDGER_BYTES {
        return Err(Reason::Ledger);
    }
    if text.is_empty() {
        return Ok(Vec::new());
    }
    let Some(body) = text.strip_suffix('\n') else {
        return Err(Reason::Ledger);
    };
    let mut out = Vec::new();
    for line in body.split('\n') {
        let digits_only =
            !line.is_empty() && line.len() <= 16 && line.bytes().all(|b| b.is_ascii_digit());
        let ts = digits_only
            .then(|| line.parse::<i64>().ok())
            .flatten()
            .filter(|&v| v > 0)
            .ok_or(Reason::Ledger)?;
        out.push(ts);
        if out.len() > MAX_LEDGER_LINES {
            return Err(Reason::Ledger);
        }
    }
    Ok(out)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;
    const H_MS: i64 = 3_600_000;

    const NY: &str = "America/New_York";

    fn zone(name: &str) -> Zone {
        Zone::parse(Some(name)).unwrap()
    }

    fn utc(y: i32, mo: u32, d: u32, h: u32, mi: u32, s: u32) -> i64 {
        NaiveDate::from_ymd_opt(y, mo, d)
            .unwrap()
            .and_hms_opt(h, mi, s)
            .unwrap()
            .and_utc()
            .timestamp_millis()
    }

    /// 2026-12-17, winter: New York is UTC-5, so its 04:05-04:35 is 09:05-09:35Z (the case the zone key exists for).
    fn day(h: u32, m: u32, s: u32) -> i64 {
        utc(2026, 12, 17, h, m, s)
    }

    // ---- the zone key ----------------------------------------------------------------------------------

    #[test]
    fn the_zone_key_has_no_default_and_must_be_an_iana_name() {
        assert_eq!(Zone::parse(None), Err(ZoneError::Unset));
        assert_eq!(Zone::parse(Some("")), Err(ZoneError::Unset));
        assert_eq!(Zone::parse(Some("   ")), Err(ZoneError::Unset));
        for bad in [
            "Mars/Olympus",
            "EST5EDT5",
            "+05:00",
            "New York",
            "America/New_York/x",
            "nonsense",
        ] {
            assert_eq!(Zone::parse(Some(bad)), Err(ZoneError::NotAZone), "{bad}");
        }
        for ok in [NY, "UTC", "Europe/London", " Europe/Berlin "] {
            assert!(Zone::parse(Some(ok)).is_ok(), "{ok}");
        }
        assert_eq!(zone(" Europe/Berlin ").name(), "Europe/Berlin");
    }

    // ---- AT-16: the fixed 07:20-09:30Z window (inclusive, start + 600 s) ---------------------------------

    #[test]
    fn a_start_must_clear_the_morning_window_by_ten_minutes_and_both_ends_are_inclusive() {
        // Tokyo's backup window (19:05-19:35Z) is far from the morning, so only the fixed window is probed here.
        let z = zone("Asia/Tokyo");
        let may = |h, m, s| may_start(day(h, m, s), START_MARGIN_S, &z);
        assert_eq!(may(7, 9, 59), Ok(()), "07:09:59 + 600 s = 07:19:59, clear");
        assert_eq!(
            may(7, 10, 0),
            Err(Reason::QuietWindow),
            "07:10:00 + 600 s = 07:20:00 touches (inclusive)"
        );
        assert_eq!(may(7, 21, 0), Err(Reason::QuietWindow));
        assert_eq!(may(9, 29, 59), Err(Reason::QuietWindow));
        assert_eq!(
            may(9, 30, 0),
            Err(Reason::QuietWindow),
            "09:30:00 is inside (inclusive)"
        );
        assert_eq!(may(9, 30, 1), Ok(()));
        assert!(in_window(day(7, 20, 0), &z));
        assert!(in_window(day(9, 30, 0), &z));
        assert!(!in_window(day(7, 19, 59), &z));
        assert!(!in_window(day(9, 30, 1), &z));
    }

    // ---- AT-16: the backup window in the configured zone ---------------------------------------------------

    #[test]
    fn the_backup_window_is_04_05_to_04_35_in_the_configured_zone_with_the_same_margin() {
        // Winter Berlin (UTC+1): local 04:05-04:35 is 03:05-03:35Z, clear of the fixed window.
        let z = zone("Europe/Berlin");
        let may = |h, m, s| may_start(utc(2026, 12, 17, h, m, s), START_MARGIN_S, &z);
        assert_eq!(
            may(2, 54, 59),
            Ok(()),
            "02:54:59Z + 600 s = 03:04:59Z, before the backup window"
        );
        assert_eq!(
            may(2, 55, 0),
            Err(Reason::QuietWindow),
            "02:55:00Z + 600 s = 03:05:00Z touches (inclusive)"
        );
        assert_eq!(
            may(3, 20, 0),
            Err(Reason::QuietWindow),
            "inside the backup window"
        );
        assert_eq!(
            may(3, 35, 0),
            Err(Reason::QuietWindow),
            "04:35:00 local is inclusive"
        );
        assert_eq!(may(3, 35, 1), Ok(()));
        // Local 04:05 and 04:35 are not UTC: the UTC reading of the same hours is free in Berlin.
        assert_eq!(may(4, 20, 0), Ok(()));
        assert!(in_window(utc(2026, 12, 17, 3, 5, 0), &z));
        assert!(in_window(utc(2026, 12, 17, 3, 35, 0), &z));
        assert!(!in_window(utc(2026, 12, 17, 3, 4, 59), &z));
        assert!(!in_window(utc(2026, 12, 17, 3, 35, 1), &z));
        // Winter New York (UTC-5): local 04:05-04:35 is 09:05-09:35Z; the part after 09:30:00Z is the part the
        // fixed window does not cover (the gap a UTC default would leave).
        let ny = zone(NY);
        assert!(in_window(utc(2026, 12, 17, 9, 30, 1), &ny));
        assert!(in_window(utc(2026, 12, 17, 9, 35, 0), &ny));
        assert!(!in_window(utc(2026, 12, 17, 9, 35, 1), &ny));
        assert_eq!(
            may_start(utc(2026, 12, 17, 9, 35, 1), START_MARGIN_S, &ny),
            Ok(())
        );
        assert_eq!(
            may_start(utc(2026, 12, 17, 9, 30, 1), START_MARGIN_S, &ny),
            Err(Reason::QuietWindow)
        );
    }

    #[test]
    fn a_fixed_test_zone_moves_the_window() {
        let tokyo = zone("Asia/Tokyo"); // UTC+9: 04:05-04:35 local is 19:05-19:35Z the day before
        let ny = zone(NY);
        let probe = utc(2026, 12, 16, 19, 20, 0);
        assert!(in_window(probe, &tokyo));
        assert!(!in_window(probe, &ny));
        let probe_ny = utc(2026, 12, 17, 9, 33, 0);
        assert!(in_window(probe_ny, &ny));
        assert!(!in_window(probe_ny, &tokyo));
    }

    // ---- AT-16: a retry after a yield re-checks with the remaining budget -----------------------------------

    #[test]
    fn a_yield_retry_uses_the_remaining_budget_not_ten_minutes() {
        let z = zone("Asia/Tokyo");
        let t = day(7, 12, 0); // 8 minutes before the window
        assert_eq!(
            may_start(t, START_MARGIN_S, &z),
            Err(Reason::QuietWindow),
            "a fresh start needs 600 s"
        );
        assert_eq!(
            may_start(t, 400, &z),
            Ok(()),
            "400 s of budget left still clears 07:20:00"
        );
        assert_eq!(
            may_start(t, 480, &z),
            Err(Reason::QuietWindow),
            "480 s reaches 07:20:00 exactly (inclusive)"
        );
        assert_eq!(may_start(t, 479, &z), Ok(()));
        assert_eq!(may_start(day(7, 15, 0), 301, &z), Err(Reason::QuietWindow));
    }

    #[test]
    fn a_run_longer_than_the_gap_between_windows_is_refused() {
        let z = zone("Asia/Tokyo");
        // 10:00Z with a 10-hour budget runs into 19:05Z (Tokyo's 04:05 is 19:05Z the evening before).
        assert_eq!(
            may_start(day(10, 0, 0), 10 * 3600, &z),
            Err(Reason::QuietWindow)
        );
        assert_eq!(may_start(day(10, 0, 0), 4 * 3600, &z), Ok(()));
        assert_eq!(
            may_start(day(10, 0, 0), i64::MAX, &z),
            Err(Reason::QuietWindow),
            "no overflow, fail closed"
        );
        assert_eq!(
            may_start(i64::MAX, START_MARGIN_S, &z),
            Err(Reason::QuietWindow),
            "an unreadable instant fails closed"
        );
        assert_eq!(
            may_start(day(10, 0, 0), -5, &z),
            Ok(()),
            "a negative budget counts as 0"
        );
    }

    // ---- AT-16: a DST-edge day keeps 30 wall-clock minutes around 04:10 ---------------------------------------

    #[test]
    fn on_the_day_the_zone_changes_the_window_still_holds_thirty_wall_clock_minutes_around_0410() {
        // Europe/London falls back on 2026-10-25 (02:00 BST -> 01:00 GMT): 04:05-04:35 is 03:05-03:35Z on the 24th
        // (BST) and 04:05-04:35Z on the 25th (GMT); each is 30 minutes long and the windows do not blur.
        let z = zone("Europe/London");
        assert!(in_window(utc(2026, 10, 24, 3, 5, 0), &z));
        assert!(in_window(utc(2026, 10, 24, 3, 35, 0), &z));
        assert!(!in_window(utc(2026, 10, 24, 3, 35, 1), &z));
        assert!(
            !in_window(utc(2026, 10, 24, 4, 5, 0), &z),
            "the day before the change 04:05Z is 05:05 BST"
        );
        assert!(in_window(utc(2026, 10, 25, 4, 5, 0), &z));
        assert!(in_window(utc(2026, 10, 25, 4, 35, 0), &z));
        assert!(
            !in_window(utc(2026, 10, 25, 3, 5, 0), &z),
            "after the change 03:05Z is 03:05 GMT"
        );
        // Spring forward, 2026-03-29 (01:00 GMT -> 02:00 BST): 04:05 BST is 03:05Z.
        assert!(in_window(utc(2026, 3, 29, 3, 5, 0), &z));
        assert!(!in_window(utc(2026, 3, 29, 3, 4, 59), &z));
        // Every day around the changes holds exactly 30 wall-clock minutes (1800 s between first and last
        // second inside) of the backup window; the morning window is 07:20Z+, far from 03:00-05:00Z.
        for (y, mo, d) in [
            (2026, 10, 24),
            (2026, 10, 25),
            (2026, 10, 26),
            (2026, 3, 28),
            (2026, 3, 29),
            (2026, 3, 30),
        ] {
            let start = utc(y, mo, d, 0, 0, 0);
            let (mut first, mut last) = (None, None);
            let mut t = start;
            while t < start + 7 * H_MS {
                if in_window(t, &z) {
                    first.get_or_insert(t);
                    last = Some(t);
                }
                t += 1000;
            }
            assert_eq!(
                (last.unwrap() - first.unwrap()) / 1000,
                1800,
                "{y}-{mo}-{d}"
            );
        }
    }

    #[test]
    fn a_window_inside_a_skipped_or_repeated_hour_reads_widest() {
        let ny = chrono_tz::America::New_York;
        // 2026-03-08 02:00 -> 03:00 EST/EDT: 02:30 does not exist. Widest reading: the earliest is 02:30 at
        // UTC-4 (06:30Z), the latest 02:30 at UTC-5 (07:30Z).
        let date = NaiveDate::from_ymd_opt(2026, 3, 8).unwrap();
        let t = NaiveTime::from_hms_opt(2, 30, 0).unwrap();
        assert_eq!(
            local_to_utc_ms(ny, date, t, Widest::Earliest),
            Some(utc(2026, 3, 8, 6, 30, 0))
        );
        assert_eq!(
            local_to_utc_ms(ny, date, t, Widest::Latest),
            Some(utc(2026, 3, 8, 7, 30, 0))
        );
        // 2026-11-01 01:30 happens twice: 05:30Z (EDT) and 06:30Z (EST).
        let date = NaiveDate::from_ymd_opt(2026, 11, 1).unwrap();
        let t = NaiveTime::from_hms_opt(1, 30, 0).unwrap();
        assert_eq!(
            local_to_utc_ms(ny, date, t, Widest::Earliest),
            Some(utc(2026, 11, 1, 5, 30, 0))
        );
        assert_eq!(
            local_to_utc_ms(ny, date, t, Widest::Latest),
            Some(utc(2026, 11, 1, 6, 30, 0))
        );
        // A daily window 02:05-02:35 on the skipped-hour day covers 06:05Z (earliest reading of 02:05 at -4)
        // to 07:35Z (latest reading of 02:35 at -5): never narrower than either reading.
        let from = NaiveTime::from_hms_opt(2, 5, 0).unwrap();
        let to = NaiveTime::from_hms_opt(2, 35, 0).unwrap();
        assert!(touches_daily_window(
            ny,
            from,
            to,
            utc(2026, 3, 8, 6, 5, 0),
            utc(2026, 3, 8, 6, 5, 0)
        ));
        assert!(touches_daily_window(
            ny,
            from,
            to,
            utc(2026, 3, 8, 7, 35, 0),
            utc(2026, 3, 8, 7, 35, 0)
        ));
        assert!(!touches_daily_window(
            ny,
            from,
            to,
            utc(2026, 3, 8, 6, 4, 59),
            utc(2026, 3, 8, 6, 4, 59)
        ));
        assert!(!touches_daily_window(
            ny,
            from,
            to,
            utc(2026, 3, 8, 7, 35, 1),
            utc(2026, 3, 8, 7, 35, 1)
        ));
    }

    // ---- AT-32: the count -------------------------------------------------------------------------------------

    const H: i64 = 3_600_000;
    const NOW: i64 = 1_800_000_000_000;

    #[test]
    fn the_fifth_start_in_a_rolling_24_hours_is_refused() {
        let lines = [NOW - 23 * H, NOW - 15 * H, NOW - 8 * H, NOW - 2 * H];
        assert_eq!(count_ok(&lines, NOW), Err(Reason::MaxPerDay));
        // The oldest leaves the window at exactly 24 h: a line 24 h old is not counted.
        let lines = [NOW - 24 * H, NOW - 15 * H, NOW - 8 * H, NOW - 2 * H];
        assert_eq!(count_ok(&lines, NOW), Ok(()));
        assert_eq!(
            count_ok(
                &[NOW - 24 * H + 1, NOW - 15 * H, NOW - 8 * H, NOW - 2 * H],
                NOW
            ),
            Err(Reason::MaxPerDay)
        );
        assert_eq!(count_ok(&[], NOW), Ok(()));
    }

    #[test]
    fn spacing_is_sixty_minutes_and_exactly_sixty_is_allowed() {
        assert_eq!(count_ok(&[NOW - 30 * 60_000], NOW), Err(Reason::MinSpacing));
        assert_eq!(
            count_ok(&[NOW - 59 * 60_000 - 59_999], NOW),
            Err(Reason::MinSpacing)
        );
        assert_eq!(
            count_ok(&[NOW - 60 * 60_000], NOW),
            Ok(()),
            "exactly 60 min apart is allowed"
        );
        assert_eq!(
            count_ok(&[NOW - 5 * H, NOW - 30 * 60_000], NOW),
            Err(Reason::MinSpacing),
            "the latest line counts"
        );
        assert_eq!(
            count_ok(&[NOW - 30 * 60_000, NOW - 5 * H], NOW),
            Err(Reason::MinSpacing),
            "any order"
        );
    }

    #[test]
    fn four_starts_before_midnight_and_a_fifth_after_is_refused_because_the_window_rolls() {
        // 2026-12-17: starts at 20:00, 21:30, 22:40, 23:50Z; a fifth at 00:55Z the next day is 4 h 55 min after
        // the first: still inside 24 h, so refused. A calendar-day count would allow it.
        let l = [
            day(20, 0, 0),
            day(21, 30, 0),
            day(22, 40, 0),
            day(23, 50, 0),
        ];
        let after_midnight = utc(2026, 12, 18, 0, 55, 0);
        assert_eq!(count_ok(&l, after_midnight), Err(Reason::MaxPerDay));
        // 24 h after the first, the first has left.
        assert_eq!(count_ok(&l, utc(2026, 12, 18, 20, 0, 0)), Ok(()));
        assert_eq!(
            count_ok(&l, utc(2026, 12, 18, 19, 59, 59)),
            Err(Reason::MaxPerDay)
        );
    }

    // ---- v2.6 C4: a line up to 60 s ahead is a start now -----------------------------------------------------------

    #[test]
    fn a_line_thirty_seconds_ahead_counts_as_a_start_now_and_blocks_the_spacing() {
        assert_eq!(count_ok(&[NOW + 30_000], NOW), Err(Reason::MinSpacing));
        // It counts toward the 4: three older lines plus one 30 s ahead make the fifth refused.
        let l = [NOW - 20 * H, NOW - 12 * H, NOW - 5 * H, NOW + 30_000];
        assert_eq!(count_ok(&l, NOW), Err(Reason::MaxPerDay));
        // 60 s ahead exactly is still a start now; 61 s is a ledger failure.
        assert_eq!(count_ok(&[NOW + 60_000], NOW), Err(Reason::MinSpacing));
        assert_eq!(count_ok(&[NOW + 61_000], NOW), Err(Reason::Ledger));
        assert_eq!(
            count_ok(&[NOW - 5 * H, NOW + 61_000], NOW),
            Err(Reason::Ledger),
            "any line decides"
        );
        // Arithmetic edge: i64 extremes saturate, they never wrap into an old-looking line or panic.
        assert_eq!(count_ok(&[i64::MAX], NOW), Err(Reason::Ledger));
        assert_eq!(count_ok(&[NOW], i64::MIN), Err(Reason::Ledger));
        assert_eq!(count_ok(&[i64::MIN], NOW), Ok(()), "an ancient line is old");
    }

    #[test]
    fn a_line_thirty_seconds_ahead_survives_pruning_and_old_lines_go() {
        let kept = prune(
            &[
                NOW - 30 * H,
                NOW - 24 * H,
                NOW - 10 * H,
                NOW + 30_000,
                NOW + 61_000,
            ],
            NOW,
        );
        assert_eq!(kept, vec![NOW - 10 * H, NOW + 30_000, NOW + 61_000]);
        // A line exactly 24 h old is gone; 24 h less a millisecond stays.
        assert_eq!(
            prune(&[NOW - 24 * H, NOW - 24 * H + 1], NOW),
            vec![NOW - 24 * H + 1]
        );
        // Pruning after the rule: the rule saw the old lines (they were not counted), the file keeps the rest.
        assert_eq!(prune(&[], NOW), Vec::<i64>::new());
    }

    // ---- the ledger text ------------------------------------------------------------------------------------------

    #[test]
    fn the_ledger_is_one_positive_timestamp_per_newline_terminated_line() {
        assert_eq!(parse_ledger(""), Ok(vec![]));
        assert_eq!(parse_ledger("1800000000000\n"), Ok(vec![1_800_000_000_000]));
        assert_eq!(parse_ledger("5\n7\n"), Ok(vec![5, 7]));
        assert_eq!(
            parse_ledger(&format!("{}{}", ledger_line(11), ledger_line(22))),
            Ok(vec![11, 22])
        );
        for bad in [
            "1800000000000",       // truncated: no newline
            "\n",                  // blank line
            "1\n\n2\n",            // blank line inside
            "1800000000000 \n",    // trailing space
            " 1800000000000\n",    // leading space
            "+1800000000000\n",    // sign
            "-5\n",                // negative
            "0\n",                 // zero
            "abc\n",               // text
            "1800000000000\r\n",   // CR
            "1.5\n",               // decimal
            "1e9\n",               // exponent
            "18000000000000000\n", // 17 digits
            "99999999999999999999\n",
            "1800000000000\nnot a line",
            "1800000000000\n1800000000001",
        ] {
            assert_eq!(parse_ledger(bad), Err(Reason::Ledger), "{bad:?}");
        }
        assert_eq!(
            parse_ledger(&"1\n".repeat(MAX_LEDGER_LINES + 1)),
            Err(Reason::Ledger)
        );
        assert_eq!(
            parse_ledger(&"1\n".repeat(MAX_LEDGER_BYTES)),
            Err(Reason::Ledger)
        );
        assert_eq!(
            parse_ledger(&"1\n".repeat(MAX_LEDGER_LINES)).map(|v| v.len()),
            Ok(MAX_LEDGER_LINES)
        );
    }

    #[test]
    fn reason_codes_are_the_fixed_strings() {
        assert_eq!(Reason::QuietWindow.as_str(), "quiet-window");
        assert_eq!(Reason::MaxPerDay.as_str(), "max-per-day");
        assert_eq!(Reason::MinSpacing.as_str(), "min-spacing");
        assert_eq!(Reason::Ledger.as_str(), "ledger");
    }
}
