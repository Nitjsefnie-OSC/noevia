//! The schedules store: taking over the old briefing row, the rules of a schedule, firing and the old API's bridge.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

use super::*;
use serde_json::json;

fn ms(iso: &str) -> i64 {
    chrono::DateTime::parse_from_rfc3339(iso)
        .unwrap()
        .timestamp_millis()
}

const NOW: i64 = 1_800_000_000_000; // 2027-01-15T08:00:00Z

fn legacy_file(dir: &Path, rows: Value) {
    std::fs::write(dir.join(LEGACY_FILE), serde_json::to_vec(&rows).unwrap()).unwrap();
}

fn brief_of(dir: &Path, user: &str) -> Option<Schedule> {
    list(dir, user, NOW)
        .unwrap()
        .into_iter()
        .find(|s| s.id == BRIEF_ID)
}

fn input(rule: &str, tz: &str, prompt: &str) -> Input {
    Input {
        kind: Kind::Task,
        title: None,
        prompt: Some(prompt.to_owned()),
        rule: rule.to_owned(),
        timezone: tz.to_owned(),
        enabled: true,
        origin: "api",
    }
}

// ── the old briefing row, taken over ─────────────────────────────────────────────────────────────────────────

/// The old form said "Hour (UTC)" and saved the browser's zone. The row keeps running where it ran (the stored zone),
/// and says so.
#[test]
fn an_old_row_becomes_the_brief_at_the_same_local_time_with_a_note() {
    let d = tempfile::tempdir().unwrap();
    legacy_file(
        d.path(),
        json!({"u1": {"enabled": true, "hour": 8, "minute": 15, "days": [1,2,3,4,5], "timezone": "America/New_York"}}),
    );
    let b = brief_of(d.path(), "u1").expect("the brief is there");
    assert_eq!(b.kind, "brief");
    assert_eq!(b.rule, "15 8 * * 1-5");
    assert_eq!(b.timezone, "America/New_York");
    assert!(b.enabled);
    assert_eq!(b.origin, "migrated_briefing");
    let note = b.note.expect("a non-UTC row says what the old label hid");
    assert!(
        note.contains("08:15") && note.contains("America/New_York") && note.contains("UTC"),
        "{note}"
    );
    let v = view(
        &brief_of(d.path(), "u1").unwrap(),
        ms("2026-12-15T15:00:00Z"),
    );
    assert_eq!(v["description"], "Every weekday at 08:15");
    assert_eq!(v["nextRun"], "Wed 16 Dec 2026, 08:15 EST");
    assert_eq!(v["nextRunLocal"], "2026-12-16T08:15:00-05:00");
}

#[test]
fn an_old_utc_row_needs_no_note_and_all_days_is_every_day() {
    let d = tempfile::tempdir().unwrap();
    legacy_file(
        d.path(),
        json!({"u1": {"enabled": true, "hour": 7, "minute": 0, "days": [0,1,2,3,4,5,6], "timezone": "UTC"},
               "u2": {"enabled": false, "hour": 9, "minute": 30, "timezone": "Europe/London"}}),
    );
    let b = brief_of(d.path(), "u1").unwrap();
    assert_eq!((b.rule.as_str(), b.note), ("0 7 * * *", None));
    // No `days` is every day (the old reader's default); a paused row stays paused.
    let b2 = brief_of(d.path(), "u2").unwrap();
    assert_eq!(b2.rule, "30 9 * * *");
    assert!(!b2.enabled);
}

/// A row the old scheduler could not run is taken over paused, with why.
#[test]
fn an_old_row_that_never_ran_is_taken_over_paused_and_says_why() {
    let d = tempfile::tempdir().unwrap();
    legacy_file(
        d.path(),
        json!({
            "bad_zone": {"enabled": true, "hour": 8, "minute": 0, "days": [1], "timezone": "Mars/Olympus"},
            "bad_hour": {"enabled": true, "hour": 99, "minute": 0, "days": [1], "timezone": "UTC"},
            "no_days": {"enabled": true, "hour": 8, "minute": 0, "days": [], "timezone": "UTC"},
            "no_zone": {"enabled": true, "hour": 8, "minute": 0, "days": [1]},
            "junk": "not a row",
        }),
    );
    for (user, why) in [
        ("bad_zone", "time zone"),
        ("bad_hour", "not a time of day"),
        ("no_days", "no days"),
        ("no_zone", "incomplete"),
        ("junk", "incomplete"),
    ] {
        let b = brief_of(d.path(), user).unwrap_or_else(|| panic!("{user} is taken over"));
        assert!(!b.enabled, "{user} never ran, so it is paused");
        let note = b.note.clone().unwrap_or_default();
        assert!(
            note.contains(why) && note.contains("paused"),
            "{user}: {note}"
        );
        // It is a valid schedule a person can fix and turn on.
        assert!(
            Cron::parse(&b.rule).is_ok() && sch::parse_zone(&b.timezone).is_some(),
            "{user}: {b:?}"
        );
    }
}

/// The old reader parsed the whole file at once: one incomplete row made it read NO row, so nobody's brief ran.
/// Every complete row is taken over whatever the others are.
#[test]
fn one_broken_old_row_does_not_take_the_others_with_it() {
    let d = tempfile::tempdir().unwrap();
    legacy_file(
        d.path(),
        json!({"good": {"enabled": true, "hour": 6, "minute": 45, "days": [1,3], "timezone": "UTC"},
               "broken": {"hour": 8}}),
    );
    let g = brief_of(d.path(), "good").unwrap();
    assert!(g.enabled);
    assert_eq!(g.rule, "45 6 * * 1,3");
    assert!(!brief_of(d.path(), "broken").unwrap().enabled);
}

#[test]
fn a_row_is_taken_over_once_and_a_deleted_brief_stays_deleted() {
    let d = tempfile::tempdir().unwrap();
    legacy_file(
        d.path(),
        json!({"u1": {"enabled": true, "hour": 8, "minute": 0, "days": [1], "timezone": "UTC"}}),
    );
    assert!(brief_of(d.path(), "u1").is_some());
    delete(d.path(), "u1", BRIEF_ID, NOW).unwrap();
    assert!(
        brief_of(d.path(), "u1").is_none(),
        "the old file still has the row; it must not come back"
    );
    // And the old file no longer runs it for an older build.
    let (old, _) = legacy_get(d.path(), "u1", NOW).unwrap();
    assert_eq!(old, BriefingSchedule::default());
    let raw: Value =
        serde_json::from_slice(&std::fs::read(d.path().join(LEGACY_FILE)).unwrap()).unwrap();
    assert_eq!(raw["u1"]["enabled"], false);
}

#[test]
fn the_old_api_reads_and_edits_the_brief_and_keeps_the_old_file_for_an_older_build() {
    let d = tempfile::tempdir().unwrap();
    let (none, saved) = legacy_get(d.path(), "u1", NOW).unwrap();
    assert_eq!(
        (none, saved),
        (BriefingSchedule::default(), false),
        "nothing saved reads as the defaults, marked unsaved"
    );
    let patch: Map<String, Value> = serde_json::from_value(
        json!({"hour": 7, "minute": 30, "days": [1,3,5], "timezone": "America/New_York", "timezoneExplicit": true}),
    )
    .unwrap();
    let next = legacy_put(d.path(), "u1", &patch, NOW).unwrap().unwrap();
    assert_eq!(
        (next.hour, next.minute, next.days.clone()),
        (7, 30, vec![1, 3, 5])
    );
    let (read, saved) = legacy_get(d.path(), "u1", NOW).unwrap();
    assert_eq!((read, saved), (next.clone(), true));
    let b = brief_of(d.path(), "u1").unwrap();
    assert_eq!(
        (b.rule.as_str(), b.timezone.as_str()),
        ("30 7 * * 1,3,5", "America/New_York")
    );
    let raw: Value =
        serde_json::from_slice(&std::fs::read(d.path().join(LEGACY_FILE)).unwrap()).unwrap();
    assert_eq!(raw["u1"]["hour"], 7);
    // A bad patch changes nothing.
    let bad: Map<String, Value> = serde_json::from_value(json!({"hour": 24})).unwrap();
    assert!(legacy_put(d.path(), "u1", &bad, NOW).unwrap().is_err());
    assert_eq!(brief_of(d.path(), "u1").unwrap().rule, "30 7 * * 1,3,5");
    // No days: kept, paused (the old file let it be saved and it never ran).
    let none_days: Map<String, Value> = serde_json::from_value(json!({"days": []})).unwrap();
    legacy_put(d.path(), "u1", &none_days, NOW)
        .unwrap()
        .unwrap();
    assert!(!brief_of(d.path(), "u1").unwrap().enabled);
}

#[test]
fn the_old_patch_rules_are_unchanged() {
    let def = BriefingSchedule::default();
    for bad_json in [
        json!({ "hour": 24 }),
        json!({ "minute": 60 }),
        json!({ "days": [7] }),
        json!({ "timezone": "" }),
        json!({ "timezone": "Mars/Olympus" }),
        json!({ "unknown": 1 }),
    ] {
        let map: Map<String, Value> = serde_json::from_value(bad_json.clone()).unwrap();
        assert!(
            parse_briefing_schedule_patch(&def, &map).is_err(),
            "expected err for {bad_json}"
        );
    }
}

// ── the schedules ─────────────────────────────────────────────────────────────────────────────────────────────

#[test]
fn schedules_are_made_listed_edited_paused_and_deleted() {
    let d = tempfile::tempdir().unwrap();
    let made = create(
        d.path(),
        "u1",
        &input("0 8 * * 1-5", "America/New_York", "Summarise my inbox"),
        NOW,
    )
    .unwrap();
    assert!(
        made.id.starts_with('s') && made.id.len() == 13,
        "{}",
        made.id
    );
    assert_eq!(
        (made.kind.as_str(), made.title.as_str()),
        ("task", "Summarise my inbox")
    );
    assert_eq!(list(d.path(), "u1", NOW).unwrap().len(), 1);
    assert!(
        list(d.path(), "u2", NOW).unwrap().is_empty(),
        "one person's schedules are not another's"
    );
    assert_eq!(get(d.path(), "u2", &made.id, NOW), Err(Problem::NotFound));

    let edited = update(
        d.path(),
        "u1",
        &made.id,
        &Patch {
            rule: Some("30 9 * * 1".into()),
            timezone: Some("Europe/London".into()),
            title: Some("Monday inbox".into()),
            ..Patch::default()
        },
        NOW,
    )
    .unwrap();
    assert_eq!(
        (
            edited.rule.as_str(),
            edited.timezone.as_str(),
            edited.title.as_str()
        ),
        ("30 9 * * 1", "Europe/London", "Monday inbox")
    );

    let paused = update(
        d.path(),
        "u1",
        &made.id,
        &Patch {
            enabled: Some(false),
            ..Patch::default()
        },
        NOW,
    )
    .unwrap();
    assert!(!paused.enabled);
    let v = view(&paused, NOW);
    assert_eq!(
        (v["nextRunAt"].clone(), v["nextRun"].clone()),
        (Value::Null, Value::Null),
        "a paused schedule has no next run"
    );

    delete(d.path(), "u1", &made.id, NOW).unwrap();
    assert_eq!(
        delete(d.path(), "u1", &made.id, NOW),
        Err(Problem::NotFound)
    );
    assert!(list(d.path(), "u1", NOW).unwrap().is_empty());
}

#[test]
fn a_schedule_is_checked_before_it_is_saved() {
    let d = tempfile::tempdir().unwrap();
    let code = |i: Input| match create(d.path(), "u1", &i, NOW) {
        Err(Problem::Invalid { code, .. } | Problem::Conflict { code, .. }) => code,
        other => panic!("expected a refusal, got {other:?}"),
    };
    assert_eq!(
        code(input("0 8 * * *", "Mars/Olympus", "x")),
        "bad_timezone"
    );
    assert_eq!(code(input("0 8 * * *", "", "x")), "bad_timezone");
    assert_eq!(code(input("not a rule", "UTC", "x")), "bad_rule");
    assert_eq!(code(input("* * * * *", "UTC", "x")), "bad_rule");
    assert_eq!(code(input("0 8 31 2 *", "UTC", "x")), "bad_rule");
    assert_eq!(code(input("0 8 * * *", "UTC", "   ")), "bad_prompt");
    assert_eq!(
        code(input("0 8 * * *", "UTC", &"x".repeat(MAX_PROMPT + 1))),
        "bad_prompt"
    );
    let mut i = input("0 8 * * *", "UTC", "x");
    i.title = Some(String::new());
    assert_eq!(code(i), "bad_title");
    assert!(
        list(d.path(), "u1", NOW).unwrap().is_empty(),
        "nothing was saved"
    );
}

#[test]
fn there_is_one_brief_and_a_limit_on_the_rest() {
    let d = tempfile::tempdir().unwrap();
    let mut brief = input("0 7 * * *", "UTC", "");
    brief.kind = Kind::Brief;
    brief.prompt = None;
    let made = create(d.path(), "u1", &brief, NOW).unwrap();
    assert_eq!(
        (made.id.as_str(), made.title.as_str(), made.prompt.as_str()),
        (BRIEF_ID, "Daily brief", "")
    );
    assert!(matches!(
        create(d.path(), "u1", &brief, NOW),
        Err(Problem::Conflict {
            code: "brief_exists",
            ..
        })
    ));
    for n in 0..MAX_PER_USER - 1 {
        create(
            d.path(),
            "u1",
            &input("0 8 * * *", "UTC", &format!("task {n}")),
            NOW,
        )
        .unwrap();
    }
    assert!(matches!(
        create(d.path(), "u1", &input("0 8 * * *", "UTC", "one more"), NOW),
        Err(Problem::Conflict { code: "limit", .. })
    ));
    // The brief has no task text to edit.
    assert!(matches!(
        update(
            d.path(),
            "u1",
            BRIEF_ID,
            &Patch {
                prompt: Some("x".into()),
                ..Patch::default()
            },
            NOW
        ),
        Err(Problem::Invalid {
            code: "bad_prompt",
            ..
        })
    ));
}

#[test]
fn an_unreadable_store_is_an_error_and_is_left_alone() {
    let d = tempfile::tempdir().unwrap();
    std::fs::write(d.path().join(FILE), b"{not json").unwrap();
    assert_eq!(list(d.path(), "u1", NOW), Err(Problem::Store));
    assert_eq!(
        create(d.path(), "u1", &input("0 8 * * *", "UTC", "x"), NOW),
        Err(Problem::Store)
    );
    assert_eq!(
        std::fs::read(d.path().join(FILE)).unwrap(),
        b"{not json",
        "never overwritten"
    );
    let mut fired = HashMap::new();
    assert!(tick_since(d.path(), NOW - 60_000, NOW, &mut fired, |_| false).is_empty());
}

// ── firing ───────────────────────────────────────────────────────────────────────────────────────────────────

#[test]
fn a_task_schedule_fires_in_its_own_zone_with_its_text_and_only_once() {
    let d = tempfile::tempdir().unwrap();
    let made = create(
        d.path(),
        "u1",
        &input("0 8 * * 1-5", "America/New_York", "Summarise my inbox"),
        NOW,
    )
    .unwrap();
    let mut fired = HashMap::new();
    let tick = |from: &str, to: &str, fired: &mut HashMap<String, String>| {
        tick_since(d.path(), ms(from), ms(to), fired, |_| false)
    };
    // Winter weekday: 08:00 EST is 13:00Z. Not at 08:00Z.
    assert!(tick("2026-12-15T07:59:00Z", "2026-12-15T08:01:00Z", &mut fired).is_empty());
    let due = tick("2026-12-15T12:59:00Z", "2026-12-15T13:01:00Z", &mut fired);
    assert_eq!(
        due,
        vec![Due {
            user: "u1".into(),
            id: made.id.clone(),
            kind: "task".into(),
            title: "Summarise my inbox".into(),
            prompt: "Summarise my inbox".into(),
            timezone: "America/New_York".into(),
            channel: None,
            channel_id: None,
            due_at_ms: ms("2026-12-15T13:00:00Z"),
            slot: "2026-12-15:08:00".into(),
        }]
    );
    assert!(
        tick("2026-12-15T13:00:30Z", "2026-12-15T13:02:00Z", &mut fired).is_empty(),
        "the same slot does not fire twice"
    );
    // Summer: 08:00 EDT is 12:00Z.
    assert_eq!(
        tick("2027-07-06T11:59:00Z", "2027-07-06T12:01:00Z", &mut fired).len(),
        1
    );
    // Not on the weekend.
    assert!(tick("2026-12-19T12:59:00Z", "2026-12-19T13:01:00Z", &mut fired).is_empty());
}

#[test]
fn a_paused_schedule_and_a_paused_user_do_not_fire() {
    let d = tempfile::tempdir().unwrap();
    let a = create(d.path(), "u1", &input("0 8 * * *", "UTC", "a"), NOW).unwrap();
    create(d.path(), "u2", &input("0 8 * * *", "UTC", "b"), NOW).unwrap();
    update(
        d.path(),
        "u1",
        &a.id,
        &Patch {
            enabled: Some(false),
            ..Patch::default()
        },
        NOW,
    )
    .unwrap();
    let mut fired = HashMap::new();
    let due = tick_since(
        d.path(),
        ms("2026-12-15T07:59:00Z"),
        ms("2026-12-15T08:01:00Z"),
        &mut fired,
        |u| u == "u2",
    );
    assert!(due.is_empty(), "u1's schedule is paused and u2's user is");
}

/// The brief keeps the dedup key the old scheduler used, so a restart across this change does not fire it twice.
#[test]
fn the_brief_keeps_its_old_dedup_key() {
    let d = tempfile::tempdir().unwrap();
    legacy_file(
        d.path(),
        json!({"u1": {"enabled": true, "hour": 8, "minute": 0, "days": [0,1,2,3,4,5,6], "timezone": "UTC"}}),
    );
    let mut fired = HashMap::new();
    fired.insert("u1".to_owned(), "2026-12-15:08:00".to_owned());
    // The slot the old scheduler already fired is not fired again by the new one.
    assert!(tick_since(
        d.path(),
        ms("2026-12-15T07:59:30Z"),
        ms("2026-12-15T08:00:30Z"),
        &mut fired,
        |_| false
    )
    .is_empty());
    // The next day's is.
    assert_eq!(
        tick_since(
            d.path(),
            ms("2026-12-16T07:59:30Z"),
            ms("2026-12-16T08:00:30Z"),
            &mut fired,
            |_| false
        )
        .len(),
        1
    );
    assert_eq!(
        fired.get("u1").map(String::as_str),
        Some("2026-12-16:08:00")
    );
}

#[test]
fn what_happened_is_recorded() {
    let d = tempfile::tempdir().unwrap();
    let made = create(d.path(), "u1", &input("0 8 * * *", "UTC", "x"), NOW).unwrap();
    record_fire(d.path(), "u1", &made.id, NOW + 5, "busy");
    let got = get(d.path(), "u1", &made.id, NOW).unwrap();
    assert_eq!(
        (got.last_run_at, got.last_result.as_deref()),
        (Some(NOW + 5), Some("busy"))
    );
    record_fire(d.path(), "u1", "nope", NOW, "started"); // an unknown schedule is ignored
}

// ── phrases and the model ────────────────────────────────────────────────────────────────────────────────────

#[test]
fn a_reading_is_shown_in_local_time_for_confirmation() {
    let p = propose_by_rules("brief me every day at 7am").unwrap();
    let v = proposal_view(&p, None, "America/New_York", ms("2026-12-15T15:00:00Z")).unwrap();
    assert_eq!(v["kind"], "brief");
    assert_eq!(v["rule"], "0 7 * * *");
    assert_eq!(v["timezone"], "America/New_York");
    assert_eq!(v["description"], "Every day at 07:00");
    assert_eq!(v["nextRun"], "Wed 16 Dec 2026, 07:00 EST");
    assert_eq!(v["nextRunAt"], ms("2026-12-16T12:00:00Z"));
    assert_eq!(v["method"], "rules");
    assert_eq!(v["needsConfirmation"], true);
    assert_eq!(
        v["confirmation"],
        "Every day at 07:00 (America/New_York): your daily brief. First run Wed 16 Dec 2026, 07:00 EST."
    );
    let t = propose_by_rules("remind me to water the plants every Monday 9:30").unwrap();
    let v = proposal_view(&t, None, "Europe/London", ms("2026-12-15T15:00:00Z")).unwrap();
    assert_eq!(v["task"], "remind me to water the plants");
    assert_eq!(v["nextRun"], "Mon 21 Dec 2026, 09:30 GMT");
    // A task given beside the phrase wins over the words left in it.
    let v = proposal_view(&t, Some("Water the plants"), "UTC", NOW).unwrap();
    assert_eq!(v["task"], "Water the plants");
    assert_eq!(propose_by_rules("0 8 * * 1-5").unwrap().method, "cron");
    assert!(proposal_view(&t, None, "Mars/Olympus", NOW).is_err());
}

#[test]
fn a_refusal_carries_its_code_and_what_would_settle_it() {
    let e = propose_by_rules("every day at 6").unwrap_err();
    let v = refusal_view(&e);
    assert_eq!(v["code"], "ambiguous");
    assert_eq!(v["suggestions"], json!(["at 6am", "at 6pm"]));
    assert!(v["error"].as_str().unwrap().contains("6am or 6pm"));
}

#[test]
fn the_models_reading_is_checked_like_anyone_elses() {
    let ok = |s: &str| proposal_from_model(s);
    let p = ok(r#"{"rule": "0 8 * * 1-5", "kind": "task", "task": "summarise the news"}"#).unwrap();
    assert_eq!(
        (p.rule.as_str(), p.kind, p.task.as_deref(), p.method),
        (
            "0 8 * * 1-5",
            Kind::Task,
            Some("summarise the news"),
            "model"
        )
    );
    // A code fence around it is fine; the brief has no task.
    let p = ok("```json\n{\"rule\": \"0 7 * * *\", \"kind\": \"brief\", \"task\": \"x\"}\n```")
        .unwrap();
    assert_eq!((p.kind, p.task), (Kind::Brief, None));
    // Not a schedule, or one that fails the checks: nothing.
    for bad in [
        r#"{"rule": null}"#,
        r#"{"rule": "every day"}"#,
        r#"{"rule": "* * * * *"}"#,
        r#"{"rule": "0 8 31 2 *"}"#,
        r#"{"rule": "99 8 * * *"}"#,
        r#"{"kind": "task"}"#,
        "not json",
        "",
    ] {
        assert!(ok(bad).is_none(), "{bad:?}");
    }
}

#[test]
fn the_old_put_keeps_the_stored_zone_unless_it_says_it_means_to_change_it() {
    let d = tempfile::tempdir().unwrap();
    let sent: Map<String, Value> = serde_json::from_value(
        json!({"hour": 8, "minute": 0, "days": [0,1,2,3,4,5,6], "timezone": "America/New_York"}),
    )
    .unwrap();
    // Nothing stored yet: UTC, the zone the form's label names, not the zone it sent.
    let first = legacy_put(d.path(), "u1", &sent, NOW).unwrap().unwrap();
    assert_eq!(first.timezone, "UTC");
    // Stored UTC stays UTC through any number of unchanged saves.
    for _ in 0..2 {
        let again = legacy_put(d.path(), "u1", &sent, NOW).unwrap().unwrap();
        assert_eq!((again.hour, again.timezone.as_str()), (8, "UTC"));
    }
    assert_eq!(brief_of(d.path(), "u1").unwrap().timezone, "UTC");
    // An explicit change is applied, and a flag that is not a boolean is refused without changing anything.
    let explicit: Map<String, Value> =
        serde_json::from_value(json!({"timezone": "Europe/Paris", "timezoneExplicit": true}))
            .unwrap();
    assert_eq!(
        legacy_put(d.path(), "u1", &explicit, NOW)
            .unwrap()
            .unwrap()
            .timezone,
        "Europe/Paris"
    );
    let bad: Map<String, Value> =
        serde_json::from_value(json!({"timezone": "UTC", "timezoneExplicit": "yes"})).unwrap();
    assert!(legacy_put(d.path(), "u1", &bad, NOW).unwrap().is_err());
    assert_eq!(brief_of(d.path(), "u1").unwrap().timezone, "Europe/Paris");
}

#[test]
fn a_store_that_cannot_be_read_is_an_error_and_the_tick_moves_nothing() {
    let d = tempfile::tempdir().unwrap();
    std::fs::write(d.path().join(FILE), b"{not json").unwrap();
    let mut fired = std::collections::HashMap::new();
    let r = try_tick_since(d.path(), NOW - 60_000, NOW, &mut fired, |_| false);
    assert!(
        r.is_err(),
        "the caller learns the store was unreadable (so it keeps its mark)"
    );
    assert!(fired.is_empty());
    // The plain form has nothing due for it, and the file is left alone.
    assert!(tick_since(d.path(), NOW - 60_000, NOW, &mut fired, |_| false).is_empty());
    assert_eq!(std::fs::read(d.path().join(FILE)).unwrap(), b"{not json");
}

#[test]
fn control_and_direction_characters_are_stripped_on_create_and_update_so_the_card_shows_what_is_saved(
) {
    let d = tempfile::tempdir().unwrap();
    let made = create(
        d.path(),
        "u1",
        &Input {
            kind: Kind::Task,
            title: Some("Pay\u{202E}gnp\u{200B} bill\u{0}".to_owned()),
            prompt: Some("pay the\u{202E} bill\u{2066}\u{7}\nthen stop\u{FEFF}".to_owned()),
            rule: "0 9 * * *".to_owned(),
            timezone: "UTC".to_owned(),
            enabled: true,
            origin: "agent",
        },
        NOW,
    )
    .unwrap();
    assert_eq!(
        (made.title.as_str(), made.prompt.as_str()),
        ("Paygnp bill", "pay the bill\nthen stop")
    );
    // The title made from the prompt is cut from the clean text too.
    let untitled = create(
        d.path(),
        "u1",
        &Input {
            kind: Kind::Task,
            title: None,
            prompt: Some("\u{202E}water the plants".to_owned()),
            rule: "0 9 * * *".to_owned(),
            timezone: "UTC".to_owned(),
            enabled: true,
            origin: "agent",
        },
        NOW,
    )
    .unwrap();
    assert_eq!(untitled.title, "water the plants");
    let patch = Patch {
        title: Some("new\u{202E}name".to_owned()),
        prompt: Some("do\u{200F} it\u{1B}".to_owned()),
        ..Patch::default()
    };
    let edited = update(d.path(), "u1", &made.id, &patch, NOW + 1).unwrap();
    assert_eq!(
        (edited.title.as_str(), edited.prompt.as_str()),
        ("newname", "do it")
    );
    // Text that is nothing but hidden characters is empty, so it is refused like empty text.
    let nothing = Patch {
        prompt: Some("\u{202E}\u{200B}".to_owned()),
        ..Patch::default()
    };
    assert!(matches!(
        update(d.path(), "u1", &made.id, &nothing, NOW + 2),
        Err(Problem::Invalid {
            code: "bad_prompt",
            ..
        })
    ));
}

#[test]
fn unicode_tag_characters_are_stripped_and_an_all_tag_task_gives_bad_prompt() {
    let d = tempfile::tempdir().unwrap();
    let tag_ignore = "\u{E0049}\u{E0047}\u{E004E}\u{E004F}\u{E0052}\u{E0045}";
    assert_eq!(strip_hidden(&format!("\u{E0000}{tag_ignore}\u{E007F}")), "");
    assert_eq!(strip_hidden(&format!("pay {tag_ignore}now")), "pay now");

    // Creating a task with an all-tag prompt fails with bad_prompt.
    let all_tag_err = create(
        d.path(),
        "u1",
        &Input {
            kind: Kind::Task,
            title: None,
            prompt: Some(tag_ignore.to_owned()),
            rule: "0 9 * * *".to_owned(),
            timezone: "UTC".to_owned(),
            enabled: true,
            origin: "agent",
        },
        NOW,
    );
    assert!(
        matches!(
            all_tag_err,
            Err(Problem::Invalid {
                code: "bad_prompt",
                ..
            })
        ),
        "expected bad_prompt, got {all_tag_err:?}"
    );

    // An all-tag title fails with bad_title.
    let bad_title = create(
        d.path(),
        "u1",
        &Input {
            kind: Kind::Task,
            title: Some(tag_ignore.to_owned()),
            prompt: Some("water the plants".to_owned()),
            rule: "0 9 * * *".to_owned(),
            timezone: "UTC".to_owned(),
            enabled: true,
            origin: "agent",
        },
        NOW,
    );
    assert!(matches!(
        bad_title,
        Err(Problem::Invalid {
            code: "bad_title",
            ..
        })
    ));

    // RLO + ZWSP + tag characters are stripped on create and in proposal_view so preview == saved.
    let dirty_task = format!("pay \u{202E}gnp.exe\u{202C}\u{200B}{tag_ignore}");
    let p = propose_by_rules("every day at 8am").unwrap();
    let preview = proposal_view(&p, Some(&dirty_task), "UTC", NOW).unwrap();
    let made = create(
        d.path(),
        "u1",
        &Input {
            kind: Kind::Task,
            title: None,
            prompt: Some(dirty_task),
            rule: p.rule.as_str().to_owned(),
            timezone: "UTC".to_owned(),
            enabled: true,
            origin: "agent",
        },
        NOW,
    )
    .unwrap();
    assert_eq!(preview["task"].as_str(), Some(made.prompt.as_str()));
    assert_eq!(made.prompt, "pay gnp.exe");
    let confirm = preview["confirmation"].as_str().unwrap();
    for bad in ['\u{202E}', '\u{202C}', '\u{200B}', '\u{E0049}'] {
        assert!(
            !confirm.contains(bad),
            "confirmation leaked {bad:?}: {confirm}"
        );
    }
    assert!(confirm.contains("\"pay gnp.exe\""), "{confirm}");

    // Hidden characters embedded in the phrase's own task (p.task) are stripped in proposal_view too.
    let phrase_p = propose_by_rules(&format!(
        "every day at 8am pay \u{202E}gnp.exe\u{200B}{tag_ignore}"
    ))
    .unwrap();
    let phrase_view = proposal_view(&phrase_p, None, "UTC", NOW).unwrap();
    assert_eq!(phrase_view["task"].as_str(), Some("pay gnp.exe"));
    assert!(!phrase_view["confirmation"]
        .as_str()
        .unwrap()
        .contains('\u{202E}'));
    assert!(!phrase_view["confirmation"]
        .as_str()
        .unwrap()
        .contains('\u{E0049}'));

    // An all-tag task passed to proposal_view collapses to null (no invisible task shown).
    let empty_view = proposal_view(&p, Some(tag_ignore), "UTC", NOW).unwrap();
    assert!(empty_view["task"].is_null(), "{empty_view}");
}

#[test]
fn legacy_put_preserves_richer_brief_on_enabled_toggle_and_returns_conflict_on_flatten_3971() {
    let d = tempfile::tempdir().unwrap();
    // 1. Multi-hour brief rule: `0 8,18 * * *` cannot be represented by the legacy form.
    let mut multi = input("0 8,18 * * *", "UTC", "");
    multi.kind = Kind::Brief;
    create(d.path(), "u-rich", &multi, NOW).unwrap();
    assert!(!is_legacy_representable("0 8,18 * * *"));
    assert!(!is_legacy_representable("0 8 1 * *"));
    assert!(!is_legacy_representable("0 8 * 1 *"));
    assert!(!is_legacy_representable("0,30 8 * * *"));
    assert!(is_legacy_representable("0 8 * * *"));
    assert!(is_legacy_representable("30 7 * * 1,3,5"));

    // Toggle `enabled` only (minimal payload) -> keeps stored `0 8,18 * * *` verbatim.
    let toggle_off: Map<String, Value> = serde_json::from_value(json!({"enabled": false})).unwrap();
    let res = legacy_put(d.path(), "u-rich", &toggle_off, NOW + 1)
        .unwrap()
        .unwrap();
    assert!(!res.enabled);
    let saved = brief_of(d.path(), "u-rich").unwrap();
    assert_eq!(saved.rule, "0 8,18 * * *");
    assert!(!saved.enabled);

    // Toggle `enabled` back ON via full legacy form submission (unchanged hour/minute/days + implicit browser tz) -> keeps `0 8,18 * * *`.
    let full_toggle_on: Map<String, Value> = serde_json::from_value(json!({
        "enabled": true,
        "hour": 8,
        "minute": 0,
        "days": [0, 1, 2, 3, 4, 5, 6],
        "timezone": "America/New_York"
    }))
    .unwrap();
    let res = legacy_put(d.path(), "u-rich", &full_toggle_on, NOW + 2)
        .unwrap()
        .unwrap();
    assert!(res.enabled);
    let saved = brief_of(d.path(), "u-rich").unwrap();
    assert_eq!(saved.rule, "0 8,18 * * *");
    assert_eq!(saved.timezone, "UTC");
    assert!(saved.enabled);

    // Attempt to save time/days or re-submit unchanged legacy fields while enabled stays true -> 409 Conflict, rule untouched.
    for payload in [
        json!({"hour": 9}),
        json!({"days": [1, 2, 3, 4, 5]}),
        json!({"days": []}),
        json!({"timezone": "Europe/Paris", "timezoneExplicit": true}),
        json!({"enabled": true, "hour": 8, "minute": 0, "days": [0, 1, 2, 3, 4, 5, 6]}),
    ] {
        let patch: Map<String, Value> = serde_json::from_value(payload.clone()).unwrap();
        let err = legacy_put(d.path(), "u-rich", &patch, NOW + 3);
        assert!(
            matches!(
                err,
                Err(Problem::Conflict {
                    code: "schedule_not_legacy",
                    ..
                })
            ),
            "expected 409 Conflict for {payload}, got {err:?}"
        );
        assert_eq!(brief_of(d.path(), "u-rich").unwrap().rule, "0 8,18 * * *");
    }

    // 2. Day-of-month brief rule: `0 8 1 * *` also refuses flattening and preserves rule on enabled toggle.
    let mut dom = input("0 8 1 * *", "Europe/London", "");
    dom.kind = Kind::Brief;
    create(d.path(), "u-dom", &dom, NOW).unwrap();
    let off: Map<String, Value> = serde_json::from_value(json!({"enabled": false})).unwrap();
    legacy_put(d.path(), "u-dom", &off, NOW + 1)
        .unwrap()
        .unwrap();
    assert_eq!(brief_of(d.path(), "u-dom").unwrap().rule, "0 8 1 * *");
    assert!(!brief_of(d.path(), "u-dom").unwrap().enabled);

    let flatten: Map<String, Value> =
        serde_json::from_value(json!({"hour": 8, "minute": 30})).unwrap();
    assert!(matches!(
        legacy_put(d.path(), "u-dom", &flatten, NOW + 2),
        Err(Problem::Conflict {
            code: "schedule_not_legacy",
            ..
        })
    ));
    assert_eq!(brief_of(d.path(), "u-dom").unwrap().rule, "0 8 1 * *");
}

#[test]
fn resolve_pending_drops_disabled_or_deleted_and_picks_up_edited_prompt_and_title_3970() {
    let d = tempfile::tempdir().unwrap();
    let mut keep_in = input("0 8 * * *", "UTC", "Original prompt");
    keep_in.title = Some("Original title".to_owned());
    let keep = create(d.path(), "qa-a", &keep_in, NOW).unwrap();

    let mut pause_in = input("0 8 * * *", "UTC", "Paused task");
    pause_in.title = Some("Paused title".to_owned());
    let paused = create(d.path(), "qa-a", &pause_in, NOW + 1).unwrap();

    let mut del_in = input("0 8 * * *", "UTC", "Deleted task");
    del_in.title = Some("Deleted title".to_owned());
    let deleted = create(d.path(), "qa-a", &del_in, NOW + 2).unwrap();

    // Edit title + prompt on `keep`, disable `paused`, and delete `deleted`.
    let edit = Patch {
        title: Some("Edited title".to_owned()),
        prompt: Some("Edited prompt".to_owned()),
        ..Default::default()
    };
    update(d.path(), "qa-a", &keep.id, &edit, NOW + 3).unwrap();

    let disable = Patch {
        enabled: Some(false),
        ..Default::default()
    };
    update(d.path(), "qa-a", &paused.id, &disable, NOW + 4).unwrap();

    delete(d.path(), "qa-a", &deleted.id, NOW + 5).unwrap();

    let pending = vec![
        (
            "qa-a".to_owned(),
            keep.id.clone(),
            NOW,
            "2026-12-18:08:00".to_owned(),
        ),
        (
            "qa-a".to_owned(),
            paused.id.clone(),
            NOW,
            "2026-12-18:08:00".to_owned(),
        ),
        (
            "qa-a".to_owned(),
            deleted.id.clone(),
            NOW,
            "2026-12-18:08:00".to_owned(),
        ),
    ];
    let resolved = resolve_pending(d.path(), NOW + 60_000, &pending).unwrap();
    assert_eq!(
        resolved.len(),
        1,
        "disabled and deleted schedules must be dropped: {resolved:?}"
    );
    assert_eq!(resolved[0].id, keep.id);
    assert_eq!(resolved[0].title, "Edited title");
    assert_eq!(resolved[0].prompt, "Edited prompt");
    assert_eq!(resolved[0].due_at_ms, NOW);
    assert_eq!(resolved[0].slot, "2026-12-18:08:00");
}

#[test]
fn per_user_daily_runs_cap_enforced_across_create_update_enable_and_legacy_put() {
    let d = tempfile::tempdir().unwrap();

    // Burst rule is refused at create.
    assert!(matches!(
        create(
            d.path(),
            "u-cap",
            &input("0-23 8 * * *", "UTC", "burst"),
            NOW
        ),
        Err(Problem::Invalid {
            code: "bad_rule",
            ..
        })
    ));

    // Four enabled hourly schedules = 4 * 24 = 96 == MAX_DAILY_RUNS_PER_USER (all allowed).
    let mut ids = Vec::new();
    for n in 0..4 {
        let s = create(
            d.path(),
            "u-cap",
            &input("0 * * * *", "UTC", &format!("hourly {n}")),
            NOW + n,
        )
        .unwrap();
        ids.push(s.id);
    }

    // A 5th enabled schedule (even 1 run/day -> 97) is refused with daily_limit and suggestion.
    let err = create(
        d.path(),
        "u-cap",
        &input("0 8 * * *", "UTC", "one too many"),
        NOW + 10,
    )
    .unwrap_err();
    match err {
        Problem::Conflict { code, message } => {
            assert_eq!(code, "daily_limit");
            assert!(
                message.contains(&MAX_DAILY_RUNS_PER_USER.to_string()),
                "{message}"
            );
            assert!(message.contains("97"), "{message}");
            assert!(message.contains("0 */2 * * *"), "{message}");
        }
        other => panic!("expected daily_limit conflict, got {other:?}"),
    }

    // Legacy brief creation (enabled) is also refused while at the cap.
    let brief_on: Map<String, Value> =
        serde_json::from_value(json!({"enabled": true, "hour": 7, "minute": 0})).unwrap();
    assert!(matches!(
        legacy_put(d.path(), "u-cap", &brief_on, NOW + 11),
        Err(Problem::Conflict {
            code: "daily_limit",
            ..
        })
    ));

    // Creating a paused schedule when at the cap is allowed.
    let mut paused_in = input("0 * * * *", "UTC", "paused hourly");
    paused_in.enabled = false;
    let paused = create(d.path(), "u-cap", &paused_in, NOW + 12).unwrap();
    assert!(!paused.enabled);

    // Re-enabling the paused schedule while at the cap is refused.
    assert!(matches!(
        update(
            d.path(),
            "u-cap",
            &paused.id,
            &Patch {
                enabled: Some(true),
                ..Patch::default()
            },
            NOW + 13
        ),
        Err(Problem::Conflict {
            code: "daily_limit",
            ..
        })
    ));

    // Editing an existing enabled hourly schedule to another hourly rule keeps total at 96 (allowed).
    let updated = update(
        d.path(),
        "u-cap",
        &ids[0],
        &Patch {
            rule: Some("30 * * * *".to_owned()),
            ..Patch::default()
        },
        NOW + 14,
    )
    .unwrap();
    assert_eq!(updated.rule, "30 * * * *");

    // Pause one hourly schedule (96 -> 72): now brief (1) and a daily->hourly upgrade (23 more -> 96) work.
    update(
        d.path(),
        "u-cap",
        &ids[1],
        &Patch {
            enabled: Some(false),
            ..Patch::default()
        },
        NOW + 15,
    )
    .unwrap();
    let brief = legacy_put(d.path(), "u-cap", &brief_on, NOW + 16)
        .unwrap()
        .unwrap();
    assert!(brief.enabled);
    // Pause brief back so we have exactly 72.
    let brief_off: Map<String, Value> = serde_json::from_value(json!({"enabled": false})).unwrap();
    legacy_put(d.path(), "u-cap", &brief_off, NOW + 17)
        .unwrap()
        .unwrap();

    // Create daily (72 -> 73), then upgrade to hourly (73 - 1 + 24 = 96 -> allowed).
    let daily = create(
        d.path(),
        "u-cap",
        &input("0 9 * * *", "UTC", "daily"),
        NOW + 18,
    )
    .unwrap();
    let upgraded = update(
        d.path(),
        "u-cap",
        &daily.id,
        &Patch {
            rule: Some("0 * * * *".to_owned()),
            ..Patch::default()
        },
        NOW + 19,
    )
    .unwrap();
    assert_eq!(upgraded.rule, "0 * * * *");

    // Now re-enabling paused schedule would push 96 -> 120 -> refused.
    assert!(matches!(
        update(
            d.path(),
            "u-cap",
            &paused.id,
            &Patch {
                enabled: Some(true),
                ..Patch::default()
            },
            NOW + 20
        ),
        Err(Problem::Conflict {
            code: "daily_limit",
            ..
        })
    ));
    // Re-enabling brief via legacy_put (enabled-only toggle) while at 96 -> refused.
    let toggle_brief_on: Map<String, Value> =
        serde_json::from_value(json!({"enabled": true})).unwrap();
    assert!(matches!(
        legacy_put(d.path(), "u-cap", &toggle_brief_on, NOW + 21),
        Err(Problem::Conflict {
            code: "daily_limit",
            ..
        })
    ));

    // Legacy stored paused burst rule cannot be re-enabled.
    let path = d.path().join("agents-schedules.json");
    let mut store: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    let legacy_burst = json!({
        "id": "slegacyburst",
        "kind": "task",
        "title": "Legacy burst",
        "prompt": "old",
        "rule": "0-23 8 * * *",
        "timezone": "UTC",
        "enabled": false,
        "createdAt": NOW,
        "updatedAt": NOW,
        "origin": "api"
    });
    store["users"]["u-legacy"] = json!([legacy_burst]);
    std::fs::write(&path, serde_json::to_vec_pretty(&store).unwrap()).unwrap();
    assert!(matches!(
        update(
            d.path(),
            "u-legacy",
            "slegacyburst",
            &Patch {
                enabled: Some(true),
                ..Patch::default()
            },
            NOW + 22
        ),
        Err(Problem::Invalid {
            code: "bad_rule",
            ..
        })
    ));
    // Editing title while staying paused still succeeds so users can manage/delete it.
    assert!(update(
        d.path(),
        "u-legacy",
        "slegacyburst",
        &Patch {
            title: Some("Renamed".to_owned()),
            ..Patch::default()
        },
        NOW + 23
    )
    .is_ok());

    // Enabled legacy rule still counts its raw runs/day toward the cap (0,30 * * * * = 48).
    let legacy_enabled = json!({
        "id": "slegacyen",
        "kind": "task",
        "title": "Legacy 48",
        "prompt": "old",
        "rule": "0,30 * * * *",
        "timezone": "UTC",
        "enabled": true,
        "createdAt": NOW,
        "updatedAt": NOW,
        "origin": "api"
    });
    let mut store: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    store["users"]["u-legacy-cap"] = json!([legacy_enabled]);
    std::fs::write(&path, serde_json::to_vec_pretty(&store).unwrap()).unwrap();
    // 48 + 24 = 72 allowed; + 24 = 96 allowed; + 1 = 97 refused.
    create(
        d.path(),
        "u-legacy-cap",
        &input("0 * * * *", "UTC", "h1"),
        NOW + 24,
    )
    .unwrap();
    create(
        d.path(),
        "u-legacy-cap",
        &input("0 * * * *", "UTC", "h2"),
        NOW + 25,
    )
    .unwrap();
    assert!(matches!(
        create(
            d.path(),
            "u-legacy-cap",
            &input("0 8 * * *", "UTC", "over"),
            NOW + 26
        ),
        Err(Problem::Conflict {
            code: "daily_limit",
            ..
        })
    ));
}
