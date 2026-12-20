//! Agents schedules (L38 PR 6). A schedule is a five-field cron rule read in an IANA time zone; this crate is the
//! pure part of it:
//! - [`Cron`]: the rule, at most [`MAX_PER_DAY`] runs a day and at least [`MIN_GAP_MINUTES`] minutes apart;
//! - [`next_run`], [`due_slot`], [`local_text`]: when it runs, in that zone, daylight saving included;
//! - [`parse_phrase`]: "every weekday at 8" to a rule, strictly (an ambiguous phrase is refused with a question);
//! - [`describe`]: a rule in words.
//!
//! No files, no clock, no model: the server (`agent_schedules.rs`) stores, serves and fires them.

mod cron;
mod describe;
mod phrase;
mod time;

pub use chrono_tz::Tz;
pub use cron::{count_per_day, Cron, RuleError, MAX_PER_DAY, MIN_GAP_MINUTES};
pub use describe::describe;
pub use phrase::{parse_phrase, Kind, Parsed, PhraseError, MAX_PHRASE};
pub use time::{due_slot, local_iso, local_text, next_run, slot_instant, slot_key};

/// An IANA zone name as the schedules store it (`America/New_York`), or `None`.
pub fn parse_zone(name: &str) -> Option<Tz> {
    let name = name.trim();
    if name.is_empty() || name.len() > 64 {
        return None;
    }
    name.parse::<Tz>().ok()
}
