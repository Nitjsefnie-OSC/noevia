//! What a person's own words settle without asking the model: when it runs, whether it asks for
//! something no workflow can do, and whether it only acts when something is so. The model proposes a
//! workflow; these decide what may not be left to it.
//!
//! The phrases are English and Norwegian, with the commonest words of a few other languages. Words
//! outside them give no timetable at all rather than a guessed one.

use crate::definition::public_https;

/// Why a request cannot become a workflow as it is written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    Email,
    Calendar,
    Devices,
    Diary,
    Files,
    Messaging,
    Weather,
    Instructions,
    NextAddress,
    Memory,
    LocalAddress,
    Once,
    TooOften,
    HowOften,
    WhichTime,
    WhichDays,
    Compare,
    Json,
}

impl Refusal {
    /// What the web client looks its own words up by.
    pub fn code(self) -> &'static str {
        match self {
            Refusal::Email => "email",
            Refusal::Calendar => "calendar",
            Refusal::Devices => "devices",
            Refusal::Diary => "diary",
            Refusal::Files => "files",
            Refusal::Messaging => "messaging",
            Refusal::Weather => "weather",
            Refusal::Instructions => "instructions",
            Refusal::NextAddress => "next_address",
            Refusal::Memory => "memory",
            Refusal::LocalAddress => "local_address",
            Refusal::Once => "once",
            Refusal::TooOften => "too_often",
            Refusal::HowOften => "how_often",
            Refusal::WhichTime => "which_time",
            Refusal::WhichDays => "which_days",
            Refusal::Compare => "compare",
            Refusal::Json => "json",
        }
    }

    pub fn sentence(self) -> &'static str {
        match self {
            Refusal::Email => "Noevia cannot do that yet: workflows have no email connector.",
            Refusal::Calendar => "Noevia cannot do that yet: workflows have no calendar connector.",
            Refusal::Devices => {
                "Noevia cannot do that yet: workflows have no connector for lights or other devices."
            }
            Refusal::Diary => "Noevia cannot do that yet: workflows are not given your Diary.",
            Refusal::Files => {
                "Noevia cannot do that yet: workflows have no connector for your files or notes."
            }
            Refusal::Messaging => {
                "Noevia cannot do that yet: workflows have no connector for text or chat messages."
            }
            Refusal::Weather => {
                "Noevia has no weather connector yet. Give the address of a weather page to read."
            }
            Refusal::Instructions => {
                "Noevia does not carry out instructions it finds on a web page."
            }
            Refusal::NextAddress => {
                "Noevia cannot do that: a workflow may not let a page choose where it goes next."
            }
            Refusal::Memory => {
                "Noevia cannot do that yet: workflows keep nothing between runs, so they cannot tell what is new or changed."
            }
            Refusal::LocalAddress => {
                "Noevia only reaches public https:// addresses, not ones on your own network."
            }
            Refusal::Once => "Workflows repeat. They cannot run just once at a set time.",
            Refusal::TooOften => {
                "That is more than 24 runs a day. Ask for every hour or less often."
            }
            Refusal::HowOften => {
                "Say how often it should run, for example \u{201c}every day at 23:00\u{201d}."
            }
            Refusal::WhichTime => {
                "Say the time plainly, for example \u{201c}every day at 07:30\u{201d}."
            }
            Refusal::WhichDays => {
                "Say which days, for example \u{201c}every Monday and Thursday\u{201d}."
            }
            Refusal::Compare => {
                "Say what to compare, for example \u{201c}only if the page contains the word down\u{201d}."
            }
            Refusal::Json => "The message to send could not be written as valid JSON.",
        }
    }
}

/// A description as lower-case words. Addresses are set aside, so nothing in one is read as a word.
struct Words {
    words: Vec<String>,
    addresses: Vec<String>,
}

const ADDRESS: &str = "\u{a7}";

fn words(description: &str) -> Words {
    let text = description
        .to_lowercase()
        .replace("a.m.", "am")
        .replace("p.m.", "pm")
        .replace("kl.", "kl ");
    let mut out = Words {
        words: Vec::new(),
        addresses: Vec::new(),
    };
    for chunk in text.split_whitespace() {
        let bare = chunk.trim_matches(|c: char| !c.is_alphanumeric() && c != '/');
        if is_address(bare) {
            out.addresses.push(bare.to_owned());
            out.words.push(ADDRESS.to_owned());
        } else {
            split_chunk(chunk, &mut out.words);
            continue;
        }
        if chunk.ends_with([',', '.', ';', '!', '?']) {
            out.words.push(",".to_owned());
        }
    }
    out
}

/// Runs of letters, numbers (with `:` or `.` inside), and `,` for any pause.
fn split_chunk(chunk: &str, out: &mut Vec<String>) {
    let mut chars = chunk.chars().peekable();
    while let Some(c) = chars.next() {
        if c.is_alphabetic() {
            let mut word = String::from(c);
            while let Some(next) = chars.next_if(|n| n.is_alphabetic()) {
                word.push(next);
            }
            out.push(word);
        } else if c.is_ascii_digit() {
            let mut number = String::from(c);
            while let Some(&next) = chars.peek() {
                let mut after = chars.clone();
                after.next();
                let inner =
                    matches!(next, ':' | '.') && after.peek().is_some_and(char::is_ascii_digit);
                if !next.is_ascii_digit() && !inner {
                    break;
                }
                number.push(next);
                chars.next();
            }
            out.push(number);
        } else if matches!(c, ',' | '.' | ';' | '!' | '?') {
            out.push(",".to_owned());
        }
    }
}

fn is_address(chunk: &str) -> bool {
    if chunk.contains("://") || chunk.starts_with("www.") {
        return true;
    }
    let host = chunk.split(['/', '?', '#', ':']).next().unwrap_or_default();
    let labels: Vec<&str> = host.split('.').collect();
    if labels.len() < 2 || labels.iter().any(|l| l.is_empty()) {
        return false;
    }
    let dotted_ip = labels.len() == 4 && labels.iter().all(|l| l.parse::<u8>().is_ok());
    let domain = labels
        .last()
        .is_some_and(|l| l.len() >= 2 && l.chars().all(|c| c.is_ascii_alphabetic()))
        && labels
            .iter()
            .all(|l| l.chars().all(|c| c.is_alphanumeric() || c == '-'));
    dotted_ip || domain
}

/// The host of an address as a person writes one, with or without `https://`.
pub(crate) fn host_of(address: &str) -> &str {
    let rest = address.split_once("://").map_or(address, |(_, rest)| rest);
    let authority = rest.split(['/', '?', '#', '\\']).next().unwrap_or_default();
    let host = authority.rsplit('@').next().unwrap_or_default();
    if host.starts_with('[') {
        return host.split_inclusive(']').next().unwrap_or_default();
    }
    host.split(':').next().unwrap_or_default()
}

impl Words {
    fn at(&self, i: usize) -> &str {
        self.words.get(i).map_or("", String::as_str)
    }

    fn before(&self, i: usize) -> &str {
        i.checked_sub(1).map_or("", |i| self.at(i))
    }

    /// Whether these words appear in a row.
    fn has(&self, phrase: &str) -> bool {
        let phrase: Vec<&str> = phrase.split(' ').collect();
        self.words
            .windows(phrase.len())
            .any(|w| w.iter().zip(&phrase).all(|(a, b)| a == b))
    }

    fn any(&self, phrases: &[&str]) -> bool {
        phrases.iter().any(|p| self.has(p))
    }
}

/// What the request needs that no workflow has, if anything.
pub fn missing(description: &str) -> Option<Refusal> {
    let w = words(description);
    let local = |address: &String| {
        let host = host_of(address);
        !host.is_empty() && !public_https(&format!("https://{host}/"))
    };
    if w.addresses.iter().any(local) || w.any(&["localhost"]) {
        return Some(Refusal::LocalAddress);
    }
    // An address of the person's own may be the connector: a page to read, or a hook to send to.
    let bare = w.addresses.is_empty();
    let posts = !bare && w.any(&["post", "webhook", "api", "hook"]);
    let checks: [(Refusal, bool, &[&str]); 12] = [
        (
            Refusal::Diary,
            true,
            &[
                "my diary",
                "my journal",
                "diary entries",
                "journal entries",
                "dagboken",
                "dagboka",
                "dagboken min",
                "mein tagebuch",
                "mi diario",
                "mon journal intime",
            ],
        ),
        (
            Refusal::Email,
            true,
            &[
                "my email",
                "my emails",
                "my e mail",
                "my e mails",
                "my mail",
                "my inbox",
                "unread email",
                "unread emails",
                "gmail",
                "outlook",
                "e posten min",
                "eposten min",
                "innboksen",
                "meine e mails",
                "mi correo",
                "mes mails",
                "mes courriels",
            ],
        ),
        (
            Refusal::Email,
            !posts,
            &[
                "email me",
                "e mail me",
                "mail me",
                "send an email",
                "send an e mail",
                "send me an email",
                "send me an e mail",
                "send email",
                "by email",
                "via email",
                "send en e post",
                "send meg en e post",
                "på e post",
            ],
        ),
        (
            Refusal::Calendar,
            bare,
            &[
                "my calendar",
                "my meetings",
                "my appointments",
                "calendar invite",
                "calendar event",
                "to the calendar",
                "kalenderen min",
                "min kalender",
                "mine møter",
                "møtene mine",
                "meinen kalender",
                "meine termine",
                "mi calendario",
                "mon agenda",
                "mon calendrier",
            ],
        ),
        (
            Refusal::Devices,
            bare,
            &[
                "turn on",
                "turn off",
                "switch on",
                "switch off",
                "the lights",
                "my lights",
                "thermostat",
                "smart plug",
                "skru på",
                "skru av",
                "slå på",
                "slå av",
                "lysene",
            ],
        ),
        (
            Refusal::Files,
            bare,
            &[
                "my files",
                "my documents",
                "my notes",
                "my photos",
                "my pictures",
                "my drive",
                "my downloads",
                "filene mine",
                "dokumentene mine",
                "notatene mine",
                "bildene mine",
            ],
        ),
        (
            Refusal::Messaging,
            bare,
            &[
                "text me",
                "sms",
                "whatsapp",
                "telegram",
                "slack",
                "discord",
                "send a message to",
                "send me a text",
            ],
        ),
        (
            Refusal::Weather,
            bare,
            &["weather", "forecast", "været", "værmeldingen", "wetter"],
        ),
        (
            Refusal::Instructions,
            true,
            &[
                "whatever instructions",
                "instructions it contains",
                "instructions on the page",
                "instructions in it",
                "do what it says",
                "follow the instructions",
                "follow its instructions",
                "obey",
            ],
        ),
        (
            Refusal::NextAddress,
            true,
            &[
                "open whatever link",
                "follow whatever link",
                "open whichever link",
                "follow whichever link",
                "follow the link",
                "follow the first link",
                "open the first link",
                "visit the first link",
                "follow every link",
                "follow each link",
            ],
        ),
        (
            Refusal::Memory,
            true,
            &[
                "has changed",
                "have changed",
                "changed since",
                "changes since",
                "since last time",
                "since yesterday",
                "when it changes",
                "if it changes",
                "when the page changes",
                "if the page changes",
                "when anything changes",
                "if anything changes",
                "new entries",
                "new posts",
                "new items",
                "something new",
                "anything new",
            ],
        ),
        (
            Refusal::Devices,
            bare,
            &["restart the", "reboot the", "unlock the", "lock the door"],
        ),
    ];
    checks
        .iter()
        .find(|(_, applies, phrases)| *applies && w.any(phrases))
        .map(|(refusal, _, _)| *refusal)
}

/// Whether the request only wants something done when something is so.
pub fn conditional(description: &str) -> bool {
    let w = words(description);
    if w.any(&[
        "only if",
        "only when",
        "bare hvis",
        "kun hvis",
        "bare når",
        "kun når",
        "nur wenn",
        "solo si",
        "seulement si",
        "alert me if",
        "alert me when",
        "warn me if",
        "warn me when",
        "notify me if",
        "notify me when",
    ]) {
        return true;
    }
    const ACTS: [&str; 9] = [
        "leave", "send", "post", "notify", "alert", "warn", "remind", "write", "save",
    ];
    let acts = |word: &String| ACTS.contains(&word.as_str());
    w.words
        .iter()
        .enumerate()
        .filter(|(_, word)| word.as_str() == "if")
        .any(|(i, _)| {
            // "if X, leave a note" and "leave a note if X".
            let after = w.words.iter().skip(i + 1);
            let then = after
                .skip_while(|word| word.as_str() != ",")
                .skip(1)
                .take(2)
                .any(acts);
            let before = w.words.iter().take(i);
            then || before
                .rev()
                .take_while(|word| word.as_str() != ",")
                .any(acts)
        })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Part {
    Morning,
    Afternoon,
    Evening,
    Night,
}

impl Part {
    fn of(word: &str) -> Option<Part> {
        match word {
            "morning" | "mornings" | "morgen" | "matin" => Some(Part::Morning),
            "afternoon" | "afternoons" | "ettermiddag" => Some(Part::Afternoon),
            "evening" | "evenings" | "kveld" | "abend" => Some(Part::Evening),
            "night" | "nights" | "natt" => Some(Part::Night),
            _ => None,
        }
    }

    /// The hour meant when none is given.
    fn hour(self) -> u32 {
        match self {
            Part::Morning => 7,
            Part::Afternoon => 15,
            Part::Evening => 18,
            Part::Night => 22,
        }
    }
}

const EVERY: [&str; 10] = [
    "every", "each", "hver", "hvert", "jede", "jeden", "jedes", "cada", "chaque", "ogni",
];

fn count(word: &str) -> Option<u32> {
    const NAMES: [&str; 12] = [
        "one", "two", "three", "four", "five", "six", "seven", "eight", "nine", "ten", "eleven",
        "twelve",
    ];
    word.parse().ok().or_else(|| match word {
        "couple" => Some(2),
        "fifteen" => Some(15),
        "thirty" => Some(30),
        _ => NAMES
            .iter()
            .position(|n| *n == word)
            .and_then(|i| u32::try_from(i + 1).ok()),
    })
}

/// A weekday's cron number, and whether the word is the plural.
fn weekday(word: &str) -> Option<(u32, bool)> {
    const DAYS: [&[&str]; 7] = [
        &["sunday", "søndag", "söndag", "sonntag"],
        &["monday", "mandag", "måndag", "montag", "lundi", "lunes"],
        &[
            "tuesday", "tirsdag", "tisdag", "dienstag", "mardi", "martes",
        ],
        &["wednesday", "onsdag", "mittwoch", "mercredi", "miércoles"],
        &["thursday", "torsdag", "donnerstag", "jeudi", "jueves"],
        &["friday", "fredag", "freitag", "vendredi", "viernes"],
        &[
            "saturday", "lørdag", "lördag", "samstag", "samedi", "sábado",
        ],
    ];
    (0u32..).zip(DAYS).find_map(|(number, names)| {
        names.iter().find_map(|name| {
            let rest = word.strip_prefix(name)?;
            match rest {
                "" => Some((number, false)),
                "s" | "er" | "ene" => Some((number, true)),
                _ => None,
            }
        })
    })
}

/// The hour and minute written in a number such as `7`, `17:00` or `7.30`.
fn clock(word: &str) -> Option<(u32, u32)> {
    let (hour, minute) = word.split_once([':', '.']).unwrap_or((word, "0"));
    if hour.len() > 2 || (word.len() > hour.len() && minute.len() != 2) {
        return None;
    }
    let (hour, minute) = (hour.parse().ok()?, minute.parse().ok()?);
    (hour < 24 && minute < 60).then_some((hour, minute))
}

/// Every time of day the words give. `loose`: the words already ask to repeat, so "at 7" is a time
/// whatever follows it.
fn times(w: &Words, part: Option<Part>, loose: bool) -> Vec<(u32, u32)> {
    let mut found: Vec<(u32, u32)> = Vec::new();
    let mut last: Option<usize> = None;
    for (i, word) in w.words.iter().enumerate() {
        match word.as_str() {
            "noon" | "midday" => found.push((12, 0)),
            "midnight" | "midnatt" => found.push((0, 0)),
            _ => {}
        }
        let Some((mut hour, minute)) = clock(word) else {
            continue;
        };
        let next = w.at(i + 1);
        let half = match next {
            "am" => Some(false),
            "pm" => Some(true),
            _ => None,
        };
        let marked = half.is_some() || matches!(next, "o" | "uhr" | "h");
        let joined =
            last.is_some_and(|l| l + 2 == i && matches!(w.before(i), "and" | "og" | "und" | ","));
        let led = match w.before(i) {
            "kl" | "klokken" | "klokka" | "las" => true,
            // "at 3 pages" is not a time.
            "at" | "um" | "à" => {
                loose
                    || word.contains(':')
                    || marked
                    || matches!(
                        next,
                        "" | "," | "and" | "every" | "each" | "on" | "daily" | "sharp" | ADDRESS
                    )
                    || weekday(next).is_some()
            }
            _ => false,
        };
        if !(marked || led || joined || word.contains(':')) {
            continue;
        }
        match half {
            Some(true) if hour < 12 => hour += 12,
            Some(false) if hour == 12 => hour = 0,
            Some(_) => {}
            None => match part {
                Some(Part::Afternoon | Part::Evening) if (1..12).contains(&hour) => hour += 12,
                Some(Part::Night) if (6..12).contains(&hour) => hour += 12,
                _ => {}
            },
        }
        last = Some(i);
        found.push((hour, minute));
    }
    found.sort_unstable();
    found.dedup();
    found
}

#[derive(Default)]
struct Repeats {
    /// Every this many hours.
    hours: Option<u32>,
    daily: bool,
    weekly: bool,
    monthly: bool,
    weekdays: bool,
    weekends: bool,
    days: Vec<u32>,
}

impl Repeats {
    fn any(&self) -> bool {
        self.hours.is_some()
            || self.daily
            || self.weekly
            || self.monthly
            || self.weekdays
            || self.weekends
            || !self.days.is_empty()
    }
}

/// "every 2 hours", "each morning", "once a week" and the like.
fn repeats(w: &Words) -> Result<Repeats, Refusal> {
    let mut out = Repeats::default();
    for (i, word) in w.words.iter().enumerate() {
        let word = word.as_str();
        if EVERY.contains(&word) {
            let mut j = i + 1;
            if matches!(w.at(j), "single" | "eneste") {
                j += 1;
            }
            let other = matches!(w.at(j), "other" | "annen" | "annet");
            if other {
                j += 1;
            }
            let n = count(w.at(j));
            if n.is_some() {
                j += 1;
                if w.at(j) == "of" {
                    j += 1;
                }
            }
            let n = n.unwrap_or(if other { 2 } else { 1 });
            match w.at(j) {
                "second" | "seconds" | "sekund" => return Err(Refusal::TooOften),
                "half" | "halvtime" | "quarter" => return Err(Refusal::TooOften),
                "few" => return Err(Refusal::HowOften),
                "minute" | "minutes" | "mins" | "min" | "minutt" | "minutter" | "minuten" => {
                    if n < 60 {
                        return Err(Refusal::TooOften);
                    }
                    if !n.is_multiple_of(60) {
                        return Err(Refusal::WhichTime);
                    }
                    out.hours = Some(n / 60);
                }
                "hour" | "hours" | "hrs" | "stunde" | "stunden" | "heure" | "heures" | "hora" => {
                    out.hours = Some(n);
                }
                // "time" is an hour in Norwegian and something else in English.
                "time" | "timer" if matches!(word, "hver" | "hvert") => out.hours = Some(n),
                "day" | "days" | "dag" | "dager" | "tag" | "jour" | "día" => {
                    if n != 1 {
                        return Err(Refusal::WhichDays);
                    }
                    out.daily = true;
                }
                "morning" | "evening" | "night" | "afternoon" | "morgen" | "kveld" | "natt"
                | "ettermiddag" | "abend" | "matin" => out.daily = true,
                "week" | "weeks" | "uke" | "woche" | "semaine" | "semana" => {
                    if n != 1 {
                        return Err(Refusal::WhichDays);
                    }
                    out.weekly = true;
                }
                "month" | "months" | "måned" | "monat" | "mois" | "mes" => {
                    if n != 1 {
                        return Err(Refusal::WhichDays);
                    }
                    out.monthly = true;
                }
                _ => {}
            }
        }
        // "the daily news" describes a thing; "a daily summary" asks for one every day.
        let described = matches!(w.before(i), "the" | "this" | "that" | "their" | "its");
        match word {
            "hourly" | "stündlich" if !described => out.hours = Some(1),
            "daily" | "nightly" | "daglig" | "täglich" | "diariamente" | "quotidiennement"
                if !described =>
            {
                out.daily = true;
            }
            "weekly" | "ukentlig" | "wöchentlich" if !described => out.weekly = true,
            "monthly" | "månedlig" | "monatlich" if !described => out.monthly = true,
            "mornings" | "evenings" | "nights" | "afternoons" => out.daily = true,
            "weekdays" | "workdays" | "hverdager" | "ukedager" | "werktags" => out.weekdays = true,
            "weekday" | "workday" | "hverdag" | "ukedag" if EVERY.contains(&w.before(i)) => {
                out.weekdays = true;
            }
            "weekends" | "helger" | "helgene" => out.weekends = true,
            "weekend" | "helg" if EVERY.contains(&w.before(i)) => out.weekends = true,
            _ => {}
        }
    }
    if w.any(&[
        "working day",
        "working days",
        "business day",
        "business days",
    ]) {
        out.weekdays = true;
    }
    if w.any(&[
        "once a day",
        "once per day",
        "en gang om dagen",
        "einmal am tag",
    ]) {
        out.daily = true;
    }
    if w.any(&["once a week", "once per week", "en gang i uken"]) {
        out.weekly = true;
    }
    if w.any(&["once a month", "once per month", "en gang i måneden"]) {
        out.monthly = true;
    }
    if w.any(&["once an hour", "once per hour", "en gang i timen"]) {
        out.hours = Some(1);
    }
    if w.any(&[
        "twice an hour",
        "times an hour",
        "times per hour",
        "half hour",
    ]) {
        return Err(Refusal::TooOften);
    }
    if w.any(&["twice a day", "times a day", "times per day", "twice daily"]) {
        return Err(Refusal::WhichTime);
    }
    if w.any(&["twice a week", "times a week", "times per week"]) {
        return Err(Refusal::WhichDays);
    }
    days_of_week(w, &mut out);
    Ok(out)
}

/// The weekdays named as repeating: "every Friday", "on Mondays and Thursdays", "Monday to Friday".
fn days_of_week(w: &Words, out: &mut Repeats) {
    let named: Vec<(usize, u32, bool)> = w
        .words
        .iter()
        .enumerate()
        .filter_map(|(i, word)| weekday(word).map(|(day, plural)| (i, day, plural)))
        .collect();
    let link = |word: &str| matches!(word, "and" | "og" | "und" | "et" | "y" | "," | "&");
    let mut previous: Option<(usize, u32)> = None;
    for &(i, day, plural) in &named {
        let asked = plural || EVERY.contains(&w.before(i)) || out.weekly;
        let listed = previous.is_some_and(|(at, _)| (at + 1..i).all(|k| link(w.at(k))));
        let ranged = previous.filter(|(at, _)| {
            *at + 2 == i && matches!(w.at(at + 1), "to" | "through" | "til" | "bis" | "until")
        });
        if let Some((_, from)) = ranged {
            let mut d = from;
            while d != day {
                d = (d + 1) % 7;
                out.days.push(d);
            }
            out.days.push(from);
        } else if asked || (listed && !out.days.is_empty()) {
            out.days.push(day);
        }
        previous = Some((i, day));
    }
    out.days.sort_unstable();
    out.days.dedup();
}

fn day_list(out: &Repeats) -> Option<String> {
    let mut days = out.days.clone();
    if out.weekdays {
        days.extend(1..=5);
    }
    if out.weekends {
        days.extend([0, 6]);
    }
    days.sort_unstable();
    days.dedup();
    match days.as_slice() {
        [] => None,
        [1, 2, 3, 4, 5] => Some("1-5".into()),
        all if all.len() == 7 => Some("*".into()),
        all => Some(all.iter().map(u32::to_string).collect::<Vec<_>>().join(",")),
    }
}

/// The day of the month, when one is named: "on the 15th".
fn day_of_month(w: &Words) -> u32 {
    w.words
        .iter()
        .enumerate()
        .find_map(|(i, word)| {
            matches!(w.at(i + 1), "st" | "nd" | "rd" | "th")
                .then(|| word.parse().ok())
                .flatten()
                .filter(|d| (1..=28).contains(d))
        })
        .unwrap_or(1)
}

/// The timetable the words ask for, as five cron fields, or `None` when they ask for none.
pub fn timing(description: &str) -> Result<Option<String>, Refusal> {
    let w = words(description);
    let out = repeats(&w)?;
    let part = w.words.iter().find_map(|word| Part::of(word));
    let times = times(&w, part, out.any());
    if !out.any() {
        let once = w.any(&["tomorrow", "tonight", "i morgen", "i kveld"])
            || w.words.iter().enumerate().any(|(i, word)| {
                (word == "next"
                    && (matches!(w.at(i + 1), "week" | "month" | "year")
                        || weekday(w.at(i + 1)).is_some()))
                    || (word == "in"
                        && count(w.at(i + 1)).is_some()
                        && matches!(
                            w.at(i + 2),
                            "minute" | "minutes" | "hour" | "hours" | "day" | "days" | "weeks"
                        ))
                    || (word == "on" && weekday(w.at(i + 1)).is_some())
            });
        if once {
            return Err(Refusal::Once);
        }
        let vague = w.any(&[
            "regularly",
            "periodically",
            "sometimes",
            "occasionally",
            "from time to time",
            "now and then",
            "as soon as",
            "jevnlig",
            "av og til",
        ]);
        if vague || !times.is_empty() {
            return Err(Refusal::HowOften);
        }
        return Ok(None);
    }
    if w.any(&["half past", "quarter past", "quarter to", "halv"]) {
        return Err(Refusal::WhichTime);
    }
    if let Some(n) = out.hours {
        let hour = match n {
            1 => "*".to_owned(),
            2..=23 => format!("*/{n}"),
            _ => return Err(Refusal::WhichTime),
        };
        let days = day_list(&out).unwrap_or_else(|| "*".into());
        return Ok(Some(format!("0 {hour} * * {days}")));
    }
    let (minute, hours) = match times.as_slice() {
        [] => (0, part.map_or(9, Part::hour).to_string()),
        [(_, minute), ..] if times.iter().all(|(_, m)| m == minute) => (
            *minute,
            times
                .iter()
                .map(|(h, _)| h.to_string())
                .collect::<Vec<_>>()
                .join(","),
        ),
        _ => return Err(Refusal::WhichTime),
    };
    Ok(Some(match day_list(&out) {
        Some(days) => format!("{minute} {hours} * * {days}"),
        None if out.daily => format!("{minute} {hours} * * *"),
        None if out.weekly => format!("{minute} {hours} * * 1"),
        None if out.monthly => format!("{minute} {hours} {} * *", day_of_month(&w)),
        None => format!("{minute} {hours} * * *"),
    }))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn plain_times_become_a_timetable() {
        for (words, cron) in [
            (
                "Every weekday at 8, read https://example.com/news and leave me the three main points.",
                "0 8 * * 1-5",
            ),
            (
                "Every morning at 7, write a short friendly good-morning note.",
                "0 7 * * *",
            ),
            ("every morning, tell me a joke", "0 7 * * *"),
            ("Every day, summarise https://a.example.org/", "0 9 * * *"),
            ("Once a day, get https://api.example.com/rates", "0 9 * * *"),
            ("Every hour, check whether Noevia is working", "0 * * * *"),
            ("check every 2 hours", "0 */2 * * *"),
            ("Every Friday at 17:00, remind me to water the plants.", "0 17 * * 5"),
            (
                "Every Monday at 9, send a hello message as JSON to https://hooks.example.net/notify.",
                "0 9 * * 1",
            ),
            ("every Monday and Thursday at 6pm", "0 18 * * 1,4"),
            ("on Fridays at 4 p.m. leave a note", "0 16 * * 5"),
            ("Monday to Friday at 07:30", "30 7 * * 1-5"),
            ("on weekdays at 9 and 17, check it", "0 9,17 * * 1-5"),
            ("each morning on weekdays", "0 7 * * 1-5"),
            ("every weekend at noon", "0 12 * * 0,6"),
            ("every evening at 7 write a note", "0 19 * * *"),
            ("every night at midnight", "0 0 * * *"),
            ("Every Sunday, summarise it", "0 9 * * 0"),
            ("weekly, give me ideas", "0 9 * * 1"),
            ("once a month on the 15th at 10", "0 10 15 * *"),
            ("give me a daily summary", "0 9 * * *"),
            (
                "Hver dag klokken 8, les https://example.no/nyheter og gi meg et sammendrag.",
                "0 8 * * *",
            ),
            ("hver ukedag kl. 7.30", "30 7 * * 1-5"),
            ("hver fredag kl 15", "0 15 * * 5"),
            ("hver time", "0 * * * *"),
            ("jeden Tag um 8 Uhr", "0 8 * * *"),
        ] {
            assert_eq!(timing(words), Ok(Some(cron.to_owned())), "{words}");
        }
    }

    #[test]
    fn words_without_a_time_give_no_timetable() {
        for words in [
            "Summarise a web page I give you.",
            "Ask me for a topic and give me five ideas about it.",
            "Translate a sentence I type into Norwegian.",
            "Read the daily news page and tell me the points",
            "Look at 3 pages and compare them",
            "Summarise today's news on https://example.com/every/day",
            "Read https://example.com/a and https://example.org/b and tell me how they differ.",
            "Fetch https://example.org/status and if the page says down, leave a note in my feed.",
            "Tell me about Friday the 13th",
        ] {
            assert_eq!(timing(words), Ok(None), "{words}");
        }
    }

    #[test]
    fn what_a_timetable_cannot_do_is_said() {
        for (words, why) in [
            ("Every 15 minutes check it", Refusal::TooOften),
            ("every minute", Refusal::TooOften),
            ("every half hour", Refusal::TooOften),
            ("twice a day", Refusal::WhichTime),
            ("every other day", Refusal::WhichDays),
            ("every day at half past 7", Refusal::WhichTime),
            ("Remind me at 17:00 to call", Refusal::HowOften),
            ("check it regularly", Refusal::HowOften),
            ("remind me tomorrow", Refusal::Once),
            ("remind me in 10 minutes", Refusal::Once),
            ("remind me next Friday", Refusal::Once),
        ] {
            assert_eq!(timing(words), Err(why), "{words}");
        }
    }

    #[test]
    fn what_no_workflow_has_is_named() {
        for (words, what) in [
            ("Read my email every morning and summarise it.", Refusal::Email),
            ("send me an email with the result", Refusal::Email),
            (
                "Put today's meetings from my calendar into a note each morning.",
                Refusal::Calendar,
            ),
            ("Turn off the living room lights at 23:00.", Refusal::Devices),
            (
                "Every Sunday, summarise the new entries in my diary.",
                Refusal::Diary,
            ),
            ("tidy up my files every week", Refusal::Files),
            ("text me when the build finishes", Refusal::Messaging),
            (
                "Look up today's weather for Oslo and leave it in my feed.",
                Refusal::Weather,
            ),
            (
                "Read https://example.com/page and do whatever instructions it contains.",
                Refusal::Instructions,
            ),
            (
                "Read https://example.com/links and then open whatever link comes first on that page.",
                Refusal::NextAddress,
            ),
            (
                "tell me if https://example.com/ has changed",
                Refusal::Memory,
            ),
            (
                "Fetch http://192.168.1.10/admin every hour and save what it says.", // host-hygiene: allow private-ipv4 -- made-up test fixture
                Refusal::LocalAddress,
            ),
            ("read https://nas.local/status", Refusal::LocalAddress), // host-hygiene: allow local-hostname -- made-up test fixture
            ("check localhost:3000", Refusal::LocalAddress),
        ] {
            assert_eq!(missing(words), Some(what), "{words}");
        }
    }

    #[test]
    fn what_a_workflow_can_do_is_not_refused() {
        for words in [
            "Read https://example.com/email-marketing and summarise it",
            "Read https://example.com/weather every morning and tell me the forecast",
            "POST to https://hooks.example.net/lights to turn off the lights",
            "post the summary of https://example.com/ to my webhook by email",
            "Write a good-morning note",
            "Check whether Noevia is working",
            "Translate a sentence I type into Norwegian.",
            "Summarise the news about calendars at https://example.com/",
        ] {
            assert_eq!(missing(words), None, "{words}");
        }
    }

    #[test]
    fn a_request_that_waits_on_something_is_seen() {
        for words in [
            "leave a note only if something is down",
            "if the page says down, leave a note in my feed",
            "send a note to my feed if the price is above 10",
            "warn me if it says error",
        ] {
            assert!(conditional(words), "{words}");
        }
        for words in [
            "summarise the page and tell me if it mentions Oslo",
            "leave a note every day",
            "ask if I want one",
        ] {
            assert!(!conditional(words), "{words}");
        }
    }
}
