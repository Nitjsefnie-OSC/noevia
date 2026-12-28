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

const BM25_K1: f64 = 1.5;
const BM25_B: f64 = 0.75;
const COVERAGE_WEIGHT: f64 = 1.2;
const PHRASE_BONUS_WEIGHT: f64 = 1.5;
const TMM_DENOM_FLOOR_FACTOR: f64 = 0.5;

/// Opt-in environment flag enabling Theoretical Min-Max (TMM) bounded normalization and
/// positive-floored smooth pool-IDF in [`lexical_rerank_scores`].
///
/// Strictly requires `"1"`. Unset, empty, `"0"`, `"true"`, or any other value keeps the
/// legacy scorer active (100% OFF by default).
pub const TMM_RERANK_ENV: &str = "NOEVIA_LOCAL_SEARCH_TMM_RERANK";

fn parse_tmm_rerank_flag(raw: Option<&str>) -> bool {
    matches!(raw, Some("1"))
}

/// Returns `true` only when [`TMM_RERANK_ENV`] (`NOEVIA_LOCAL_SEARCH_TMM_RERANK`) is set to
/// strictly `"1"`.
pub fn tmm_rerank_enabled() -> bool {
    parse_tmm_rerank_flag(std::env::var(TMM_RERANK_ENV).ok().as_deref())
}

fn tmm_pool_idf(n: f64, doc_freq: f64) -> f64 {
    if !n.is_finite() || !doc_freq.is_finite() || n <= 0.0 {
        return 1.0;
    }
    let clamped_df = doc_freq.clamp(0.0, n);
    let ratio = (n - clamped_df + 0.5) / (clamped_df + 0.5) + 1.0;
    if !ratio.is_finite() || ratio <= 0.0 {
        return 1.0;
    }
    let idf = 1.0 + ratio.ln();
    if idf.is_finite() && idf > 0.0 {
        idf
    } else {
        1.0
    }
}

/// Deterministic, pure-CPU BM25 + bigram fallback scorer used when the TEI reranker is not
/// configured, unreachable, or exceeds its latency budget. Returns normalized scores in `[0.0, 1.0]`.
///
/// Behavior is controlled by [`TMM_RERANK_ENV`] (`NOEVIA_LOCAL_SEARCH_TMM_RERANK`): strictly `"1"`
/// enables TMM bounded normalization and positive-floored pool-IDF; all other values preserve the
/// legacy scorer byte-for-byte.
pub fn lexical_rerank_scores(query: &str, docs: &[String]) -> Vec<f64> {
    lexical_rerank_scores_with_tmm(query, docs, tmm_rerank_enabled())
}

#[cfg(test)]
fn lexical_rerank_scores_from_lookup(
    query: &str,
    docs: &[String],
    get: &impl Fn(&str) -> Option<String>,
) -> Vec<f64> {
    let use_tmm = parse_tmm_rerank_flag(get(TMM_RERANK_ENV).as_deref());
    lexical_rerank_scores_with_tmm(query, docs, use_tmm)
}

/// Pure-function lexical fallback reranker supporting explicit selection between legacy
/// max-normalization (`use_tmm = false`) and Theoretical Min-Max bounded normalization with
/// positive-floored smooth pool-IDF (`use_tmm = true`).
pub fn lexical_rerank_scores_with_tmm(query: &str, docs: &[String], use_tmm: bool) -> Vec<f64> {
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

    let k1 = BM25_K1;
    let b = BM25_B;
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
                let idf = if use_tmm {
                    tmm_pool_idf(n, doc_freq)
                } else {
                    ((n - doc_freq + 0.5) / (doc_freq + 0.5) + 1.0).ln()
                };
                bm25 += idf * ((f * (k1 + 1.0)) / (f + k1 * (1.0 - b + b * dl / avg_dl)));
            }
        }
        let coverage = matched_terms as f64 / q_unique.len() as f64;
        let phrase_bonus = if q_bigrams.is_empty() {
            0.0
        } else {
            let db = bigrams(dt);
            let hits = q_bigrams.intersection(&db).count();
            (hits as f64 / q_bigrams.len() as f64) * PHRASE_BONUS_WEIGHT
        };
        raw_scores.push(bm25 + coverage * COVERAGE_WEIGHT + phrase_bonus);
    }

    if !use_tmm {
        let max_score = raw_scores.iter().copied().fold(0.0_f64, f64::max);
        if max_score <= 0.0 {
            return vec![0.0; docs.len()];
        }
        return raw_scores.into_iter().map(|s| s / max_score).collect();
    }

    let s_max_th = {
        let bm25_max: f64 = q_unique
            .iter()
            .map(|qt| {
                let doc_freq = *df.get(qt.as_str()).unwrap_or(&0) as f64;
                tmm_pool_idf(n, doc_freq) * (k1 + 1.0)
            })
            .sum();
        let phrase_max = if q_bigrams.is_empty() {
            0.0
        } else {
            PHRASE_BONUS_WEIGHT
        };
        bm25_max + COVERAGE_WEIGHT + phrase_max
    };

    let max_score = raw_scores
        .iter()
        .copied()
        .filter(|s| s.is_finite())
        .fold(0.0_f64, f64::max);
    if !max_score.is_finite() || max_score <= 0.0 || !s_max_th.is_finite() || s_max_th <= 0.0 {
        return vec![0.0; docs.len()];
    }
    let denom = max_score.max(TMM_DENOM_FLOOR_FACTOR * s_max_th);
    if !denom.is_finite() || denom <= 0.0 {
        return vec![0.0; docs.len()];
    }

    raw_scores
        .into_iter()
        .map(|s| {
            if !s.is_finite() || s <= 0.0 {
                0.0
            } else {
                let norm = s / denom;
                if norm.is_finite() {
                    norm.clamp(0.0, 1.0)
                } else {
                    0.0
                }
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn legacy_reference_scores(query: &str, docs: &[String]) -> Vec<f64> {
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

    fn assert_scores_bit_equal(actual: &[f64], expected: &[f64]) {
        assert_eq!(actual.len(), expected.len());
        for (a, e) in actual.iter().zip(expected.iter()) {
            assert_eq!(
                a.to_bits(),
                e.to_bits(),
                "expected bit-identical score {e}, got {a}"
            );
        }
    }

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

    #[test]
    fn tmm_flag_strictly_requires_exact_one() {
        assert!(parse_tmm_rerank_flag(Some("1")));
        for off_val in [
            None,
            Some(""),
            Some("0"),
            Some("true"),
            Some("TRUE"),
            Some("yes"),
            Some("on"),
            Some(" 1 "),
            Some(" 1"),
            Some("1 "),
            Some("1\n"),
            Some("11"),
        ] {
            assert!(
                !parse_tmm_rerank_flag(off_val),
                "flag value {off_val:?} must keep TMM OFF"
            );
        }
    }

    #[test]
    fn legacy_off_parity_is_bit_for_bit_identical() {
        let cases: &[(&str, Vec<String>)] = &[
            (
                "rust async tokio timeout",
                vec![
                    "Buy cheap shoes online today sale discount".to_owned(),
                    "Rust async tokio timeout cancels slow futures cleanly".to_owned(),
                    "Tokio runtime configuration for async Rust servers".to_owned(),
                ],
            ),
            (
                "kubernetes ingress certmanager tls renewal",
                vec![
                    "fresh baked sourdough bread recipe starter".to_owned(),
                    "garden tomato soil watering schedule".to_owned(),
                    "library card annual renewal fee notice".to_owned(),
                ],
            ),
            (
                "rust rust rust",
                vec![
                    "rust compiler borrow checker".to_owned(),
                    "rust rust double mention".to_owned(),
                    String::new(),
                ],
            ),
            ("", vec!["some document".to_owned()]),
        ];

        for (query, docs) in cases {
            let expected = legacy_reference_scores(query, docs);
            let direct_off = lexical_rerank_scores_with_tmm(query, docs, false);
            assert_scores_bit_equal(&direct_off, &expected);

            for env_val in [None, Some(""), Some("0"), Some("true"), Some(" 1 ")] {
                let via_lookup = lexical_rerank_scores_from_lookup(query, docs, &|k| {
                    if k == TMM_RERANK_ENV {
                        env_val.map(str::to_owned)
                    } else {
                        None
                    }
                });
                assert_scores_bit_equal(&via_lookup, &expected);
            }

            if std::env::var(TMM_RERANK_ENV).ok().as_deref() != Some("1") {
                let default_out = lexical_rerank_scores(query, docs);
                assert_scores_bit_equal(&default_out, &expected);
            }
        }
    }

    #[test]
    fn tmm_prevents_confidence_inflation_on_weak_single_term_match() {
        let query = "kubernetes ingress certmanager tls renewal";
        let docs = vec![
            "library membership annual renewal policy overview".to_owned(),
            "fresh sourdough bread recipe flour water starter".to_owned(),
            "autumn hiking trails mountain ridge trailhead map".to_owned(),
            "classic wooden guitar acoustic strings tuning pegs".to_owned(),
            "espresso roast beans grind size brewing temperature".to_owned(),
            "winter coat wool lining stitched pockets collar".to_owned(),
            "bicycle tire pressure pump valve repair patch".to_owned(),
            "indoor succulent plants ceramic pots sunlight soil".to_owned(),
            "ceramic mug kiln glaze firing pottery studio".to_owned(),
            "chess opening strategy knight bishop endgame study".to_owned(),
        ];

        let legacy = lexical_rerank_scores_with_tmm(query, &docs, false);
        let tmm = lexical_rerank_scores_with_tmm(query, &docs, true);
        let via_env_on = lexical_rerank_scores_from_lookup(query, &docs, &|k| {
            (k == TMM_RERANK_ENV).then(|| "1".to_owned())
        });
        assert_scores_bit_equal(&tmm, &via_env_on);

        let legacy_first = legacy.first().copied().unwrap_or(-1.0);
        let tmm_first = tmm.first().copied().unwrap_or(-1.0);
        assert!(
            (legacy_first - 1.0).abs() < 1e-12,
            "legacy scorer inflates weak 1-of-5 match to 1.0, got {legacy_first}"
        );
        assert!(
            tmm_first > 0.0 && tmm_first < 0.35,
            "TMM scorer must keep weak 1-of-5 match below 0.35, got {tmm_first}"
        );
        for s in tmm.iter().skip(1) {
            assert_eq!(s.to_bits(), 0.0_f64.to_bits());
        }
    }

    #[test]
    fn tmm_fixes_small_pool_idf_inversion() {
        let query = "sqlite vacuum notes";
        let docs = vec![
            "sqlite vacuum sqlite vacuum sqlite vacuum compaction".to_owned(),
            "sqlite random grocery shopping notes list today".to_owned(),
            "sqlite vacuum table index page maintenance".to_owned(),
            "sqlite vacuum storage fragmentation cleanup guide".to_owned(),
            "sqlite vacuum wal checkpoint disk space".to_owned(),
            "sqlite vacuum pragmatic database performance tuning".to_owned(),
            "sqlite vacuum incremental freelist reclaim bytes".to_owned(),
            "sqlite vacuum transactional safety backup plan".to_owned(),
            "sqlite vacuum schema rebuild temporary file".to_owned(),
            "sqlite vacuum benchmark latency measurement report".to_owned(),
        ];

        let legacy = lexical_rerank_scores_with_tmm(query, &docs, false);
        let tmm = lexical_rerank_scores_with_tmm(query, &docs, true);

        let legacy_core = legacy.first().copied().unwrap_or(0.0);
        let legacy_stray = legacy.get(1).copied().unwrap_or(0.0);
        assert!(
            legacy_stray > legacy_core,
            "legacy pool-IDF demonstrates inversion: stray ({legacy_stray}) > core ({legacy_core})"
        );

        let tmm_core = tmm.first().copied().unwrap_or(0.0);
        let tmm_stray = tmm.get(1).copied().unwrap_or(0.0);
        assert!(
            tmm_core > tmm_stray,
            "TMM floored pool-IDF must rank core-term-rich doc ({tmm_core}) above stray-word doc ({tmm_stray})"
        );
        for s in &tmm {
            assert!(s.is_finite() && (0.0..=1.0).contains(s));
        }
    }

    #[test]
    fn tmm_strong_full_match_stays_well_calibrated() {
        let query = "rust async tokio timeout";
        let docs = vec![
            "rust async tokio timeout cancels slow futures cleanly".to_owned(),
            "tokio runtime configuration for async rust servers".to_owned(),
            "buy cheap shoes online today sale discount".to_owned(),
            "python django template rendering middleware docs".to_owned(),
        ];

        let tmm = lexical_rerank_scores_with_tmm(query, &docs, true);
        let best = tmm.first().copied().unwrap_or(0.0);
        let partial = tmm.get(1).copied().unwrap_or(0.0);
        let off_topic = tmm.get(2).copied().unwrap_or(-1.0);

        assert!(
            (0.85..=1.0).contains(&best),
            "full query + bigram match should calibrate in [0.85, 1.0], got {best}"
        );
        assert!(
            best > partial,
            "full match ({best}) must beat partial ({partial})"
        );
        assert!(partial > 0.0);
        assert_eq!(off_topic.to_bits(), 0.0_f64.to_bits());
    }

    #[test]
    fn tmm_edge_cases_and_bounds() {
        // Empty docs.
        assert!(lexical_rerank_scores_with_tmm("rust tokio", &[], true).is_empty());

        // Empty, whitespace, punctuation-only, and stopword-only queries.
        let sample_docs = vec!["rust async runtime".to_owned(), "tokio server".to_owned()];
        for empty_q in ["", "   ", "!!! ??? --- ...", "the and is of for"] {
            let scores = lexical_rerank_scores_with_tmm(empty_q, &sample_docs, true);
            assert_eq!(scores, vec![0.0, 0.0]);
        }

        // Single-term query.
        let single_q = lexical_rerank_scores_with_tmm(
            "rust",
            &["rust compiler".to_owned(), "python interpreter".to_owned()],
            true,
        );
        let s0 = single_q.first().copied().unwrap_or(0.0);
        let s1 = single_q.get(1).copied().unwrap_or(-1.0);
        assert!((0.85..=1.0).contains(&s0), "single-term match got {s0}");
        assert_eq!(s1.to_bits(), 0.0_f64.to_bits());

        // Duplicate query terms must not inflate S_max_th with repetition count.
        let dup_docs = vec![
            "rust async memory safety".to_owned(),
            "go goroutines channels".to_owned(),
        ];
        let dup_two = lexical_rerank_scores_with_tmm("rust rust", &dup_docs, true);
        let dup_five = lexical_rerank_scores_with_tmm("rust rust rust rust rust", &dup_docs, true);
        assert_scores_bit_equal(&dup_two, &dup_five);
        for s in &dup_five {
            assert!(s.is_finite() && (0.0..=1.0).contains(s));
        }

        // docs.len() == 1: both full match and weak 1-of-5 match.
        let one_full =
            lexical_rerank_scores_with_tmm("rust tokio", &["rust tokio runtime".to_owned()], true);
        let one_full_score = one_full.first().copied().unwrap_or(0.0);
        assert!(
            (0.85..=1.0).contains(&one_full_score),
            "single-doc full match got {one_full_score}"
        );
        let one_weak = lexical_rerank_scores_with_tmm(
            "alpha bravo charlie delta echo",
            &["echo unrelated text here".to_owned()],
            true,
        );
        let one_weak_score = one_weak.first().copied().unwrap_or(0.0);
        assert!(
            one_weak_score > 0.0 && one_weak_score < 0.35,
            "single-doc 1-of-5 weak match should stay < 0.35, got {one_weak_score}"
        );

        // Empty doc strings (avgdl == 0.0 before clamping).
        let empty_docs = vec![String::new(), "   !!! ".to_owned(), String::new()];
        let empty_doc_scores = lexical_rerank_scores_with_tmm("rust tokio", &empty_docs, true);
        assert_eq!(empty_doc_scores, vec![0.0, 0.0, 0.0]);

        // Unicode / CJK and accented Latin tokens.
        let unicode_docs = vec![
            "東京 検索 アルゴリズム 解説".to_owned(),
            "大阪 天気 予報 週末".to_owned(),
            "café résumé naïve documentation".to_owned(),
        ];
        let cjk_scores = lexical_rerank_scores_with_tmm("東京 検索", &unicode_docs, true);
        assert!(cjk_scores.first() > cjk_scores.get(1));
        for s in &cjk_scores {
            assert!(s.is_finite() && (0.0..=1.0).contains(s));
        }
        let latin_scores = lexical_rerank_scores_with_tmm("café résumé", &unicode_docs, true);
        assert!(latin_scores.get(2) > latin_scores.first());
        for s in &latin_scores {
            assert!(s.is_finite() && (0.0..=1.0).contains(s));
        }

        // Extreme document lengths (huge doc vs short doc).
        let huge_doc = format!("rust {}", "filler ".repeat(10_000));
        let extreme_docs = vec!["rust async tokio".to_owned(), huge_doc, String::new()];
        let extreme_scores =
            lexical_rerank_scores_with_tmm("rust async tokio", &extreme_docs, true);
        assert_eq!(extreme_scores.len(), 3);
        assert!(extreme_scores.first() > extreme_scores.get(1));
        assert_eq!(
            extreme_scores.get(2).copied().unwrap_or(-1.0).to_bits(),
            0.0_f64.to_bits()
        );
        for s in &extreme_scores {
            assert!(s.is_finite() && (0.0..=1.0).contains(s));
        }

        // Monotonicity: matching progressively more query terms yields strictly higher scores.
        let mono_docs = vec![
            "unrelated banana mango peach".to_owned(),
            "alpha unrelated banana mango".to_owned(),
            "alpha bravo unrelated banana".to_owned(),
            "alpha bravo charlie unrelated".to_owned(),
            "alpha bravo charlie delta".to_owned(),
        ];
        let mono_scores =
            lexical_rerank_scores_with_tmm("alpha bravo charlie delta", &mono_docs, true);
        for pair in mono_scores.windows(2) {
            let prev = pair.first().copied().unwrap_or(1.0);
            let next = pair.get(1).copied().unwrap_or(0.0);
            assert!(
                prev.is_finite()
                    && next.is_finite()
                    && (0.0..=1.0).contains(&prev)
                    && (0.0..=1.0).contains(&next)
                    && next > prev,
                "expected strict monotonic increase in [0, 1], got {prev} -> {next}"
            );
        }
    }
}
