//! One table of what Noevia does differently by model family, read from the model's name.
//!
//! Every name rule that changes a request or a recommendation is a row of [`TABLE`]:
//!
//! | row | sampling defaults | harmony format | thinking control (local engine) |
//! |---|---|---|---|
//! | gpt-oss | yes | yes (effort `low`, quality budget 512) | |
//! | deepseek-r1, llama-3, gemma-3, gemma-4, devstral/mistral, phi-4 | yes | | |
//! | qwen3.5, qwen3 | yes | | |
//! | qwen3 to qwen9 names | | | chat template switch `enable_thinking` |
//! | mistral 5 / nemochonk | | | `reasoning_effort` parameter |
//!
//! A provider that documents its own reasoning parameter, or a machine whose template was measured to
//! read the switch, is data on the provider row and is not decided here.
//! Node keeps the same rules in `core/server/sampling-recommendation.cjs` and `reasoning-effort.cjs`.
#![forbid(unsafe_code)]

/// How the local engine takes a Low/High choice for a family, where its template has a real control.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Thinking {
    /// `chat_template_kwargs.enable_thinking`.
    TemplateSwitch,
    /// A top-level `reasoning_effort`.
    EffortParam,
}

/// One family's published sampling values and the facts the tuner needs.
pub struct Sampling {
    pub values: &'static [(&'static str, f64)],
    pub quirks: &'static [(&'static str, Quirk)],
    pub note: Option<(&'static str, &'static str)>,
}

#[derive(Clone, Copy)]
pub enum Quirk {
    Bool(bool),
    Str(&'static str),
    Num(f64),
}

pub struct Family {
    pub id: &'static str,
    pub label: &'static str,
    matches: fn(&str) -> bool,
    pub sampling: Option<Sampling>,
    pub thinking: Option<Thinking>,
}

pub const TABLE: &[Family] = &[
    Family {
        id: "gpt-oss",
        label: "GPT-OSS",
        matches: gpt_oss,
        sampling: Some(Sampling {
            values: &[("temperature", 1.0), ("top_p", 1.0), ("top_k", 0.0)],
            quirks: &[
                ("harmony", Quirk::Bool(true)),
                ("reasoningEffort", Quirk::Str("low")),
                ("qualityBudget", Quirk::Num(512.0)),
            ],
            note: None,
        }),
        thinking: None,
    },
    Family {
        id: "deepseek-r1",
        label: "DeepSeek R1 distill",
        matches: deepseek_r1,
        sampling: Some(Sampling {
            values: &[("temperature", 0.6), ("top_p", 0.95)],
            quirks: &[],
            note: None,
        }),
        thinking: None,
    },
    Family {
        id: "qwen3.5",
        label: "Qwen3.5",
        matches: qwen35,
        sampling: Some(Sampling {
            values: &[
                ("temperature", 1.0),
                ("top_p", 0.95),
                ("top_k", 20.0),
                ("min_p", 0.0),
            ],
            quirks: &[],
            note: Some(("thinking-mode values", "thinking-mode")),
        }),
        thinking: None,
    },
    Family {
        id: "qwen3",
        label: "Qwen3",
        matches: qwen3,
        sampling: Some(Sampling {
            values: &[
                ("temperature", 0.6),
                ("top_p", 0.95),
                ("top_k", 20.0),
                ("min_p", 0.0),
            ],
            quirks: &[],
            note: Some(("thinking-mode values", "thinking-mode")),
        }),
        thinking: None,
    },
    Family {
        id: "llama-3",
        label: "Llama 3",
        matches: llama3,
        sampling: Some(Sampling {
            values: &[("temperature", 0.6), ("top_p", 0.9)],
            quirks: &[],
            note: None,
        }),
        thinking: None,
    },
    Family {
        id: "gemma-4",
        label: "Gemma 4",
        matches: gemma4,
        sampling: Some(Sampling {
            values: &[("temperature", 1.0), ("top_p", 0.95), ("top_k", 64.0)],
            quirks: &[],
            note: None,
        }),
        thinking: None,
    },
    Family {
        id: "gemma-3",
        label: "Gemma 3",
        matches: gemma3,
        sampling: Some(Sampling {
            values: &[
                ("temperature", 1.0),
                ("top_p", 0.95),
                ("top_k", 64.0),
                ("min_p", 0.0),
            ],
            quirks: &[],
            note: None,
        }),
        thinking: None,
    },
    Family {
        id: "devstral",
        label: "Devstral / Mistral",
        matches: devstral,
        sampling: Some(Sampling {
            values: &[("temperature", 0.2)],
            quirks: &[],
            note: None,
        }),
        thinking: None,
    },
    Family {
        id: "phi-4",
        label: "Phi-4",
        matches: phi4,
        sampling: Some(Sampling {
            values: &[("temperature", 0.8), ("top_p", 0.95), ("top_k", 50.0)],
            quirks: &[],
            note: None,
        }),
        thinking: None,
    },
    Family {
        id: "qwen-thinking",
        label: "Qwen3 and later",
        matches: qwen_thinking,
        sampling: None,
        thinking: Some(Thinking::TemplateSwitch),
    },
    Family {
        id: "mistral-5",
        label: "Mistral 5 / NemoChonk",
        matches: mistral5,
        sampling: None,
        thinking: Some(Thinking::EffortParam),
    },
];

/// The first row with sampling values that matches: order matters, a distilled reasoning model is
/// named after its base architecture, so specific rows come before generic ones.
pub fn family_of(model: &str) -> Option<&'static Family> {
    TABLE
        .iter()
        .find(|f| f.sampling.is_some() && (f.matches)(model))
}

/// Whether the model answers in the harmony format (an analysis channel before the answer).
pub fn has_harmony_reasoning(model: &str) -> bool {
    family_of(model)
        .and_then(|f| f.sampling.as_ref())
        .is_some_and(|s| {
            s.quirks
                .iter()
                .any(|(k, v)| *k == "harmony" && matches!(v, Quirk::Bool(true)))
        })
}

/// The real thinking control of the family, if its template on the local engine has one.
pub fn thinking_control(model: &str) -> Option<Thinking> {
    TABLE
        .iter()
        .filter(|f| (f.matches)(model))
        .find_map(|f| f.thinking)
}

// ── Name rules ──────────────────────────────────────────────────────────────

fn gpt_oss(model: &str) -> bool {
    find(
        model,
        &join(&[
            &[Tok::StartOrOther],
            &lits("gpt"),
            &[Tok::Sep],
            &lits("oss"),
            &[Tok::DigitOrOtherOrEnd],
        ]),
    )
}

/// `<name><sep><version>` anywhere in the model's name.
fn named(model: &str, name: &str, version: &str) -> bool {
    find(model, &join(&[&lits(name), &[Tok::Sep], &lits(version)]))
}

fn deepseek_r1(model: &str) -> bool {
    named(model, "deepseek", "r1")
}

fn qwen35(model: &str) -> bool {
    find(
        model,
        &join(&[
            &lits("qwen"),
            &[Tok::Sep],
            &lits("3"),
            &[Tok::Sep],
            &lits("5"),
        ]),
    )
}

fn qwen3(model: &str) -> bool {
    named(model, "qwen", "3")
}

fn llama3(model: &str) -> bool {
    named(model, "llama", "3")
}

fn gemma4(model: &str) -> bool {
    named(model, "gemma", "4")
}

fn gemma3(model: &str) -> bool {
    named(model, "gemma", "3")
}

fn devstral(model: &str) -> bool {
    find(model, &lits("devstral")) || find(model, &lits("mistral"))
}

fn phi4(model: &str) -> bool {
    named(model, "phi", "4")
}

/// `/(?:^|[/_])qwen[3-9](?:\.\d+)?[-_]/i`: the documented Qwen3.x and Qwen4+ templates (#4031/#4096).
fn qwen_thinking(model: &str) -> bool {
    let name = model.to_ascii_lowercase();
    name.match_indices("qwen").any(|(at, word)| {
        let boundary = name
            .get(..at)
            .is_some_and(|s| s.is_empty() || s.ends_with(['/', '_']));
        let Some(rest) = name.get(at + word.len()..) else {
            return false;
        };
        let Some(rest) = rest.strip_prefix(|c: char| ('3'..='9').contains(&c)) else {
            return false;
        };
        let rest = match rest.strip_prefix('.') {
            Some(minor) => {
                let after = minor.trim_start_matches(|c: char| c.is_ascii_digit());
                if after.len() == minor.len() {
                    return false;
                }
                after
            }
            None => rest,
        };
        boundary && rest.starts_with(['-', '_'])
    })
}

/// `/(?:^|[/_-])(?:nemochonk|mistral[-_]?5)/i`.
fn mistral5(model: &str) -> bool {
    let name = model.to_ascii_lowercase();
    ["nemochonk", "mistral5", "mistral-5", "mistral_5"]
        .iter()
        .any(|word| {
            name.match_indices(word).any(|(at, _)| {
                name.get(..at)
                    .is_some_and(|s| s.is_empty() || s.ends_with(['/', '_', '-']))
            })
        })
}

// ── A very small matcher for the sampling rows' patterns ────────────────────

#[derive(Clone, Copy)]
enum Tok {
    Lit(char),
    /// `[-_. ]?`
    Sep,
    /// `(?:^|[^a-z0-9])`
    StartOrOther,
    /// `(?:\d|[^a-z0-9]|$)`
    DigitOrOtherOrEnd,
}

fn other(c: char) -> bool {
    !(c.is_ascii_alphanumeric())
}

fn match_at(s: &[char], i: usize, pat: &[Tok]) -> bool {
    let Some((tok, rest)) = pat.split_first() else {
        return true;
    };
    match *tok {
        Tok::Lit(c) => {
            s.get(i).is_some_and(|x| x.to_ascii_lowercase() == c) && match_at(s, i + 1, rest)
        }
        Tok::Sep => {
            (s.get(i).is_some_and(|x| matches!(x, '-' | '_' | '.' | ' '))
                && match_at(s, i + 1, rest))
                || match_at(s, i, rest)
        }
        Tok::StartOrOther => {
            (i == 0 && match_at(s, i, rest))
                || (s.get(i).is_some_and(|c| other(*c)) && match_at(s, i + 1, rest))
        }
        Tok::DigitOrOtherOrEnd => {
            if i >= s.len() {
                return match_at(s, i, rest);
            }
            s.get(i).is_some_and(|c| c.is_ascii_digit() || other(*c)) && match_at(s, i + 1, rest)
        }
    }
}

fn find(model: &str, pat: &[Tok]) -> bool {
    let s: Vec<char> = model.chars().collect();
    (0..=s.len()).any(|i| match_at(&s, i, pat))
}

fn lits(word: &str) -> Vec<Tok> {
    word.chars().map(Tok::Lit).collect()
}

fn join(parts: &[&[Tok]]) -> Vec<Tok> {
    parts.iter().flat_map(|p| p.iter().copied()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// name → sampling row, thinking control, harmony.
    #[test]
    fn the_table() {
        use Thinking::{EffortParam, TemplateSwitch};
        let rows: &[(&str, Option<&str>, Option<Thinking>, bool)] = &[
            ("openai/gpt-oss-20b", Some("gpt-oss"), None, true),
            ("GPT_OSS2", Some("gpt-oss"), None, true),
            ("chatgpt-oss", None, None, false),
            ("gpt-ossian", None, None, false),
            (
                "deepseek-r1-distill-qwen-7b",
                Some("deepseek-r1"),
                None,
                false,
            ),
            ("Qwen3.5-9B", Some("qwen3.5"), Some(TemplateSwitch), false),
            ("org/Qwen3-8B", Some("qwen3"), Some(TemplateSwitch), false),
            ("Qwen4-35B-A3B-Q8_0", None, Some(TemplateSwitch), false),
            ("team_qwen3.6_x", Some("qwen3"), Some(TemplateSwitch), false),
            ("xqwen3-8b", Some("qwen3"), None, false),
            ("qwen3.-8b", Some("qwen3"), None, false),
            ("qwen25-7b", None, None, false),
            ("Llama-3.2-3B", Some("llama-3"), None, false),
            ("gemma-4-E4B-it", Some("gemma-4"), None, false),
            ("gemma3n", Some("gemma-3"), None, false),
            ("devstral-small", Some("devstral"), None, false),
            (
                "Mistral-5-Large",
                Some("devstral"),
                Some(EffortParam),
                false,
            ),
            ("org/NemoChonk-12B", None, Some(EffortParam), false),
            ("xnemochonk", None, None, false),
            ("Phi-4-mini", Some("phi-4"), None, false),
            ("qa-model", None, None, false),
        ];
        for (model, family, thinking, harmony) in rows {
            assert_eq!(family_of(model).map(|f| f.id), *family, "{model}");
            assert_eq!(thinking_control(model), *thinking, "{model}");
            assert_eq!(has_harmony_reasoning(model), *harmony, "{model}");
        }
    }
}
