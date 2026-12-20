//! The rule of a schedule: a five-field cron expression (`minute hour day-of-month month day-of-week`),
//! read in the schedule's own IANA time zone.
//!
//! Supported per field: `*`, a number, a range `a-b`, a list `a,b,c`, a step `*/n` or `a-b/n`, and the
//! three-letter names of months and weekdays. Weekday numbers are 0 to 6 with 0 = Sunday (7 also reads
//! as Sunday). When both day-of-month and day-of-week are restricted a day matches if either does (the
//! usual cron rule).
//!
//! A rule may fire at most [`MAX_PER_DAY`] times a day, with at least [`MIN_GAP_MINUTES`] minutes between
//! consecutive runs, and must be able to fire at all (not `31 February`).

use std::fmt;

/// The most times one rule may fire in a day (hourly is the finest the owner's "automatic" scheduling needs).
pub const MAX_PER_DAY: usize = 24;

/// Minimum minutes required between any two consecutive scheduled runs of a single rule.
pub const MIN_GAP_MINUTES: usize = 60;

/// Why a rule was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RuleError {
    /// Not five fields.
    Fields(usize),
    /// One field could not be read.
    Field { name: &'static str, text: String },
    /// A value outside the field's range.
    Range { name: &'static str, value: u32 },
    /// More than [`MAX_PER_DAY`] times a day.
    TooFrequent { per_day: usize },
    /// Two consecutive runs are less than [`MIN_GAP_MINUTES`] minutes apart.
    GapTooShort { gap_minutes: usize },
    /// The day and month never coincide (31 February).
    Never,
}

impl fmt::Display for RuleError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RuleError::Fields(n) => write!(
                f,
                "a rule needs five fields (minute hour day-of-month month day-of-week), not {n}"
            ),
            RuleError::Field { name, text } => {
                write!(f, "the {name} field \"{text}\" is not valid")
            }
            RuleError::Range { name, value } => {
                write!(f, "{value} is outside the {name} field's range")
            }
            RuleError::TooFrequent { per_day } => write!(
                f,
                "that would run {per_day} times a day; the most is {MAX_PER_DAY} (for example \"0 * * * *\" for once an hour, or \"0 8 * * *\" for once a day)"
            ),
            RuleError::GapTooShort { gap_minutes } => {
                let unit = if *gap_minutes == 1 {
                    "minute"
                } else {
                    "minutes"
                };
                write!(
                    f,
                    "runs would be only {gap_minutes} {unit} apart; leave at least {MIN_GAP_MINUTES} minutes between runs (for example \"0 * * * *\" for once an hour, or \"0 8 * * *\" for once a day)"
                )
            }
            RuleError::Never => write!(f, "that day and month never happen together"),
        }
    }
}

/// A parsed rule. Equality is by the normalised text and the sets it means.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cron {
    source: String,
    minutes: Vec<u8>,
    hours: Vec<u8>,
    doms: Vec<u8>,
    months: Vec<u8>,
    dows: Vec<u8>,
    dom_star: bool,
    dow_star: bool,
    /// The field began with `*` (`*` or `*/n`): standard cron's star flag for combining the two day fields.
    dom_lead: bool,
    dow_lead: bool,
}

const MONTH_NAMES: [&str; 12] = [
    "jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec",
];
const DOW_NAMES: [&str; 7] = ["sun", "mon", "tue", "wed", "thu", "fri", "sat"];

struct Spec {
    name: &'static str,
    min: u32,
    max: u32,
    names: &'static [&'static str],
    /// Index of the first name's number (months start at 1, weekdays at 0).
    name_base: u32,
}

const MINUTE: Spec = Spec {
    name: "minute",
    min: 0,
    max: 59,
    names: &[],
    name_base: 0,
};
const HOUR: Spec = Spec {
    name: "hour",
    min: 0,
    max: 23,
    names: &[],
    name_base: 0,
};
const DOM: Spec = Spec {
    name: "day-of-month",
    min: 1,
    max: 31,
    names: &[],
    name_base: 1,
};
const MONTH: Spec = Spec {
    name: "month",
    min: 1,
    max: 12,
    names: &MONTH_NAMES,
    name_base: 1,
};
// Day of week reads 0..=7 here; 7 is folded onto 0 afterwards.
const DOW: Spec = Spec {
    name: "day-of-week",
    min: 0,
    max: 7,
    names: &DOW_NAMES,
    name_base: 0,
};

fn bad(spec: &Spec, text: &str) -> RuleError {
    RuleError::Field {
        name: spec.name,
        text: text.chars().take(40).collect(),
    }
}

fn value(spec: &Spec, text: &str) -> Result<u32, RuleError> {
    let t = text.trim();
    if t.is_empty() {
        return Err(bad(spec, text));
    }
    if t.bytes().all(|b| b.is_ascii_digit()) {
        if t.len() > 3 {
            return Err(bad(spec, text));
        }
        let n: u32 = t.parse().map_err(|_| bad(spec, text))?;
        if n < spec.min || n > spec.max {
            return Err(RuleError::Range {
                name: spec.name,
                value: n,
            });
        }
        return Ok(n);
    }
    let lower = t.to_ascii_lowercase();
    let pos = spec
        .names
        .iter()
        .position(|n| *n == lower)
        .ok_or_else(|| bad(spec, text))?;
    Ok(spec.name_base + u32::try_from(pos).map_err(|_| bad(spec, text))?)
}

/// One field: its sorted values, whether it was a plain `*` (every value), and whether it began with `*` (so `*/n` too:
/// standard cron's "star" flag, which decides how the two day fields combine).
fn field(spec: &Spec, text: &str) -> Result<(Vec<u8>, bool, bool), RuleError> {
    let mut out: Vec<u8> = Vec::new();
    let mut star = false;
    let terms: Vec<&str> = text.split(',').collect();
    if terms.len() > 64 {
        return Err(bad(spec, text));
    }
    for term in &terms {
        let (base, step) = match term.split_once('/') {
            Some((b, s)) => {
                if s.is_empty() || !s.bytes().all(|c| c.is_ascii_digit()) || s.len() > 3 {
                    return Err(bad(spec, text));
                }
                let step: u32 = s.parse().map_err(|_| bad(spec, text))?;
                if step == 0 {
                    return Err(bad(spec, text));
                }
                (b, step)
            }
            None => (*term, 1),
        };
        let (lo, hi) = if base == "*" {
            if terms.len() == 1 && step == 1 {
                star = true;
            }
            (spec.min, spec.max)
        } else if let Some((a, b)) = base.split_once('-') {
            (value(spec, a)?, value(spec, b)?)
        } else {
            let v = value(spec, base)?;
            // `a/n` runs from a to the end of the range.
            if term.contains('/') {
                (v, spec.max)
            } else {
                (v, v)
            }
        };
        if lo > hi {
            return Err(bad(spec, text));
        }
        let mut v = lo;
        while v <= hi {
            out.push(u8::try_from(v).map_err(|_| bad(spec, text))?);
            v += step;
        }
    }
    out.sort_unstable();
    out.dedup();
    if out.is_empty() {
        return Err(bad(spec, text));
    }
    Ok((out, star, text.starts_with('*')))
}

fn days_in_month_max(month: u8) -> u8 {
    match month {
        2 => 29,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

impl Cron {
    /// Reads a five-field rule.
    pub fn parse(text: &str) -> Result<Cron, RuleError> {
        let parts: Vec<&str> = text.split_whitespace().collect();
        if parts.len() != 5 {
            return Err(RuleError::Fields(parts.len()));
        }
        let [min_t, hour_t, dom_t, month_t, dow_t] = [
            parts.first().copied().unwrap_or(""),
            parts.get(1).copied().unwrap_or(""),
            parts.get(2).copied().unwrap_or(""),
            parts.get(3).copied().unwrap_or(""),
            parts.get(4).copied().unwrap_or(""),
        ];
        let (minutes, _, _) = field(&MINUTE, min_t)?;
        let (hours, _, _) = field(&HOUR, hour_t)?;
        let (doms, dom_star, dom_lead) = field(&DOM, dom_t)?;
        let (months, _, _) = field(&MONTH, month_t)?;
        let (mut dows, dow_star, dow_lead) = field(&DOW, dow_t)?;
        for d in &mut dows {
            if *d == 7 {
                *d = 0;
            }
        }
        dows.sort_unstable();
        dows.dedup();
        let per_day = minutes.len() * hours.len();
        if per_day > MAX_PER_DAY {
            return Err(RuleError::TooFrequent { per_day });
        }
        if let Some(gap_minutes) = min_gap_minutes(&minutes, &hours) {
            if gap_minutes < MIN_GAP_MINUTES {
                return Err(RuleError::GapTooShort { gap_minutes });
            }
        }
        // With a restricted day-of-month and no weekday restriction the day must exist in one of the months.
        if !dom_lead && dow_lead {
            let any = months
                .iter()
                .any(|m| doms.iter().any(|d| *d <= days_in_month_max(*m)));
            if !any {
                return Err(RuleError::Never);
            }
        }
        let source = parts.join(" ").to_ascii_lowercase();
        Ok(Cron {
            source,
            minutes,
            hours,
            doms,
            months,
            dows,
            dom_star,
            dow_star,
            dom_lead,
            dow_lead,
        })
    }

    /// The rule as text (lower case, single spaces).
    pub fn as_str(&self) -> &str {
        &self.source
    }

    pub fn minutes(&self) -> &[u8] {
        &self.minutes
    }
    pub fn hours(&self) -> &[u8] {
        &self.hours
    }
    pub fn days_of_month(&self) -> &[u8] {
        &self.doms
    }
    pub fn months(&self) -> &[u8] {
        &self.months
    }
    /// Weekdays, 0 = Sunday.
    pub fn weekdays(&self) -> &[u8] {
        &self.dows
    }
    pub fn day_of_month_any(&self) -> bool {
        self.dom_star
    }
    pub fn weekday_any(&self) -> bool {
        self.dow_star
    }

    /// How many times a day it fires on a day it matches.
    pub fn per_day(&self) -> usize {
        self.minutes.len() * self.hours.len()
    }

    /// Whether the rule fires on this local calendar day.
    pub fn matches_date(&self, date: chrono::NaiveDate) -> bool {
        use chrono::Datelike;
        let Ok(month) = u8::try_from(date.month()) else {
            return false;
        };
        if !self.months.contains(&month) {
            return false;
        }
        let Ok(dom) = u8::try_from(date.day()) else {
            return false;
        };
        let Ok(dow) = u8::try_from(date.weekday().num_days_from_sunday()) else {
            return false;
        };
        let dom_hit = self.doms.contains(&dom);
        let dow_hit = self.dows.contains(&dow);
        // Standard cron: when either day field began with `*` (so `*/2` too) both must hit (a starred field is
        // every day, or every n-th day, and the other one narrows it); only when both are restricted does
        // either one do.
        if self.dom_lead || self.dow_lead {
            dom_hit && dow_hit
        } else {
            dom_hit || dow_hit
        }
    }

    /// The local `(hour, minute)` times it fires at on a matching day, earliest first.
    pub fn times(&self) -> Vec<(u8, u8)> {
        let mut out = Vec::with_capacity(self.per_day());
        for h in &self.hours {
            for m in &self.minutes {
                out.push((*h, *m));
            }
        }
        out
    }
}

/// Minimum gap (in minutes) between consecutive `(hour, minute)` run times, including wrap-around across midnight.
fn min_gap_minutes(minutes: &[u8], hours: &[u8]) -> Option<usize> {
    let count = minutes.len().checked_mul(hours.len())?;
    if count < 2 {
        return None;
    }
    let mut times = Vec::with_capacity(count);
    for &h in hours {
        for &m in minutes {
            times.push(usize::from(h) * 60 + usize::from(m));
        }
    }
    // `hours` and `minutes` are sorted ascending and deduplicated, so `times` is strictly increasing.
    let mut min_gap = usize::MAX;
    for pair in times.windows(2) {
        if let [a, b] = *pair {
            min_gap = min_gap.min(b - a);
        }
    }
    if let (Some(&first), Some(&last)) = (times.first(), times.last()) {
        // Guard midnight wrap-around as well (e.g. 23:45 followed by 00:15 is 30 minutes).
        let wrap_gap = (24 * 60 - last) + first;
        min_gap = min_gap.min(wrap_gap);
    }
    Some(min_gap)
}

/// Counts how many times per matching day a syntactically valid cron expression fires,
/// without applying frequency or minimum-gap limits (used to account for legacy stored rules).
pub fn count_per_day(text: &str) -> Option<usize> {
    let parts: Vec<&str> = text.split_whitespace().collect();
    if parts.len() != 5 {
        return None;
    }
    let (minutes, _, _) = field(&MINUTE, parts.first()?).ok()?;
    let (hours, _, _) = field(&HOUR, parts.get(1)?).ok()?;
    Some(minutes.len().saturating_mul(hours.len()))
}

#[cfg(test)]
mod gap_tests {
    use super::min_gap_minutes;

    #[test]
    fn min_gap_handles_intra_day_and_midnight_wrap() {
        assert_eq!(min_gap_minutes(&[0], &[8]), None);
        assert_eq!(
            min_gap_minutes(&[0], &(0..=23).collect::<Vec<_>>()),
            Some(60)
        );
        assert_eq!(
            min_gap_minutes(&[30], &(0..=23).collect::<Vec<_>>()),
            Some(60)
        );
        assert_eq!(min_gap_minutes(&[0, 30], &[8]), Some(30));
        assert_eq!(
            min_gap_minutes(&(0..=23).collect::<Vec<_>>(), &[8]),
            Some(1)
        );
        // Wrap-around across midnight: 23:45 -> 00:15 is 30 minutes.
        assert_eq!(min_gap_minutes(&[15, 45], &[0, 23]), Some(30));
        // Exact 60-minute wrap-around across midnight: 23:00 -> 00:00 is 60 minutes.
        assert_eq!(min_gap_minutes(&[0], &[0, 23]), Some(60));
        assert_eq!(min_gap_minutes(&[30], &[0, 23]), Some(60));
    }
}
