//! The allowlisted context packet (BORROWED-INTELLIGENCE.md: "Build the smallest relevant packet
//! from the goal, evidence, constraints, prior attempts and expected result").
//!
//! A packet is built per request from the items the harness offers. An item gets in only if every
//! rule passes, and every rule fails closed:
//!
//! - it declares where it came from ([`Source`], no default); `Unknown`, `Diary` and, while the
//!   hold stands, `Brain` are withheld, and so is anything whose origin project is not the
//!   grant's project;
//! - its category is one the grant names, and its project is the grant's;
//! - it holds no credential (see [`credential_values`]);
//! - it does not quote text that was withheld.
//!
//! Withheld items are recorded as id + category + reason, never text. Their text (and every
//! credential value found) becomes a *deny list*, matched on a normalised form: NFKC, lower-cased,
//! zero-width and format characters removed, whitespace removed. A scan that cannot be completed
//! (text over [`MAX_SCAN_CHARS`]) refuses the send instead of skipping the check. The same deny
//! list is applied again to the joined texts and to the final wire bytes ([`Packet::leaks_into`]).
//!
//! # Limits, stated plainly
//!
//! The deny list catches verbatim text and excerpts of 24+ characters or 12+ character tokens,
//! whatever the case, spacing, line wrapping or invisible characters. It does **not** catch
//! paraphrase, look-alike (confusable) characters from other scripts, or an encoding of the text
//! such as base64. The category grant and the source rules are the primary controls; this is the
//! second line.

use std::collections::hash_map::DefaultHasher;
use std::collections::HashSet;
use std::hash::{Hash, Hasher};
use std::sync::OnceLock;

use aho_corasick::{AhoCorasick, AhoCorasickKind};
use prompt_framing::js::units;
use prompt_framing::json::Value;
use provider_egress::{egress_refusal, Provider, PRIVATE_TOOLBOXES};
use unicode_normalization::UnicodeNormalization;

use crate::grant::{valid_ident, BorrowGrant, Category};

/// Where an item was read from. Required on every item: there is no default, and a source the
/// harness could not name is `Unknown`, which is never sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    /// Ordinary project material: files, notes, tool results, the goal text.
    Project,
    /// The Brain store. Held while [`Policy::brain_egress_released`] is false.
    Brain,
    /// The sealed Diary. Never eligible.
    Diary,
    Unknown,
}

/// Where an item came from. Every field is required.
#[derive(Clone, PartialEq, Eq)]
pub struct Origin {
    pub source: Source,
    /// The storage space (`diary…` spaces are the sealed Diary).
    pub space_id: String,
    /// The project the item was actually read from. It must equal the grant's project: an item
    /// read from any other project, or from none, is withheld.
    pub project_id: String,
    /// The toolbox that produced a tool output.
    pub toolbox: Option<String>,
}

impl std::fmt::Debug for Origin {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Origin")
            .field("source", &self.source)
            .finish_non_exhaustive()
    }
}

/// One offered item. `Debug` shows the id, category and length, never the text.
#[derive(Clone, PartialEq, Eq)]
pub struct ContextItem {
    pub id: String,
    pub category: Category,
    /// The project the item belongs to; must equal the grant's project.
    pub project: String,
    pub text: String,
    pub origin: Origin,
}

impl std::fmt::Debug for ContextItem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ContextItem")
            .field("id", &self.id)
            .field("category", &self.category)
            .field("text_len", &self.text.len())
            .finish_non_exhaustive()
    }
}

/// What the harness wants to send, before any grant is applied. `Debug` shows counts only.
#[derive(Clone, PartialEq, Eq)]
pub struct BorrowRequest {
    pub account: String,
    pub project: String,
    pub purpose: String,
    pub items: Vec<ContextItem>,
}

impl std::fmt::Debug for BorrowRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BorrowRequest")
            .field("items", &self.items.len())
            .finish_non_exhaustive()
    }
}

/// The hold state of the existing restrictions. There is no `Default`: a host that does not know
/// the Diary project's id cannot build a policy, so the Diary-project rule can never be left off by
/// accident. [`Policy::new`] holds Brain egress, the current state of the product; nothing in this
/// crate flips it.
#[derive(Debug, Clone)]
pub struct Policy {
    pub brain_egress_released: bool,
    /// The Diary project's id (the second arm of the Diary rule). Required and never empty: items
    /// read from this project are withheld, and [`crate::Borrower::prepare`] refuses a grant that
    /// names it. An empty id is refused there too, because it would switch the rule off.
    pub diary_project_id: String,
}

impl Policy {
    /// The shipped policy: Brain egress held, Diary project `diary_project_id`.
    pub fn new(diary_project_id: impl Into<String>) -> Self {
        Self {
            brain_egress_released: false,
            diary_project_id: diary_project_id.into(),
        }
    }

    /// Whether `project` is the Diary project (an exact match, or a case variant of it).
    pub fn is_diary_project(&self, project: &str) -> bool {
        !self.diary_project_id.is_empty() && project.eq_ignore_ascii_case(&self.diary_project_id)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WithheldReason {
    /// The harness did not say where the item came from.
    UnknownSource,
    /// Diary data is never eligible.
    Diary,
    /// Brain data while the Brain egress hold stands.
    BrainHeld,
    ProjectMismatch,
    CategoryNotGranted,
    /// Looks like a password, key, token or card number.
    Credential,
    /// Quotes withheld text.
    Quotes,
    /// Too large to scan, so it cannot be shown to be clean.
    TooLarge,
    /// The item id is not a plain identifier. Ids go on the wire, so one that could carry text
    /// (spaces, line breaks, quotes) is not sent.
    BadId,
}

impl WithheldReason {
    pub fn as_str(self) -> &'static str {
        match self {
            WithheldReason::UnknownSource => "unknown_source",
            WithheldReason::Diary => "diary",
            WithheldReason::BrainHeld => "brain_held",
            WithheldReason::ProjectMismatch => "project_mismatch",
            WithheldReason::CategoryNotGranted => "category_not_granted",
            WithheldReason::Credential => "credential",
            WithheldReason::Quotes => "quotes_withheld",
            WithheldReason::TooLarge => "too_large",
            WithheldReason::BadId => "bad_id",
        }
    }
}

/// A withheld item, by id: metadata only.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Withheld {
    pub id: String,
    pub category: Category,
    pub reason: WithheldReason,
}

/// Longest normalised text (in characters) that is scanned. Over it the text is not skipped: an
/// item is withheld as `TooLarge`, and a *denied* text over it makes the whole packet refuse.
pub const MAX_SCAN_CHARS: usize = 1 << 20;
/// Characters per shingle.
const SHINGLE: usize = 24;
/// Shortest normalised text, and shortest normalised token or credential value, put on the list.
const MIN_DENY_LEN: usize = 8;
const MIN_TOKEN_LEN: usize = 12;
const MIN_VALUE_LEN: usize = 4;

/// Zero-width, bidi, variation-selector and other invisible format characters, plus controls.
fn is_ignorable(c: char) -> bool {
    c.is_control()
        || matches!(c,
            '\u{00AD}' | '\u{034F}' | '\u{061C}' | '\u{115F}' | '\u{1160}' | '\u{17B4}'
            | '\u{17B5}' | '\u{180B}'..='\u{180E}' | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}' | '\u{2060}'..='\u{206F}' | '\u{3164}'
            | '\u{FE00}'..='\u{FE0F}' | '\u{FEFF}' | '\u{FFA0}' | '\u{E0000}'..='\u{E0FFF}')
}

/// The comparison form of a text: invisible characters out, NFKC, lower-cased (with `ß`→`ss` and
/// final sigma folded), then every whitespace character out, so a re-wrapped or re-spaced copy
/// still matches.
pub fn normalize(text: &str) -> String {
    text.chars()
        .filter(|c| !is_ignorable(*c))
        .nfkc()
        .flat_map(char::to_lowercase)
        .flat_map(|c| match c {
            'ß' => vec!['s', 's'],
            'ς' => vec!['σ'],
            c => vec![c],
        })
        .filter(|c| !c.is_whitespace() && !is_ignorable(*c))
        .collect()
}

/// A token that is a name, key or code rather than a word: it holds a digit, a capital after its
/// first letter, or one of `_ @ / \ : + = # %`.
fn identifier_like(tok: &str) -> bool {
    tok.chars()
        .any(|c| c.is_ascii_digit() || "_@/\\:+=#%".contains(c))
        || tok.chars().skip(1).any(char::is_uppercase)
}

fn shingle_hash(w: &[char]) -> u64 {
    let mut h = DefaultHasher::new();
    w.hash(&mut h);
    h.finish()
}

/// Most bytes the list may hold in all (the strings, normalised). A host that withholds more makes
/// the send refuse (`overflow`) rather than build an ever larger matcher.
const MAX_DENY_BYTES: usize = 4 << 20;
/// A purely numeric credential value (a card number, say) is listed only from this length.
const MIN_NUMERIC_VALUE_LEN: usize = 8;

/// Text that must never reach the wire, kept in normalised form as the full text, its identifier
/// tokens, credential values and 24-character shingles. `Debug` hides everything.
///
/// The strings are matched by one Aho-Corasick automaton, so a scan costs the length of the text
/// plus the matches, whatever the number or the lengths of the strings.
#[derive(Clone, Default)]
pub(crate) struct Deny {
    /// Normalised strings.
    strings: HashSet<String>,
    /// Total bytes in `strings`.
    bytes: usize,
    /// The matcher over `strings`, built on first use and dropped whenever the strings change.
    /// `None` inside: the build failed, so every scan refuses.
    matcher: OnceLock<Option<AhoCorasick>>,
    shingles: HashSet<u64>,
    /// A denied text was too large to put on the list in full.
    pub(crate) overflow: bool,
}

impl std::fmt::Debug for Deny {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Deny(<redacted>)")
    }
}

impl Deny {
    fn insert(&mut self, n: String) {
        if n.is_empty() || self.strings.contains(&n) {
            return;
        }
        if self.bytes.saturating_add(n.len()) > MAX_DENY_BYTES {
            self.overflow = true;
            return;
        }
        self.bytes += n.len();
        self.strings.insert(n);
        self.matcher = OnceLock::new();
    }

    fn add(&mut self, text: &str) {
        let n = normalize(text);
        let chars: Vec<char> = n.chars().collect();
        if chars.len() > MAX_SCAN_CHARS {
            self.overflow = true;
            return;
        }
        if chars.len() >= MIN_DENY_LEN {
            self.insert(n);
        }
        for raw in text.split_whitespace() {
            let raw = raw.trim_matches(|c: char| !c.is_alphanumeric());
            // Only identifier-like tokens (a digit, an inner capital, or a symbol). A plain
            // lower-case word, however long ("configuration"), is common vocabulary: listing it
            // would withhold every granted item that merely uses the same word. Prose that is
            // quoted is still caught by the full text and the shingles.
            if !identifier_like(raw) {
                continue;
            }
            let tok = normalize(raw);
            if tok.chars().count() >= MIN_TOKEN_LEN {
                self.insert(tok);
            }
        }
        for w in chars.windows(SHINGLE) {
            self.shingles.insert(shingle_hash(w));
        }
    }

    /// A credential value goes on the list even when it is short, but not when it is a bare short
    /// number: a flagged "max_token_count = 4096" must not withhold every item that says 4096.
    fn add_value(&mut self, value: &str) {
        let n = normalize(value);
        let len = n.chars().count();
        let numeric = n.chars().all(|c| c.is_ascii_digit());
        if len >= MIN_NUMERIC_VALUE_LEN || (len >= MIN_VALUE_LEN && !numeric) {
            self.insert(n);
        }
    }

    fn matcher(&self) -> Option<&AhoCorasick> {
        self.matcher
            .get_or_init(|| {
                // A non-contiguous NFA: the memory stays proportional to the strings (a DFA over
                // tens of thousands of strings would not).
                AhoCorasick::builder()
                    .kind(Some(AhoCorasickKind::NoncontiguousNFA))
                    .build(self.strings.iter().map(String::as_str))
                    .ok()
            })
            .as_ref()
    }

    /// `Err(())`: the text is too large to be shown clean, or the matcher could not be built.
    fn hits(&self, text: &str) -> Result<bool, ()> {
        let n = normalize(text);
        let chars: Vec<char> = n.chars().collect();
        if chars.len() > MAX_SCAN_CHARS {
            return Err(());
        }
        if !self.strings.is_empty() && self.matcher().ok_or(())?.is_match(&n) {
            return Ok(true);
        }
        Ok(!self.shingles.is_empty()
            && chars
                .windows(SHINGLE)
                .any(|w| self.shingles.contains(&shingle_hash(w))))
    }
}

/// The compiled packet. `Debug` shows counts only.
#[derive(Clone)]
pub struct Packet {
    pub items: Vec<ContextItem>,
    pub withheld: Vec<Withheld>,
    pub(crate) denied: Deny,
}

impl std::fmt::Debug for Packet {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Packet")
            .field("items", &self.items.len())
            .field("withheld", &self.withheld.len())
            .finish_non_exhaustive()
    }
}

/// Diary data by origin: the declared source, the same rule the chat uses for external providers
/// (`provider_egress::egress_refusal`), the private toolbox names, and a case-insensitive space
/// check so `Diary-…` cannot slip past the lower-case test.
fn is_diary(o: &Origin, policy: &Policy) -> bool {
    let external = Provider {
        external: true,
        ..Provider::default()
    };
    let diary_project = Value::Str(units(&policy.diary_project_id));
    o.source == Source::Diary
        || policy.is_diary_project(&o.project_id)
        || egress_refusal(
            Some(&external),
            &Value::Str(units(&o.space_id)),
            &Value::Str(units(&o.project_id)),
            &diary_project,
        )
        .is_some()
        || policy_leaves::diary_scope::is_diary_space(&o.space_id)
        || o.toolbox.as_deref().is_some_and(|t| {
            PRIVATE_TOOLBOXES
                .iter()
                .any(|p| t.trim().eq_ignore_ascii_case(p))
        })
}

/// Compiles the packet for `grant`. The result holds only items the grant allows.
pub fn compile(req: &BorrowRequest, grant: &BorrowGrant, policy: &Policy) -> Packet {
    let mut deny = Deny::default();
    let mut withheld = Vec::new();
    let mut passed: Vec<&ContextItem> = Vec::new();
    for it in &req.items {
        let rule = if !valid_ident(&it.id) {
            Some(WithheldReason::BadId)
        } else if it.origin.source == Source::Unknown {
            Some(WithheldReason::UnknownSource)
        } else if is_diary(&it.origin, policy) {
            Some(WithheldReason::Diary)
        } else if it.origin.source == Source::Brain && !policy.brain_egress_released {
            Some(WithheldReason::BrainHeld)
        } else if it.origin.project_id != grant.project || it.project != grant.project {
            Some(WithheldReason::ProjectMismatch)
        } else if !grant.categories.contains(&it.category) {
            Some(WithheldReason::CategoryNotGranted)
        } else {
            None
        };
        let creds = credential_values(&it.text);
        let reason = rule.or(creds.as_ref().map(|_| WithheldReason::Credential));
        match reason {
            None => passed.push(it),
            Some(reason) => {
                withheld.push(Withheld {
                    id: it.id.clone(),
                    category: it.category,
                    reason,
                });
                deny.add(&it.text);
                for v in creds.iter().flatten() {
                    deny.add_value(v);
                }
            }
        }
    }
    // A credential can be cut across neighbouring items (a card number split at a line break, a
    // key wrapped between two notes): each half is clean alone. Windows of two and three
    // neighbouring items are scanned joined with a line break, and every item of a window that
    // holds a credential is withheld. The windows follow the order the items were offered in. A
    // window of three is only tried where no pair inside it already held one, so an innocent
    // neighbour is not withheld along with a split pair.
    let mut split: HashSet<usize> = HashSet::new();
    let mut pairs: HashSet<usize> = HashSet::new();
    for width in 2..=3usize {
        for w in 0..passed.len().saturating_sub(width - 1) {
            let Some(group) = passed.get(w..w + width) else {
                continue;
            };
            if width == 3 && (pairs.contains(&w) || pairs.contains(&(w + 1))) {
                continue;
            }
            let joined = group
                .iter()
                .map(|i| i.text.as_str())
                .collect::<Vec<_>>()
                .join("\n");
            if let Some(vals) = credential_values(&joined) {
                split.extend(w..w + width);
                if width == 2 {
                    pairs.insert(w);
                }
                for v in &vals {
                    deny.add_value(v);
                }
            }
        }
    }
    let mut passed_clean: Vec<&ContextItem> = Vec::with_capacity(passed.len());
    for (i, it) in passed.into_iter().enumerate() {
        if split.contains(&i) {
            withheld.push(Withheld {
                id: it.id.clone(),
                category: it.category,
                reason: WithheldReason::Credential,
            });
            deny.add(&it.text);
        } else {
            passed_clean.push(it);
        }
    }
    let passed = passed_clean;
    // A passed item that quotes anything on the deny list is withheld. The list is complete before
    // this pass starts and quoting items do not extend it, so the result does not depend on the
    // order of the items. It is deliberately blunt: the whole item goes, not only the span.
    let mut items = Vec::with_capacity(passed.len());
    for it in passed {
        match deny.hits(&it.text) {
            Ok(false) => items.push(it.clone()),
            Ok(true) => withheld.push(Withheld {
                id: it.id.clone(),
                category: it.category,
                reason: WithheldReason::Quotes,
            }),
            Err(()) => withheld.push(Withheld {
                id: it.id.clone(),
                category: it.category,
                reason: WithheldReason::TooLarge,
            }),
        }
    }
    Packet {
        items,
        withheld,
        denied: deny,
    }
}

impl Packet {
    /// A denied text was too large to scan for, so nothing can be shown clean: refuse the send.
    pub fn scan_incomplete(&self) -> bool {
        self.denied.overflow
    }

    /// The bytes sent to the remote model: model, purpose and the packet items. The account and
    /// project ids, the grant and its token stay on this machine.
    pub fn wire(&self, model: &str, purpose: &str) -> Vec<u8> {
        let items: Vec<serde_json::Value> = self
            .items
            .iter()
            .map(|i| {
                serde_json::json!({
                    "id": i.id,
                    "category": i.category.as_str(),
                    "text": i.text,
                })
            })
            .collect();
        serde_json::json!({"model": model, "purpose": purpose, "items": items})
            .to_string()
            .into_bytes()
    }

    /// Whether the outgoing data holds any withheld text: the item texts *joined* (so a marker
    /// split across two items is seen) and the final wire bytes, both on the normalised form.
    /// Anything that cannot be scanned counts as a leak. The last check before sending.
    pub fn leaks_into(&self, bytes: &[u8]) -> bool {
        let joined: String = self.items.iter().map(|i| i.text.as_str()).collect();
        let wire = String::from_utf8_lossy(bytes);
        for text in [joined.as_str(), wire.as_ref()] {
            match self.denied.hits(text) {
                Ok(false) => {}
                Ok(true) | Err(()) => return true,
            }
        }
        false
    }
}

/// Passwords, keys, tokens and card numbers never go to a model (the design: "Never expose
/// passwords, card details or raw credentials to models"). `None` when the text is clean;
/// otherwise the credential values found (possibly none, for example a bare PEM header), which the
/// compiler also puts on the deny list. Deliberately blunt: a false positive withholds an item, a
/// miss would not.
pub fn credential_values(text: &str) -> Option<Vec<String>> {
    let mut found = false;
    let mut values: Vec<String> = Vec::new();
    scan_credentials(text, &mut found, &mut values);
    // The same scan on the text as a reader sees it: invisible characters out (zero-width space,
    // soft hyphen), NFKC (full-width letters and colon, no-break space). Without it a label or a
    // token only has to carry one invisible character to pass.
    let seen = scan_form(text);
    if seen != text {
        scan_credentials(&seen, &mut found, &mut values);
    }
    found.then_some(values)
}

/// The text without invisible characters, in NFKC, with every whitespace character a plain space.
fn scan_form(text: &str) -> String {
    text.chars()
        .filter(|c| c.is_whitespace() || !is_ignorable(*c))
        .nfkc()
        .map(|c| if c.is_whitespace() { ' ' } else { c })
        .filter(|c| *c == ' ' || !is_ignorable(*c))
        .collect()
}

fn scan_credentials(text: &str, found: &mut bool, values: &mut Vec<String>) {
    let lower = text.to_ascii_lowercase();

    if lower.contains("-----begin ") {
        *found = true;
    }
    // "bearer <token>"
    let mut from = 0;
    while let Some(p) = lower.get(from..).and_then(|t| t.find("bearer ")) {
        let at = from + p + "bearer ".len();
        *found = true;
        push_value(values, value_at(text, at));
        from = at;
    }
    // "label: value" and "label=value", optionally quoted. A label counts wherever it sits in a
    // word (`dbPassword`, `PGPASSWORD`, `clientsecret`) and may carry a suffix (`password_db`,
    // `aws_secret_access_key`, `passwordHash`); a plural or other word that merely starts with a
    // label (`tokens: 1500`) does not.
    let bytes = text.as_bytes();
    for label in LABELS {
        let mut from = 0;
        while let Some(p) = lower.get(from..).and_then(|t| t.find(label)) {
            let start = from + p;
            let end = start + label.len();
            from = end;
            let all_caps = !text
                .get(start..end)
                .unwrap_or_default()
                .bytes()
                .any(|b| b.is_ascii_lowercase());
            let mut pos = end;
            // Whether the LAST word of the label is a harmless one (`token_count`).
            let mut last_harmless = false;
            let mut last_seg = "";
            loop {
                let seg_from;
                match bytes.get(pos) {
                    Some(b'_') => {
                        pos += 1;
                        seg_from = pos;
                        while bytes.get(pos).is_some_and(u8::is_ascii_alphanumeric) {
                            pos += 1;
                        }
                    }
                    Some(b) if b.is_ascii_uppercase() && !all_caps => {
                        seg_from = pos;
                        pos += 1;
                        while bytes
                            .get(pos)
                            .is_some_and(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
                        {
                            pos += 1;
                        }
                    }
                    _ => break,
                }
                // Only the last word decides, and only together with the value: a label that ends
                // in a word for a setting, a size or a name (`token_count`, `password_policy`,
                // `secret_santa`) is a setting when its value looks like one (a number, a flag, a
                // path or URL, a plain word). Any other ending keeps the label
                // (`password_confirmation`, `secret_key_base`, `PASSWORD_PRIMARY`, `api_key_v2`,
                // `db_password_policy_value`), and so does a value that does not look like a
                // setting (`password_policy: Summer2024!x`).
                let seg = lower.get(seg_from..pos).unwrap_or_default();
                last_harmless = HARMLESS_SUFFIX_WORDS.contains(&seg);
                last_seg = seg;
            }
            let rest = text.get(pos..).unwrap_or_default();
            let skip = rest
                .find(|c: char| !matches!(c, ' ' | '\t' | '"' | '\''))
                .unwrap_or(rest.len());
            if matches!(
                rest.get(skip..).and_then(|r| r.chars().next()),
                Some(':' | '=')
            ) {
                let value = value_at(text, pos + skip + 1);
                let setting_value = if matches!(last_seg, "regex" | "pattern") {
                    value_at_regex(text, pos + skip + 1)
                } else {
                    value.clone()
                };
                if last_harmless
                    && setting_value
                        .as_deref()
                        .is_none_or(|v| looks_like_setting_for(last_seg, v))
                {
                    continue;
                }
                *found = true;
                push_value(values, value);
            }
        }
    }
    // PIN and card verification codes: a short digit string right after the label ("PIN: 4821",
    // "PIN4821", "cvv 123"), the label standing alone as a word. A lower-case `pin` needs a `:`
    // or `=` ("pin 2048" is a hardware part or a port); `PIN` in capitals, and `cvv`, do not.
    for label in SHORT_CODE_LABELS {
        let mut from = 0;
        while let Some(p) = lower.get(from..).and_then(|t| t.find(label)) {
            let start = from + p;
            let end = start + label.len();
            from = end;
            let before_ok = lower
                .get(..start)
                .and_then(|s| s.chars().next_back())
                .is_none_or(|c| !c.is_ascii_alphanumeric());
            let all_caps = !text
                .get(start..end)
                .unwrap_or_default()
                .bytes()
                .any(|b| b.is_ascii_lowercase());
            let rest = text.get(end..).unwrap_or_default();
            let gap = rest
                .find(|c: char| !matches!(c, ' ' | '\t' | ':' | '=' | '"' | '\'' | '#'))
                .unwrap_or(rest.len());
            let marked = rest.get(..gap).is_some_and(|g| g.contains([':', '=', '#']));
            let digits: String = rest
                .get(gap..)
                .unwrap_or_default()
                .chars()
                .take_while(char::is_ascii_digit)
                .collect();
            let after_ok = rest
                .get(gap + digits.len()..)
                .and_then(|r| r.chars().next())
                .is_none_or(|c| !c.is_ascii_alphanumeric());
            let wanted = *label != "pin" || marked || all_caps;
            let (lo, hi) = if *label == "pin" { (4, 8) } else { (3, 8) };
            if before_ok && after_ok && wanted && (lo..=hi).contains(&digits.len()) {
                *found = true;
                values.push(digits);
            }
        }
    }
    // Credentials in a URL: scheme://user:password@host
    let mut from = 0;
    while let Some(p) = text.get(from..).and_then(|t| t.find("://")) {
        let at = from + p + 3;
        from = at;
        let auth = text
            .get(at..)
            .unwrap_or_default()
            .split(|c: char| matches!(c, '/' | '?' | '#') || c.is_whitespace())
            .next()
            .unwrap_or_default();
        if let Some((userinfo, _host)) = auth.rsplit_once('@') {
            if let Some((_user, pass)) = userinfo.split_once(':') {
                if !pass.is_empty() {
                    *found = true;
                    values.push(pass.to_owned());
                }
            }
        }
    }
    // A chat webhook URL is a credential in its path: services/T<workspace>/B<hook>/<secret>. A
    // mention without the three parts (a documentation placeholder) is not one.
    let mut from = 0;
    while let Some(p) = lower
        .get(from..)
        .and_then(|t| t.find("hooks.slack.com/services/"))
    {
        let start = from + p;
        from = start + 1;
        let tail = text
            .get(start + "hooks.slack.com/services/".len()..)
            .unwrap_or_default()
            .split(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | ',' | ')'))
            .next()
            .unwrap_or_default();
        let parts: Vec<&str> = tail.split('/').collect();
        let plain = |s: &str, lead: char, min: usize| {
            s.starts_with(lead) && s.len() >= min && s.bytes().all(|b| b.is_ascii_alphanumeric())
        };
        if let [t, b, secret, ..] = parts.as_slice() {
            if plain(t, 'T', 8) && plain(b, 'B', 8) && secret.len() >= 16 {
                *found = true;
                values.push((*secret).to_owned());
            }
        }
    }
    for tok in text.split(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))) {
        // Dotted chat-bot token: id . timestamp . hmac, in base64url.
        let segs: Vec<&str> = tok.split('.').collect();
        if let [a, b, c] = segs.as_slice() {
            // Each part is base64url with a digit or both cases; a dotted name in code or a host
            // name (`pkg.models.UserProfileSerializer`) is not.
            let mixed = |s: &str| {
                s.bytes().any(|b| b.is_ascii_digit())
                    || (s.bytes().any(|b| b.is_ascii_lowercase())
                        && s.bytes().any(|b| b.is_ascii_uppercase()))
            };
            if a.len() >= 20
                && (5..=8).contains(&b.len())
                && c.len() >= 25
                && [a, b, c].iter().all(|s| mixed(s))
            {
                *found = true;
                values.push(tok.to_owned());
            }
        }
    }
    // NAME=<40+ hex digits>: a key in an environment assignment. Commit and file digests are
    // spelled the same way, so a name that says so is left alone.
    for word in text.split(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | ',')) {
        if let Some((name, val)) = word.split_once('=') {
            let upper = name.len() >= 2
                && name
                    .bytes()
                    .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_');
            if upper
                && !digest_name_exempts(name, val)
                && val.len() >= 40
                && val.bytes().all(|b| b.is_ascii_hexdigit())
            {
                *found = true;
                values.push(val.to_owned());
            }
        }
    }
    for (prefix, min_run) in PREFIXES {
        let mut from = 0;
        while let Some(p) = text.get(from..).and_then(|t| t.find(prefix)) {
            let start = from + p;
            let after = start + prefix.len();
            from = after;
            let run: String = text
                .get(after..)
                .unwrap_or_default()
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
                .collect();
            if run.len() >= *min_run {
                *found = true;
                values.push(format!("{prefix}{run}"));
            }
        }
    }
    // JWT: eyJ… . eyJ… . signature
    let mut from = 0;
    while let Some(p) = text.get(from..).and_then(|t| t.find("eyJ")) {
        let start = from + p;
        let tok: String = text
            .get(start..)
            .unwrap_or_default()
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
            .collect();
        from = start + 3;
        let segs: Vec<&str> = tok.split('.').collect();
        if segs.len() == 3 && segs.iter().all(|s| s.len() >= 4) {
            *found = true;
            values.push(tok);
        }
    }
    for card in card_numbers(text) {
        *found = true;
        values.push(card);
    }
    for tok in text
        .split(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '+' | '/' | '=' | '_' | '-')))
    {
        if high_entropy_secret(tok) {
            *found = true;
            values.push(tok.to_owned());
        }
    }
}

/// Whether the text holds a credential. See [`credential_values`].
pub fn looks_like_credential(text: &str) -> bool {
    credential_values(text).is_some()
}

/// Words after a credential label that make the field a setting, a size or a name, not a secret.
const HARMLESS_SUFFIX_WORDS: &[&str] = &[
    "count",
    "counts",
    "limit",
    "limits",
    "max",
    "min",
    "policy",
    "policies",
    "santa",
    "url",
    "uri",
    "file",
    "path",
    "type",
    "name",
    "id",
    "len",
    "length",
    "size",
    "total",
    "rate",
    "ttl",
    "timeout",
    "format",
    "regex",
    "pattern",
    "placeholder",
    "help",
    "strength",
    "required",
];

/// Whether a value after a harmless-ending label (`last_seg`) reads as a setting rather than a
/// secret. Tuned against a labelled synthetic corpus (`tests/prereqs_3939.rs`):
///
/// - Fails safe (flags as credential) on mixed-case passphrases or random alpha runs, fake URL
///   schemes (`x://...`), paths with password punctuation (`!`), non-duration `digits+letters`
///   (`2024abc`), UUIDs/ULIDs (e.g. Vault AppRole SecretIDs), and unknown shapes.
/// - Accepts signed/approximate/scientific numbers (`-1`, `~1500`, `1e6`, `3/4`), real time and
///   size/count units including decimals and compound durations (`1h30m`, `1.5s`, `1.5M`, `10/s`,
///   `12chars`), URLs with a valid scheme and host, clean POSIX/Windows paths (`secrets/db.txt`,
///   `/run/secrets/db`, `C:\\run\\secrets\\db`), `host:port/path` under `url`/`uri`, plain single
///   words without mixed-case randomness, lowercase hyphen/underscore identifiers under `name` or
///   `type` (plus lowercase `urn:...` under `type`), narrow anchored/class regexes under `regex` or
///   `pattern`, and `{placeholder}` templates under `format`.
/// - Known residual limit: short plain lowercase words (`swordfish`), the first token of a quoted
///   multi-word passphrase (`value_at` stops at whitespace), and plain numeric ids (`48291375`)
///   under harmless-ending labels cannot be separated from ordinary settings by value shape alone.
fn looks_like_setting_for(last_seg: &str, v: &str) -> bool {
    if v.is_empty() {
        return false;
    }
    if looks_like_number(v)
        || looks_like_duration_or_rate(v)
        || looks_like_plain_word(v)
        || looks_like_url(v)
        || looks_like_prefixed_path(v)
    {
        return true;
    }
    match last_seg {
        "file" | "path" => looks_like_file_path(v),
        "name" | "type" => looks_like_named_identifier(v, last_seg == "type"),
        "url" | "uri" => looks_like_host_port_path(v),
        "regex" | "pattern" => looks_like_regex(v),
        "format" => looks_like_format_template(v),
        _ => false,
    }
}

fn looks_like_number(v: &str) -> bool {
    let body = v
        .strip_prefix('-')
        .or_else(|| v.strip_prefix('~'))
        .unwrap_or(v);
    if body.is_empty() {
        return false;
    }
    if body
        .bytes()
        .all(|b| b.is_ascii_digit() || matches!(b, b'.' | b',' | b'_'))
        && body.bytes().next().is_some_and(|b| b.is_ascii_digit())
        && body.bytes().last().is_some_and(|b| b.is_ascii_digit())
    {
        return true;
    }
    // Scientific notation: `1e6`, `1.5e-3`.
    if let Some((mantissa, exp)) = body.split_once(['e', 'E']) {
        let exp = exp.strip_prefix(['+', '-']).unwrap_or(exp);
        let mantissa_ok = !mantissa.is_empty()
            && mantissa.split('.').count() <= 2
            && mantissa.bytes().all(|b| b.is_ascii_digit() || b == b'.')
            && mantissa.bytes().any(|b| b.is_ascii_digit());
        let exp_ok = !exp.is_empty() && exp.bytes().all(|b| b.is_ascii_digit());
        if mantissa_ok && exp_ok {
            return true;
        }
    }
    // Small ratio such as `3/4` or `10/10`.
    if v.len() <= 7 {
        if let Some((a, b)) = v.split_once('/') {
            let small_num =
                |s: &str| (1..=3).contains(&s.len()) && s.bytes().all(|c| c.is_ascii_digit());
            if small_num(a) && small_num(b) {
                return true;
            }
        }
    }
    false
}

fn take_decimal(s: &str) -> Option<&str> {
    let bytes = s.as_bytes();
    let mut i = 0;
    let mut saw_dot = false;
    let mut saw_digit = false;
    while let Some(&b) = bytes.get(i) {
        if b.is_ascii_digit() {
            saw_digit = true;
            i += 1;
        } else if b == b'.' && !saw_dot && saw_digit {
            saw_dot = true;
            i += 1;
        } else {
            break;
        }
    }
    if !saw_digit || (saw_dot && bytes.get(i.saturating_sub(1)) == Some(&b'.')) {
        return None;
    }
    s.get(..i)
}

fn looks_like_duration_or_rate(v: &str) -> bool {
    const TIME_UNITS: &[&str] = &[
        "ns", "us", "ms", "s", "sec", "secs", "m", "min", "mins", "h", "hr", "hrs", "d", "day",
        "days", "w", "wk", "wks", "y", "yr", "yrs",
    ];
    const SIZE_COUNT_UNITS: &[&str] = &[
        "b", "kb", "mb", "gb", "tb", "kib", "mib", "gib", "tib", "k", "m", "g", "t", "char",
        "chars", "bit", "bits", "byte", "bytes",
    ];
    const RATE_UNITS: &[&str] = &[
        "ns", "us", "ms", "s", "sec", "m", "min", "h", "hr", "d", "day",
    ];
    if let Some((num, unit)) = v.split_once('/') {
        return take_decimal(num) == Some(num) && RATE_UNITS.contains(&unit);
    }
    // Single `<decimal><size/count unit>` such as `1.5M`, `512MB`, `12chars`.
    if let Some(num) = take_decimal(v) {
        let rest = v.get(num.len()..).unwrap_or_default();
        let rest_lo = rest.to_ascii_lowercase();
        if SIZE_COUNT_UNITS.contains(&rest_lo.as_str()) {
            return true;
        }
    }
    // Compound durations: one or more `<decimal><time unit>` chunks (`90d`, `1.5s`, `1h30m`).
    let mut rest = v;
    let mut chunks = 0usize;
    while !rest.is_empty() {
        let Some(num) = take_decimal(rest) else {
            return false;
        };
        rest = rest.get(num.len()..).unwrap_or_default();
        let unit_len = rest.bytes().take_while(u8::is_ascii_alphabetic).count();
        let unit = rest.get(..unit_len).unwrap_or_default();
        if !TIME_UNITS.contains(&unit) {
            return false;
        }
        rest = rest.get(unit_len..).unwrap_or_default();
        chunks += 1;
    }
    chunks > 0
}

fn looks_like_plain_word(v: &str) -> bool {
    if v.is_empty()
        || v.len() > 32
        || !v
            .bytes()
            .all(|b| b.is_ascii_alphabetic() || matches!(b, b'-' | b'_'))
    {
        return false;
    }
    let has_sep = v.bytes().any(|b| matches!(b, b'-' | b'_'));
    if !has_sep && v.len() >= 24 {
        return false;
    }
    let has_lower = v.bytes().any(|b| b.is_ascii_lowercase());
    if has_lower {
        let mut inner_uppers = 0usize;
        let mut prev_lower = false;
        let mut upper_after_lower = false;
        for seg in v.split(['-', '_']) {
            for (i, b) in seg.bytes().enumerate() {
                if i > 0 && b.is_ascii_uppercase() {
                    inner_uppers += 1;
                    if prev_lower {
                        upper_after_lower = true;
                    }
                }
                prev_lower = b.is_ascii_lowercase();
            }
            prev_lower = false;
        }
        if inner_uppers >= 2 || (!has_sep && upper_after_lower && v.len() >= 16) {
            return false;
        }
    }
    true
}

fn looks_like_url(v: &str) -> bool {
    let Some((scheme, rest)) = v.split_once("://") else {
        return false;
    };
    let scheme_ok = scheme.len() >= 2
        && scheme
            .bytes()
            .next()
            .is_some_and(|b| b.is_ascii_lowercase())
        && scheme.bytes().all(|b| {
            b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'+' | b'.' | b'-')
        });
    if !scheme_ok {
        return false;
    }
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let host_port = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
    let host = if host_port.starts_with('[') {
        host_port
    } else {
        host_port.split(':').next().unwrap_or_default()
    };
    !host.is_empty() && (host.contains('.') || host == "localhost" || host.starts_with('['))
}

/// Rejects path segments that look like random base64 or mixed-case passwords
/// (e.g. `kL9mN2pQ`, `AbC123dEf456`, `Hunter2`, `MyP4ss`).
fn safe_path_segment(seg: &str) -> bool {
    let has_upper = seg.bytes().any(|b| b.is_ascii_uppercase());
    let has_lower = seg.bytes().any(|b| b.is_ascii_lowercase());
    let has_digit = seg.bytes().any(|b| b.is_ascii_digit());
    if has_upper && has_lower && has_digit {
        return false;
    }
    if has_upper && has_lower {
        let inner_uppers = seg
            .bytes()
            .skip(1)
            .filter(|b| b.is_ascii_uppercase())
            .count();
        if inner_uppers >= 2 {
            return false;
        }
    }
    true
}

/// Prefixed POSIX paths (`/run/secrets/db`, `~/...`, `./...`, `../...`) with safe segments.
fn looks_like_prefixed_path(v: &str) -> bool {
    if v.contains("://")
        || !v
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-' | b'/' | b'~'))
    {
        return false;
    }
    if let Some(after) = v.strip_prefix('/') {
        if after.is_empty() {
            return false;
        }
        return if after.contains('/') {
            after
                .split('/')
                .filter(|s| !s.is_empty())
                .all(safe_path_segment)
        } else {
            looks_like_plain_word(after)
        };
    }
    if ["~/", "./", "../"].iter().any(|p| v.starts_with(p)) {
        return v.len() > 2
            && v.split('/')
                .filter(|s| !s.is_empty())
                .all(safe_path_segment);
    }
    false
}

/// Bare relative paths (`secrets/db.txt`) and Windows drive paths (`C:\\run\\secrets\\db`),
/// scoped to `*_file` and `*_path` labels so slash-containing secrets under other labels
/// (`secret_id`, `password_policy`, `api_key_id`) cannot pass as paths.
fn looks_like_file_path(v: &str) -> bool {
    if v.contains("://") {
        return false;
    }
    // Windows path such as `C:\\run\\secrets\\db`.
    let bytes = v.as_bytes();
    if bytes.len() >= 4
        && bytes.first().is_some_and(u8::is_ascii_alphabetic)
        && bytes.get(1) == Some(&b':')
        && bytes.get(2) == Some(&b'\\')
    {
        let rest = v.get(3..).unwrap_or_default();
        return rest
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-' | b'\\'))
            && rest
                .split('\\')
                .filter(|s| !s.is_empty())
                .all(safe_path_segment);
    }
    if !v
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-' | b'/' | b'~'))
    {
        return false;
    }
    v.contains('/')
        && v.bytes().any(|b| b.is_ascii_alphabetic())
        && v.split('/')
            .filter(|s| !s.is_empty())
            .all(safe_path_segment)
}

fn looks_like_host_port_path(v: &str) -> bool {
    let (host_port, path) = match v.split_once('/') {
        Some((hp, p)) => (hp, Some(p)),
        None => (v, None),
    };
    let Some((host, port)) = host_port.split_once(':') else {
        return false;
    };
    let host_ok = !host.is_empty()
        && (host == "localhost" || host.contains('.'))
        && host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-'));
    let port_ok = (1..=5).contains(&port.len()) && port.bytes().all(|b| b.is_ascii_digit());
    let path_ok = path.is_none_or(|p| {
        p.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-' | b'/'))
    });
    host_ok && port_ok && path_ok
}

fn is_uuid_shape(v: &str) -> bool {
    let parts: Vec<&str> = v.split('-').collect();
    matches!(
        parts.as_slice(),
        [a, b, c, d, e]
            if a.len() == 8
                && b.len() == 4
                && c.len() == 4
                && d.len() == 4
                && e.len() == 12
                && parts
                    .iter()
                    .all(|p| p.bytes().all(|ch| ch.is_ascii_hexdigit()))
    )
}

fn is_random_alnum_segment(seg: &str) -> bool {
    seg.len() >= 8
        && seg.bytes().any(|b| b.is_ascii_lowercase())
        && seg.bytes().any(|b| b.is_ascii_digit())
}

fn looks_like_named_identifier(v: &str, allow_urn: bool) -> bool {
    if v.len() > 64 || is_uuid_shape(v) {
        return false;
    }
    if allow_urn {
        if let Some(rest) = v.strip_prefix("urn:") {
            let parts: Vec<&str> = rest.split(':').collect();
            return parts.len() >= 2
                && parts.iter().all(|p| {
                    !p.is_empty()
                        && !is_uuid_shape(p)
                        && p.bytes()
                            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
                        && p.split('-').all(|sub| !is_random_alnum_segment(sub))
                });
        }
    }
    let parts: Vec<&str> = v.split(['-', '_']).collect();
    parts.len() >= 2
        && parts.iter().all(|p| {
            !p.is_empty()
                && p.len() < 16
                && p.bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
                && !is_random_alnum_segment(p)
        })
        && parts
            .iter()
            .any(|p| p.bytes().all(|b| b.is_ascii_lowercase()))
}

fn looks_like_regex(v: &str) -> bool {
    if v.is_empty() || v.len() > 64 || v.bytes().any(|b| !b.is_ascii_graphic()) {
        return false;
    }
    if v.starts_with('^') && v.ends_with('$') && v.len() >= 3 {
        return true;
    }
    let has_class = v.contains('[') && v.contains(']');
    let has_quant =
        v.contains('{') && v.contains('}') || v.bytes().any(|b| matches!(b, b'+' | b'*' | b'?'));
    has_class && has_quant
}

fn looks_like_format_template(v: &str) -> bool {
    let mut rest = v;
    let mut placeholders = 0usize;
    while let Some(open) = rest.find('{') {
        let prefix = rest.get(..open).unwrap_or_default();
        if !prefix
            .bytes()
            .all(|b| matches!(b, b'-' | b'_' | b'.' | b'/' | b':'))
        {
            return false;
        }
        let after = rest.get(open + 1..).unwrap_or_default();
        let Some(close) = after.find('}') else {
            return false;
        };
        let name = after.get(..close).unwrap_or_default();
        if name.is_empty()
            || name.len() > 24
            || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
        {
            return false;
        }
        placeholders += 1;
        rest = after.get(close + 1..).unwrap_or_default();
    }
    placeholders > 0
        && rest
            .bytes()
            .all(|b| matches!(b, b'-' | b'_' | b'.' | b'/' | b':'))
}

/// Whether an uppercase `NAME=<hex>` assignment is a digest, not a key. Names with a digest word
/// (`COMMIT_SHA`, `FILE_CHECKSUM`, `IMAGE_DIGEST`) are skipped whatever the length. Names with a
/// reference word (`IMAGE_TAG`, `GIT_REF`, `BASE`, `SOURCE_VERSION`, `BUILD_ID`) only when the
/// value is a git or sha256 id, 40 or 64 digits: a 128-digit value under `SIGNING_BASE` is a key.
/// Short words match only as a whole `_`-separated part, so `OIDC_SIGNING` (ID) and `SUMO_KEY_RAW`
/// (SUM) are checked.
fn digest_name_exempts(name: &str, val: &str) -> bool {
    let digest_word = ["COMMIT", "CHECKSUM", "DIGEST", "HASH"]
        .iter()
        .any(|w| name.contains(w))
        || name
            .split('_')
            .any(|p| matches!(p, "SHA" | "SHA1" | "SHA256" | "SHA512" | "SUM"));
    let ref_word = name.split('_').any(|p| {
        matches!(
            p,
            "REV" | "REF" | "ID" | "TAG" | "BASE" | "HEAD" | "VERSION"
        )
    });
    digest_word || (ref_word && matches!(val.len(), 40 | 64))
}

/// Labels whose value is a short digit string.
const SHORT_CODE_LABELS: &[&str] = &["pin", "cvv", "cvc", "cvn"];

const LABELS: &[&str] = &[
    "x-api-key",
    "api-key",
    "api_key",
    "apikey",
    "secret_key",
    "client_secret",
    "secret",
    "access_token",
    "auth_token",
    "refresh_token",
    "token",
    "password",
    "passwd",
    "passphrase",
    "pwd",
    "private_key",
    "authorization",
];

/// Prefixed key formats and the shortest run after the prefix that makes one.
const PREFIXES: &[(&str, usize)] = &[
    ("ghp_", 20),
    ("gho_", 20),
    ("ghu_", 20),
    ("ghs_", 20),
    ("ghr_", 20),
    ("github_pat_", 20),
    ("xoxb-", 10),
    ("xoxp-", 10),
    ("xoxa-", 10),
    ("xoxr-", 10),
    ("xoxs-", 10),
    ("sk-", 16),
    ("sk_live_", 16),
    ("sk_test_", 16),
    ("AKIA", 16),
    ("ASIA", 16),
    ("AIza", 30),
    ("glpat-", 20),
    ("shpat_", 24),
    ("shpca_", 24),
    ("shppa_", 24),
    ("dop_v1_", 40),
    ("rk_live_", 16),
    ("rk_test_", 16),
    ("xapp-", 10),
    ("hf_", 30),
    ("npm_", 30),
];

fn push_value(values: &mut Vec<String>, v: Option<String>) {
    if let Some(v) = v {
        values.push(v);
    }
}

/// The value after a label: skip spaces and quotes, take up to whitespace, quote, comma or `;`.
fn value_at(text: &str, at: usize) -> Option<String> {
    let rest = text.get(at..)?;
    let rest = rest.trim_start_matches([' ', '\t', '"', '\'']);
    let v: String = rest
        .chars()
        .take_while(|c| !c.is_whitespace() && !matches!(c, '"' | '\'' | ',' | ';'))
        .collect();
    (!v.is_empty()).then_some(v)
}

/// Like [`value_at`], but keeps commas inside `{m,n}` regex quantifiers (`^.{12,}$`).
fn value_at_regex(text: &str, at: usize) -> Option<String> {
    let rest = text.get(at..)?;
    let rest = rest.trim_start_matches([' ', '\t', '"', '\'']);
    let mut brace_depth = 0usize;
    let mut out = String::new();
    for c in rest.chars() {
        if c.is_whitespace() || matches!(c, '"' | '\'' | ';') {
            break;
        }
        if c == ',' && brace_depth == 0 {
            break;
        }
        if c == '{' {
            brace_depth += 1;
        } else if c == '}' {
            brace_depth = brace_depth.saturating_sub(1);
        }
        out.push(c);
    }
    (!out.is_empty()).then_some(out)
}

/// Card numbers. The text is put in NFKC first (full-width digits become ASCII) and every
/// whitespace character, whatever its kind (double space, line break, no-break space), counts as a
/// separator, as do `-` and `/`; invisible characters are dropped. A chain of digit groups joined by
/// separators is searched in windows that start and end on a group boundary and hold 13 to 19
/// digits, so a card next to another number ("4111 1111 1111 1111 2026", "qty 2 4111 …") is still
/// found. A `.` never joins groups, and a window only spans groups of at most six digits, so dotted
/// address lists, version lists and plain numeric columns are not read as cards. An unbroken run
/// of 13 to 19 digits is one candidate. Returns the matching digit strings.
fn card_numbers(text: &str) -> Vec<String> {
    let chars: Vec<char> = text
        .nfkc()
        .filter_map(|c| {
            if c.is_whitespace() {
                Some(' ')
            } else if is_ignorable(c) {
                None
            } else {
                Some(c)
            }
        })
        .collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        if !chars.get(i).is_some_and(char::is_ascii_digit) {
            i += 1;
            continue;
        }
        // One chain: digit groups, each at most MAX_GROUP digits, joined by 1-3 separator chars.
        let mut groups: Vec<Vec<u32>> = Vec::new();
        let mut j = i;
        loop {
            let mut g: Vec<u32> = Vec::new();
            while let Some(d) = chars.get(j).and_then(|c| c.to_digit(10)) {
                g.push(d);
                j += 1;
            }
            groups.push(g);
            let mut k = j;
            while chars
                .get(k)
                .is_some_and(|c| matches!(c, ' ' | '-' | '/' | '.'))
                && k - j < 3
            {
                k += 1;
            }
            // A `.` joins only two groups of four or more digits ("4111.1111.1111.1111"), never
            // the short groups of an address or a version.
            let dotted = chars.get(j..k).is_some_and(|s| s.contains(&'.'));
            let next_len = chars
                .get(k..)
                .map_or(0, |r| r.iter().take_while(|c| c.is_ascii_digit()).count());
            let dot_ok = !dotted || (groups.last().is_some_and(|g| g.len() >= 4) && next_len >= 4);
            if k > j && next_len > 0 && dot_ok {
                j = k;
            } else {
                break;
            }
        }
        // An unbroken run of 13 to 19 digits is a candidate on its own.
        for g in &groups {
            if (13..=19).contains(&g.len()) && luhn(g) && !epoch_millis(g) {
                out.push(g.iter().filter_map(|d| char::from_digit(*d, 10)).collect());
            }
        }
        // Several groups: windows that start and end on a group boundary.
        for a in 0..groups.len() {
            let mut digits: Vec<u32> = Vec::new();
            for (n, g) in groups.iter().skip(a).enumerate() {
                if g.len() > MAX_CARD_GROUP || digits.len() + g.len() > 19 {
                    break;
                }
                // Every group but the last is a full block of four or more digits: dates, phone
                // numbers and short numbers in a list are not card blocks.
                if n > 0 && groups.get(a + n - 1).is_some_and(|p| p.len() < 4) {
                    break;
                }
                digits.extend(g);
                if n > 0 && digits.len() >= 13 && luhn(&digits) {
                    out.push(
                        digits
                            .iter()
                            .filter_map(|d| char::from_digit(*d, 10))
                            .collect(),
                    );
                }
            }
        }
        i = j.max(i + 1);
    }
    out
}

/// A 13-digit run in the range of Unix millisecond timestamps (the years 2000 to 2100). One in ten
/// 13-digit numbers passes the Luhn check, and timestamps are everywhere in logs and metadata.
/// The range also covers the Luhn-valid 13-digit Visa numbers 4000000000000 to 4102444800000,
/// which are skipped too; that card length has long been retired.
fn epoch_millis(digits: &[u32]) -> bool {
    let n = digits.iter().fold(0u64, |n, d| n * 10 + u64::from(*d));
    digits.len() == 13 && (946_684_800_000..=4_102_444_800_000).contains(&n)
}

/// The longest digit group in a card number written in groups (Amex: 4-6-5).
const MAX_CARD_GROUP: usize = 6;

fn luhn(digits: &[u32]) -> bool {
    let sum: u32 = digits
        .iter()
        .rev()
        .enumerate()
        .map(|(i, d)| {
            if i % 2 == 1 {
                let x = d * 2;
                if x > 9 {
                    x - 9
                } else {
                    x
                }
            } else {
                *d
            }
        })
        .sum();
    sum.is_multiple_of(10)
}

/// A long random-looking token: 32+ characters of the base64 alphabet with upper, lower and digit,
/// Shannon entropy at least 4.2 bits per character. Hex digests (at most 4.0) and ordinary
/// hyphenated identifiers are not caught by this rule.
fn high_entropy_secret(tok: &str) -> bool {
    if tok.len() < 32 {
        return false;
    }
    let (mut up, mut lo, mut dg) = (false, false, false);
    let mut counts = [0u32; 128];
    for b in tok.bytes() {
        up |= b.is_ascii_uppercase();
        lo |= b.is_ascii_lowercase();
        dg |= b.is_ascii_digit();
        if let Some(c) = counts.get_mut(usize::from(b)) {
            *c += 1;
        }
    }
    if !(up && lo && dg) {
        return false;
    }
    // `NAME=<hex>`: the hex-assignment rule judges these by the name (a commit or image digest is
    // spelled the same way as a key), so the letters of the name must not make it look random.
    if let Some((name, val)) = tok.split_once('=') {
        let upper = name.len() >= 2
            && name
                .bytes()
                .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_');
        if upper
            && !val.is_empty()
            && val.bytes().all(|b| b.is_ascii_hexdigit())
            && digest_name_exempts(name, val)
        {
            return false;
        }
    }
    // A hyphenated token is a secret only when its pieces look random too: most of its characters
    // sit in pieces that mix letters with digits, or have a capital inside lower case. Words joined
    // by hyphens around one code ("SYNTH-MARKER-TOOLOUTPUT-5c09aa17", "Quarterly-Business-Review")
    // are an identifier or a title.
    if tok.contains('-') {
        let mixed: usize = tok
            .split('-')
            .filter(|p| {
                let has = |f: fn(&u8) -> bool| p.bytes().any(|b| f(&b));
                let inner_capital = p.bytes().skip(1).any(|b| b.is_ascii_uppercase());
                (has(u8::is_ascii_digit) && has(u8::is_ascii_alphabetic))
                    || (inner_capital && has(u8::is_ascii_lowercase))
            })
            .map(str::len)
            .sum();
        let total = tok.bytes().filter(|b| *b != b'-').count();
        if mixed * 4 < total * 3 {
            return false;
        }
    }
    let n = f64::from(u32::try_from(tok.len()).unwrap_or(u32::MAX));
    let entropy: f64 = counts
        .iter()
        .filter(|c| **c > 0)
        .map(|c| {
            let p = f64::from(*c) / n;
            -p * p.log2()
        })
        .sum();
    entropy >= 4.2
}
