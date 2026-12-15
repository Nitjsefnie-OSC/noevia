use super::retrieve::Hit;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AnswerConfig {
    /// The best hit must reach this relevance, or the answer abstains.
    pub min_relevance: f64,
    /// A cited hit must also reach this share of the best hit's relevance.
    pub rel_ratio: f64,
    pub max_cites: usize,
}

impl Default for AnswerConfig {
    fn default() -> Self {
        AnswerConfig {
            min_relevance: 0.4,
            rel_ratio: 0.6,
            max_cites: 3,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Abstain {
    /// Nothing retrieved.
    NoEvidence,
    /// Something retrieved, but not enough of the question is covered.
    LowConfidence,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Answer {
    /// Extractive: the text is only the cited items' own text, in rank order.
    Grounded {
        text: String,
        citations: Vec<String>,
    },
    Abstain(Abstain),
}

/// Answer only from retrieved memory, or abstain. Never invents text and never cites an item it did not use.
pub fn answer(hits: &[Hit], cfg: &AnswerConfig) -> Answer {
    let Some(best) = hits.iter().map(|h| h.relevance).max_by(f64::total_cmp) else {
        return Answer::Abstain(Abstain::NoEvidence);
    };
    if best < cfg.min_relevance {
        return Answer::Abstain(Abstain::LowConfidence);
    }
    let used: Vec<&Hit> = hits
        .iter()
        .filter(|h| h.relevance >= cfg.min_relevance && h.relevance >= best * cfg.rel_ratio)
        .take(cfg.max_cites.max(1))
        .collect();
    Answer::Grounded {
        text: used
            .iter()
            .map(|h| h.text.as_str())
            .collect::<Vec<_>>()
            .join(" "),
        citations: used.iter().map(|h| h.id.clone()).collect(),
    }
}
