use super::model::{Kind, Source};
use super::view::{resolve, MemoryView};
use crate::scope::{Action, Caller, PolicyGate, Settings, Target};
use std::collections::BTreeSet;

const STOP: &[&str] = &[
    "the", "a", "an", "is", "are", "was", "were", "of", "to", "in", "on", "for", "and", "or",
    "what", "which", "who", "when", "how", "do", "does", "did", "my", "me", "where", "why", "that",
    "this", "with", "it", "be", "by", "at", "from", "there",
];

/// The content words of a text: lowercase alphanumeric runs of two or more characters, without stop words.
pub fn tokens(text: &str) -> BTreeSet<String> {
    text.split(|c: char| !c.is_alphanumeric())
        .map(str::to_lowercase)
        .filter(|t| t.chars().count() >= 2 && !STOP.contains(&t.as_str()))
        .collect()
}

/// A semantic similarity (cosine) below this counts as no match. An index always returns some similarity,
/// even between unrelated texts; without a floor, that noise makes every item a hit. Provisional until a real
/// embedding model is chosen (owner approval needed); calibrated here against the synthetic test embedder, whose
/// unrelated-pair collisions measured 0.22 to 0.24 at 64 dimensions, while a shared-word match is 0.5 or more.
pub const SEMANTIC_FLOOR: f64 = 0.3;

pub struct Query<'a> {
    /// The account asking. Items of other accounts are never candidates.
    pub viewer: &'a str,
    /// What is asking, for the policy gate.
    pub caller: &'a Caller,
    pub settings: &'a Settings,
    pub text: &'a str,
    pub now_ms: i64,
    pub limit: usize,
    /// Only these kinds (`None`: all seven).
    pub kinds: Option<&'a [Kind]>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Hit {
    pub id: String,
    pub kind: Kind,
    pub scope: Target,
    pub source: Source,
    pub at_ms: i64,
    pub text: String,
    /// How well the item matches the question, 0..1 (lexical, or the mean of lexical and semantic).
    pub relevance: f64,
    /// Relevance times the pin and recency factors: the ranking key.
    pub score: f64,
}

impl MemoryView {
    /// Retrieve and rank. A candidate is the viewer's own live item that wins its conflict, in a scope the policy
    /// gate lets the caller read, in a wanted kind, with relevance above zero. Ranked by score, then id.
    pub fn search(&self, q: &Query<'_>) -> Vec<Hit> {
        let want = tokens(q.text);
        if want.is_empty() || q.limit == 0 {
            return Vec::new();
        }
        let live = self
            .items
            .values()
            .filter(|i| i.owner() == q.viewer && i.live(q.now_ms));
        let mut hits: Vec<Hit> = resolve(live)
            .into_iter()
            .filter(|i| q.kinds.is_none_or(|k| k.contains(&i.kind)))
            .filter(|i| {
                PolicyGate::check(q.caller, Some(q.settings), Action::Read, &i.prov.scope).allowed()
            })
            .filter_map(|i| {
                let mut have = tokens(&i.text);
                if let Some(s) = &i.subject {
                    have.extend(tokens(s));
                }
                let lex =
                    want.iter().filter(|t| have.contains(*t)).count() as f64 / want.len() as f64;
                let relevance = match self.semantic(q.viewer, &i.id, q.text) {
                    Some(sem) => 0.5 * lex + 0.5 * if sem >= SEMANTIC_FLOOR { sem } else { 0.0 },
                    None => lex,
                };
                if relevance <= 0.0 {
                    return None;
                }
                let age_days = (q.now_ms - i.prov.at_ms).max(0) as f64 / 86_400_000.0;
                let recency = 1.0 / (1.0 + age_days / 365.0);
                let pin = if i.pinned { 1.25 } else { 1.0 };
                Some(Hit {
                    id: i.id.clone(),
                    kind: i.kind,
                    scope: i.prov.scope.clone(),
                    source: i.prov.source,
                    at_ms: i.prov.at_ms,
                    text: i.text.clone(),
                    relevance,
                    score: relevance * pin * recency,
                })
            })
            .collect();
        hits.sort_by(|a, b| b.score.total_cmp(&a.score).then_with(|| a.id.cmp(&b.id)));
        hits.truncate(q.limit);
        hits
    }
}
