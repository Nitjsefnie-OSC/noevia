#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]
//! Differential oracle, Allen interval algebra, edge-case safety, output-cap, and strict
//! opt-in parity tests for the 1D Bentley–Ottmann sweep-line analyzer (`intervals` & `summary`).

use calendar_tools::dav::Resource;
use calendar_tools::intervals::{
    analyze_events, classify_allen, extract_event_intervals, find_conflicts, find_conflicts_capped,
    find_free_slots, find_free_slots_capped, is_interval_analysis_flag_enabled,
    parse_unambiguous_timestamp_secs, AllenRelation, EventInterval, FreeSlot, IntervalConflict,
    INTERVAL_ANALYSIS_ENV, MAX_CONFLICTS, MAX_FREE_SLOTS,
};
use calendar_tools::objects::{EventView, When};
use calendar_tools::summary::{
    events_answer, events_answer_for_flag, events_answer_in_window, events_answer_with_analysis,
};
use calendar_tools::time::Utc;
use calendar_tools::TimeRange;
use js_json::JValue;

/// Deterministic xorshift64* PRNG (no external dependencies).
struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Self(if seed == 0 {
            0x9e37_79b9_7f4a_7c15
        } else {
            seed
        })
    }

    fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }

    fn range_usize(&mut self, lo: usize, hi_inclusive: usize) -> usize {
        let span = (hi_inclusive - lo + 1) as u64;
        lo + (self.next_u64() % span) as usize
    }

    fn range_i64(&mut self, lo: i64, hi_inclusive: i64) -> i64 {
        let span = (hi_inclusive - lo + 1) as u64;
        lo + (self.next_u64() % span) as i64
    }
}

/// Canonical order matching `intervals.rs`: `(start, end, id, index)`.
fn cmp_iv(a: &EventInterval, b: &EventInterval) -> std::cmp::Ordering {
    a.start_secs
        .cmp(&b.start_secs)
        .then_with(|| a.end_secs.cmp(&b.end_secs))
        .then_with(|| a.id.cmp(&b.id))
        .then_with(|| a.index.cmp(&b.index))
}

/// Independent brute-force O(n^2) conflict oracle.
fn brute_force_conflicts(intervals: &[EventInterval]) -> Vec<IntervalConflict> {
    let mut sorted: Vec<&EventInterval> = intervals
        .iter()
        .filter(|iv| iv.end_secs > iv.start_secs)
        .collect();
    sorted.sort_by(|a, b| cmp_iv(a, b));

    let mut pairs: Vec<(usize, usize, IntervalConflict)> = Vec::new();
    for i in 0..sorted.len() {
        for j in (i + 1)..sorted.len() {
            let a = sorted[i];
            let b = sorted[j];
            // Strictly overlapping half-open intervals: a.start < b.end && b.start < a.end.
            if a.start_secs < b.end_secs && b.start_secs < a.end_secs {
                let relation =
                    classify_allen(a.start_secs, a.end_secs, b.start_secs, b.end_secs).unwrap();
                assert!(relation.is_overlap());
                let overlap_start_secs = a.start_secs.max(b.start_secs);
                let overlap_end_secs = a.end_secs.min(b.end_secs);
                let overlap_secs = overlap_end_secs.saturating_sub(overlap_start_secs);
                pairs.push((
                    j,
                    i,
                    IntervalConflict {
                        first_id: a.id.clone(),
                        second_id: b.id.clone(),
                        first_index: a.index,
                        second_index: b.index,
                        relation,
                        overlap_start_secs,
                        overlap_end_secs,
                        overlap_secs,
                        overlap_minutes: overlap_secs / 60,
                    },
                ));
            }
        }
    }
    // Sweep arrival order: (second_rank, first_rank).
    pairs.sort_by_key(|(j, i, _)| (*j, *i));
    pairs.into_iter().map(|(_, _, c)| c).collect()
}

/// Independent elementary-interval brute-force O(n^2) free-slot oracle.
/// Partition the window by every unique coordinate (window bounds + clamped endpoints),
/// test each atomic segment against every interval linearly, and coalesce free segments.
fn brute_force_free_slots(
    intervals: &[EventInterval],
    window_start: i64,
    window_end: i64,
    min_duration_secs: i64,
) -> Vec<FreeSlot> {
    if window_end <= window_start {
        return Vec::new();
    }
    let min_dur = min_duration_secs.max(1);
    let mut coords = vec![window_start, window_end];
    for iv in intervals {
        if iv.end_secs <= iv.start_secs {
            continue;
        }
        let s = iv.start_secs.max(window_start);
        let e = iv.end_secs.min(window_end);
        if s < e {
            coords.push(s);
            coords.push(e);
        }
    }
    coords.sort_unstable();
    coords.dedup();

    let mut raw_free: Vec<(i64, i64)> = Vec::new();
    for pair in coords.windows(2) {
        let seg_start = pair[0];
        let seg_end = pair[1];
        let busy = intervals.iter().any(|iv| {
            iv.end_secs > iv.start_secs && iv.start_secs < seg_end && seg_start < iv.end_secs
        });
        if !busy {
            if let Some(last) = raw_free.last_mut() {
                if last.1 == seg_start {
                    last.1 = seg_end;
                    continue;
                }
            }
            raw_free.push((seg_start, seg_end));
        }
    }

    raw_free
        .into_iter()
        .filter_map(|(s, e)| {
            let dur = e.saturating_sub(s);
            (dur >= min_dur).then_some(FreeSlot {
                start_secs: s,
                end_secs: e,
                duration_secs: dur,
                duration_minutes: dur / 60,
            })
        })
        .collect()
}

/// Formats a UTC Unix timestamp with a given fixed numeric offset (`+05:30`, `-05:00`, or `Z`).
fn format_with_offset(utc_secs: i64, offset_secs: i64) -> String {
    let local = Utc::from_unix(utc_secs + offset_secs).unwrap();
    let iso = local.iso();
    let base = iso.strip_suffix('Z').unwrap();
    if offset_secs == 0 {
        format!("{base}Z")
    } else {
        let sign = if offset_secs >= 0 { '+' } else { '-' };
        let abs = offset_secs.abs();
        let hh = abs / 3600;
        let mm = (abs % 3600) / 60;
        format!("{base}{sign}{hh:02}:{mm:02}")
    }
}

fn timed_view(start: &str, end: &str) -> EventView {
    EventView {
        uid: None,
        summary: Some("QA Meeting".to_owned()),
        start: Some(When {
            shown: start.to_owned(),
            tz: None,
            date_only: false,
        }),
        end: Some(When {
            shown: end.to_owned(),
            tz: None,
            date_only: false,
        }),
        duration: None,
        location: None,
        description: None,
        status: None,
        repeats: false,
    }
}

fn ical_resource(href: &str, lines: &[&str]) -> Resource {
    let mut body = String::new();
    for line in lines {
        body.push_str(line);
        body.push_str("\r\n");
    }
    Resource {
        href: href.to_owned(),
        calendar_data: Some(body),
        ..Resource::default()
    }
}

#[test]
fn differential_oracle_50_randomized_schedules_zero_diffs() {
    // Base anchor: 2026-11-16T00:00:00Z
    let base_day = Utc::parse_rfc3339("2026-11-16T00:00:00Z").unwrap().unix();
    let offsets = [0_i64, 5 * 3600 + 30 * 60, -5 * 3600]; // Z, +05:30, -05:00

    for schedule_idx in 0..50_u64 {
        let mut rng = Rng::new(0xC0DE_5EED_0000_0001 + schedule_idx * 7_919);
        let event_count = rng.range_usize(20, 50);

        // Mix schedule regimes: dense clusters, midnight crossings, nested, touching meets.
        let mut views: Vec<(String, EventView)> = Vec::with_capacity(event_count);
        let mut prev_end: Option<i64> = None;

        for ev_idx in 0..event_count {
            let mode = rng.range_usize(0, 5);
            let (start_secs, end_secs) = match mode {
                // Touching `Meets` right at previous event's end.
                0 if prev_end.is_some() => {
                    let s = prev_end.unwrap();
                    let dur = rng.range_i64(1, 8) * 900; // 15m..2h
                    (s, s + dur)
                }
                // Identical start cluster around midnight (crossing date boundary in UTC/offsets).
                1 => {
                    let s = base_day + 23 * 3600 + rng.range_i64(0, 2) * 1800;
                    let dur = rng.range_i64(1, 6) * 1800;
                    (s, s + dur)
                }
                // Dense cluster with nested containment & identical starts/ends.
                2 => {
                    let s = base_day + 9 * 3600 + rng.range_i64(0, 4) * 900;
                    let dur = rng.range_i64(1, 10) * 900;
                    (s, s + dur)
                }
                // Long container spanning several hours.
                3 => {
                    let s = base_day + rng.range_i64(0, 20) * 3600;
                    let dur = rng.range_i64(2, 6) * 3600;
                    (s, s + dur)
                }
                // General random event across a 36-hour span (including past midnight).
                _ => {
                    let s = base_day + rng.range_i64(-3600, 35 * 3600);
                    let dur = rng.range_i64(60, 3 * 3600);
                    (s, s + dur)
                }
            };
            prev_end = Some(end_secs);

            let start_off = offsets[rng.range_usize(0, offsets.len() - 1)];
            let end_off = offsets[rng.range_usize(0, offsets.len() - 1)];
            let start_str = format_with_offset(start_secs, start_off);
            let end_str = format_with_offset(end_secs, end_off);

            let id = format!("personal/ev-{schedule_idx:02}-{ev_idx:02}.ics");
            views.push((id, timed_view(&start_str, &end_str)));
        }

        let (intervals, stats) =
            extract_event_intervals(views.iter().map(|(id, v)| (id.as_str(), v)));
        assert_eq!(stats.analyzed_count, event_count);
        assert_eq!(stats.skipped_count(), 0);

        // 1. Differential conflict check (uncapped so every pair is verified, AND capped check).
        let oracle_conflicts = brute_force_conflicts(&intervals);
        let sweep_uncapped = find_conflicts_capped(&intervals, usize::MAX);
        assert!(!sweep_uncapped.truncated);
        assert_eq!(
            sweep_uncapped.conflicts, oracle_conflicts,
            "conflict mismatch on schedule {schedule_idx}"
        );

        let sweep_capped = find_conflicts(&intervals);
        let expected_truncated = oracle_conflicts.len() > MAX_CONFLICTS;
        assert_eq!(sweep_capped.truncated, expected_truncated);
        assert_eq!(
            sweep_capped.conflicts.as_slice(),
            &oracle_conflicts[..oracle_conflicts.len().min(MAX_CONFLICTS)],
            "capped conflict prefix mismatch on schedule {schedule_idx}"
        );

        // 2. Differential free-slot check across multiple windows and min durations.
        let windows = [
            (base_day, base_day + 24 * 3600, 1_i64),
            (base_day + 8 * 3600, base_day + 18 * 3600, 1_800_i64),
            (base_day + 22 * 3600, base_day + 30 * 3600, 300_i64),
        ];
        for (w_start, w_end, min_dur) in windows {
            let oracle_slots = brute_force_free_slots(&intervals, w_start, w_end, min_dur);
            let sweep_slots =
                find_free_slots_capped(&intervals, w_start, w_end, min_dur, usize::MAX);
            assert!(!sweep_slots.truncated);
            assert_eq!(
                sweep_slots.slots, oracle_slots,
                "free-slot mismatch on schedule {schedule_idx} window [{w_start}, {w_end})"
            );
            // Verify free slots are strictly sorted, disjoint, and cover zero busy seconds.
            for pair in sweep_slots.slots.windows(2) {
                assert!(pair[0].end_secs < pair[1].start_secs);
            }
        }
    }
}

#[test]
fn all_13_allen_relations_and_meets_not_a_conflict() {
    // Verify all 13 Allen relations and exact converse symmetry.
    let cases = [
        ((10, 20), (30, 40), AllenRelation::Before, false),
        ((30, 40), (10, 20), AllenRelation::After, false),
        ((10, 20), (20, 30), AllenRelation::Meets, false),
        ((20, 30), (10, 20), AllenRelation::MetBy, false),
        ((10, 25), (20, 35), AllenRelation::Overlaps, true),
        ((20, 35), (10, 25), AllenRelation::OverlappedBy, true),
        ((10, 20), (10, 30), AllenRelation::Starts, true),
        ((10, 30), (10, 20), AllenRelation::StartedBy, true),
        ((15, 25), (10, 30), AllenRelation::During, true),
        ((10, 30), (15, 25), AllenRelation::Contains, true),
        ((20, 30), (10, 30), AllenRelation::Finishes, true),
        ((10, 30), (20, 30), AllenRelation::FinishedBy, true),
        ((10, 30), (10, 30), AllenRelation::Equals, true),
    ];

    for ((a_s, a_e), (b_s, b_e), expected, is_overlap) in cases {
        let rel = classify_allen(a_s, a_e, b_s, b_e).unwrap();
        assert_eq!(rel, expected);
        assert_eq!(rel.is_overlap(), is_overlap);
        let inv = classify_allen(b_s, b_e, a_s, a_e).unwrap();
        assert_eq!(inv, rel.inverse());
        assert_eq!(inv.inverse(), rel);
    }

    // Invalid (empty/inverted) intervals return None.
    assert_eq!(classify_allen(10, 10, 10, 20), None);
    assert_eq!(classify_allen(20, 10, 10, 20), None);
    assert_eq!(classify_allen(10, 20, 15, 15), None);
    assert_eq!(classify_allen(10, 20, 25, 15), None);

    // Touching `Meets` MUST NOT be reported as a conflict by sweep-line!
    let meets = vec![
        EventInterval::new("personal/a.ics", 0, 1000, 2000).unwrap(),
        EventInterval::new("personal/b.ics", 1, 2000, 3000).unwrap(),
    ];
    let res = find_conflicts(&meets);
    assert!(res.conflicts.is_empty());
    assert!(!res.truncated);

    // Verify sweep-line detects each overlap family with exact relation & duration.
    let check_pair =
        |a: (i64, i64), b: (i64, i64), expected_rel: AllenRelation, expected_secs: i64| {
            let ivs = vec![
                EventInterval::new("personal/a.ics", 0, a.0, a.1).unwrap(),
                EventInterval::new("personal/b.ics", 1, b.0, b.1).unwrap(),
            ];
            let res = find_conflicts(&ivs);
            assert_eq!(res.conflicts.len(), 1);
            let c = &res.conflicts[0];
            assert_eq!(c.relation, expected_rel);
            assert_eq!(c.overlap_secs, expected_secs);
            assert_eq!(c.overlap_minutes, expected_secs / 60);
        };

    check_pair((3600, 7200), (3600, 7200), AllenRelation::Equals, 3600);
    check_pair((3600, 5400), (3600, 7200), AllenRelation::Starts, 1800);
    check_pair((3600, 7200), (5400, 9000), AllenRelation::Overlaps, 1800);
    // [3600, 7200) contains [4200, 6000) -> inverse is During.
    check_pair((3600, 7200), (4200, 6000), AllenRelation::Contains, 1800);
    assert_eq!(
        classify_allen(4200, 6000, 3600, 7200),
        Some(AllenRelation::During)
    );
    // [3600, 7200) finishedBy [5400, 7200) -> inverse is Finishes.
    check_pair((3600, 7200), (5400, 7200), AllenRelation::FinishedBy, 1800);
    assert_eq!(
        classify_allen(5400, 7200, 3600, 7200),
        Some(AllenRelation::Finishes)
    );
}

#[test]
fn fail_safe_parsing_skips_all_day_floating_tzid_inverted_malformed_and_extremes() {
    let all_day = EventView {
        uid: None,
        summary: Some("Holiday".to_owned()),
        start: Some(When {
            shown: "2026-11-16".to_owned(),
            tz: None,
            date_only: true,
        }),
        end: Some(When {
            shown: "2026-11-17".to_owned(),
            tz: None,
            date_only: true,
        }),
        duration: None,
        location: None,
        description: None,
        status: None,
        repeats: false,
    };

    let floating_no_offset = timed_view("2026-11-16T09:00:00", "2026-11-16T10:00:00");

    let named_tzid_no_offset = EventView {
        uid: None,
        summary: Some("Local TZ".to_owned()),
        start: Some(When {
            shown: "2026-11-16T09:00:00".to_owned(),
            tz: Some("America/New_York".to_owned()),
            date_only: false,
        }),
        end: Some(When {
            shown: "2026-11-16T10:00:00".to_owned(),
            tz: Some("America/New_York".to_owned()),
            date_only: false,
        }),
        duration: None,
        location: None,
        description: None,
        status: None,
        repeats: false,
    };

    let inverted = timed_view("2026-11-16T11:00:00Z", "2026-11-16T10:00:00Z");
    let zero_duration = timed_view("2026-11-16T10:00:00Z", "2026-11-16T10:00:00Z");
    let malformed = timed_view("not-a-timestamp", "2026-11-16T10:00:00Z");
    let negative_duration = EventView {
        uid: None,
        summary: Some("Negative dur".to_owned()),
        start: Some(When {
            shown: "2026-11-16T09:00:00Z".to_owned(),
            tz: None,
            date_only: false,
        }),
        end: None,
        duration: Some("-PT30M".to_owned()),
        location: None,
        description: None,
        status: None,
        repeats: false,
    };
    let valid_with_offset = timed_view("2026-11-16T14:30:00+05:30", "2026-11-16T15:30:00+05:30");
    let valid_with_duration = EventView {
        uid: None,
        summary: Some("Duration event".to_owned()),
        start: Some(When {
            shown: "2026-11-16T09:30:00Z".to_owned(),
            tz: None,
            date_only: false,
        }),
        end: None,
        duration: Some("PT45M".to_owned()),
        location: None,
        description: None,
        status: None,
        repeats: false,
    };

    let input = [
        ("personal/all-day.ics", &all_day),
        ("personal/floating.ics", &floating_no_offset),
        ("personal/tzid.ics", &named_tzid_no_offset),
        ("personal/inverted.ics", &inverted),
        ("personal/zero.ics", &zero_duration),
        ("personal/malformed.ics", &malformed),
        ("personal/neg-dur.ics", &negative_duration),
        ("personal/offset.ics", &valid_with_offset),
        ("personal/dur.ics", &valid_with_duration),
    ];

    let analysis = analyze_events(input, None, 1);
    assert_eq!(analysis.stats.analyzed_count, 2);
    assert_eq!(analysis.stats.skipped_all_day, 1);
    assert_eq!(analysis.stats.skipped_unparsed, 3); // floating, tzid, malformed
    assert_eq!(analysis.stats.skipped_invalid, 3); // inverted, zero, negative duration
    assert_eq!(analysis.stats.skipped_count(), 7);
    // 14:30+05:30 == 09:00Z..10:00Z overlaps 09:30Z..10:15Z by 30 minutes!
    assert_eq!(analysis.conflicts.len(), 1);
    assert_eq!(analysis.conflicts[0].relation, AllenRelation::Overlaps);
    assert_eq!(analysis.conflicts[0].overlap_secs, 1800);
    assert_eq!(analysis.conflicts[0].overlap_minutes, 30);

    // Direct timestamp parser rejects date-only and floating times.
    assert!(parse_unambiguous_timestamp_secs("2026-11-16").is_none());
    assert!(parse_unambiguous_timestamp_secs("2026-11-16T09:00:00").is_none());
    assert!(parse_unambiguous_timestamp_secs("20261116T090000").is_none());
    assert_eq!(
        parse_unambiguous_timestamp_secs("20261116T090000Z"),
        parse_unambiguous_timestamp_secs("2026-11-16T14:30:00+05:30")
    );
    assert_eq!(
        parse_unambiguous_timestamp_secs("2026-11-16T04:00:00-05:00"),
        parse_unambiguous_timestamp_secs("2026-11-16T09:00:00Z")
    );

    // Extreme i64 timestamp safety: zero panics on i64::MIN / i64::MAX and inverted struct literals.
    let extremes = vec![
        EventInterval {
            id: "min-span".to_owned(),
            index: 0,
            start_secs: i64::MIN,
            end_secs: i64::MIN + 120,
        },
        EventInterval {
            id: "full-span".to_owned(),
            index: 1,
            start_secs: i64::MIN,
            end_secs: i64::MAX,
        },
        EventInterval {
            id: "max-span".to_owned(),
            index: 2,
            start_secs: i64::MAX - 120,
            end_secs: i64::MAX,
        },
        EventInterval {
            id: "bad-inverted".to_owned(),
            index: 3,
            start_secs: 500,
            end_secs: 100,
        },
    ];
    let extreme_conflicts = find_conflicts(&extremes);
    // full-span overlaps both min-span (Starts) and max-span (FinishedBy); min-span & max-span disjoint.
    assert_eq!(extreme_conflicts.conflicts.len(), 2);
    assert!(!extreme_conflicts.truncated);

    let extreme_free = find_free_slots(&extremes[..1], i64::MIN, i64::MAX, 1);
    assert_eq!(extreme_free.slots.len(), 1);
    assert_eq!(extreme_free.slots[0].start_secs, i64::MIN + 120);
    assert_eq!(extreme_free.slots[0].end_secs, i64::MAX);
    // Inverted window fails safely with empty result.
    assert!(find_free_slots(&extremes, 100, 100, 1).slots.is_empty());
    assert!(find_free_slots(&extremes, 200, 100, 1).slots.is_empty());
}

#[test]
fn output_cap_bounds_adversarial_all_overlapping_input() {
    // 25 mutually overlapping events -> C(25, 2) = 300 pairs, capped cleanly at MAX_CONFLICTS (64).
    let base = Utc::parse_rfc3339("2026-11-16T09:00:00Z").unwrap().unix();
    let intervals: Vec<EventInterval> = (0..25_usize)
        .map(|i| {
            EventInterval::new(
                format!("personal/overlap-{i:02}.ics"),
                i,
                base + (i as i64) * 60,
                base + 7200 + (i as i64) * 60,
            )
            .unwrap()
        })
        .collect();

    let uncapped = find_conflicts_capped(&intervals, 1_000);
    assert_eq!(uncapped.conflicts.len(), 300);
    assert!(!uncapped.truncated);

    let capped = find_conflicts(&intervals);
    assert_eq!(capped.conflicts.len(), MAX_CONFLICTS);
    assert!(capped.truncated);

    // Free-slot cap: 70 short disjoint 1-minute events inside a 24h window -> 71 free gaps,
    // capped cleanly at MAX_FREE_SLOTS (64) with truncated = true.
    let disjoint: Vec<EventInterval> = (0..70_usize)
        .map(|i| {
            let s = base + ((i as i64) + 1) * 600;
            EventInterval::new(format!("personal/slot-{i:02}.ics"), i, s, s + 60).unwrap()
        })
        .collect();
    let slots_res = find_free_slots(&disjoint, base, base + 86_400, 60);
    assert_eq!(slots_res.slots.len(), MAX_FREE_SLOTS);
    assert!(slots_res.truncated);
}

#[test]
fn strict_opt_in_off_by_default_byte_for_byte_parity() {
    assert_eq!(INTERVAL_ANALYSIS_ENV, "NOEVIA_CALENDAR_INTERVAL_ANALYSIS");

    // Only strict Some("1") enables the flag.
    for off in [
        None,
        Some(""),
        Some("0"),
        Some("true"),
        Some(" 1 "),
        Some("1 "),
        Some(" 1"),
        Some("TRUE"),
        Some("yes"),
    ] {
        assert!(
            !is_interval_analysis_flag_enabled(off),
            "flag value {off:?} must stay OFF"
        );
    }
    assert!(is_interval_analysis_flag_enabled(Some("1")));

    let resources = vec![
        ical_resource(
            "personal/standup.ics",
            &[
                "BEGIN:VCALENDAR",
                "VERSION:2.0",
                "BEGIN:VEVENT",
                "UID:qa-standup",
                "DTSTART:20261116T090000Z",
                "DTEND:20261116T100000Z",
                "SUMMARY:QA Standup",
                "END:VEVENT",
                "END:VCALENDAR",
            ],
        ),
        ical_resource(
            "personal/overlap.ics",
            &[
                "BEGIN:VCALENDAR",
                "VERSION:2.0",
                "BEGIN:VEVENT",
                "UID:qa-overlap",
                "DTSTART:20261116T093000Z",
                "DTEND:20261116T103000Z",
                "SUMMARY:QA Overlap",
                "END:VEVENT",
                "END:VCALENDAR",
            ],
        ),
        ical_resource(
            "personal/allday.ics",
            &[
                "BEGIN:VCALENDAR",
                "VERSION:2.0",
                "BEGIN:VEVENT",
                "UID:qa-allday",
                "DTSTART;VALUE=DATE:20261116",
                "DTEND;VALUE=DATE:20261117",
                "SUMMARY:QA All Day",
                "END:VEVENT",
                "END:VCALENDAR",
            ],
        ),
    ];

    let window = TimeRange {
        start: Utc::parse_rfc3339("2026-11-16T08:00:00Z").unwrap(),
        end: Utc::parse_rfc3339("2026-11-16T12:00:00Z").unwrap(),
    };

    let baseline = events_answer_with_analysis(&resources, true, None, false);
    assert!(!baseline.contains("intervalAnalysis"));

    // Default `events_answer` (env unset in test runner) matches baseline byte-for-byte.
    if std::env::var_os(INTERVAL_ANALYSIS_ENV).is_none() {
        assert_eq!(events_answer(&resources, true), baseline);
    }

    // Every non-"1" flag value produces byte-for-byte identical JSON with NO `intervalAnalysis`.
    for off in [None, Some(""), Some("0"), Some("true"), Some(" 1 ")] {
        let got = events_answer_for_flag(&resources, true, Some(&window), off);
        assert_eq!(
            got, baseline,
            "flag {off:?} must be byte-for-byte identical to baseline"
        );
        let parsed = js_json::parse(&got).unwrap();
        assert!(matches!(parsed.get("intervalAnalysis"), JValue::Undefined));
    }

    // Only strict Some("1") attaches `intervalAnalysis` with exact conflicts, freeSlots, and counts.
    let enabled = events_answer_for_flag(&resources, true, Some(&window), Some("1"));
    let parsed = js_json::parse(&enabled).unwrap();
    let analysis = parsed.get("intervalAnalysis");
    assert!(analysis.is_object());
    assert_eq!(analysis.get("analyzedCount").as_num(), Some(2.0));
    assert_eq!(analysis.get("skippedCount").as_num(), Some(1.0));
    assert_eq!(analysis.get("truncated").as_bool(), Some(false));

    let JValue::Arr(conflicts) = analysis.get("conflicts") else {
        panic!("expected conflicts array");
    };
    assert_eq!(conflicts.len(), 1);
    assert_eq!(
        conflicts[0].get("firstHref").as_str(),
        Some("personal/standup.ics")
    );
    assert_eq!(
        conflicts[0].get("secondHref").as_str(),
        Some("personal/overlap.ics")
    );
    assert_eq!(conflicts[0].get("relation").as_str(), Some("overlaps"));
    assert_eq!(
        conflicts[0].get("overlapStart").as_str(),
        Some("2026-11-16T09:30:00Z")
    );
    assert_eq!(
        conflicts[0].get("overlapEnd").as_str(),
        Some("2026-11-16T10:00:00Z")
    );
    assert_eq!(conflicts[0].get("overlapSecs").as_num(), Some(1800.0));
    assert_eq!(conflicts[0].get("overlapMinutes").as_num(), Some(30.0));

    let JValue::Arr(free_slots) = analysis.get("freeSlots") else {
        panic!("expected freeSlots array when window provided");
    };
    assert_eq!(free_slots.len(), 2);
    assert_eq!(
        free_slots[0].get("start").as_str(),
        Some("2026-11-16T08:00:00Z")
    );
    assert_eq!(
        free_slots[0].get("end").as_str(),
        Some("2026-11-16T09:00:00Z")
    );
    assert_eq!(free_slots[0].get("durationSecs").as_num(), Some(3600.0));
    assert_eq!(free_slots[0].get("durationMinutes").as_num(), Some(60.0));
    assert_eq!(
        free_slots[1].get("start").as_str(),
        Some("2026-11-16T10:30:00Z")
    );
    assert_eq!(
        free_slots[1].get("end").as_str(),
        Some("2026-11-16T12:00:00Z")
    );
    assert_eq!(free_slots[1].get("durationSecs").as_num(), Some(5400.0));
    assert_eq!(free_slots[1].get("durationMinutes").as_num(), Some(90.0));

    // When no window is provided, `freeSlots` is omitted.
    let no_window = events_answer_for_flag(&resources, true, None, Some("1"));
    let parsed_no_window = js_json::parse(&no_window).unwrap();
    assert!(matches!(
        parsed_no_window.get("intervalAnalysis").get("freeSlots"),
        JValue::Undefined
    ));

    // Direct call to `events_answer_in_window`: OFF-by-default exact parity with baseline when env unset.
    if std::env::var_os(INTERVAL_ANALYSIS_ENV).is_none() {
        assert_eq!(
            events_answer_in_window(&resources, true, Some(&window)),
            baseline
        );
        assert_eq!(events_answer_in_window(&resources, true, None), baseline);
    }
    // And direct `events_answer_with_analysis` with window populates `freeSlots` with RFC 3339 strings.
    let direct_on = events_answer_with_analysis(&resources, true, Some(&window), true);
    assert_eq!(direct_on, enabled);
}

#[test]
fn cancelled_events_are_skipped_and_never_conflict_or_block_free_slots() {
    let window = TimeRange {
        start: Utc::parse_rfc3339("2026-11-16T08:00:00Z").unwrap(),
        end: Utc::parse_rfc3339("2026-11-16T12:00:00Z").unwrap(),
    };

    // Unit-level check across case & whitespace variants of STATUS:CANCELLED.
    let active = timed_view("2026-11-16T09:00:00Z", "2026-11-16T10:00:00Z");
    let mut cancelled_upper = timed_view("2026-11-16T09:00:00Z", "2026-11-16T10:00:00Z");
    cancelled_upper.status = Some("CANCELLED".to_owned());
    let mut cancelled_lower_ws = timed_view("2026-11-16T10:00:00Z", "2026-11-16T11:00:00Z");
    cancelled_lower_ws.status = Some("  cancelled \t".to_owned());
    let mut confirmed = timed_view("2026-11-16T11:00:00Z", "2026-11-16T11:30:00Z");
    confirmed.status = Some("CONFIRMED".to_owned());

    let analysis = analyze_events(
        [
            ("personal/active.ics", &active),
            ("personal/cancelled-1.ics", &cancelled_upper),
            ("personal/cancelled-2.ics", &cancelled_lower_ws),
            ("personal/confirmed.ics", &confirmed),
        ],
        Some((window.start.unix(), window.end.unix())),
        1,
    );
    assert_eq!(analysis.stats.analyzed_count, 2);
    assert_eq!(analysis.stats.skipped_cancelled, 2);
    assert_eq!(analysis.stats.skipped_count(), 2);
    assert!(analysis.conflicts.is_empty());

    // Free slots must include 10:00..11:00 (not blocked by cancelled_lower_ws!).
    let slots = analysis.free_slots.unwrap();
    assert_eq!(slots.len(), 3);
    assert_eq!(
        slots[0].start_secs,
        Utc::parse_rfc3339("2026-11-16T08:00:00Z").unwrap().unix()
    );
    assert_eq!(
        slots[0].end_secs,
        Utc::parse_rfc3339("2026-11-16T09:00:00Z").unwrap().unix()
    );
    assert_eq!(
        slots[1].start_secs,
        Utc::parse_rfc3339("2026-11-16T10:00:00Z").unwrap().unix()
    );
    assert_eq!(
        slots[1].end_secs,
        Utc::parse_rfc3339("2026-11-16T11:00:00Z").unwrap().unix()
    );
    assert_eq!(
        slots[2].start_secs,
        Utc::parse_rfc3339("2026-11-16T11:30:00Z").unwrap().unix()
    );
    assert_eq!(
        slots[2].end_secs,
        Utc::parse_rfc3339("2026-11-16T12:00:00Z").unwrap().unix()
    );

    // End-to-end iCalendar -> summary JSON check.
    let resources = vec![
        ical_resource(
            "personal/live.ics",
            &[
                "BEGIN:VCALENDAR",
                "VERSION:2.0",
                "BEGIN:VEVENT",
                "UID:qa-live",
                "DTSTART:20261116T090000Z",
                "DTEND:20261116T100000Z",
                "STATUS:CONFIRMED",
                "SUMMARY:QA Live",
                "END:VEVENT",
                "END:VCALENDAR",
            ],
        ),
        ical_resource(
            "personal/cancelled.ics",
            &[
                "BEGIN:VCALENDAR",
                "VERSION:2.0",
                "BEGIN:VEVENT",
                "UID:qa-cancelled",
                "DTSTART:20261116T090000Z",
                "DTEND:20261116T110000Z",
                "STATUS:CANCELLED",
                "SUMMARY:QA Cancelled",
                "END:VEVENT",
                "END:VCALENDAR",
            ],
        ),
    ];
    let raw = events_answer_with_analysis(&resources, true, Some(&window), true);
    let parsed = js_json::parse(&raw).unwrap();
    let ia = parsed.get("intervalAnalysis");
    assert_eq!(ia.get("analyzedCount").as_num(), Some(1.0));
    assert_eq!(ia.get("skippedCount").as_num(), Some(1.0));
    let JValue::Arr(conflicts) = ia.get("conflicts") else {
        panic!("expected conflicts array");
    };
    assert!(conflicts.is_empty());
    let JValue::Arr(free_slots) = ia.get("freeSlots") else {
        panic!("expected freeSlots array");
    };
    assert_eq!(free_slots.len(), 2);
    assert_eq!(
        free_slots[1].get("start").as_str(),
        Some("2026-11-16T10:00:00Z")
    );
    assert_eq!(
        free_slots[1].get("end").as_str(),
        Some("2026-11-16T12:00:00Z")
    );
}

#[test]
fn repeating_rrule_and_rdate_master_events_are_skipped() {
    let window = TimeRange {
        start: Utc::parse_rfc3339("2026-11-16T08:00:00Z").unwrap(),
        end: Utc::parse_rfc3339("2026-11-16T12:00:00Z").unwrap(),
    };

    let resources = vec![
        ical_resource(
            "personal/one-off.ics",
            &[
                "BEGIN:VCALENDAR",
                "VERSION:2.0",
                "BEGIN:VEVENT",
                "UID:qa-one-off",
                "DTSTART:20261116T090000Z",
                "DTEND:20261116T100000Z",
                "SUMMARY:QA One-off",
                "END:VEVENT",
                "END:VCALENDAR",
            ],
        ),
        ical_resource(
            "personal/weekly-rrule.ics",
            &[
                "BEGIN:VCALENDAR",
                "VERSION:2.0",
                "BEGIN:VEVENT",
                "UID:qa-rrule",
                "DTSTART:20261116T090000Z",
                "DTEND:20261116T103000Z",
                "RRULE:FREQ=WEEKLY;BYDAY=MO",
                "SUMMARY:QA Weekly RRULE",
                "END:VEVENT",
                "END:VCALENDAR",
            ],
        ),
        ical_resource(
            "personal/series-rdate.ics",
            &[
                "BEGIN:VCALENDAR",
                "VERSION:2.0",
                "BEGIN:VEVENT",
                "UID:qa-rdate",
                "DTSTART:20261116T103000Z",
                "DTEND:20261116T113000Z",
                "RDATE:20261123T103000Z",
                "SUMMARY:QA Series RDATE",
                "END:VEVENT",
                "END:VCALENDAR",
            ],
        ),
    ];

    // Direct EventView extraction confirms exact `skipped_repeating` count.
    let mut views = Vec::new();
    for res in &resources {
        let parsed_views =
            calendar_tools::objects::events_of(res.calendar_data.as_deref().unwrap()).unwrap();
        for v in parsed_views {
            views.push((res.href.clone(), v));
        }
    }
    let (intervals, stats) = extract_event_intervals(views.iter().map(|(h, v)| (h.as_str(), v)));
    assert_eq!(intervals.len(), 1);
    assert_eq!(intervals[0].id, "personal/one-off.ics");
    assert_eq!(stats.analyzed_count, 1);
    assert_eq!(stats.skipped_repeating, 2);
    assert_eq!(stats.skipped_count(), 2);

    // End-to-end summary JSON: no false conflict from RRULE master, and 10:00..12:00 is free.
    let raw = events_answer_with_analysis(&resources, true, Some(&window), true);
    let parsed = js_json::parse(&raw).unwrap();
    let ia = parsed.get("intervalAnalysis");
    assert_eq!(ia.get("analyzedCount").as_num(), Some(1.0));
    assert_eq!(ia.get("skippedCount").as_num(), Some(2.0));
    let JValue::Arr(conflicts) = ia.get("conflicts") else {
        panic!("expected conflicts array");
    };
    assert!(conflicts.is_empty());
    let JValue::Arr(free_slots) = ia.get("freeSlots") else {
        panic!("expected freeSlots array");
    };
    assert_eq!(free_slots.len(), 2);
    assert_eq!(
        free_slots[0].get("start").as_str(),
        Some("2026-11-16T08:00:00Z")
    );
    assert_eq!(
        free_slots[0].get("end").as_str(),
        Some("2026-11-16T09:00:00Z")
    );
    assert_eq!(
        free_slots[1].get("start").as_str(),
        Some("2026-11-16T10:00:00Z")
    );
    assert_eq!(
        free_slots[1].get("end").as_str(),
        Some("2026-11-16T12:00:00Z")
    );
}

#[test]
fn duration_grammar_and_rfc3339_upper_bound_enforcement() {
    let make_dur_view = |start: &str, dur: &str| EventView {
        uid: None,
        summary: Some("QA Duration".to_owned()),
        start: Some(When {
            shown: start.to_owned(),
            tz: None,
            date_only: false,
        }),
        end: None,
        duration: Some(dur.to_owned()),
        location: None,
        description: None,
        status: None,
        repeats: false,
    };

    // Valid RFC 5545 positive durations within year 0001..=9999.
    let valid_cases = [
        ("2026-11-16T09:00:00Z", "+PT30M", 1_800_i64),
        ("2026-11-16T09:00:00Z", "PT45M", 2_700_i64),
        (
            "2026-11-16T09:00:00Z",
            "P1DT2H3M4S",
            86_400 + 7_200 + 180 + 4,
        ),
        ("2026-11-16T09:00:00Z", "P2W", 14 * 86_400),
    ];
    for (idx, (start, dur, expected_secs)) in valid_cases.iter().enumerate() {
        let view = make_dur_view(start, dur);
        let (ivs, stats) = extract_event_intervals([("personal/dur.ics", &view)]);
        assert_eq!(
            stats.analyzed_count, 1,
            "valid duration case {idx} ({dur}) should be analyzed"
        );
        assert_eq!(stats.skipped_count(), 0);
        assert_eq!(ivs[0].duration_secs(), *expected_secs);
    }

    // Invalid (non-positive or exceeding year 9999 RFC 3339 bound) -> `skipped_invalid`.
    let invalid_cases = [
        ("2026-11-16T09:00:00Z", "PT0S"),
        ("2026-11-16T09:00:00Z", "P0D"),
        ("2026-11-16T09:00:00Z", "-PT30M"),
        ("2026-11-16T09:00:00Z", "P999999999999W"),
        ("9999-12-31T23:00:00Z", "PT2H"),
    ];
    for (start, dur) in invalid_cases {
        let view = make_dur_view(start, dur);
        let (ivs, stats) = extract_event_intervals([("personal/dur-invalid.ics", &view)]);
        assert!(
            ivs.is_empty(),
            "duration {dur} from {start} must be rejected"
        );
        assert_eq!(
            stats.skipped_invalid, 1,
            "duration {dur} from {start} must count as skipped_invalid"
        );
        assert_eq!(stats.skipped_count(), 1);
    }

    // Malformed RFC 5545 duration syntax -> `skipped_unparsed`.
    let malformed_cases = [
        "P",
        "PT",
        "P1DT",
        "P1H",
        "P1W2D",
        "P1WT1H",
        "P1D1W",
        "PT1M2H",
        "PT1H1H",
        "P999999999999999999D",
        "PT\u{0661}H",
    ];
    for dur in malformed_cases {
        let view = make_dur_view("2026-11-16T09:00:00Z", dur);
        let (ivs, stats) = extract_event_intervals([("personal/dur-bad.ics", &view)]);
        assert!(
            ivs.is_empty(),
            "malformed duration {dur:?} must be rejected"
        );
        assert_eq!(
            stats.skipped_unparsed, 1,
            "malformed duration {dur:?} must count as skipped_unparsed"
        );
        assert_eq!(stats.skipped_count(), 1);
    }

    // End-to-end summary JSON check: two overlapping `P999999999999W` events are skipped and
    // never emit numeric `overlapEnd` in JSON.
    let resources = vec![
        ical_resource(
            "personal/giant-1.ics",
            &[
                "BEGIN:VCALENDAR",
                "VERSION:2.0",
                "BEGIN:VEVENT",
                "UID:qa-giant-1",
                "DTSTART:20261116T090000Z",
                "DURATION:P999999999999W",
                "SUMMARY:QA Giant 1",
                "END:VEVENT",
                "END:VCALENDAR",
            ],
        ),
        ical_resource(
            "personal/giant-2.ics",
            &[
                "BEGIN:VCALENDAR",
                "VERSION:2.0",
                "BEGIN:VEVENT",
                "UID:qa-giant-2",
                "DTSTART:20261116T100000Z",
                "DURATION:P999999999999W",
                "SUMMARY:QA Giant 2",
                "END:VEVENT",
                "END:VCALENDAR",
            ],
        ),
    ];
    let raw = events_answer_with_analysis(&resources, true, None, true);
    let parsed = js_json::parse(&raw).unwrap();
    let ia = parsed.get("intervalAnalysis");
    assert_eq!(ia.get("analyzedCount").as_num(), Some(0.0));
    assert_eq!(ia.get("skippedCount").as_num(), Some(2.0));
    let JValue::Arr(conflicts) = ia.get("conflicts") else {
        panic!("expected conflicts array");
    };
    assert!(conflicts.is_empty());

    // Out-of-range window bounds passed to `analyze_events` fail safely without emitting freeSlots.
    let out_of_range = analyze_events([], Some((0, i64::MAX)), 1);
    assert!(out_of_range.free_slots.is_none());
}

#[test]
fn timestamp_parser_calendar_and_offset_edge_cases() {
    // Leap years and valid fractional RFC 3339 timestamps.
    assert!(parse_unambiguous_timestamp_secs("2000-02-29T12:00:00Z").is_some());
    assert!(parse_unambiguous_timestamp_secs("2024-02-29T12:00:00Z").is_some());
    assert_eq!(
        parse_unambiguous_timestamp_secs("2026-11-16T12:00:00.123456Z"),
        parse_unambiguous_timestamp_secs("2026-11-16T12:00:00Z")
    );
    // Per `time::Utc::parse_rfc3339` contract, leap second `:60` clamps to `:59`; `:61` is rejected.
    assert_eq!(
        parse_unambiguous_timestamp_secs("2026-11-16T23:59:60Z"),
        parse_unambiguous_timestamp_secs("2026-11-16T23:59:59Z")
    );
    assert!(parse_unambiguous_timestamp_secs("2026-11-16T23:59:61Z").is_none());

    // Malformed dates, times, offsets, and non-ASCII digits must all return None cleanly.
    let rejected = [
        "1900-02-29T12:00:00Z",
        "2026-04-31T12:00:00Z",
        "2026-00-01T12:00:00Z",
        "2026-01-00T12:00:00Z",
        "0000-01-01T00:00:00Z",
        "2026-11-16T24:00:00Z",
        "2026-11-16T12:60:00Z",
        "2026-11-16T12:00:00+24:00",
        "2026-11-16T12:00:00+25:00",
        "2026-11-16T12:00:00+05:60",
        "2026-11-16T12:00:00-05:60",
        "2026-11-16T12:00:00+0500",
        "2026-11-16T\u{0661}\u{0662}:00:00Z",
        "2026-11-16T12:00:00+\u{0660}\u{0665}:00",
    ];
    for raw in rejected {
        assert!(
            parse_unambiguous_timestamp_secs(raw).is_none(),
            "timestamp {raw:?} must be rejected"
        );
    }
}

#[test]
fn exact_cap_boundaries_for_conflicts_and_free_slots() {
    let base = Utc::parse_rfc3339("2026-11-16T00:00:00Z").unwrap().unix();

    // Helper: 1 long container + `k` disjoint short intervals inside it -> exact `k` conflicts.
    let make_star_conflicts = |k: usize| -> Vec<EventInterval> {
        let span = ((k as i64) + 2) * 120;
        let mut ivs = Vec::with_capacity(k + 1);
        ivs.push(EventInterval::new("personal/container.ics", 0, base, base + span).unwrap());
        for i in 0..k {
            let s = base + ((i as i64) + 1) * 120;
            ivs.push(
                EventInterval::new(format!("personal/item-{i:03}.ics"), i + 1, s, s + 60).unwrap(),
            );
        }
        ivs
    };

    // cap == 0: 0 conflicts -> truncated=false; 1 conflict -> truncated=true.
    let zero_c = find_conflicts_capped(&make_star_conflicts(0), 0);
    assert_eq!(zero_c.conflicts.len(), 0);
    assert!(!zero_c.truncated);

    let one_c_cap0 = find_conflicts_capped(&make_star_conflicts(1), 0);
    assert_eq!(one_c_cap0.conflicts.len(), 0);
    assert!(one_c_cap0.truncated);

    // Exact MAX_CONFLICTS (64) -> truncated=false; MAX_CONFLICTS + 1 (65) -> truncated=true.
    let exact_64_c = find_conflicts(&make_star_conflicts(MAX_CONFLICTS));
    assert_eq!(exact_64_c.conflicts.len(), MAX_CONFLICTS);
    assert!(!exact_64_c.truncated);

    let exact_65_c = find_conflicts(&make_star_conflicts(MAX_CONFLICTS + 1));
    assert_eq!(exact_65_c.conflicts.len(), MAX_CONFLICTS);
    assert!(exact_65_c.truncated);

    // Helper: `m` disjoint 60s busy intervals strictly inside [base, end) -> exact `m + 1` free slots.
    let make_gaps = |m: usize| -> (Vec<EventInterval>, i64) {
        let mut ivs = Vec::with_capacity(m);
        for i in 0..m {
            let s = base + ((i as i64) + 1) * 120;
            ivs.push(
                EventInterval::new(format!("personal/busy-{i:03}.ics"), i, s, s + 60).unwrap(),
            );
        }
        let end = base + ((m as i64) + 2) * 120;
        (ivs, end)
    };

    // cap == 0: fully covered window (0 free slots) -> truncated=false; 1 free slot -> truncated=true.
    let full_cover = vec![EventInterval::new("personal/full.ics", 0, base, base + 3600).unwrap()];
    let zero_fs = find_free_slots_capped(&full_cover, base, base + 3600, 1, 0);
    assert_eq!(zero_fs.slots.len(), 0);
    assert!(!zero_fs.truncated);

    let one_fs_cap0 = find_free_slots_capped(&[], base, base + 3600, 1, 0);
    assert_eq!(one_fs_cap0.slots.len(), 0);
    assert!(one_fs_cap0.truncated);

    // Exact MAX_FREE_SLOTS (64 = 63 busy intervals) -> truncated=false; 65 (64 busy) -> truncated=true.
    let (busy_63, end_64) = make_gaps(MAX_FREE_SLOTS - 1);
    let exact_64_fs = find_free_slots(&busy_63, base, end_64, 60);
    assert_eq!(exact_64_fs.slots.len(), MAX_FREE_SLOTS);
    assert!(!exact_64_fs.truncated);

    let (busy_64, end_65) = make_gaps(MAX_FREE_SLOTS);
    let exact_65_fs = find_free_slots(&busy_64, base, end_65, 60);
    assert_eq!(exact_65_fs.slots.len(), MAX_FREE_SLOTS);
    assert!(exact_65_fs.truncated);
}
