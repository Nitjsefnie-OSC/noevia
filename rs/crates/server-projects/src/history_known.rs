//! Bounds on the **known** chat-history fields (sbstndalton/noevia-rs#763, the follow-up to B5a in
//! [`crate::history_bounds`], plan section 4).
//!
//! B5a bounded only the keys the app does not write. The keys it does write (`content`,
//! `reasoning`, `toolCalls`, ...) stayed unbounded, so a client could still store up to the 32 MiB
//! save limit through them, and a reply the server appends ([`crate::transcript::append_if_last`])
//! could grow a chat past even that. Each known key now has a cap, and the whole chat has one.
//! They are applied in [`crate::history_bounds::bound`], on every write, after the sanitiser.
//!
//! ## The caps, and why they are where they are
//!
//! A cap is a [`Shape`]: the longest string anywhere inside the value (UTF-16 units, as the client
//! counts), the longest array, the most keys in one object, how deep containers may nest (the
//! field's own value is level 0), and the value's serialised size in bytes.
//!
//! | key | string | array | keys | depth | bytes | what the app writes |
//! |---|---|---|---|---|---|---|
//! | `content` | 2 Mi | 1,024 | 64 | 8 | 8 MiB | a string; a reply cannot outgrow the model's context (a 256k-token window is about 1 Mi units), and a pasted question must fit the same window |
//! | `reasoning` | 1 Mi | 1,024 | 64 | 8 | 4 MiB | a string, also bounded by the context window |
//! | `toolCalls` | 256 Ki | 512 | 32 | 8 | 8 MiB | `{name, args, result, status, target, targetKind, applied}`; a result is cut to 4,000 units by the server and the web (`TOOL_RESULT_LIMIT`), `args` is the call's JSON and for a file write holds the file; the stream allows 32 calls a round, real answers make about 25 |
//! | `routingDecision`, `routeFallbacks` | 4 Ki | 64 | 64 | 6 | 64 KiB | a target, a reason and at most 8 fallbacks |
//! | `sources` | 4 Ki | 64 | 32 | 4 | 64 KiB | the sanitiser already keeps 12, with 200-unit snippets |
//! | every other known key (`role`, `model`, `senderLabel`, `routeTarget`, `reasoningMs`, `stats`, `warning`, `coworkTask`, `skill`, `paused`, `failure`, `failureAction`, `interrupted`, `stopped`, `answer`, `branch`, `savedAt`, `truncated`, `mid`) | 4 Ki | 64 | 64 | 4 | 16 KiB | a word, a number, a flag or a small object (`stats` is six numbers, `warning` one sentence, `coworkTask` three ids, `paused` at most 8 tool names, `failure` at most 1,000 units after the sanitiser) |
//! | `answers`, `branches`, `tail` | – | – | – | – | – | structure, not a value: the sanitiser keeps 10 alternatives and 16 levels, every item inside passes these same caps, and all of it counts towards the chat total |
//!
//! **The whole chat: [`CHAT_MAX_BYTES`] (30 MiB)** of compact JSON, the form the client sends. No
//! production chat was read to size it (it is the owner's data): it was sized from synthetic chats
//! shaped as the app writes them. The longest real-shaped one in the tests, 600 entries with 25 tool
//! calls on every answer, each with a 3,000-unit result, reasoning and stats, is about 25 MiB and is
//! stored unchanged. A chat whose every one of 7,500 tool results is at the 4,000-unit limit is about
//! 31 MiB, so it is within 1 MiB of the 32 MiB save limit, past which the client cannot save it at all.
//!
//! ## What happens past a cap
//!
//! - A key over its shape is cut to fit, as B5a cuts: a string to its unit cap, an array to its
//!   first items, an object to its first keys, containers past the depth removed. Still over its
//!   bytes, a string is cut further and an array loses items from its end; an object is dropped as a
//!   whole. The entry that held it is marked `truncated: true` (the flag the server already sets on
//!   a reply it shortened), so a cut reply never looks like one that just stopped.
//! - A chat over the total is **archived, never deleted** (the owner's rule): [`Known::plan_chat`]
//!   names how many of the oldest entries have to leave the transcript, and the writer
//!   ([`crate::transcript`]) appends exactly those to the chat's archive file
//!   ([`crate::history::archive_file`]) before it writes the shorter transcript. Where the archive
//!   cannot be written, nothing is dropped: a client save is refused (413) and the stored file is
//!   kept; a reply the server appends is stored without the chat cap.
//! - The newest entry is never archived. A chat whose newest entry alone is over the total is
//!   [`ChatCap::TooLong`]: a client save is refused and the stored file kept, so a save never stores
//!   a chat emptier than the one it replaces.
//!
//! **A chat already on disk is grandfathered**, as B5a grandfathers unknown keys. A known value over
//! its cap that the transcript already holds, byte for byte, is kept (counted as a multiset, so one
//! stored copy covers one value in the save). A list (`toolCalls`, ...) is matched item by item as
//! well: when one call of a stored over-cap list changes, every unchanged call is kept as stored,
//! the changed one is cut to the item caps, and the list may hold as many new items as the stored
//! lists gave up (so it can change, but not grow). A chat already over the total may keep its stored
//! size: sending it back keeps every entry, and a new turn on it archives the oldest rather than
//! growing it. Reads are never bounded.
//!
//! Privacy: only counts are reported (see [`crate::history_bounds::Report`]); no key, value or size
//! of one entry is logged.

use js_json::wtf16;
use js_json::JValue;
use sha2::{Digest, Sha256};
use std::collections::HashMap;

const KIB: usize = 1024;
const MIB: usize = 1024 * 1024;

/// The most a known key may hold (see the module).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Shape {
    /// The longest string anywhere inside, object keys included, in UTF-16 units.
    pub string_units: usize,
    /// The longest array anywhere inside.
    pub items: usize,
    /// The most keys in one object anywhere inside.
    pub keys: usize,
    /// Containers nest at most this deep; the value itself is level 0.
    pub depth: usize,
    /// The serialised value, in bytes.
    pub bytes: usize,
}

/// `content`.
pub const CONTENT: Shape = Shape {
    string_units: 2 * MIB,
    items: 1024,
    keys: 64,
    depth: 8,
    bytes: 8 * MIB,
};
/// `reasoning`.
pub const REASONING: Shape = Shape {
    string_units: MIB,
    items: 1024,
    keys: 64,
    depth: 8,
    bytes: 4 * MIB,
};
/// `toolCalls`.
pub const TOOL_CALLS: Shape = Shape {
    string_units: 256 * KIB,
    items: 512,
    keys: 32,
    depth: 8,
    bytes: 8 * MIB,
};
/// `routingDecision` and `routeFallbacks`.
pub const ROUTING: Shape = Shape {
    string_units: 4 * KIB,
    items: 64,
    keys: 64,
    depth: 6,
    bytes: 64 * KIB,
};
/// `sources`.
pub const SOURCES: Shape = Shape {
    string_units: 4 * KIB,
    items: 64,
    keys: 32,
    depth: 4,
    bytes: 64 * KIB,
};
/// Every other known key that holds a value.
pub const SMALL: Shape = Shape {
    string_units: 4 * KIB,
    items: 64,
    keys: 64,
    depth: 4,
    bytes: 16 * KIB,
};
/// The whole chat, compact JSON.
pub const CHAT_MAX_BYTES: usize = 30 * MIB;

/// The cap of a known key; `None` for the alternatives (`answers`, `branches`, `tail`), which are
/// walked item by item instead.
pub fn shape_of(key: &str) -> Option<Shape> {
    match key {
        "answers" | "branches" | "tail" => None,
        "content" => Some(CONTENT),
        "reasoning" => Some(REASONING),
        "toolCalls" => Some(TOOL_CALLS),
        "routingDecision" | "routeFallbacks" => Some(ROUTING),
        "sources" => Some(SOURCES),
        _ => Some(SMALL),
    }
}

/// An upper bound on `v`'s serialised size, without serialising it: a UTF-16 unit is at most six
/// bytes (`\uXXXX`), a number at most 25.
fn upper(v: &JValue) -> usize {
    match v {
        JValue::Str(s) => wtf16::len(s).saturating_mul(6).saturating_add(2),
        JValue::Arr(items) => items
            .iter()
            .fold(2usize, |n, x| n.saturating_add(upper(x)).saturating_add(1)),
        JValue::Obj(fields) => fields.iter().fold(2usize, |n, (k, x)| {
            n.saturating_add(wtf16::len(k).saturating_mul(6))
                .saturating_add(4)
                .saturating_add(upper(x))
        }),
        _ => 25,
    }
}

/// `v` serialised, in bytes.
fn size(v: &JValue) -> usize {
    wtf16::stringify(v).map_or(0, |t| t.len())
}

fn is_container(v: &JValue) -> bool {
    matches!(v, JValue::Arr(_) | JValue::Obj(_))
}

/// Whether `v`, at `depth`, is within `s` apart from its bytes.
fn within(v: &JValue, s: &Shape, depth: usize) -> bool {
    match v {
        JValue::Str(x) => wtf16::len(x) <= s.string_units,
        JValue::Arr(items) => {
            depth < s.depth
                && items.len() <= s.items
                && items.iter().all(|x| within(x, s, depth + 1))
        }
        JValue::Obj(fields) => {
            depth < s.depth
                && fields.len() <= s.keys
                && fields
                    .iter()
                    .all(|(k, x)| wtf16::len(k) <= s.string_units && within(x, s, depth + 1))
        }
        _ => true,
    }
}

/// Whether `v` is within `s`, its bytes included (serialised only when the cheap bound says it may
/// not be).
pub fn fits(v: &JValue, s: &Shape) -> bool {
    within(v, s, 0) && (upper(v) <= s.bytes || size(v) <= s.bytes)
}

/// Cuts `v`, at `depth`, to `s` apart from its bytes; whether anything was cut.
fn cut(v: &mut JValue, s: &Shape, depth: usize) -> bool {
    match v {
        JValue::Str(x) => {
            if wtf16::len(x) > s.string_units {
                *x = wtf16::slice(x, s.string_units);
                true
            } else {
                false
            }
        }
        JValue::Arr(items) => {
            let before = items.len();
            items.truncate(s.items);
            if depth + 1 >= s.depth {
                items.retain(|x| !is_container(x));
            }
            let mut changed = items.len() != before;
            for x in items.iter_mut() {
                changed |= cut(x, s, depth + 1);
            }
            changed
        }
        JValue::Obj(fields) => {
            let before = fields.len();
            fields.retain(|(k, _)| wtf16::len(k) <= s.string_units);
            fields.truncate(s.keys);
            if depth + 1 >= s.depth {
                fields.retain(|(_, x)| !is_container(x));
            }
            let mut changed = fields.len() != before;
            for (_, x) in fields.iter_mut() {
                changed |= cut(x, s, depth + 1);
            }
            changed
        }
        _ => false,
    }
}

/// Brings an already shape-cut `v` within `s.bytes`; `false` when it has to go as a whole.
fn cut_bytes(v: &mut JValue, s: &Shape) -> bool {
    let mut n = size(v);
    if n <= s.bytes {
        return true;
    }
    match v {
        JValue::Str(x) => {
            let mut units = wtf16::len(x);
            while n > s.bytes && units > 0 {
                // Proportionally shorter, and always at least one unit shorter.
                let want = (units as u128 * s.bytes as u128 / n.max(1) as u128) as usize;
                units = want.min(units - 1);
                *x = wtf16::slice(x, units);
                n = x_size(x);
            }
            true
        }
        JValue::Arr(items) => {
            let sizes: Vec<usize> = items.iter().map(size).collect();
            let mut total = list_size(&sizes);
            while total > s.bytes && !items.is_empty() {
                items.pop();
                total = list_size(sizes.get(..items.len()).unwrap_or(&[]));
            }
            true
        }
        _ => false,
    }
}

fn x_size(s: &str) -> usize {
    wtf16::stringify(&JValue::Str(s.to_owned())).map_or(0, |t| t.len())
}

/// The size of a compact JSON array whose items serialise to `sizes`.
pub(crate) fn list_size(sizes: &[usize]) -> usize {
    sizes
        .iter()
        .fold(2usize, |n, s| n.saturating_add(*s))
        .saturating_add(sizes.len().saturating_sub(1))
}

fn digest(key: &str, text: &str) -> Vec<u8> {
    let mut h = Sha256::new();
    h.update(key.as_bytes());
    h.update([0u8]);
    h.update(text.as_bytes());
    h.finalize().to_vec()
}

/// What the whole-chat cap asks of a save ([`Known::plan_chat`]). The writer acts on it: nothing
/// here drops an entry.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum ChatCap {
    /// Within the cap (or within what the transcript already holds).
    #[default]
    Fits,
    /// The oldest `entries` (`bytes` with their commas) have to move to the chat's archive for the
    /// rest to fit. Never the newest entry.
    Archive { entries: usize, bytes: usize },
    /// The newest entry alone is over the cap: nothing can be archived to make the chat fit.
    TooLong,
}

/// What the known-field caps did, counts only.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct KnownReport {
    /// Known values cut to their cap.
    pub cut: usize,
    /// Known values dropped as a whole (an object still over its bytes once cut).
    pub dropped: usize,
    /// Known values over their cap kept because the transcript already held them (a list kept
    /// item by item counts once).
    pub grandfathered: usize,
    /// What the whole-chat cap asks for.
    pub chat: ChatCap,
}

/// The stored known values over their cap, built on first need.
#[derive(Default)]
struct Stored {
    /// Per (key, value).
    whole: HashMap<Vec<u8>, usize>,
    /// The items of stored over-cap lists, per (key, item).
    items: HashMap<Vec<u8>, usize>,
    /// Per key: how many of those items are not spent yet, and their bytes (with a comma each).
    left: HashMap<String, (usize, usize)>,
}

/// The known-field caps for one save; `existing` is the transcript on disk now.
pub(crate) struct Known<'a> {
    existing: Option<&'a [JValue]>,
    stored: Option<Stored>,
    pub report: KnownReport,
    /// Set when a known value of the item being walked was cut or dropped; the walker
    /// ([`crate::history_bounds`]) marks that item `truncated` and clears it.
    pub(crate) cut_here: bool,
}

impl<'a> Known<'a> {
    pub fn new(existing: Option<&'a [JValue]>) -> Self {
        Known {
            existing,
            stored: None,
            report: KnownReport::default(),
            cut_here: false,
        }
    }

    /// One known key of an item: as given when within its cap or stored before, else cut; `None`
    /// when it has to go.
    pub fn field(&mut self, key: &str, mut value: JValue) -> Option<JValue> {
        let Some(shape) = shape_of(key) else {
            return Some(value);
        };
        if fits(&value, &shape) {
            return Some(value);
        }
        if self.take(key, &value) {
            self.report.grandfathered += 1;
            return Some(value);
        }
        if let JValue::Arr(items) = value {
            match self.keep_items(key, items, &shape) {
                Ok(kept) => return Some(kept),
                Err(items) => value = JValue::Arr(items),
            }
        }
        cut(&mut value, &shape, 0);
        self.cut_here = true;
        if cut_bytes(&mut value, &shape) {
            self.report.cut += 1;
            Some(value)
        } else {
            self.report.dropped += 1;
            None
        }
    }

    fn stored(&mut self) -> Option<&mut Stored> {
        let history = self.existing?;
        Some(self.stored.get_or_insert_with(|| {
            let mut out = Stored::default();
            for entry in history {
                collect(entry, 0, &mut out);
            }
            out
        }))
    }

    /// Spends one stored occurrence of this over-cap value, if one is left. A list spent whole
    /// spends its items too, so they cannot cover a second copy.
    fn take(&mut self, key: &str, value: &JValue) -> bool {
        let text = wtf16::stringify(value).unwrap_or_default();
        let Some(stored) = self.stored() else {
            return false;
        };
        match stored.whole.get_mut(&digest(key, &text)) {
            Some(n) if *n > 0 => *n -= 1,
            _ => return false,
        }
        if let JValue::Arr(items) = value {
            for item in items {
                self.take_item(key, &wtf16::stringify(item).unwrap_or_default());
            }
        }
        true
    }

    /// Spends one stored occurrence of this item of an over-cap list, if one is left.
    fn take_item(&mut self, key: &str, text: &str) -> bool {
        let Some(stored) = self.stored() else {
            return false;
        };
        match stored.items.get_mut(&digest(key, text)) {
            Some(n) if *n > 0 => *n -= 1,
            _ => return false,
        }
        if let Some((n, bytes)) = stored.left.get_mut(key) {
            *n = n.saturating_sub(1);
            *bytes = bytes.saturating_sub(text.len().saturating_add(1));
        }
        true
    }

    /// A list over its cap that is not stored whole, kept item by item: every item a stored
    /// over-cap list of this key holds byte for byte stays as stored; each other item is cut to the
    /// item caps, and they are kept, in order, while they fit what the cap leaves beside the kept
    /// items or what the stored lists gave up, whichever is more. `Err` gives the list back when no
    /// item is stored (it is then cut as a whole).
    fn keep_items(
        &mut self,
        key: &str,
        items: Vec<JValue>,
        shape: &Shape,
    ) -> Result<JValue, Vec<JValue>> {
        if !self
            .stored()
            .is_some_and(|stored| stored.left.contains_key(key))
        {
            return Err(items);
        }
        let texts: Vec<String> = items
            .iter()
            .map(|x| wtf16::stringify(x).unwrap_or_default())
            .collect();
        let kept: Vec<bool> = texts.iter().map(|t| self.take_item(key, t)).collect();
        if !kept.contains(&true) {
            return Err(items);
        }
        let (kept_n, kept_bytes) = kept
            .iter()
            .zip(&texts)
            .filter(|(k, _)| **k)
            .fold((0usize, 0usize), |(n, b), (_, t)| {
                (n + 1, b.saturating_add(t.len()).saturating_add(1))
            });
        let (left_n, left_bytes) = self
            .stored()
            .and_then(|stored| stored.left.get(key).copied())
            .unwrap_or((0, 0));
        let max_n = shape.items.saturating_sub(kept_n).max(left_n);
        let max_bytes = shape.bytes.saturating_sub(kept_bytes).max(left_bytes);
        let (mut n, mut bytes, mut changed) = (0usize, 0usize, false);
        let mut out = Vec::with_capacity(items.len());
        for ((mut item, keep), text) in items.into_iter().zip(kept).zip(texts) {
            if keep {
                out.push(item);
                continue;
            }
            let this = if cut(&mut item, shape, 1) {
                changed = true;
                size(&item)
            } else {
                text.len()
            };
            let add = this.saturating_add(1);
            if n < max_n && bytes.saturating_add(add) <= max_bytes {
                n += 1;
                bytes += add;
                out.push(item);
            } else {
                changed = true;
            }
        }
        self.report.grandfathered += 1;
        if changed {
            self.report.cut += 1;
            self.cut_here = true;
        }
        Ok(JValue::Arr(out))
    }

    /// What the chat total asks of `history` (see the module): how many of the oldest entries
    /// must move to the archive for the newest to fit, the newest entry always among them that stay.
    /// The cap is [`CHAT_MAX_BYTES`], or the transcript's stored size when that is larger.
    pub fn plan_chat(&self, history: &[JValue]) -> ChatCap {
        if list_size(&history.iter().map(upper).collect::<Vec<_>>()) <= CHAT_MAX_BYTES {
            return ChatCap::Fits;
        }
        let sizes: Vec<usize> = history.iter().map(size).collect();
        let total = list_size(&sizes);
        if total <= CHAT_MAX_BYTES {
            return ChatCap::Fits;
        }
        let allowed = match self.existing {
            Some(old) => CHAT_MAX_BYTES.max(list_size(&old.iter().map(size).collect::<Vec<_>>())),
            None => CHAT_MAX_BYTES,
        };
        if total <= allowed {
            return ChatCap::Fits;
        }
        // Newest first, while the kept entries (with their commas) still fit.
        let mut from = history.len();
        let mut kept = 2usize;
        while let Some(prev) = from.checked_sub(1) {
            let comma = usize::from(from != history.len());
            let add = sizes.get(prev).copied().unwrap_or(0).saturating_add(comma);
            if kept.saturating_add(add) > allowed {
                break;
            }
            kept += add;
            from = prev;
        }
        if from == history.len() {
            return ChatCap::TooLong;
        }
        ChatCap::Archive {
            entries: from,
            bytes: total.saturating_sub(kept),
        }
    }
}

/// Every known value over its cap in `v` and in the alternatives inside it, hashed, and the items
/// of every such list.
fn collect(v: &JValue, depth: usize, out: &mut Stored) {
    let JValue::Obj(fields) = v else { return };
    for (key, value) in fields {
        if !crate::history_bounds::is_known(key) {
            continue;
        }
        if let Some(shape) = shape_of(key) {
            if !fits(value, &shape) {
                *out.whole
                    .entry(digest(key, &wtf16::stringify(value).unwrap_or_default()))
                    .or_insert(0) += 1;
                if let JValue::Arr(items) = value {
                    for item in items {
                        let text = wtf16::stringify(item).unwrap_or_default();
                        *out.items.entry(digest(key, &text)).or_insert(0) += 1;
                        let left = out.left.entry(key.clone()).or_insert((0, 0));
                        left.0 += 1;
                        left.1 = left.1.saturating_add(text.len()).saturating_add(1);
                    }
                }
            }
        }
    }
    if depth >= 64 {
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

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]
mod tests {
    use super::*;

    fn s(text: &str) -> JValue {
        JValue::Str(text.to_owned())
    }

    #[test]
    fn a_value_within_its_cap_is_kept_as_given() {
        let mut k = Known::new(None);
        let calls = wtf16::parse(
            r#"[{"name":"read_project_file","args":"{\"file\":\"a.md\"}","result":"ok","status":"done"}]"#,
        )
        .unwrap();
        assert_eq!(k.field("toolCalls", calls.clone()), Some(calls));
        assert_eq!(k.field("content", s("hi")), Some(s("hi")));
        assert_eq!(k.report, KnownReport::default());
    }

    #[test]
    fn every_string_cap_at_its_limit_stays_and_one_over_is_cut() {
        for (key, shape) in [
            ("content", CONTENT),
            ("reasoning", REASONING),
            ("model", SMALL),
            ("failureAction", SMALL),
        ] {
            let mut k = Known::new(None);
            let at = s(&"x".repeat(shape.string_units));
            assert_eq!(k.field(key, at.clone()), Some(at), "{key}");
            let over = s(&"x".repeat(shape.string_units + 1));
            let got = k.field(key, over).unwrap();
            assert_eq!(
                got.as_str().map(wtf16::len),
                Some(shape.string_units),
                "{key}"
            );
            assert_eq!(k.report.cut, 1, "{key}");
        }
    }

    #[test]
    fn tool_calls_keep_their_first_512_and_long_args_are_cut() {
        let call = r#"{"name":"t","args":"{}","result":"r","status":"done"}"#;
        let list = |n: usize| wtf16::parse(&format!("[{}]", vec![call; n].join(","))).unwrap();
        let mut k = Known::new(None);
        assert_eq!(k.field("toolCalls", list(512)), Some(list(512)));
        assert_eq!(k.field("toolCalls", list(513)), Some(list(512)));
        let big = "a".repeat(TOOL_CALLS.string_units + 10);
        let one = wtf16::parse(&format!(r#"[{{"name":"write","args":"{big}"}}]"#)).unwrap();
        let got = k.field("toolCalls", one).unwrap();
        let JValue::Arr(items) = got else { panic!() };
        assert_eq!(
            items[0].get("args").as_str().map(wtf16::len),
            Some(TOOL_CALLS.string_units)
        );
        assert_eq!(k.report.cut, 2);
    }

    #[test]
    fn tool_calls_over_their_bytes_lose_calls_from_the_end() {
        // 64 calls of 200 Ki units each: every string within the cap, 12.5 MiB in all.
        let r = "r".repeat(200 * 1024);
        let call = format!(r#"{{"name":"t","result":"{r}"}}"#);
        let list = wtf16::parse(&format!("[{}]", vec![call; 64].join(","))).unwrap();
        let mut k = Known::new(None);
        let got = k.field("toolCalls", list).unwrap();
        assert!(size(&got) <= TOOL_CALLS.bytes);
        let JValue::Arr(items) = &got else { panic!() };
        assert_eq!(items.len(), TOOL_CALLS.bytes / (200 * 1024 + 24));
    }

    #[test]
    fn small_objects_nest_four_deep_and_an_oversize_one_is_dropped() {
        let mut k = Known::new(None);
        let ok = wtf16::parse(r#"{"a":{"b":{"c":{"d":1}}}}"#).unwrap();
        assert_eq!(k.field("stats", ok.clone()), Some(ok));
        let deep = wtf16::parse(r#"{"a":{"b":{"c":{"d":{"e":1}},"x":2}}}"#).unwrap();
        assert_eq!(
            wtf16::stringify(&k.field("stats", deep).unwrap()).unwrap(),
            r#"{"a":{"b":{"c":{},"x":2}}}"#
        );
        // 64 keys of 1,000 units: within the shape, over 16 KiB: an object goes as a whole.
        let fat = (0..64)
            .map(|i| format!(r#""k{i}":"{}""#, "z".repeat(1000)))
            .collect::<Vec<_>>()
            .join(",");
        let fat = wtf16::parse(&format!("{{{fat}}}")).unwrap();
        assert_eq!(k.field("coworkTask", fat), None);
        assert_eq!(k.report.dropped, 1);
        // A string escaped to six bytes a unit is cut on its bytes.
        let ctl = s(&"\u{1}".repeat(4000));
        let got = k.field("failure", ctl).unwrap();
        assert!(size(&got) <= SMALL.bytes);
        assert!(got.as_str().map(wtf16::len).unwrap() > 2000);
    }

    #[test]
    fn a_cut_value_is_not_cut_again() {
        let mut k = Known::new(None);
        let once = k
            .field("reasoning", s(&"\u{1}é".repeat(REASONING.string_units)))
            .unwrap();
        let mut again = Known::new(None);
        assert_eq!(again.field("reasoning", once.clone()), Some(once));
        assert_eq!(again.report, KnownReport::default());
    }

    #[test]
    fn a_stored_over_cap_value_is_kept_once() {
        let big = s(&"x".repeat(CONTENT.string_units + 5));
        let stored = vec![JValue::obj([("role", s("user")), ("content", big.clone())])];
        let mut k = Known::new(Some(&stored));
        assert_eq!(k.field("content", big.clone()), Some(big.clone()));
        // The same value a second time in the save is not covered.
        let second = k.field("content", big).unwrap();
        assert_eq!(second.as_str().map(wtf16::len), Some(CONTENT.string_units));
        assert_eq!(k.report.grandfathered, 1);
        assert_eq!(k.report.cut, 1);
    }

    fn entry(i: usize) -> JValue {
        JValue::obj([
            ("role", s("user")),
            ("content", s(&format!("{i:02}{}", "c".repeat(MIB)))),
        ])
    }

    /// Forty entries of about 1 MiB each: about 40 MiB, built once.
    fn forty() -> &'static Vec<JValue> {
        static CHAT: std::sync::OnceLock<Vec<JValue>> = std::sync::OnceLock::new();
        CHAT.get_or_init(|| (0..40).map(entry).collect())
    }

    #[test]
    fn the_chat_total_archives_the_oldest_and_keeps_the_newest() {
        let h = forty();
        let k = Known::new(None);
        let ChatCap::Archive { entries, bytes } = k.plan_chat(h) else {
            panic!("not archived")
        };
        // The plan only names them; nothing is dropped here.
        assert_eq!(h.len(), 40);
        let kept = h.get(entries..).unwrap();
        assert!(size(&JValue::Arr(kept.to_vec())) <= CHAT_MAX_BYTES);
        assert!(kept.len() >= 29);
        assert!(bytes > 9 * MIB);
        assert!(kept[kept.len() - 1]
            .get("content")
            .as_str()
            .unwrap()
            .starts_with("39"));
        // An over-total chat already on disk keeps its size: sent back, nothing goes.
        let k = Known::new(Some(h));
        assert_eq!(k.plan_chat(h), ChatCap::Fits);
        // One more turn on it archives the oldest instead of growing it.
        let mut more = h.clone();
        more.push(entry(40));
        assert!(matches!(
            k.plan_chat(&more),
            ChatCap::Archive { entries: 1, .. }
        ));
    }

    #[test]
    fn the_newest_entry_is_never_archived_and_alone_over_the_cap_is_too_long() {
        // An older small turn and a newest one over the whole cap on its own.
        let huge = JValue::obj([
            ("role", s("assistant")),
            ("content", s(&"h".repeat(CHAT_MAX_BYTES))),
        ]);
        let h = vec![
            JValue::obj([("role", s("user")), ("content", s("q"))]),
            huge,
        ];
        assert_eq!(Known::new(None).plan_chat(&h), ChatCap::TooLong);
        // Even against a stored chat: the plan never reaches the newest entry.
        let stored = vec![h[0].clone()];
        assert_eq!(Known::new(Some(&stored)).plan_chat(&h), ChatCap::TooLong);
        // Just under the cap on its own: everything older is archived, the newest stays.
        let mut fits = h.clone();
        fits[1] = JValue::obj([
            ("role", s("assistant")),
            ("content", s(&"h".repeat(CHAT_MAX_BYTES - 64))),
        ]);
        assert_eq!(
            Known::new(None).plan_chat(&fits),
            ChatCap::Archive {
                entries: 1,
                bytes: size(&h[0]) + 1
            }
        );
    }

    /// A stored list of 600 tool calls (over the 512 cap), each call a little different.
    fn calls(n: usize, status: impl Fn(usize) -> &'static str) -> JValue {
        let list = (0..n)
            .map(|i| {
                format!(
                    r#"{{"name":"t{i}","args":"{{}}","result":"r","status":"{}"}}"#,
                    status(i)
                )
            })
            .collect::<Vec<_>>()
            .join(",");
        wtf16::parse(&format!("[{list}]")).unwrap()
    }

    #[test]
    fn an_over_cap_list_is_kept_item_by_item_when_one_item_changes() {
        let old = calls(600, |_| "running");
        let stored = vec![JValue::obj([
            ("role", s("assistant")),
            ("toolCalls", old.clone()),
        ])];
        // Call 7 finishes: every other call is kept as stored, and the changed one is kept too.
        let changed = calls(600, |i| if i == 7 { "done" } else { "running" });
        let mut k = Known::new(Some(&stored));
        let got = k.field("toolCalls", changed.clone()).unwrap();
        assert_eq!(got, changed);
        assert_eq!(k.report.grandfathered, 1);
        assert_eq!(k.report.cut, 0);
        assert!(!k.cut_here);
        // It may change, not grow: 600 stored calls sent back with 100 new ones keep the 600.
        let mut k = Known::new(Some(&stored));
        let JValue::Arr(mut grown) = old.clone() else {
            panic!()
        };
        let JValue::Arr(extra) = calls(100, |_| "new") else {
            panic!()
        };
        grown.extend(extra);
        let got = k.field("toolCalls", JValue::Arr(grown)).unwrap();
        assert_eq!(got, old);
        assert_eq!(k.report.cut, 1);
        assert!(k.cut_here);
        // A changed call is cut to the item caps; the stored ones stay as stored.
        let mut k = Known::new(Some(&stored));
        let JValue::Arr(mut items) = old.clone() else {
            panic!()
        };
        items[3] = wtf16::parse(&format!(
            r#"{{"name":"w","args":"{}"}}"#,
            "a".repeat(TOOL_CALLS.string_units + 9)
        ))
        .unwrap();
        let JValue::Arr(got) = k.field("toolCalls", JValue::Arr(items)).unwrap() else {
            panic!()
        };
        assert_eq!(got.len(), 600);
        assert_eq!(
            got[3].get("args").as_str().map(wtf16::len),
            Some(TOOL_CALLS.string_units)
        );
        let JValue::Arr(was) = &old else { panic!() };
        assert_eq!(got[4], was[4]);
        assert!(k.cut_here);
        // With nothing stored the same list is cut as a whole, to its first 512.
        let mut k = Known::new(None);
        let JValue::Arr(got) = k.field("toolCalls", changed).unwrap() else {
            panic!()
        };
        assert_eq!(got.len(), 512);
    }
}
