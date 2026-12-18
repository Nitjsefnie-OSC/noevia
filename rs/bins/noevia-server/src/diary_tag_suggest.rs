//! Tag suggestions for one Diary file (`POST /api/diary/tag-suggestions`, diary_routes.rs).
//!
//! The suggestions are made in this process from the file's saved text: nothing is sent to a model, a
//! cloud route or any other service, and nothing is stored or written. A suggestion is a word the file
//! itself uses, so a person can follow every suggestion back to the text. Accepting one is the web
//! client's job (it adds the tag to the editor text, which is then saved the normal, versioned way).
//!
//! What counts, in order of weight: a word inside a `[[wiki link]]`, a word in a heading, and any word
//! used at least [`MIN_USES`] times in prose. Prose is the file without its frontmatter, fenced code and
//! inline code, as `web/src/shared/diary-file-search.ts` `proseOnly` reads it, and the tags a file
//! already carries (`#hashtags` and the `tags:` property, as `markdownTags` reads them) are never
//! suggested again. The order is by score, then alphabetical, so the same text always gives the same
//! answer.
use std::collections::{HashMap, HashSet};

/// Most suggestions returned.
pub const MAX_SUGGESTIONS: usize = 6;
/// A word shorter than this (in characters) is not a tag.
const MIN_CHARS: usize = 4;
/// A word that is neither in a heading nor in a wiki link must be used this often.
const MIN_USES: u32 = 2;
/// A tag the web client's filter accepts is at most 80 characters.
const MAX_CHARS: usize = 40;
const LINK_WEIGHT: u32 = 3;
const HEADING_WEIGHT: u32 = 2;

/// Words that carry no topic (English, with the commonest Swedish, German, French, Spanish and Dutch).
const STOP: &[&str] = &[
    "about", "after", "again", "also", "because", "been", "before", "being", "between", "both",
    "could", "does", "doing", "done", "each", "even", "every", "from", "have", "having", "here",
    "into", "just", "like", "made", "make", "many", "more", "most", "much", "must", "need", "only",
    "other", "over", "same", "should", "some", "such", "than", "that", "their", "them", "then",
    "there", "these", "they", "this", "those", "through", "today", "very", "want", "were", "what",
    "when", "where", "which", "while", "will", "with", "would", "your", "http", "https", "www",
    "todo", "att", "det", "den", "och", "som", "för", "med", "inte", "har", "var", "till", "från",
    "und", "der", "die", "das", "nicht", "mit", "ein", "eine", "ist", "auch", "für", "les", "des",
    "une", "est", "pas", "pour", "dans", "que", "qui", "avec", "los", "las", "una", "por", "con",
    "para", "pero", "que", "del", "het", "een", "van", "niet", "voor", "met", "zijn", "maar",
];

/// One suggested tag and the weight that put it there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Suggestion {
    pub tag: String,
    pub score: u32,
}

/// The file without frontmatter, fenced code and inline code (`proseOnly`).
fn prose_only(text: &str) -> String {
    let mut lines: Vec<&str> = text.lines().collect();
    if lines.first().is_some_and(|l| l.trim_end() == "---") {
        if let Some(end) = lines
            .iter()
            .skip(1)
            .position(|l| matches!(l.trim_end(), "---" | "..."))
        {
            lines.drain(..=end + 1);
        }
    }
    let mut fence: Option<(char, usize)> = None;
    let mut kept = Vec::new();
    for line in lines {
        let lead = line.trim_start_matches(' ');
        let token = (line.len() - lead.len() <= 3)
            .then(|| lead.chars().next())
            .flatten()
            .filter(|c| matches!(c, '`' | '~'))
            .map(|c| (c, lead.chars().take_while(|x| *x == c).count()))
            .filter(|(_, n)| *n >= 3);
        if let Some((c, n)) = fence {
            if token.is_some_and(|(tc, tn)| {
                tc == c && tn >= n && lead.trim() == c.to_string().repeat(tn)
            }) {
                fence = None;
            }
            continue;
        }
        if token.is_some() {
            fence = token;
            continue;
        }
        kept.push(strip_inline_code(line));
    }
    kept.join("\n")
}

fn strip_inline_code(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut rest = line;
    while let Some(start) = rest.find('`') {
        out.push_str(rest.get(..start).unwrap_or(""));
        let after = rest.get(start..).unwrap_or("");
        let run = after.chars().take_while(|c| *c == '`').count();
        let ticks = "`".repeat(run);
        let body = after.get(run..).unwrap_or("");
        match body.find(&ticks) {
            Some(close) => rest = body.get(close + run..).unwrap_or(""),
            None => {
                out.push_str(after);
                return out;
            }
        }
    }
    out.push_str(rest);
    out
}

fn tag_char(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '_' | '/' | '-')
}

/// Tags the file already carries: `#hashtags` in prose and the `tags:` property, lower-cased.
pub fn existing_tags(text: &str) -> HashSet<String> {
    let mut out = HashSet::new();
    for token in prose_only(text).split_whitespace() {
        let Some(name) = token.strip_prefix('#') else {
            continue;
        };
        let tag: String = name.chars().take_while(|c| tag_char(*c)).collect();
        if tag
            .chars()
            .next()
            .is_some_and(|c| c.is_alphanumeric() || c == '_')
        {
            out.insert(tag.to_lowercase());
        }
    }
    let lines: Vec<&str> = text.lines().collect();
    if lines.first().is_some_and(|l| l.trim_end() == "---") {
        let mut in_tags = false;
        for line in lines.iter().skip(1) {
            if matches!(line.trim_end(), "---" | "...") {
                break;
            }
            let item = line.trim_start();
            let value = match item.split_once(':') {
                Some((key, value)) if !line.starts_with(char::is_whitespace) => {
                    in_tags = matches!(key.trim().to_lowercase().as_str(), "tag" | "tags");
                    in_tags.then_some(value)
                }
                _ if in_tags => item.strip_prefix('-'),
                _ => None,
            };
            for part in value.unwrap_or("").split(|c: char| {
                c == ',' || c.is_whitespace() || matches!(c, '[' | ']' | '"' | '\'')
            }) {
                let tag = part.trim_start_matches('#').to_lowercase();
                if !tag.is_empty() && tag.chars().all(tag_char) {
                    out.insert(tag);
                }
            }
        }
    }
    out
}

/// Words of a line, lower-cased: runs of letters and digits, with `-` and `_` kept inside a word.
fn words(line: &str) -> Vec<String> {
    let mut out = Vec::new();
    for chunk in line.split_whitespace() {
        // A link or an address is not prose.
        if chunk.contains("://") || chunk.starts_with("www.") || chunk.starts_with('#') {
            continue;
        }
        let mut word = String::new();
        for c in chunk.chars().chain(std::iter::once(' ')) {
            if c.is_alphanumeric() || (matches!(c, '-' | '_') && !word.is_empty()) {
                word.push(c);
            } else if !word.is_empty() {
                out.push(word.trim_end_matches(['-', '_']).to_lowercase());
                word.clear();
            }
        }
    }
    out
}

fn usable(word: &str) -> bool {
    let n = word.chars().count();
    (MIN_CHARS..=MAX_CHARS).contains(&n)
        && !word
            .chars()
            .all(|c| c.is_ascii_digit() || matches!(c, '-' | '_'))
        && word.chars().next().is_some_and(char::is_alphanumeric)
        && !STOP.contains(&word)
}

/// The words inside `[[...]]` links of a line (an alias after `|` and a heading after `#` are cut).
fn link_words(line: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = line;
    while let Some(open) = rest.find("[[") {
        let after = rest.get(open + 2..).unwrap_or("");
        let Some(close) = after.find("]]") else { break };
        let target = after.get(..close).unwrap_or("");
        let target = target.split(['|', '#']).next().unwrap_or("");
        out.extend(words(&target.replace('/', " ")));
        rest = after.get(close + 2..).unwrap_or("");
    }
    out
}

/// Up to [`MAX_SUGGESTIONS`] tags for the file's text, best first. An empty list means the text has
/// nothing worth tagging, which is an honest answer, not an error.
pub fn suggest(text: &str) -> Vec<Suggestion> {
    let have = existing_tags(text);
    let mut uses: HashMap<String, u32> = HashMap::new();
    let mut weight: HashMap<String, u32> = HashMap::new();
    for line in prose_only(text).lines() {
        let heading = line.trim_start().starts_with('#')
            && line.trim_start().trim_start_matches('#').starts_with(' ');
        for w in words(line) {
            if usable(&w) {
                *uses.entry(w.clone()).or_default() += 1;
                *weight.entry(w).or_default() += if heading { HEADING_WEIGHT } else { 0 };
            }
        }
        for w in link_words(line) {
            if usable(&w) {
                *uses.entry(w.clone()).or_default() += 1;
                *weight.entry(w).or_default() += LINK_WEIGHT;
            }
        }
    }
    let mut ranked: Vec<Suggestion> = uses
        .into_iter()
        .filter(|(w, n)| {
            !have.contains(w) && (*n >= MIN_USES || weight.get(w).copied().unwrap_or(0) > 0)
        })
        .map(|(w, n)| {
            let score = n + weight.get(&w).copied().unwrap_or(0);
            Suggestion { tag: w, score }
        })
        .collect();
    ranked.sort_by(|a, b| b.score.cmp(&a.score).then_with(|| a.tag.cmp(&b.tag)));
    ranked.truncate(MAX_SUGGESTIONS);
    ranked
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]
    use super::*;

    fn tags(text: &str) -> Vec<String> {
        suggest(text).into_iter().map(|s| s.tag).collect()
    }

    #[test]
    fn repeated_words_are_suggested_best_first() {
        let text = "Kayaking trip. The kayaking route follows the river. We paddled the river twice, kayaking all day.";
        assert_eq!(tags(text), ["kayaking", "river"]);
    }

    #[test]
    fn a_word_used_once_is_not_a_tag_unless_it_heads_or_links() {
        assert!(tags("A single mention of gardening here.").is_empty());
        assert_eq!(tags("# Gardening\nnothing else"), ["gardening"]);
        assert_eq!(
            tags("Notes on [[Projects/Homelab]] only."),
            ["homelab", "projects"]
        );
    }

    #[test]
    fn tags_the_file_already_has_are_not_suggested_again() {
        let text =
            "---\ntags: [garden, soil]\n---\ngarden garden soil soil compost compost #compost";
        assert!(existing_tags(text).contains("compost"));
        assert!(tags(text).is_empty());
        let list = "---\ntags:\n  - garden\n---\ngarden garden orchard orchard";
        assert_eq!(tags(list), ["orchard"]);
    }

    #[test]
    fn code_frontmatter_links_and_stop_words_are_not_prose() {
        let text = "---\ntitle: secret secret\n---\n```\nbuffer buffer buffer\n```\nUse `inline inline inline` and https://example.test/path https://example.test/path and with with with this this.";
        assert!(tags(text).is_empty());
    }

    #[test]
    fn the_same_text_always_gives_the_same_answer_and_at_most_six() {
        let text = "alpha alpha bravo bravo charlie charlie delta delta echo echo foxtrot foxtrot golf golf hotel hotel";
        let first = suggest(text);
        assert_eq!(first, suggest(text));
        assert_eq!(first.len(), MAX_SUGGESTIONS);
        assert_eq!(first.first().unwrap().tag, "alpha");
    }

    #[test]
    fn an_empty_or_blank_file_gives_nothing() {
        assert!(tags("").is_empty());
        assert!(tags("   \n\n").is_empty());
    }
}
