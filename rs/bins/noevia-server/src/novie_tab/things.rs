//! Live things on Novie's page (`/api/novie-tab/things` and `/api/novie-tab/thing`, Section 15).
//!
//! No code of hers ever runs. She describes a thing as closed-schema JSON; this module checks every
//! kind, field, type, and limit before anything reaches a browser, and re-serializes from the checked
//! types so unknown fields can never pass through. Release 1 knows only `kind: "list"` (`name`,
//! optional `label`); every other kind is refused with `bad_thing`. Nothing of a thing's content
//! implements `Debug` or is stored or logged by this server.

use super::door::{self, Ask, Code, Event, Id, Pass, Refusal, Time, Words};
use super::{bad_request, need, ok, only, place, Reply, Settings};
use crate::reply;
use axum::body::Body;
use axum::http::StatusCode;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashSet};

pub const MAX_THINGS_PER_MSG: usize = 4;
pub const MAX_OPEN_THINGS: usize = 50;
pub const MAX_PARTS: usize = 40;
pub const MAX_VALUES: usize = 200;
pub const MAX_BYTES: usize = 64 * 1024;
pub const MAX_LIST_ITEMS: usize = 200;
pub const MAX_TITLE: usize = 120;
pub const MAX_LABEL: usize = 120;
pub const MAX_ITEM_TEXT: usize = 200;

/// Disallowed control, line-break, bidi-override, and invisible characters.
/// Multi-sign emoji (U+200D ZWJ, U+FE0F VS-16, skin tones, regional indicators) are allowed so
/// phone keyboards work identically on page and server; every other invisible sign is refused.
fn is_disallowed_char(c: char) -> bool {
    c.is_control()
        || matches!(
            c,
            '\u{ad}'
                | '\u{61c}'
                | '\u{180e}'
                | '\u{200b}'
                | '\u{200c}'
                | '\u{200e}'
                | '\u{200f}'
                | '\u{2028}'..='\u{202e}'
                | '\u{2060}'..='\u{206f}'
                | '\u{feff}'
                | '\u{fff9}'..='\u{fffb}'
                | '\u{e0000}'..='\u{e007f}'
        )
}

/// A single-line plain string, non-empty, up to `MOST` characters, with no control, line-break, or disallowed invisible signs.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct PlainLine<const MOST: usize>(String);

impl<const MOST: usize> TryFrom<String> for PlainLine<MOST> {
    type Error = &'static str;
    fn try_from(v: String) -> Result<Self, Self::Error> {
        let has_visible = !v
            .chars()
            .all(|c| c.is_whitespace() || matches!(c, '\u{200d}' | '\u{fe0f}'));
        let good = has_visible
            && v.chars().count() <= MOST
            && !v.chars().any(is_disallowed_char);
        good.then_some(PlainLine(v)).ok_or("bad plain line")
    }
}

impl<const MOST: usize> From<PlainLine<MOST>> for String {
    fn from(v: PlainLine<MOST>) -> String {
        v.0
    }
}

/// Variable name matching `[a-z][a-z0-9_]{0,31}`.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct VarName(String);

impl TryFrom<String> for VarName {
    type Error = &'static str;
    fn try_from(v: String) -> Result<Self, Self::Error> {
        let bytes = v.as_bytes();
        let good = (1..=32).contains(&bytes.len())
            && bytes.first().is_some_and(u8::is_ascii_lowercase)
            && bytes
                .iter()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'_');
        good.then_some(VarName(v)).ok_or("bad variable name")
    }
}

impl From<VarName> for String {
    fn from(v: VarName) -> String {
        v.0
    }
}

/// Who saved a version of a thing: `him` or `her` (Section 15).
#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum By {
    Him,
    Her,
}

/// Reference to an open thing attached under one of Novie's messages (in `reply` / `message`).
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ThingRef {
    pub thing: Id,
    pub title: Words<120>,
}

/// At most 4 things under one message, each with a non-empty title.
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(try_from = "Vec<ThingRef>", into = "Vec<ThingRef>")]
pub struct ThingRefs(Vec<ThingRef>);

impl TryFrom<Vec<ThingRef>> for ThingRefs {
    type Error = &'static str;
    fn try_from(items: Vec<ThingRef>) -> Result<Self, Self::Error> {
        if items.len() > MAX_THINGS_PER_MSG {
            return Err("too many things");
        }
        let mut seen = HashSet::with_capacity(items.len());
        for item in &items {
            let id: String = item.thing.clone().into();
            if !seen.insert(id) {
                return Err("duplicate thing id");
            }
            let title: String = item.title.clone().into();
            if title.trim().is_empty() {
                return Err("empty thing title");
            }
        }
        Ok(ThingRefs(items))
    }
}

impl From<ThingRefs> for Vec<ThingRef> {
    fn from(v: ThingRefs) -> Vec<ThingRef> {
        v.0
    }
}

impl ThingRefs {
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

/// Revision summary reported by `status.things`.
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ThingRev {
    pub thing: Id,
    pub rev: u64,
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(try_from = "Vec<ThingRev>", into = "Vec<ThingRev>")]
pub struct ThingRevs(Vec<ThingRev>);

impl TryFrom<Vec<ThingRev>> for ThingRevs {
    type Error = &'static str;
    fn try_from(items: Vec<ThingRev>) -> Result<Self, Self::Error> {
        if items.len() > MAX_OPEN_THINGS || items.iter().any(|t| t.rev == 0) {
            return Err("bad status things");
        }
        let mut seen = HashSet::with_capacity(items.len());
        for item in &items {
            let id: String = item.thing.clone().into();
            if !seen.insert(id) {
                return Err("duplicate status thing");
            }
        }
        Ok(ThingRevs(items))
    }
}

impl From<ThingRevs> for Vec<ThingRev> {
    fn from(v: ThingRevs) -> Vec<ThingRev> {
        v.0
    }
}

/// Release 1 part kind: only `list` (`name` and optional `label`). Every other kind is refused with `bad_thing`.
#[derive(Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Part {
    List {
        name: VarName,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        label: Option<PlainLine<MAX_LABEL>>,
    },
}

/// Checked description of a thing (`look`).
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Look {
    pub title: PlainLine<MAX_TITLE>,
    pub parts: Vec<Part>,
}

/// One checklist item in a `list` value (Section 15: `{"text", "done"}`).
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ListItem {
    pub text: PlainLine<MAX_ITEM_TEXT>,
    pub done: bool,
}

/// Checked list of checklist items (up to 200 items).
#[derive(Clone, Serialize, Deserialize)]
#[serde(try_from = "Vec<ListItem>", into = "Vec<ListItem>")]
pub struct ListItems(Vec<ListItem>);

impl TryFrom<Vec<ListItem>> for ListItems {
    type Error = &'static str;
    fn try_from(items: Vec<ListItem>) -> Result<Self, Self::Error> {
        if items.len() > MAX_LIST_ITEMS {
            return Err("too many list items");
        }
        Ok(ListItems(items))
    }
}

impl From<ListItems> for Vec<ListItem> {
    fn from(v: ListItems) -> Vec<ListItem> {
        v.0
    }
}

/// Checked list of item texts inside `last` (up to 200 each).
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(try_from = "Vec<PlainLine<MAX_ITEM_TEXT>>", into = "Vec<PlainLine<MAX_ITEM_TEXT>>")]
pub struct LastLines(Vec<PlainLine<MAX_ITEM_TEXT>>);

impl TryFrom<Vec<PlainLine<MAX_ITEM_TEXT>>> for LastLines {
    type Error = &'static str;
    fn try_from(items: Vec<PlainLine<MAX_ITEM_TEXT>>) -> Result<Self, Self::Error> {
        if items.len() > MAX_LIST_ITEMS {
            return Err("too many last items");
        }
        Ok(LastLines(items))
    }
}

impl From<LastLines> for Vec<PlainLine<MAX_ITEM_TEXT>> {
    fn from(v: LastLines) -> Vec<PlainLine<MAX_ITEM_TEXT>> {
        v.0
    }
}

/// What this version changed against the one before, as item texts (Section 15).
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Last {
    pub added: LastLines,
    pub removed: LastLines,
    pub ticked: LastLines,
    pub unticked: LastLines,
}

/// Release 1 value types: only checked checklist item arrays.
#[derive(Clone, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ThingValue(ListItems);

/// Checked flat `values` map (names `[a-z][a-z0-9_]{0,31}`, up to 200 entries).
#[derive(Clone, Serialize, Deserialize)]
#[serde(try_from = "BTreeMap<VarName, ThingValue>", into = "BTreeMap<VarName, ThingValue>")]
pub struct Values(BTreeMap<VarName, ThingValue>);

impl TryFrom<BTreeMap<VarName, ThingValue>> for Values {
    type Error = &'static str;
    fn try_from(map: BTreeMap<VarName, ThingValue>) -> Result<Self, Self::Error> {
        if map.len() > MAX_VALUES {
            return Err("too many values");
        }
        Ok(Values(map))
    }
}

impl From<Values> for BTreeMap<VarName, ThingValue> {
    fn from(v: Values) -> BTreeMap<VarName, ThingValue> {
        v.0
    }
}

impl Values {
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

/// A full, checked thing snapshot ready for the browser.
#[derive(Clone, Serialize)]
pub struct CheckedThing {
    pub thing: Id,
    pub rev: u64,
    pub look: Look,
    pub values: Values,
    pub by: By,
    pub at: Time,
    pub back: bool,
    pub last: Last,
}

/// Checks `look` alone against Section 15 Release 1 rules.
pub fn validate_look(raw: Value) -> Result<Look, Refusal> {
    if raw.to_string().len() > MAX_BYTES {
        return Err(Refusal::code(Code::BadThing));
    }
    let look: Look = serde_json::from_value(raw).map_err(|_| Refusal::code(Code::BadThing))?;
    if look.parts.is_empty() || look.parts.len() > MAX_PARTS {
        return Err(Refusal::code(Code::BadThing));
    }
    let mut names = HashSet::new();
    for part in &look.parts {
        let Part::List { name, .. } = part;
        if !names.insert(name.0.as_str()) {
            return Err(Refusal::code(Code::BadThing));
        }
    }
    Ok(look)
}

/// Checks `values` alone against Section 15 Release 1 rules.
pub fn validate_values(raw: Value) -> Result<Values, Refusal> {
    if raw.to_string().len() > MAX_BYTES {
        return Err(Refusal::code(Code::BadThing));
    }
    serde_json::from_value(raw).map_err(|_| Refusal::code(Code::BadThing))
}

/// Checks `look` and `values` together (including combined 64 KB limit and 1-to-1 part names).
pub fn validate_thing(raw_look: Value, raw_values: Value) -> Result<(Look, Values), Refusal> {
    let total = raw_look
        .to_string()
        .len()
        .saturating_add(raw_values.to_string().len());
    if total > MAX_BYTES {
        return Err(Refusal::code(Code::BadThing));
    }
    let look = validate_look(raw_look)?;
    let values = validate_values(raw_values)?;
    if values.0.len() != look.parts.len() {
        return Err(Refusal::code(Code::BadThing));
    }
    for part in &look.parts {
        let Part::List { name, .. } = part;
        if !values.0.contains_key(name) {
            return Err(Refusal::code(Code::BadThing));
        }
    }
    Ok((look, values))
}

struct RawSnapshot {
    thing: Id,
    rev: u64,
    look: Value,
    values: Value,
    by: By,
    at: Time,
    back: bool,
    last: Value,
}

fn check_snapshot(raw: RawSnapshot) -> Result<CheckedThing, Refusal> {
    if raw.rev == 0 || (raw.rev == 1 && raw.back) {
        return Err(Refusal::code(Code::BadThing));
    }
    let (look, values) = validate_thing(raw.look, raw.values)?;
    let last: Last =
        serde_json::from_value(raw.last).map_err(|_| Refusal::code(Code::BadThing))?;
    Ok(CheckedThing {
        thing: raw.thing,
        rev: raw.rev,
        look,
        values,
        by: raw.by,
        at: raw.at,
        back: raw.back,
        last,
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ThingPostRaw {
    thing: Id,
    base: u64,
    #[serde(default)]
    set: Option<Value>,
    #[serde(default)]
    back: Option<bool>,
}

enum ThingAction {
    Set { thing: Id, base: u64, set: Values },
    Back { thing: Id, base: u64 },
}

fn parse_post(bytes: &[u8]) -> Result<ThingAction, Refusal> {
    let raw: ThingPostRaw = serde_json::from_slice(bytes).map_err(|_| bad_request())?;
    if raw.base == 0 {
        return Err(bad_request());
    }
    match (raw.set, raw.back) {
        (Some(set_val), None) => {
            let set = validate_values(set_val).map_err(|_| bad_request())?;
            if set.is_empty() {
                return Err(bad_request());
            }
            Ok(ThingAction::Set {
                thing: raw.thing,
                base: raw.base,
                set,
            })
        }
        (None, Some(true)) => Ok(ThingAction::Back {
            thing: raw.thing,
            base: raw.base,
        }),
        _ => Err(bad_request()),
    }
}

/// `GET /api/novie-tab/things`: lists all open things from her door (up to 50).
pub async fn list(settings: &Settings, pass: Option<Pass>, query: &str) -> Reply {
    let pass = need(pass)?;
    if !query.is_empty() {
        return Err(bad_request());
    }
    let _place = place(&settings.shorts).await?;
    let ask = Ask::new("things", json!({"pass": pass.secret()}));
    let events = door::once(settings, ask).await?;
    if events.len() > MAX_OPEN_THINGS {
        return Err(Refusal::code(Code::BadThing));
    }
    let mut things = Vec::with_capacity(events.len());
    let mut seen = HashSet::with_capacity(events.len());
    for event in events {
        match event {
            Event::Thing {
                thing,
                rev,
                look,
                values,
                by,
                at,
                back,
                last,
            } => {
                let key: String = thing.clone().into();
                if !seen.insert(key) {
                    return Err(Refusal::Odd);
                }
                things.push(check_snapshot(RawSnapshot {
                    thing,
                    rev,
                    look,
                    values,
                    by,
                    at,
                    back,
                    last,
                })?);
            }
            _ => return Err(Refusal::Odd),
        }
    }
    ok(json!({"things": things}))
}

/// `GET /api/novie-tab/thing?thing=<id>`: fetches and checks one thing from her door.
pub async fn get(settings: &Settings, pass: Option<Pass>, query: &str) -> Reply {
    let pass = need(pass)?;
    let mut asked = url::form_urlencoded::parse(query.as_bytes());
    let id = match (asked.next(), asked.next()) {
        (Some((name, id)), None) if name == "thing" => {
            Id::try_from(id.into_owned()).map_err(|_| bad_request())?
        }
        _ => return Err(bad_request()),
    };
    let _place = place(&settings.shorts).await?;
    let ask = Ask::new("thing", json!({"pass": pass.secret(), "thing": id}));
    match only(door::once(settings, ask).await?)? {
        Event::Thing {
            thing,
            rev,
            look,
            values,
            by,
            at,
            back,
            last,
        } if thing == id => {
            let checked = check_snapshot(RawSnapshot {
                thing,
                rev,
                look,
                values,
                by,
                at,
                back,
                last,
            })?;
            ok(json!(checked))
        }
        _ => Err(Refusal::Odd),
    }
}

/// `POST /api/novie-tab/thing`: sends his edits (`set`) or one step back (`back: true`) to her door.
pub async fn set(settings: &Settings, pass: Option<Pass>, body: Body) -> Reply {
    let pass = need(pass)?;
    let read = crate::account_routes::read_body(body, MAX_BYTES + 1024)
        .await
        .map_err(|()| bad_request())?;
    if read.over {
        return Err(Refusal::code(Code::TooLarge));
    }
    let action = parse_post(&read.bytes)?;
    let _place = place(&settings.shorts).await?;
    let (req_id, base, is_back, ask) = match action {
        ThingAction::Set { thing, base, set } => {
            let ask = Ask::new(
                "thing-set",
                json!({"pass": pass.secret(), "thing": thing, "base": base, "set": set}),
            );
            (thing, base, false, ask)
        }
        ThingAction::Back { thing, base } => {
            let ask = Ask::new(
                "thing-back",
                json!({"pass": pass.secret(), "thing": thing, "base": base}),
            );
            (thing, base, true, ask)
        }
    };
    match only(door::once(settings, ask).await?)? {
        Event::Thing {
            thing,
            rev,
            look,
            values,
            by,
            at,
            back,
            last,
        } if thing == req_id && (if is_back { rev > base } else { rev >= base }) => {
            let checked = check_snapshot(RawSnapshot {
                thing,
                rev,
                look,
                values,
                by,
                at,
                back,
                last,
            })?;
            ok(json!(checked))
        }
        Event::Changed {
            thing,
            rev,
            look,
            values,
            by,
            at,
            back,
            last,
        } if thing == req_id && rev != base => {
            let checked = check_snapshot(RawSnapshot {
                thing,
                rev,
                look,
                values,
                by,
                at,
                back,
                last,
            })?;
            let mut out = json!(checked);
            if let Some(o) = out.as_object_mut() {
                o.insert("changed".into(), json!(true));
            }
            Ok(reply::json(StatusCode::CONFLICT, &out, true))
        }
        _ => Err(Refusal::Odd),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;

    fn sample_look() -> Value {
        json!({
            "title": "Balcony",
            "parts": [
                {"kind": "list", "name": "items", "label": "Tasks"}
            ]
        })
    }

    fn sample_values() -> Value {
        json!({
            "items": [
                {"text": "Water the lemon tree", "done": true},
                {"text": "Buy soil", "done": false}
            ]
        })
    }

    fn sample_last() -> Value {
        json!({
            "added": [],
            "removed": [],
            "ticked": ["Water the lemon tree"],
            "unticked": []
        })
    }

    fn bad<T>(r: Result<T, Refusal>) -> Option<&'static str> {
        r.err().map(|e| e.word())
    }

    #[test]
    fn valid_section_15_thing_and_plain_html_url_text_pass() {
        let checked = check_snapshot(RawSnapshot {
            thing: Id::try_from("h_q7m2x9k4ta".to_owned()).unwrap(),
            rev: 3,
            look: sample_look(),
            values: sample_values(),
            by: By::Him,
            at: Time::try_from("2026-12-28T14:02:11Z".to_owned()).unwrap(),
            back: true,
            last: sample_last(),
        })
        .map_err(|e| e.word())
        .unwrap();
        assert_eq!(checked.rev, 3);
        assert!(checked.back);

        // HTML, URL and script strings in every text field are accepted as plain text data.
        let hostile = "<script>window.__bad=1</script> https://elsewhere.invalid <img src=x>";
        let look = json!({
            "title": hostile,
            "parts": [{"kind": "list", "name": "todo", "label": hostile}]
        });
        let values = json!({
            "todo": [{"text": hostile, "done": false}]
        });
        let (checked_look, checked_values) = validate_thing(look, values)
            .map_err(|e| e.word())
            .unwrap();
        assert_eq!(String::from(checked_look.title), hostile);
        let map: BTreeMap<VarName, ThingValue> = checked_values.into();
        assert_eq!(map.len(), 1);
    }

    #[test]
    fn refuses_unknown_and_deferred_parts_and_unknown_fields() {
        // Release 1 knows only `list`; every other kind is refused with bad_thing.
        for kind in [
            "text", "button", "slider", "switch", "choice", "field", "grid", "drawing", "html",
            "iframe", "script", "markdown",
        ] {
            let look = json!({
                "title": "Nope",
                "parts": [{"kind": kind, "name": "x", "label": "X"}]
            });
            assert_eq!(
                bad(validate_thing(look, json!({"x": []}))),
                Some("bad_thing"),
                "kind {kind} must be refused"
            );
        }

        // Empty parts refused (Section 15: 1 to 40).
        assert_eq!(
            bad(validate_look(json!({"title": "Empty", "parts": []}))),
            Some("bad_thing")
        );

        // Unknown fields on look, part, item, and last are refused.
        let extra_look = json!({"title": "A", "parts": [{"kind": "list", "name": "a"}], "css": "body{}"});
        assert_eq!(
            bad(validate_thing(extra_look, json!({"a": []}))),
            Some("bad_thing")
        );
        let extra_part =
            json!({"title": "A", "parts": [{"kind": "list", "name": "a", "href": "https://x"}]});
        assert_eq!(
            bad(validate_thing(extra_part, json!({"a": []}))),
            Some("bad_thing")
        );
        let extra_item = json!({
            "items": [{"text": "Ok", "done": false, "onclick": "alert(1)"}]
        });
        assert_eq!(
            bad(validate_thing(sample_look(), extra_item)),
            Some("bad_thing")
        );
        let bad_last = json!({
            "added": [], "removed": [], "ticked": [], "unticked": [], "extra": []
        });
        assert_eq!(
            bad(check_snapshot(RawSnapshot {
                thing: Id::try_from("h_q7m2x9k4ta".to_owned()).unwrap(),
                rev: 1,
                look: sample_look(),
                values: sample_values(),
                by: By::Her,
                at: Time::try_from("2026-12-28T14:02:11Z".to_owned()).unwrap(),
                back: false,
                last: bad_last,
            })),
            Some("bad_thing")
        );
    }

    #[test]
    fn refuses_limits_bad_names_mismatches_and_bad_values() {
        // > 40 parts
        let too_many_parts = json!({
            "title": "Many",
            "parts": (0..41).map(|i| json!({"kind": "list", "name": format!("p_{i}")})).collect::<Vec<_>>()
        });
        assert_eq!(bad(validate_look(too_many_parts)), Some("bad_thing"));

        // > 200 items in a list
        let too_many_items = json!({
            "items": (0..201).map(|i| json!({"text": format!("item {i}"), "done": false})).collect::<Vec<_>>()
        });
        assert_eq!(bad(validate_values(too_many_items)), Some("bad_thing"));

        // > 200 values keys
        let mut map = serde_json::Map::new();
        for i in 0..201 {
            map.insert(format!("v_{i}"), json!([]));
        }
        assert_eq!(bad(validate_values(Value::Object(map))), Some("bad_thing"));

        // > 64 KB
        let big_look = json!({
            "title": "Big",
            "parts": [
                {"kind": "list", "name": "a"},
                {"kind": "list", "name": "b"}
            ]
        });
        let big_values = json!({
            "a": (0..200).map(|i| json!({"text": format!("{i:03}{}", "x".repeat(197)), "done": false})).collect::<Vec<_>>(),
            "b": (0..200).map(|i| json!({"text": format!("{i:03}{}", "y".repeat(197)), "done": false})).collect::<Vec<_>>()
        });
        assert_eq!(bad(validate_thing(big_look, big_values)), Some("bad_thing"));

        // Bad variable names
        for bad_name in ["", "1abc", "Upper", "with-dash", "with space", &"a".repeat(33)] {
            let mut m = serde_json::Map::new();
            m.insert(bad_name.into(), json!([]));
            assert_eq!(
                bad(validate_values(Value::Object(m))),
                Some("bad_thing"),
                "name {bad_name} must be refused"
            );
        }

        // Duplicate list name in look
        let dup_list = json!({
            "title": "Dup",
            "parts": [
                {"kind": "list", "name": "items"},
                {"kind": "list", "name": "items"}
            ]
        });
        assert_eq!(bad(validate_look(dup_list)), Some("bad_thing"));

        // Mismatch between look.parts and values keys
        assert_eq!(bad(validate_thing(sample_look(), json!({}))), Some("bad_thing"));
        assert_eq!(
            bad(validate_thing(sample_look(), json!({"items": [], "extra": []}))),
            Some("bad_thing")
        );

        // Non-list value types refused in Release 1
        for bad_val in [json!(42), json!(true), json!("hi"), json!({"a": 1})] {
            assert_eq!(
                bad(validate_values(json!({"items": bad_val}))),
                Some("bad_thing")
            );
        }

        // Multi-sign emoji (ZWJ U+200D, VS-16 U+FE0F, skin tones, flags) must pass identically to the page.
        for good_emoji in [
            "Fix \u{1f34b}\u{200d}\u{1f7e9}",
            "Family \u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}\u{200d}\u{1f466}",
            "Heart \u{2764}\u{fe0f}\u{200d}\u{1f525}",
            "Coder \u{1f469}\u{200d}\u{1f4bb}",
            "Flag \u{1f3f3}\u{fe0f}\u{200d}\u{1f308}",
            "Wave \u{1f44b}\u{1f3fd}",
        ] {
            assert!(
                validate_values(json!({"items": [{"text": good_emoji, "done": false}]})).is_ok(),
                "multi-sign emoji {good_emoji} must pass"
            );
        }

        // Bidi override, newline, LS/PS, NUL, and non-ZWJ invisible chars refused in single-line fields.
        for bad_title in [
            "Bad \u{202e}title",
            "Bad\0title",
            "Line1\nLine2",
            "Line1\u{2028}Line2",
            "Line1\u{2029}Line2",
            "Buy \u{200b}soil",
            "Buy \u{200c}soil",
            "Buy \u{200e}soil",
            "Buy \u{200f}soil",
            "Soft\u{ad}hyphen",
            "Bom\u{feff}mark",
            "C1\u{85}ctrl",
            "\u{200d}",
            "\u{fe0f}",
            "   ",
        ] {
            assert_eq!(
                bad(validate_look(
                    json!({"title": bad_title, "parts": [{"kind": "list", "name": "a"}]})
                )),
                Some("bad_thing"),
                "disallowed text {bad_title:?} must be refused"
            );
        }

        // rev == 0 refused
        assert_eq!(
            bad(check_snapshot(RawSnapshot {
                thing: Id::try_from("h_q7m2x9k4ta".to_owned()).unwrap(),
                rev: 0,
                look: sample_look(),
                values: sample_values(),
                by: By::Her,
                at: Time::try_from("2026-12-28T14:02:11Z".to_owned()).unwrap(),
                back: false,
                last: sample_last(),
            })),
            Some("bad_thing")
        );

        // ThingRefs limit (at most 4) and no duplicate thing IDs
        let five = json!([
            {"thing": "h_1", "title": "1"},
            {"thing": "h_2", "title": "2"},
            {"thing": "h_3", "title": "3"},
            {"thing": "h_4", "title": "4"},
            {"thing": "h_5", "title": "5"}
        ]);
        assert!(serde_json::from_value::<ThingRefs>(five).is_err());
        let dup_refs = json!([
            {"thing": "h_1", "title": "A"},
            {"thing": "h_1", "title": "B"}
        ]);
        assert!(serde_json::from_value::<ThingRefs>(dup_refs).is_err());
        let dup_revs = json!([
            {"thing": "h_1", "rev": 1},
            {"thing": "h_1", "rev": 2}
        ]);
        assert!(serde_json::from_value::<ThingRevs>(dup_revs).is_err());
        // rev == 1 with back == true is refused
        assert_eq!(
            bad(check_snapshot(RawSnapshot {
                thing: Id::try_from("h_q7m2x9k4ta".to_owned()).unwrap(),
                rev: 1,
                look: sample_look(),
                values: sample_values(),
                by: By::Her,
                at: Time::try_from("2026-12-28T14:02:11Z".to_owned()).unwrap(),
                back: true,
                last: sample_last(),
            })),
            Some("bad_thing")
        );
    }

    #[test]
    fn post_body_accepts_set_and_back_and_refuses_junk() {
        let good_set = json!({
            "thing": "h_q7m2x9k4ta",
            "base": 3,
            "set": {"items": [{"text": "Done", "done": true}]}
        });
        assert!(matches!(
            parse_post(good_set.to_string().as_bytes()),
            Ok(ThingAction::Set { base: 3, .. })
        ));
        let good_back = json!({"thing": "h_q7m2x9k4ta", "base": 3, "back": true});
        assert!(matches!(
            parse_post(good_back.to_string().as_bytes()),
            Ok(ThingAction::Back { base: 3, .. })
        ));
        for bad in [
            json!({"thing": "h_q7m2x9k4ta", "base": 0, "back": true}),
            json!({"thing": "h_q7m2x9k4ta", "base": 3, "set": {}}),
            json!({"thing": "h_q7m2x9k4ta", "base": 3, "back": false}),
            json!({"thing": "h_q7m2x9k4ta", "base": 3, "set": {"items": []}, "back": true}),
            json!({"thing": "h_q7m2x9k4ta", "base": 3}),
            json!({"thing": "h_q7m2x9k4ta", "base": 3, "back": true, "extra": 1}),
            json!({"thing": "../bad", "base": 3, "back": true}),
        ] {
            assert!(parse_post(bad.to_string().as_bytes()).is_err(), "{bad}");
        }
    }
}
