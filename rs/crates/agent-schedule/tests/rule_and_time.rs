//! The rule, and when it runs in a time zone: daylight saving, weekdays, month ends, the wording.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use agent_schedule::{
    count_per_day, describe, due_slot, local_iso, local_text, next_run, parse_zone, Cron,
    RuleError, Tz,
};

fn ms(iso: &str) -> i64 {
    chrono::DateTime::parse_from_rfc3339(iso)
        .unwrap()
        .timestamp_millis()
}

fn iso(ms: i64) -> String {
    chrono::DateTime::from_timestamp_millis(ms)
        .unwrap()
        .to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

fn tz(name: &str) -> Tz {
    parse_zone(name).unwrap()
}

fn next(rule: &str, zone: &str, after: &str) -> String {
    iso(next_run(&Cron::parse(rule).unwrap(), tz(zone), ms(after)).expect("a next run"))
}

#[test]
fn rules_are_read_strictly() {
    assert!(Cron::parse("0 8 * * 1-5").is_ok());
    assert!(Cron::parse("0 8 * * mon-fri").is_ok());
    assert!(Cron::parse("0 8 * * 7").unwrap().weekdays() == [0]);
    assert_eq!(
        Cron::parse("*/15 8-9 * * *"),
        Err(RuleError::GapTooShort { gap_minutes: 15 })
    );
    assert_eq!(Cron::parse("0 8 * *"), Err(RuleError::Fields(4)));
    assert!(matches!(
        Cron::parse("60 8 * * *"),
        Err(RuleError::Range { .. })
    ));
    assert!(matches!(
        Cron::parse("0 24 * * *"),
        Err(RuleError::Range { .. })
    ));
    assert!(matches!(
        Cron::parse("0 8 0 * *"),
        Err(RuleError::Range { .. })
    ));
    assert!(matches!(
        Cron::parse("0 8 * 13 *"),
        Err(RuleError::Range { .. })
    ));
    assert!(matches!(
        Cron::parse("a b c d e"),
        Err(RuleError::Field { .. })
    ));
    assert!(matches!(
        Cron::parse("*/0 * * * *"),
        Err(RuleError::Field { .. })
    ));
    assert!(matches!(
        Cron::parse("5-1 * * * *"),
        Err(RuleError::Field { .. })
    ));
    // At most 24 runs a day.
    assert_eq!(
        Cron::parse("* * * * *"),
        Err(RuleError::TooFrequent { per_day: 1440 })
    );
    assert_eq!(
        Cron::parse("*/5 * * * *"),
        Err(RuleError::TooFrequent { per_day: 288 })
    );
    assert!(Cron::parse("0 * * * *").is_ok());
    assert_eq!(
        Cron::parse("0,30 9-20 * * *"),
        Err(RuleError::GapTooShort { gap_minutes: 30 })
    );
    assert_eq!(
        Cron::parse("0,30 8-20 * * *"),
        Err(RuleError::TooFrequent { per_day: 26 })
    );
    // A day that never exists.
    assert_eq!(Cron::parse("0 8 31 2 *"), Err(RuleError::Never));
    assert!(Cron::parse("0 8 29 2 *").is_ok());
}

#[test]
fn day_of_month_or_weekday_when_both_are_set() {
    let rule = Cron::parse("0 9 15 * 1").unwrap();
    let d = |y, m, d| chrono::NaiveDate::from_ymd_opt(y, m, d).unwrap();
    assert!(rule.matches_date(d(2026, 12, 15))); // the 15th (a Tuesday)
    assert!(rule.matches_date(d(2026, 12, 21))); // a Monday
    assert!(!rule.matches_date(d(2026, 12, 22)));
}

#[test]
fn eight_stays_eight_local_through_the_clock_change() {
    // New York: EST (UTC-5) to EDT (UTC-4) on 2026-03-08.
    assert_eq!(
        next("0 8 * * *", "America/New_York", "2026-03-07T13:00:00Z"),
        "2026-03-08T12:00:00Z"
    );
    assert_eq!(
        next("0 8 * * *", "America/New_York", "2026-01-05T12:00:00Z"),
        "2026-01-05T13:00:00Z"
    );
    assert_eq!(
        next("0 8 * * *", "America/New_York", "2026-07-06T11:00:00Z"),
        "2026-07-06T12:00:00Z"
    );
    // Sydney: AEST to AEDT on 2026-10-04.
    assert_eq!(
        next("0 8 * * *", "Australia/Sydney", "2026-10-03T22:00:00Z"),
        "2026-10-04T21:00:00Z"
    );
    // A zone with no daylight saving.
    assert_eq!(
        next("0 8 * * *", "Asia/Kolkata", "2026-06-01T00:00:00Z"),
        "2026-06-01T02:30:00Z"
    );
    // A zone ahead of UTC: 08:00 on the 16th is still the 15th in UTC.
    assert_eq!(
        next("0 8 * * *", "Pacific/Auckland", "2026-12-15T18:30:00Z"),
        "2026-12-15T19:00:00Z"
    );
}

#[test]
fn a_time_that_does_not_exist_runs_at_the_first_minute_that_does() {
    // 02:30 on 2026-03-08 does not exist in New York; it runs at 03:00 EDT (07:00Z), the next day at 02:30 EDT.
    assert_eq!(
        next("30 2 * * *", "America/New_York", "2026-03-07T12:00:00Z"),
        "2026-03-08T07:00:00Z"
    );
    assert_eq!(
        next("30 2 * * *", "America/New_York", "2026-03-08T07:00:00Z"),
        "2026-03-09T06:30:00Z"
    );
    // London: 01:00 does not exist on 2026-03-29; 02:00 BST is 01:00Z.
    assert_eq!(
        next("0 1 * * *", "Europe/London", "2026-03-28T02:00:00Z"),
        "2026-03-29T01:00:00Z"
    );
}

#[test]
fn a_time_that_happens_twice_runs_once() {
    // 01:30 on 2026-11-01 happens twice in New York: 05:30Z (EDT) and 06:30Z (EST). Only the first counts.
    assert_eq!(
        next("30 1 * * *", "America/New_York", "2026-10-31T12:00:00Z"),
        "2026-11-01T05:30:00Z"
    );
    assert_eq!(
        next("30 1 * * *", "America/New_York", "2026-11-01T05:30:00Z"),
        "2026-11-02T06:30:00Z"
    );
    let rule = Cron::parse("30 1 * * *").unwrap();
    let z = tz("America/New_York");
    let first = due_slot(
        &rule,
        z,
        ms("2026-11-01T05:00:00Z"),
        ms("2026-11-01T05:45:00Z"),
    );
    assert_eq!(
        first.as_ref().map(|(at, _)| iso(*at)),
        Some("2026-11-01T05:30:00Z".to_owned())
    );
    // The repeated 01:30 (06:30Z) is not a second slot.
    assert!(due_slot(
        &rule,
        z,
        ms("2026-11-01T06:00:00Z"),
        ms("2026-11-01T06:45:00Z")
    )
    .is_none());
}

#[test]
fn weekdays_months_and_leap_days() {
    // Friday 09:00 New York, then the weekend is skipped.
    assert_eq!(
        next("0 8 * * 1-5", "America/New_York", "2026-12-18T14:00:00Z"),
        "2026-12-21T13:00:00Z"
    );
    // The 31st skips short months.
    assert_eq!(
        next("0 9 31 * *", "America/New_York", "2026-01-31T15:00:00Z"),
        "2026-03-31T13:00:00Z"
    );
    // A leap day waits for the next leap year.
    assert_eq!(
        next("0 0 29 2 *", "UTC", "2026-01-01T00:00:00Z"),
        "2028-02-29T00:00:00Z"
    );
    // Strictly after: the instant itself is not the next run.
    assert_eq!(
        next("0 8 * * *", "UTC", "2026-12-15T08:00:00Z"),
        "2026-12-16T08:00:00Z"
    );
}

#[test]
fn the_newest_due_slot_in_a_window_is_the_one_that_fires() {
    let rule = Cron::parse("0 8,9 * * *").unwrap();
    let z = tz("UTC");
    let (at, key) = due_slot(
        &rule,
        z,
        ms("2026-12-15T07:00:00Z"),
        ms("2026-12-15T09:30:00Z"),
    )
    .unwrap();
    assert_eq!(iso(at), "2026-12-15T09:00:00Z");
    assert_eq!(key, "2026-12-15:09:00");
    // Exclusive at the start, inclusive at the end.
    assert!(due_slot(
        &rule,
        z,
        ms("2026-12-15T08:00:00Z"),
        ms("2026-12-15T08:30:00Z")
    )
    .is_none());
    assert!(due_slot(
        &rule,
        z,
        ms("2026-12-15T07:30:00Z"),
        ms("2026-12-15T08:00:00Z")
    )
    .is_some());
    // A window across midnight in the schedule's own zone.
    let late = Cron::parse("30 23 * * *").unwrap();
    let ny = tz("America/New_York");
    assert!(due_slot(
        &late,
        ny,
        ms("2026-12-16T04:00:00Z"),
        ms("2026-12-16T04:45:00Z")
    )
    .is_some());
}

#[test]
fn next_run_is_worded_in_local_time() {
    let z = tz("America/New_York");
    let at = next_run(
        &Cron::parse("0 8 * * *").unwrap(),
        z,
        ms("2026-12-15T15:00:00Z"),
    )
    .unwrap();
    assert_eq!(local_text(z, at).unwrap(), "Wed 16 Dec 2026, 08:00 EST");
    assert_eq!(local_iso(z, at).unwrap(), "2026-12-16T08:00:00-05:00");
    let summer = ms("2026-07-04T00:00:00Z");
    let at = next_run(&Cron::parse("0 7 * * *").unwrap(), z, summer).unwrap();
    assert_eq!(local_text(z, at).unwrap(), "Sat 4 Jul 2026, 07:00 EDT");
}

#[test]
fn rules_are_described() {
    let d = |r: &str| describe(&Cron::parse(r).unwrap());
    assert_eq!(d("0 8 * * *"), "Every day at 08:00");
    assert_eq!(d("0 8 * * 1-5"), "Every weekday at 08:00");
    assert_eq!(d("30 9 * * 1"), "Every Monday at 09:30");
    assert_eq!(
        d("0 8 * * 1,3,5"),
        "Every Monday, Wednesday and Friday at 08:00"
    );
    assert_eq!(d("0 10 * * 0,6"), "Every weekend at 10:00");
    assert_eq!(d("0 9 15 * *"), "On the 15th of every month at 09:00");
    assert_eq!(
        d("0 9 1,21 * *"),
        "On the 1st and 21st of every month at 09:00"
    );
    assert_eq!(d("0 */2 * * *"), "Every 2 hours");
    assert_eq!(d("0 * * * *"), "Every hour");
    assert_eq!(d("0 8,17 * * 1-5"), "Every weekday at 08:00 and 17:00");
    assert_eq!(d("0 9 15 * 1"), "Rule 0 9 15 * 1");
}

#[test]
fn zones_are_iana_names() {
    assert!(parse_zone("America/New_York").is_some());
    assert!(parse_zone("UTC").is_some());
    assert!(parse_zone("Mars/Olympus").is_none());
    assert!(parse_zone("").is_none());
    assert!(parse_zone("EST5EDT").is_some());
}

/// Standard cron: `*/n` in a day field is a restriction, not "every day". When either day field starts with `*`
/// the other narrows it (both must hit); only when both are restricted does either one do.
#[test]
fn a_step_in_a_day_field_is_not_every_day() {
    let utc = parse_zone("UTC").unwrap();
    let at = |iso: &str| {
        chrono::DateTime::parse_from_rfc3339(iso)
            .unwrap()
            .timestamp_millis()
    };
    let next = |rule: &str, after: &str| {
        let ms = next_run(&Cron::parse(rule).unwrap(), utc, at(after)).unwrap();
        chrono::DateTime::from_timestamp_millis(ms)
            .unwrap()
            .to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
    };
    // Odd days of the month: after 09:00 on 1 Dec the next is 3 Dec.
    assert_eq!(
        next("0 8 */2 * *", "2026-12-01T09:00:00Z"),
        "2026-12-03T08:00:00Z"
    );
    // Sunday, Tuesday, Thursday, Saturday: after Tuesday 15 Dec 09:00 the next is Thursday 17 Dec.
    assert_eq!(
        next("0 8 * * */2", "2026-12-15T09:00:00Z"),
        "2026-12-17T08:00:00Z"
    );
    // A starred day of month narrowed by a weekday: odd days that are also Mondays (Monday 1 Feb 2027 has passed, the next is the 15th).
    assert_eq!(
        next("0 8 */2 * 1", "2027-02-01T09:00:00Z"),
        "2027-02-15T08:00:00Z"
    );
    // Both restricted: either one (the 15th, or any Friday).
    assert_eq!(
        next("0 8 15 * 5", "2026-12-08T09:00:00Z"),
        "2026-12-11T08:00:00Z"
    );
    assert_eq!(
        next("0 8 15 * 5", "2026-12-12T09:00:00Z"),
        "2026-12-15T08:00:00Z"
    );
    // The plain forms are as they were.
    assert_eq!(
        next("0 8 * * *", "2026-12-15T09:00:00Z"),
        "2026-12-16T08:00:00Z"
    );
    assert_eq!(
        next("0 8 * * 1-5", "2026-12-18T09:00:00Z"),
        "2026-12-21T08:00:00Z"
    );
    assert_eq!(
        next("0 8 31 * *", "2026-11-01T09:00:00Z"),
        "2026-12-31T08:00:00Z"
    );
    // And the rule is not described as every day.
    assert_ne!(
        describe(&Cron::parse("0 8 */2 * *").unwrap()),
        "Every day at 08:00"
    );
    assert_ne!(
        describe(&Cron::parse("0 8 * * */2").unwrap()),
        "Every day at 08:00"
    );
}

#[test]
fn minimum_gap_blocks_burst_and_midnight_wrap_rules() {
    // Burst rule from #3972: 24 runs/day packed into 08:00-08:23 (1-minute gap).
    let err = Cron::parse("0-23 8 * * *").unwrap_err();
    assert_eq!(err, RuleError::GapTooShort { gap_minutes: 1 });
    let msg = err.to_string();
    assert!(msg.contains("1 minute apart"), "{msg}");
    assert!(msg.contains("60 minutes"), "{msg}");
    assert!(msg.contains("0 * * * *"), "{msg}");

    // Half-hourly and 59-minute gaps are refused.
    assert_eq!(
        Cron::parse("0,30 * * * *"),
        Err(RuleError::TooFrequent { per_day: 48 })
    );
    assert_eq!(
        Cron::parse("0,30 8 * * *"),
        Err(RuleError::GapTooShort { gap_minutes: 30 })
    );
    assert_eq!(
        Cron::parse("0,59 8 * * *"),
        Err(RuleError::GapTooShort { gap_minutes: 59 })
    );
    // Midnight wrap-around burst (23:45 -> 00:15 is 30 min apart).
    assert_eq!(
        Cron::parse("15,45 0,23 * * *"),
        Err(RuleError::GapTooShort { gap_minutes: 30 })
    );

    // Valid hourly, exact 60-minute wrap-around, and daily rules remain allowed.
    for ok_rule in [
        "0 * * * *",
        "30 * * * *",
        "0 0,23 * * *",
        "30 0,23 * * *",
        "59 8,9 * * *",
        "0 */2 * * *",
        "0 8 * * *",
        "45 23 * * *",
        "15 0 * * *",
    ] {
        assert!(Cron::parse(ok_rule).is_ok(), "{ok_rule} should be allowed");
    }

    // Legacy daily count helper reports raw counts without enforcing frequency/gap caps.
    assert_eq!(count_per_day("0-23 8 * * *"), Some(24));
    assert_eq!(count_per_day("0,30 * * * *"), Some(48));
    assert_eq!(count_per_day("0 * * * *"), Some(24));
    assert_eq!(count_per_day("0 8 * * *"), Some(1));
    assert_eq!(count_per_day("bad"), None);
}
