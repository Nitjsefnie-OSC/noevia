//! The shared word lists and code-point ranges (`contracts/genui/words.json`, the same file the web validator is
//! tested against), and the folding the word rules look at. The rule book is
//! `web/tests/fixtures/genui/spec-v1/README.md`.

use js_json::JValue;
use regex::Regex;
use std::collections::HashMap;
use std::sync::LazyLock;
use unicode_normalization::UnicodeNormalization;

const WORDS_JSON: &str = include_str!("../../../contracts/genui/words.json");

pub(crate) struct Words {
    hidden: Vec<(u32, u32)>,
    fold: HashMap<char, String>,
    secret_sub: Vec<String>,
    secret_tokens: Vec<Vec<String>>,
    role_start: Vec<String>,
    role_anywhere: Vec<String>,
    approval_label: Vec<String>,
    reserved_ids: Vec<String>,
}

fn list(v: &JValue) -> Vec<String> {
    match v {
        JValue::Arr(items) => items
            .iter()
            .filter_map(|x| x.as_str().map(str::to_owned))
            .collect(),
        _ => Vec::new(),
    }
}

impl Words {
    fn load() -> Option<Self> {
        let w = js_json::parse(WORDS_JSON).ok()?;
        let pairs = |key: &str| match w.get(key) {
            JValue::Arr(rows) => rows.clone(),
            _ => Vec::new(),
        };
        let hidden = pairs("hidden_ranges")
            .iter()
            .filter_map(|r| match r {
                JValue::Arr(p) => Some((p.first()?.as_num()? as u32, p.get(1)?.as_num()? as u32)),
                _ => None,
            })
            .collect();
        let fold = match w.get("fold") {
            JValue::Obj(items) => items
                .iter()
                .filter_map(|(k, v)| Some((k.chars().next()?, v.as_str()?.to_owned())))
                .collect(),
            _ => HashMap::new(),
        };
        let secret = w.get("secret");
        Some(Self {
            hidden,
            fold,
            secret_sub: list(secret.get("sub")),
            secret_tokens: list(secret.get("tokens"))
                .iter()
                .map(|e| e.split(' ').map(str::to_owned).collect())
                .collect(),
            role_start: list(w.get("role_start")),
            role_anywhere: list(w.get("role_anywhere")),
            approval_label: list(w.get("approval_label")),
            reserved_ids: list(w.get("reserved_ids")),
        })
    }

    /// Every list was read. An empty one would switch a safety rule off without a sound, so the validator refuses
    /// every card then (and a test pins that this never happens for the file that is compiled in).
    pub(crate) fn complete(&self) -> bool {
        !(self.hidden.is_empty()
            || self.fold.is_empty()
            || self.secret_sub.is_empty()
            || self.secret_tokens.is_empty()
            || self.role_start.is_empty()
            || self.role_anywhere.is_empty()
            || self.approval_label.is_empty()
            || self.reserved_ids.is_empty())
    }
}

pub(crate) static WORDS: LazyLock<Option<Words>> =
    LazyLock::new(|| Words::load().filter(Words::complete));

/// The compiled patterns; `None` (never, for these literals) refuses every card.
pub(crate) struct Patterns {
    mark: Regex,
    visible: Regex,
    not_alnum: Regex,
    markup: Regex,
    entity: Regex,
    scheme: Regex,
}

pub(crate) static PATTERNS: LazyLock<Option<Patterns>> = LazyLock::new(|| {
    const WS: &str = r"[ \t\r\n\x0c\x0b]*";
    Some(Patterns {
        mark: Regex::new(r"^\p{M}$").ok()?,
        visible: Regex::new(r"[\p{L}\p{N}\p{P}\p{S}]").ok()?,
        not_alnum: Regex::new(r"[^\p{L}\p{N}]+").ok()?,
        markup: Regex::new(&format!("<{WS}/?{WS}[A-Za-z!?]")).ok()?,
        entity: Regex::new(r"&#?[A-Za-z0-9_]+;").ok()?,
        scheme: Regex::new(&format!("(?i-u:javascript|vbscript){WS}:")).ok()?,
    })
});

impl Patterns {
    fn is_mark(&self, c: char) -> bool {
        !c.is_ascii() && self.mark.is_match(c.encode_utf8(&mut [0; 4]))
    }

    pub(crate) fn too_many_marks(&self, s: &str, max: usize) -> bool {
        let mut run = 0;
        s.chars().any(|c| {
            run = if self.is_mark(c) { run + 1 } else { 0 };
            run > max
        })
    }

    pub(crate) fn shows_something(&self, s: &str) -> bool {
        self.visible.is_match(s)
    }

    pub(crate) fn has_markup(&self, s: &str) -> bool {
        self.markup.is_match(s) || self.entity.is_match(s) || self.scheme.is_match(s)
    }
}

fn is_latin(c: u32) -> bool {
    matches!(c, 0x41..=0x5a | 0x61..=0x7a | 0x1e00..=0x1eff)
        || (matches!(c, 0xc0..=0x24f) && c != 0xd7 && c != 0xf7)
}

fn is_cyrillic(c: u32) -> bool {
    matches!(c, 0x400..=0x52f | 0x1c80..=0x1c8f | 0x2de0..=0x2dff | 0xa640..=0xa69f)
}

/// One word mixing Latin and Cyrillic letters. ASCII digits keep a word going; anything else ends it.
pub(crate) fn mixed_script(s: &str) -> bool {
    let (mut latin, mut cyrillic) = (false, false);
    s.chars().any(|ch| {
        let c = ch as u32;
        if is_latin(c) {
            latin = true;
        } else if is_cyrillic(c) {
            cyrillic = true;
        } else if !ch.is_ascii_digit() {
            latin = false;
            cyrillic = false;
        }
        latin && cyrillic
    })
}

struct Folded {
    tokens: Vec<String>,
    squashed: String,
    /// Each maximal stretch of one-character words, joined: "P.I.N." gives "pin".
    runs: Vec<String>,
}

impl Words {
    pub(crate) fn hidden(&self, s: &str) -> bool {
        s.chars().any(|ch| {
            self.hidden
                .iter()
                .any(|&(lo, hi)| (lo..=hi).contains(&(ch as u32)))
        })
    }

    pub(crate) fn reserved(&self, id: &str) -> bool {
        self.reserved_ids.iter().any(|r| r == id)
    }

    /// NFKD, lower case, marks dropped, look-alikes swapped, lower case again, then words of letters and digits.
    fn fold(&self, p: &Patterns, s: &str) -> Folded {
        let lowered = s.nfkd().collect::<String>().to_lowercase();
        let mut out = String::with_capacity(lowered.len());
        for ch in lowered.chars().filter(|&c| !p.is_mark(c)) {
            match self.fold.get(&ch) {
                Some(to) => out.push_str(to),
                None => out.push(ch),
            }
        }
        let out = out.to_lowercase();
        let tokens: Vec<String> = p
            .not_alnum
            .split(&out)
            .filter(|t| !t.is_empty())
            .map(str::to_owned)
            .collect();
        let mut runs = Vec::new();
        let mut run = String::new();
        for t in &tokens {
            if t.chars().count() == 1 {
                run.push_str(t);
            } else if !run.is_empty() {
                runs.push(std::mem::take(&mut run));
            }
        }
        if !run.is_empty() {
            runs.push(run);
        }
        Folded {
            squashed: tokens.concat(),
            tokens,
            runs,
        }
    }

    pub(crate) fn names_a_secret(&self, p: &Patterns, s: &str) -> bool {
        let f = self.fold(p, s);
        self.secret_sub
            .iter()
            .any(|w| f.squashed.contains(w.as_str()))
            || self.secret_tokens.iter().any(|words| {
                f.tokens.windows(words.len()).any(|w| w == words.as_slice()) || {
                    let joined = words.concat();
                    f.runs.iter().any(|r| r.contains(joined.as_str()))
                }
            })
    }

    pub(crate) fn reads_like_a_role(&self, p: &Patterns, s: &str) -> bool {
        let f = self.fold(p, s);
        self.role_start
            .iter()
            .any(|w| f.squashed.starts_with(w.as_str()))
            || self
                .role_anywhere
                .iter()
                .any(|w| f.squashed.contains(w.as_str()))
    }

    pub(crate) fn reads_like_an_approval(&self, p: &Patterns, s: &str) -> bool {
        let f = self.fold(p, s);
        self.approval_label.iter().any(|w| {
            f.squashed.starts_with(w.as_str()) || f.tokens.iter().any(|t| t.starts_with(w.as_str()))
        })
    }
}
