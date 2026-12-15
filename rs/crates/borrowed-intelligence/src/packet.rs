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
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};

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

/// Strings of up to this many characters are matched by rolling hash; longer ones (whole withheld
/// texts) by substring search, and only a few of those are kept.
const MAX_HASHED_LEN: usize = 256;
/// Most long strings kept. A host that withholds more than this much long text makes the send
/// refuse (`overflow`) instead of paying a substring search per string.
const MAX_LONG_DENY: usize = 256;
/// Base of the polynomial rolling hash (odd, so it is invertible mod 2^64).
const HASH_BASE: u64 = 0x0000_0100_0000_01B3;
/// A purely numeric credential value (a card number, say) is listed only from this length.
const MIN_NUMERIC_VALUE_LEN: usize = 8;

fn poly_hash(chars: &[char]) -> u64 {
    chars.iter().fold(0u64, |h, c| {
        h.wrapping_mul(HASH_BASE).wrapping_add(u64::from(*c))
    })
}

/// Text that must never reach the wire, kept in normalised form as the full text, its long tokens,
/// credential values and 24-character shingles. `Debug` hides everything.
///
/// Matching costs one pass over the scanned text per distinct string length (at most 253), not one
/// per string: strings are grouped by length and looked up by rolling hash.
#[derive(Clone, Default)]
pub(crate) struct Deny {
    /// Normalised strings of up to [`MAX_HASHED_LEN`] characters: length -> hashes.
    by_len: HashMap<usize, HashSet<u64>>,
    /// Longer normalised strings.
    long: Vec<String>,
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
        let chars: Vec<char> = n.chars().collect();
        if chars.len() <= MAX_HASHED_LEN {
            self.by_len
                .entry(chars.len())
                .or_default()
                .insert(poly_hash(&chars));
        } else if self.long.contains(&n) {
            // already listed
        } else if self.long.len() >= MAX_LONG_DENY {
            self.overflow = true;
        } else {
            self.long.push(n);
        }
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

    /// `Err(())`: the text is too large to be shown clean.
    fn hits(&self, text: &str) -> Result<bool, ()> {
        let n = normalize(text);
        let chars: Vec<char> = n.chars().collect();
        if chars.len() > MAX_SCAN_CHARS {
            return Err(());
        }
        if self.long.iter().any(|d| n.contains(d.as_str())) {
            return Ok(true);
        }
        for (len, set) in &self.by_len {
            let len = *len;
            if len == 0 || len > chars.len() {
                continue;
            }
            // pow = BASE^(len-1), to take the outgoing character off the front of the window.
            let pow = (1..len).fold(1u64, |p, _| p.wrapping_mul(HASH_BASE));
            let mut h = poly_hash(chars.get(..len).unwrap_or_default());
            if set.contains(&h) {
                return Ok(true);
            }
            for i in len..chars.len() {
                let (Some(out), Some(inn)) = (chars.get(i - len), chars.get(i)) else {
                    break;
                };
                h = h
                    .wrapping_sub(u64::from(*out).wrapping_mul(pow))
                    .wrapping_mul(HASH_BASE)
                    .wrapping_add(u64::from(*inn));
                if set.contains(&h) {
                    return Ok(true);
                }
            }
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
        || o.space_id.to_ascii_lowercase().starts_with("diary")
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
            let mut suffix_ok = true;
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
                // Only a word that names a credential extends a label: `password_db`,
                // `passwordHash`, `secret_access_key`. `token_count`, `password_policy` and
                // `secret_santa` are settings and prose, not secrets.
                let seg = lower.get(seg_from..pos).unwrap_or_default();
                if !SUFFIX_WORDS.contains(&seg) {
                    suffix_ok = false;
                }
            }
            if !suffix_ok {
                continue;
            }
            let rest = text.get(pos..).unwrap_or_default();
            let skip = rest
                .find(|c: char| !matches!(c, ' ' | '\t' | '"' | '\''))
                .unwrap_or(rest.len());
            if matches!(
                rest.get(skip..).and_then(|r| r.chars().next()),
                Some(':' | '=')
            ) {
                *found = true;
                push_value(values, value_at(text, pos + skip + 1));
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
    // A chat webhook URL is a credential in its path.
    if let Some(p) = lower.find("hooks.slack.com/services/") {
        let tail = text
            .get(p..)
            .unwrap_or_default()
            .split(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | ',' | ')'))
            .next()
            .unwrap_or_default();
        *found = true;
        if let Some(last) = tail.rsplit('/').next().filter(|l| l.len() >= 8) {
            values.push(last.to_owned());
        }
    }
    for tok in text.split(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))) {
        // Dotted chat-bot token: id . timestamp . hmac, in base64url.
        let segs: Vec<&str> = tok.split('.').collect();
        if let [a, b, c] = segs.as_slice() {
            if a.len() >= 20 && (5..=8).contains(&b.len()) && c.len() >= 25 {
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
            let digestish = [
                "SHA", "HASH", "COMMIT", "REV", "CHECKSUM", "DIGEST", "SUM", "ID",
            ]
            .iter()
            .any(|w| name.contains(w));
            if upper && !digestish && val.len() >= 40 && val.bytes().all(|b| b.is_ascii_hexdigit())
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

/// Labels whose value is a short digit string.
/// Words that may follow a credential label and still name a credential.
const SUFFIX_WORDS: &[&str] = &[
    "key", "hash", "db", "access", "value", "prod", "dev", "test", "live", "staging", "new", "old",
    "admin", "root", "default",
];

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
