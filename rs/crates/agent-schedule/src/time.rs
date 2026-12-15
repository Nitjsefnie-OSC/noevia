//! A rule in an IANA time zone: when it next runs, which slot came due in a window, and the local wording.
//!
//! Daylight saving, as the briefing scheduler has always done it:
//! - a local time that happens twice (fall-back) is its FIRST occurrence only;
//! - a local time that does not exist (spring-forward) happens at the first minute that does;
//! - a slot is named by its local date and time (`2026-03-08:03:00`), so the same slot never fires twice.

use crate::cron::Cron;
use chrono::TimeZone;
use chrono_tz::Tz;

/// How far ahead [`next_run`] looks (a rule such as `0 0 29 2 *` waits for the next leap day).
const LOOK_AHEAD_DAYS: i64 = 366 * 9;

/// The instant (UTC epoch ms) a local `date` `hour:minute` happens in `tz`.
pub fn slot_instant(tz: Tz, date: chrono::NaiveDate, hour: u8, minute: u8) -> Option<i64> {
    let mut naive = date.and_hms_opt(u32::from(hour), u32::from(minute), 0)?;
    for _ in 0..=180 {
        if let Some(dt) = tz.from_local_datetime(&naive).earliest() {
            return Some(dt.timestamp_millis());
        }
        naive += chrono::Duration::minutes(1);
    }
    None
}

/// The name of one slot: its local date and time (as the scheduler's dedup key).
pub fn slot_key(date: chrono::NaiveDate, hour: u8, minute: u8) -> String {
    format!("{date}:{hour:02}:{minute:02}")
}

fn local_date(tz: Tz, ms: i64) -> Option<chrono::NaiveDate> {
    chrono::DateTime::from_timestamp_millis(ms).map(|d| d.with_timezone(&tz).date_naive())
}

/// The newest slot of `rule` in `(since_ms, now_ms]`, as `(instant, slot key)`.
pub fn due_slot(rule: &Cron, tz: Tz, since_ms: i64, now_ms: i64) -> Option<(i64, String)> {
    let first = local_date(tz, since_ms)?;
    let last = local_date(tz, now_ms)?;
    let mut best: Option<(i64, String)> = None;
    let mut date = first;
    for _ in 0..400 {
        if date > last {
            break;
        }
        if rule.matches_date(date) {
            for (h, m) in rule.times() {
                if let Some(at) = slot_instant(tz, date, h, m) {
                    if at > since_ms && at <= now_ms && best.as_ref().is_none_or(|(b, _)| at > *b) {
                        best = Some((at, slot_key(date, h, m)));
                    }
                }
            }
        }
        let Some(next) = date.succ_opt() else { break };
        date = next;
    }
    best
}

/// The first run of `rule` strictly after `after_ms` (UTC epoch ms), or `None` when it never runs again within
/// nine years.
pub fn next_run(rule: &Cron, tz: Tz, after_ms: i64) -> Option<i64> {
    let start = local_date(tz, after_ms)?.pred_opt()?;
    let mut date = start;
    for _ in 0..LOOK_AHEAD_DAYS {
        if rule.matches_date(date) {
            let mut best: Option<i64> = None;
            for (h, m) in rule.times() {
                if let Some(at) = slot_instant(tz, date, h, m) {
                    if at > after_ms && best.is_none_or(|b| at < b) {
                        best = Some(at);
                    }
                }
            }
            if best.is_some() {
                return best;
            }
        }
        let Some(next) = date.succ_opt() else { break };
        date = next;
    }
    None
}

/// `Wed 16 Dec 2026, 08:00 EST`: the instant in `tz`, for a person to read.
pub fn local_text(tz: Tz, at_ms: i64) -> Option<String> {
    let dt = chrono::DateTime::from_timestamp_millis(at_ms)?.with_timezone(&tz);
    Some(dt.format("%a %-d %b %Y, %H:%M %Z").to_string())
}

/// `2026-12-16T08:00:00-05:00`: the instant in `tz` with its offset.
pub fn local_iso(tz: Tz, at_ms: i64) -> Option<String> {
    let dt = chrono::DateTime::from_timestamp_millis(at_ms)?.with_timezone(&tz);
    Some(dt.to_rfc3339_opts(chrono::SecondsFormat::Secs, false))
}
