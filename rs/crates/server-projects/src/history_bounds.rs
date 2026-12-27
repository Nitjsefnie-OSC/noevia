//! What a saved transcript may carry beyond the fields the app knows (the generative-UI plan's B5a, a
//! safety fix that stands on its own).
//!
//! Before this, a history save wrote every key of every entry as given: [`crate::history_sanitize`]
//! touches only `sources`, `skill` and `failure`, and the save body may be 32 MiB. Any other key, a
//! junk one or one a later feature adds, was stored unchecked. It now passes these bounds, after the
//! sanitiser, on every write (the client's save, a reply the server saves itself, an import):
//!
//! | what | bound | past it |
//! |---|---|---|
//! | one unknown key (name plus its serialised value) | [`FIELD_MAX_BYTES`] (16 KiB) | that key is dropped |
//! | unknown keys kept per entry | [`FIELDS_PER_ENTRY`] (16) | keys past the 16th, in stored order, are dropped |
//! | unknown bytes kept per chat | [`CHAT_BUDGET_BYTES`] (1 MiB) | entries are walked newest first, so the recent turns keep their extras and the oldest lose theirs |
//!
//! The rules apply at every depth: to an entry, to each of its stored `answers`, to each `branches`
//! version and to every `tail` entry inside one.
//!
//! **A legitimate chat loses nothing.** A key is *unknown* only when it is not in [`KNOWN`], which
//! lists every field the web client saves (`entryOf`, `answerOf`), every field the server writes
//! itself (`TurnRecord`, the partial reply). Known fields are not bounded by these rules: each has
//! its own cap, set far above what the app writes, and the whole chat has one
//! ([`crate::history_known`], #763), so a chat with hundreds of turns and many tool calls is stored
//! exactly as before. Content that is already within the bounds comes out byte-identical.
//!
//! **A chat saved before this existed is grandfathered.** The unknown keys the transcript already holds
//! on disk are counted as a multiset of (name, value): each stored occurrence can cover at most one
//! occurrence in the new save, wherever it sits. A key over a bound that is covered is kept (and
//! charged to the chat budget, before any new key is admitted), so a save that sends the chat back
//! never loses it, and a save cannot copy stored keys onto more places than they were stored. Nothing is truncated on a read, and a read never fails on size: the bounds apply on
//! writes only, and only to what a writer newly sends.
//!
//! **Cards.** `ui` (an assistant card) and `uiAnswer` (the person's answer, a user turn) are
//! reserved keys with their own rules, not unknown keys:
//!
//! - `ui` is kept only on an assistant entry, an `answers` variant or an assistant `tail` entry. Its spec is
//!   checked again ([`genui_spec`], the rules the model's call meets); one that passes is stored as
//!   `{v: 1, uiId, spec, fallback, untrusted?}` with the fallback written here, never the one sent. One that
//!   fails, or a card saved without a spec (the client sends none while the `generativeUi` switch is off), is
//!   stored as text: `{v: 1, uiId, fallback, untrusted?}`, the fallback with its control characters removed
//!   and cut to [`FALLBACK_MAX`] UTF-16 units. A `ui` without a valid `uiId`, or on any other role, is dropped.
//!   The newest [`CARDS_PER_CHAT`] cards keep their spec; older ones are kept as text. While the switch is off the
//!   caller sends the chat through [`cards_as_text`] first.
//! - `uiAnswer` is kept only on a user entry, as `{uiId, nodeId, event, value?}` within
//!   [`UI_ANSWER_MAX_BYTES`]; anything else is dropped as a whole.
//!
//! Privacy: a [`Report`] holds counts only. The caller logs the numbers, never a key name or value.
//!
//! A named difference from Node: Node no longer writes transcripts (sbstndalton/noevia#1071 slice 4).

use crate::history_known::{ChatCap, Known, KnownReport};
use js_json::wtf16;
use js_json::JValue;
use sha2::{Digest, Sha256};
use std::collections::HashMap;

/// One unknown key, its name and its serialised value together.
pub const FIELD_MAX_BYTES: usize = 16 * 1024;
/// Unknown keys kept on one entry (or one stored alternative).
pub const FIELDS_PER_ENTRY: usize = 16;
/// Unknown bytes kept in one chat.
pub const CHAT_BUDGET_BYTES: usize = 1024 * 1024;
/// A card's stored fallback text, in UTF-16 units.
pub const FALLBACK_MAX: usize = 4000;
/// Cards of one chat stored with their spec; older ones keep their text.
pub const CARDS_PER_CHAT: usize = 50;
/// A stored `uiAnswer`, serialised.
pub const UI_ANSWER_MAX_BYTES: usize = 72 * 1024;
/// The longest string inside a `uiAnswer` value, in characters, as `genui_spec::check_answer` counts them. The byte cap
/// above holds a form of eight such fields in any script.
const ANSWER_STRING_MAX: usize = 2000;
/// The most keys a `uiAnswer` value holds.
const ANSWER_VALUE_KEYS: usize = 8;
/// Nesting guard: [`crate::history_sanitize::MAX_DEPTH`] already stops stored alternatives at 16
/// levels, so this only meets a body built to nest further, which loses its nested alternatives.
const MAX_NEST: usize = 64;

/// The fields the app writes: not bounded by the unknown-key rules here, but each by its own cap in
/// [`crate::history_known`] (#763).
///
/// Web `entryOf` / `answerOf` (src/shared/transcript-variants.ts) and `HistoryEntry` / `ReplyVariant`
/// / `TurnBranch` (src/shared/types.ts): `role content model routingDecision routeTarget reasoning
/// reasoningMs toolCalls stats coworkTask sources skill paused failure interrupted stopped answers
/// answer branches branch`, a version's `tail`, an answer's `senderLabel`. The server writes the same
/// plus `savedAt` and `truncated` on a partial reply (chat-turn `record.rs`, backend-runtime
/// `chat.rs`). `routeFallbacks` and `failureAction` are kept known ahead of noevia-rs#762 (web#216).
/// `warning` is the reply's note (sbstndalton/noevia#4498).
/// `mid` is the mark of a message of the person (web Message.mid, #4678).
/// Nothing else is a writer's field today, so nothing else is exempt.
const KNOWN: &[&str] = &[
    "role",
    "content",
    "model",
    "senderLabel",
    "routingDecision",
    "routeTarget",
    "reasoning",
    "reasoningMs",
    "toolCalls",
    "stats",
    "warning",
    "coworkTask",
    "sources",
    "skill",
    "paused",
    "failure",
    "interrupted",
    "stopped",
    "routeFallbacks",
    "failureAction",
    "answers",
    "answer",
    "branches",
    "branch",
    "tail",
    "savedAt",
    "truncated",
    "mid",
];

const CARD: &str = "ui";
const CARD_ANSWER: &str = "uiAnswer";

/// What a bounding pass did. Counts only, so it can be logged.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Report {
    /// Unknown keys dropped (over a per-key, per-entry or per-chat bound).
    pub dropped_fields: usize,
    /// Their size, name plus serialised value.
    pub dropped_bytes: usize,
    /// Over-bound unknown keys kept because the transcript already held them (see the module).
    pub grandfathered: usize,
    /// Cards stored as text (a spec removed, or a fallback cleaned).
    pub cards_rewritten: usize,
    /// Cards dropped (wrong role, no valid id).
    pub cards_dropped: usize,
    /// `uiAnswer` keys dropped.
    pub answers_dropped: usize,
    /// What the known-field and whole-chat caps did (#763).
    pub known: KnownReport,
}

impl Report {
    /// Whether the pass changed anything.
    pub fn changed(&self) -> bool {
        self.dropped_fields > 0
            || self.cards_rewritten > 0
            || self.cards_dropped > 0
            || self.answers_dropped > 0
            || self.known.cut > 0
            || self.known.dropped > 0
            || self.known.chat != ChatCap::Fits
    }
}

/// The unknown keys the transcript holds now, counted per (name, value). Built on first use.
struct Existing<'a> {
    history: Option<&'a [JValue]>,
    counts: Option<HashMap<Vec<u8>, usize>>,
}

impl Existing<'_> {
    /// Spends one stored occurrence of this key, if one is left.
    fn take(&mut self, key: &str, text: &str) -> bool {
        let Some(history) = self.history else {
            return false;
        };
        let counts = self.counts.get_or_insert_with(|| {
            let mut out = HashMap::new();
            for entry in history {
                collect(entry, 0, &mut out);
            }
            out
        });
        match counts.get_mut(&digest(key, text)) {
            Some(n) if *n > 0 => {
                *n -= 1;
                true
            }
            _ => false,
        }
    }
}

fn digest(key: &str, text: &str) -> Vec<u8> {
    let mut h = Sha256::new();
    h.update(key.as_bytes());
    h.update([0u8]);
    h.update(text.as_bytes());
    h.finalize().to_vec()
}

/// Whether `key` is one the app writes (bounded by [`crate::history_known`], not here).
pub(crate) fn is_known(key: &str) -> bool {
    KNOWN.contains(&key)
}

fn is_unknown(key: &str) -> bool {
    key != CARD && key != CARD_ANSWER && !KNOWN.contains(&key)
}

/// Every unknown key of `v` and of the alternatives inside it, hashed.
fn collect(v: &JValue, depth: usize, out: &mut HashMap<Vec<u8>, usize>) {
    let JValue::Obj(fields) = v else { return };
    for (key, value) in fields {
        if is_unknown(key) {
            *out.entry(digest(key, &wtf16::stringify(value).unwrap_or_default()))
                .or_insert(0) += 1;
        }
    }
    if depth >= MAX_NEST {
        return;
    }
    for list in ["answers", "branches", "tail"] {
        if let JValue::Arr(items) = v.get(list) {
            for item in items {
                collect(item, depth + 1, out);
            }
        }
    }
}

struct Walk<'a> {
    used: usize,
    /// Cards kept with their spec so far, newest first (second pass).
    cards: usize,
    /// The known-field caps, applied in the first pass.
    known: Known<'a>,
    report: Report,
    existing: Existing<'a>,
    /// First pass: only keys over [`FIELD_MAX_BYTES`] are decided (kept when a stored occurrence
    /// covers them, and charged), so they are paid for before any new key is admitted.
    reserving: bool,
}

/// Bounds `history` in place (see the module). `existing` is the transcript as it is on disk now,
/// the grandfather list; `None` for a chat with nothing stored. The whole-chat cap is only planned
/// here (`report.known.chat`): no entry is removed, the writer archives what the plan names.
pub fn bound(history: &mut [JValue], existing: Option<&[JValue]>) -> Report {
    let mut walk = Walk {
        used: 0,
        cards: 0,
        known: Known::new(existing),
        report: Report::default(),
        existing: Existing {
            history: existing,
            counts: None,
        },
        reserving: true,
    };
    // Oldest first, so a stored occurrence covers the entry that held it before a new copy of it.
    for entry in history.iter_mut() {
        walk.item(entry, None, 0);
    }
    walk.reserving = false;
    for entry in history.iter_mut().rev() {
        walk.item(entry, None, 0);
    }
    walk.report.known = walk.known.report;
    walk.report.known.chat = walk.known.plan_chat(history);
    walk.report
}

/// Every card in `history` cut to its text form, at every depth: what a save keeps while the `generativeUi` switch is off
/// (an owner decision, and what a rollback relies on). Call it before the write.
pub fn cards_as_text(history: &mut [JValue]) {
    fn walk(v: &mut JValue, depth: usize) {
        let JValue::Obj(fields) = v else { return };
        for (key, value) in fields {
            match (key.as_str(), value) {
                (CARD, JValue::Obj(card)) => card.retain(|(k, _)| k != "spec"),
                ("answers" | "branches" | "tail", JValue::Arr(items)) if depth < MAX_NEST => {
                    items.iter_mut().for_each(|x| walk(x, depth + 1));
                }
                _ => {}
            }
        }
    }
    history.iter_mut().for_each(|e| walk(e, 0));
}

/// The characters a card's text may not carry: C0 and C1 controls except newline and tab.
fn control(c: char) -> bool {
    matches!(c, '\u{0}'..='\u{8}' | '\u{b}'..='\u{1f}' | '\u{7f}'..='\u{9f}')
}

/// `^[A-Za-z0-9_.:-]{1,64}$`
fn valid_id(v: &JValue) -> Option<&str> {
    let s = v.as_str()?;
    let ok = !s.is_empty()
        && s.len() <= 64
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b':' | b'-'));
    ok.then_some(s)
}

/// A card as it is stored (module docs), or `None` when it may not be stored at all. `spec`: whether it may keep one.
fn card_stored(card: &JValue, role: Option<&str>, spec: bool) -> Option<JValue> {
    if role != Some("assistant") || !matches!(card, JValue::Obj(_)) {
        return None;
    }
    let id = valid_id(card.get("uiId"))?;
    let spec = match card.get("spec") {
        spec_in @ JValue::Obj(_) if spec => {
            wtf16::stringify(spec_in).and_then(|text| genui_spec::validate(&text).ok())
        }
        _ => None,
    };
    let fallback = match (&spec, card.get("fallback")) {
        (Some(spec), _) => genui_spec::fallback(spec),
        (None, JValue::Str(s)) => {
            let clean: String = s.chars().filter(|c| !control(*c)).collect();
            wtf16::slice(&clean, FALLBACK_MAX)
        }
        _ => String::new(),
    };
    let mut fields = vec![
        ("v", JValue::Num(1.0)),
        ("uiId", JValue::Str(id.to_string())),
    ];
    if let Some(spec) = spec {
        fields.push(("spec", spec.to_value()));
    }
    fields.push(("fallback", JValue::Str(fallback)));
    if card.get("untrusted") == &JValue::Bool(true) {
        fields.push(("untrusted", JValue::Bool(true)));
    }
    Some(JValue::obj(fields))
}

/// Whether every string in `v` (to a shallow depth) is within [`ANSWER_STRING_MAX`] and no object
/// holds more than [`ANSWER_VALUE_KEYS`] keys.
fn answer_value_ok(v: &JValue, depth: usize) -> bool {
    if depth > 3 {
        return false;
    }
    match v {
        JValue::Str(s) => s.chars().count() <= ANSWER_STRING_MAX,
        JValue::Obj(fields) => {
            fields.len() <= ANSWER_VALUE_KEYS
                && fields.iter().all(|(_, x)| answer_value_ok(x, depth + 1))
        }
        JValue::Arr(items) => {
            items.len() <= ANSWER_VALUE_KEYS && items.iter().all(|x| answer_value_ok(x, depth + 1))
        }
        JValue::Undefined => false,
        _ => true,
    }
}

/// A `uiAnswer` as it may be stored (kept as given), or `None`.
fn answer_ok(answer: &JValue, role: Option<&str>) -> bool {
    let JValue::Obj(fields) = answer else {
        return false;
    };
    role == Some("user")
        && fields
            .iter()
            .all(|(k, _)| matches!(k.as_str(), "uiId" | "nodeId" | "event" | "value"))
        && valid_id(answer.get("uiId")).is_some()
        && valid_id(answer.get("nodeId")).is_some()
        && matches!(
            answer.get("event").as_str(),
            Some("choice" | "choices" | "submit" | "yes" | "no")
        )
        && match answer.get("value") {
            JValue::Undefined => true,
            v @ JValue::Obj(_) => answer_value_ok(v, 0),
            _ => false,
        }
        && wtf16::stringify(answer).is_some_and(|text| text.len() <= UI_ANSWER_MAX_BYTES)
}

impl Walk<'_> {
    /// One unknown key: kept (and charged) when within every bound, or when a stored occurrence of it
    /// is left to cover it; else dropped. Within a bound, the stored occurrence is spent as well, so
    /// it cannot cover a second copy.
    fn admit(&mut self, key: &str, value: &JValue, kept_here: &mut usize) -> bool {
        let text = wtf16::stringify(value).unwrap_or_default();
        let size = key.len().saturating_add(text.len());
        let over_field = size > FIELD_MAX_BYTES;
        if self.reserving {
            if !over_field {
                return true;
            }
        } else if over_field {
            // Decided in the first pass: what is still here was covered and charged.
            return true;
        }
        let covered = self.existing.take(key, &text);
        if !over_field
            && *kept_here < FIELDS_PER_ENTRY
            && self.used.saturating_add(size) <= CHAT_BUDGET_BYTES
        {
            *kept_here += 1;
            self.used += size;
            return true;
        }
        if covered {
            self.report.grandfathered += 1;
            self.used = self.used.saturating_add(size);
            return true;
        }
        self.report.dropped_fields += 1;
        self.report.dropped_bytes = self.report.dropped_bytes.saturating_add(size);
        false
    }

    /// An entry, a stored answer, a version or a tail entry; `inherited` is the role of what holds
    /// it when it has none of its own.
    fn item(&mut self, v: &mut JValue, inherited: Option<&str>, depth: usize) {
        let JValue::Obj(fields) = v else { return };
        let own = fields.iter().find_map(|(k, x)| match (k.as_str(), x) {
            ("role", JValue::Str(s)) => Some(s.clone()),
            _ => None,
        });
        let role: Option<String> = own.or_else(|| inherited.map(str::to_owned));
        let role = role.as_deref();

        let mut kept_here = 0usize;
        self.known.cut_here = false;
        let old = std::mem::take(fields);
        let mut next = Vec::with_capacity(old.len());
        for (key, value) in old {
            match key.as_str() {
                // Decided in the second pass, newest first: past the cap a card keeps its text and is not checked.
                CARD if self.reserving => next.push((key, value)),
                CARD => {
                    let room = self.cards < CARDS_PER_CHAT;
                    match card_stored(&value, role, room) {
                        Some(card) => {
                            if card.get("spec") != &JValue::Undefined {
                                self.cards += 1;
                            }
                            if card != value {
                                self.report.cards_rewritten += 1;
                            }
                            next.push((key, card));
                        }
                        None => self.report.cards_dropped += 1,
                    }
                }
                CARD_ANSWER => {
                    if answer_ok(&value, role) {
                        next.push((key, value));
                    } else {
                        self.report.answers_dropped += 1;
                    }
                }
                name if KNOWN.contains(&name) => {
                    // Decided once, in the first pass; the second sees what it kept.
                    if !self.reserving {
                        next.push((key, value));
                    } else if let Some(kept) = self.known.field(name, value) {
                        next.push((key, kept));
                    }
                }
                _ => {
                    if self.admit(&key, &value, &mut kept_here) {
                        next.push((key, value));
                    }
                }
            }
        }
        // A known value of this item was cut: say so on the item, with the flag the server already
        // sets on a reply it shortened.
        if std::mem::take(&mut self.known.cut_here) {
            match next.iter_mut().find(|(k, _)| k == "truncated") {
                Some((_, flag)) => *flag = JValue::Bool(true),
                None => next.push(("truncated".to_owned(), JValue::Bool(true))),
            }
        }
        *fields = next;

        if depth >= MAX_NEST {
            fields.retain(|(k, _)| !matches!(k.as_str(), "answers" | "branches" | "tail"));
            return;
        }
        // Newest first: the last stored alternative and the last tail entry are the most recent.
        for (name, child_role) in [
            ("answers", Some("assistant")),
            ("branches", role),
            ("tail", None),
        ] {
            if let Some((_, JValue::Arr(list))) = fields.iter_mut().find(|(k, _)| k == name) {
                for child in list.iter_mut().rev() {
                    self.item(child, child_role, depth + 1);
                }
            }
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]
mod tests {
    use super::*;

    fn parse(text: &str) -> Vec<JValue> {
        match wtf16::parse(text).unwrap() {
            JValue::Arr(items) => items,
            _ => panic!("not a list"),
        }
    }

    fn text(items: &[JValue]) -> String {
        wtf16::stringify(&JValue::Arr(items.to_vec())).unwrap()
    }

    fn run(input: &str) -> (String, Report) {
        let mut h = parse(input);
        let r = bound(&mut h, None);
        (text(&h), r)
    }

    /// A key `name` whose key-plus-value size is exactly `size` bytes: a string of `size - len(name) - 2`.
    fn field(name: &str, size: usize) -> String {
        let body = "x".repeat(size - name.len() - 2);
        format!("\"{name}\":\"{body}\"")
    }

    #[test]
    fn content_within_the_bounds_is_byte_identical() {
        let input = r#"[{"role":"user","content":"hi","skill":"s","extra":"a","other":{"n":[1,2,3]}},{"role":"assistant","content":"yo","toolCalls":[{"name":"x"}],"stats":{"a":1},"note":true}]"#;
        let (out, report) = run(input);
        assert_eq!(out, input);
        assert!(!report.changed());
    }

    #[test]
    fn one_key_at_16_kib_stays_and_one_byte_over_goes() {
        let at = format!(
            r#"[{{"role":"user","content":"a",{}}}]"#,
            field("big", FIELD_MAX_BYTES)
        );
        let (out, report) = run(&at);
        assert_eq!(out, at);
        assert_eq!(report.dropped_fields, 0);
        let over = format!(
            r#"[{{"role":"user","content":"a",{}}}]"#,
            field("big", FIELD_MAX_BYTES + 1)
        );
        let (out, report) = run(&over);
        assert_eq!(out, r#"[{"role":"user","content":"a"}]"#);
        assert_eq!(report.dropped_fields, 1);
        assert_eq!(report.dropped_bytes, FIELD_MAX_BYTES + 1);
    }

    #[test]
    fn sixteen_unknown_keys_per_entry_stay_and_the_seventeenth_goes() {
        let keys = |n: usize| {
            (0..n)
                .map(|i| format!(r#""k{i:02}":{i}"#))
                .collect::<Vec<_>>()
                .join(",")
        };
        let at = format!(r#"[{{"role":"user","content":"a",{}}}]"#, keys(16));
        assert_eq!(run(&at).0, at);
        let over = format!(r#"[{{"role":"user","content":"a",{}}}]"#, keys(17));
        let want = format!(r#"[{{"role":"user","content":"a",{}}}]"#, keys(16));
        let (out, report) = run(&over);
        assert_eq!(out, want);
        assert_eq!(report.dropped_fields, 1);
        // Known keys are never counted against the 16.
        let known = format!(
            r#"[{{"role":"user","content":"a","sources":["a"],"toolCalls":[],{}}}]"#,
            keys(16)
        );
        assert_eq!(run(&known).0, known);
        // The mark of a message is one of them, also on a version and in the chat that followed it.
        let marked = format!(
            r#"[{{"role":"user","content":"a","mid":"m1",{0},"branches":[{{"content":"b","mid":"m2",{0},"tail":[{{"role":"user","content":"c","mid":"m3",{0}}}]}}],"branch":0}}]"#,
            keys(16)
        );
        assert_eq!(run(&marked).0, marked);
    }

    #[test]
    fn the_chat_budget_is_spent_newest_first() {
        // 100 entries with one 12 KiB extra each: 12 KiB * 85 = 1020 KiB fits, the 86th does not.
        let entries: Vec<String> = (0..100)
            .map(|i| {
                format!(
                    r#"{{"role":"user","content":"m{i}",{}}}"#,
                    field("blob", 12 * 1024)
                )
            })
            .collect();
        let mut h = parse(&format!("[{}]", entries.join(",")));
        let report = bound(&mut h, None);
        let kept: Vec<usize> = (0..100)
            .filter(|i| h[*i].get("blob").as_str().is_some())
            .collect();
        assert_eq!(kept.len(), CHAT_BUDGET_BYTES / (12 * 1024));
        assert_eq!(kept.first().copied(), Some(100 - kept.len()));
        assert_eq!(kept.last().copied(), Some(99));
        assert_eq!(report.dropped_fields, 100 - kept.len());
        // The content of every turn is intact.
        for (i, entry) in h.iter().enumerate() {
            assert_eq!(
                entry.get("content").as_str(),
                Some(format!("m{i}").as_str())
            );
        }
    }

    #[test]
    fn a_32_mib_save_of_unknown_junk_stores_at_most_one_mib_of_extras() {
        // 2,048 entries, each with 16 keys of ~1 KiB: 32 MiB of junk.
        let entry = (0..16)
            .map(|k| field(&format!("j{k:02}"), 1024))
            .collect::<Vec<_>>()
            .join(",");
        let one = format!(r#"{{"role":"user","content":"a",{entry}}}"#);
        let mut h = parse(&format!("[{}]", vec![one; 2048].join(",")));
        let report = bound(&mut h, None);
        let stored: usize = h
            .iter()
            .map(|e| match e {
                JValue::Obj(f) => f
                    .iter()
                    .filter(|(k, _)| is_unknown(k))
                    .map(|(k, v)| k.len() + wtf16::stringify(v).unwrap().len())
                    .sum::<usize>(),
                _ => 0,
            })
            .sum();
        assert!(stored <= CHAT_BUDGET_BYTES, "{stored}");
        assert!(stored > CHAT_BUDGET_BYTES - 2048, "{stored}");
        assert_eq!(
            report.dropped_fields,
            2048 * 16
                - h.iter()
                    .map(|e| match e {
                        JValue::Obj(f) => f.iter().filter(|(k, _)| is_unknown(k)).count(),
                        _ => 0,
                    })
                    .sum::<usize>()
        );
        // The newest turn kept all 16; the oldest kept none.
        assert_eq!(h[2047].get("j00").as_str().map(str::len), Some(1024 - 5));
        assert_eq!(h[0].get("j00"), &JValue::Undefined);
    }

    #[test]
    fn known_fields_are_not_bounded_as_unknown_ones_but_by_their_own_caps() {
        // Far over every unknown-key bound, within every known cap: kept as given.
        let big = "y".repeat(200 * 1024);
        let input = format!(
            r#"[{{"role":"assistant","content":"{big}","reasoning":"{big}","toolCalls":[{{"result":"{big}"}}],"stats":{{"note":"x"}},"sources":[{{"title":"t"}}],"routeFallbacks":["a"],"failureAction":"retry"}}]"#
        );
        let (out, report) = run(&input);
        assert_eq!(out, input);
        assert!(!report.changed());
        // Over a known cap: cut (history_known), never dropped as an unknown key would be.
        let huge = "y".repeat(2 * 1024 * 1024);
        let (out, report) = run(&format!(
            r#"[{{"role":"assistant","content":"a","reasoning":"{huge}","failureAction":"{huge}"}}]"#
        ));
        let kept = &parse(&out)[0];
        assert_eq!(
            kept.get("reasoning").as_str().map(wtf16::len),
            Some(crate::history_known::REASONING.string_units)
        );
        assert_eq!(
            kept.get("failureAction").as_str().map(wtf16::len),
            Some(crate::history_known::SMALL.string_units)
        );
        assert_eq!(report.known.cut, 2);
        assert_eq!(report.dropped_fields, 0);
        assert!(report.changed());
        // The entry says it was cut: `truncated`, set once, an existing `false` overwritten.
        assert_eq!(kept.get("truncated"), &JValue::Bool(true));
        let (out, _) = run(&format!(
            r#"[{{"role":"assistant","truncated":false,"content":"{huge}x{huge}"}}]"#
        ));
        // `huge` is exactly the `content` cap: the value is cut back to it.
        assert_eq!(
            out,
            format!(r#"[{{"role":"assistant","truncated":true,"content":"{huge}"}}]"#)
        );
    }

    #[test]
    fn a_known_cap_applies_inside_answers_branches_and_tail() {
        let huge = "y".repeat(crate::history_known::REASONING.string_units + 1);
        let input = format!(
            r#"[{{"role":"user","content":"q","answers":[{{"content":"a","reasoning":"{huge}"}}],"answer":0,"branches":[{{"content":"v","tail":[{{"role":"assistant","content":"t","reasoning":"{huge}"}}]}}],"branch":0}}]"#
        );
        let (out, report) = run(&input);
        assert_eq!(report.known.cut, 2);
        let kept = &parse(&out)[0];
        let units = |v: &JValue| v.get("reasoning").as_str().map(wtf16::len);
        let JValue::Arr(answers) = kept.get("answers") else {
            panic!()
        };
        assert_eq!(
            units(&answers[0]),
            Some(crate::history_known::REASONING.string_units)
        );
        let JValue::Arr(branches) = kept.get("branches") else {
            panic!()
        };
        let JValue::Arr(tail) = branches[0].get("tail") else {
            panic!()
        };
        assert_eq!(
            units(&tail[0]),
            Some(crate::history_known::REASONING.string_units)
        );
        // The items that held a cut value are marked; the one that did not is left alone.
        assert_eq!(answers[0].get("truncated"), &JValue::Bool(true));
        assert_eq!(tail[0].get("truncated"), &JValue::Bool(true));
        assert_eq!(branches[0].get("truncated"), &JValue::Undefined);
        assert_eq!(kept.get("truncated"), &JValue::Undefined);
        // Bounding again changes nothing.
        let mut twice = parse(&out);
        assert!(!bound(&mut twice, None).changed());
        assert_eq!(text(&twice), out);
    }

    #[test]
    fn the_rules_apply_inside_answers_branches_and_tail() {
        let big = field("blob", FIELD_MAX_BYTES + 1);
        let input = format!(
            r#"[{{"role":"user","content":"q","answers":[{{"content":"a",{big}}}],"answer":0,"branches":[{{"content":"v",{big},"tail":[{{"role":"assistant","content":"t",{big},"answers":[{{"content":"ta",{big}}}]}}]}}],"branch":0,{big}}}]"#
        );
        let (out, report) = run(&input);
        assert_eq!(
            out,
            r#"[{"role":"user","content":"q","answers":[{"content":"a"}],"answer":0,"branches":[{"content":"v","tail":[{"role":"assistant","content":"t","answers":[{"content":"ta"}]}]}],"branch":0}]"#
        );
        assert_eq!(report.dropped_fields, 5);
    }

    #[test]
    fn a_nesting_bomb_is_cut_not_followed() {
        // Built directly (the parser itself refuses this depth): 200 levels of `tail`.
        let mut v = JValue::obj([
            ("role", JValue::Str("user".into())),
            ("content", JValue::Str("deep".into())),
        ]);
        for _ in 0..200 {
            v = JValue::obj([
                ("role", JValue::Str("user".into())),
                ("content", JValue::Str("x".into())),
                ("tail", JValue::Arr(vec![v])),
            ]);
        }
        let mut h = vec![v];
        bound(&mut h, None);
        // Counting the levels that remain: no more than MAX_NEST + 1.
        let mut levels = 0;
        let mut cur = &h[0];
        while let JValue::Arr(t) = cur.get("tail") {
            levels += 1;
            cur = &t[0];
        }
        assert!(levels <= MAX_NEST + 1, "{levels}");
        assert!(levels >= 1);
    }

    #[test]
    fn a_card_is_kept_as_text_on_assistant_turns_only() {
        let (out, report) = run(
            r#"[{"role":"user","content":"q","ui":{"v":1,"uiId":"ui_a","fallback":"1. A"}},{"role":"assistant","content":"r","ui":{"v":1,"uiId":"ui_a","spec":{"v":1,"nodes":[]},"fallback":"1. A\u0007\u0085\n2. B"}}]"#,
        );
        assert_eq!(
            out,
            r#"[{"role":"user","content":"q"},{"role":"assistant","content":"r","ui":{"v":1,"uiId":"ui_a","fallback":"1. A\n2. B"}}]"#
        );
        assert_eq!(report.cards_dropped, 1);
        assert_eq!(report.cards_rewritten, 1);
    }

    #[test]
    fn a_card_needs_a_valid_id_and_a_fallback_is_cut_to_4000_units() {
        let (out, _) = run(
            r#"[{"role":"assistant","content":"r","ui":{"v":1,"uiId":"bad id","fallback":"x"}}]"#,
        );
        assert_eq!(out, r#"[{"role":"assistant","content":"r"}]"#);
        let long = "z".repeat(5000);
        let (out, _) = run(&format!(
            r#"[{{"role":"assistant","content":"r","ui":{{"uiId":"ui_a","fallback":"{long}"}}}}]"#
        ));
        let kept = &parse(&out)[0];
        assert_eq!(
            kept.get("ui").get("fallback").as_str().map(wtf16::len),
            Some(FALLBACK_MAX)
        );
        assert_eq!(kept.get("ui").get("v"), &JValue::Num(1.0));
        // A card on a stored answer (no role of its own) and on an assistant tail entry.
        let (out, _) = run(
            r#"[{"role":"user","content":"q","answers":[{"content":"a","ui":{"uiId":"u1","fallback":"f"}}],"branches":[{"content":"v","tail":[{"role":"assistant","content":"t","ui":{"uiId":"u2","fallback":"g"}},{"role":"user","content":"w","ui":{"uiId":"u3","fallback":"h"}}]}]}]"#,
        );
        assert_eq!(
            out,
            r#"[{"role":"user","content":"q","answers":[{"content":"a","ui":{"v":1,"uiId":"u1","fallback":"f"}}],"branches":[{"content":"v","tail":[{"role":"assistant","content":"t","ui":{"v":1,"uiId":"u2","fallback":"g"}},{"role":"user","content":"w"}]}]}]"#
        );
    }

    const SPEC: &str = r#"{"v":1,"nodes":[{"type":"choices","id":"c","mode":"single","options":[{"id":"a","label":"Tea"},{"id":"b","label":"Coffee"}]}]}"#;

    #[test]
    fn a_checked_card_keeps_its_spec_and_the_fallback_is_written_here() {
        let given = format!(
            r#"[{{"role":"assistant","content":"r","ui":{{"v":1,"uiId":"ui_a","spec":{SPEC},"fallback":"forged","untrusted":true,"extra":1}}}}]"#
        );
        let (out, _) = run(&given);
        assert_eq!(
            out,
            format!(
                r#"[{{"role":"assistant","content":"r","ui":{{"v":1,"uiId":"ui_a","spec":{SPEC},"fallback":"1. Tea\n2. Coffee","untrusted":true}}}}]"#
            )
        );
        assert_eq!(run(&out).0, out, "a second save changes nothing");
        // A card that names a part the format does not have keeps only its text.
        let bad = given.replace("choices", "approval");
        assert_eq!(
            run(&bad).0,
            r#"[{"role":"assistant","content":"r","ui":{"v":1,"uiId":"ui_a","fallback":"forged","untrusted":true}}]"#
        );
        let user = given.replace(r#""assistant""#, r#""user""#);
        assert_eq!(run(&user).0, r#"[{"role":"user","content":"r"}]"#);
    }

    #[test]
    fn with_the_switch_off_every_card_is_text_at_every_depth() {
        let ui = format!(r#""ui":{{"v":1,"uiId":"ui_a","spec":{SPEC},"fallback":"1. Tea"}}"#);
        let mut history = parse(&format!(
            r#"[{{"role":"assistant","content":"r",{ui}}},{{"role":"user","content":"q","answers":[{{"content":"a",{ui}}}],"branches":[{{"content":"v","tail":[{{"role":"assistant","content":"t",{ui}}}]}}]}}]"#
        ));
        cards_as_text(&mut history);
        let text = wtf16::stringify(&JValue::Arr(history)).unwrap();
        assert!(!text.contains("spec"), "{text}");
        assert_eq!(text.matches(r#""fallback":"1. Tea""#).count(), 3);
    }

    #[test]
    fn a_long_answer_in_any_script_is_kept() {
        for c in ["\u{8bf4}", "\u{1f600}"] {
            let v = c.repeat(1900);
            let entry = format!(
                r#"[{{"role":"user","content":"x","uiAnswer":{{"uiId":"ui_a","nodeId":"f","event":"submit","value":{{"a":"{v}","b":"{v}","c":"{v}","d":"{v}"}}}}}}]"#
            );
            assert_eq!(run(&entry).0, entry);
        }
    }

    #[test]
    fn the_newest_50_cards_keep_their_spec() {
        let card = |i: usize| {
            format!(
                r#"{{"role":"assistant","content":"r","ui":{{"v":1,"uiId":"ui_{i}","spec":{SPEC},"fallback":"1. Tea\n2. Coffee"}}}}"#
            )
        };
        for (n, text_only) in [(CARDS_PER_CHAT, 0), (CARDS_PER_CHAT + 2, 2)] {
            let (out, _) = run(&format!(
                "[{}]",
                (0..n).map(card).collect::<Vec<_>>().join(",")
            ));
            let kept = parse(&out);
            for (i, entry) in kept.iter().enumerate() {
                let spec = matches!(entry.get("ui").get("spec"), JValue::Obj(_));
                assert_eq!(spec, i >= text_only, "{n}/{i}");
                assert_eq!(
                    entry.get("ui").get("fallback").as_str(),
                    Some("1. Tea\n2. Coffee")
                );
            }
            assert_eq!(run(&out).0, out);
        }
    }

    #[test]
    fn a_ui_answer_is_kept_on_user_turns_only_and_within_its_shape() {
        let ok = r#"{"uiId":"ui_a","nodeId":"n1","event":"choice","value":{"picked":"b"}}"#;
        let (out, _) = run(&format!(
            r#"[{{"role":"user","content":"b","uiAnswer":{ok}}},{{"role":"assistant","content":"r","uiAnswer":{ok}}}]"#
        ));
        assert_eq!(
            out,
            format!(
                r#"[{{"role":"user","content":"b","uiAnswer":{ok}}},{{"role":"assistant","content":"r"}}]"#
            )
        );
        // Several questions in one card: six parts, each with a pick and 200 characters of the person's own.
        let own = "\u{1F600}".repeat(200);
        let parts = (0..6)
            .map(|i| format!(r#""q{i}":{{"selected":["a"],"other":"{own}"}}"#))
            .collect::<Vec<_>>()
            .join(",");
        let several = format!(
            r#"[{{"role":"user","content":"b","uiAnswer":{{"uiId":"ui_a","nodeId":"q0","event":"choices","value":{{{parts}}}}}}}]"#
        );
        assert_eq!(run(&several).0, several);
        for bad in [
            r#"{"uiId":"ui_a","nodeId":"n1","event":"sneaky"}"#,
            r#"{"uiId":"ui_a","nodeId":"n1","event":"yes","extra":1}"#,
            r#"{"uiId":"bad id","nodeId":"n1","event":"yes"}"#,
            r#"{"uiId":"ui_a","nodeId":"n1","event":"submit","value":{"a":1,"b":2,"c":3,"d":4,"e":5,"f":6,"g":7,"h":8,"i":9}}"#,
            r#""text""#,
        ] {
            let (out, report) = run(&format!(
                r#"[{{"role":"user","content":"b","uiAnswer":{bad}}}]"#
            ));
            assert_eq!(out, r#"[{"role":"user","content":"b"}]"#, "{bad}");
            assert_eq!(report.answers_dropped, 1);
        }
        let long = "q".repeat(2001);
        let (out, _) = run(&format!(
            r#"[{{"role":"user","content":"b","uiAnswer":{{"uiId":"u","nodeId":"n","event":"submit","value":{{"t":"{long}"}}}}}}]"#
        ));
        assert_eq!(out, r#"[{"role":"user","content":"b"}]"#);
        // Five keys, each an object of eight 2,000-character strings: every string and object is within its own
        // bound, the whole is 80 KB, over the 72 KiB a stored answer may take.
        let fat = "q".repeat(2000);
        let inner = (0..8)
            .map(|i| format!(r#""s{i}":"{fat}""#))
            .collect::<Vec<_>>()
            .join(",");
        let value = (0..5)
            .map(|i| format!(r#""k{i}":{{{inner}}}"#))
            .collect::<Vec<_>>()
            .join(",");
        let (out, _) = run(&format!(
            r#"[{{"role":"user","content":"b","uiAnswer":{{"uiId":"u","nodeId":"n","event":"submit","value":{{{value}}}}}}}]"#
        ));
        assert_eq!(out, r#"[{"role":"user","content":"b"}]"#, "over 72 KiB");
    }

    #[test]
    fn bounding_twice_changes_nothing() {
        let big = field("blob", FIELD_MAX_BYTES + 1);
        let input = format!(
            r#"[{{"role":"user","content":"q","ui":{{"uiId":"x"}},{big},"keep":1}},{{"role":"assistant","content":"r","ui":{{"uiId":"u","spec":{{}},"fallback":"f\u0001"}}}}]"#
        );
        let mut once = parse(&input);
        bound(&mut once, None);
        let mut twice = once.clone();
        let report = bound(&mut twice, None);
        assert_eq!(text(&once), text(&twice));
        assert!(!report.changed());
    }

    #[test]
    fn a_key_the_transcript_already_holds_is_grandfathered_but_a_new_one_is_not() {
        let old = field("legacy", 40 * 1024);
        let stored = parse(&format!(r#"[{{"role":"user","content":"a",{old}}}]"#));
        // The chat sent back, with a new turn that carries a new oversize key and the same old one.
        let fresh = field("fresh", 40 * 1024);
        let mut next = parse(&format!(
            r#"[{{"role":"user","content":"a",{old}}},{{"role":"user","content":"b",{old},{fresh}}}]"#
        ));
        let report = bound(&mut next, Some(&stored));
        // One stored occurrence covers one: the entry that held it keeps it, the copy does not.
        assert!(next[0].get("legacy").as_str().is_some());
        assert_eq!(next[1].get("legacy"), &JValue::Undefined);
        assert_eq!(next[1].get("fresh"), &JValue::Undefined);
        assert_eq!(report.grandfathered, 1);
        assert_eq!(report.dropped_fields, 2);
        // Without the stored copy the old key is no better than a new one.
        let mut alone = parse(&format!(r#"[{{"role":"user","content":"a",{old}}}]"#));
        assert_eq!(bound(&mut alone, None).dropped_fields, 1);
        // A changed value is a new key.
        let changed = field("legacy", 40 * 1024 + 1);
        let mut other = parse(&format!(r#"[{{"role":"user","content":"a",{changed}}}]"#));
        assert_eq!(bound(&mut other, Some(&stored)).dropped_fields, 1);
    }

    #[test]
    fn grandfathering_follows_the_value_when_older_turns_are_cut() {
        // The stored chat's first entry is later cut by the 5,000-entry cap; the key it held still matches.
        let old = field("legacy", 20 * 1024);
        let stored = parse(&format!(r#"[{{"role":"user","content":"a",{old}}}]"#));
        let mut next = parse(&format!(r#"[{{"role":"user","content":"z",{old}}}]"#));
        assert_eq!(bound(&mut next, Some(&stored)).dropped_fields, 0);
    }

    #[test]
    fn stored_keys_cannot_be_copied_back_to_32_mib() {
        // Save 1: 64 keys of 16 KiB spread over four entries (16 each): exactly the 1 MiB budget.
        let entry = |i: usize| {
            let keys = (0..16)
                .map(|k| field(&format!("k{k:02}"), FIELD_MAX_BYTES))
                .collect::<Vec<_>>()
                .join(",");
            format!(r#"{{"role":"user","content":"m{i}",{keys}}}"#)
        };
        let first = (0..4).map(entry).collect::<Vec<_>>().join(",");
        let mut stored = parse(&format!("[{first}]"));
        let report = bound(&mut stored, None);
        assert_eq!(report.dropped_fields, 0);
        // Save 2: the same keys copied onto 2,048 entries (32 MiB), the stored chat as the base.
        let second = (0..2048).map(entry).collect::<Vec<_>>().join(",");
        let mut next = parse(&format!("[{second}]"));
        bound(&mut next, Some(&stored));
        let unknown = |h: &[JValue]| -> usize {
            h.iter()
                .map(|e| match e {
                    JValue::Obj(f) => f
                        .iter()
                        .filter(|(k, _)| is_unknown(k))
                        .map(|(k, v)| k.len() + wtf16::stringify(v).unwrap().len())
                        .sum::<usize>(),
                    _ => 0,
                })
                .sum()
        };
        assert_eq!(unknown(&stored), CHAT_BUDGET_BYTES);
        assert!(
            unknown(&next) <= CHAT_BUDGET_BYTES,
            "{} bytes of extras after the copy",
            unknown(&next)
        );
    }

    #[test]
    fn an_old_oversized_chat_saved_back_keeps_every_key_byte_for_byte() {
        // On disk before the bounds: 40 KiB keys, 20 of them on one entry, three entries.
        let entry = |i: usize| {
            let keys = (0..20)
                .map(|k| field(&format!("old{k:02}"), 40 * 1024))
                .collect::<Vec<_>>()
                .join(",");
            format!(r#"{{"role":"user","content":"m{i}",{keys}}}"#)
        };
        let text_in = format!("[{}]", (0..3).map(entry).collect::<Vec<_>>().join(","));
        let stored = parse(&text_in);
        let mut next = parse(&text_in);
        let report = bound(&mut next, Some(&stored));
        assert_eq!(text(&next), text_in);
        assert_eq!(report.dropped_fields, 0);
        assert_eq!(report.grandfathered, 60);
        // A new key beside them does not fit: the stored ones were charged first.
        let mut more = parse(&text_in);
        if let JValue::Obj(f) = &mut more[2] {
            f.push(("fresh".into(), JValue::Str("z".repeat(100))));
        }
        let report = bound(&mut more, Some(&stored));
        assert_eq!(more[2].get("fresh"), &JValue::Undefined);
        assert_eq!(report.dropped_fields, 1);
    }
}
