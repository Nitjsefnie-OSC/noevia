//! Turns whatever Novie wrote into one safe page that can be shown in parts. It never refuses.
//!
//! One pass over the source, no page tree and no parser library state: every tag is found by reading
//! up to the next `<`, so the work is linear in the input and a limit is a place to cut, not a
//! reason to refuse. What makes the result safe is the output side only: each tag written comes
//! from [`tag_for`], each attribute from [`Writer::attributes`], and all text is escaped. Reading a
//! page differently from a browser can therefore change how it looks, never what it can do.
//!
//! Words are kept: an unknown tag loses the tag and keeps its text, and an unclosed tag, comment or
//! quote is shown as text instead of swallowing what follows. Script and frame contents are not
//! shown, and [`Page::hidden_bytes`] says how much that was.

use super::secrets::secret_ranges;
use super::{
    escape_html_attr, escape_html_text, is_bidi_or_line_sep, sanitize_class_attr,
    sanitize_style_block, valid_iso_datetime, valid_lang, MAX_STYLE_BYTES,
};
use html5ever::data::{C1_REPLACEMENTS, NAMED_ENTITIES};
use std::borrow::Cow;

/// A part ends at the first new content after this many bytes of output ...
pub const PART_BYTES: usize = 48 * 1024;
/// ... or this many elements.
pub const PART_ELEMENTS: usize = 1_500;
/// From here on a part prefers to end where a new block starts, not in the middle of one.
const PART_BYTES_SOFT: usize = 40 * 1024;
/// Text is written in steps of this many bytes, so a part cannot overshoot by more than one step.
const TEXT_STEP: usize = 1_024;
/// Tags nested deeper than this are flattened; their text stays.
pub const MAX_DEPTH: usize = 64;
/// Attributes read from one tag; surplus ones are ignored.
const MAX_TAG_ATTRS: usize = 64;
/// Characters of a tooltip (`title`, `aria-label`) or document title; the rest counts as hidden.
const MAX_TOOLTIP_CHARS: usize = 1_000;

const COVER_LABEL: &str = "\u{2022}\u{2022}\u{2022}\u{2022} covered";
/// Noevia's own rules, before Novie's: table layout without table tags (a browser moves text out of
/// a damaged table), and the look of covered text.
const BASE_CSS: &str = "body{overflow-wrap:anywhere}pre{white-space:pre-wrap}.np-table{display:table}.np-tr{display:table-row}.np-td{display:table-cell;padding:.15em .75em .15em 0;vertical-align:top}.np-gap{margin-right:.5em}.np-covered{padding:0 .35em;border-radius:.35em;background:rgba(127,127,127,.22)}";

/// A tag that may be written: the name in the source, the name in the output, Noevia's own class.
#[derive(Clone, Copy)]
struct TagRule {
    src: &'static str,
    out: &'static str,
    class: &'static str,
    block: bool,
}

/// Every tag this page can contain. Anything else keeps its text and loses the tag.
fn tag_for(name: &str) -> Option<TagRule> {
    macro_rules! rules {
        ($($src:literal => $out:literal, $class:literal, $block:literal;)*) => {
            match name {
                $($src => Some(TagRule { src: $src, out: $out, class: $class, block: $block }),)*
                _ => None,
            }
        };
    }
    rules! {
        "main" => "main", "", true;
        "header" => "header", "", true;
        "footer" => "footer", "", true;
        "section" => "section", "", true;
        "article" => "article", "", true;
        "div" => "div", "", true;
        "h1" => "h1", "", true;
        "h2" => "h2", "", true;
        "h3" => "h3", "", true;
        "h4" => "h4", "", true;
        "h5" => "h5", "", true;
        "h6" => "h6", "", true;
        "p" => "p", "", true;
        "hr" => "hr", "", true;
        "ul" => "ul", "", true;
        "ol" => "ol", "", true;
        "menu" => "ul", "", true;
        "li" => "li", "", true;
        "blockquote" => "blockquote", "", true;
        "pre" => "pre", "", true;
        "xmp" => "pre", "", true;
        "figure" => "figure", "", true;
        "figcaption" => "figcaption", "", true;
        "span" => "span", "", false;
        "b" => "b", "", false;
        "strong" => "strong", "", false;
        "em" => "em", "", false;
        "i" => "i", "", false;
        "small" => "small", "", false;
        "time" => "time", "", false;
        "br" => "br", "", false;
        "code" => "code", "", false;
        "q" => "q", "", false;
        "u" => "u", "", false;
        "s" => "s", "", false;
        "sub" => "sub", "", false;
        "sup" => "sup", "", false;
        "mark" => "mark", "", false;
        "a" => "span", "", false;
        "label" => "span", "", false;
        "font" => "span", "", false;
        "cite" => "i", "", false;
        "del" => "s", "", false;
        "strike" => "s", "", false;
        "ins" => "u", "", false;
        "kbd" => "code", "", false;
        "samp" => "code", "", false;
        "button" => "span", "np-gap", false;
        "table" => "div", "np-table", true;
        "tr" => "div", "np-tr", true;
        "td" => "div", "np-td", true;
        "th" => "div", "np-td", true;
        "caption" => "div", "", true;
        "aside" => "div", "", true;
        "nav" => "div", "", true;
        "address" => "div", "", true;
        "details" => "div", "", true;
        "summary" => "div", "", true;
        "dialog" => "div", "", true;
        "dl" => "div", "", true;
        "dt" => "div", "", true;
        "dd" => "div", "", true;
        "form" => "div", "", true;
        "fieldset" => "div", "", true;
        "legend" => "div", "", true;
        "option" => "div", "", true;
        "center" => "div", "", true;
        "hgroup" => "div", "", true;
        "search" => "div", "", true;
    }
}

/// `new` closes the nearest open `closes`, unless one of `within` comes first.
fn implied_end(new: &str) -> Option<(&'static [&'static str], &'static [&'static str])> {
    Some(match new {
        "li" => (&["li"], &["ul", "ol", "menu"]),
        "dt" | "dd" => (&["dt", "dd"], &["dl"]),
        "td" | "th" => (&["td", "th"], &["tr", "table"]),
        "tr" => (&["tr"], &["table"]),
        "option" => (&["option"], &["div"]),
        _ => return None,
    })
}

fn is_void(tag: &str) -> bool {
    matches!(tag, "br" | "hr")
}

/// `s[from..to]`. Every caller passes offsets of ASCII bytes it has just looked at.
fn sub(s: &str, from: usize, to: usize) -> &str {
    s.get(from..to).unwrap_or_default()
}

/// Remembers where a pattern occurs next, so that asking again never rescans the same bytes.
struct NextOf {
    pat: &'static str,
    known: Option<Option<usize>>,
}

impl NextOf {
    fn new(pat: &'static str) -> Self {
        Self { pat, known: None }
    }

    fn at_or_after(&mut self, s: &str, from: usize) -> Option<usize> {
        if let Some(cached) = self.known {
            if cached.is_none_or(|at| at >= from) {
                return cached;
            }
        }
        let found = sub(s, from, s.len()).find(self.pat).map(|at| from + at);
        self.known = Some(found);
        found
    }
}

/// End of part N: the output length there, and the closing tags that make it a whole page.
struct Cut {
    at: usize,
    close: String,
}

/// Covered text: which bytes of the body are the label, and the escaped words behind it.
struct Cover {
    at: usize,
    len: usize,
    text: String,
}

pub struct Page {
    body: String,
    cuts: Vec<Cut>,
    covers: Vec<Cover>,
    /// CSS, and whether it carries something that looks like a secret (then it waits for the tap).
    styles: Vec<(String, bool)>,
    title: Option<String>,
    lang: String,
    /// Source bytes of script, frame and over-long tooltip content that is not shown.
    pub hidden_bytes: usize,
    /// Style blocks not applied: not allowed, or past the total.
    pub styles_dropped: usize,
}

impl Page {
    pub fn parts(&self) -> usize {
        self.cuts.len().max(1)
    }

    /// How many covered places the page has.
    pub fn covered(&self) -> usize {
        self.covers.len() + self.styles.iter().filter(|(_, secret)| *secret).count()
    }

    /// Parts 1 to `parts` as one complete document. Covered text is in it only when `reveal` is set.
    pub fn serve(&self, parts: usize, reveal: bool) -> String {
        let n = parts.clamp(1, self.parts());
        let (at, close) = self
            .cuts
            .get(n - 1)
            .map_or((self.body.len(), ""), |c| (c.at, c.close.as_str()));
        let mut o = String::with_capacity(at + close.len() + MAX_STYLE_BYTES + 1_024);
        o.push_str("<!doctype html><html lang=\"");
        escape_html_attr(&self.lang, &mut o);
        o.push_str("\"><head><meta charset=\"utf-8\"><meta name=\"referrer\" content=\"no-referrer\"><title>");
        escape_html_attr(self.title.as_deref().unwrap_or("Novie's Place"), &mut o);
        o.push_str("</title><style>");
        o.push_str(BASE_CSS);
        o.push_str("</style>");
        for (css, secret) in &self.styles {
            if reveal || !secret {
                o.push_str("<style>");
                o.push_str(css);
                o.push_str("</style>");
            }
        }
        o.push_str("</head><body>");
        let mut from = 0usize;
        if reveal {
            for c in self.covers.iter().take_while(|c| c.at < at) {
                o.push_str(sub(&self.body, from, c.at));
                o.push_str(&c.text);
                from = c.at + c.len;
            }
        }
        o.push_str(sub(&self.body, from, at));
        o.push_str(close);
        o.push_str("</body></html>");
        o
    }

    #[cfg(test)]
    #[allow(clippy::indexing_slicing)]
    pub fn body_at(&self, parts: usize) -> (&str, &str) {
        let c = &self.cuts[parts - 1];
        (&self.body[..c.at], &c.close)
    }
}

#[derive(Default)]
struct Writer {
    out: String,
    cuts: Vec<Cut>,
    covers: Vec<Cover>,
    part_start: usize,
    part_elements: usize,
    stack: Vec<TagRule>,
    /// Decoded text since the last written tag, so a secret is seen whole.
    pending: String,
    hidden: usize,
}

impl Writer {
    /// End the part here if it is full. Called only when something visible follows, so the last part
    /// is never empty.
    fn make_room(&mut self, visible: bool, block: bool) {
        let used = self.out.len() - self.part_start;
        let full = used >= PART_BYTES || self.part_elements >= PART_ELEMENTS;
        let wants = (visible && full)
            || (block && used >= PART_BYTES_SOFT)
            || used >= PART_BYTES + 4 * TEXT_STEP;
        if !wants {
            return;
        }
        let mut close = String::new();
        for t in self.stack.iter().rev() {
            close.push_str("</");
            close.push_str(t.out);
            close.push('>');
        }
        let at = self.out.len();
        self.cuts.push(Cut { at, close });
        self.part_start = at;
        self.part_elements = 1;
        // Where "Show more" lands. `id` is never copied from the source, so it is always this one.
        self.out.push_str(&format!(
            "<span id=\"part-{}\"></span>",
            self.cuts.len() + 1
        ));
    }

    fn text(&mut self, s: &str) {
        let mut rest = s;
        while !rest.is_empty() {
            let mut n = rest.len().min(TEXT_STEP);
            while !rest.is_char_boundary(n) {
                n -= 1;
            }
            if n < rest.len() {
                // Prefer to step between words: a part never ends inside one that fits a step.
                if let Some(space) = sub(rest, 0, n).rfind(|c: char| c.is_ascii_whitespace()) {
                    n = space + 1;
                }
            }
            let (step, tail) = rest.split_at(n);
            let visible = !step.trim().is_empty();
            if visible || !self.out.is_empty() {
                self.make_room(visible, false);
                escape_html_text(step, &mut self.out);
            }
            rest = tail;
        }
    }

    fn flush(&mut self) {
        if self.pending.is_empty() {
            return;
        }
        let run = std::mem::take(&mut self.pending);
        let mut from = 0usize;
        for (a, b) in secret_ranges(&run) {
            self.text(sub(&run, from, a));
            self.make_room(true, false);
            self.part_elements += 1;
            self.out.push_str("<span class=\"np-covered\">");
            let mut hidden = String::new();
            escape_html_text(sub(&run, a, b), &mut hidden);
            self.cover(hidden);
            self.out.push_str("</span>");
            from = b;
        }
        self.text(sub(&run, from, run.len()));
    }

    fn cover(&mut self, text: String) {
        self.covers.push(Cover {
            at: self.out.len(),
            len: COVER_LABEL.len(),
            text,
        });
        self.out.push_str(COVER_LABEL);
    }

    fn close_to(&mut self, depth: usize) {
        while self.stack.len() > depth {
            if let Some(t) = self.stack.pop() {
                self.out.push_str("</");
                self.out.push_str(t.out);
                self.out.push('>');
            }
        }
    }

    fn open(&mut self, rule: TagRule, attrs: &[(&str, &str)]) {
        self.flush();
        if rule.block {
            if let Some(i) = self.stack.iter().rposition(|t| t.src == "p") {
                self.close_to(i);
            }
        }
        if let Some((closes, within)) = implied_end(rule.src) {
            let hit = self
                .stack
                .iter()
                .rposition(|t| closes.contains(&t.src) || within.contains(&t.src));
            if let Some(i) = hit {
                if self.stack.get(i).is_some_and(|t| closes.contains(&t.src)) {
                    self.close_to(i);
                }
            }
        }
        let void = is_void(rule.out);
        if !void && self.stack.len() >= MAX_DEPTH {
            if rule.block {
                self.pending.push(' '); // the tag is dropped; two table cells must not become one word
            }
            return;
        }
        self.make_room(true, rule.block);
        self.out.push('<');
        self.out.push_str(rule.out);
        self.attributes(rule, attrs);
        self.out.push('>');
        self.part_elements += 1;
        if !void {
            self.stack.push(rule);
        }
    }

    /// The only place attributes are written: `class`, `title`, `aria-label`, and `datetime` on `<time>`.
    fn attributes(&mut self, rule: TagRule, attrs: &[(&str, &str)]) {
        let get = |name: &str| {
            attrs
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case(name))
                .map(|(_, v)| decode(v, true))
        };
        let own = get("class").and_then(|v| sanitize_class_attr(&v));
        let class = match (rule.class, own) {
            ("", None) => None,
            ("", Some(c)) => Some(c),
            (np, None) => Some(np.to_owned()),
            (np, Some(c)) => Some(format!("{np} {c}")),
        };
        if let Some(c) = class {
            self.out.push_str(" class=\"");
            escape_html_attr(&c, &mut self.out);
            self.out.push('"');
        }
        for name in ["title", "aria-label"] {
            let Some(v) = get(name) else { continue };
            let (kept, rest) = tooltip(&v);
            self.hidden += rest;
            if kept.is_empty() {
                continue;
            }
            self.out.push(' ');
            self.out.push_str(name);
            self.out.push_str("=\"");
            let mut from = 0usize;
            for (a, b) in secret_ranges(&kept) {
                escape_html_attr(sub(&kept, from, a), &mut self.out);
                let mut hidden = String::new();
                escape_html_attr(sub(&kept, a, b), &mut hidden);
                self.cover(hidden);
                from = b;
            }
            escape_html_attr(sub(&kept, from, kept.len()), &mut self.out);
            self.out.push('"');
        }
        if rule.out == "time" {
            if let Some(v) = get("datetime").filter(|v| valid_iso_datetime(v)) {
                self.out.push_str(" datetime=\"");
                escape_html_attr(v.trim(), &mut self.out);
                self.out.push('"');
            }
        }
    }

    fn close(&mut self, src: &str) {
        if let Some(i) = self.stack.iter().rposition(|t| t.src == src) {
            self.flush();
            self.close_to(i);
        }
    }
}

/// The part of a tooltip that is kept, and the bytes that are not.
fn tooltip(v: &str) -> (String, usize) {
    let end = v
        .char_indices()
        .nth(MAX_TOOLTIP_CHARS)
        .map_or(v.len(), |(i, _)| i);
    let kept: String = sub(v, 0, end)
        .chars()
        .filter(|c| !is_bidi_or_line_sep(*c))
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    (kept.trim().to_owned(), v.len() - end)
}

/// Character references decoded the way a browser does (html5ever's own table).
pub fn decode(s: &str, in_attribute: bool) -> Cow<'_, str> {
    if !s.contains('&') {
        return Cow::Borrowed(s);
    }
    let mut out = String::with_capacity(s.len());
    let mut from = 0usize;
    while let Some(amp) = sub(s, from, s.len()).find('&').map(|i| from + i) {
        out.push_str(sub(s, from, amp));
        from = match reference(s, amp + 1, in_attribute, &mut out) {
            Some(next) => next,
            None => {
                out.push('&');
                amp + 1
            }
        };
    }
    out.push_str(sub(s, from, s.len()));
    Cow::Owned(out)
}

/// Decode the reference whose first byte after `&` is `at`; returns where the text goes on.
fn reference(s: &str, at: usize, in_attribute: bool, out: &mut String) -> Option<usize> {
    let b = s.as_bytes();
    if b.get(at) == Some(&b'#') {
        let hex = matches!(b.get(at + 1), Some(b'x' | b'X'));
        let (start, radix) = if hex { (at + 2, 16) } else { (at + 1, 10) };
        let mut end = start;
        let mut num = 0u32;
        while let Some(d) = b.get(end).and_then(|c| char::from(*c).to_digit(radix)) {
            num = num.saturating_mul(radix).saturating_add(d);
            end += 1;
        }
        if end == start {
            return None;
        }
        let c1 = num
            .checked_sub(0x80)
            .and_then(|i| C1_REPLACEMENTS.get(i as usize))
            .copied()
            .flatten();
        out.push(match num {
            0 => '\u{FFFD}',
            _ => c1.or(char::from_u32(num)).unwrap_or('\u{FFFD}'),
        });
        return Some(end + usize::from(b.get(end) == Some(&b';')));
    }
    let mut best = None;
    let mut end = at;
    // The table also holds every prefix of a name (as 0, 0), so the walk stops at the first miss.
    while b
        .get(end)
        .is_some_and(|c| c.is_ascii_alphanumeric() || *c == b';')
    {
        end += 1;
        match NAMED_ENTITIES.get(sub(s, at, end)) {
            Some(&(c1, c2)) if c1 != 0 => best = Some((end, c1, c2)),
            Some(_) => {}
            None => break,
        }
    }
    let (end, c1, c2) = best?;
    let open_ended = b.get(end - 1) != Some(&b';');
    if in_attribute
        && open_ended
        && b.get(end)
            .is_some_and(|c| *c == b'=' || c.is_ascii_alphanumeric())
    {
        return None;
    }
    out.extend(char::from_u32(c1));
    if c2 != 0 {
        out.extend(char::from_u32(c2));
    }
    Some(end)
}

fn is_space(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\n' | b'\r' | 0x0c)
}

/// Read attributes from `j` to the end of the tag. `None`: the tag is broken, and its text must be
/// shown instead. A tag that runs into the next one is broken even inside a quote, which is what
/// keeps an unclosed quote from swallowing a page and every byte from being read more than twice.
fn scan_tag(s: &str, mut j: usize) -> Option<(Vec<(&str, &str)>, usize)> {
    let b = s.as_bytes();
    let mut attrs = Vec::new();
    loop {
        while b.get(j).is_some_and(|c| is_space(*c) || *c == b'/') {
            j += 1;
        }
        match b.get(j)? {
            b'>' => return Some((attrs, j + 1)),
            b'<' => return None,
            _ => {}
        }
        let name_from = j;
        j += 1;
        while !(is_space(*b.get(j)?) || matches!(b.get(j)?, b'/' | b'>' | b'=' | b'<')) {
            j += 1;
        }
        let name = sub(s, name_from, j);
        while is_space(*b.get(j)?) {
            j += 1;
        }
        let mut value = "";
        if b.get(j) == Some(&b'=') {
            j += 1;
            while is_space(*b.get(j)?) {
                j += 1;
            }
            let quote = *b.get(j)?;
            if matches!(quote, b'"' | b'\'') {
                j += 1;
                let from = j;
                while *b.get(j)? != quote {
                    if *b.get(j)? == b'<'
                        && b.get(j + 1)
                            .is_some_and(|c| c.is_ascii_alphabetic() || matches!(c, b'/' | b'!'))
                    {
                        return None;
                    }
                    j += 1;
                }
                value = sub(s, from, j);
                j += 1;
            } else {
                let from = j;
                while !(is_space(*b.get(j)?) || matches!(b.get(j)?, b'>' | b'<')) {
                    j += 1;
                }
                value = sub(s, from, j);
            }
        }
        if attrs.len() < MAX_TAG_ATTRS {
            attrs.push((name, value));
        }
    }
}

/// Elements whose content is not markup.
const RAW: [&str; 8] = [
    "script", "style", "title", "iframe", "noembed", "noframes", "textarea", "xmp",
];

struct Reader<'a> {
    s: &'a str,
    w: Writer,
    comment_end: NextOf,
    comment_end_bang: NextOf,
    cdata_end: NextOf,
    /// Raw elements known to have no closing tag in the rest of the page.
    never_closed: [bool; RAW.len()],
    styles: Vec<(String, bool)>,
    style_bytes: usize,
    styles_dropped: usize,
    title: Option<String>,
    title_seen: bool,
    lang: Option<String>,
}

fn starts_with_ci(s: &str, at: usize, lower: &str) -> bool {
    s.as_bytes()
        .get(at..at + lower.len())
        .is_some_and(|b| b.eq_ignore_ascii_case(lower.as_bytes()))
}

impl Reader<'_> {
    fn run(&mut self) {
        let s = self.s;
        let mut from = 0usize;
        while let Some(lt) = sub(s, from, s.len()).find('<').map(|i| from + i) {
            self.w.pending.push_str(&decode(sub(s, from, lt), false));
            from = match self.markup(lt) {
                Some(next) => next,
                None => {
                    self.w.pending.push('<');
                    lt + 1
                }
            };
        }
        self.w
            .pending
            .push_str(&decode(sub(s, from, s.len()), false));
    }

    /// The markup that starts at `lt`; `None` when it is not markup and `<` is just a character.
    fn markup(&mut self, lt: usize) -> Option<usize> {
        let s = self.s;
        match *s.as_bytes().get(lt + 1)? {
            b'!' => self.declaration(lt),
            b'?' if starts_with_ci(s, lt, "<?xml") => skip_declaration(s, lt),
            b'/' => {
                let (name, at) = tag_name(s, lt + 2)?;
                let (_, end) = scan_tag(s, at)?;
                self.w.close(&name);
                Some(end)
            }
            _ => {
                let (name, at) = tag_name(s, lt + 1)?;
                let (attrs, end) = scan_tag(s, at)?;
                if let Some(i) = RAW.iter().position(|r| *r == name) {
                    return Some(self.raw(i, end));
                }
                // A title further down is page text (an `<svg>` has one of its own).
                self.title_seen |= !matches!(&*name, "html" | "head" | "meta" | "link" | "base");
                if name == "html" && self.lang.is_none() {
                    self.lang = attrs
                        .iter()
                        .find(|(k, v)| k.eq_ignore_ascii_case("lang") && valid_lang(v))
                        .map(|(_, v)| v.trim().to_owned());
                }
                if let Some(words) = spoken(&name, &attrs) {
                    self.w.pending.push_str(&words);
                }
                if let Some(rule) = tag_for(&name) {
                    self.w.open(rule, &attrs);
                }
                Some(end)
            }
        }
    }

    fn declaration(&mut self, lt: usize) -> Option<usize> {
        let s = self.s;
        if starts_with_ci(s, lt, "<!--") {
            let body = lt + 4;
            for empty in [">", "->"] {
                if sub(s, body, s.len()).starts_with(empty) {
                    return Some(body + empty.len());
                }
            }
            let plain = self.comment_end.at_or_after(s, body).map(|i| i + 3);
            let bang = self.comment_end_bang.at_or_after(s, body).map(|i| i + 4);
            return match (plain, bang) {
                (Some(a), Some(b)) => Some(a.min(b)),
                (a, b) => a.or(b),
            };
        }
        if starts_with_ci(s, lt, "<![cdata[") {
            let end = self.cdata_end.at_or_after(s, lt + 9)?;
            self.w.pending.push_str(sub(s, lt + 9, end));
            return Some(end + 3);
        }
        if starts_with_ci(s, lt, "<!doctype") {
            return skip_declaration(s, lt);
        }
        None
    }

    /// Content of a raw element that starts at `at`; returns where normal reading goes on.
    fn raw(&mut self, which: usize, at: usize) -> usize {
        let s = self.s;
        let name = RAW.get(which).copied().unwrap_or_default();
        let dead = self.never_closed.get(which).copied().unwrap_or_default();
        let Some(end) = (if dead { None } else { find_close(s, name, at) }) else {
            if let Some(flag) = self.never_closed.get_mut(which) {
                *flag = true;
            }
            if name == "script" {
                self.w.hidden += s.len() - at;
                return s.len();
            }
            if name == "style" {
                let rest = sub(s, at, s.len());
                if rest.len() <= MAX_STYLE_BYTES && !rest.contains('<') && self.style(rest) {
                    return s.len();
                }
            }
            // Never closed: drop the tag alone and keep reading, so that the page is not swallowed.
            return at;
        };
        let content = sub(s, at, end);
        match name {
            "style" => {
                if !content.trim().is_empty() && !self.style(content) {
                    self.styles_dropped += 1;
                }
            }
            "title" => {
                let text = decode(content, false);
                let first =
                    !self.title_seen && self.w.out.is_empty() && self.w.pending.trim().is_empty();
                self.title_seen = true;
                if first && text.chars().nth(MAX_TOOLTIP_CHARS).is_none() {
                    self.title = Some(tooltip(&text).0).filter(|t| !t.is_empty());
                } else {
                    self.w.pending.push_str(&text);
                }
            }
            "textarea" => self.w.pending.push_str(&decode(content, false)),
            "xmp" => {
                if let Some(rule) = tag_for(name) {
                    self.w.open(rule, &[]);
                    self.w.pending.push_str(content);
                    self.w.close(name);
                }
            }
            _ if content.trim().is_empty() => {}
            _ => self.w.hidden += content.len(),
        }
        let after_name = end + 2 + name.len();
        scan_tag(s, after_name).map_or(after_name, |(_, next)| next)
    }

    fn style(&mut self, css: &str) -> bool {
        let Some(css) = sanitize_style_block(css) else {
            return false;
        };
        if self.style_bytes + css.len() > MAX_STYLE_BYTES {
            return false;
        }
        self.style_bytes += css.len();
        let secret = !secret_ranges(&css).is_empty();
        self.styles.push((css, secret));
        true
    }
}

/// Lower-cased tag name at `at` and the offset after it; `None` when no letter starts it.
fn tag_name(s: &str, at: usize) -> Option<(String, usize)> {
    let b = s.as_bytes();
    if !b.get(at)?.is_ascii_alphabetic() {
        return None;
    }
    let mut end = at;
    while b
        .get(end)
        .is_some_and(|c| !is_space(*c) && !matches!(c, b'/' | b'>' | b'<'))
    {
        end += 1;
    }
    Some((sub(s, at, end).to_ascii_lowercase(), end))
}

/// `<!doctype ...>` or `<?xml ...?>`, when it ends before the next `<`.
fn skip_declaration(s: &str, lt: usize) -> Option<usize> {
    let rest = sub(s, lt + 1, s.len());
    let end = rest.find(['>', '<'])?;
    (rest.as_bytes().get(end) == Some(&b'>')).then_some(lt + 1 + end + 1)
}

/// Offset of the `</name` that ends a raw element.
fn find_close(s: &str, name: &str, from: usize) -> Option<usize> {
    let mut at = from;
    loop {
        at += sub(s, at, s.len()).find("</")?;
        let after = at + 2 + name.len();
        if starts_with_ci(s, at + 2, name)
            && s.as_bytes()
                .get(after)
                .is_none_or(|c| is_space(*c) || matches!(c, b'/' | b'>'))
        {
            return Some(at);
        }
        at += 2;
    }
}

/// Words an element shows through an attribute, for elements that are not written.
fn spoken(tag: &str, attrs: &[(&str, &str)]) -> Option<String> {
    let get = |name: &str| {
        attrs
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| *v)
            .filter(|v| !v.trim().is_empty())
    };
    let words = match tag {
        "img" | "area" => get("alt"),
        "input" if get("type").is_some_and(|t| t.eq_ignore_ascii_case("hidden")) => None,
        "input" => get("value").or(get("placeholder")),
        "option" | "optgroup" | "track" => get("label"),
        _ => None,
    }?;
    Some(format!(" [{}] ", decode(words, true).trim()))
}

/// Convert a page. Works for every input.
pub fn build(source: &str) -> Page {
    let s = source.strip_prefix('\u{FEFF}').unwrap_or(source);
    let mut r = Reader {
        s,
        w: Writer::default(),
        comment_end: NextOf::new("-->"),
        comment_end_bang: NextOf::new("--!>"),
        cdata_end: NextOf::new("]]>"),
        never_closed: [false; RAW.len()],
        styles: Vec::new(),
        style_bytes: 0,
        styles_dropped: 0,
        title: None,
        title_seen: false,
        lang: None,
    };
    r.run();
    let mut w = r.w;
    w.flush();
    w.close_to(0);
    w.cuts.push(Cut {
        at: w.out.len(),
        close: String::new(),
    });
    w.out.shrink_to_fit();
    let title = r.title.filter(|t| secret_ranges(t).is_empty());
    Page {
        body: w.out,
        cuts: w.cuts,
        covers: w.covers,
        styles: r.styles,
        title,
        lang: r.lang.unwrap_or_else(|| "en".to_owned()),
        hidden_bytes: w.hidden,
        styles_dropped: r.styles_dropped,
    }
}
