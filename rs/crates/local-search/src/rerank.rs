//! CPU reranker integration (TEI `POST /rerank`, matching `compose.rerank.yaml`) plus a
//! deterministic pure-CPU lexical BM25-style fallback scorer when TEI is unavailable or times out.

use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::time::Duration;

/// Maximum response body accepted from the TEI reranker (1 MiB).
pub const RERANK_BODY_CAP_BYTES: usize = 1024 * 1024;
/// Maximum characters per document sent to the reranker.
pub const RERANK_MAX_DOC_CHARS: usize = 4_000;

#[derive(Serialize)]
struct TeiRerankRequest<'a> {
    query: &'a str,
    texts: Vec<String>,
    truncate: bool,
    raw_scores: bool,
}

#[derive(Deserialize)]
struct TeiRerankRow {
    index: usize,
    score: f64,
}

/// Errors returned by the TEI reranker client (internal error codes only; never logs user text).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RerankError {
    Timeout,
    Http(u16),
    Transport,
    Malformed,
}

/// Call a local CPU TEI reranker (`POST {base_url}/rerank`).
///
/// Mirrors `core/server/decision/backends.cjs` `teiRerankBackend`: expects an array of
/// `{ index, score }` with exactly one unique finite score per input text.
pub async fn tei_rerank(
    client: &reqwest::Client,
    base_url: &str,
    query: &str,
    docs: &[String],
    timeout: Duration,
) -> Result<Vec<f64>, RerankError> {
    if docs.is_empty() {
        return Ok(Vec::new());
    }
    let trimmed = base_url.trim_end_matches('/').trim_end_matches("/v1");
    let endpoint = format!("{trimmed}/rerank");
    let texts: Vec<String> = docs
        .iter()
        .map(|d| d.chars().take(RERANK_MAX_DOC_CHARS).collect())
        .collect();
    let payload = TeiRerankRequest {
        query,
        texts,
        truncate: true,
        raw_scores: false,
    };

    let body_bytes = serde_json::to_vec(&payload).map_err(|_| RerankError::Malformed)?;
    let run = async {
        let mut res = client
            .post(&endpoint)
            .header("content-type", "application/json")
            .body(body_bytes)
            .send()
            .await
            .map_err(|_| RerankError::Transport)?;
        let status = res.status();
        if !status.is_success() {
            return Err(RerankError::Http(status.as_u16()));
        }
        let mut body: Vec<u8> = Vec::new();
        while let Some(chunk) = res.chunk().await.map_err(|_| RerankError::Transport)? {
            if body.len().saturating_add(chunk.len()) > RERANK_BODY_CAP_BYTES {
                return Err(RerankError::Malformed);
            }
            body.extend_from_slice(&chunk);
        }
        let rows: Vec<TeiRerankRow> =
            serde_json::from_slice(&body).map_err(|_| RerankError::Malformed)?;
        if rows.len() != docs.len() {
            return Err(RerankError::Malformed);
        }
        let mut scores = vec![None; docs.len()];
        for row in rows {
            if !row.score.is_finite() {
                return Err(RerankError::Malformed);
            }
            let slot = scores.get_mut(row.index).ok_or(RerankError::Malformed)?;
            if slot.is_some() {
                return Err(RerankError::Malformed);
            }
            *slot = Some(row.score);
        }
        scores
            .into_iter()
            .collect::<Option<Vec<f64>>>()
            .ok_or(RerankError::Malformed)
    };

    tokio::time::timeout(timeout, run)
        .await
        .map_err(|_| RerankError::Timeout)?
}

const STOPWORDS: &[&str] = &[
    "a", "an", "and", "are", "as", "at", "be", "by", "for", "from", "has", "have", "how", "in",
    "is", "it", "its", "of", "on", "or", "that", "the", "this", "to", "was", "what", "when",
    "where", "which", "who", "why", "with",
];

fn tokenize(text: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut cur = String::new();
    for ch in text.chars() {
        if ch.is_alphanumeric() {
            for lc in ch.to_lowercase() {
                cur.push(lc);
            }
        } else if !cur.is_empty() {
            if cur.len() > 1 && !STOPWORDS.contains(&cur.as_str()) {
                tokens.push(std::mem::take(&mut cur));
            } else {
                cur.clear();
            }
        }
    }
    if cur.len() > 1 && !STOPWORDS.contains(&cur.as_str()) {
        tokens.push(cur);
    }
    tokens
}

fn bigrams(tokens: &[String]) -> HashSet<String> {
    let mut set = HashSet::new();
    for pair in tokens.windows(2) {
        if let (Some(a), Some(b)) = (pair.first(), pair.get(1)) {
            set.insert(format!("{a} {b}"));
        }
    }
    set
}

/// Deterministic, pure-CPU BM25 + bigram fallback scorer used when the TEI reranker is not
/// configured, unreachable, or exceeds its latency budget. Returns normalized scores in `[0.0, 1.0]`.
pub fn lexical_rerank_scores(query: &str, docs: &[String]) -> Vec<f64> {
    if docs.is_empty() {
        return Vec::new();
    }
    let q_tokens = tokenize(query);
    if q_tokens.is_empty() {
        return vec![0.0; docs.len()];
    }
    let q_unique: Vec<String> = {
        let mut seen = HashSet::new();
        q_tokens
            .iter()
            .filter(|t| seen.insert((*t).clone()))
            .cloned()
            .collect()
    };
    let q_bigrams = bigrams(&q_tokens);

    let doc_tokens: Vec<Vec<String>> = docs.iter().map(|d| tokenize(d)).collect();
    let n = docs.len() as f64;
    let avg_dl = (doc_tokens.iter().map(Vec::len).sum::<usize>() as f64 / n).max(1.0);

    let mut df: HashMap<&str, usize> = HashMap::new();
    for qt in &q_unique {
        let count = doc_tokens
            .iter()
            .filter(|dt| dt.iter().any(|t| t == qt))
            .count();
        df.insert(qt.as_str(), count);
    }

    let k1 = 1.5_f64;
    let b = 0.75_f64;
    let mut raw_scores = Vec::with_capacity(docs.len());

    for dt in &doc_tokens {
        let dl = dt.len() as f64;
        let mut tf: HashMap<&str, usize> = HashMap::new();
        for t in dt {
            *tf.entry(t.as_str()).or_insert(0) += 1;
        }
        let mut bm25 = 0.0_f64;
        let mut matched_terms = 0usize;
        for qt in &q_unique {
            let f = *tf.get(qt.as_str()).unwrap_or(&0) as f64;
            if f > 0.0 {
                matched_terms += 1;
                let doc_freq = *df.get(qt.as_str()).unwrap_or(&0) as f64;
                let idf = ((n - doc_freq + 0.5) / (doc_freq + 0.5) + 1.0).ln();
                bm25 += idf * ((f * (k1 + 1.0)) / (f + k1 * (1.0 - b + b * dl / avg_dl)));
            }
        }
        let coverage = matched_terms as f64 / q_unique.len() as f64;
        let phrase_bonus = if q_bigrams.is_empty() {
            0.0
        } else {
            let db = bigrams(dt);
            let hits = q_bigrams.intersection(&db).count();
            (hits as f64 / q_bigrams.len() as f64) * 1.5
        };
        raw_scores.push(bm25 + coverage * 1.2 + phrase_bonus);
    }

    let max_score = raw_scores.iter().copied().fold(0.0_f64, f64::max);
    if max_score <= 0.0 {
        return vec![0.0; docs.len()];
    }
    raw_scores.into_iter().map(|s| s / max_score).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lexical_scorer_prefers_relevant_passage() {
        let docs = vec![
            "Buy cheap shoes online today sale discount".to_owned(),
            "Rust async tokio timeout cancels slow futures cleanly".to_owned(),
            "Tokio runtime configuration for async Rust servers".to_owned(),
        ];
        let scores = lexical_rerank_scores("rust async tokio timeout", &docs);
        assert_eq!(scores.len(), 3);
        assert!(scores.get(1) > scores.first());
        assert!(scores.get(1) > scores.get(2));
    }
}
