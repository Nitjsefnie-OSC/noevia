//! The plain-language parser, as a table: what a phrase becomes, and which phrases are refused (and why).
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use agent_schedule::{parse_phrase, Kind, PhraseError};

/// (phrase, rule text, kind, task)
const OK: &[(&str, &str, Kind, Option<&str>)] = &[
    // The owner's own wordings.
    ("every weekday at 8", "0 8 * * 1-5", Kind::Task, None),
    ("brief me every day at 7am", "0 7 * * *", Kind::Brief, None),
    ("every Monday 9:30", "30 9 * * 1", Kind::Task, None),
    (
        "brief me every weekday at 8am",
        "0 8 * * 1-5",
        Kind::Brief,
        None,
    ),
    (
        "Every weekday at 8, brief me",
        "0 8 * * 1-5",
        Kind::Brief,
        None,
    ),
    // 12 and 24 hour clocks.
    ("every day at 18:45", "45 18 * * *", Kind::Task, None),
    ("daily at 7:15 am", "15 7 * * *", Kind::Task, None),
    ("every day at 7:15 a.m.", "15 7 * * *", Kind::Task, None),
    ("every day at 12am", "0 0 * * *", Kind::Task, None),
    ("every day at 12pm", "0 12 * * *", Kind::Task, None),
    ("every day at 12:30pm", "30 12 * * *", Kind::Task, None),
    ("every day at 0:15", "15 0 * * *", Kind::Task, None),
    ("every day at 7:00", "0 7 * * *", Kind::Task, None),
    ("every day at 11", "0 11 * * *", Kind::Task, None),
    ("every day at 12", "0 12 * * *", Kind::Task, None),
    ("every day at 17", "0 17 * * *", Kind::Task, None),
    ("every day at noon", "0 12 * * *", Kind::Task, None),
    ("every day at midnight", "0 0 * * *", Kind::Task, None),
    ("every day at 9 o'clock", "0 9 * * *", Kind::Task, None),
    ("At 8 every day", "0 8 * * *", Kind::Task, None),
    // Parts of the day settle a bare hour.
    ("every morning at 8", "0 8 * * *", Kind::Task, None),
    ("every evening at 7", "0 19 * * *", Kind::Task, None),
    ("every night at 10", "0 22 * * *", Kind::Task, None),
    (
        "every day at 5 in the afternoon",
        "0 17 * * *",
        Kind::Task,
        None,
    ),
    (
        "every day at 6 in the evening",
        "0 18 * * *",
        Kind::Task,
        None,
    ),
    (
        "every day at 8 in the morning",
        "0 8 * * *",
        Kind::Task,
        None,
    ),
    (
        "every weekday morning at 8:30",
        "30 8 * * 1-5",
        Kind::Task,
        None,
    ),
    ("every Monday morning at 7", "0 7 * * 1", Kind::Task, None),
    // Which days.
    (
        "every Monday, Wednesday and Friday at 8",
        "0 8 * * 1,3,5",
        Kind::Task,
        None,
    ),
    (
        "every mon, wed & fri at 8am",
        "0 8 * * 1,3,5",
        Kind::Task,
        None,
    ),
    ("every sat and sun at 11", "0 11 * * 0,6", Kind::Task, None),
    ("on weekends at 10am", "0 10 * * 0,6", Kind::Task, None),
    ("every weekend at 10am", "0 10 * * 0,6", Kind::Task, None),
    ("mondays at 9", "0 9 * * 1", Kind::Task, None),
    (
        "on Tuesdays and Thursdays at 4pm",
        "0 16 * * 2,4",
        Kind::Task,
        None,
    ),
    ("mon-fri at 8", "0 8 * * 1-5", Kind::Task, None),
    ("monday to friday at 8am", "0 8 * * 1-5", Kind::Task, None),
    ("on weekdays at 8", "0 8 * * 1-5", Kind::Task, None),
    ("every business day at 9am", "0 9 * * 1-5", Kind::Task, None),
    // Every few hours, and by the month.
    ("every 2 hours", "0 */2 * * *", Kind::Task, None),
    ("hourly", "0 */1 * * *", Kind::Task, None),
    ("every hour", "0 */1 * * *", Kind::Task, None),
    (
        "every month on the 15th at 9am",
        "0 9 15 * *",
        Kind::Task,
        None,
    ),
    ("monthly on the 1st at 8", "0 8 1 * *", Kind::Task, None),
    (
        "every month on the first at 8",
        "0 8 1 * *",
        Kind::Task,
        None,
    ),
    // The task is what is left.
    (
        "remind me to water the plants every day at 6pm",
        "0 18 * * *",
        Kind::Task,
        Some("remind me to water the plants"),
    ),
    (
        "Remind me every Friday at 4:30pm to send the report",
        "30 16 * * 5",
        Kind::Task,
        Some("Remind me to send the report"),
    ),
    (
        "summarise today's news every morning at 8",
        "0 8 * * *",
        Kind::Task,
        Some("summarise today's news"),
    ),
    (
        "give me a daily briefing every day at 7am",
        "0 7 * * *",
        Kind::Brief,
        None,
    ),
    // Expanded deterministic phrases (code-first A63 win #7).
    ("every weeknight at 9", "0 21 * * 1-5", Kind::Task, None),
    ("weeknights at 9pm", "0 21 * * 1-5", Kind::Task, None),
    ("nightly at 10", "0 22 * * *", Kind::Task, None),
    ("mornings at 8", "0 8 * * *", Kind::Task, None),
    ("afternoons at 2", "0 14 * * *", Kind::Task, None),
    ("evenings at 7", "0 19 * * *", Kind::Task, None),
    ("once a day at 8am", "0 8 * * *", Kind::Task, None),
    ("once per day at 9", "0 9 * * *", Kind::Task, None),
    ("once daily at 7:30", "30 7 * * *", Kind::Task, None),
    ("each and every day at 8am", "0 8 * * *", Kind::Task, None),
    ("7 days a week at 8", "0 8 * * *", Kind::Task, None),
    ("all week long at 9am", "0 9 * * *", Kind::Task, None),
    ("every day of the week at 10", "0 10 * * *", Kind::Task, None),
    ("weekly on Monday at 9am", "0 9 * * 1", Kind::Task, None),
    (
        "weekly on Mondays and Thursdays at 10",
        "0 10 * * 1,4",
        Kind::Task,
        None,
    ),
    (
        "once a week on Tuesday at 8am",
        "0 8 * * 2",
        Kind::Task,
        None,
    ),
    (
        "once per week on Friday at 4pm",
        "0 16 * * 5",
        Kind::Task,
        None,
    ),
    (
        "every week on mon, wed and fri at 8am",
        "0 8 * * 1,3,5",
        Kind::Task,
        None,
    ),
    ("every mon-thu at 9", "0 9 * * 1,2,3,4", Kind::Task, None),
    (
        "every monday to wednesday at 9",
        "0 9 * * 1,2,3",
        Kind::Task,
        None,
    ),
    (
        "tuesday through thursday at 8:30",
        "30 8 * * 2,3,4",
        Kind::Task,
        None,
    ),
    ("every fri-mon at 9", "0 9 * * 0,1,5,6", Kind::Task, None),
    ("every other hour", "0 */2 * * *", Kind::Task, None),
    ("every two hours", "0 */2 * * *", Kind::Task, None),
    ("every three hours", "0 */3 * * *", Kind::Task, None),
    ("every four hours", "0 */4 * * *", Kind::Task, None),
    ("every six hours", "0 */6 * * *", Kind::Task, None),
    ("every eight hours", "0 */8 * * *", Kind::Task, None),
    ("every twelve hours", "0 */12 * * *", Kind::Task, None),
    ("every couple of hours", "0 */2 * * *", Kind::Task, None),
    ("once an hour", "0 */1 * * *", Kind::Task, None),
    ("top of every hour", "0 */1 * * *", Kind::Task, None),
    ("bottom of every hour", "30 */1 * * *", Kind::Task, None),
    ("every hour on the hour", "0 */1 * * *", Kind::Task, None),
    (
        "every hour on the half hour",
        "30 */1 * * *",
        Kind::Task,
        None,
    ),
    ("hourly at :15", "15 */1 * * *", Kind::Task, None),
    ("every 2 hours at :30", "30 */2 * * *", Kind::Task, None),
    (
        "on the 15th of every month at 9am",
        "0 9 15 * *",
        Kind::Task,
        None,
    ),
    (
        "on the 1st and 15th of each month at 8:30",
        "30 8 1,15 * *",
        Kind::Task,
        None,
    ),
    (
        "every month on the 1st and 15th at 9am",
        "0 9 1,15 * *",
        Kind::Task,
        None,
    ),
    (
        "monthly on the 1st, 10th and 20th at 8",
        "0 8 1,10,20 * *",
        Kind::Task,
        None,
    ),
    (
        "once a month on the 1st at 9am",
        "0 9 1 * *",
        Kind::Task,
        None,
    ),
    ("1st of every month at 9am", "0 9 1 * *", Kind::Task, None),
    (
        "first day of every month at 9am",
        "0 9 1 * *",
        Kind::Task,
        None,
    ),
    (
        "every month on day 15 at 9am",
        "0 9 15 * *",
        Kind::Task,
        None,
    ),
    (
        "every month remind me to pay rent on the 15th at 9am",
        "0 9 15 * *",
        Kind::Task,
        Some("remind me to pay rent"),
    ),
    ("every day at half past 8", "30 8 * * *", Kind::Task, None),
    (
        "every weekday at half past 7am",
        "30 7 * * 1-5",
        Kind::Task,
        None,
    ),
    ("every day at half past 6pm", "30 18 * * *", Kind::Task, None),
    ("every day at quarter past 9", "15 9 * * *", Kind::Task, None),
    (
        "every day at quarter after 8am",
        "15 8 * * *",
        Kind::Task,
        None,
    ),
    ("every day at quarter to 9", "45 8 * * *", Kind::Task, None),
    ("every day at quarter to noon", "45 11 * * *", Kind::Task, None),
    ("every day at quarter to 12pm", "45 11 * * *", Kind::Task, None),
    ("every day at quarter to 12am", "45 23 * * *", Kind::Task, None),
    ("every day at quarter to 1pm", "45 12 * * *", Kind::Task, None),
    ("every day at quarter to 1am", "45 0 * * *", Kind::Task, None),
    ("every day at quarter to 6pm", "45 17 * * *", Kind::Task, None),
    ("every day at quarter to midnight", "45 23 * * *", Kind::Task, None),
    ("every day at eight", "0 8 * * *", Kind::Task, None),
    (
        "every weekday at nine thirty",
        "30 9 * * 1-5",
        Kind::Task,
        None,
    ),
    ("every day at six pm", "0 18 * * *", Kind::Task, None),
    ("every day at twelve thirty pm", "30 12 * * *", Kind::Task, None),
    (
        "every day at eight forty-five am",
        "45 8 * * *",
        Kind::Task,
        None,
    ),
    ("every day at 0830", "30 8 * * *", Kind::Task, None),
    ("every weekday at 1730", "30 17 * * 1-5", Kind::Task, None),
    (
        "every hour on the hour check uptime",
        "0 */1 * * *",
        Kind::Task,
        Some("check uptime"),
    ),
    (
        "weekly on Monday at 9am check server logs",
        "0 9 * * 1",
        Kind::Task,
        Some("check server logs"),
    ),
    (
        "every day at half past 8 send me a daily briefing",
        "30 8 * * *",
        Kind::Brief,
        None,
    ),
    // Review regression cases (NEON review of #4897).
    (
        "every 2 hours check if pills were taken twice a day",
        "0 */2 * * *",
        Kind::Task,
        Some("check if pills were taken twice a day"),
    ),
    (
        "every day at 8am check if pills were taken twice daily",
        "0 8 * * *",
        Kind::Task,
        Some("check if pills were taken twice daily"),
    ),
    (
        "monthly on the 1st, 10th, and 20th at 8",
        "0 8 1,10,20 * *",
        Kind::Task,
        None,
    ),
    (
        "on the 1st, 10th, and 20th of every month at 8",
        "0 8 1,10,20 * *",
        Kind::Task,
        None,
    ),
    ("every  other  hour", "0 */2 * * *", Kind::Task, None),
    (
        "every day at 8am look at two reports",
        "0 8 * * *",
        Kind::Task,
        Some("look at two reports"),
    ),
    (
        "hourly look at one chart",
        "0 */1 * * *",
        Kind::Task,
        Some("look at one chart"),
    ),
    (
        "every day at 8am look at 2026 roadmap",
        "0 8 * * *",
        Kind::Task,
        Some("look at 2026 roadmap"),
    ),
    (
        "hourly look at 2026 metrics",
        "0 */1 * * *",
        Kind::Task,
        Some("look at 2026 metrics"),
    ),
    ("every day at 2026 hrs", "26 20 * * *", Kind::Task, None),
    (
        "every day at 0830 hrtest",
        "30 8 * * *",
        Kind::Task,
        Some("hrtest"),
    ),
    (
        "every day at 8am send half to one person",
        "0 8 * * *",
        Kind::Task,
        Some("send half to one person"),
    ),
    (
        "every Friday at 5pm summarize what I worked on all week",
        "0 17 * * 5",
        Kind::Task,
        Some("summarize what I worked on all week"),
    ),
    (
        "every weekday at 9am check the nightly build",
        "0 9 * * 1-5",
        Kind::Task,
        Some("check the nightly build"),
    ),
    (
        "every day at 8am check the nightly build",
        "0 8 * * *",
        Kind::Task,
        Some("check the nightly build"),
    ),
    (
        "every Friday at 5pm export Mon to Thu logs",
        "0 17 * * 5",
        Kind::Task,
        Some("export Mon to Thu logs"),
    ),
    ("weekly on mon-fri at 8", "0 8 * * 1-5", Kind::Task, None),
    (
        "once a week on mon-fri at 8",
        "0 8 * * 1-5",
        Kind::Task,
        None,
    ),
    (
        "on mon-fri at 8 check mail",
        "0 8 * * 1-5",
        Kind::Task,
        Some("check mail"),
    ),
    (
        "every week on mon-thu at 9 check logs",
        "0 9 * * 1,2,3,4",
        Kind::Task,
        Some("check logs"),
    ),
    (
        "every day at half past 7 a.m.",
        "30 7 * * *",
        Kind::Task,
        None,
    ),
    (
        "every day at half past 7 a.m. check mail",
        "30 7 * * *",
        Kind::Task,
        Some("check mail"),
    ),
    (
        "every hour on the hourglass",
        "0 */1 * * *",
        Kind::Task,
        Some("on the hourglass"),
    ),
    (
        "hourly at :150",
        "0 */1 * * *",
        Kind::Task,
        Some("at :150"),
    ),
    (
        "every month review the 2nd floor cameras on the 15th at 9am",
        "0 9 15 * *",
        Kind::Task,
        Some("review the 2nd floor cameras"),
    ),
    // Round 2 review regression cases (NEON R2 review of #4897).
    ("weekly mon-fri at 8", "0 8 * * 1-5", Kind::Task, None),
    (
        "every week mon-thu at 9",
        "0 9 * * 1,2,3,4",
        Kind::Task,
        None,
    ),
    (
        "weekly monday to friday at 8am",
        "0 8 * * 1-5",
        Kind::Task,
        None,
    ),
    ("mondays-fridays at 8", "0 8 * * 1-5", Kind::Task, None),
    ("mondays to fridays at 8", "0 8 * * 1-5", Kind::Task, None),
    (
        "tuesdays through thursdays at 8:30",
        "30 8 * * 2,3,4",
        Kind::Task,
        None,
    ),
    ("mondays-friday at 8", "0 8 * * 1-5", Kind::Task, None),
    ("monday-fridays at 8", "0 8 * * 1-5", Kind::Task, None),
    (
        "fridays at 5pm export Mon to Thu logs",
        "0 17 * * 5",
        Kind::Task,
        Some("export Mon to Thu logs"),
    ),
    (
        "every weekday at 1730 check at two locations",
        "30 17 * * 1-5",
        Kind::Task,
        Some("check at two locations"),
    ),
    (
        "every month check on the 2nd floor cameras on the 15th at 9am",
        "0 9 15 * *",
        Kind::Task,
        Some("check on the 2nd floor cameras"),
    ),
    // A bare rule passes through.
    ("0 8 * * 1-5", "0 8 * * 1-5", Kind::Task, None),
    ("0 9-17 * * mon-fri", "0 9-17 * * mon-fri", Kind::Task, None),
];

#[test]
fn phrases_become_rules() {
    for (phrase, rule, kind, task) in OK {
        let got =
            parse_phrase(phrase).unwrap_or_else(|e| panic!("{phrase:?} should parse, got {e:?}"));
        assert_eq!(got.rule.as_str(), *rule, "rule of {phrase:?}");
        assert_eq!(got.kind, *kind, "kind of {phrase:?}");
        assert_eq!(got.task.as_deref(), *task, "task of {phrase:?}");
    }
}

#[test]
fn case_and_spacing_do_not_matter() {
    let a = parse_phrase("EVERY   WEEKDAY   AT   8AM").unwrap();
    let b = parse_phrase("every weekday at 8am").unwrap();
    assert_eq!(a.rule, b.rule);
}

fn refusal(phrase: &str) -> PhraseError {
    match parse_phrase(phrase) {
        Ok(p) => panic!("{phrase:?} must be refused, got rule {:?}", p.rule.as_str()),
        Err(e) => e,
    }
}

/// Ambiguous phrases are refused with the wordings that would settle them.
#[test]
fn ambiguous_phrases_are_refused_with_suggestions() {
    for (phrase, wants) in [
        ("every day at 6", vec!["at 6am", "at 6pm"]),
        ("every weekday at 5", vec!["at 5am", "at 5pm"]),
        ("every day at 5:30", vec!["at 5am", "at 5pm"]),
        ("every Monday at 3", vec!["at 3am", "at 3pm"]),
        ("every day at 12 in the morning", vec!["at 12am", "at 12pm"]),
        ("every day at half past 6", vec!["at 6am", "at 6pm"]),
        ("every day at quarter to 6", vec!["at 6am", "at 6pm"]),
        ("every day at five", vec!["at 5am", "at 5pm"]),
        ("every few hours", vec!["every 2 hours", "every 4 hours"]),
        ("twice a day", vec!["every 12 hours", "every day at 9am"]),
        ("three times daily", vec!["every 8 hours"]),
        ("every week", vec!["every Monday at 9am"]),
    ] {
        let e = refusal(phrase);
        assert_eq!(e.code(), "ambiguous", "{phrase:?}");
        let got = e.suggestions();
        for w in wants {
            assert!(
                got.iter().any(|s| s == w),
                "{phrase:?} should suggest {w:?}, got {got:?}"
            );
        }
    }
    // No time, no frequency, a lone day or date, two of either.
    for phrase in [
        "every morning",
        "every weekday",
        "every day",
        "every month at 9",
        "at 8",
        "brief me at 8am",
        "on Friday at 5pm",
        "Friday at 5pm",
        "on the 15th at 9",
        "every weekday and every saturday at 8",
        "every morning at 8 in the evening",
    ] {
        assert_eq!(refusal(phrase).code(), "ambiguous", "{phrase:?}");
    }
}

#[test]
fn unsupported_phrases_are_refused_and_say_so() {
    for phrase in [
        "tomorrow at 9",
        "tonight at 8pm",
        "in 2 hours",
        "next monday at 9am",
        "once on 12/25 at 9",
        "every other day at 8",
        "every 2 days at 8",
        "every 3 weeks at 9am",
        "biweekly at 9am",
        "every 90 minutes",
        "every 5 hours",
        "every five hours",
        "every 2 hours at 8",
        "every other hour at 8",
        "every month on the 32nd at 9am",
        "hourly at :75",
        "twice daily at 8am",
        "three times daily at 9am",
        "every other day check every other hour",
        "every day except Sunday at 8",
        "every first monday at 9am",
        "every day at 8 and 17:00",
        "every day at 25:00",
        "every day at 8:75",
        "every day at 13pm",
        "every day at 0pm",
        "99 8 * * *",
    ] {
        assert_eq!(refusal(phrase).code(), "unsupported", "{phrase:?}");
    }
}

#[test]
fn too_frequent_is_refused() {
    for phrase in [
        "every 5 minutes",
        "every minute",
        "*/5 * * * *",
        "every 10 seconds",
        "every half hour",
        "half-hourly",
        "twice an hour",
        "every quarter hour",
        "every other hour and every 5 minutes",
    ] {
        let e = refusal(phrase);
        assert_eq!(e.code(), "too_frequent", "{phrase:?}");
        assert!(
            e.message().contains("24") || e.message().contains("60"),
            "{}",
            e.message()
        );
    }
}

#[test]
fn nothing_to_read_is_refused() {
    assert_eq!(refusal("").code(), "empty");
    assert_eq!(refusal("   ").code(), "empty");
    assert_eq!(refusal("hello there").code(), "unparsed");
    assert_eq!(refusal("what is the weather like").code(), "unparsed");
    assert_eq!(refusal(&"every day at 8 ".repeat(60)).code(), "too_long");
}

/// Words that sound like days or times inside a task are not schedule words.
#[test]
fn task_words_are_left_alone() {
    let p = parse_phrase("every day at 8 tell me how the sunrise looks").unwrap();
    assert_eq!(p.rule.as_str(), "0 8 * * *");
    assert_eq!(p.task.as_deref(), Some("tell me how the sunrise looks"));
    let p = parse_phrase("every day at 9 check the top 10 stories").unwrap();
    assert_eq!(p.rule.as_str(), "0 9 * * *");
    assert_eq!(p.task.as_deref(), Some("check the top 10 stories"));
    let p = parse_phrase("every day at 8 review the first report").unwrap();
    assert_eq!(p.rule.as_str(), "0 8 * * *");
    assert_eq!(p.task.as_deref(), Some("review the first report"));
    let p = parse_phrase("every month at 9 check the first report").unwrap_err();
    assert_eq!(p.code(), "ambiguous");
    let p = parse_phrase("every month at 9am check on the first server").unwrap_err();
    assert_eq!(p.code(), "ambiguous");
    let p = parse_phrase("monthly at 9am review day 14 metrics").unwrap_err();
    assert_eq!(p.code(), "ambiguous");
    let p = parse_phrase("every day look at two reports").unwrap_err();
    assert_eq!(p.code(), "ambiguous");
    let p = parse_phrase("every day at 1945").unwrap_err();
    assert_eq!(p.code(), "ambiguous");
    let p = parse_phrase("suntomon at 9").unwrap_err();
    assert_eq!(p.code(), "ambiguous");
    let p = parse_phrase("every month at 9am check on the first and second servers").unwrap_err();
    assert_eq!(p.code(), "ambiguous");
    let p = parse_phrase("every day at 8 summarise quiet evenings").unwrap();
    assert_eq!(p.rule.as_str(), "0 8 * * *");
    assert_eq!(p.task.as_deref(), Some("summarise quiet evenings"));
    let p = parse_phrase("every day at 8 check bug 1234").unwrap();
    assert_eq!(p.rule.as_str(), "0 8 * * *");
    assert_eq!(p.task.as_deref(), Some("check bug 1234"));
}

#[test]
fn burst_and_short_gap_rules_are_refused_with_suggestions() {
    for phrase in [
        "0-23 8 * * *",
        "0,30 8 * * *",
        "15,45 0,23 * * *",
        "0,30 * * * *",
        "*/30 9-17 * * mon-fri",
    ] {
        let e = refusal(phrase);
        assert_eq!(e.code(), "too_frequent", "{phrase:?}");
        assert!(!e.suggestions().is_empty(), "{phrase:?}: {e:?}");
        assert!(
            e.message().contains("60") || e.message().contains("24"),
            "{phrase:?}: {}",
            e.message()
        );
    }
}
