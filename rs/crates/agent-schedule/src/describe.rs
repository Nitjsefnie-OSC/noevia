//! A rule in words, for the schedules list and the confirmation: "Every weekday at 08:00".
//! Times are 24-hour local times of the schedule's zone; a rule too unusual for a sentence is shown as its text.

use crate::cron::Cron;

const DAY_NAMES: [&str; 7] = [
    "Sunday",
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
];
const MONTH_NAMES: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];

fn join_and(items: &[String]) -> String {
    match items {
        [] => String::new(),
        [one] => one.clone(),
        [init @ .., last] => format!("{} and {}", init.join(", "), last),
    }
}

fn ordinal(n: u8) -> String {
    let suffix = match (n % 100, n % 10) {
        (11..=13, _) => "th",
        (_, 1) => "st",
        (_, 2) => "nd",
        (_, 3) => "rd",
        _ => "th",
    };
    format!("{n}{suffix}")
}

fn time_text(rule: &Cron) -> String {
    let times: Vec<String> = rule
        .times()
        .iter()
        .map(|(h, m)| format!("{h:02}:{m:02}"))
        .collect();
    join_and(&times)
}

/// The day part: "Every day", "Every weekday", "Every Monday and Thursday", "On the 15th of every month".
fn days_text(rule: &Cron) -> Option<String> {
    if !rule.months().is_empty() && rule.months().len() != 12 {
        let months: Vec<String> = rule
            .months()
            .iter()
            .filter_map(|m| {
                MONTH_NAMES
                    .get(usize::from(*m).saturating_sub(1))
                    .map(|s| (*s).to_owned())
            })
            .collect();
        if rule.day_of_month_any() && rule.weekday_any() {
            return Some(format!("Every day in {}", join_and(&months)));
        }
        return None;
    }
    match (rule.day_of_month_any(), rule.weekday_any()) {
        (true, true) => Some("Every day".to_owned()),
        (true, false) => {
            let d = rule.weekdays();
            if d == [1, 2, 3, 4, 5] {
                return Some("Every weekday".to_owned());
            }
            if d == [0, 6] {
                return Some("Every weekend".to_owned());
            }
            if d.len() == 7 {
                return Some("Every day".to_owned());
            }
            let names: Vec<String> = d
                .iter()
                .filter_map(|x| DAY_NAMES.get(usize::from(*x)).map(|s| (*s).to_owned()))
                .collect();
            Some(format!("Every {}", join_and(&names)))
        }
        (false, true) => {
            let days: Vec<String> = rule.days_of_month().iter().map(|d| ordinal(*d)).collect();
            Some(format!("On the {} of every month", join_and(&days)))
        }
        (false, false) => None,
    }
}

/// "Every weekday at 08:00", or the rule's own text when it has no plain wording.
pub fn describe(rule: &Cron) -> String {
    // Whole-hour steps: "Every 2 hours" (on the hour).
    let hours = rule.hours();
    if rule.minutes() == [0] && hours.len() > 1 && hours.len() < 24 {
        if let (Some(first), Some(second)) = (hours.first(), hours.get(1)) {
            let step = second.saturating_sub(*first);
            let even = step > 0
                && *first == 0
                && hours
                    .iter()
                    .enumerate()
                    .all(|(i, h)| usize::from(*h) == i * usize::from(step))
                && 24 % usize::from(step) == 0
                && hours.len() == 24 / usize::from(step);
            if even && rule.day_of_month_any() && rule.weekday_any() && rule.months().len() == 12 {
                return format!("Every {step} hours");
            }
        }
    }
    if rule.minutes() == [0] && hours.len() == 24 && rule.day_of_month_any() && rule.weekday_any() {
        return "Every hour".to_owned();
    }
    match days_text(rule) {
        Some(days) => format!("{days} at {}", time_text(rule)),
        None => format!("Rule {}", rule.as_str()),
    }
}
