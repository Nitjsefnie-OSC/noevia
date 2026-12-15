//! The allowlisted context packet (BORROWED-INTELLIGENCE.md: "Build the smallest relevant packet
//! from the goal, evidence, constraints, prior attempts and expected result").
//!
//! A packet is built per request from the items the harness offers, and an item gets in only if
//! every rule passes: it is not Diary data, not held Brain data, belongs to the grant's project,
//! sits in a category the grant names, and holds no credential. Everything else is *withheld* and
//! recorded as id + category + reason, never its text. The texts of withheld items also become the
//! packet's deny list: an allowed item that quotes one is withheld too, and [`crate::boundary`]
//! scans the final bytes for them again, so a denied marker cannot ride out inside an allowed field.

use std::collections::hash_map::DefaultHasher;
use std::collections::HashSet;
use std::hash::{Hash, Hasher};

use prompt_framing::js::units;
use prompt_framing::json::Value;
use provider_egress::{egress_refusal, Provider, PRIVATE_TOOLBOXES};

use crate::grant::{BorrowGrant, Category};

/// Where an item came from. All the fields default to "no special origin".
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Origin {
    /// The storage space (`diary…` spaces are the sealed Diary).
    pub space_id: String,
    /// The project the item was read from, as the Diary rule compares it.
    pub project_id: String,
    /// The toolbox that produced a tool output.
    pub toolbox: Option<String>,
    /// Read from the Brain store. Held while [`Policy::brain_egress_released`] is false.
    pub brain: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContextItem {
    pub id: String,
    pub category: Category,
    /// The project the item belongs to; must equal the grant's project.
    pub project: String,
    pub text: String,
    pub origin: Origin,
}

/// What the harness wants to send, before any grant is applied.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BorrowRequest {
    pub account: String,
    pub project: String,
    pub purpose: String,
    pub items: Vec<ContextItem>,
}

/// The hold state of the existing restrictions. The default is the current state of the product:
/// Brain egress held, no Diary project exempted. Nothing in this crate flips it.
#[derive(Debug, Clone, Default)]
pub struct Policy {
    pub brain_egress_released: bool,
    /// The Diary project's id, when the host knows it (the second arm of the Diary rule).
    pub diary_project_id: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WithheldReason {
    /// Diary data is never eligible.
    Diary,
    /// Brain data while the Brain egress hold stands.
    BrainHeld,
    ProjectMismatch,
    CategoryNotGranted,
    /// Looks like a password, key, token or card number.
    Credential,
    /// Quotes the text of a withheld item.
    Quotes,
}

impl WithheldReason {
    pub fn as_str(self) -> &'static str {
        match self {
            WithheldReason::Diary => "diary",
            WithheldReason::BrainHeld => "brain_held",
            WithheldReason::ProjectMismatch => "project_mismatch",
            WithheldReason::CategoryNotGranted => "category_not_granted",
            WithheldReason::Credential => "credential",
            WithheldReason::Quotes => "quotes_withheld",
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

/// Text that must never reach the wire, kept as the full text, its long tokens (ids, markers) and
/// 24-character shingles, so a verbatim excerpt is caught as well as a whole copy. Its `Debug`
/// hides everything. Paraphrase is not detectable by construction; that is why the *category*
/// grant, not this scan, is the primary control and this is the second line.
#[derive(Clone, Default)]
pub(crate) struct Deny {
    strings: Vec<String>,
    shingles: HashSet<u64>,
}

impl std::fmt::Debug for Deny {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Deny(<redacted>)")
    }
}

/// Characters per shingle, and how much of a text is shingled (bounds the work).
const SHINGLE: usize = 24;
const SHINGLE_SPAN: usize = 64 * 1024;
const MIN_TOKEN_LEN: usize = 12;

fn shingle_hash(w: &[char]) -> u64 {
    let mut h = DefaultHasher::new();
    w.hash(&mut h);
    h.finish()
}

impl Deny {
    fn add(&mut self, text: &str) {
        let t = text.trim();
        if t.len() >= MIN_DENY_LEN {
            self.strings.push(t.to_owned());
        }
        for tok in t.split_whitespace() {
            let tok = tok.trim_matches(|c: char| !c.is_alphanumeric());
            if tok.len() >= MIN_TOKEN_LEN {
                self.strings.push(tok.to_owned());
            }
        }
        let chars: Vec<char> = t.chars().take(SHINGLE_SPAN).collect();
        for w in chars.windows(SHINGLE) {
            self.shingles.insert(shingle_hash(w));
        }
    }

    fn hits(&self, text: &str) -> bool {
        if self.strings.iter().any(|d| text.contains(d.as_str())) {
            return true;
        }
        if self.shingles.is_empty() {
            return false;
        }
        let chars: Vec<char> = text.chars().take(4 * SHINGLE_SPAN).collect();
        chars
            .windows(SHINGLE)
            .any(|w| self.shingles.contains(&shingle_hash(w)))
    }
}

#[derive(Debug, Clone)]
pub struct Packet {
    pub items: Vec<ContextItem>,
    pub withheld: Vec<Withheld>,
    pub(crate) denied: Deny,
}

/// Shortest withheld text that joins the deny list; shorter strings would match everywhere.
const MIN_DENY_LEN: usize = 8;

/// Diary data by origin: the same rule the chat uses for external providers
/// (`provider_egress::egress_refusal`), plus the private toolbox names, plus a case-insensitive
/// space check so `Diary-…` cannot slip past the lower-case test.
fn is_diary(o: &Origin, policy: &Policy) -> bool {
    let external = Provider {
        external: true,
        ..Provider::default()
    };
    let diary_project = match &policy.diary_project_id {
        Some(id) => Value::Str(units(id)),
        None => Value::Null,
    };
    egress_refusal(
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
    let mut items = Vec::new();
    let mut withheld = Vec::new();
    let mut denied = Deny::default();
    for it in &req.items {
        let reason = if is_diary(&it.origin, policy) {
            Some(WithheldReason::Diary)
        } else if it.origin.brain && !policy.brain_egress_released {
            Some(WithheldReason::BrainHeld)
        } else if it.project != grant.project {
            Some(WithheldReason::ProjectMismatch)
        } else if !grant.categories.contains(&it.category) {
            Some(WithheldReason::CategoryNotGranted)
        } else if looks_like_credential(&it.text) {
            Some(WithheldReason::Credential)
        } else {
            None
        };
        match reason {
            None => items.push(it.clone()),
            Some(reason) => {
                withheld.push(Withheld {
                    id: it.id.clone(),
                    category: it.category,
                    reason,
                });
                denied.add(&it.text);
            }
        }
    }
    // An allowed item that quotes withheld text is itself withheld.
    let mut kept = Vec::with_capacity(items.len());
    for it in items {
        if denied.hits(&it.text) {
            withheld.push(Withheld {
                id: it.id.clone(),
                category: it.category,
                reason: WithheldReason::Quotes,
            });
            denied.add(&it.text);
        } else {
            kept.push(it);
        }
    }
    Packet {
        items: kept,
        withheld,
        denied,
    }
}

impl Packet {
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

    /// Whether `bytes` hold any withheld text, raw or JSON-escaped. The last check before sending.
    pub fn leaks_into(&self, bytes: &[u8]) -> bool {
        let text = String::from_utf8_lossy(bytes);
        if self.denied.hits(&text) {
            return true;
        }
        self.denied.strings.iter().any(|d| {
            let escaped = serde_json::to_string(d)
                .map(|e| e.trim_matches('"').to_owned())
                .unwrap_or_default();
            !escaped.is_empty() && escaped != *d && text.contains(&escaped)
        })
    }
}

/// Passwords, keys, bearer tokens and card numbers never go to a model (the design: "Never expose
/// passwords, card details or raw credentials to models"). Deliberately blunt: a false positive
/// withholds an item, a miss would not.
pub fn looks_like_credential(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    if lower.contains("-----begin ")
        || lower.contains("bearer ")
        || lower.contains("password=")
        || lower.contains("password:")
        || lower.contains("passwd=")
        || lower.contains("api_key")
        || lower.contains("apikey=")
        || lower.contains("secret=")
        || lower.contains("authorization:")
    {
        return true;
    }
    // sk-… style keys: "sk-" then 16+ key characters.
    let bytes = text.as_bytes();
    let mut i = 0;
    while let Some(pos) = text.get(i..).and_then(|t| t.find("sk-")) {
        let start = i + pos + 3;
        let run = bytes
            .get(start..)
            .map(|b| {
                b.iter()
                    .take_while(|c| c.is_ascii_alphanumeric() || **c == b'_' || **c == b'-')
                    .count()
            })
            .unwrap_or(0);
        if run >= 16 {
            return true;
        }
        i = start;
    }
    has_card_number(text)
}

/// A 13-19 digit run (spaces and dashes allowed between digits) that passes the Luhn check.
fn has_card_number(text: &str) -> bool {
    let mut digits: Vec<u32> = Vec::new();
    let flush = |digits: &mut Vec<u32>| -> bool {
        let hit = (13..=19).contains(&digits.len()) && luhn(digits);
        digits.clear();
        hit
    };
    for c in text.chars() {
        if let Some(d) = c.to_digit(10) {
            digits.push(d);
        } else if (c == ' ' || c == '-') && !digits.is_empty() {
            continue;
        } else if flush(&mut digits) {
            return true;
        }
    }
    flush(&mut digits)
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
