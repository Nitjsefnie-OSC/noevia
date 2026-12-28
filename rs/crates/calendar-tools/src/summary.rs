//! What the model sees: small JSON objects for calendars, events, to-dos and contacts, every
//! text capped. Nothing here names the server, the home address or any credential: hrefs are
//! relative to the home.

use crate::dav::Resource;
use crate::intervals::{self, FreeSlot, IntervalAnalysis, IntervalConflict};
use crate::objects::{self, ContactView, EventView, TodoView, When};
use crate::time::Utc;
use crate::{TimeRange, ToolError};
use js_json::JValue;

/// The most events one answer lists.
pub const MAX_EVENTS: usize = 50;
/// The most to-dos one answer lists.
pub const MAX_TODOS: usize = 50;
/// The most contacts one answer lists.
pub const MAX_CONTACTS: usize = 25;
/// The most calendars one answer lists.
pub const MAX_CALENDARS: usize = 100;
/// The longest description shown, in characters (a longer one is cut and ends with `…`).
pub const MAX_DESCRIPTION_CHARS: usize = 500;
/// The longest other text shown (summary, location, name, …), in characters.
pub const MAX_TEXT_CHARS: usize = 200;

/// `text` cut to `max` characters, ending in `…` when cut.
pub fn capped(text: &str, max: usize) -> String {
    let text = text.trim();
    if text.chars().count() <= max {
        return text.to_owned();
    }
    let mut out: String = text.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}

fn stringify(value: &JValue) -> String {
    js_json::stringify(value).unwrap_or_default()
}

fn count(n: usize) -> JValue {
    JValue::from(u32::try_from(n).unwrap_or(u32::MAX))
}

struct Fields(Vec<(String, JValue)>);

impl Fields {
    fn new() -> Self {
        Self(Vec::new())
    }
    fn put(&mut self, key: &str, value: JValue) {
        self.0.push((key.to_owned(), value));
    }
    fn text(&mut self, key: &str, text: Option<&str>, max: usize) {
        if let Some(text) = text {
            self.put(key, JValue::from(capped(text, max)));
        }
    }
    fn flag(&mut self, key: &str, on: bool) {
        if on {
            self.put(key, JValue::from(true));
        }
    }
    fn when(&mut self, key: &str, when: Option<&When>) {
        if let Some(when) = when {
            self.put(key, JValue::from(capped(&when.shown, 40)));
        }
    }
    fn done(self) -> JValue {
        JValue::Obj(self.0)
    }
}

/// One event: `href`, `summary`, `start`, `end` (or `duration`), `timeZone` (the start's
/// `TZID`), `allDay`, `location`, `description`, `status`, `repeats`; absent fields left out.
pub fn event_json(href: &str, event: &EventView) -> JValue {
    let mut f = Fields::new();
    f.put("href", JValue::from(href));
    f.text("summary", event.summary.as_deref(), MAX_TEXT_CHARS);
    f.when("start", event.start.as_ref());
    f.when("end", event.end.as_ref());
    if event.end.is_none() {
        f.text("duration", event.duration.as_deref(), 40);
    }
    let tz = event.start.as_ref().and_then(|w| w.tz.as_deref());
    f.text("timeZone", tz, 64);
    f.flag("allDay", event.start.as_ref().is_some_and(|w| w.date_only));
    f.text("location", event.location.as_deref(), MAX_TEXT_CHARS);
    f.text(
        "description",
        event.description.as_deref(),
        MAX_DESCRIPTION_CHARS,
    );
    f.text("status", event.status.as_deref(), 32);
    f.flag("repeats", event.repeats);
    f.done()
}

/// One to-do: `href`, `summary`, `due`, `start`, `timeZone` (the due's or start's `TZID`),
/// `done`, `completed`, `percentComplete`, `status`, `description`, `repeats`.
pub fn todo_json(href: &str, todo: &TodoView) -> JValue {
    let mut f = Fields::new();
    f.put("href", JValue::from(href));
    f.text("summary", todo.summary.as_deref(), MAX_TEXT_CHARS);
    f.when("due", todo.due.as_ref());
    f.when("start", todo.start.as_ref());
    let tz = todo
        .due
        .as_ref()
        .or(todo.start.as_ref())
        .and_then(|w| w.tz.as_deref());
    f.text("timeZone", tz, 64);
    f.put("done", JValue::from(todo.done()));
    f.when("completed", todo.completed.as_ref());
    if let Some(percent) = todo.percent {
        f.put("percentComplete", JValue::from(u32::from(percent)));
    }
    f.text("status", todo.status.as_deref(), 32);
    f.text(
        "description",
        todo.description.as_deref(),
        MAX_DESCRIPTION_CHARS,
    );
    f.flag("repeats", todo.repeats);
    f.done()
}

/// One contact: `href`, `name`, `emails`, `phones`, `org`.
pub fn contact_json(href: &str, contact: &ContactView) -> JValue {
    let mut f = Fields::new();
    f.put("href", JValue::from(href));
    f.text("name", contact.name.as_deref(), MAX_TEXT_CHARS);
    let list = |values: &[String]| {
        JValue::Arr(
            values
                .iter()
                .map(|v| JValue::from(capped(v, MAX_TEXT_CHARS)))
                .collect(),
        )
    };
    if !contact.emails.is_empty() {
        f.put("emails", list(&contact.emails));
    }
    if !contact.phones.is_empty() {
        f.put("phones", list(&contact.phones));
    }
    f.text("org", contact.org.as_deref(), MAX_TEXT_CHARS);
    f.done()
}

/// `calendar_list`'s answer: `{"calendars":[{href, name, components}]}` from a home's
/// `PROPFIND` (only collections that are calendars).
pub fn calendars_answer(resources: &[Resource]) -> String {
    let mut complete = true;
    let mut calendars = Vec::new();
    for resource in resources.iter().filter(|r| r.calendar) {
        if calendars.len() >= MAX_CALENDARS {
            complete = false;
            break;
        }
        let mut f = Fields::new();
        f.put("href", JValue::from(resource.href.as_str()));
        f.text("name", resource.display_name.as_deref(), MAX_TEXT_CHARS);
        if !resource.components.is_empty() {
            f.put(
                "components",
                JValue::Arr(
                    resource
                        .components
                        .iter()
                        .map(|c| JValue::from(c.as_str()))
                        .collect(),
                ),
            );
        }
        calendars.push(f.done());
    }
    stringify(&JValue::obj([
        ("calendars", JValue::Arr(calendars)),
        ("complete", JValue::from(complete)),
    ]))
}

/// A list answer: `{key: [...], complete, unreadable?}`. `complete` is false when the source was
/// cut or the list was.
fn list_answer(key: &str, items: Vec<JValue>, complete: bool, unreadable: usize) -> String {
    let mut f = Fields::new();
    f.put(key, JValue::Arr(items));
    f.put("complete", JValue::from(complete));
    if unreadable > 0 {
        f.put("unreadable", count(unreadable));
    }
    stringify(&f.done())
}

fn format_timestamp(secs: i64) -> JValue {
    match Utc::from_unix(secs) {
        Some(utc) => JValue::from(utc.iso()),
        None => JValue::from(secs.to_string()),
    }
}

fn conflict_json(conflict: &IntervalConflict) -> JValue {
    let mut f = Fields::new();
    f.put("firstHref", JValue::from(conflict.first_id.as_str()));
    f.put("secondHref", JValue::from(conflict.second_id.as_str()));
    f.put("firstIndex", count(conflict.first_index));
    f.put("secondIndex", count(conflict.second_index));
    f.put("relation", JValue::from(conflict.relation.as_str()));
    f.put(
        "overlapStart",
        format_timestamp(conflict.overlap_start_secs),
    );
    f.put("overlapEnd", format_timestamp(conflict.overlap_end_secs));
    f.put("overlapSecs", JValue::from(conflict.overlap_secs));
    f.put("overlapMinutes", JValue::from(conflict.overlap_minutes));
    f.done()
}

fn free_slot_json(slot: &FreeSlot) -> JValue {
    let mut f = Fields::new();
    f.put("start", format_timestamp(slot.start_secs));
    f.put("end", format_timestamp(slot.end_secs));
    f.put("durationSecs", JValue::from(slot.duration_secs));
    f.put("durationMinutes", JValue::from(slot.duration_minutes));
    f.done()
}

/// Compact model-facing JSON for an [`IntervalAnalysis`]: `conflicts`, optional `freeSlots`,
/// `analyzedCount`, `skippedCount`, `truncated`. Contains only home-relative hrefs and UTC times
/// (zero server names, credentials, or secrets).
pub fn interval_analysis_json(analysis: &IntervalAnalysis) -> JValue {
    let mut f = Fields::new();
    f.put(
        "conflicts",
        JValue::Arr(analysis.conflicts.iter().map(conflict_json).collect()),
    );
    if let Some(slots) = &analysis.free_slots {
        f.put(
            "freeSlots",
            JValue::Arr(slots.iter().map(free_slot_json).collect()),
        );
    }
    f.put("analyzedCount", count(analysis.stats.analyzed_count));
    f.put("skippedCount", count(analysis.stats.skipped_count()));
    f.put("truncated", JValue::from(analysis.truncated()));
    f.done()
}

/// `calendar_events`' answer from calendar-query responses (one or more calendars' resources
/// put together; `complete` false when any was cut): at most [`MAX_EVENTS`] events, sorted by
/// start as shown. An object that cannot be read is counted as `unreadable`.
///
/// Strictly off by default: attaches `intervalAnalysis` only when
/// `NOEVIA_CALENDAR_INTERVAL_ANALYSIS` is strictly `"1"`.
pub fn events_answer(resources: &[Resource], complete: bool) -> String {
    events_answer_with_analysis(
        resources,
        complete,
        None,
        intervals::interval_analysis_enabled_from_env(),
    )
}

/// Like [`events_answer`], with an optional query `window` for free-slot calculation when
/// `NOEVIA_CALENDAR_INTERVAL_ANALYSIS` is strictly `"1"`.
pub fn events_answer_in_window(
    resources: &[Resource],
    complete: bool,
    window: Option<&TimeRange>,
) -> String {
    events_answer_with_analysis(
        resources,
        complete,
        window,
        intervals::interval_analysis_enabled_from_env(),
    )
}

/// Pure flag-gated variant of [`events_answer_in_window`] for race-free testing of the strict
/// `"1"` opt-in check.
pub fn events_answer_for_flag(
    resources: &[Resource],
    complete: bool,
    window: Option<&TimeRange>,
    flag_value: Option<&str>,
) -> String {
    events_answer_with_analysis(
        resources,
        complete,
        window,
        intervals::is_interval_analysis_flag_enabled(flag_value),
    )
}

/// Pure, deterministic variant of [`events_answer`].
///
/// When `with_analysis` is `false`, output is byte-for-byte identical to the baseline event list
/// JSON (no `intervalAnalysis` field). When `with_analysis` is `true`, attaches a compact
/// `intervalAnalysis` object computed over the kept events.
pub fn events_answer_with_analysis(
    resources: &[Resource],
    complete: bool,
    window: Option<&TimeRange>,
    with_analysis: bool,
) -> String {
    struct EventEntry {
        start: String,
        json: JValue,
        kept: Option<(String, EventView)>,
    }

    let mut unreadable = 0usize;
    let mut events: Vec<EventEntry> = Vec::new();
    for resource in resources {
        let Some(data) = &resource.calendar_data else {
            continue;
        };
        match objects::events_of(data) {
            Ok(views) => {
                for view in views {
                    let start = view
                        .start
                        .as_ref()
                        .map(|w| w.shown.clone())
                        .unwrap_or_default();
                    let json = event_json(&resource.href, &view);
                    let kept = with_analysis.then(|| (resource.href.clone(), view));
                    events.push(EventEntry { start, json, kept });
                }
            }
            Err(_) => unreadable += 1,
        }
    }
    events.sort_by(|a, b| a.start.as_str().cmp(b.start.as_str()));
    let complete = complete && events.len() <= MAX_EVENTS;

    let mut items = Vec::with_capacity(events.len().min(MAX_EVENTS));
    let mut analyzed_views = Vec::new();
    for entry in events.into_iter().take(MAX_EVENTS) {
        items.push(entry.json);
        if let Some(pair) = entry.kept {
            analyzed_views.push(pair);
        }
    }

    if !with_analysis {
        return list_answer("events", items, complete, unreadable);
    }

    let window_secs = window.map(|r| (r.start.unix(), r.end.unix()));
    let analysis = intervals::analyze_events(
        analyzed_views
            .iter()
            .map(|(href, view)| (href.as_str(), view)),
        window_secs,
        1,
    );

    let mut f = Fields::new();
    f.put("events", JValue::Arr(items));
    f.put("complete", JValue::from(complete));
    if unreadable > 0 {
        f.put("unreadable", count(unreadable));
    }
    f.put("intervalAnalysis", interval_analysis_json(&analysis));
    stringify(&f.done())
}

/// `calendar_todos`' answer: at most [`MAX_TODOS`] to-dos; done ones left out unless
/// `include_done`, also those the server's `is-not-defined` filter kept because they have
/// `STATUS:COMPLETED` but no `COMPLETED` time.
pub fn todos_answer(resources: &[Resource], include_done: bool, complete: bool) -> String {
    let mut unreadable = 0usize;
    let mut todos = Vec::new();
    let mut more = false;
    for resource in resources {
        let Some(data) = &resource.calendar_data else {
            continue;
        };
        match objects::todos_of(data) {
            Ok(views) => {
                for view in views.iter().filter(|v| include_done || !v.done()) {
                    if todos.len() >= MAX_TODOS {
                        more = true;
                        break;
                    }
                    todos.push(todo_json(&resource.href, view));
                }
            }
            Err(_) => unreadable += 1,
        }
    }
    list_answer("todos", todos, complete && !more, unreadable)
}

/// `contacts_search`' answer: at most [`MAX_CONTACTS`] contacts.
pub fn contacts_answer(resources: &[Resource], complete: bool) -> String {
    let mut unreadable = 0usize;
    let mut contacts = Vec::new();
    let mut more = false;
    for resource in resources {
        let Some(data) = &resource.address_data else {
            continue;
        };
        if contacts.len() >= MAX_CONTACTS {
            more = true;
            break;
        }
        match objects::contact_of(data) {
            Ok(view) => contacts.push(contact_json(&resource.href, &view)),
            Err(_) => unreadable += 1,
        }
    }
    list_answer("contacts", contacts, complete && !more, unreadable)
}

/// `calendar_get`'s answer for the object at `href`: `{"event": …}` or `{"todo": …}` (its first
/// event, else its first to-do).
pub fn object_answer(href: &str, text: &str) -> Result<String, ToolError> {
    if let Some(event) = objects::events_of(text)?.first() {
        return Ok(stringify(&JValue::obj([(
            "event",
            event_json(href, event),
        )])));
    }
    if let Some(todo) = objects::todos_of(text)?.first() {
        return Ok(stringify(&JValue::obj([("todo", todo_json(href, todo))])));
    }
    Err(ToolError::new("This object holds no event or to-do."))
}
