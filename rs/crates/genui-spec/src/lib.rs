//! The chat card format (`render_ui`), format 1, on the server. A card is data only: no HTML, no links, no images, hard
//! size caps, unknown keys refused. It can ask the person something; it can never allow a tool (that is only ever a tool
//! approval card).
//!
//! - [`validate`]: the checks on the raw text a model sends, in the order of the shared rule book
//!   (`web/tests/fixtures/genui/spec-v1/README.md`). The web client's `schema.ts` gives the same verdict, code and path;
//!   the shared fixtures pin both.
//! - [`fallback`]: the plain text an older client, a switched-off client or a saved chat shows. Only the server writes it.
//! - [`check_answer`] and [`readable_answer`]: a person's answer against the stored card, and the words the model reads.
//! - [`tool_definition`]: the tool the model is offered, made from the same limits.
//!
//! Pure: no I/O, no logging. A [`Refusal`] holds a code and a structural path, never a value from the card.

mod answer;
mod fallback;
mod scan;
mod tool;
mod words;

pub use answer::{check_answer, readable_answer, Answer};
pub use fallback::fallback;
pub use tool::tool_definition;

use js_json::JValue;
use scan::{scan, Scan};
use words::{mixed_script, Patterns, Words, PATTERNS, WORDS};

pub const VERSION: u32 = 1;

pub mod limits {
    pub const BYTES: usize = 16_384;
    pub const DEPTH: usize = 32;
    pub const NODES: usize = 6;
    pub const STRING: usize = 500;
    pub const FALLBACK: usize = 4_000;
    pub const OPTIONS: usize = 8;
    /// A person's own answer in "Something else".
    pub const OTHER: usize = 200;
    pub const SELECT_OPTIONS: usize = 12;
    pub const LABEL: usize = 80;
    pub const BUTTON: usize = 30;
    pub const CONFIRM_ROWS: usize = 8;
    pub const KV_ROWS: usize = 16;
    pub const FIELDS: usize = 8;
    pub const TEXT: usize = 200;
    pub const LONGTEXT: usize = 2_000;
    pub const PLACEHOLDER: usize = 100;
    pub const COLUMNS: usize = 6;
    pub const TABLE_ROWS: usize = 30;
    pub const POINTS: usize = 40;
    pub const UNIT: usize = 20;
    pub const STEPS: usize = 12;
    pub const ITEMS: usize = 30;
    pub const DIAGRAM_NODES: usize = 20;
    pub const DIAGRAM_EDGES: usize = 40;
    pub const EDGE_LABEL: usize = 30;
    /// A text with a cap of this or less (a label, key, button, unit or hint) holds no line feed.
    pub const ONE_LINE: usize = 100;
    pub const MARKS: usize = 4;
    pub const NUMBER: f64 = 1e15;
}
use limits as L;

macro_rules! codes {
    ($($name:ident = $text:literal),+ $(,)?) => {
        /// Why a card was refused. The words are shared with the web validator and the fixtures.
        #[derive(Clone, Copy, Debug, Eq, PartialEq)]
        pub enum Code { $($name),+ }
        impl Code {
            pub fn as_str(self) -> &'static str { match self { $(Self::$name => $text),+ } }
        }
    };
}
codes! {
    NotObject = "not_object", UnknownKey = "unknown_key", MissingKey = "missing_key", BadType = "bad_type",
    BadVersion = "bad_version", RootOrNodes = "root_or_nodes", UnknownComponent = "unknown_component",
    ExperimentalComponent = "experimental_component", TooManyNodes = "too_many_nodes", TooLarge = "too_large",
    StringTooLong = "string_too_long", EmptyString = "empty_string", HtmlMarkup = "html_markup",
    HiddenCharacter = "hidden_character", MixedScript = "mixed_script", BadId = "bad_id", DuplicateId = "duplicate_id",
    ListTooLong = "list_too_long", ListTooShort = "list_too_short", BadNumber = "bad_number", BadEnum = "bad_enum",
    SecretLabel = "secret_label", RoleWord = "role_word", BadFieldOptions = "bad_field_options",
    BadFieldRange = "bad_field_range", RowWidth = "row_width", DuplicateKey = "duplicate_key", BadJson = "bad_json",
    TooManyMarks = "too_many_marks", NumberOutOfRange = "number_out_of_range", TooDeep = "too_deep",
    BadRecommended = "bad_recommended", UnknownReference = "unknown_reference",
}

/// A refused card: what rule, and where. Safe to log and to send back to the model.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Refusal {
    pub code: Code,
    pub path: String,
}

type Check<T> = Result<T, Refusal>;

fn refuse<T>(code: Code, path: impl Into<String>) -> Check<T> {
    Err(Refusal {
        code,
        path: path.into(),
    })
}

/// A card that passed every check. A `fallback` in the input is checked and then left out: the server writes its own.
#[derive(Clone, Debug, PartialEq)]
pub struct Spec {
    nodes: Vec<JValue>,
    /// Given as one `root`. Kept in that form, so a card at the size limit does not grow past it when it is stored.
    root: bool,
}

impl Spec {
    pub fn nodes(&self) -> &[JValue] {
        &self.nodes
    }

    /// The card as it is sent and stored: the form it was given in, without any `fallback`.
    pub fn to_value(&self) -> JValue {
        let v = ("v", JValue::Num(f64::from(VERSION)));
        match self.nodes.first() {
            Some(only) if self.root => JValue::obj([v, ("root", only.clone())]),
            _ => JValue::obj([v, ("nodes", JValue::Arr(self.nodes.clone()))]),
        }
    }

    /// The node types, for logs and counts (never the content).
    pub fn types(&self) -> Vec<&str> {
        self.nodes
            .iter()
            .filter_map(|n| n.get("type").as_str())
            .collect()
    }
}

const TYPES: [&str; 9] = [
    "choices",
    "confirm",
    "form",
    "table",
    "chart",
    "progress",
    "keyvalue",
    "checklist",
    "diagram",
];
const EXPERIMENTAL: [&str; 3] = ["code", "diff", "explainer"];

/// Checks a card given as JSON text. Every check of the web validator, in the same order.
pub fn validate(text: &str) -> Check<Spec> {
    if text.len() > L::BYTES {
        return refuse(Code::TooLarge, "spec");
    }
    let Ok(value) = js_json::parse(text) else {
        // A reader that gives up on deep nesting refuses; name the real reason where the scan can still see it.
        return match scan(text, L::DEPTH) {
            Scan::TooDeep if nested_only(text) => refuse(Code::TooDeep, "spec"),
            _ => refuse(Code::BadJson, "spec"),
        };
    };
    match scan(text, L::DEPTH) {
        Scan::Ok => {}
        Scan::TooDeep => return refuse(Code::TooDeep, "spec"),
        Scan::Duplicate(path) => return refuse(Code::DuplicateKey, path),
        Scan::Unreadable => return refuse(Code::BadJson, "spec"),
    }
    let (Some(words), Some(patterns)) = (WORDS.as_ref(), PATTERNS.as_ref()) else {
        return refuse(Code::BadType, "spec");
    };
    Checker { words, patterns }.card(&value)
}

/// Whether text a reader refused is well formed apart from its depth: its brackets close in order.
fn nested_only(text: &str) -> bool {
    let mut open = Vec::new();
    let mut quoted = false;
    let mut escaped = false;
    for c in text.bytes() {
        if quoted {
            match c {
                _ if escaped => escaped = false,
                b'\\' => escaped = true,
                b'"' => quoted = false,
                _ => {}
            }
            continue;
        }
        match c {
            b'"' => quoted = true,
            b'{' | b'[' => open.push(c),
            b'}' if open.pop() != Some(b'{') => return false,
            b']' if open.pop() != Some(b'[') => return false,
            _ => {}
        }
    }
    open.is_empty() && !quoted
}

#[derive(Clone, Copy, Default)]
struct Text {
    cap: Option<usize>,
    /// A blank string is fine (table cells, row values).
    empty: bool,
    /// A title, prompt or question: may not start with a role word.
    title: bool,
    /// A button label: may not hold an approval word.
    button: bool,
    /// A form field's label or hint, or a form's title: may not name a secret.
    secret: bool,
}

impl Text {
    fn cap(cap: usize) -> Self {
        Self {
            cap: Some(cap),
            ..Self::default()
        }
    }
}

struct Checker<'a> {
    words: &'a Words,
    patterns: &'a Patterns,
}

/// An object with only known keys and every required one.
fn rec<'v>(v: &'v JValue, path: &str, required: &[&str], optional: &[&str]) -> Check<&'v JValue> {
    let JValue::Obj(items) = v else {
        return refuse(Code::NotObject, path);
    };
    if items
        .iter()
        .any(|(k, _)| !required.contains(&k.as_str()) && !optional.contains(&k.as_str()))
    {
        return refuse(Code::UnknownKey, path);
    }
    if required.iter().any(|k| *v.get(k) == JValue::Undefined) {
        return refuse(Code::MissingKey, path);
    }
    Ok(v)
}

fn given<'v>(o: &'v JValue, key: &str) -> Option<&'v JValue> {
    Some(o.get(key)).filter(|v| **v != JValue::Undefined)
}

fn list<'v>(
    v: &'v JValue,
    path: &str,
    max: usize,
    min: usize,
    too_many: Code,
) -> Check<&'v [JValue]> {
    let JValue::Arr(items) = v else {
        return refuse(Code::BadType, path);
    };
    if items.len() > max {
        return refuse(too_many, path);
    }
    if items.len() < min {
        return refuse(Code::ListTooShort, path);
    }
    Ok(items)
}

fn number(v: &JValue, path: &str) -> Check<f64> {
    match v.as_num().filter(|n| n.is_finite()) {
        None => refuse(Code::BadNumber, path),
        Some(n) if n.abs() > L::NUMBER => refuse(Code::NumberOutOfRange, path),
        Some(n) => Ok(n),
    }
}

fn one_of<'v>(v: &'v JValue, path: &str, allowed: &[&str]) -> Check<&'v str> {
    v.as_str()
        .filter(|s| allowed.contains(s))
        .map_or_else(|| refuse(Code::BadEnum, path), Ok)
}

/// An optional `true`/`false`; missing is `false`.
fn flag(o: &JValue, path: &str, key: &str) -> Check<bool> {
    given(o, key).map_or(Ok(false), |v| {
        v.as_bool()
            .map_or_else(|| refuse(Code::BadType, format!("{path}.{key}")), Ok)
    })
}

fn unique(ids: &[&str], path: &str) -> Check<()> {
    let mut seen = std::collections::HashSet::new();
    if ids.iter().all(|id| seen.insert(*id)) {
        Ok(())
    } else {
        refuse(Code::DuplicateId, path)
    }
}

impl Checker<'_> {
    fn text(&self, v: &JValue, path: &str, o: Text) -> Check<()> {
        let Some(s) = v.as_str() else {
            return refuse(Code::BadType, path);
        };
        let (w, p) = (self.words, self.patterns);
        let cap = o.cap.unwrap_or(L::STRING);
        let code = if s.chars().count() > cap {
            Code::StringTooLong
        } else if w.hidden(s) || (cap <= L::ONE_LINE && s.contains('\n')) {
            Code::HiddenCharacter
        } else if Patterns::too_many_marks(s, L::MARKS) {
            Code::TooManyMarks
        } else if !o.empty && !p.shows_something(s) {
            Code::EmptyString
        } else if p.has_markup(s) {
            Code::HtmlMarkup
        } else if mixed_script(s) {
            Code::MixedScript
        } else if o.secret && w.names_a_secret(p, s) {
            Code::SecretLabel
        } else if (o.title && w.reads_like_a_role(p, s))
            || (o.button && w.reads_like_an_approval(p, s))
        {
            Code::RoleWord
        } else {
            return Ok(());
        };
        refuse(code, path)
    }

    /// An optional text under `key`.
    fn maybe(&self, o: &JValue, path: &str, key: &str, how: Text) -> Check<()> {
        given(o, key).map_or(Ok(()), |v| self.text(v, &format!("{path}.{key}"), how))
    }

    fn title(&self, o: &JValue, path: &str, secret: bool) -> Check<()> {
        self.maybe(
            o,
            path,
            "title",
            Text {
                title: true,
                secret,
                ..Text::default()
            },
        )
    }

    fn button(&self, o: &JValue, path: &str, key: &str) -> Check<()> {
        self.maybe(
            o,
            path,
            key,
            Text {
                button: true,
                ..Text::cap(L::BUTTON)
            },
        )
    }

    fn id<'v>(&self, v: &'v JValue, path: &str) -> Check<&'v str> {
        let ok = |s: &&str| {
            (1..=64).contains(&s.len())
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_.:-".contains(&b))
                && !self.words.reserved(s)
        };
        v.as_str()
            .filter(ok)
            .map_or_else(|| refuse(Code::BadId, path), Ok)
    }

    /// `choice` is the mode of a `choices` part, whose options may be recommended; a select's may not.
    fn options(&self, v: &JValue, path: &str, max: usize, choice: Option<&str>) -> Check<()> {
        let mut ids = Vec::new();
        let mut recommended = Vec::new();
        let optional: &[&str] = if choice.is_some() {
            &["description", "recommended"]
        } else {
            &["description"]
        };
        for (i, x) in list(v, path, max, 2, Code::ListTooLong)?.iter().enumerate() {
            let at = format!("{path}[{i}]");
            let o = rec(x, &at, &["id", "label"], optional)?;
            ids.push(self.id(o.get("id"), &format!("{at}.id"))?);
            self.text(o.get("label"), &format!("{at}.label"), Text::cap(L::LABEL))?;
            self.maybe(o, &at, "description", Text::default())?;
            if flag(o, &at, "recommended")? {
                recommended.push(format!("{at}.recommended"));
            }
        }
        unique(&ids, path)?;
        let allowed = usize::from(choice == Some("single"));
        match recommended.into_iter().nth(allowed) {
            Some(at) => refuse(Code::BadRecommended, at),
            None => Ok(()),
        }
    }

    fn pairs(&self, v: &JValue, path: &str, max: usize) -> Check<()> {
        for (i, x) in list(v, path, max, 1, Code::ListTooLong)?.iter().enumerate() {
            let at = format!("{path}[{i}]");
            let o = rec(x, &at, &["key", "value"], &[])?;
            self.text(o.get("key"), &format!("{at}.key"), Text::cap(L::LABEL))?;
            self.text(
                o.get("value"),
                &format!("{at}.value"),
                Text {
                    empty: true,
                    ..Text::default()
                },
            )?;
        }
        Ok(())
    }

    fn card(&self, v: &JValue) -> Check<Spec> {
        if !v.is_object() {
            return refuse(Code::NotObject, "spec");
        }
        if js_json::stringify(v).is_none_or(|s| s.len() > L::BYTES) {
            return refuse(Code::TooLarge, "spec");
        }
        let o = rec(v, "spec", &["v"], &["root", "nodes", "fallback"])?;
        if o.get("v").as_num() != Some(f64::from(VERSION)) {
            return refuse(Code::BadVersion, "spec.v");
        }
        let nodes: Vec<(&JValue, String)> = match (given(o, "root"), given(o, "nodes")) {
            (Some(root), None) => vec![(root, "spec.root".to_owned())],
            (None, Some(nodes)) => list(nodes, "spec.nodes", L::NODES, 1, Code::TooManyNodes)?
                .iter()
                .enumerate()
                .map(|(i, n)| (n, format!("spec.nodes[{i}]")))
                .collect(),
            _ => return refuse(Code::RootOrNodes, "spec"),
        };
        let mut ids = Vec::new();
        for (n, path) in &nodes {
            ids.extend(self.node(n, path)?);
        }
        unique(&ids, "spec")?;
        self.maybe(o, "spec", "fallback", Text::cap(L::FALLBACK))?;
        Ok(Spec {
            nodes: nodes.into_iter().map(|(n, _)| n.clone()).collect(),
            root: given(o, "root").is_some(),
        })
    }

    /// Checks one part and gives back its id, when its type has one.
    fn node<'v>(&self, v: &'v JValue, path: &str) -> Check<Option<&'v str>> {
        if !v.is_object() {
            return refuse(Code::NotObject, path);
        }
        let kind = v.get("type").as_str().unwrap_or_default();
        if EXPERIMENTAL.contains(&kind) {
            return refuse(Code::ExperimentalComponent, format!("{path}.type"));
        }
        if !TYPES.contains(&kind) {
            return refuse(Code::UnknownComponent, format!("{path}.type"));
        }
        let at = |key: &str| format!("{path}.{key}");
        match kind {
            "choices" => {
                let o = rec(
                    v,
                    path,
                    &["type", "id", "mode", "options"],
                    &["prompt", "submitLabel", "other"],
                )?;
                let id = self.id(o.get("id"), &at("id"))?;
                let mode = one_of(o.get("mode"), &at("mode"), &["single", "multi"])?;
                self.options(o.get("options"), &at("options"), L::OPTIONS, Some(mode))?;
                self.maybe(
                    o,
                    path,
                    "prompt",
                    Text {
                        title: true,
                        ..Text::default()
                    },
                )?;
                self.button(o, path, "submitLabel")?;
                flag(o, path, "other")?;
                Ok(Some(id))
            }
            "confirm" => {
                let o = rec(
                    v,
                    path,
                    &["type", "id", "question"],
                    &["rows", "yesLabel", "noLabel"],
                )?;
                let id = self.id(o.get("id"), &at("id"))?;
                self.text(
                    o.get("question"),
                    &at("question"),
                    Text {
                        title: true,
                        ..Text::default()
                    },
                )?;
                if let Some(rows) = given(o, "rows") {
                    self.pairs(rows, &at("rows"), L::CONFIRM_ROWS)?;
                }
                self.button(o, path, "yesLabel")?;
                self.button(o, path, "noLabel")?;
                Ok(Some(id))
            }
            "form" => {
                let o = rec(
                    v,
                    path,
                    &["type", "id", "fields"],
                    &["title", "submitLabel"],
                )?;
                let fields = at("fields");
                let mut ids = Vec::new();
                for (i, f) in list(o.get("fields"), &fields, L::FIELDS, 1, Code::ListTooLong)?
                    .iter()
                    .enumerate()
                {
                    ids.push(self.field(f, &format!("{fields}[{i}]"))?);
                }
                unique(&ids, &fields)?;
                let id = self.id(o.get("id"), &at("id"))?;
                self.title(o, path, true)?;
                self.button(o, path, "submitLabel")?;
                Ok(Some(id))
            }
            "table" => {
                let o = rec(v, path, &["type", "columns", "rows"], &["title"])?;
                let columns_at = at("columns");
                let columns = list(
                    o.get("columns"),
                    &columns_at,
                    L::COLUMNS,
                    1,
                    Code::ListTooLong,
                )?;
                let mut ids = Vec::new();
                for (i, x) in columns.iter().enumerate() {
                    let here = format!("{columns_at}[{i}]");
                    let c = rec(x, &here, &["id", "label"], &["align"])?;
                    ids.push(self.id(c.get("id"), &format!("{here}.id"))?);
                    self.text(
                        c.get("label"),
                        &format!("{here}.label"),
                        Text::cap(L::LABEL),
                    )?;
                    if let Some(align) = given(c, "align") {
                        one_of(
                            align,
                            &format!("{here}.align"),
                            &["left", "right", "center"],
                        )?;
                    }
                }
                unique(&ids, &columns_at)?;
                let rows_at = at("rows");
                for (i, row) in list(o.get("rows"), &rows_at, L::TABLE_ROWS, 1, Code::ListTooLong)?
                    .iter()
                    .enumerate()
                {
                    let here = format!("{rows_at}[{i}]");
                    let JValue::Arr(cells) = row else {
                        return refuse(Code::BadType, here);
                    };
                    if cells.len() != columns.len() {
                        return refuse(Code::RowWidth, here);
                    }
                    for (j, cell) in cells.iter().enumerate() {
                        self.text(
                            cell,
                            &format!("{here}[{j}]"),
                            Text {
                                empty: true,
                                ..Text::default()
                            },
                        )?;
                    }
                }
                self.title(o, path, false)?;
                Ok(None)
            }
            "chart" => {
                let o = rec(
                    v,
                    path,
                    &["type", "kind", "xLabel", "yLabel", "points"],
                    &["title", "summary", "unit"],
                )?;
                let points = at("points");
                for (i, x) in list(o.get("points"), &points, L::POINTS, 1, Code::ListTooLong)?
                    .iter()
                    .enumerate()
                {
                    let here = format!("{points}[{i}]");
                    let p = rec(x, &here, &["label", "value"], &[])?;
                    self.text(
                        p.get("label"),
                        &format!("{here}.label"),
                        Text::cap(L::LABEL),
                    )?;
                    number(p.get("value"), &format!("{here}.value"))?;
                }
                one_of(o.get("kind"), &at("kind"), &["bar", "line"])?;
                self.text(o.get("xLabel"), &at("xLabel"), Text::cap(L::LABEL))?;
                self.text(o.get("yLabel"), &at("yLabel"), Text::cap(L::LABEL))?;
                self.title(o, path, false)?;
                self.maybe(o, path, "summary", Text::default())?;
                self.maybe(o, path, "unit", Text::cap(L::UNIT))?;
                Ok(None)
            }
            "progress" => {
                let o = rec(v, path, &["type", "steps"], &["title"])?;
                let steps = at("steps");
                for (i, x) in list(o.get("steps"), &steps, L::STEPS, 1, Code::ListTooLong)?
                    .iter()
                    .enumerate()
                {
                    let here = format!("{steps}[{i}]");
                    let s = rec(x, &here, &["label", "state"], &[])?;
                    self.text(s.get("label"), &format!("{here}.label"), Text::default())?;
                    one_of(
                        s.get("state"),
                        &format!("{here}.state"),
                        &["pending", "active", "done", "failed"],
                    )?;
                }
                self.title(o, path, false)?;
                Ok(None)
            }
            "checklist" => {
                let o = rec(v, path, &["type", "id", "items"], &["title"])?;
                let items = at("items");
                let mut ids = Vec::new();
                for (i, x) in list(o.get("items"), &items, L::ITEMS, 1, Code::ListTooLong)?
                    .iter()
                    .enumerate()
                {
                    let here = format!("{items}[{i}]");
                    let it = rec(x, &here, &["id", "label"], &["checked"])?;
                    ids.push(self.id(it.get("id"), &format!("{here}.id"))?);
                    self.text(it.get("label"), &format!("{here}.label"), Text::default())?;
                    flag(it, &here, "checked")?;
                }
                unique(&ids, &items)?;
                let id = self.id(o.get("id"), &at("id"))?;
                self.title(o, path, false)?;
                Ok(Some(id))
            }
            "diagram" => {
                let o = rec(v, path, &["type", "nodes", "edges"], &["title", "summary"])?;
                let nodes = at("nodes");
                let mut ids = Vec::new();
                for (i, x) in list(
                    o.get("nodes"),
                    &nodes,
                    L::DIAGRAM_NODES,
                    1,
                    Code::ListTooLong,
                )?
                .iter()
                .enumerate()
                {
                    let here = format!("{nodes}[{i}]");
                    let p = rec(x, &here, &["id", "label"], &[])?;
                    ids.push(self.id(p.get("id"), &format!("{here}.id"))?);
                    self.text(
                        p.get("label"),
                        &format!("{here}.label"),
                        Text::cap(L::LABEL),
                    )?;
                }
                unique(&ids, &nodes)?;
                let edges = at("edges");
                for (i, x) in list(
                    o.get("edges"),
                    &edges,
                    L::DIAGRAM_EDGES,
                    0,
                    Code::ListTooLong,
                )?
                .iter()
                .enumerate()
                {
                    let here = format!("{edges}[{i}]");
                    let e = rec(x, &here, &["from", "to"], &["label"])?;
                    let from = self.id(e.get("from"), &format!("{here}.from"))?;
                    let to = self.id(e.get("to"), &format!("{here}.to"))?;
                    if !ids.contains(&from) || !ids.contains(&to) {
                        return refuse(Code::UnknownReference, here);
                    }
                    self.maybe(e, &here, "label", Text::cap(L::EDGE_LABEL))?;
                }
                self.title(o, path, false)?;
                self.maybe(o, path, "summary", Text::default())?;
                Ok(None)
            }
            _ => {
                let o = rec(v, path, &["type", "rows"], &["title"])?;
                self.pairs(o.get("rows"), &at("rows"), L::KV_ROWS)?;
                self.title(o, path, false)?;
                Ok(None)
            }
        }
    }

    fn field<'v>(&self, v: &'v JValue, path: &str) -> Check<&'v str> {
        let f = rec(
            v,
            path,
            &["id", "kind", "label"],
            &[
                "required",
                "options",
                "min",
                "max",
                "maxLength",
                "placeholder",
            ],
        )?;
        let at = |key: &str| format!("{path}.{key}");
        let kind = one_of(
            f.get("kind"),
            &at("kind"),
            &["text", "longtext", "number", "select", "checkbox", "date"],
        )?;
        let id = self.id(f.get("id"), &at("id"))?;
        if self.words.names_a_secret(self.patterns, id) {
            return refuse(Code::SecretLabel, at("id"));
        }
        self.text(
            f.get("label"),
            &at("label"),
            Text {
                secret: true,
                ..Text::cap(L::LABEL)
            },
        )?;
        if (kind == "select") != given(f, "options").is_some() {
            return refuse(Code::BadFieldOptions, path);
        }
        if (given(f, "min").is_some() || given(f, "max").is_some()) && kind != "number" {
            return refuse(Code::BadFieldRange, path);
        }
        if given(f, "maxLength").is_some() && kind != "text" && kind != "longtext" {
            return refuse(Code::BadFieldRange, path);
        }
        let min = given(f, "min").map(|v| number(v, &at("min"))).transpose()?;
        let max = given(f, "max").map(|v| number(v, &at("max"))).transpose()?;
        if min.zip(max).is_some_and(|(lo, hi)| lo > hi) {
            return refuse(Code::BadFieldRange, path);
        }
        if let Some(v) = given(f, "maxLength") {
            let cap = if kind == "longtext" {
                L::LONGTEXT
            } else {
                L::TEXT
            };
            if !v
                .as_num()
                .is_some_and(|n| n.fract() == 0.0 && (1.0..=cap as f64).contains(&n))
            {
                return refuse(Code::BadFieldRange, at("maxLength"));
            }
        }
        if given(f, "placeholder").is_some() && (kind == "select" || kind == "checkbox") {
            return refuse(Code::BadFieldOptions, path);
        }
        if given(f, "required").is_some_and(|v| v.as_bool().is_none()) {
            return refuse(Code::BadType, at("required"));
        }
        if let Some(options) = given(f, "options") {
            self.options(options, &at("options"), L::SELECT_OPTIONS, None)?;
        }
        self.maybe(
            f,
            path,
            "placeholder",
            Text {
                secret: true,
                ..Text::cap(L::PLACEHOLDER)
            },
        )?;
        Ok(id)
    }
}
