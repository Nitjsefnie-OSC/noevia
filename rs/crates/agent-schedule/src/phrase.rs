//! Plain language to a schedule, by fixed rules (no model): "every weekday at 8", "brief me every day at 7am",
//! "every Monday 9:30", a bare five-field rule.
//!
//! The reading is deliberately strict. A phrase that could mean two things is refused with a question and
//! the wordings that would settle it, never guessed:
//! - a bare hour 1 to 6 ("every day at 6") is 6am or 6pm; 7 to 11 is the morning, 12 is noon;
//! - a day name alone ("on Friday") is one time or every week;
//! - a frequency with no time ("every morning"), a time with no frequency ("at 8"), two frequencies, two times;
//! - a one-time reminder ("tomorrow at 9") is not a schedule at all.
//!
//! What is left of the phrase after the schedule words is the task ("remind me to water the plants"); a task that
//! only asks for the daily brief ("brief me") is [`Kind::Brief`].

use crate::cron::{Cron, RuleError, MAX_PER_DAY, MIN_GAP_MINUTES};
use regex::Regex;
use std::sync::OnceLock;

/// Longest phrase read.
pub const MAX_PHRASE: usize = 600;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// The user's daily brief.
    Brief,
    /// A free-text task for the agent.
    Task,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Parsed {
    pub rule: Cron,
    pub kind: Kind,
    /// What to do, when the phrase said ("remind me to water the plants"); `None` for a brief or a bare rule.
    pub task: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PhraseError {
    Empty,
    TooLong,
    /// Could mean two things: say which.
    Ambiguous {
        reason: String,
        suggestions: Vec<String>,
    },
    /// Understood, but not something a schedule can do.
    Unsupported {
        reason: String,
    },
    /// More than [`MAX_PER_DAY`] times a day.
    TooFrequent {
        per_day: usize,
    },
    /// Two consecutive runs are less than [`MIN_GAP_MINUTES`] minutes apart.
    GapTooShort {
        gap_minutes: usize,
    },
    /// Nothing in it reads as a schedule.
    Unparsed,
}

impl PhraseError {
    pub fn code(&self) -> &'static str {
        match self {
            PhraseError::Empty => "empty",
            PhraseError::TooLong => "too_long",
            PhraseError::Ambiguous { .. } => "ambiguous",
            PhraseError::Unsupported { .. } => "unsupported",
            PhraseError::TooFrequent { .. } | PhraseError::GapTooShort { .. } => "too_frequent",
            PhraseError::Unparsed => "unparsed",
        }
    }

    pub fn message(&self) -> String {
        match self {
            PhraseError::Empty => "Say when it should happen, for example \"every weekday at 8\".".to_owned(),
            PhraseError::TooLong => format!("That is longer than {MAX_PHRASE} characters."),
            PhraseError::Ambiguous { reason, .. } => reason.clone(),
            PhraseError::Unsupported { reason } => reason.clone(),
            PhraseError::TooFrequent { per_day } => format!(
                "That would run {per_day} times a day; the most a schedule may run is {MAX_PER_DAY}."
            ),
            PhraseError::GapTooShort { gap_minutes } => {
                let unit = if *gap_minutes == 1 {
                    "minute"
                } else {
                    "minutes"
                };
                format!(
                    "That would run only {gap_minutes} {unit} apart; leave at least {MIN_GAP_MINUTES} minutes between runs."
                )
            }
            PhraseError::Unparsed => {
                "I could not find a schedule in that. Try \"every weekday at 8\" or \"every Monday at 9:30\".".to_owned()
            }
        }
    }

    pub fn suggestions(&self) -> Vec<String> {
        match self {
            PhraseError::Ambiguous { suggestions, .. } => suggestions.clone(),
            PhraseError::TooFrequent { .. } | PhraseError::GapTooShort { .. } => vec![
                "every hour".to_owned(),
                "every 2 hours".to_owned(),
                "every day at 8am".to_owned(),
            ],
            _ => Vec::new(),
        }
    }
}

fn ambiguous(reason: &str, suggestions: &[&str]) -> PhraseError {
    PhraseError::Ambiguous {
        reason: reason.to_owned(),
        suggestions: suggestions.iter().map(|s| (*s).to_owned()).collect(),
    }
}

fn unsupported(reason: &str) -> PhraseError {
    PhraseError::Unsupported {
        reason: reason.to_owned(),
    }
}

// ── patterns (compiled once; a pattern that failed to compile reads nothing, which refuses the phrase) ──

macro_rules! pattern {
    ($name:ident, $re:expr) => {
        fn $name() -> Option<&'static Regex> {
            static CELL: OnceLock<Option<Regex>> = OnceLock::new();
            CELL.get_or_init(|| Regex::new($re).ok()).as_ref()
        }
    };
}

const DAY: &str = r"(?:mon(?:day)?|tue(?:s(?:day)?)?|wed(?:nesday)?|thu(?:r(?:s(?:day)?)?)?|fri(?:day)?|sat(?:urday)?|sun(?:day)?)s?";

pattern!(
    re_weekday,
    r"\b(?:(?:every|each|on|all)\s+)?(?:weekdays?|work\s?days?|working\s+days?|business\s+days?)\b"
);
pattern!(re_weekend, r"\b(?:(?:every|each|on)\s+)?weekends?\b");
pattern!(
    re_daily,
    r"\bevery\s+single\s+day\b|\beach\s+and\s+every\s+day\b|\bevery\s+day\s+of\s+the\s+week\b|\bevery\s*day\b|\beveryday\b|\beach\s+day\b|\bonce\s+(?:a|per)\s+day\b|\bonce\s+daily\b|\bdaily\b|\b(?:7|seven)\s+days\s+a\s+week\b|\b(?:every|each)\s+(?:morning|afternoon|evening|night)s?\b"
);
pattern!(
    re_weeknight,
    r"\b(?:(?:every|each|on|all)\s+)?weeknights?\b"
);
pattern!(
    re_fallback_daily,
    r"^(?:on\s+)?(all\s+week(?:\s+long)?|nightly|mornings|afternoons|evenings|nights)\b"
);
pattern!(
    re_hourly,
    r"\bevery\s+(?:(\d+|two|three|four|five|six|eight|twelve|twenty[- ]four|other|couple(?:\s+of)?)\s+)?hours?\b|\bonce\s+(?:an|per|every)\s+hour\b|\b(?:at\s+the\s+)?(top|bottom)\s+of\s+(?:every|the)\s+hour\b|\bhourly\b"
);
pattern!(
    re_hourly_offset,
    r"^\s*(?:on\s+the\s+(hour|half[- ]hour)|at\s+(?:the\s+(hour|half[- ]hour)|:(\d{2})))\b"
);
pattern!(
    re_sub_hour,
    r"\bevery\s+half[- ]hour\b|\bhalf[- ]hourly\b|\btwice\s+(?:an|per)\s+hour\b|\bevery\s+quarter[- ]hour\b"
);
pattern!(
    re_monthly,
    r"\b(?:monthly|every\s+month|each\s+month|once\s+(?:a|per)\s+month)\b"
);
pattern!(
    re_monthly_of,
    r"\b(?:(?:on|the|day)\s+)*((?:\d{1,2}(?:st|nd|rd|th)?|first|second|third|fourth|fifth|tenth|fifteenth|twentieth)(?:(?:\s*,\s*and\s+|\s*,\s*|\s+and\s+|\s*&\s*)(?:the\s+)?(?:\d{1,2}(?:st|nd|rd|th)?|first|second|third|fourth|fifth|tenth|fifteenth|twentieth))*)\s+(?:day\s+)?of\s+(?:every|each)\s+month\b"
);
pattern!(
    re_month_day_list,
    r"\bon\s+(?:the\s+)?((?:\d{1,2}(?:st|nd|rd|th)|first|second|third|fourth|fifth|tenth|fifteenth|twentieth)(?:(?:\s*,\s*and\s+|\s*,\s*|\s+and\s+|\s*&\s*)(?:the\s+)?(?:\d{1,2}(?:st|nd|rd|th)|first|second|third|fourth|fifth|tenth|fifteenth|twentieth))*)\b|\b(?:the\s+)?(\d{1,2}(?:st|nd|rd|th)(?:(?:\s*,\s*and\s+|\s*,\s*|\s+and\s+|\s*&\s*)(?:the\s+)?\d{1,2}(?:st|nd|rd|th))*)\b|\b(on\s+)?day\s+(\d{1,2})\b"
);
pattern!(
    re_month_day_single,
    r"\b(?:on\s+)?(?:the\s+)?(\d{1,2})(?:st|nd|rd|th)\b"
);
pattern!(
    re_month_day_token,
    r"\b(\d{1,2})(?:st|nd|rd|th)?\b|\b(first|second|third|fourth|fifth|tenth|fifteenth|twentieth)\b"
);
pattern!(
    re_every_few_hours,
    r"\bevery\s+few\s+hours\b"
);
pattern!(
    re_every_week_bare,
    r"\b(?:every|each)\s+week\b|\bweekly\b|\bonce\s+(?:a|per)\s+week\b"
);
pattern!(
    re_n_times_daily,
    r"\b(twice|three\s+times)\s+(?:a\s+day|daily|per\s+day)\b"
);
pattern!(
    re_look_verb_before_at,
    r"\b(?:look|glance|stare|peek|peer)\s*$"
);
pattern!(
    re_month_day_after_ok,
    r"^\s*(?:$|[,;.]|at\b|@|of\b|every\b|each\b)"
);

fn re_days() -> Option<&'static Regex> {
    static CELL: OnceLock<Option<Regex>> = OnceLock::new();
    CELL.get_or_init(|| {
        let sep = r"(?:\s*,\s*and\s+|\s*,\s*|\s+and\s+|\s*&\s*|\s*/\s*|\s+\+\s+)";
        Regex::new(&format!(
            r"\b(?:every|each)\s+(?:{DAY})(?:{sep}(?:{DAY}))*\b"
        ))
        .ok()
    })
    .as_ref()
}
fn re_plural_days() -> Option<&'static Regex> {
    static CELL: OnceLock<Option<Regex>> = OnceLock::new();
    CELL.get_or_init(|| {
        let plural = r"(?:mondays|tuesdays|wednesdays|thursdays|fridays|saturdays|sundays)";
        let sep = r"(?:\s*,\s*and\s+|\s*,\s*|\s+and\s+|\s*&\s*|\s*/\s*|\s+\+\s+)";
        Regex::new(&format!(r"\b(?:on\s+)?{plural}(?:{sep}{plural})*\b")).ok()
    })
    .as_ref()
}
fn re_weekly_days() -> Option<&'static Regex> {
    static CELL: OnceLock<Option<Regex>> = OnceLock::new();
    CELL.get_or_init(|| {
        let sep = r"(?:\s*,\s*and\s+|\s*,\s*|\s+and\s+|\s*&\s*|\s*/\s*|\s+\+\s+)";
        Regex::new(&format!(
            r"\b(?:weekly|once\s+(?:a|per)\s+week|every\s+week|each\s+week)(?:\s+on)?\s+(?:{DAY})(?:{sep}(?:{DAY}))*\b"
        ))
        .ok()
    })
    .as_ref()
}
fn re_day_range_prefixed() -> Option<&'static Regex> {
    static CELL: OnceLock<Option<Regex>> = OnceLock::new();
    CELL.get_or_init(|| {
        Regex::new(&format!(
            r"\b(?:(?:every\s+week|each\s+week|weekly|once\s+(?:a|per)\s+week)(?:\s+on)?|every|each|on)\s+({DAY})(?:\s*(?:-|–)\s*|\s+(?:to|through|thru)\s+)({DAY})\b"
        ))
        .ok()
    })
    .as_ref()
}
fn re_day_range_bare() -> Option<&'static Regex> {
    static CELL: OnceLock<Option<Regex>> = OnceLock::new();
    CELL.get_or_init(|| {
        Regex::new(&format!(
            r"\b({DAY})(?:\s*(?:-|–)\s*|\s+(?:to|through|thru)\s+)({DAY})\b"
        ))
        .ok()
    })
    .as_ref()
}
fn re_day_token() -> Option<&'static Regex> {
    static CELL: OnceLock<Option<Regex>> = OnceLock::new();
    CELL.get_or_init(|| Regex::new(&format!(r"\b{DAY}\b")).ok())
        .as_ref()
}
fn re_lone_day() -> Option<&'static Regex> {
    static CELL: OnceLock<Option<Regex>> = OnceLock::new();
    CELL.get_or_init(|| Regex::new(&format!(r"\b(?:on\s+)?(?:next\s+|this\s+)?(?:{DAY})\b")).ok())
        .as_ref()
}

// Times.
pattern!(
    re_time_relative,
    r"(?:\bat\s+|@\s*)?\b(?:(half)\s+(past|after)|(quarter)\s+(past|after|to|til|'til))\s+(noon\b|midday\b|midnight\b|(\d{1,2})(?:\s*([ap])\.?m\b\.?|\b)|(one|two|three|four|five|six|seven|eight|nine|ten|eleven|twelve)(?:\s*([ap])\.?m\b\.?|\b))"
);
pattern!(
    re_time_meridiem,
    r"(?:\bat\s+|@\s*)?\b(\d{1,2})(?::(\d{2}))?\s*([ap])\.?m\b\.?"
);
pattern!(re_time_colon, r"(?:\bat\s+|@\s*)?\b(\d{1,2}):(\d{2})\b");
pattern!(re_time_oclock, r"(?:\bat\s+|@\s*)?\b(\d{1,2})\s*o'?clock\b");
pattern!(
    re_time_word_explicit,
    r"(?:\bat\s+|@\s*)\b(one|two|three|four|five|six|seven|eight|nine|ten|eleven|twelve)(?:\s+(fifteen|thirty|forty[- ]five)(?:\s*([ap])\.?m\b\.?)?|\s*([ap])\.?m\b\.?|\s*o'?clock\b)"
);
pattern!(
    re_time_word_bare,
    r"(?:\bat\s+|@\s*)\b(one|two|three|four|five|six|seven|eight|nine|ten|eleven|twelve)\b"
);
pattern!(
    re_time_military_explicit,
    r"(?:\bat\s+|@\s*)\b(?:([01]\d|2[0-3])([0-5]\d)\s*(?:hrs?|hours?)\b|(0\d)([0-5]\d)\b)"
);
pattern!(
    re_time_military_bare,
    r"(?:\bat\s+|@\s*)\b(1\d|2[0-3])([0-5]\d)\b"
);
pattern!(re_time_bare, r"(?:\bat\s*|@\s*)(\d{1,2})\b");
pattern!(re_time_word, r"\b(noon|midday|midnight)\b");

// Day parts that belong to the schedule words (not a stray "morning" inside the task).
pattern!(
    re_part_in_the,
    r"\bin\s+the\s+(morning|afternoon|evening)\b|\bat\s+(night)\b"
);
pattern!(
    re_part_after_day,
    r"\b(?:(?:mon|tues|wednes|thurs|fri|satur|sun)day|weekday|weekend)s?\s+(morning|afternoon|evening|night)s?\b"
);

// Refused outright.
pattern!(
    re_interval,
    r"\bevery\s+other\b|\bbi-?weekly\b|\bfortnight(?:ly)?\b|\bquarterly\b|\byearly\b|\bannual(?:ly)?\b|\bevery\s+year\b|\bevery\s+(\d+)\s*(minutes?|mins?|seconds?|secs?|days?|weeks?|months?|years?)\b|\bevery\s+(minute|second)\b"
);
pattern!(
    re_ordinal_weekday,
    r"\b(?:every|on\s+the|each)\s+(?:first|second|third|fourth|fifth|last)\s+(?:mon|tue|wed|thu|fri|sat|sun)"
);
pattern!(
    re_exclusion,
    r"\b(?:except|excluding|but\s+not|apart\s+from|skip(?:ping)?)\b"
);
pattern!(
    re_one_off,
    r"\b(?:tomorrow|tonight|today|once|one[- ]?time|next\s+(?:week|month|year|mon|tue|wed|thu|fri|sat|sun)\w*|this\s+(?:morning|afternoon|evening|week|weekend)|in\s+\d+\s*(?:minutes?|mins?|hours?|days?|weeks?)|on\s+\d{1,2}[/.-]\d{1,2}|on\s+(?:jan|feb|mar|apr|may|jun|jul|aug|sep|oct|nov|dec)[a-z]*\s+\d{1,2})\b"
);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Part {
    Morning,
    Afternoon,
    Evening,
    Night,
}

fn part_of(word: &str) -> Option<Part> {
    match word {
        "morning" => Some(Part::Morning),
        "afternoon" => Some(Part::Afternoon),
        "evening" => Some(Part::Evening),
        "night" => Some(Part::Night),
        _ => None,
    }
}

/// A span of the phrase the schedule words used (byte offsets; the lower-cased text keeps the original's).
type Span = (usize, usize);

struct Time {
    span: Span,
    hour: u32,
    minute: u32,
    meridiem: Option<char>,
    /// "noon" / "midnight": already exact.
    exact: bool,
    /// Relative adjustment in minutes (e.g. +30 for "half past", -15 for "quarter to").
    offset_minutes: i32,
}

fn word_hour_value(word: &str) -> Option<u32> {
    match word {
        "one" => Some(1),
        "two" => Some(2),
        "three" => Some(3),
        "four" => Some(4),
        "five" => Some(5),
        "six" => Some(6),
        "seven" => Some(7),
        "eight" => Some(8),
        "nine" => Some(9),
        "ten" => Some(10),
        "eleven" => Some(11),
        "twelve" => Some(12),
        _ => None,
    }
}

fn word_minute_value(word: &str) -> Option<u32> {
    match word {
        "fifteen" => Some(15),
        "thirty" => Some(30),
        "forty-five" | "forty five" => Some(45),
        _ => None,
    }
}

fn hour_word_interval(raw: &str) -> Option<u32> {
    if let Ok(n) = raw.parse::<u32>() {
        return Some(n);
    }
    match raw {
        "two" | "other" => Some(2),
        "couple" | "couple of" => Some(2),
        "three" => Some(3),
        "four" => Some(4),
        "five" => Some(5),
        "six" => Some(6),
        "eight" => Some(8),
        "twelve" => Some(12),
        "twenty-four" | "twenty four" => Some(24),
        s if s.starts_with("couple") => Some(2),
        _ => None,
    }
}

fn ordinal_day_value(token: &str) -> Option<u32> {
    match token {
        "first" => Some(1),
        "second" => Some(2),
        "third" => Some(3),
        "fourth" => Some(4),
        "fifth" => Some(5),
        "tenth" => Some(10),
        "fifteenth" => Some(15),
        "twentieth" => Some(20),
        other => other.parse::<u32>().ok(),
    }
}

fn overlaps(a: Span, b: Span) -> bool {
    a.0 < b.1 && b.0 < a.1
}

fn num(s: Option<regex::Match<'_>>) -> Option<u32> {
    s.and_then(|m| m.as_str().parse::<u32>().ok())
}

fn push(t: Time, out: &mut Vec<Time>) {
    if !out.iter().any(|o| overlaps(o.span, t.span)) {
        out.push(t);
    }
}

fn find_times(lower: &str, has_hourly: bool) -> Vec<Time> {
    let mut out: Vec<Time> = Vec::new();
    if let Some(re) = re_time_relative() {
        for c in re.captures_iter(lower) {
            let (Some(all), Some(amt), Some(dir), Some(base)) = (
                c.get(0),
                c.get(1).or_else(|| c.get(3)),
                c.get(2).or_else(|| c.get(4)),
                c.get(5),
            ) else {
                continue;
            };
            let mag: i32 = if amt.as_str() == "half" { 30 } else { 15 };
            let offset_minutes = if matches!(dir.as_str(), "to" | "til" | "'til") {
                -mag
            } else {
                mag
            };
            let (hour, meridiem, exact) = match base.as_str() {
                "midnight" => (0, None, true),
                "noon" | "midday" => (12, None, true),
                _ => {
                    if let Some(h) = num(c.get(6)) {
                        let ap = c.get(7).and_then(|x| x.as_str().chars().next());
                        (h, ap, false)
                    } else if let Some(h) = c.get(8).and_then(|m| word_hour_value(m.as_str())) {
                        let ap = c.get(9).and_then(|x| x.as_str().chars().next());
                        (h, ap, false)
                    } else {
                        continue;
                    }
                }
            };
            push(
                Time {
                    span: (all.start(), all.end()),
                    hour,
                    minute: 0,
                    meridiem,
                    exact,
                    offset_minutes,
                },
                &mut out,
            );
        }
    }
    if let Some(re) = re_time_meridiem() {
        for c in re.captures_iter(lower) {
            let (Some(all), Some(h)) = (c.get(0), num(c.get(1))) else {
                continue;
            };
            let m = num(c.get(2)).unwrap_or(0);
            let ap = c.get(3).and_then(|x| x.as_str().chars().next());
            push(
                Time {
                    span: (all.start(), all.end()),
                    hour: h,
                    minute: m,
                    meridiem: ap,
                    exact: false,
                    offset_minutes: 0,
                },
                &mut out,
            );
        }
    }
    if let Some(re) = re_time_colon() {
        for c in re.captures_iter(lower) {
            let (Some(all), Some(h), Some(m)) = (c.get(0), num(c.get(1)), num(c.get(2))) else {
                continue;
            };
            push(
                Time {
                    span: (all.start(), all.end()),
                    hour: h,
                    minute: m,
                    meridiem: None,
                    exact: false,
                    offset_minutes: 0,
                },
                &mut out,
            );
        }
    }
    if let Some(re) = re_time_oclock() {
        for c in re.captures_iter(lower) {
            let (Some(all), Some(h)) = (c.get(0), num(c.get(1))) else {
                continue;
            };
            push(
                Time {
                    span: (all.start(), all.end()),
                    hour: h,
                    minute: 0,
                    meridiem: None,
                    exact: false,
                    offset_minutes: 0,
                },
                &mut out,
            );
        }
    }
    if let Some(re) = re_time_word_explicit() {
        for c in re.captures_iter(lower) {
            let (Some(all), Some(h)) = (
                c.get(0),
                c.get(1).and_then(|m| word_hour_value(m.as_str())),
            ) else {
                continue;
            };
            let m = c
                .get(2)
                .and_then(|x| word_minute_value(x.as_str()))
                .unwrap_or(0);
            let ap = c
                .get(3)
                .or_else(|| c.get(4))
                .and_then(|x| x.as_str().chars().next());
            push(
                Time {
                    span: (all.start(), all.end()),
                    hour: h,
                    minute: m,
                    meridiem: ap,
                    exact: false,
                    offset_minutes: 0,
                },
                &mut out,
            );
        }
    }
    if let Some(re) = re_time_military_explicit() {
        for c in re.captures_iter(lower) {
            let (Some(all), Some(h), Some(m)) = (
                c.get(0),
                num(c.get(1).or_else(|| c.get(3))),
                num(c.get(2).or_else(|| c.get(4))),
            ) else {
                continue;
            };
            push(
                Time {
                    span: (all.start(), all.end()),
                    hour: h,
                    minute: m,
                    meridiem: None,
                    exact: true,
                    offset_minutes: 0,
                },
                &mut out,
            );
        }
    }
    if let Some(re) = re_time_bare() {
        for c in re.captures_iter(lower) {
            let (Some(all), Some(h)) = (c.get(0), num(c.get(1))) else {
                continue;
            };
            // "at 8:30" was read as a colon time already (the spans overlap).
            let rest = lower.get(all.end()..).unwrap_or("");
            if rest.starts_with(':') {
                continue;
            }
            push(
                Time {
                    span: (all.start(), all.end()),
                    hour: h,
                    minute: 0,
                    meridiem: None,
                    exact: false,
                    offset_minutes: 0,
                },
                &mut out,
            );
        }
    }
    if let Some(re) = re_time_word() {
        for c in re.captures_iter(lower) {
            let Some(all) = c.get(0) else { continue };
            let hour = if all.as_str() == "midnight" { 0 } else { 12 };
            push(
                Time {
                    span: (all.start(), all.end()),
                    hour,
                    minute: 0,
                    meridiem: None,
                    exact: true,
                    offset_minutes: 0,
                },
                &mut out,
            );
        }
    }
    if out.is_empty() && !has_hourly {
        if let Some(re) = re_time_military_bare() {
            for c in re.captures_iter(lower) {
                let (Some(all), Some(h), Some(m)) = (c.get(0), num(c.get(1)), num(c.get(2))) else {
                    continue;
                };
                // Skip year-like four-digit numbers (1900..=2099) unless marked with hrs/hours.
                let hhmm = h * 100 + m;
                if (1900..=2099).contains(&hhmm) {
                    continue;
                }
                push(
                    Time {
                        span: (all.start(), all.end()),
                        hour: h,
                        minute: m,
                        meridiem: None,
                        exact: true,
                        offset_minutes: 0,
                    },
                    &mut out,
                );
            }
        }
    }
    if out.is_empty() && !has_hourly {
        if let Some(re) = re_time_word_bare() {
            for c in re.captures_iter(lower) {
                let (Some(all), Some(h)) = (
                    c.get(0),
                    c.get(1).and_then(|m| word_hour_value(m.as_str())),
                ) else {
                    continue;
                };
                let before = lower.get(..all.start()).unwrap_or("");
                if re_look_verb_before_at().is_some_and(|vr| vr.is_match(before)) {
                    continue;
                }
                push(
                    Time {
                        span: (all.start(), all.end()),
                        hour: h,
                        minute: 0,
                        meridiem: None,
                        exact: false,
                        offset_minutes: 0,
                    },
                    &mut out,
                );
            }
        }
    }
    out.sort_by_key(|t| t.span.0);
    out
}

/// The local time a [`Time`] means, or why it cannot be told.
fn resolve_time(t: &Time, part: Option<Part>) -> Result<(u8, u8), PhraseError> {
    let (h, m) = (t.hour, t.minute);
    if m > 59 {
        return Err(unsupported("A minute must be between 00 and 59."));
    }
    let to = |v: u32| u8::try_from(v).map_err(|_| unsupported("That hour is not valid."));
    let apply_offset = |hour: u32, minute: u32| -> Result<(u8, u8), PhraseError> {
        if t.offset_minutes == 0 {
            return Ok((to(hour)?, to(minute)?));
        }
        let total = i32::try_from(hour * 60 + minute)
            .map_err(|_| unsupported("That hour is not valid."))?;
        let adjusted = (total + t.offset_minutes).rem_euclid(24 * 60);
        let adj_h = u32::try_from(adjusted / 60).map_err(|_| unsupported("That hour is not valid."))?;
        let adj_m = u32::try_from(adjusted % 60).map_err(|_| unsupported("That minute is not valid."))?;
        Ok((to(adj_h)?, to(adj_m)?))
    };
    if t.exact {
        return apply_offset(h, m);
    }
    if let Some(ap) = t.meridiem {
        if !(1..=12).contains(&h) {
            return Err(unsupported("With am or pm the hour must be 1 to 12."));
        }
        let hour = match (ap, h) {
            ('a', 12) => 0,
            ('a', h) => h,
            (_, 12) => 12,
            (_, h) => h + 12,
        };
        return apply_offset(hour, m);
    }
    if h > 23 {
        return Err(unsupported("An hour must be between 0 and 23."));
    }
    if h == 0 || h >= 13 {
        return apply_offset(h, m);
    }
    // 1..=12 with no am or pm.
    let hour = match part {
        Some(Part::Morning) if (1..=11).contains(&h) => h,
        Some(Part::Morning) => {
            return Err(ambiguous(
                "\"12 in the morning\" could be midnight or noon.",
                &["at 12am", "at 12pm"],
            ))
        }
        Some(Part::Afternoon) if h == 12 => 12,
        Some(Part::Afternoon) if (1..=6).contains(&h) => h + 12,
        Some(Part::Evening) if (4..=11).contains(&h) => h + 12,
        Some(Part::Night) if (8..=11).contains(&h) => h + 12,
        Some(Part::Night) if h == 12 => 0,
        Some(Part::Night) if (1..=5).contains(&h) => h,
        Some(_) => return Err(unsupported("That hour does not fit that part of the day.")),
        None if (7..=11).contains(&h) => h,
        None if h == 12 => 12,
        None => {
            let am = format!("at {h}am");
            let pm = format!("at {h}pm");
            return Err(PhraseError::Ambiguous {
                reason: format!("\"{h}\" could be {h}am or {h}pm."),
                suggestions: vec![am, pm],
            });
        }
    };
    apply_offset(hour, m)
}

/// What the frequency words said.
enum Freq {
    Daily,
    Weekdays,
    Weekend,
    Days(Vec<u8>),
    EveryHours(u32, u8),
    Monthly(Vec<u8>),
}

struct FreqHit {
    freq: Freq,
    span: Span,
    extra_spans: Vec<Span>,
    part: Option<Part>,
}

fn day_range(start: u8, end: u8) -> Vec<u8> {
    let mut out = Vec::new();
    let mut d = start % 7;
    let target = end % 7;
    for _ in 0..7 {
        out.push(d);
        if d == target {
            break;
        }
        d = (d + 1) % 7;
    }
    out.sort_unstable();
    out.dedup();
    out
}

fn parse_month_days(text: &str) -> Result<Vec<u8>, PhraseError> {
    let mut out = Vec::new();
    if let Some(re) = re_month_day_token() {
        for c in re.captures_iter(text) {
            let raw = c.get(1).or_else(|| c.get(2)).map(|m| m.as_str());
            let Some(val) = raw.and_then(ordinal_day_value) else {
                continue;
            };
            let Some(day) = u8::try_from(val).ok().filter(|d| (1..=31).contains(d)) else {
                return Err(unsupported("A day of the month must be 1 to 31."));
            };
            if !out.contains(&day) {
                out.push(day);
            }
        }
    }
    out.sort_unstable();
    Ok(out)
}

fn day_number(token: &str) -> Option<u8> {
    let t = token.trim_end_matches('s');
    match t.get(..3).unwrap_or(t) {
        "sun" => Some(0),
        "mon" => Some(1),
        "tue" => Some(2),
        "wed" => Some(3),
        "thu" => Some(4),
        "fri" => Some(5),
        "sat" => Some(6),
        _ => None,
    }
}

fn day_list(text: &str) -> Vec<u8> {
    let mut out: Vec<u8> = Vec::new();
    if let Some(re) = re_day_token() {
        for m in re.find_iter(text) {
            if let Some(d) = day_number(m.as_str()) {
                if !out.contains(&d) {
                    out.push(d);
                }
            }
        }
    }
    out.sort_unstable();
    out
}

fn add(hit: FreqHit, hits: &mut Vec<FreqHit>) {
    if !hits.iter().any(|h| overlaps(h.span, hit.span)) {
        hits.push(hit);
    }
}

fn find_frequencies(lower: &str) -> Result<Vec<FreqHit>, PhraseError> {
    let mut hits: Vec<FreqHit> = Vec::new();
    if let Some(re) = re_weekday() {
        for m in re.find_iter(lower) {
            add(
                FreqHit {
                    freq: Freq::Weekdays,
                    span: (m.start(), m.end()),
                    extra_spans: Vec::new(),
                    part: None,
                },
                &mut hits,
            );
        }
    }
    if let Some(re) = re_weeknight() {
        for m in re.find_iter(lower) {
            add(
                FreqHit {
                    freq: Freq::Weekdays,
                    span: (m.start(), m.end()),
                    extra_spans: Vec::new(),
                    part: Some(Part::Night),
                },
                &mut hits,
            );
        }
    }
    if let Some(re) = re_weekend() {
        for m in re.find_iter(lower) {
            add(
                FreqHit {
                    freq: Freq::Weekend,
                    span: (m.start(), m.end()),
                    extra_spans: Vec::new(),
                    part: None,
                },
                &mut hits,
            );
        }
    }
    let n_times_spans: Vec<Span> = re_n_times_daily()
        .map(|re| re.find_iter(lower).map(|m| (m.start(), m.end())).collect())
        .unwrap_or_default();
    if let Some(re) = re_daily() {
        for m in re.find_iter(lower) {
            let m_span = (m.start(), m.end());
            // Do not let "daily" inside "twice daily" / "three times daily" act as a once-daily frequency.
            if n_times_spans.iter().any(|s| overlaps(*s, m_span)) {
                continue;
            }
            let s = m.as_str();
            let part = ["morning", "afternoon", "evening", "night"]
                .iter()
                .find(|w| s.trim_end_matches('s').ends_with(**w))
                .and_then(|w| part_of(w));
            add(
                FreqHit {
                    freq: Freq::Daily,
                    span: m_span,
                    extra_spans: Vec::new(),
                    part,
                },
                &mut hits,
            );
        }
    }
    if let Some(re) = re_day_range_prefixed() {
        for c in re.captures_iter(lower) {
            let (Some(all), Some(a), Some(b)) = (
                c.get(0),
                c.get(1).and_then(|m| day_number(m.as_str())),
                c.get(2).and_then(|m| day_number(m.as_str())),
            ) else {
                continue;
            };
            let days = day_range(a, b);
            if !days.is_empty() {
                let freq = if days == [1, 2, 3, 4, 5] {
                    Freq::Weekdays
                } else {
                    Freq::Days(days)
                };
                add(
                    FreqHit {
                        freq,
                        span: (all.start(), all.end()),
                        extra_spans: Vec::new(),
                        part: None,
                    },
                    &mut hits,
                );
            }
        }
    }
    let bare_range_spans: Vec<Span> = re_day_range_bare()
        .map(|re| re.find_iter(lower).map(|m| (m.start(), m.end())).collect())
        .unwrap_or_default();
    for (is_plural, re) in [
        (false, re_weekly_days()),
        (false, re_days()),
        (true, re_plural_days()),
    ] {
        let Some(re) = re else { continue };
        for m in re.find_iter(lower) {
            if is_plural
                && bare_range_spans
                    .iter()
                    .any(|r| r.0 <= m.start() && m.end() <= r.1)
            {
                continue;
            }
            let days = day_list(m.as_str());
            if !days.is_empty() {
                add(
                    FreqHit {
                        freq: Freq::Days(days),
                        span: (m.start(), m.end()),
                        extra_spans: Vec::new(),
                        part: None,
                    },
                    &mut hits,
                );
            }
        }
    }
    if let Some(re) = re_hourly() {
        for c in re.captures_iter(lower) {
            let Some(all) = c.get(0) else { continue };
            let n = c
                .get(1)
                .and_then(|m| hour_word_interval(m.as_str()))
                .unwrap_or(1);
            let mut minute: u8 = if c.get(2).is_some_and(|m| m.as_str() == "bottom") {
                30
            } else {
                0
            };
            let mut extra_spans = Vec::new();
            if let Some(rest) = lower.get(all.end()..) {
                if let Some(ore) = re_hourly_offset() {
                    if let Some(oc) = ore.captures(rest) {
                        if let Some(om) = oc.get(0) {
                            let label = oc.get(1).or_else(|| oc.get(2)).map(|x| x.as_str());
                            if label.is_some_and(|s| s.starts_with("half")) {
                                minute = 30;
                            } else if let Some(mm) = oc.get(3).and_then(|x| num(Some(x))) {
                                if mm > 59 {
                                    return Err(unsupported(
                                        "A minute must be between 00 and 59.",
                                    ));
                                }
                                minute = u8::try_from(mm)
                                    .map_err(|_| unsupported("That minute is not valid."))?;
                            }
                            extra_spans.push((all.end() + om.start(), all.end() + om.end()));
                        }
                    }
                }
            }
            add(
                FreqHit {
                    freq: Freq::EveryHours(n, minute),
                    span: (all.start(), all.end()),
                    extra_spans,
                    part: None,
                },
                &mut hits,
            );
        }
    }
    if let Some(re) = re_monthly_of() {
        for c in re.captures_iter(lower) {
            let (Some(all), Some(days_m)) = (c.get(0), c.get(1)) else {
                continue;
            };
            let days = parse_month_days(days_m.as_str())?;
            if !days.is_empty() {
                add(
                    FreqHit {
                        freq: Freq::Monthly(days),
                        span: (all.start(), all.end()),
                        extra_spans: Vec::new(),
                        part: None,
                    },
                    &mut hits,
                );
            }
        }
    }
    if let Some(re) = re_monthly() {
        for m in re.find_iter(lower) {
            let m_span = (m.start(), m.end());
            if hits.iter().any(|h| overlaps(h.span, m_span)) {
                continue;
            }
            let mut days: Vec<u8> = Vec::new();
            let mut extra_spans: Vec<Span> = Vec::new();
            if let Some(dre) = re_month_day_list() {
                // Collect candidate day-of-month clauses, preferring explicit "on ..." clauses
                // and requiring cadence context (adjacent to monthly or followed by time/end)
                // so task ordinals like "the 2nd floor", "the first server", or "day 14 metrics" are ignored.
                let mut candidates: Vec<(bool, bool, Span, String)> = Vec::new();
                for c in dre.captures_iter(lower) {
                    let Some(all) = c.get(0) else { continue };
                    let d_span = (all.start(), all.end());
                    if overlaps(d_span, m_span) {
                        continue;
                    }
                    let full = all.as_str();
                    let is_on = full.starts_with("on ");
                    let after = lower.get(d_span.1..).unwrap_or("");
                    let adjacent = d_span.0 >= m_span.1
                        && lower
                            .get(m_span.1..d_span.0)
                            .is_some_and(|gap| gap.trim().is_empty());
                    let boundary_ok =
                        re_month_day_after_ok().is_some_and(|br| br.is_match(after));
                    let is_ctx = adjacent || boundary_ok;
                    let is_word_ord = c
                        .get(1)
                        .is_some_and(|x| !x.as_str().bytes().any(|b| b.is_ascii_digit()));
                    let is_day_n = c.get(4).is_some();
                    let has_on_day = c.get(3).is_some();
                    let accepted = if is_day_n {
                        has_on_day || is_ctx
                    } else if is_word_ord {
                        is_on && is_ctx
                    } else {
                        is_on || is_ctx
                    };
                    if !accepted {
                        continue;
                    }
                    let list_text = c
                        .get(1)
                        .or_else(|| c.get(2))
                        .or_else(|| c.get(4))
                        .map(|x| x.as_str())
                        .unwrap_or("")
                        .to_owned();
                    candidates.push((is_on, is_ctx, d_span, list_text));
                }
                let chosen = candidates
                    .iter()
                    .find(|(is_on, is_ctx, _, _)| *is_on && *is_ctx)
                    .or_else(|| candidates.iter().find(|(is_on, _, _, _)| *is_on))
                    .or_else(|| candidates.first());
                if let Some((_, _, d_span, list_text)) = chosen {
                    days = parse_month_days(list_text)?;
                    if !days.is_empty() {
                        extra_spans.push(*d_span);
                    }
                }
            }
            add(
                FreqHit {
                    freq: Freq::Monthly(days),
                    span: m_span,
                    extra_spans,
                    part: None,
                },
                &mut hits,
            );
        }
    }
    if hits.is_empty() {
        if let Some(re) = re_day_range_bare() {
            for c in re.captures_iter(lower) {
                let (Some(all), Some(a), Some(b)) = (
                    c.get(0),
                    c.get(1).and_then(|m| day_number(m.as_str())),
                    c.get(2).and_then(|m| day_number(m.as_str())),
                ) else {
                    continue;
                };
                let days = day_range(a, b);
                if !days.is_empty() {
                    let freq = if days == [1, 2, 3, 4, 5] {
                        Freq::Weekdays
                    } else {
                        Freq::Days(days)
                    };
                    add(
                        FreqHit {
                            freq,
                            span: (all.start(), all.end()),
                            extra_spans: Vec::new(),
                            part: None,
                        },
                        &mut hits,
                    );
                }
            }
        }
    }
    if hits.is_empty() {
        if let Some(re) = re_fallback_daily() {
            if let Some(c) = re.captures(lower) {
                if let (Some(all), Some(w)) = (c.get(0), c.get(1)) {
                    let s = w.as_str();
                    let part = if s == "nightly" {
                        Some(Part::Night)
                    } else if s.starts_with("all week") {
                        None
                    } else {
                        part_of(s.trim_end_matches('s'))
                    };
                    hits.push(FreqHit {
                        freq: Freq::Daily,
                        span: (all.start(), all.end()),
                        extra_spans: Vec::new(),
                        part,
                    });
                }
            }
        }
    }
    Ok(hits)
}

fn same_frequency(a: &Freq, b: &Freq) -> bool {
    match (a, b) {
        (Freq::Daily, Freq::Daily)
        | (Freq::Weekdays, Freq::Weekdays)
        | (Freq::Weekend, Freq::Weekend) => true,
        (Freq::Days(x), Freq::Days(y)) => x == y,
        (Freq::EveryHours(x, xm), Freq::EveryHours(y, ym)) => x == y && xm == ym,
        (Freq::Monthly(x), Freq::Monthly(y)) => x == y,
        _ => false,
    }
}

fn looks_like_cron(text: &str) -> bool {
    let parts: Vec<&str> = text.split_whitespace().collect();
    parts.len() == 5
        && parts.iter().all(|p| {
            p.bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'*' | b'/' | b',' | b'-'))
        })
}

fn rule_error(e: RuleError) -> PhraseError {
    match e {
        RuleError::TooFrequent { per_day } => PhraseError::TooFrequent { per_day },
        RuleError::GapTooShort { gap_minutes } => PhraseError::GapTooShort { gap_minutes },
        other => PhraseError::Unsupported {
            reason: format!("That rule cannot be used: {other}."),
        },
    }
}

fn clean_task(original: &str, spans: &[Span]) -> Option<String> {
    let mut spans: Vec<Span> = spans.to_vec();
    spans.sort_unstable();
    let mut out = String::new();
    let mut at = 0usize;
    for (s, e) in spans {
        if s < at {
            // Overlaps the span before it ("weekday" and "weekday morning"): the later end wins.
            at = at.max(e);
            continue;
        }
        if let Some(piece) = original.get(at..s) {
            out.push_str(piece);
        }
        out.push(' ');
        at = e;
    }
    if let Some(rest) = original.get(at..) {
        out.push_str(rest);
    }
    let mut words: Vec<&str> = out.split_whitespace().collect();
    let junk = |w: &str| {
        matches!(
            w.trim_matches(|c: char| !c.is_alphanumeric())
                .to_ascii_lowercase()
                .as_str(),
            "" | "at"
                | "on"
                | "every"
                | "each"
                | "and"
                | "then"
                | "please"
                | "thanks"
                | "in"
                | "the"
                | "of"
                | "a"
                | "to"
        )
    };
    while words.first().is_some_and(|w| {
        matches!(
            w.trim_matches(|c: char| !c.is_alphanumeric())
                .to_ascii_lowercase()
                .as_str(),
            "" | "and" | "then" | "please" | "to"
        )
    }) {
        words.remove(0);
    }
    while words.last().is_some_and(|w| junk(w)) {
        words.pop();
    }
    let text = words.join(" ");
    let text = text
        .trim_matches(|c: char| matches!(c, ',' | ';' | ':' | '.' | '-' | ' '))
        .to_owned();
    (!text.is_empty()).then_some(text)
}

fn is_brief_request(task: &str) -> bool {
    pattern!(
        re_brief,
        r"^(?:please\s+)?(?:brief\s+me|(?:(?:give|send|run|do|make|write|prepare)\s+(?:me\s+)?)?(?:(?:a|my|the)\s+)?(?:(?:daily|morning|usual)\s+)*brief(?:ing)?)(?:\s+(?:for\s+me|please))?$"
    );
    re_brief().is_some_and(|re| re.is_match(&task.to_ascii_lowercase()))
}

/// Reads a phrase. `Ok` carries the rule and what to do; every refusal says why and what would settle it.
pub fn parse_phrase(text: &str) -> Result<Parsed, PhraseError> {
    let text = text.trim();
    if text.is_empty() {
        return Err(PhraseError::Empty);
    }
    if text.chars().count() > MAX_PHRASE {
        return Err(PhraseError::TooLong);
    }
    if looks_like_cron(text) {
        match Cron::parse(text) {
            Ok(rule) => {
                return Ok(Parsed {
                    rule,
                    kind: Kind::Task,
                    task: None,
                })
            }
            Err(e) => {
                // Five fields that are all numbers and symbols were meant as a rule.
                let numeric = text.split_whitespace().all(|p| {
                    p.bytes()
                        .all(|b| b.is_ascii_digit() || matches!(b, b'*' | b'/' | b',' | b'-'))
                });
                if numeric
                    || matches!(
                        e,
                        RuleError::TooFrequent { .. }
                            | RuleError::GapTooShort { .. }
                            | RuleError::Never
                    )
                {
                    return Err(rule_error(e));
                }
            }
        }
    }
    let lower = text.to_ascii_lowercase();
    if let Some(re) = re_sub_hour() {
        if let Some(m) = re.find(&lower) {
            let gap_minutes = if m.as_str().contains("quarter") {
                15
            } else {
                30
            };
            return Err(PhraseError::GapTooShort { gap_minutes });
        }
    }
    if let Some(re) = re_interval() {
        for c in re.captures_iter(&lower) {
            let Some(all) = c.get(0) else { continue };
            let matched = all.as_str();
            // Skip only the exact "every other" match when immediately followed by "hour(s)".
            if matched.starts_with("every") && matched.ends_with("other") {
                let rest = lower.get(all.end()..).unwrap_or("");
                if rest.starts_with(char::is_whitespace) {
                    let trimmed = rest.trim_start();
                    let after_hour = trimmed
                        .strip_prefix("hours")
                        .or_else(|| trimmed.strip_prefix("hour"));
                    if after_hour.is_some_and(|s| {
                        !s.bytes().next().is_some_and(|b| b.is_ascii_alphanumeric())
                    }) {
                        continue;
                    }
                }
            }
            let unit = c
                .get(2)
                .or_else(|| c.get(3))
                .map(|m| m.as_str())
                .unwrap_or("");
            if unit.starts_with("min")
                || unit.starts_with("sec")
                || unit == "minute"
                || unit == "second"
            {
                let per_day = match (num(c.get(1)), unit.starts_with("sec") || unit == "second") {
                    (Some(n), false) if n > 0 => 1440 / n as usize,
                    (Some(n), true) if n > 0 => 86_400 / n as usize,
                    (None, false) => 1440,
                    _ => 86_400,
                };
                if per_day > MAX_PER_DAY {
                    return Err(PhraseError::TooFrequent { per_day });
                }
            }
            return Err(unsupported(
                "A schedule can repeat daily, on chosen weekdays, monthly on a day, or every few hours, but not at that kind of interval.",
            ));
        }
    }
    if let Some(re) = re_ordinal_weekday() {
        if re.is_match(&lower) {
            return Err(unsupported(
                "\"The first Monday of the month\" and similar cannot be scheduled yet.",
            ));
        }
    }
    let freqs = find_frequencies(&lower)?;
    let has_hourly = freqs.iter().any(|h| matches!(h.freq, Freq::EveryHours(_, _)));
    let times = find_times(&lower, has_hourly);

    // No frequency at all.
    if freqs.is_empty() {
        if let Some(re) = re_n_times_daily() {
            if let Some(c) = re.captures(&lower) {
                let suggestion = if c.get(1).is_some_and(|m| m.as_str().starts_with("three")) {
                    "every 8 hours"
                } else {
                    "every 12 hours"
                };
                if times.is_empty() {
                    return Err(ambiguous(
                        "At what times each day?",
                        &[suggestion, "every day at 9am"],
                    ));
                }
                return Err(unsupported(&format!(
                    "Multiple times per day cannot be scheduled as one rule; try \"{suggestion}\" or make separate schedules."
                )));
            }
        }
        if let Some(re) = re_every_few_hours() {
            if re.is_match(&lower) {
                return Err(ambiguous(
                    "How many hours apart?",
                    &["every 2 hours", "every 3 hours", "every 4 hours", "every 6 hours"],
                ));
            }
        }
        if let Some(re) = re_every_week_bare() {
            if re.is_match(&lower) {
                return Err(ambiguous(
                    "Which day of the week?",
                    &["every Monday at 9am", "every Friday at 9am", "every weekday at 9am"],
                ));
            }
        }
        if let Some(re) = re_one_off() {
            if re.is_match(&lower) {
                return Err(unsupported("One-time reminders are not supported yet; say how often, for example \"every day at 9\"."));
            }
        }
        if let Some(re) = re_lone_day() {
            if let Some(m) = re.find(&lower) {
                let day = day_list(m.as_str());
                if let Some(name) = day.first().map(|d| day_name(*d)) {
                    let t1 = format!("every {name} at 9am");
                    return Err(PhraseError::Ambiguous {
                        reason: format!("Is that once, or every {name}?"),
                        suggestions: vec![t1],
                    });
                }
            }
        }
        if let Some(re) = re_month_day_single() {
            if re.is_match(&lower) {
                return Err(ambiguous(
                    "Is that once, or every month?",
                    &["every month on the 15th at 9am"],
                ));
            }
        }
        if !times.is_empty() {
            return Err(ambiguous(
                "How often? A time alone is not a schedule.",
                &[
                    "every day at 8am",
                    "every weekday at 8am",
                    "every Monday at 9:30",
                ],
            ));
        }
        return Err(PhraseError::Unparsed);
    }
    if re_exclusion().is_some_and(|re| re.is_match(&lower)) {
        return Err(unsupported("\"Except\" and \"skipping\" cannot be scheduled; list the days you want instead, for example \"every Monday, Wednesday and Friday\"."));
    }
    // The same frequency said twice ("daily briefing every day") is one; two different ones are two schedules.
    let mut freqs = freqs.into_iter();
    let Some(hit) = freqs.next() else {
        return Err(PhraseError::Unparsed);
    };
    let mut used: Vec<Span> = vec![hit.span];
    used.extend(hit.extra_spans);
    for more in freqs {
        if !same_frequency(&hit.freq, &more.freq) {
            return Err(ambiguous(
                "That names more than one schedule. Make one schedule for each.",
                &[],
            ));
        }
        used.push(more.span);
        used.extend(more.extra_spans);
    }

    // Day part words that belong to the schedule.
    let mut part = hit.part;
    for re in [re_part_in_the(), re_part_after_day()]
        .into_iter()
        .flatten()
    {
        for c in re.captures_iter(&lower) {
            let Some(all) = c.get(0) else { continue };
            let word = c
                .get(1)
                .or_else(|| c.get(2))
                .map(|m| m.as_str())
                .unwrap_or("");
            if let Some(p) = part_of(word) {
                if part.is_some_and(|q| q != p) {
                    return Err(ambiguous("That names two parts of the day.", &[]));
                }
                part = Some(p);
                used.push((all.start(), all.end()));
            }
        }
    }

    let rule_text: String = match hit.freq {
        Freq::EveryHours(n, minute) => {
            if !times.is_empty() {
                return Err(unsupported(
                    "An hourly schedule has no time of day; use \"every day at 8\" for one time.",
                ));
            }
            if n == 0 || 24 % n != 0 {
                return Err(unsupported(
                    "Every N hours works when N divides 24 (1, 2, 3, 4, 6, 8 or 12).",
                ));
            }
            format!("{minute} */{n} * * *")
        }
        other => {
            let time = match times.as_slice() {
                [] => {
                    return Err(ambiguous(
                        "What time? A schedule needs a time of day.",
                        &["at 8am", "at 9:30", "at 6pm"],
                    ))
                }
                [t] => t,
                _ => {
                    return Err(unsupported(
                        "Give one time per schedule; make a second schedule for another time.",
                    ))
                }
            };
            used.push(time.span);
            let (h, m) = resolve_time(time, part)?;
            let rule = match other {
                Freq::Daily => format!("{m} {h} * * *"),
                Freq::Weekdays => format!("{m} {h} * * 1-5"),
                Freq::Weekend => format!("{m} {h} * * 0,6"),
                Freq::Days(days) => {
                    let list: Vec<String> = days.iter().map(u8::to_string).collect();
                    format!("{m} {h} * * {}", list.join(","))
                }
                Freq::Monthly(days) if !days.is_empty() => {
                    let list: Vec<String> = days.iter().map(u8::to_string).collect();
                    format!("{m} {h} {} * *", list.join(","))
                }
                Freq::Monthly(_) => {
                    return Err(ambiguous(
                        "Which day of the month?",
                        &[
                            "every month on the 1st at 9am",
                            "every month on the 15th at 9am",
                        ],
                    ))
                }
                Freq::EveryHours(_, _) => String::new(),
            };
            rule
        }
    };
    let rule = Cron::parse(&rule_text).map_err(rule_error)?;
    let task = clean_task(text, &used);
    match task {
        Some(t) if is_brief_request(&t) => Ok(Parsed {
            rule,
            kind: Kind::Brief,
            task: None,
        }),
        other => Ok(Parsed {
            rule,
            kind: Kind::Task,
            task: other,
        }),
    }
}

fn day_name(d: u8) -> &'static str {
    match d {
        0 => "Sunday",
        1 => "Monday",
        2 => "Tuesday",
        3 => "Wednesday",
        4 => "Thursday",
        5 => "Friday",
        _ => "Saturday",
    }
}
