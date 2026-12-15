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

use prompt_framing::js::units;
use prompt_framing::json::Value;
use provider_egress::{egress_refusal, Provider, PRIVATE_TOOLBOXES};
use unicode_normalization::UnicodeNormalization;

use crate::grant::{BorrowGrant, Category};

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

/// The hold state of the existing restrictions. The default is the current state of the product:
/// Brain egress held. Nothing in this crate flips it.
#[derive(Debug, Clone, Default)]
pub struct Policy {
    pub brain_egress_released: bool,
    /// The Diary project's id, when the host knows it (the second arm of the Diary rule). With
    /// `None` the rule still holds: an item whose origin project is not the grant's is withheld.
    pub diary_project_id: Option<String>,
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

fn shingle_hash(w: &[char]) -> u64 {
    let mut h = DefaultHasher::new();
    w.hash(&mut h);
    h.finish()
}

/// Text that must never reach the wire, kept in normalised form as the full text, its long tokens,
/// credential values and 24-character shingles. `Debug` hides everything.
#[derive(Clone, Default)]
pub(crate) struct Deny {
    strings: HashSet<String>,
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
    fn add(&mut self, text: &str) {
        let n = normalize(text);
        let chars: Vec<char> = n.chars().collect();
        if chars.len() > MAX_SCAN_CHARS {
            self.overflow = true;
            return;
        }
        if chars.len() >= MIN_DENY_LEN {
            self.strings.insert(n);
        }
        for tok in text.split_whitespace() {
            let tok = normalize(tok.trim_matches(|c: char| !c.is_alphanumeric()));
            if tok.chars().count() >= MIN_TOKEN_LEN {
                self.strings.insert(tok);
            }
        }
        for w in chars.windows(SHINGLE) {
            self.shingles.insert(shingle_hash(w));
        }
    }

    /// A credential value goes on the list even when it is short.
    fn add_value(&mut self, value: &str) {
        let n = normalize(value);
        if n.chars().count() >= MIN_VALUE_LEN {
            self.strings.insert(n);
        }
    }

    /// `Err(())`: the text is too large to be shown clean.
    fn hits(&self, text: &str) -> Result<bool, ()> {
        let n = normalize(text);
        let chars: Vec<char> = n.chars().collect();
        if chars.len() > MAX_SCAN_CHARS {
            return Err(());
        }
        if self.strings.iter().any(|d| n.contains(d.as_str())) {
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
    let diary_project = match &policy.diary_project_id {
        Some(id) => Value::Str(units(id)),
        None => Value::Null,
    };
    o.source == Source::Diary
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
        let rule = if it.origin.source == Source::Unknown {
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
    let lower = text.to_ascii_lowercase();

    if lower.contains("-----begin ") {
        found = true;
    }
    // "bearer <token>"
    let mut from = 0;
    while let Some(p) = lower.get(from..).and_then(|t| t.find("bearer ")) {
        let at = from + p + "bearer ".len();
        found = true;
        push_value(&mut values, value_at(text, at));
        from = at;
    }
    // "label: value" and "label=value", optionally quoted.
    for label in LABELS {
        let mut from = 0;
        while let Some(p) = lower.get(from..).and_then(|t| t.find(label)) {
            let start = from + p;
            let end = start + label.len();
            from = end;
            let prev_ok = lower
                .get(..start)
                .and_then(|s| s.chars().next_back())
                .is_none_or(|c| !c.is_ascii_alphanumeric());
            if !prev_ok {
                continue;
            }
            let rest = lower.get(end..).unwrap_or_default();
            let skip = rest
                .find(|c: char| !matches!(c, ' ' | '\t' | '"' | '\''))
                .unwrap_or(rest.len());
            if matches!(
                rest.get(skip..).and_then(|r| r.chars().next()),
                Some(':' | '=')
            ) {
                found = true;
                push_value(&mut values, value_at(text, end + skip + 1));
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
                found = true;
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
            found = true;
            values.push(tok);
        }
    }
    for card in card_numbers(text) {
        found = true;
        values.push(card);
    }
    for tok in
        text.split(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '+' | '/' | '=' | '_')))
    {
        if high_entropy_secret(tok) {
            found = true;
            values.push(tok.to_owned());
        }
    }
    found.then_some(values)
}

/// Whether the text holds a credential. See [`credential_values`].
pub fn looks_like_credential(text: &str) -> bool {
    credential_values(text).is_some()
}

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

/// Card numbers: every chain of digit groups joined by spaces, dashes or dots is searched in
/// windows of 13 to 19 digits, so a card next to another number ("4111 1111 1111 1111 2026",
/// "qty 2 4111 …") is still found. Returns the matching digit windows.
fn card_numbers(text: &str) -> Vec<String> {
    let chars: Vec<char> = text.chars().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        if !chars.get(i).is_some_and(char::is_ascii_digit) {
            i += 1;
            continue;
        }
        let mut digits: Vec<u32> = Vec::new();
        let mut j = i;
        while let Some(&c) = chars.get(j) {
            if let Some(d) = c.to_digit(10) {
                digits.push(d);
                j += 1;
            } else if matches!(c, ' ' | '-' | '.')
                && chars.get(j + 1).is_some_and(char::is_ascii_digit)
            {
                j += 1;
            } else {
                break;
            }
        }
        for len in 13..=19 {
            for w in digits.windows(len) {
                if luhn(w) {
                    out.push(w.iter().filter_map(|d| char::from_digit(*d, 10)).collect());
                }
            }
        }
        i = j.max(i + 1);
    }
    out
}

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
