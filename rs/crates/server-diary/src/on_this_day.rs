//! `GET /api/diary/on-this-day?tz=<IANA zone>`: the signed-in person's entries from this month and day in earlier years.
//!
//! * The date is "today" in the zone the browser names (`tz`, an IANA id such as `Pacific/Auckland`); UTC when it names none.
//!   An id this server does not know is a 400, never a silent fall back to another day.
//! * Only the caller's own Diary is read: the sidecar call is made with the caller's tenant (the same one `today` uses), and
//!   nothing in the query can name another person. A person without the Diary add-on gets the same 404 the other routes give.
//! * Feb 29: an entry dated Feb 29 comes back on Feb 29 of a leap year, and on Feb 28 of a year that has no Feb 29, so a leap-day
//!   entry is not skipped three years in four. No other day is moved.
//! * Entry text is never logged here. The answer holds a short excerpt, not the entry.

use chrono::{DateTime, Datelike, NaiveDate, Utc};
use chrono_tz::Tz;
use std::collections::BTreeMap;
use std::str::FromStr;

/// How many earlier entries one answer holds (newest year first).
pub const MAX_ENTRIES: usize = 12;
/// How many earlier months are read from the sidecar for one answer (one per earlier year).
pub const MAX_MONTHS: usize = 40;
/// The excerpt's length in characters, before the ellipsis.
pub const EXCERPT_CHARS: usize = 200;

/// The date it is now in `tz`, from the instant `now_ms` (epoch milliseconds). `None` only for an instant chrono cannot hold.
pub fn today_in(tz: Tz, now_ms: i64) -> Option<NaiveDate> {
    let utc: DateTime<Utc> = DateTime::from_timestamp_millis(now_ms)?;
    Some(utc.with_timezone(&tz).date_naive())
}

/// The zone a request names: UTC when it names none, `None` when the name is not an IANA zone this server knows.
pub fn parse_zone(name: Option<&str>) -> Option<Tz> {
    match name.map(str::trim).filter(|n| !n.is_empty()) {
        None => Some(Tz::UTC),
        Some(n) if n.len() <= 64 => Tz::from_str(n).ok(),
        Some(_) => None,
    }
}

fn is_leap(year: i32) -> bool {
    (year % 4 == 0 && year % 100 != 0) || year % 400 == 0
}

/// Whether an entry dated `day` belongs on `today`: the same month and day in an earlier year, with the Feb 29 rule above.
pub fn matches_today(today: NaiveDate, day: NaiveDate) -> bool {
    if day.year() >= today.year() {
        return false;
    }
    if day.month() == today.month() && day.day() == today.day() {
        return true;
    }
    // A leap-day entry on Feb 28 of a year with no Feb 29.
    day.month() == 2
        && day.day() == 29
        && today.month() == 2
        && today.day() == 28
        && !is_leap(today.year())
}

/// The month ids (`YYYY-MM`) worth reading: this month in an earlier year, newest first, at most [`MAX_MONTHS`].
pub fn months_to_read(today: NaiveDate, month_ids: &[String]) -> Vec<String> {
    let mut out: Vec<String> = month_ids
        .iter()
        .filter(|id| {
            parse_month(id).is_some_and(|(y, m)| y < today.year() && m == today.month())
        })
        .cloned()
        .collect();
    out.sort();
    out.reverse();
    out.dedup();
    out.truncate(MAX_MONTHS);
    out
}

fn parse_month(id: &str) -> Option<(i32, u32)> {
    let b = id.as_bytes();
    if b.len() != 7 || b.get(4) != Some(&b'-') || !b.iter().enumerate().all(|(i, c)| i == 4 || c.is_ascii_digit()) {
        return None;
    }
    let y: i32 = id[..4].parse().ok()?;
    let m: u32 = id[5..].parse().ok()?;
    ((1..=12).contains(&m) && y >= 1).then_some((y, m))
}

const MONTH_NAMES: [&str; 12] = [
    "January", "February", "March", "April", "May", "June", "July", "August", "September",
    "October", "November", "December",
];

/// The web client's `dateInText`: the first `YYYY-MM-DD` in the text, else the first `Month D, YYYY`, when it is a real day.
pub fn date_in_text(text: &str) -> Option<NaiveDate> {
    let b = text.as_bytes();
    let word = |c: u8| c.is_ascii_alphanumeric() || c == b'_';
    // `\b(\d{4})-(\d{2})-(\d{2})\b`
    for i in 0..b.len().saturating_sub(9) {
        let Some(w) = b.get(i..i + 10) else { break };
        let shaped = w.iter().enumerate().all(|(k, c)| if k == 4 || k == 7 { *c == b'-' } else { c.is_ascii_digit() });
        let before = i == 0 || b.get(i - 1).is_none_or(|c| !word(*c));
        let after = b.get(i + 10).is_none_or(|c| !word(*c));
        if shaped && before && after {
            let (y, m, d) = (&text[i..i + 4], &text[i + 5..i + 7], &text[i + 8..i + 10]);
            return NaiveDate::from_ymd_opt(y.parse().ok()?, m.parse().ok()?, d.parse().ok()?);
        }
    }
    // `\b(January|...) (\d{1,2}), (\d{4})\b`
    for (index, name) in MONTH_NAMES.iter().enumerate() {
        let mut from = 0;
        while let Some(at) = text[from..].find(name) {
            let start = from + at;
            from = start + name.len();
            if start > 0 && b.get(start - 1).is_some_and(|c| word(*c)) {
                continue;
            }
            let rest = &text[from..];
            let Some(rest) = rest.strip_prefix(' ') else { continue };
            let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
            if !(1..=2).contains(&digits) {
                continue;
            }
            let Some(tail) = rest[digits..].strip_prefix(", ") else { continue };
            let year = tail.bytes().take(4).take_while(u8::is_ascii_digit).count();
            if year != 4 || tail.as_bytes().get(4).is_some_and(|c| word(*c)) {
                continue;
            }
            return NaiveDate::from_ymd_opt(tail[..4].parse().ok()?, index as u32 + 1, rest[..digits].parse().ok()?);
        }
    }
    None
}

/// The web client's `splitDays`: a month's log cut into days at the headings that name a date.
pub fn split_days(text: &str) -> BTreeMap<NaiveDate, String> {
    let mut days: BTreeMap<NaiveDate, String> = BTreeMap::new();
    let mut current: Option<NaiveDate> = None;
    let mut day_level = 0usize;
    for line in text.split('\n') {
        let level = line.bytes().take_while(|c| *c == b'#').count();
        if (1..=2).contains(&level) && line.as_bytes().get(level) == Some(&b' ') {
            if let Some(date) = date_in_text(line) {
                current = Some(date);
                day_level = level;
            } else if level == 2 && day_level == 2 {
                current = None;
            }
        }
        if let Some(date) = current {
            let entry = days.entry(date).or_default();
            entry.push_str(line);
            entry.push('\n');
        }
    }
    days
}

/// A short plain-text excerpt of a day's text: the day's own heading line is dropped, Markdown marks are not shown, space is
/// collapsed, and a cut text ends in an ellipsis. `None` when nothing is left (a day with only a heading).
pub fn excerpt(day_text: &str) -> Option<String> {
    let mut lines = day_text.lines().peekable();
    if lines.peek().is_some_and(|l| {
        let level = l.bytes().take_while(|c| *c == b'#').count();
        (1..=2).contains(&level) && l.as_bytes().get(level) == Some(&b' ') && date_in_text(l).is_some()
    }) {
        lines.next();
    }
    let mut plain = String::new();
    for line in lines {
        let line = line.trim().trim_start_matches(['#', '>', '-', '*', '+']).trim();
        for ch in line.chars().filter(|c| !matches!(c, '*' | '_' | '`')) {
            plain.push(ch);
        }
        plain.push(' ');
    }
    let plain = plain.split_whitespace().collect::<Vec<_>>().join(" ");
    if plain.is_empty() {
        return None;
    }
    if plain.chars().count() <= EXCERPT_CHARS {
        return Some(plain);
    }
    let cut: String = plain.chars().take(EXCERPT_CHARS).collect();
    let cut = cut.trim_end();
    Some(format!("{cut}\u{2026}"))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    fn d(y: i32, m: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, day).unwrap()
    }

    #[test]
    fn same_month_and_day_in_an_earlier_year_only() {
        let today = d(2026, 12, 14);
        assert!(matches_today(today, d(2025, 12, 14)));
        assert!(matches_today(today, d(2001, 12, 14)));
        assert!(!matches_today(today, d(2026, 12, 14)), "this year is not 'earlier'");
        assert!(!matches_today(today, d(2027, 12, 14)));
        assert!(!matches_today(today, d(2025, 12, 13)));
        assert!(!matches_today(today, d(2025, 11, 14)));
    }

    #[test]
    fn leap_day_entries_come_back_on_feb_29_and_on_feb_28_of_a_year_without_one() {
        // A leap year today: Feb 29 matches Feb 29 only; Feb 28 matches Feb 28 only.
        assert!(matches_today(d(2028, 2, 29), d(2024, 2, 29)));
        assert!(!matches_today(d(2028, 2, 28), d(2024, 2, 29)));
        assert!(matches_today(d(2028, 2, 28), d(2024, 2, 28)));
        assert!(!matches_today(d(2028, 2, 29), d(2024, 2, 28)));
        // A common year today: no Feb 29 exists, so the leap-day entry shows on Feb 28 (and not on Mar 1).
        assert!(matches_today(d(2027, 2, 28), d(2024, 2, 29)));
        assert!(matches_today(d(2027, 2, 28), d(2024, 2, 28)));
        assert!(!matches_today(d(2027, 3, 1), d(2024, 2, 29)));
        // A leap-day entry never lands on another month's 28th.
        assert!(!matches_today(d(2027, 1, 28), d(2024, 2, 29)));
        // 1900 and 2100 are common years; 2000 is a leap year.
        assert!(matches_today(d(2100, 2, 28), d(2000, 2, 29)));
        assert!(!matches_today(d(2400, 2, 28), d(2000, 2, 29)), "2400 has a Feb 29");
    }

    #[test]
    fn today_follows_the_zone_not_the_server_clock() {
        // 2026-12-14T23:30:00Z is already the 15th in Auckland (UTC+13 in December), still the 14th in UTC and Honolulu (UTC-10).
        let now = DateTime::parse_from_rfc3339("2026-12-14T23:30:00Z").unwrap().timestamp_millis();
        assert_eq!(today_in(Tz::UTC, now), Some(d(2026, 12, 14)));
        assert_eq!(today_in(Tz::Pacific__Auckland, now), Some(d(2026, 12, 15)));
        assert_eq!(today_in(Tz::Pacific__Honolulu, now), Some(d(2026, 12, 14)));
        // 00:30Z on the 15th is still the 14th in Honolulu and New York.
        let early = DateTime::parse_from_rfc3339("2026-12-15T00:30:00Z").unwrap().timestamp_millis();
        assert_eq!(today_in(Tz::America__New_York, early), Some(d(2026, 12, 14)));
        assert_eq!(today_in(Tz::UTC, early), Some(d(2026, 12, 15)));
    }

    #[test]
    fn zone_edges_around_midnight_new_year_and_the_leap_day() {
        // New Year: 23:59:59Z on Dec 31 is Jan 1 in Kiritimati (UTC+14), a day earlier in Pago Pago (UTC-11) only after midnight UTC.
        let nye = DateTime::parse_from_rfc3339("2026-12-31T23:59:59Z").unwrap().timestamp_millis();
        assert_eq!(today_in(Tz::Pacific__Kiritimati, nye), Some(d(2027, 1, 1)));
        assert_eq!(today_in(Tz::Pacific__Pago_Pago, nye), Some(d(2026, 12, 31)));
        // The leap day itself: 2028-02-29T10:30Z is Mar 1 in Kiritimati and Feb 28 in Pago Pago.
        let leap = DateTime::parse_from_rfc3339("2028-02-29T10:30:00Z").unwrap().timestamp_millis();
        assert_eq!(today_in(Tz::UTC, leap), Some(d(2028, 2, 29)));
        assert_eq!(today_in(Tz::Pacific__Kiritimati, leap), Some(d(2028, 3, 1)));
        assert_eq!(today_in(Tz::Pacific__Pago_Pago, leap), Some(d(2028, 2, 28)));
        // The instant before a DST change keeps its own date: 2026-03-08T06:59:59Z is Mar 8 01:59:59 in New York, 07:00Z is 03:00 EDT.
        let before = DateTime::parse_from_rfc3339("2026-03-08T06:59:59Z").unwrap().timestamp_millis();
        let after = DateTime::parse_from_rfc3339("2026-03-08T07:00:00Z").unwrap().timestamp_millis();
        assert_eq!(today_in(Tz::America__New_York, before), Some(d(2026, 3, 8)));
        assert_eq!(today_in(Tz::America__New_York, after), Some(d(2026, 3, 8)));
    }

    #[test]
    fn zone_names_are_iana_ids_or_nothing() {
        assert_eq!(parse_zone(None), Some(Tz::UTC));
        assert_eq!(parse_zone(Some("")), Some(Tz::UTC));
        assert_eq!(parse_zone(Some("Europe/Oslo")), Some(Tz::Europe__Oslo));
        assert_eq!(parse_zone(Some("Mars/Olympus_Mons")), None);
        assert_eq!(parse_zone(Some("+02:00")), None);
        assert_eq!(parse_zone(Some(&"x".repeat(65))), None);
    }

    #[test]
    fn only_earlier_years_of_this_month_are_read() {
        let ids: Vec<String> = ["2026-12", "2025-12", "2025-11", "2024-12", "2023-01", "nope", "2022-12", "2025-12"]
            .iter().map(|s| (*s).to_owned()).collect();
        assert_eq!(months_to_read(d(2026, 12, 14), &ids), ["2025-12", "2024-12", "2022-12"]);
        // A leap-day entry on Feb 28 lives in an earlier February, which is "this month" too.
        assert_eq!(months_to_read(d(2027, 2, 28), &["2024-02".to_owned(), "2024-03".to_owned()]), ["2024-02"]);
    }

    #[test]
    fn dates_in_headings_read_as_the_client_reads_them() {
        assert_eq!(date_in_text("# 2025-12-14"), Some(d(2025, 12, 14)));
        assert_eq!(date_in_text("## December 14, 2025"), Some(d(2025, 12, 14)));
        assert_eq!(date_in_text("# 2025-02-30"), None, "not a real day");
        assert_eq!(date_in_text("# x12025-12-14"), None, "no word boundary");
        assert_eq!(date_in_text("# 2024-02-29"), Some(d(2024, 2, 29)));
        assert_eq!(date_in_text("# 2025-02-29"), None, "2025 has no Feb 29");
    }

    const MONTH: &str = "# 2025-12-13\n\nSynthetic walk by the harbour.\n\n# 2025-12-14\n\nA **synthetic** morning. Coffee at the corner.\n\n## Evening\n- Read for an hour\n\n# 2025-12-15\n\nNext day.\n";

    #[test]
    fn a_month_splits_into_days_and_a_day_into_an_excerpt() {
        let days = split_days(MONTH);
        assert_eq!(days.len(), 3);
        let text = days.get(&d(2025, 12, 14)).unwrap();
        assert!(!text.contains("Next day") && !text.contains("harbour"));
        assert_eq!(excerpt(text).unwrap(), "A synthetic morning. Coffee at the corner. Evening Read for an hour");
    }

    #[test]
    fn excerpts_are_short_whole_characters_and_empty_days_have_none() {
        assert_eq!(excerpt("# 2025-12-14\n"), None);
        assert_eq!(excerpt("# 2025-12-14\n\n   \n"), None);
        let long = format!("# 2025-12-14\n\n{}", "é".repeat(500));
        let e = excerpt(&long).unwrap();
        assert_eq!(e.chars().count(), EXCERPT_CHARS + 1);
        assert!(e.ends_with('\u{2026}'));
        let exact = format!("# 2025-12-14\n\n{}", "a".repeat(EXCERPT_CHARS));
        assert!(!excerpt(&exact).unwrap().ends_with('\u{2026}'));
    }
}
