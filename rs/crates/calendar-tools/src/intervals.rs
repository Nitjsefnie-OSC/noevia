//! Deterministic 1D Bentley–Ottmann sweep-line conflict & free-slot analyzer and Allen's
//! 13-relation interval algebra tagger (clean-room classic 1979 Bentley–Ottmann / 1983 Allen
//! interval math).
//!
//! Pure, bounded, and strictly opt-in:
//! - Only active, non-repeating timed intervals with unambiguous UTC (`Z`) or fixed numeric
//!   offset (`±HH:MM`) timestamps and `end > start` within the RFC 3339 / `Utc` range
//!   (`0001..=9999`) are analyzed.
//! - `STATUS:CANCELLED` events, unexpanded repeating master events (`RRULE`/`RDATE`, since
//!   `calendar-tools` does not expand recurrences), all-day dates (`YYYY-MM-DD`), floating local
//!   times without an offset, named `TZID`s without a fixed offset, and
//!   malformed/zero-duration/inverted/out-of-range intervals are explicitly skipped and counted —
//!   never guessing DST, inventing timezones, or fabricating unexpanded occurrences.
//! - All arithmetic is overflow-safe and outputs are bounded by [`MAX_CONFLICTS`] and
//!   [`MAX_FREE_SLOTS`].

use crate::objects::{EventView, When};
use crate::time::{shown_ical, Date, Utc};
use std::cmp::Ordering;
use std::collections::BTreeSet;

/// Environment variable that enables opt-in interval analysis in calendar event summaries.
/// Only the exact value `"1"` enables it; anything else (unset, `""`, `"0"`, `"true"`, `" 1 "`)
/// leaves analysis completely off.
pub const INTERVAL_ANALYSIS_ENV: &str = "NOEVIA_CALENDAR_INTERVAL_ANALYSIS";

/// Maximum pairwise conflicts emitted by [`find_conflicts`].
pub const MAX_CONFLICTS: usize = 64;

/// Maximum free slots emitted by [`find_free_slots`].
pub const MAX_FREE_SLOTS: usize = 64;

/// Returns `true` if and only if `raw` is strictly `Some("1")`.
pub fn is_interval_analysis_flag_enabled(raw: Option<&str>) -> bool {
    raw == Some("1")
}

/// Reads [`INTERVAL_ANALYSIS_ENV`] and returns `true` iff it is strictly `"1"`.
pub fn interval_analysis_enabled_from_env() -> bool {
    let raw = std::env::var(INTERVAL_ANALYSIS_ENV).ok();
    is_interval_analysis_flag_enabled(raw.as_deref())
}

/// Allen's 13 mutually exclusive interval relations for non-empty half-open intervals
/// `A = [a_start, a_end)` and `B = [b_start, b_end)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum AllenRelation {
    /// `a_end < b_start`
    Before,
    /// `b_end < a_start`
    After,
    /// `a_end == b_start` (touching, NOT overlapping)
    Meets,
    /// `b_end == a_start` (touching, NOT overlapping)
    MetBy,
    /// `a_start < b_start < a_end < b_end`
    Overlaps,
    /// `b_start < a_start < b_end < a_end`
    OverlappedBy,
    /// `a_start == b_start && a_end < b_end`
    Starts,
    /// `a_start == b_start && a_end > b_end`
    StartedBy,
    /// `b_start < a_start && a_end < b_end`
    During,
    /// `a_start < b_start && b_end < a_end`
    Contains,
    /// `b_start < a_start && a_end == b_end`
    Finishes,
    /// `a_start < b_start && a_end == b_end`
    FinishedBy,
    /// `a_start == b_start && a_end == b_end`
    Equals,
}

impl AllenRelation {
    /// Whether this relation represents a strict non-empty overlap (`a_start < b_end && b_start < a_end`).
    /// Touching intervals (`Meets` / `MetBy`) are NOT overlaps.
    pub const fn is_overlap(self) -> bool {
        !matches!(self, Self::Before | Self::After | Self::Meets | Self::MetBy)
    }

    /// The converse relation (`classify_allen(b, a)`).
    pub const fn inverse(self) -> Self {
        match self {
            Self::Before => Self::After,
            Self::After => Self::Before,
            Self::Meets => Self::MetBy,
            Self::MetBy => Self::Meets,
            Self::Overlaps => Self::OverlappedBy,
            Self::OverlappedBy => Self::Overlaps,
            Self::Starts => Self::StartedBy,
            Self::StartedBy => Self::Starts,
            Self::During => Self::Contains,
            Self::Contains => Self::During,
            Self::Finishes => Self::FinishedBy,
            Self::FinishedBy => Self::Finishes,
            Self::Equals => Self::Equals,
        }
    }

    /// Compact camelCase wire name for JSON summaries.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Before => "before",
            Self::After => "after",
            Self::Meets => "meets",
            Self::MetBy => "metBy",
            Self::Overlaps => "overlaps",
            Self::OverlappedBy => "overlappedBy",
            Self::Starts => "starts",
            Self::StartedBy => "startedBy",
            Self::During => "during",
            Self::Contains => "contains",
            Self::Finishes => "finishes",
            Self::FinishedBy => "finishedBy",
            Self::Equals => "equals",
        }
    }
}

/// Classifies the exact Allen relation between half-open intervals `[a_start, a_end)` and
/// `[b_start, b_end)`. Returns `None` if either interval is empty or inverted (`end <= start`).
pub fn classify_allen(a_start: i64, a_end: i64, b_start: i64, b_end: i64) -> Option<AllenRelation> {
    if a_end <= a_start || b_end <= b_start {
        return None;
    }
    if a_end < b_start {
        return Some(AllenRelation::Before);
    }
    if b_end < a_start {
        return Some(AllenRelation::After);
    }
    if a_end == b_start {
        return Some(AllenRelation::Meets);
    }
    if b_end == a_start {
        return Some(AllenRelation::MetBy);
    }
    let relation = match (a_start.cmp(&b_start), a_end.cmp(&b_end)) {
        (Ordering::Equal, Ordering::Equal) => AllenRelation::Equals,
        (Ordering::Equal, Ordering::Less) => AllenRelation::Starts,
        (Ordering::Equal, Ordering::Greater) => AllenRelation::StartedBy,
        (Ordering::Greater, Ordering::Equal) => AllenRelation::Finishes,
        (Ordering::Less, Ordering::Equal) => AllenRelation::FinishedBy,
        (Ordering::Greater, Ordering::Less) => AllenRelation::During,
        (Ordering::Less, Ordering::Greater) => AllenRelation::Contains,
        (Ordering::Less, Ordering::Less) => AllenRelation::Overlaps,
        (Ordering::Greater, Ordering::Greater) => AllenRelation::OverlappedBy,
    };
    Some(relation)
}

/// A validated, normalized half-open UTC interval `[start_secs, end_secs)` (`end_secs > start_secs`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EventInterval {
    /// Stable identifier for the event (e.g. home-relative `href`).
    pub id: String,
    /// Position of the event in the caller's list (deterministic tie-breaker).
    pub index: usize,
    /// Inclusive UTC start timestamp (seconds since Unix epoch).
    pub start_secs: i64,
    /// Exclusive UTC end timestamp (`end_secs > start_secs`).
    pub end_secs: i64,
}

impl EventInterval {
    /// Constructs a valid half-open interval `[start_secs, end_secs)`.
    /// Returns `None` if `end_secs <= start_secs`.
    pub fn new(
        id: impl Into<String>,
        index: usize,
        start_secs: i64,
        end_secs: i64,
    ) -> Option<Self> {
        if end_secs <= start_secs {
            return None;
        }
        Some(Self {
            id: id.into(),
            index,
            start_secs,
            end_secs,
        })
    }

    /// Duration in seconds (saturating on extreme `i64` bounds).
    pub fn duration_secs(&self) -> i64 {
        self.end_secs.saturating_sub(self.start_secs)
    }
}

/// Deterministic total order for normalized intervals: `(start, end, id, index)`.
fn cmp_interval(a: &EventInterval, b: &EventInterval) -> Ordering {
    a.start_secs
        .cmp(&b.start_secs)
        .then_with(|| a.end_secs.cmp(&b.end_secs))
        .then_with(|| a.id.cmp(&b.id))
        .then_with(|| a.index.cmp(&b.index))
}

/// One strictly overlapping pair of events with exact Allen relation and overlap duration.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IntervalConflict {
    pub first_id: String,
    pub second_id: String,
    pub first_index: usize,
    pub second_index: usize,
    /// Exact Allen relation of `first` relative to `second`.
    pub relation: AllenRelation,
    pub overlap_start_secs: i64,
    pub overlap_end_secs: i64,
    pub overlap_secs: i64,
    pub overlap_minutes: i64,
}

/// Output of [`find_conflicts`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ConflictsResult {
    pub conflicts: Vec<IntervalConflict>,
    /// `true` when additional overlapping pairs existed past the configured cap.
    pub truncated: bool,
}

/// One maximal disjoint free window `[start_secs, end_secs)` inside a query window.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FreeSlot {
    pub start_secs: i64,
    pub end_secs: i64,
    pub duration_secs: i64,
    pub duration_minutes: i64,
}

/// Output of [`find_free_slots`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FreeSlotsResult {
    pub slots: Vec<FreeSlot>,
    /// `true` when additional qualifying free slots existed past the configured cap.
    pub truncated: bool,
}

/// Counts of analyzed vs. skipped events during fail-safe extraction.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ExtractionStats {
    pub analyzed_count: usize,
    pub skipped_all_day: usize,
    pub skipped_cancelled: usize,
    pub skipped_repeating: usize,
    pub skipped_unparsed: usize,
    pub skipped_invalid: usize,
}

impl ExtractionStats {
    /// Total skipped events across all reasons.
    pub fn skipped_count(&self) -> usize {
        self.skipped_all_day
            .saturating_add(self.skipped_cancelled)
            .saturating_add(self.skipped_repeating)
            .saturating_add(self.skipped_unparsed)
            .saturating_add(self.skipped_invalid)
    }
}

/// Combined deterministic analysis result attached when `NOEVIA_CALENDAR_INTERVAL_ANALYSIS == "1"`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct IntervalAnalysis {
    pub conflicts: Vec<IntervalConflict>,
    pub conflicts_truncated: bool,
    pub free_slots: Option<Vec<FreeSlot>>,
    pub free_slots_truncated: bool,
    pub stats: ExtractionStats,
}

impl IntervalAnalysis {
    /// Whether either `conflicts` or `free_slots` hit its output cap.
    pub fn truncated(&self) -> bool {
        self.conflicts_truncated || self.free_slots_truncated
    }
}

/// Parses an unambiguous UTC (`Z`) or fixed numeric offset (`±HH:MM`) timestamp into Unix seconds.
///
/// Accepts RFC 3339 timestamps (`YYYY-MM-DDTHH:MM:SS[.frac](Z|±HH:MM)`) and compact iCalendar
/// UTC timestamps (`YYYYMMDDTHHMMSSZ`). Explicitly rejects date-only strings (`YYYY-MM-DD`) and
/// floating local timestamps without an offset.
pub fn parse_unambiguous_timestamp_secs(text: &str) -> Option<i64> {
    let trimmed = text.trim();
    if let Some(utc) = Utc::parse_rfc3339(trimmed) {
        return Some(utc.unix());
    }
    // Also accept compact iCalendar UTC form `YYYYMMDDTHHMMSSZ` (shown_ical keeps `Z`,
    // drops floating times without `Z` which parse_rfc3339 then rejects).
    if let Some(shown) = shown_ical(trimmed) {
        if let Some(utc) = Utc::parse_rfc3339(&shown) {
            return Some(utc.unix());
        }
    }
    None
}

fn is_all_day_when(when: &When) -> bool {
    when.date_only || Date::parse(when.shown.trim()).is_some()
}

/// Parses a `When` only if it is timed, has no named `TZID` conflict, and carries an unambiguous
/// UTC (`Z`) or fixed numeric offset (`±HH:MM`).
fn parse_when_utc_secs(when: &When) -> Option<i64> {
    if is_all_day_when(when) || when.tz.is_some() {
        return None;
    }
    parse_unambiguous_timestamp_secs(&when.shown)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DurationParse {
    Positive(i64),
    Invalid,
    Malformed,
}

/// Parses a strict RFC 5545 duration (`[+-]P(<n>W | [<n>D][T[<n>H][<n>M][<n>S]])`) into positive
/// seconds. Used only for unambiguous UTC/fixed-offset start timestamps when `DTEND` is absent.
fn parse_ical_duration_secs(raw: &str) -> DurationParse {
    let trimmed = raw.trim();
    let (negative, rest) = if let Some(s) = trimmed.strip_prefix('-') {
        (true, s)
    } else if let Some(s) = trimmed.strip_prefix('+') {
        (false, s)
    } else {
        (false, trimmed)
    };
    let Some(mut rest) = rest.strip_prefix('P') else {
        return DurationParse::Malformed;
    };
    if rest.is_empty() {
        return DurationParse::Malformed;
    }

    fn take_num(s: &str) -> Option<(i64, &str)> {
        let len = s.bytes().take_while(u8::is_ascii_digit).count();
        if len == 0 || len > 12 {
            return None;
        }
        let (head, tail) = s.split_at_checked(len)?;
        let value = head.parse::<i64>().ok()?;
        Some((value, tail))
    }

    let mut total: i64 = 0;
    let mut saw_component = false;
    let mut in_time = false;
    let mut last_rank: u8 = 0;

    while !rest.is_empty() {
        if let Some(after_t) = rest.strip_prefix('T') {
            if in_time || after_t.is_empty() {
                return DurationParse::Malformed;
            }
            in_time = true;
            rest = after_t;
            continue;
        }
        let Some((num, after_num)) = take_num(rest) else {
            return DurationParse::Malformed;
        };
        let mut chars = after_num.chars();
        let Some(unit) = chars.next() else {
            return DurationParse::Malformed;
        };
        rest = chars.as_str();

        let (rank, factor): (u8, i64) = match (in_time, unit) {
            // `W` must be the sole duration component per RFC 5545 §3.3.6.
            (false, 'W') if !saw_component && rest.is_empty() => (1, 7 * 86_400),
            (false, 'D') => (2, 86_400),
            (true, 'H') => (3, 3_600),
            (true, 'M') => (4, 60),
            (true, 'S') => (5, 1),
            _ => return DurationParse::Malformed,
        };
        if rank <= last_rank {
            return DurationParse::Malformed;
        }
        last_rank = rank;
        saw_component = true;

        let Some(part) = num.checked_mul(factor) else {
            return DurationParse::Invalid;
        };
        let Some(next_total) = total.checked_add(part) else {
            return DurationParse::Invalid;
        };
        total = next_total;
    }

    if !saw_component {
        return DurationParse::Malformed;
    }
    if negative || total <= 0 {
        DurationParse::Invalid
    } else {
        DurationParse::Positive(total)
    }
}

fn is_cancelled_status(status: Option<&str>) -> bool {
    status.is_some_and(|s| s.trim().eq_ignore_ascii_case("CANCELLED"))
}

/// Extracts normalized UTC half-open intervals from `(id, &EventView)` pairs, counting every
/// skipped event by reason (`STATUS:CANCELLED`, unexpanded repeating masters with `RRULE`/`RDATE`,
/// all-day dates, floating/named-TZID/malformed timestamps, and non-positive/inverted/out-of-range
/// intervals).
pub fn extract_event_intervals<'a, I>(events: I) -> (Vec<EventInterval>, ExtractionStats)
where
    I: IntoIterator<Item = (&'a str, &'a EventView)>,
{
    let mut intervals = Vec::new();
    let mut stats = ExtractionStats::default();

    for (index, (id, view)) in events.into_iter().enumerate() {
        if is_cancelled_status(view.status.as_deref()) {
            stats.skipped_cancelled += 1;
            continue;
        }
        if view.repeats {
            stats.skipped_repeating += 1;
            continue;
        }
        let Some(start_when) = view.start.as_ref() else {
            stats.skipped_unparsed += 1;
            continue;
        };
        if is_all_day_when(start_when) {
            stats.skipped_all_day += 1;
            continue;
        }
        if let Some(end_when) = view.end.as_ref() {
            if is_all_day_when(end_when) {
                stats.skipped_all_day += 1;
                continue;
            }
        }

        let Some(start_secs) = parse_when_utc_secs(start_when) else {
            stats.skipped_unparsed += 1;
            continue;
        };

        let end_secs = if let Some(end_when) = view.end.as_ref() {
            let Some(end_secs) = parse_when_utc_secs(end_when) else {
                stats.skipped_unparsed += 1;
                continue;
            };
            end_secs
        } else if let Some(dur) = view.duration.as_deref() {
            match parse_ical_duration_secs(dur) {
                DurationParse::Positive(delta) => match start_secs
                    .checked_add(delta)
                    .filter(|&end_secs| Utc::from_unix(end_secs).is_some())
                {
                    Some(end_secs) => end_secs,
                    None => {
                        stats.skipped_invalid += 1;
                        continue;
                    }
                },
                DurationParse::Invalid => {
                    stats.skipped_invalid += 1;
                    continue;
                }
                DurationParse::Malformed => {
                    stats.skipped_unparsed += 1;
                    continue;
                }
            }
        } else {
            stats.skipped_unparsed += 1;
            continue;
        };

        let Some(interval) = EventInterval::new(id, index, start_secs, end_secs) else {
            stats.skipped_invalid += 1;
            continue;
        };
        intervals.push(interval);
        stats.analyzed_count += 1;
    }

    (intervals, stats)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct SweepPoint {
    time: i64,
    /// `false` = interval end, `true` = interval start.
    /// Ends sort before starts at identical timestamps so half-open touching intervals (`Meets`)
    /// are removed from the active set before the next interval starts.
    is_start: bool,
    rank: usize,
}

impl Ord for SweepPoint {
    fn cmp(&self, other: &Self) -> Ordering {
        self.time
            .cmp(&other.time)
            .then_with(|| self.is_start.cmp(&other.is_start))
            .then_with(|| self.rank.cmp(&other.rank))
    }
}

impl PartialOrd for SweepPoint {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// Deterministic $O(n \log n + k)$ 1D Bentley–Ottmann sweep-line finding all strictly overlapping
/// interval pairs (`a.start < b.end && b.start < a.end`).
///
/// - Touching intervals (`a.end == b.start`) are `Meets`, NOT conflicts.
/// - Invalid intervals (`end_secs <= start_secs`) are silently ignored.
/// - Emits at most `max_conflicts` pairs and sets `truncated = true` if any further conflict
///   exists, preventing $O(n^2)$ output blowup on adversarial all-overlapping inputs.
pub fn find_conflicts_capped(intervals: &[EventInterval], max_conflicts: usize) -> ConflictsResult {
    let mut sorted: Vec<&EventInterval> = intervals
        .iter()
        .filter(|iv| iv.end_secs > iv.start_secs)
        .collect();
    if sorted.len() < 2 {
        return ConflictsResult::default();
    }
    sorted.sort_by(|a, b| cmp_interval(a, b));

    let mut points = Vec::with_capacity(sorted.len().saturating_mul(2));
    for (rank, iv) in sorted.iter().enumerate() {
        points.push(SweepPoint {
            time: iv.start_secs,
            is_start: true,
            rank,
        });
        points.push(SweepPoint {
            time: iv.end_secs,
            is_start: false,
            rank,
        });
    }
    points.sort();

    let mut active: BTreeSet<usize> = BTreeSet::new();
    let mut conflicts = Vec::new();
    let mut truncated = false;

    'sweep: for point in points {
        if !point.is_start {
            active.remove(&point.rank);
            continue;
        }
        let Some(&second) = sorted.get(point.rank) else {
            continue;
        };
        for &first_rank in &active {
            if conflicts.len() >= max_conflicts {
                truncated = true;
                break 'sweep;
            }
            let Some(&first) = sorted.get(first_rank) else {
                continue;
            };
            let Some(relation) = classify_allen(
                first.start_secs,
                first.end_secs,
                second.start_secs,
                second.end_secs,
            ) else {
                continue;
            };
            let overlap_start_secs = first.start_secs.max(second.start_secs);
            let overlap_end_secs = first.end_secs.min(second.end_secs);
            let overlap_secs = overlap_end_secs.saturating_sub(overlap_start_secs);
            conflicts.push(IntervalConflict {
                first_id: first.id.clone(),
                second_id: second.id.clone(),
                first_index: first.index,
                second_index: second.index,
                relation,
                overlap_start_secs,
                overlap_end_secs,
                overlap_secs,
                overlap_minutes: overlap_secs / 60,
            });
        }
        active.insert(point.rank);
    }

    ConflictsResult {
        conflicts,
        truncated,
    }
}

/// Calls [`find_conflicts_capped`] with [`MAX_CONFLICTS`].
pub fn find_conflicts(intervals: &[EventInterval]) -> ConflictsResult {
    find_conflicts_capped(intervals, MAX_CONFLICTS)
}

/// Deterministic $O(n \log n)$ free-slot finder over `[window_start_secs, window_end_secs)`.
///
/// Merges overlapping and adjacent busy intervals, clamps them to the query window, and emits
/// sorted disjoint free windows whose duration is at least `min_duration_secs` (minimum 1 second).
/// Emits at most `max_slots` slots and sets `truncated = true` if more qualifying slots exist.
pub fn find_free_slots_capped(
    intervals: &[EventInterval],
    window_start_secs: i64,
    window_end_secs: i64,
    min_duration_secs: i64,
    max_slots: usize,
) -> FreeSlotsResult {
    if window_end_secs <= window_start_secs {
        return FreeSlotsResult::default();
    }
    let min_dur = min_duration_secs.max(1);

    let mut busy: Vec<(i64, i64)> = intervals
        .iter()
        .filter(|iv| iv.end_secs > iv.start_secs)
        .filter_map(|iv| {
            let start = iv.start_secs.max(window_start_secs);
            let end = iv.end_secs.min(window_end_secs);
            (start < end).then_some((start, end))
        })
        .collect();
    busy.sort_unstable();

    let mut slots = Vec::new();
    let mut truncated = false;
    let mut cursor = window_start_secs;

    for (busy_start, busy_end) in busy {
        if busy_start > cursor {
            let duration_secs = busy_start.saturating_sub(cursor);
            if duration_secs >= min_dur {
                if slots.len() >= max_slots {
                    truncated = true;
                    return FreeSlotsResult { slots, truncated };
                }
                slots.push(FreeSlot {
                    start_secs: cursor,
                    end_secs: busy_start,
                    duration_secs,
                    duration_minutes: duration_secs / 60,
                });
            }
        }
        if busy_end > cursor {
            cursor = busy_end;
        }
    }

    if window_end_secs > cursor {
        let duration_secs = window_end_secs.saturating_sub(cursor);
        if duration_secs >= min_dur {
            if slots.len() >= max_slots {
                truncated = true;
            } else {
                slots.push(FreeSlot {
                    start_secs: cursor,
                    end_secs: window_end_secs,
                    duration_secs,
                    duration_minutes: duration_secs / 60,
                });
            }
        }
    }

    FreeSlotsResult { slots, truncated }
}

/// Calls [`find_free_slots_capped`] with [`MAX_FREE_SLOTS`].
pub fn find_free_slots(
    intervals: &[EventInterval],
    window_start_secs: i64,
    window_end_secs: i64,
    min_duration_secs: i64,
) -> FreeSlotsResult {
    find_free_slots_capped(
        intervals,
        window_start_secs,
        window_end_secs,
        min_duration_secs,
        MAX_FREE_SLOTS,
    )
}

/// Runs full conflict and optional free-slot analysis on `(id, &EventView)` pairs.
///
/// Only windows with `end > start` and valid RFC 3339 / `Utc` bounds (`0001..=9999`) emit
/// `free_slots`.
pub fn analyze_events<'a, I>(
    events: I,
    window: Option<(i64, i64)>,
    min_free_slot_secs: i64,
) -> IntervalAnalysis
where
    I: IntoIterator<Item = (&'a str, &'a EventView)>,
{
    let (intervals, stats) = extract_event_intervals(events);
    let conflicts = find_conflicts(&intervals);
    let (free_slots, free_slots_truncated) = match window {
        Some((start, end))
            if end > start && Utc::from_unix(start).is_some() && Utc::from_unix(end).is_some() =>
        {
            let res = find_free_slots(&intervals, start, end, min_free_slot_secs);
            (Some(res.slots), res.truncated)
        }
        _ => (None, false),
    };
    IntervalAnalysis {
        conflicts: conflicts.conflicts,
        conflicts_truncated: conflicts.truncated,
        free_slots,
        free_slots_truncated,
        stats,
    }
}
