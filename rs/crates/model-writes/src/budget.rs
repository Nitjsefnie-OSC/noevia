//! `PUT /api/models/inference-budget` (`routes/models.cjs`, `inference-budget.cjs`): an
//! administrator saves the inference memory budget, from 2 GiB up (no cap from this host's RAM:
//! the models may run on another machine; owner 2026-12-01), in steps of 0.1. The caller writes the settings row and the audit record when [`Put::save`] says
//! so. Core enforces the saved figure only if it reads the row on every use (noevia-core
//! `inference-budget.cjs` from track R11 on); an older core reads it once at its start and keeps
//! enforcing the figure it read, so the caller's switch must be paired with such a core.

use crate::body;
use crate::round1;
use chat_turn::js;
use js_json::JValue;

/// The settings row's key.
pub const KEY: &str = "inference:memory-budget";
/// The audit action.
pub const AUDIT: &str = "inference.budget";
const DEFAULT_BUDGET_GIB: f64 = 16.0;
const MIN_BUDGET_GIB: f64 = 2.0;
/// The upper bound: a sanity limit only, not the host's RAM (owner 2026-12-01: no forced RAM limit).
const MAX_BUDGET_GIB: f64 = 1_000_000.0;
const KIB_PER_GIB: f64 = 1_048_576.0;

/// JavaScript's `\s`.
fn js_space(c: char) -> bool {
    js::is_js_space(c)
}

/// `hostRamGib(readMeminfo)`: `/^MemTotal:\s+(\d+)\s*kB/m` on the text, in GiB to one decimal;
/// `None` when the text cannot be read (`Err`), has no such line, or names no memory.
pub fn host_ram_gib(meminfo: Result<&str, ()>) -> Option<f64> {
    let text = meminfo.ok()?;
    let mut starts = vec![0usize];
    starts.extend(
        text.char_indices()
            .filter(|(_, c)| matches!(c, '\n' | '\r' | '\u{2028}' | '\u{2029}'))
            .map(|(i, c)| i + c.len_utf8()),
    );
    for at in starts {
        let Some(rest) = text.get(at..).and_then(|r| r.strip_prefix("MemTotal:")) else {
            continue;
        };
        let after_space = rest.trim_start_matches(js_space);
        if after_space.len() == rest.len() {
            continue;
        }
        let digits_end = after_space
            .find(|c: char| !c.is_ascii_digit())
            .unwrap_or(after_space.len());
        let Some(digits) = after_space.get(..digits_end).filter(|d| !d.is_empty()) else {
            continue;
        };
        let tail = after_space.get(digits_end..).unwrap_or("");
        if !tail.trim_start_matches(js_space).starts_with("kB") {
            continue;
        }
        let kib: f64 = digits.parse().unwrap_or(f64::NAN);
        return (kib > 0.0).then(|| round1(kib / KIB_PER_GIB));
    }
    None
}

/// `range()`: what may be saved on this host.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Range {
    pub min_gib: f64,
    pub max_gib: f64,
    pub host_ram_gib: Option<f64>,
}

/// `range()`: the host's RAM is reported (`hostRamGib`) but no longer bounds the setting; the
/// models may run on another machine with more memory.
pub fn range(host_ram_gib: Option<f64>) -> Range {
    Range {
        min_gib: MIN_BUDGET_GIB,
        max_gib: MAX_BUDGET_GIB,
        host_ram_gib,
    }
}

/// `positive(env.INFERENCE_MEMORY_BUDGET_GIB, DEFAULT_BUDGET_GIB)`.
pub fn default_gib(env: Option<&str>) -> f64 {
    let n = env.map_or(f64::NAN, js::string_to_number);
    if n.is_finite() && n > 0.0 {
        n
    } else {
        DEFAULT_BUDGET_GIB
    }
}

/// `save(value)`'s check: the figure, or the 400's body.
pub fn validate(value: &JValue, r: &Range) -> Result<f64, JValue> {
    let n = value.get("budgetGib").as_num().unwrap_or(f64::NAN);
    if !n.is_finite() || round1(n) != n || n < r.min_gib || n > r.max_gib {
        return Err(JValue::obj([
            (
                "error",
                JValue::Str(format!(
                    "Enter a budget from {} to {} GiB, in steps of 0.1.",
                    js_json::number_to_string(r.min_gib),
                    js_json::number_to_string(r.max_gib)
                )),
            ),
            ("errorId", JValue::from("invalidBudget")),
            ("minGib", JValue::Num(r.min_gib)),
            ("maxGib", JValue::Num(r.max_gib)),
        ]));
    }
    Ok(n)
}

/// `get()` right after a save of `n` (in range, so not limited).
pub fn saved(n: f64, default_gib: f64, r: &Range) -> JValue {
    JValue::obj([
        ("budgetGib", JValue::Num(n)),
        ("source", JValue::from("admin")),
        ("defaultGib", JValue::Num(default_gib)),
        ("minGib", JValue::Num(r.min_gib)),
        ("maxGib", JValue::Num(r.max_gib)),
        (
            "hostRamGib",
            r.host_ram_gib.map_or(JValue::Null, JValue::Num),
        ),
        ("limited", JValue::Bool(false)),
    ])
}

/// The settings row's text for `n` (`JSON.stringify({ budgetGib: n })`).
pub fn row(n: f64) -> String {
    format!(r#"{{"budgetGib":{}}}"#, js_json::number_to_string(n))
}

/// The audit record's detail.
pub fn audit_detail(n: f64) -> JValue {
    JValue::obj([("budgetGib", JValue::Num(n))])
}

/// What one PUT answers.
#[derive(Debug, Clone, PartialEq)]
pub struct Put {
    pub status: u16,
    pub body: JValue,
    /// `Cache-Control: no-store` (every answer past the administrator check).
    pub no_store: bool,
    /// The figure to write (the row and the audit record) before answering.
    pub save: Option<f64>,
    /// `save` is an Automatic row (`{"mode":"auto","budgetGib":n}`), not an admin number.
    pub auto: bool,
}

/// One `PUT /api/models/inference-budget`: `body` is the request body (`None`: over the limit),
/// `default_gib` the deployment's figure, `host_ram_gib` this host's RAM. `None`: a body the port
/// cannot hold ([`body::Read::Unsupported`]), which goes to core unchanged.
pub fn put(
    admin: bool,
    body: Option<&[u8]>,
    default_gib: f64,
    host_ram_gib: Option<f64>,
) -> Option<Put> {
    if !admin {
        return Some(Put {
            status: 403,
            body: body::administrator_required(),
            no_store: false,
            save: None,
            auto: false,
        });
    }
    let answer = |status, body, save| Put {
        status,
        body,
        no_store: true,
        save,
        auto: false,
    };
    let value = match body::read_json(body) {
        body::Read::Value(v) => v,
        body::Read::Invalid => return Some(answer(400, body::invalid_json(), None)),
        body::Read::Unsupported => return None,
    };
    let r = range(host_ram_gib);
    Some(match validate(&value, &r) {
        Ok(n) => answer(200, saved(n, default_gib, &r), Some(n)),
        Err(refusal) => answer(400, refusal, None),
    })
}

/// `get()` right after the switch to Automatic saved `n`: the figure Auto holds, from the
/// deployment's side of the answer (`source` keeps its two old values).
pub fn saved_auto(n: f64, default_gib: f64, r: &Range) -> JValue {
    let mut body = saved(n, default_gib, r);
    if let JValue::Obj(items) = &mut body {
        for (k, v) in items.iter_mut() {
            if k == "source" {
                *v = JValue::from("deployment");
            }
        }
    }
    body
}

/// One `PUT /api/models/inference-budget` `{"mode":"auto"}` while Auto is switched on: an
/// administrator hands the figure back to Auto. `auto_gib` rides in the row so a reader that does
/// not know Auto still reads a number: the figure Auto holds now, or when Auto cannot be read the
/// figure enforced now (the deployment's when the caller has neither). `None`: not this request (anything else, including a non-admin
/// and a body the port cannot hold, is [`put`]'s).
pub fn put_auto(
    admin: bool,
    body: Option<&[u8]>,
    default_gib: f64,
    host_ram_gib: Option<f64>,
    auto_gib: Option<f64>,
) -> Option<Put> {
    if !admin {
        return None;
    }
    let body::Read::Value(value) = body::read_json(body) else {
        return None;
    };
    if !crate::budget_auto::is_auto_request(&value) {
        return None;
    }
    let r = range(host_ram_gib);
    let n = r
        .max_gib
        .min(r.min_gib.max(auto_gib.unwrap_or(default_gib)));
    Some(Put {
        status: 200,
        body: saved_auto(n, default_gib, &r),
        no_store: true,
        save: Some(n),
        auto: true,
    })
}

// ── `get()`: the figure core enforces, read from the settings row ─────────────────────────────

/// What `store.get(KEY)` gave (features.cjs `settingsStore`: `SELECT value FROM settings WHERE
/// key=?` through better-sqlite3, then `?.value`), by SQLite storage class.
#[derive(Debug, Clone, PartialEq)]
pub enum Stored {
    /// No row (`undefined`).
    Missing,
    /// A NULL value.
    Null,
    /// An INTEGER (a JS number).
    Integer(i64),
    /// A REAL (a JS number).
    Real(f64),
    /// TEXT, as its bytes (better-sqlite3 decodes UTF-8, a bad sequence as U+FFFD).
    Text(Vec<u8>),
    /// A BLOB (a `Buffer`; `JSON.parse` reads it as `String(buffer)`, UTF-8).
    Blob(Vec<u8>),
    /// The read threw (the database could not be opened or read).
    Failed,
}

/// What `Number(JSON.parse(store.get(KEY) || 'null')?.budgetGib)` came to.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Parsed {
    /// It ran: the number (often NaN).
    Number(f64),
    /// It threw (the read, `JSON.parse`, or a `Number()` of an object with its own `toString`).
    Threw,
    /// `JSON.parse` reads the text but this port cannot hold it ([`js_json::wtf16::Refusal::Unsupported`]:
    /// a number outside the `f64` range, very deep nesting, U+10F800..U+10FFFF). The caller has no figure.
    Unsupported,
}

/// `Number(value)` over a parsed JSON value, `Err` where it throws (ToPrimitive of an object
/// whose own `toString` is not callable).
pub fn js_number(v: &JValue) -> Result<f64, js_json::CoerceError> {
    Ok(match v {
        JValue::Undefined => f64::NAN,
        JValue::Null => 0.0,
        JValue::Bool(b) => f64::from(u8::from(*b)),
        JValue::Num(n) => *n,
        JValue::Str(s) => js::string_to_number(s),
        // ToPrimitive, then StringToNumber: `Number([])` is 0, `Number([null])` 0, `Number([[5]])` 5,
        // `Number([1, 2])` NaN, `Number({})` NaN.
        JValue::Arr(_) | JValue::Obj(_) => js::string_to_number(&js_json::to_js_string(v)?),
    })
}

/// `JSON.parse(text)?.budgetGib` then `Number()`.
fn number_of_text(text: &str) -> Parsed {
    match js_json::wtf16::parse(text) {
        Ok(v) => match js_number(v.get("budgetGib")) {
            Ok(n) => Parsed::Number(n),
            Err(_) => Parsed::Threw,
        },
        Err(js_json::wtf16::Refusal::Unsupported) => Parsed::Unsupported,
        Err(_) => Parsed::Threw,
    }
}

/// `Number(JSON.parse(store.get(KEY) || 'null')?.budgetGib)`.
pub fn parse_stored(stored: &Stored) -> Parsed {
    match stored {
        Stored::Failed => Parsed::Threw,
        // `undefined || 'null'`, `null || 'null'`.
        Stored::Missing | Stored::Null => Parsed::Number(f64::NAN),
        // A non-zero number is `JSON.parse(String(n))`, a number again, whose `.budgetGib` is
        // `undefined`; 0 is falsy (`'null'`). Either way NaN.
        Stored::Integer(_) | Stored::Real(_) => Parsed::Number(f64::NAN),
        // '' is falsy: `JSON.parse('null')`.
        Stored::Text(bytes) if bytes.is_empty() => Parsed::Number(f64::NAN),
        // A Buffer is truthy even when empty (`JSON.parse('')` throws).
        Stored::Text(bytes) | Stored::Blob(bytes) => {
            number_of_text(&String::from_utf8_lossy(bytes))
        }
    }
}

/// `createInferenceBudget`'s memory between reads: `lastKnown` and `unreadableLogged`, and whether
/// the row `lastKnown` comes from was Automatic (core does not know Auto).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Memory {
    pub last_known: Option<f64>,
    pub last_known_auto: bool,
    pub unreadable_logged: bool,
}

/// One `savedGib(when)`.
#[derive(Debug, Clone, PartialEq)]
pub enum Saved {
    /// The figure (`lastKnown` after the read) and the line Node logs, if it logs one.
    Figure(Option<f64>, Option<String>),
    /// [`Parsed::Unsupported`]: no figure; the memory is left as it was.
    Unsupported,
}

impl Memory {
    /// `savedGib(when)` over what the store gave. `when` is `' at startup'` for the read
    /// `createInferenceBudget` makes, `''` for every other.
    pub fn saved_gib(&mut self, stored: &Stored, when: &str) -> Saved {
        match parse_stored(stored) {
            Parsed::Number(v) => {
                // `lastKnown = v > 0 ? v : null` (NaN > 0 is false; Infinity is kept).
                self.last_known = (v > 0.0).then_some(v);
                self.last_known_auto = crate::budget_auto::stored_is_auto(stored);
                self.unreadable_logged = false;
                Saved::Figure(self.last_known, None)
            }
            Parsed::Threw => {
                let mut line = None;
                if !self.unreadable_logged {
                    self.unreadable_logged = true;
                    line = Some(format!(
                        "[inference-budget] saved budget could not be read{when}; using {}.",
                        if self.last_known.is_none() {
                            "deployment limit"
                        } else {
                            "the last known figure"
                        }
                    ));
                }
                Saved::Figure(self.last_known, line)
            }
            Parsed::Unsupported => Saved::Unsupported,
        }
    }
}

/// `get()`'s answer.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Figure {
    pub budget_gib: f64,
    /// `source`: `'admin'` when a figure is saved, else `'deployment'`.
    pub admin: bool,
    pub default_gib: f64,
    pub range: Range,
    pub limited: bool,
}

/// `get()` once `savedGib()` gave `saved`: the saved figure, else the deployment's, held to
/// the host's range ("a host with less RAM than when the figure was saved still gets a budget
/// it can hold").
pub fn figure(saved: Option<f64>, default_gib: f64, r: Range) -> Figure {
    let raw = saved.unwrap_or(default_gib);
    // `Math.min(r.maxGib, Math.max(r.minGib, raw))`; `raw` is never NaN.
    let budget_gib = r.max_gib.min(r.min_gib.max(raw));
    Figure {
        budget_gib,
        admin: saved.is_some(),
        default_gib,
        range: r,
        // `budgetGib !== raw`.
        limited: budget_gib != raw,
    }
}

impl Figure {
    /// The object `get()` returns, in its key order.
    pub fn to_json(&self) -> JValue {
        JValue::obj([
            ("budgetGib", JValue::Num(self.budget_gib)),
            (
                "source",
                JValue::from(if self.admin { "admin" } else { "deployment" }),
            ),
            ("defaultGib", JValue::Num(self.default_gib)),
            ("minGib", JValue::Num(self.range.min_gib)),
            ("maxGib", JValue::Num(self.range.max_gib)),
            (
                "hostRamGib",
                self.range.host_ram_gib.map_or(JValue::Null, JValue::Num),
            ),
            ("limited", JValue::Bool(self.limited)),
        ])
    }
}
