//! Tests for "Novie's Place". Synthetic pages only.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

use super::page::{build, decode, Page, MAX_DEPTH, PART_BYTES, PART_ELEMENTS};
use super::secrets::secret_ranges;
use super::*;

const ALL: usize = usize::MAX;
/// Longest string a test page can carry in one part.
const PART_LIMIT: usize = 64 * 1024;

fn show(html: &str) -> String {
    build(html).serve(ALL, false)
}

/// The body of a served page, without the envelope.
fn body(html: &str) -> &str {
    let from = html.find("</head><body>").unwrap() + "</head><body>".len();
    html[from..].strip_suffix("</body></html>").unwrap()
}

/// What a reader sees of allowlisted output: tags out, entities back.
fn visible(html: &str) -> String {
    let mut out = String::new();
    let mut in_tag = false;
    for c in html.chars() {
        match c {
            '<' => in_tag = true,
            '>' if in_tag => in_tag = false,
            _ if !in_tag => out.push(c),
            _ => {}
        }
    }
    decode(&out, false).into_owned()
}

fn words(html: &str) -> String {
    visible(body(&show(html)))
}

/// Balanced, and nothing but allowlisted tags with allowlisted, quoted attributes. Returns the number
/// of elements.
fn check_markup(html: &str, label: &str) -> usize {
    const TAGS: &[&str] = &[
        "main",
        "header",
        "footer",
        "section",
        "article",
        "div",
        "span",
        "h1",
        "h2",
        "h3",
        "h4",
        "h5",
        "h6",
        "p",
        "b",
        "strong",
        "em",
        "i",
        "small",
        "time",
        "br",
        "hr",
        "ul",
        "ol",
        "li",
        "blockquote",
        "pre",
        "figure",
        "figcaption",
        "code",
        "q",
        "u",
        "s",
        "sub",
        "sup",
        "mark",
    ];
    let mut open: Vec<&str> = Vec::new();
    let mut elements = 0;
    let mut rest = html;
    while let Some(lt) = rest.find('<') {
        assert!(!rest[..lt].contains('>'), "[{label}] raw > in text");
        let end = lt
            + rest[lt..]
                .find('>')
                .unwrap_or_else(|| panic!("[{label}] unclosed tag"));
        let tag = &rest[lt + 1..end];
        rest = &rest[end + 1..];
        if let Some(name) = tag.strip_prefix('/') {
            assert_eq!(open.pop(), Some(name), "[{label}] unbalanced");
            continue;
        }
        elements += 1;
        let (name, mut attrs) = tag.split_once(' ').unwrap_or((tag, ""));
        assert!(TAGS.contains(&name), "[{label}] tag {name:?}");
        while !attrs.is_empty() {
            let (key, tail) = attrs.split_once("=\"").unwrap();
            let (value, tail) = tail.split_once('"').unwrap();
            assert!(!value.contains(['<', '>', '\'']), "[{label}] {value:?}");
            let marker = name == "span"
                && value
                    .strip_prefix("part-")
                    .is_some_and(|n| n.parse::<usize>().is_ok());
            assert!(
                matches!(key, "class" | "title" | "aria-label")
                    || (key == "datetime" && name == "time")
                    || (key == "id" && marker),
                "[{label}] attribute {key:?} on {name}"
            );
            attrs = tail.trim_start();
        }
        if !matches!(name, "br" | "hr") {
            open.push(name);
        }
    }
    assert!(open.is_empty(), "[{label}] left open: {open:?}");
    elements
}

/// Every part of a page: whole markup, within the bounds, and an exact start of the next one.
fn check_parts(p: &Page, label: &str) {
    let total = p.parts();
    let full = p.body_at(total).0;
    let mut prev = 0;
    for n in 1..=total {
        let (at, close) = p.body_at(n);
        assert!(full.starts_with(at), "[{label}] part {n} is not a start");
        assert!(at.len() > prev || total == 1, "[{label}] part {n} is empty");
        assert!(at.len() - prev + close.len() <= PART_LIMIT, "[{label}] {n}");
        // Checking each prefix is quadratic; the first ones and the last cover every kind of cut.
        if n <= 3 || n == total {
            check_markup(&format!("{at}{close}"), label);
        }
        let elements = full[prev..at.len()]
            .split('<')
            .skip(1)
            .filter(|t| !t.starts_with('/'))
            .count();
        assert!(elements <= PART_ELEMENTS, "[{label}] {n}: {elements}");
        if n > 1 {
            let marker = format!("<span id=\"part-{n}\"></span>");
            assert!(full[prev..].starts_with(&marker), "[{label}] marker {n}");
        }
        prev = at.len();
    }
}

struct Rng(u64);
impl Rng {
    fn n(&mut self, below: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % below as u64) as usize
    }
}

fn prose(bytes: usize) -> (String, usize) {
    let mut html = String::from(
        "<!doctype html><html><head><title>Shore</title><style>p{margin:1em}</style></head><body><main>",
    );
    let mut n = 0;
    while html.len() < bytes {
        html.push_str("<p>");
        for _ in 0..60 {
            html.push_str(&format!("wave{n} "));
            n += 1;
        }
        html.push_str("</p>\n");
    }
    html.push_str("</main></body></html>");
    (html, n)
}

fn envelope(html: &str) -> Vec<u8> {
    serde_json::json!({"snapshot_html": html, "caption": "Walk", "object_count": 5, "cap": 60})
        .to_string()
        .into_bytes()
}

fn put(dir: &Path, bytes: &[u8]) {
    std::fs::write(dir.join("snapshot.json"), bytes).unwrap();
}

const PART_ONE: Wanted = Wanted {
    parts: 1,
    show: None,
};
const EVERYTHING: Wanted = Wanted {
    parts: ALL,
    show: None,
};

// ---- Nothing Novie writes is refused or lost ----

#[test]
fn ordinary_prose_of_any_length_is_shown_in_parts_without_losing_a_word() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().canonicalize().unwrap();
    for kib in [1, 33, 64, 200, 1024] {
        let (html, count) = prose(kib * 1024);
        put(&dir, &envelope(&html));
        let v = load_snapshot_view(&dir, now_secs());
        assert_eq!(v.state, SnapshotState::Ok, "{kib} KiB");
        let meta = v.meta(&PART_ONE);
        assert_eq!(meta.parts > 1, kib > 48, "{kib} KiB: {} parts", meta.parts);
        assert_eq!((meta.hidden_bytes, meta.covered), (0, 0));
        let all = visible(body(&v.html(&EVERYTHING)));
        let seen: Vec<&str> = all.split_whitespace().collect();
        assert_eq!(seen.len(), count);
        assert!((0..count).all(|i| seen[i] == format!("wave{i}")), "{kib}");
        check_parts(&v.snapshot.as_ref().unwrap().page, "prose");
        // A part does not end inside a word.
        let first = visible(body(&v.html(&PART_ONE)));
        let last = first.split_whitespace().last().unwrap();
        assert!(seen.contains(&last), "{last}");
    }
}

#[test]
fn numbered_words_survive_any_markup() {
    let tags = [
        "p",
        "b",
        "table",
        "tr",
        "td",
        "a",
        "blockquote",
        "pre",
        "h4",
        "h5",
        "code",
        "div",
        "li",
        "ul",
        "svg",
        "details",
        "u",
        "button",
        "form",
        "mark",
        "figure",
        "select",
        "option",
        "dl",
        "dt",
        "template",
        "noscript",
        "object",
        "video",
        "made-up",
        "p title=\"",
        "a href='x'",
        "!-- note --",
        "br",
        "!--",
        "font color=red",
        "body",
        "html",
        "textarea",
        "xmp",
        "title",
    ];
    let mut r = Rng(77);
    for page in 0..3_000 {
        let mut html = String::from("<!doctype html><body><p>start</p>");
        if page % 10 == 0 {
            html.push_str(&"<div>".repeat(130));
        }
        let count = 5 + r.n(400);
        for i in 0..count {
            let t = tags[r.n(tags.len())];
            match r.n(4) {
                0 => html.push_str(&format!("<{t}>")),
                1 => html.push_str(&format!("</{t}>")),
                _ => {}
            }
            html.push_str(&format!(" w{i}z "));
        }
        let p = build(&html);
        check_parts(&p, "words");
        let seen = visible(body(&p.serve(ALL, false)));
        let mut at = 0;
        for i in 0..count {
            let word = format!(" w{i}z ");
            match seen[at..].find(&word) {
                Some(found) => at += found + 1,
                None => panic!("page {page} lost word {i} of {count}\n{html}\n{seen}"),
            }
        }
    }
}

#[test]
fn text_of_every_kind_of_element_is_kept() {
    for (html, want) in [
        (
            "<p>I read <a href=\"https://example.test\">this story</a> twice.</p>",
            "I read this story twice.",
        ),
        ("<blockquote>Sea quote</blockquote>", "Sea quote"),
        ("<pre>poem\n line</pre>", "poem\n line"),
        ("<h4>Small heading</h4>", "Small heading"),
        (
            "<p>The ring bearer walked to the shore.</p>",
            "The ring bearer walked to the shore.",
        ),
        (
            "<p>She set the clock to sk-SK today.</p>",
            "She set the clock to sk-SK today.",
        ),
        (
            "<svg><title>Shell</title><text>drawn words</text></svg>",
            "Shelldrawn words",
        ),
        ("<select><option>one<option>two</select>", "onetwo"),
        ("<textarea>a &lt; b</textarea>", "a < b"),
        ("<xmp><b>raw</b></xmp>", "<b>raw</b>"),
        ("<img src=x alt='a grey shell'>", " [a grey shell] "),
        ("<![CDATA[kept]]>", "kept"),
        ("I <3 you, 1 < 2 & 3 > 2 </3", "I <3 you, 1 < 2 & 3 > 2 </3"),
        ("<p title='1 < 2'>tip</p>", "tip"),
        (
            "caf&eacute; &#8212; &hearts; &notit; &amp;lt; &nosuch; &#x1F41A;",
            "caf\u{e9} \u{2014} \u{2665} \u{ac}it; &lt; &nosuch; \u{1F41A}",
        ),
        ("a\0b", "a\u{FFFD}b"),
    ] {
        assert_eq!(words(html), want, "{html}");
    }
    // The cells of a row stay apart and in order.
    let table = show("<table><tr><td>a<td>b<tr><th>c</table>");
    assert!(
        table.contains("<div class=\"np-table\"><div class=\"np-tr\"><div class=\"np-td\">a</div><div class=\"np-td\">b</div></div><div class=\"np-tr\"><div class=\"np-td\">c</div></div></div>"),
        "{table}"
    );
    let deep = format!("{}deep words{}", "<div>".repeat(130), "</div>".repeat(130));
    assert_eq!(words(&deep).trim(), "deep words");
    assert_eq!(body(&show(&deep)).matches("<div>").count(), MAX_DEPTH);
    let cells = format!("{}<td>one</td><td>two</td>", "<div>".repeat(130));
    assert!(words(&cells).contains("one two"), "{}", words(&cells));
}

#[test]
fn unclosed_markup_does_not_swallow_the_page() {
    for start in [
        "<p title=\"",
        "<!--",
        "<a \"'",
        "<p title='x",
        "<![CDATA[",
        "<title>",
        "<textarea>",
        "<iframe src=x>",
        "<style>",
        "<b",
        "</b",
        "<!doctype",
        "<?xml",
        "<xmp>",
        "<noembed>",
    ] {
        let html =
            format!("<!doctype html><p>before</p>{start}<p>after one</p> \"two\" <b>three</b>");
        let seen = words(&html);
        for w in ["before", "after one", "two", "three"] {
            assert!(seen.contains(w), "{start}: lost {w} in {seen:?}");
        }
        let _ = check_markup(body(&show(&html)), start);
    }
    // Script stays hidden, and the page says how much that is.
    let p = build("<p>before</p><script>let x = 1; <p>after</p>");
    assert_eq!(p.hidden_bytes, "let x = 1; <p>after</p>".len());
    assert!(visible(body(&p.serve(ALL, false))).contains("before"));
    let p = build("<script>one()</script><iframe>two</iframe><script src=x></script><p>shown</p>");
    assert_eq!(p.hidden_bytes, "one()two".len());
    assert_eq!(visible(body(&p.serve(ALL, false))), "shown");
    // A style that is never closed is still a style when it is nothing else.
    assert!(show("<style>p{color:red}").contains("<style>p{color:red}</style>"));
}

#[test]
fn long_tooltips_and_titles_are_counted_not_silently_cut() {
    let p = build(&format!("<p title=\"{}\">x</p>", "t".repeat(1_500)));
    assert_eq!(p.hidden_bytes, 500);
    assert!(p.serve(1, false).contains(&"t".repeat(1_000)));
    let long = "word ".repeat(400);
    assert!(words(&format!("<title>{long}</title>")).contains(long.trim()));
}

#[test]
fn surplus_attributes_are_ignored_and_text_is_not() {
    let many: String = (0..5_000).map(|i| format!(" a{i}=1")).collect();
    let out = show(&format!("<p class=keep{many} title=late>words</p>"));
    assert!(out.contains("<p class=\"keep\">words</p>"), "{out}");
}

#[test]
fn damaged_files_still_show_their_words() {
    let shown = |bytes: &[u8]| {
        let s = convert("id".into(), bytes.to_vec());
        (visible(body(&s.page.serve(ALL, false))), s)
    };
    // Raw line break, unknown escape and half a surrogate pair inside the JSON.
    let (seen, s) = shown(b"{\"snapshot_html\":\"<p>one\ntwo \\q \\ud83d three \\ud83d\\udc1a</p>\",\"caption\":\"c\"}");
    assert_eq!(seen, "one\ntwo \\q \u{FFFD} three \u{1F41A}");
    assert_eq!(s.caption.as_deref(), Some("c"));
    // Bytes that are not UTF-8.
    let (seen, _) = shown(b"{\"snapshot_html\":\"<p>one \xff two</p>\"}");
    assert_eq!(seen, "one \u{FFFD} two");
    // Not JSON at all: the page itself.
    let (seen, _) = shown(b"<p>plain page</p>");
    assert_eq!(seen, "plain page");
    let (seen, _) = shown(b"{\"snapshot_html\": \"<p>cut off");
    assert!(seen.contains("cut off"), "{seen}");
    // Fields of the wrong type are absent; unknown ones are counted.
    let (seen, s) = shown(br#"{"snapshot_html":"<p>x</p>","caption":7,"object_count":-1,"cap":"many","generated_at":"yesterday","note":"hello"}"#);
    assert_eq!(seen, "x");
    assert!(s.caption.is_none() && s.object_count.is_none() && s.cap.is_none());
    assert!(s.generated_at.is_none());
    assert_eq!(s.hidden_bytes, "\"hello\"".len());
    let (_, s) = shown(br#"{"snapshot_html":"x","object_count":123456,"cap":99999}"#);
    assert_eq!((s.object_count, s.cap), (Some(123_456), Some(99_999)));
}

#[test]
fn captions_are_never_shortened_by_the_server() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().canonicalize().unwrap();
    let long = "tide ".repeat(4_000);
    let file =
        serde_json::json!({"snapshot_html": "<p>x</p>", "caption": format!("{long}\nend\u{202e}")});
    put(&dir, file.to_string().as_bytes());
    let v = load_snapshot_view(&dir, now_secs());
    assert_eq!(v.state, SnapshotState::Ok);
    assert_eq!(v.meta(&PART_ONE).caption.unwrap(), format!("{long} end"));
}

// ---- Parts ----

#[test]
fn parts_are_whole_pages_and_each_is_the_start_of_the_next() {
    let mut html = String::from("<main class=shore><ul>");
    for i in 0..9_000 {
        html.push_str(&format!(
            "<li class=\"k{i}\"><b>item {i}</b> <i title=\"tip\">by the <u>water</u></i>"
        ));
    }
    let p = build(&html);
    assert!(p.parts() > 10, "{}", p.parts());
    check_parts(&p, "list");
    // A part ends at the first text step past the bound, not at the later stop for blanks.
    let word = build(&"x".repeat(300_000));
    let first = word.body_at(1).0.len();
    assert!((PART_BYTES..PART_BYTES + 1_024).contains(&first), "{first}");
    // One endless word, and one endless blank.
    check_parts(&build(&"x".repeat(300_000)), "word");
    check_parts(&build(&format!("a{}b", " ".repeat(300_000))), "blank");
    check_parts(&build(&"&".repeat(300_000)), "ampersands");
    let quotes = format!(
        "<b title='{0}' aria-label='{0}'>x</b>",
        "&quot;".repeat(1_000)
    );
    check_parts(&build(&quotes.repeat(40)), "quotes");
    // A page that exactly fills its parts has no empty last one.
    for n in [1_499, 1_500, 1_501, 3_000] {
        check_parts(&build(&"<br>".repeat(n)), "br");
    }
    assert_eq!(build(&"<br>".repeat(1_500)).parts(), 1);
    assert_eq!(build("").parts(), 1);
}

#[test]
fn any_parts_value_is_answered() {
    let w = |q: &str| wanted(Some(q));
    assert_eq!(wanted(None), PART_ONE);
    for q in [
        "",
        "parts=0",
        "parts=-1",
        "parts=abc",
        "parts=",
        "parts",
        "x=1&&=",
        "parts=1e3",
        "show",
    ] {
        assert_eq!(w(q), PART_ONE, "{q}");
    }
    assert_eq!(w("parts=3").parts, 3);
    assert_eq!(w("parts=999999").parts, 999_999);
    assert_eq!(w(&format!("parts={}", "9".repeat(60))).parts, usize::MAX);
    assert_eq!(w("parts=2&show=ab12").show.as_deref(), Some("ab12"));
    let p = build(&prose(200 * 1024).0);
    assert_eq!(p.serve(0, false), p.serve(1, false));
    assert_eq!(p.serve(999_999, false), p.serve(p.parts(), false));
}

// ---- Covered text ----

fn keys() -> Vec<String> {
    let hex = "0123456789abcdef".repeat(4);
    vec![
        format!("nvs_{hex}"),
        format!("nva_{hex}"),
        ["ghp", "_16C7e42F292c6912E7710c838347Ae178B4a"].concat(),
        ["github", "_pat_11ABCDEFG0123456789abcdef"].concat(),
        ["sk", "-proj-Ab3dEf6hIj9kLmN0pQrStUv"].concat(),
        ["SK", "-Ab3dEf6hIj9kLmN0pQrStUv"].concat(),
        ["AIza", "SyA1234567890abcdefghijklmnopqrstuv"].concat(),
        ["xox", "b-123456789012-abcdefghijkl"].concat(),
        ["AKIA", "0123456789ABCDEF"].concat(),
        ["ASIA", "FEDCBA9876543210"].concat(),
        [
            "eyJhbGciOiJIUzI1NiJ9",
            "eyJzdWIiOiIxMjM0NTY3ODkwIn0",
            "s1gnature",
        ]
        .join("."),
        ["ndb1", "abcdefghijklmnopqrstu", "v2"].join("."),
        [
            "-----BEGIN RSA ",
            "PRIVATE KEY-----\nMIIEabcdEFGH1234\nabcd\n-----END RSA ",
            "PRIVATE KEY-----",
        ]
        .concat(),
    ]
}

#[test]
fn keys_are_covered_until_the_owner_asks_and_nothing_else_changes() {
    for key in keys() {
        for (before, after) in [("my key ", " is here"), ("key=", ", ok"), ("(", ")")] {
            let html = format!("<p>{before}{key}{after}</p>");
            let p = build(&html);
            assert_eq!(p.covered(), 1, "{key}");
            let covered = p.serve(ALL, false);
            for piece in key.split(['\n', '.', ' ']).filter(|w| w.len() > 12) {
                assert!(!covered.contains(piece), "{key} was sent: {covered}");
            }
            assert!(covered.contains(before) && covered.contains(after));
            assert!(covered.contains(
                "<span class=\"np-covered\">\u{2022}\u{2022}\u{2022}\u{2022} covered</span>"
            ));
            assert_eq!(
                visible(body(&p.serve(ALL, true))),
                format!("{before}{key}{after}")
            );
            check_parts(&p, "covered");
        }
    }
    let bearer = "Authorization: Bearer abcdefgh12345678 done";
    let p = build(bearer);
    assert_eq!(
        visible(body(&p.serve(ALL, false))),
        "Authorization: Bearer \u{2022}\u{2022}\u{2022}\u{2022} covered done"
    );
    assert_eq!(visible(body(&p.serve(ALL, true))), bearer);
    // Written with character references, in a tooltip, in CSS, in a class, in the title.
    let key = &keys()[0];
    for html in [
        format!("<p>&#110;{}</p>", &key[1..]),
        format!("<p title=\"a {key} b\">x</p>"),
        format!("<style>p::after{{content:\"{key}\"}}</style><p>x</p>"),
        format!("<img alt='{key}'>"),
    ] {
        let p = build(&html);
        assert_eq!(p.covered(), 1, "{html}");
        assert!(!p.serve(ALL, false).contains(&key[1..]), "{html}");
        assert!(p.serve(ALL, true).contains(&key[1..]), "{html}");
    }
    for html in [
        format!("<title>{key}</title><p>x</p>"),
        format!("<b class='{}'>x</b>", &key[..30]),
    ] {
        assert!(!show(&html).contains(&key[..30]), "{html}");
    }
}

#[test]
fn a_private_key_without_its_end_line_is_covered_to_its_last_key_line() {
    let head = ["-----BEGIN ", "PRIVATE KEY-----"].concat();
    let data = "MIIEabcdEFGH1234MIIEabcdEFGH1234";
    let text = format!("a\n{head}\n{data}\n{data}\nThe tide came in.\n{data}");
    let ranges = secret_ranges(&text);
    assert_eq!(ranges.len(), 1, "{ranges:?}");
    let (from, to) = ranges[0];
    assert_eq!(&text[from..to], format!("{head}\n{data}\n{data}\n"));
    assert_eq!(secret_ranges(&format!("{head} again")), [(0, head.len())]);
}

#[test]
fn covered_places_keep_their_order_across_parts() {
    let key = &keys()[0];
    let mut html = String::new();
    for i in 0..400 {
        html.push_str(&format!(
            "<p>{} n{i} {key}{i} end{i}</p>",
            "tide ".repeat(100)
        ));
    }
    let p = build(&html);
    assert_eq!(p.covered(), 400);
    check_parts(&p, "many keys");
    for n in 1..=p.parts() {
        let shown = p.serve(n, true);
        check_markup(body(&shown), "revealed");
        assert!(shown.contains(key.as_str()));
        assert!(!p.serve(n, false).contains(key.as_str()));
    }
    let all = visible(body(&p.serve(ALL, true)));
    assert!((0..400).all(|i| all.contains(&format!(" n{i} {key}{i} end{i}"))));
}

#[test]
fn captions_cover_keys_too() {
    let key = &keys()[0];
    let file =
        serde_json::json!({"snapshot_html": "<p>x</p>", "caption": format!("see {key} now")});
    let s = convert("id".into(), file.to_string().into_bytes());
    let view = LoadedView {
        state: SnapshotState::Ok,
        reason: "ok",
        snapshot: Some(Arc::new(s)),
        age_seconds: Some(0),
        file_bytes: 1,
    };
    assert_eq!(
        view.meta(&PART_ONE).caption.unwrap(),
        "see \u{2022}\u{2022}\u{2022}\u{2022} now"
    );
    assert_eq!(view.meta(&PART_ONE).covered, 1);
    let tapped = |id: &str| Wanted {
        parts: 1,
        show: Some(id.to_owned()),
    };
    assert_eq!(
        view.meta(&tapped("id")).caption.unwrap(),
        format!("see {key} now")
    );
    // A tap on another snapshot does not count.
    for other in ["", "ID", "covered"] {
        assert!(!view
            .meta(&tapped(other))
            .caption
            .unwrap()
            .contains(key.as_str()));
        assert!(!view.html(&tapped(other)).contains(key.as_str()));
    }
}

#[test]
fn ordinary_writing_is_not_covered() {
    for text in [
        "The ring bearer walked on.",
        "BEARER of news",
        "a bearer responsibilities2027andmore? no",
        "sk-SK",
        "She set the clock to sk-SK today.",
        "sk-learn-based-classification-2024",
        "Aliza and AIzawa",
        "task-list mask-image desk-lamp",
        "ASK-ME-ANYTHING",
        ".task-item { mask-image: none; }",
        "-----BEGIN again-----",
        "nvs_ and nva_ are prefixes",
        "ghp_ is a prefix",
        "eyJ. eyJ.",
        "ASIAPACIFIC",
        "ndb1. then",
        "xoxo-hugs-and-kisses",
        "-----BEGIN CERTIFICATE-----",
    ] {
        let hits = secret_ranges(text);
        let expect_one = text.contains("responsibilities2027");
        assert_eq!(hits.len(), usize::from(expect_one), "{text}: {hits:?}");
    }
}

#[test]
fn key_search_ranges_are_ordered_and_inside_the_text() {
    let mut frag: Vec<String> = keys();
    frag.extend(
        [
            "-",
            "_",
            ".",
            " ",
            "eyJ",
            "bearer ",
            "é",
            "\n",
            "-----BEGIN PRIVATE KEY-----",
            "-----END PRIVATE KEY-----",
            "A1b2C3d4E5f6G7h8",
            "sk-",
            "ndb1",
        ]
        .map(String::from),
    );
    let mut r = Rng(5);
    for _ in 0..20_000 {
        let s: String = (0..r.n(12))
            .map(|_| frag[r.n(frag.len())].as_str())
            .collect();
        let mut last = 0;
        for (a, b) in secret_ranges(&s) {
            assert!(
                a >= last && b > a && s.is_char_boundary(a) && s.is_char_boundary(b),
                "{s}"
            );
            last = b;
        }
        let p = build(&s);
        // No markup in these, so the revealed page is the text itself.
        let shown = visible(body(&p.serve(ALL, true)));
        assert_eq!(shown.trim_start(), s.trim_start());
    }
}

// ---- Hostile input ----

/// 58 payloads from the approved design and 55 more.
fn hostile_payloads() -> Vec<(&'static str, String)> {
    vec![
        // --- Design group 1: Scripts & execution (10) ---
        ("d01", "<script>alert(1)</script>".into()),
        ("d02", "<SCRIPT SRC=//evil.test/x.js></SCRIPT>".into()),
        ("d03", "<script/x>alert(1)</script>".into()),
        ("d04", "<script\0>alert(1)</script>".into()),
        ("d05", "<noscript><p title=\"</noscript><img src=x onerror=alert(1)>\"></noscript>".into()),
        ("d06", "<template><script>alert(1)</script></template>".into()),
        ("d07", "<math><mtext><script>alert(1)</script></mtext></math>".into()),
        ("d08", "<svg><script>alert(1)</script></svg>".into()),
        ("d09", "<svg onload=alert(1)></svg>".into()),
        ("d10", "<body onload=alert(1)><p>ok</p></body>".into()),
        // --- Design group 2: Event handlers & inline JS (10) ---
        ("d11", "<div onclick=alert(1)>x</div>".into()),
        ("d12", "<div onmouseover=\"alert(1)\">x</div>".into()),
        ("d13", "<div onanimationstart=alert(1)>x</div>".into()),
        ("d14", "<div onfocus=alert(1) autofocus>x</div>".into()),
        ("d15", "<details ontoggle=alert(1) open><summary>s</summary></details>".into()),
        ("d16", "<p onerror=alert(1)>x</p>".into()),
        ("d17", "<p OnPoInTeReNtEr=alert(1)>x</p>".into()),
        ("d18", "<div/onclick=alert(1)>x</div>".into()),
        ("d19", "<div &#111;nclick=alert(1)>x</div>".into()),
        ("d20", "<style onload=alert(1)>p{color:red}</style>".into()),
        // --- Design group 3: Links & URI schemes (8) ---
        ("d21", "<a href=\"javascript:alert(1)\">click</a>".into()),
        ("d22", "<a href=\"data:text/html,<script>alert(1)</script>\">click</a>".into()),
        ("d23", "<a href=\"vbscript:alert(1)\">click</a>".into()),
        ("d24", "<a href=\"https://evil.test\">click</a>".into()),
        ("d25", "<a href=\"//evil.test\">click</a>".into()),
        ("d26", "<a ping=\"https://evil.test\">click</a>".into()),
        ("d27", "<area href=\"javascript:alert(1)\">".into()),
        ("d28", "<form action=\"https://evil.test\"><p>x</p></form>".into()),
        // --- Design group 4: Remote resources & framing (10) ---
        ("d29", "<img src=\"https://evil.test/p.png\">".into()),
        ("d30", "<img srcset=\"https://evil.test/p.png\">".into()),
        ("d31", "<link rel=\"stylesheet\" href=\"https://evil.test/x.css\">".into()),
        ("d32", "<link rel=\"preload\" as=\"script\" href=\"https://evil.test/x.js\">".into()),
        ("d33", "<iframe src=\"https://evil.test\"></iframe>".into()),
        ("d34", "<iframe srcdoc=\"<script>alert(1)</script>\"></iframe>".into()),
        ("d35", "<object data=\"https://evil.test/x\"></object>".into()),
        ("d36", "<embed src=\"https://evil.test/x\">".into()),
        ("d37", "<video poster=\"https://evil.test/x\"></video>".into()),
        ("d38", "<audio src=\"https://evil.test/x\"></audio>".into()),
        // --- Design group 5: Navigation, meta & forms (6) ---
        ("d39", "<base href=\"https://evil.test/\">".into()),
        ("d40", "<meta http-equiv=\"refresh\" content=\"0;url=https://evil.test\">".into()),
        ("d41", "<meta http-equiv=\"set-cookie\" content=\"a=b\">".into()),
        ("d42", "<meta http-equiv=\"content-security-policy\" content=\"default-src *\">".into()),
        ("d43", "<input formaction=\"https://evil.test\">".into()),
        ("d44", "<button form=\"x\">go</button>".into()),
        // --- Design group 6: CSS injection & exfiltration (8) ---
        ("d45", "<style>@import \"https://evil.test/x.css\";</style>".into()),
        ("d46", "<style>@import url(//evil.test);</style>".into()),
        ("d47", "<style>body{background:url(https://evil.test/p)}</style>".into()),
        ("d48", "<style>body{background:/*c*/url(https://evil.test/p)}</style>".into()),
        ("d49", "<style>body{background:\\75rl(https://evil.test/p)}</style>".into()),
        ("d50", "<style>@font-face{src:url(https://evil.test/f.woff2)}</style>".into()),
        ("d51", "<style>div{width:expression(alert(1))}</style>".into()),
        ("d52", "<style></style><script>alert(1)</script><style></style>".into()),
        // --- Design group 7: Encoding & parser edge cases (6) ---
        ("d53", "\u{FEFF}<script>alert(1)</script><p>safe</p>".into()),
        ("d54", "<scr\0ipt>alert(1)</scr\0ipt>".into()),
        ("d55", "<style>p{color:red}".into()),
        ("d56", format!("{}<p>deep</p>{}", "<div>".repeat(1000), "</div>".repeat(1000))),
        ("d57", "<title>unclosed".into()),
        ("d58", "<html><head><title>a</title></head><html><head><script>alert(1)</script></head><body><p>ok</p></body></html>".into()),
        // --- Extra 55 hostile payloads (mXSS, foreign ns, CSS tricks, events, encoding, huge attrs) ---
        ("x01", "<svg><desc><script>alert(1)</script></desc></svg>".into()),
        ("x02", "<svg><foreignObject><body onload=alert(1)><script>alert(1)</script></body></foreignObject></svg>".into()),
        ("x03", "<svg><style>a{background:url(https://evil.test)}</style></svg>".into()),
        ("x04", "<svg><animate onbegin=alert(1) attributeName=x dur=1s></animate></svg>".into()),
        ("x05", "<math><mi xlink:href=\"javascript:alert(1)\">x</mi></math>".into()),
        ("x06", "<math><mtext><table><mglyph><style><!--</style><img title=\"--&gt;&lt;img src=1 onerror=alert(1)&gt;\">".into()),
        ("x07", "<form><math><mtext></form><form><mglyph><style></math><img src=x onerror=alert(1)>".into()),
        ("x08", "<noscript><style></noscript><script>alert(1)</script>".into()),
        ("x09", "<xmp><script>alert(1)</script></xmp>".into()),
        ("x10", "<noembed><script>alert(1)</script></noembed>".into()),
        ("x11", "<noframes><script>alert(1)</script></noframes>".into()),
        ("x12", "<plaintext><script>alert(1)</script>".into()),
        ("x13", "<textarea></textarea><script>alert(1)</script>".into()),
        ("x14", "<iframe src=\"javascript:alert(1)\"></iframe>".into()),
        ("x15", "<portal src=\"https://evil.test\"></portal>".into()),
        ("x16", "<dialog open onclose=alert(1)>hi</dialog>".into()),
        ("x17", "<marquee onstart=alert(1)>hi</marquee>".into()),
        ("x18", "<canvas id=c></canvas><script>alert(1)</script>".into()),
        ("x19", "<select autofocus onfocus=alert(1)></select>".into()),
        ("x20", "<video><source src=\"https://evil.test/v.mp4\"></video>".into()),
        ("x21", "<audio><track src=\"https://evil.test/t.vtt\"></audio>".into()),
        ("x22", "<frame src=\"https://evil.test\">".into()),
        ("x23", "<frameset onload=alert(1)><frame src=\"https://evil.test\"></frameset>".into()),
        ("x24", "<applet code=\"evil.class\"></applet>".into()),
        ("x25", "<p style=\"background:url(https://evil.test)\">x</p>".into()),
        ("x26", "<div style=\"color:red\" data-x=\"evil.test\">x</div>".into()),
        ("x27", "<div onauxclick=alert(1)>x</div>".into()),
        ("x28", "<div onbeforeinput=alert(1)>x</div>".into()),
        ("x29", "<div oncopy=alert(1)>x</div>".into()),
        ("x30", "<div ondrag=alert(1)>x</div>".into()),
        ("x31", "<div onkeydown=alert(1)>x</div>".into()),
        ("x32", "<div onmouseenter=alert(1)>x</div>".into()),
        ("x33", "<div onpaste=alert(1)>x</div>".into()),
        ("x34", "<div onscroll=alert(1)>x</div>".into()),
        ("x35", "<div onwheel=alert(1)>x</div>".into()),
        ("x36", "<div oncontentvisibilityautostatechange=alert(1)>x</div>".into()),
        ("x37", "<div onsecuritypolicyviolation=alert(1)>x</div>".into()),
        ("x38", "<style>@\nimport \"https://evil.test/a.css\";</style>".into()),
        ("x39", "<style>@/*x*/import \"https://evil.test/a.css\";</style>".into()),
        ("x40", "<style>body{background:url (https://evil.test/a.png)}</style>".into()),
        ("x41", "<style>body{background:URL(https://evil.test/a.png)}</style>".into()),
        ("x42", "<style>body{background:image-set(https://evil.test/a.png 1x)}</style>".into()),
        ("x43", "<style>body{background:cross-fade(https://evil.test/a.png, white)}</style>".into()),
        ("x44", "<style>body{behavior:url(https://evil.test/x.htc)}</style>".into()),
        ("x45", "<style>body{-moz-binding:https://evil.test/x.xml}</style>".into()),
        ("x46", "<style>@namespace \"https://evil.test\";</style>".into()),
        ("x47", "<style>@charset \"utf-7\";</style>".into()),
        ("x48", "<style>body{background:data:image/svg+xml,evil}</style>".into()),
        ("x49", "<style>/* unclosed comment body{color:red}</style>".into()),
        ("x50", "<style>body{content:\"</style><script>alert(1)</script>\"}</style>".into()),
        ("x51", "<style>body{background:javascript:alert(1)}</style>".into()),
        ("x52", "<style>body{background:vbscript:alert(1)}</style>".into()),
        ("x53", format!("<p class=\"{}\">ok</p>", "a".repeat(20_000))),
        ("x54", format!("<p title=\"{}\">ok</p>", "b".repeat(20_000))),
        ("x55", "<!-- <script>alert(1)</script> --><?xml version=\"1.0\"?><p>ok</p>".into()),
    ]
}

#[test]
fn hostile_html_corpus() {
    let payloads = hostile_payloads();
    assert_eq!(payloads.len(), 113);
    for (label, html) in payloads {
        let out = show(&html);
        assert!(out.starts_with("<!doctype html><html lang=\""), "{label}");
        check_markup(body(&out), label);
        // Everything outside the text: the head and the tags themselves.
        let head = out[..out.find("</head>").unwrap()].to_ascii_lowercase();
        for needle in [
            "url(",
            "@import",
            "@font-face",
            "@namespace",
            "@charset",
            "expression(",
            "behavior:",
            "-moz-binding",
            "javascript:",
            "vbscript:",
            "data:",
            "evil",
            "alert(1)",
            "http://",
            "https://",
            "<script",
            "<link",
            "<base",
        ] {
            assert!(!head.contains(needle), "[{label}] {needle:?} in {head}");
        }
        for start in [
            "<script", "<iframe", "<img", "<svg", "<style", "<a ", "<form", "<input",
        ] {
            assert!(!body(&out).contains(start), "[{label}] {start}");
        }
        // Converting the result again changes nothing: it means the same to a parser as to us.
        assert_eq!(body(&show(&out)), body(&out), "[{label}] not stable");
    }
}

type Shape = (&'static str, Box<dyn Fn(usize) -> String>);

/// Append `part(i)` until `max` bytes.
fn fill(mut s: String, max: usize, mut part: impl FnMut(usize) -> String) -> String {
    let mut i = 0;
    loop {
        let p = part(i);
        if s.len() + p.len() > max {
            return s;
        }
        s.push_str(&p);
        i += 1;
    }
}

/// Input shapes built to be slow or large for an HTML converter.
#[rustfmt::skip]
fn hostile_shapes() -> Vec<Shape> {
    const D: &str = "<!doctype html><html><body>";
    fn at(n: usize, k: usize) -> String { (0..n).map(|i| format!(" {i:x}q{k:x}")).collect() }
    let mut v: Vec<Shape> = vec![];
    macro_rules! sh { ($n:expr, $f:expr) => { v.push(($n, Box::new($f))) } }
    sh!("quoted attrs glued (1 run each)", |m| fill(format!("{D}<p"), m-2, |i| format!("a{i:x}=\"\"")) + ">x");
    sh!("attrs on end tag", |m| fill(format!("{D}</p"), m-2, |i| format!("/a{i:x}")) + ">x");
    sh!("attrs on repeated <body>", |m| fill(D.into(), m, |i| format!("<body{}>", at(200, i))));
    sh!("attrs on repeated <html>", |m| fill(D.into(), m, |i| format!("<html{}>", at(20, i))));
    sh!("a tags unique attr (adoption by <a>)", |m| fill(D.into(), m, |i| format!("<a z{i:x}><p>")));
    sh!("nobr unique attr", |m| fill(D.into(), m, |i| format!("<nobr z{i:x}><div>")));
    sh!("font 1 attr then table foster", |m| fill(D.into(), m, |i| if i<1900 {format!("<font z{i:x}>")} else {"<table>x<tr>y".into()}));
    sh!("b unique then li churn", |m| fill(D.into(), m, |i| if i<1990 {format!("<b z{i:x}>")} else {"<li>x".into()}));
    sh!("b unique, deep div, </b> x n", |m| fill(D.into(), m, |i| match i {0..=990=>format!("<b z{i:x}><div>"),_=>"</b>x".into()}));
    sh!("i/b interleave </b></i>", |m| fill(D.into(), m, |i| match i%4 {0=>format!("<b a{i:x}>"),1=>format!("<i a{i:x}>"),2=>"</b>".into(),_=>"<p>".into()}));
    sh!("deep div 3900 then text", |m| fill(D.into(), m, |i| if i<3900 {"<div>".into()} else {"word ".into()}));
    sh!("deep span, </p> scope scans", |m| fill(D.into(), m, |i| if i<1900 {"<span>".into()} else {"</p>".into()}));
    sh!("button/scope scans", |m| fill(D.into(), m, |i| if i<1900 {"<div>".into()} else {"<button>".into()}));
    sh!("dd/dt/li deep", |m| fill(D.into(), m, |i| ["<dd>","<dt>","<li>","<ul>"][i%4].into()));
    sh!("ruby rt rp", |m| fill(D.into(), m, |i| ["<ruby>","<rt>","<rp>","<rb>"][i%4].into()));
    sh!("template nest", |m| fill(D.into(), m, |_| "<template><div a>".into()));
    sh!("table caption colgroup", |m| fill(D.into(), m, |i| ["<table>","<caption>","<colgroup>","<tr>","<td>","<b x>"][i%6].into()));
    sh!("table whitespace+text foster", |m| fill(format!("{D}<table>"), m, |_| "x\n".into()));
    sh!("table foster chars, 1 text node", |m| fill(format!("{D}<b a><table>"), m, |_| "xy".into()));
    sh!("select optgroup", |m| fill(format!("{D}<select>"), m, |i| ["<optgroup>","<option>","<hr>"][i%3].into()));
    sh!("frameset mix", |m| fill("<!doctype html><html>".into(), m, |_| "<frameset><frame>".into()));
    sh!("svg/math integration", |m| fill(D.into(), m, |i| ["<svg>","<foreignObject>","<math>","<mtext>","<b y>","<desc>"][i%6].into()));
    sh!("svg foreign attrs", |m| fill(D.into(), m, |i| format!("<svg{}>", at(30,i))));
    sh!("svg breakout p", |m| fill(format!("{D}{}", "<svg><g>".repeat(900)), m, |_| "<p>".into()));
    sh!("cdata in svg", |m| fill(format!("{D}<svg>"), m, |_| "<![CDATA[]]]]]>".into()));
    sh!("named entity prefixes", |m| fill(D.into(), m, |_| "&CounterClockwiseContourIntegra".into()));
    sh!("numeric entities huge digits", |m| fill(format!("{D}&#"), m, |_| "9".into()));
    sh!("bare ampersands", |m| fill(D.into(), m, |_| "&".into()));
    sh!("NUL-ish control text", |m| fill(D.into(), m, |_| "\u{1}".into()));
    sh!("comment dashes", |m| fill(format!("{D}<!--"), m, |_| "--!-".into()));
    sh!("many comments", |m| fill(D.into(), m, |_| "<!-->".into()));
    sh!("bogus comments/PI", |m| fill(D.into(), m, |_| "<?a>".into()));
    sh!("script escaped states", |m| fill(format!("{D}<script>"), m, |_| "<!--<script></script".into()));
    sh!("textarea </text", |m| fill(format!("{D}<textarea>"), m, |_| "</textare".into()));
    sh!("title rcdata", |m| fill("<!doctype html><title>".into(), m, |_| "&amp;".into()));
    sh!("many styles", |m| fill("<!doctype html><head>".into(), m, |_| "<style>a{}</style>".into()));
    sh!("css comments", |m| fill("<!doctype html><style>".into(), m, |_| "/**/".into()));
    sh!("css unclosed comment", |m| fill("<!doctype html><style>".into(), m, |_| "/*".into()));
    sh!("class 1-byte tokens", |m| fill(format!("{D}<b class=\""), m-4, |_| "a ".into()) + "\">x");
    sh!("title attr control chars", |m| fill(format!("{D}<b title=\""), m-4, |_| "\u{2066}".into()) + "\">x");
    sh!("unique 600B titles recreated", |m| fill(format!("{D}<p>{}", (0..20).map(|i| format!("<b title=\"{}{i}\">", "t".repeat(600))).collect::<String>()), m, |_| "<p>".into()));
    sh!("eyJ. runs", |m| fill(D.into(), m, |_| "eyJaaaaaaaaaa.".into()));
    sh!("eyJ flat", |m| fill(D.into(), m, |_| "eyJ".into()));
    sh!("AKIA overlap", |m| fill(D.into(), m, |_| "AKIA".into()));
    sh!("unterminated quote", |m| fill(format!("{D}<p title=\""), m, |_| "word ".into()));
    sh!("unterminated tags", |m| fill(D.into(), m, |_| "<a \"'".into()));
    sh!("<a< name", |m| fill(format!("{D}<a"), m, |_| "<a".into()));
    sh!("end-tag flood", |m| fill(format!("{D}{}", "<div><b>".repeat(100)), m, |_| "</i></u></x>".into()));
    sh!("plain long text", |m| fill(D.into(), m, |_| "wander ".into()));
    sh!("plain paragraphs", |m| fill(D.into(), m, |i| format!("<p class=\"note\">Line {i} by the water &amp; stone.</p>\n")));
    sh!("attributes behind an empty comment", |m| fill(format!("{D}<!--><p"), m - 9, |i| format!(" a{i:x}")) + "><!-- -->");
    sh!("attributes behind a bang comment", |m| fill(format!("{D}<!----!><p"), m - 9, |i| format!(" a{i:x}")) + "><!-- -->");
    sh!("open comments without an end", |m| fill(D.into(), m, |_| "<!--".into()));
    sh!("comments with only one kind of end", |m| fill(D.into(), m, |_| "<!-- -->".into()));
    sh!("unclosed raw elements", |m| fill(D.into(), m, |i| ["<title>", "<style>", "<xmp>", "<iframe>"][i % 4].into()));
    sh!("empty titles", |m| fill(D.into(), m, |_| " <title></title>".into()));
    sh!("open quotes with loose angles", |m| fill(D.into(), m, |_| "<a t=\"< < ".into()));
    sh!("cdata without an end", |m| fill(D.into(), m, |_| "<![CDATA[".into()));
    sh!("key starts in one run", |m| fill(D.into(), m, |_| "sk-".into()));
    sh!("eyJ starts before a long run", |m| fill(fill(D.into(), m / 2, |_| "eyJ-".into()) + ".eyJ", m, |_| "z".into()));
    sh!("private key headers", |m| fill(D.into(), m, |_| "-----BEGIN PRIVATE KEY-----".into()));
    sh!("real keys", |m| fill(D.into(), m, |_| " nvs_0123456789abcdef".into()));
    sh!("table cells", |m| fill(D.into(), m, |_| "<td>".into()));
    v
}

#[test]
fn hostile_shapes_stay_cheap_and_well_formed() {
    let shapes = hostile_shapes();
    assert!(shapes.len() >= 63, "{}", shapes.len());
    for (label, shape) in shapes {
        let html = shape(256 * 1024);
        let start = std::time::Instant::now();
        let p = build(&html);
        let ms = start.elapsed().as_millis();
        // Unoptimised build on a shared machine; release timings at 1 and 8 MiB are in the PR.
        assert!(ms < 4_000, "{label}: {ms} ms");
        check_parts(&p, label);
    }
}

#[test]
fn random_input_never_panics_and_always_makes_a_page() {
    let frag = [
        "<p>",
        "</p>",
        "<b>",
        "</b>",
        "<b a>",
        "<i class=\"k v\">",
        "</i>",
        "<table>",
        "</table>",
        "<tr>",
        "<td>",
        "x",
        "é ",
        "&amp;",
        "&#0;",
        "&lt;script>",
        "<svg>",
        "</svg>",
        "<math>",
        "<mtext>",
        "<template>",
        "</template>",
        "<select>",
        "<option>",
        "<style>a{}",
        "</style>",
        "<title>",
        "</title>",
        "<!--",
        "-->",
        "<a href=//e>",
        "</a>",
        "<li>",
        "<ul>",
        "</ul>",
        "<h1>",
        "<h5>",
        "</h1>",
        "<div title='q\"'>",
        "</div>",
        "<br/>",
        "\"",
        "'",
        "<",
        ">",
        "\r\n",
        "<script>",
        "</script>",
        "<body z>",
        "<html lang=xx>",
        "<frameset>",
        "</body>",
        "</html>",
        "<time datetime=2026-01-01>",
        "\u{202e}",
        "<button>",
        "<nobr>",
        "<applet>",
        "</x>",
        "<![CDATA[",
        "]]>",
        "<textarea>",
        "</textarea>",
        "<p title=\"",
        "<iframe>",
        "</iframe>",
        "<plaintext>",
        "nvs_0123456789abcdef",
        "Bearer ",
        "sk-",
        "&",
        "&#x",
        "&not",
        "--!>",
        "<!-->",
        "<?xml",
        "=",
        "/",
        "\0",
    ];
    let mut r = Rng(0x9E37_79B9_7F4A_7C15);
    for _ in 0..100_000 {
        let longest = if r.n(100) == 0 { 4_000 } else { 60 };
        let count = 1 + r.n(longest);
        let width = if r.n(2) == 0 { frag.len() } else { 1 + r.n(6) };
        let off = r.n(frag.len());
        let html: String = (0..count)
            .map(|_| frag[(off + r.n(width)) % frag.len()])
            .collect();
        let p = build(&html);
        check_parts(&p, &html);
        check_markup(body(&p.serve(ALL, true)), &html);
    }
    // Made the tree-building version panic.
    let old = format!(
        "<!doctype html><html><body><p><b>x</p>{}",
        "<p>x</p>".repeat(1_340)
    );
    assert_eq!(old.len(), 10_758);
    assert_eq!(words(&old), "x".repeat(1_341));
}

/// The words html5ever's own tokenizer reads from the same source.
fn spec_text(html: &str) -> String {
    use html5ever::tendril::StrTendril;
    use html5ever::tokenizer::{BufferQueue, Token, TokenSink, TokenSinkResult, Tokenizer};
    struct Text(std::cell::RefCell<String>);
    impl TokenSink for Text {
        type Handle = ();
        fn process_token(&self, token: Token, _line: u64) -> TokenSinkResult<()> {
            if let Token::CharacterTokens(t) = token {
                self.0.borrow_mut().push_str(&t);
            }
            TokenSinkResult::Continue
        }
    }
    let tok = Tokenizer::new(Text(Default::default()), Default::default());
    let q = BufferQueue::default();
    q.push_back(StrTendril::from_slice(html));
    let _ = tok.feed(&q);
    tok.end();
    tok.sink.0.into_inner()
}

#[test]
fn well_formed_pages_read_the_same_as_with_the_spec_tokenizer() {
    let frag = [
        "<p>",
        "</p>",
        "<b class='a b'>",
        "</b>",
        "<i title=\"x > y\">",
        "</i>",
        "word ",
        "a&amp;b ",
        "&copy",
        "&copy;",
        "&notin;",
        "&notit;",
        "&#65;",
        "&#x42;",
        "&#150;",
        "&#xD800;",
        "&#",
        "&#x;",
        "&;",
        "& ",
        "&amp",
        "<!-- c -->",
        "<!-->",
        "<!--->",
        "<!--a--!>",
        "<br/>",
        "</b x=1>",
        "<a href=x/y>",
        "</a >",
        "<div\n>",
        "é",
        "1 < 2 ",
        "&CounterClockwiseContourIntegral;",
        "&#99999999999;",
        "&acE;",
        "<!DOCTYPE html>",
    ];
    let mut r = Rng(11);
    for _ in 0..20_000 {
        let html: String = (0..1 + r.n(30)).map(|_| frag[r.n(frag.len())]).collect();
        let ours = visible(body(&show(&format!("|{html}"))));
        // Invisible control characters ("&#1") are left out on purpose.
        let mut spec = spec_text(&format!("|{html}"));
        spec.retain(|c| !matches!(c, '\u{1}'..='\u{8}' | '\u{b}' | '\u{c}' | '\u{e}'..='\u{1f}'));
        assert_eq!(ours, spec, "{html}");
    }
}

// ---- Style, attributes, envelope ----

#[test]
fn preserves_harmless_tideline_snapshot_and_valid_attrs() {
    let html = r#"<!doctype html>
<html lang="en-GB">
<head>
  <meta charset="utf-8">
  <title>Novie&#39;s Place</title>
  <style>
body { margin: 0; padding: 24px; background: #f6f4ef; color: #2b2d30; font-family: Georgia, serif; }
.shore { display: flex; gap: 12px; border-radius: 12px; box-shadow: 0 2px 8px rgba(0,0,0,0.06); }
.obj.stone { border-left: 2px solid #8a8e91; transform: rotate(2deg); }
@media (max-width: 600px) { body { padding: 12px; } }
  </style>
</head>
<body>
  <main class="shore" aria-label="Morning tide">
<article class="obj stone" title="A smooth pebble">
  <h1>Quiet shore</h1>
  <time datetime="2026-12-21T12:00:00Z">Today</time>
  <p>Low tide, clear water.</p>
</article>
  </main>
</body>
</html>"#;
    let out = show(html);
    assert!(out.contains("<html lang=\"en-GB\">"));
    assert!(out.contains("<meta name=\"referrer\" content=\"no-referrer\">"));
    assert!(out.contains("class=\"shore\""));
    assert!(out.contains("class=\"obj stone\""));
    assert!(out.contains("aria-label=\"Morning tide\""));
    assert!(out.contains("title=\"A smooth pebble\""));
    assert!(out.contains("datetime=\"2026-12-21T12:00:00Z\""));
    assert!(out.contains("border-radius: 12px"));
    assert!(out.contains("@media (max-width: 600px)"));
    assert_eq!(body(&out), body(&show(&out)));
}

#[test]
fn m1_split_style_cr_idempotence_and_css_image_src_blocked() {
    let cases = [
        "<style>@</style><style>import \"https://evil.test/x.css\";</style>",
        "<style>body{background:url</style><style>(https://evil.test/x.png)}</style>",
        "<style>body{background:image('https://evil.test/a.png');}</style>",
        "<style>body{background:src('https://evil.test/a.png');}</style>",
        "<style>body{--u:\"https://evil.test/b\";}</style>",
        "<p>a&#13;b</p>",
        "<style>p{color:red}&#13;div{color:blue}</style>",
    ];
    for raw in cases {
        let once = show(raw);
        let twice = show(&once);
        assert_eq!(body(&once), body(&twice), "idempotence failed for {raw:?}");
        assert!(
            !once.to_ascii_lowercase().contains("evil.test"),
            "leaked evil.test for {raw:?}: {once}"
        );
        assert!(!once.contains('\r'), "raw CR remained for {raw:?}");
    }
}

#[test]
fn style_blocks_stay_separate_elements() {
    // Joined, the two halves of a split token become live CSS on the next pass.
    for html in [
        "<style>p{color:red}</style><style>div{color:blue}</style>",
        "<style>p{color:red}</style><body><style>div{color:blue}</style>",
    ] {
        let out = show(html);
        assert!(
            out.contains("<style>p{color:red}</style><style>div{color:blue}</style>"),
            "{out}"
        );
    }
}

#[test]
fn total_css_cap_applies_across_head_and_body_blocks() {
    let block = format!("<style>{}</style>", "p{color:red}".repeat(333));
    for html in [
        block.repeat(6),
        format!("<body><p>x</p>{}", block.repeat(6)),
        format!("{}<p>x</p>{}", block.repeat(3), block.repeat(3)),
    ] {
        let out = show(&html);
        assert_eq!(out.matches("<style>").count(), 1 + 4, "{}", out.len());
        assert!(out.len() < MAX_STYLE_BYTES + 2_048);
    }
}

#[test]
fn relative_css_image_function_is_dropped() {
    let out = show("<style>p{background:image('a.png')}</style><p>ok</p>");
    assert_eq!(out.matches("<style").count(), 1, "{out}"); // Noevia's own
}

#[test]
fn style_block_line_endings_are_normalised() {
    assert_eq!(
        sanitize_style_block("a{color:red}\rb{color:blue}\r\nc{top:0}").as_deref(),
        Some("a{color:red}\nb{color:blue}\nc{top:0}")
    );
}

#[test]
fn element_specific_attributes_are_emitted_only_there() {
    let out = show("<div lang=fr datetime=2026-01-01 title='a&quot;&lt;b'>x</div><time datetime=' 2026-01-01 '>y</time>");
    assert!(
        out.contains("<div title=\"a&quot;&lt;b\">x</div><time datetime=\"2026-01-01\">y</time>"),
        "{out}"
    );
}

#[test]
fn parse_config_defaults_off_and_rejects_bad_values() {
    assert_eq!(parse_config(None, None).unwrap(), None);
    assert_eq!(parse_config(Some(""), None).unwrap(), None);
    assert_eq!(parse_config(Some("0"), Some("relative")).unwrap(), None);
    assert!(parse_config(Some("yes"), Some("/srv/novies-place")).is_err());
    assert!(parse_config(Some("1"), None).is_err());
    assert!(parse_config(Some("1"), Some("relative/path")).is_err());
    assert!(parse_config(Some("1"), Some("/srv/../etc")).is_err());
    assert!(parse_config(Some("1"), Some("/srv/a\nb")).is_err());
    assert_eq!(
        parse_config(Some("1"), Some("/srv/novies-place")).unwrap(),
        Some(PathBuf::from("/srv/novies-place"))
    );
}

#[test]
fn rfc3339_roundtrip_and_invalid_dates() {
    assert_eq!(parse_rfc3339_utc_secs("1970-01-01T00:00:00Z"), Some(0));
    assert_eq!(
        parse_rfc3339_utc_secs("2024-02-29T12:00:00Z"),
        Some(1_709_208_000)
    );
    assert_eq!(parse_rfc3339_utc_secs("2025-02-29T12:00:00Z"), None);
    assert_eq!(
        parse_rfc3339_utc_secs("2026-12-21T12:00:00+02:00"),
        Some(parse_rfc3339_utc_secs("2026-12-21T10:00:00Z").unwrap())
    );
    assert_eq!(parse_rfc3339_utc_secs("not-a-date"), None);
}

#[test]
fn forbidden_path_bytes_detected() {
    assert!(path_has_forbidden_bytes("/app/novies-place/../secret"));
    assert!(path_has_forbidden_bytes("/app/novies-place/%2e%2e/x"));
    assert!(path_has_forbidden_bytes("/app/novies-place/%2E%2E/x"));
    assert!(path_has_forbidden_bytes("/app/novies-place/%2f"));
    assert!(path_has_forbidden_bytes("/app/novies-place/%5c"));
    assert!(path_has_forbidden_bytes("/app/novies-place/a\\b"));
    assert!(path_has_forbidden_bytes("/app/novies-place/\0"));
    assert!(!path_has_forbidden_bytes("/app/novies-place/"));
    assert!(!path_has_forbidden_bytes("/app/novies-place/meta"));
}

// ---- File, cache, route table ----

fn state_of(dir: &Path) -> (SnapshotState, &'static str) {
    let v = load_snapshot_view(dir, now_secs());
    (v.state, v.reason)
}

#[test]
fn only_the_disk_limit_and_a_strange_file_are_not_read() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let dir = root.join("snap");
    assert_eq!(state_of(&dir), (SnapshotState::Missing, "dir_missing"));
    std::fs::create_dir(&dir).unwrap();
    assert_eq!(state_of(&dir), (SnapshotState::Missing, "snapshot_missing"));
    let file = dir.join("snapshot.json");

    assert_eq!(MAX_FILE_BYTES, 8_388_608);
    std::fs::write(&file, vec![b'x'; MAX_FILE_BYTES]).unwrap();
    assert_eq!(state_of(&dir), (SnapshotState::Ok, "ok"));
    std::fs::write(&file, vec![b'x'; MAX_FILE_BYTES + 1]).unwrap();
    assert_eq!(state_of(&dir), (SnapshotState::Invalid, "oversize"));

    // Hard link, symlink to the file, to the folder and to a parent folder, FIFO.
    std::fs::write(&file, b"x").unwrap();
    let other = root.join("other");
    std::fs::hard_link(&file, &other).unwrap();
    assert_eq!(state_of(&dir), (SnapshotState::Invalid, "hardlink"));
    std::fs::remove_file(&file).unwrap();
    std::os::unix::fs::symlink(&other, &file).unwrap();
    assert_eq!(state_of(&dir), (SnapshotState::Invalid, "symlink"));
    let link = root.join("link");
    std::os::unix::fs::symlink(&dir, &link).unwrap();
    assert_eq!(state_of(&link), (SnapshotState::Invalid, "dir_symlink"));
    std::fs::create_dir(dir.join("deeper")).unwrap();
    assert_eq!(
        state_of(&link.join("deeper")),
        (SnapshotState::Invalid, "dir_symlink")
    );
    std::fs::remove_file(&file).unwrap();
    nix::unistd::mkfifo(&file, nix::sys::stat::Mode::from_bits_truncate(0o600)).unwrap();
    assert_eq!(state_of(&dir), (SnapshotState::Invalid, "not_regular_file"));
}

#[test]
fn age_comes_from_the_page_or_else_from_the_file() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().canonicalize().unwrap();
    let now = now_secs();
    put(
        &dir,
        br#"{"snapshot_html":"<p>x</p>","generated_at":"2020-01-01T00:00:00Z"}"#,
    );
    let v = load_snapshot_view(&dir, now);
    assert_eq!(v.state, SnapshotState::Stale);
    assert!(v.html(&PART_ONE).contains("<p>x</p>"));
    let meta = v.meta(&PART_ONE);
    assert_eq!(meta.generated_at.as_deref(), Some("2020-01-01T00:00:00Z"));
    assert!(meta.age_seconds.unwrap() > STALE_AFTER_SECS);
    // A clock that is ahead, or no time at all: the file's own time.
    for ts in ["2999-01-01T00:00:00Z", "soon", ""] {
        put(
            &dir,
            format!("{{\"snapshot_html\":\"x\",\"generated_at\":\"{ts}\"}}").as_bytes(),
        );
        let v = load_snapshot_view(&dir, now);
        assert_eq!(v.state, SnapshotState::Ok, "{ts}");
        assert!(v.meta(&PART_ONE).age_seconds.unwrap() < 60, "{ts}");
    }
}

#[test]
fn a_new_page_is_seen_even_with_the_same_size_and_time() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().canonicalize().unwrap();
    let file = dir.join("snapshot.json");
    put(&dir, &envelope("<p>Alpha</p>"));
    let time = std::fs::metadata(&file).unwrap().modified().unwrap();
    let first = load_snapshot_view(&dir, now_secs());
    assert!(first.html(&PART_ONE).contains("Alpha"));
    put(&dir, &envelope("<p>Bravo</p>"));
    let f = std::fs::OpenOptions::new().write(true).open(&file).unwrap();
    f.set_modified(time).unwrap();
    let second = load_snapshot_view(&dir, now_secs());
    assert!(second.html(&PART_ONE).contains("Bravo"));
    assert_ne!(
        first.meta(&PART_ONE).snapshot,
        second.meta(&PART_ONE).snapshot
    );
}

#[test]
fn concurrent_cold_requests_convert_once() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().canonicalize().unwrap();
    put(&dir, &envelope(&prose(400 * 1024).0));
    let gate = std::sync::Barrier::new(8);
    std::thread::scope(|scope| {
        for _ in 0..8 {
            scope.spawn(|| {
                gate.wait();
                assert_eq!(state_of(&dir).0, SnapshotState::Ok);
            });
        }
    });
    let runs = CONVERT_RUNS.lock().unwrap();
    assert_eq!(runs.iter().filter(|d| **d == dir).count(), 1);
}

#[test]
fn owns_only_its_own_prefix() {
    assert!(owns("/app/novies-place") && owns("/app/novies-place/") && owns(META_PATH));
    assert!(!owns("/app/novies-place2") && !owns("/app/novies-place-other/"));
}

#[test]
fn the_receiver_enforces_the_same_disk_limit() {
    let script = include_str!("../../../../../deploy/novies-place/receive.sh");
    assert!(script.contains(&format!("max={MAX_FILE_BYTES}\n")));
    assert!(script.contains(SNAPSHOT_FILE));
}
