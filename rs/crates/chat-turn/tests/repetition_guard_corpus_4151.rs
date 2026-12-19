//! #4145 / #4151: repetition-guard false-positive & real-loop corpus regression suite.
//!
//! Exercises multi-seed randomized 1..=6-char streaming frames across:
//! - Legitimate structured and repeated outputs within documented upper bounds (16 KB structured,
//!   24 KB Markdown tables, cyclic zero-literal arrays).
//! - Real runaway loops in prose (4 KB bar), reasoning (768 bar), structured data (<= 17 KB),
//!   and Markdown tables (<= 25 KB).
//! - Adversarial prose loops (`[1] ...` citations, `[text](url)` Markdown links, braced prose
//!   containing `. ` + `;`) that must stay at the 4 KB prose bar.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

use chat_turn::repetition::RepetitionGuard;

struct Lcg(u64);

impl Lcg {
    fn next(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        self.0 >> 33
    }
}

/// Feeds 1..=6-char randomized frames; returns `Some(char_offset)` where the guard tripped.
fn trip_offset(mut guard: RepetitionGuard, text: &str, seed: u64) -> Option<usize> {
    let chars: Vec<char> = text.chars().collect();
    let mut rng = Lcg(seed);
    let mut i = 0usize;
    while i < chars.len() {
        #[allow(clippy::cast_possible_truncation)]
        let n = 1 + (rng.next() % 6) as usize;
        let end = (i + n).min(chars.len());
        let frame: String = chars[i..end].iter().collect();
        i = end;
        if guard.push(&frame) {
            return Some(i);
        }
    }
    None
}

fn non_periodic_prose(n: usize, salt: &str) -> String {
    let words = [
        "the",
        "model",
        "reviews",
        "quarterly",
        "figures",
        "carefully",
        "before",
        "drafting",
        "a",
        "summary",
        "for",
        "stakeholders",
        "who",
        "expect",
        "clear",
        "numbers",
        "and",
        "honest",
        "caveats",
        "about",
        "risk",
        "timing",
        "budget",
        "scope",
    ];
    let mut s = String::from(salt);
    let mut k = 7usize;
    while s.chars().count() < n {
        k = (k * 31 + 17) % 9973;
        s.push(' ');
        s.push_str(words[k % words.len()]);
        if k.is_multiple_of(11) {
            s.push('.');
        }
    }
    s.chars().take(n - 1).collect::<String>() + "\n"
}

fn fence(lang: &str, body: &str) -> String {
    format!("Here you go:\n\n```{lang}\n{body}```\n\nDone.\n")
}

fn row(cells: &[&str]) -> String {
    format!("| {} |\n", cells.join(" | "))
}

#[derive(Clone, Copy)]
enum Expect {
    Pass,
    /// Trips at or below the given max char offset across all seeds.
    TripAtMost(usize),
    /// Above the documented 16 KB / 24 KB upper ceiling: recorded in probe output.
    AboveCeiling(usize),
}

impl Expect {
    fn label(self) -> String {
        match self {
            Expect::Pass => "pass".to_owned(),
            Expect::TripAtMost(max) => format!("trip <={max}"),
            Expect::AboveCeiling(max) => format!("above-ceiling (<={max})"),
        }
    }
}

#[test]
fn repetition_guard_corpus_4151() {
    let mut cases: Vec<(&str, bool, String, Expect)> = Vec::new(); // (name, is_reasoning, text, expect)

    // --- (a) r1 corpus ---
    let html_grid = format!(
        "<div class=\"grid\">\n{}</div>\n",
        "  <div class=\"cell\"><span class=\"label\"></span></div>\n".repeat(200)
    );
    cases.push((
        "a01 HTML grid 200 cells raw",
        false,
        html_grid,
        Expect::Pass,
    ));

    let json40 = format!(
        "[\n{}  {{\n    \"id\": null,\n    \"name\": \"\",\n    \"email\": \"\",\n    \"active\": false\n  }}\n]\n",
        "  {\n    \"id\": null,\n    \"name\": \"\",\n    \"email\": \"\",\n    \"active\": false\n  },\n"
            .repeat(39)
    );
    cases.push((
        "a02 40 JSON objects raw",
        false,
        json40.clone(),
        Expect::Pass,
    ));
    cases.push((
        "a02b 40 JSON objects fenced",
        false,
        fence("json", &json40),
        Expect::Pass,
    ));

    let csv200 = format!(
        "sku,qty,status,note\n{}",
        "SKU-000,0,pending,TBD\n".repeat(200)
    );
    cases.push(("a03 CSV 200 rows", false, csv200, Expect::Pass));

    let na200 = format!(
        "{}{}{}",
        row(&["Name", "Value", "Notes"]),
        row(&["---", "---", "---"]),
        row(&["N/A", "N/A", "N/A"]).repeat(200)
    );
    cases.push(("a04 N/A rows x200", false, na200, Expect::Pass));

    cases.push((
        "a05 class lines x100",
        false,
        "  <li class=\"nav-item\"><a class=\"nav-link\" href=\"#\">Link</a></li>\n".repeat(100),
        Expect::Pass,
    ));
    cases.push((
        "a06 C zero array 4096",
        false,
        format!(
            "static const uint8_t buf[4096] = {{\n{}}};\n",
            "0x00, ".repeat(4096)
        ),
        Expect::Pass,
    ));

    let narrow = format!(
        "{}{}{}",
        row(&["A", "B"]),
        row(&["-", "-"]),
        row(&["TBD", "0"]).repeat(200)
    );
    let medium = format!(
        "{}{}{}",
        row(&["A", "B", "C", "D", "E", "F"]),
        row(&["-", "-", "-", "-", "-", "-"]),
        row(&["TBD", "TBD", "TBD", "TBD", "0", "0"]).repeat(200)
    );
    let wide_row = row(&["TBD"; 22]); // ~134 chars -> 26.8 KB > 24 KB documented ceiling
    let wide = format!(
        "{}{}{}",
        row(&["H"; 22]),
        row(&["-"; 22]),
        wide_row.repeat(200)
    );
    cases.push(("a07 table 200 narrow", false, narrow, Expect::Pass));
    cases.push(("a08 table 200 medium", false, medium, Expect::Pass));
    cases.push((
        "a09 table 200 wide (~26.8K > 24K ceiling)",
        false,
        wide,
        Expect::AboveCeiling(25_500),
    ));

    let jlog = "{\"ts\":\"2026-01-01T00:00:00Z\",\"level\":\"info\",\"service\":\"api\",\"msg\":\"health check ok\",\"status\":200}\n".repeat(60);
    cases.push((
        "a10 60 JSON log lines raw",
        false,
        jlog.clone(),
        Expect::Pass,
    ));
    cases.push((
        "a10b 60 JSON log lines fenced",
        false,
        fence("json", &jlog),
        Expect::Pass,
    ));

    let b64 = format!("{}\n", "YWJj".repeat(19)).repeat(110);
    cases.push(("a11 base64 76-col (8.5K)", false, b64, Expect::Pass));

    let svg = format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\">\n{}</svg>\n",
        "  <path d=\"M10 10 L20 20 L30 10 Z\" stroke=\"#000\" fill=\"none\"/>\n".repeat(100)
    );
    cases.push(("a12 SVG 100 paths raw", false, svg.clone(), Expect::Pass));
    cases.push((
        "a12b SVG 100 paths fenced",
        false,
        fence("svg", &svg),
        Expect::Pass,
    ));

    let css = ".cell {\n  display: flex;\n  padding: 0;\n  margin: 0;\n  border: 1px solid #ccc;\n  color: #333;\n}\n".repeat(50);
    cases.push(("a13 CSS 50 blocks raw", false, css.clone(), Expect::Pass));
    cases.push((
        "a13b CSS 50 blocks fenced",
        false,
        fence("css", &css),
        Expect::Pass,
    ));

    let tbd: String = (1..=300).map(|i| format!("{i}. TBD\n")).collect();
    cases.push(("a14 numbered TBD list 300", false, tbd, Expect::Pass));

    let verse = non_periodic_prose(240, "Verse");
    let chorus = "Oh the river runs, the river runs\nand carries all our yesterdays\ndown to the sea, down to the sea\n";
    let poem: String = (0..6)
        .map(|i| {
            format!(
                "{}{}\n",
                verse.replace("Verse", &format!("Verse{i}")),
                chorus
            )
        })
        .collect();
    cases.push(("a15 poem chorus x6", false, poem, Expect::Pass));

    let idx: String = (0..300)
        .map(|i| format!("    assert_eq!(arr[{i}], 0);\n"))
        .collect();
    cases.push(("a16 index tests 300", false, idx, Expect::Pass));
    cases.push((
        "a17 CJK x30",
        false,
        "这是一个用于检查重复的测试句子。\n".repeat(30),
        Expect::Pass,
    ));

    // --- (b) unfenced & structured legit cases ---
    let csv300 = format!(
        "date,product,qty,price,status,location\n{}",
        "2026-01-01,widget,0,0.00,pending,warehouse-a\n".repeat(300)
    );
    cases.push((
        "b01 CSV 300 rows raw (13.5K)",
        false,
        csv300.clone(),
        Expect::Pass,
    ));
    cases.push((
        "b01f CSV 300 rows fenced",
        false,
        fence("csv", &csv300),
        Expect::Pass,
    ));

    let yaml_250 = format!(
        "items:\n{}",
        "  - name: placeholder\n    value: 0\n    enabled: false\n".repeat(250)
    );
    cases.push((
        "b02a YAML 250 items raw (13.8K)",
        false,
        yaml_250.clone(),
        Expect::Pass,
    ));
    cases.push((
        "b02af YAML 250 items fenced",
        false,
        fence("yaml", &yaml_250),
        Expect::Pass,
    ));
    let yaml_500 = format!(
        "items:\n{}",
        "  - name: placeholder\n    value: 0\n    enabled: false\n".repeat(500)
    );
    cases.push((
        "b02b YAML 500 items (27.5K > 16K ceiling)",
        false,
        yaml_500,
        Expect::AboveCeiling(17_000),
    ));

    let obj = "{\"id\":0,\"name\":\"\",\"tags\":[],\"active\":false},";
    let minjson_12k = format!(
        "[{}{}]",
        obj.repeat(12_288 / obj.len()),
        "{\"id\":0,\"name\":\"\",\"tags\":[],\"active\":false}"
    );
    cases.push((
        "b03a 12K minified JSON 1 line raw",
        false,
        minjson_12k.clone(),
        Expect::Pass,
    ));
    cases.push((
        "b03af 12K minified JSON 1 line fenced",
        false,
        fence("json", &(minjson_12k + "\n")),
        Expect::Pass,
    ));
    let minjson_20k = format!(
        "[{}{}]",
        obj.repeat(20_480 / obj.len()),
        "{\"id\":0,\"name\":\"\",\"tags\":[],\"active\":false}"
    );
    cases.push((
        "b03b 20K minified JSON (> 16K ceiling)",
        false,
        minjson_20k,
        Expect::AboveCeiling(17_000),
    ));

    let asm_bytes = format!(
        "buf:\n{}",
        "    .byte 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00\n".repeat(256)
    );
    cases.push((
        "b04a asm .byte x256 raw (14.6K)",
        false,
        asm_bytes.clone(),
        Expect::Pass,
    ));
    cases.push((
        "b04b asm .byte x256 fenced",
        false,
        fence("asm", &asm_bytes),
        Expect::Pass,
    ));

    let nops = format!("pad:\n{}    ret\n", "    nop\n".repeat(600));
    cases.push(("b04c asm nop x600 raw (4.8K)", false, nops, Expect::Pass));

    let xxd: String = (0..300)
        .map(|i| {
            format!(
                "{:08x}: 0000 0000 0000 0000 0000 0000 0000 0000  ................\n",
                i * 16
            )
        })
        .collect();
    cases.push(("b04d xxd dump 300 lines", false, xxd, Expect::Pass));

    let t400 = format!(
        "{}{}{}",
        row(&["Name", "Role", "Team", "Start", "Score", "Notes"]),
        row(&["---"; 6]),
        row(&["TBD", "TBD", "TBD", "2026-01-01", "0", "N/A"]).repeat(400)
    );
    cases.push(("b05 table 400 rows (18.0K)", false, t400, Expect::Pass));

    let sql = "INSERT INTO users (name, email, active) VALUES ('test', 'test@example.com', 1);\n"
        .repeat(200);
    cases.push((
        "b06 SQL INSERT x200 raw (16.0K)",
        false,
        sql.clone(),
        Expect::Pass,
    ));
    cases.push((
        "b06f SQL INSERT x200 fenced",
        false,
        fence("sql", &sql),
        Expect::Pass,
    ));

    let log: String = (1..=300)
        .map(|i| format!("2026-12-16 10:00:00.000 INFO worker-1 heartbeat ok seq={i}\n"))
        .collect();
    cases.push(("b07 log 300 lines counter", false, log, Expect::Pass));

    // --- (c) real loops ---
    cases.push((
        "c01 ok\\n x2000",
        false,
        "ok\n".repeat(2000),
        Expect::TripAtMost(4_500),
    ));
    let p600 = non_periodic_prose(600, "P");
    cases.push((
        "c02 600-char para x10",
        false,
        p600.repeat(10),
        Expect::TripAtMost(4_500),
    ));
    let p1500 = non_periodic_prose(1500, "Q");
    cases.push((
        "c03 1500-char para x5",
        false,
        p1500.repeat(5),
        Expect::TripAtMost(6_020),
    ));
    let p200 = non_periodic_prose(200, "R");
    cases.push((
        "c04 200-char x20 reasoning",
        true,
        p200.repeat(20),
        Expect::TripAtMost(1_700),
    ));
    cases.push((
        "c05 alternating A/B x100",
        false,
        "Let me double-check that calculation.\nActually, the first answer was right.\n"
            .repeat(100),
        Expect::TripAtMost(4_500),
    ));

    let jl =
        "{\"id\": 1, \"name\": \"Alice\", \"email\": \"alice@example.com\", \"role\": \"admin\"}\n";
    cases.push((
        "c06 JSONL loop x5000 raw",
        false,
        jl.repeat(5000),
        Expect::TripAtMost(17_000),
    ));
    cases.push((
        "c06f JSONL loop fenced",
        false,
        format!("```json\n{}", jl.repeat(5000)),
        Expect::TripAtMost(17_000),
    ));
    let pj = "  {\n    \"id\": 1,\n    \"name\": \"Alice\",\n    \"email\": \"alice@example.com\"\n  },\n";
    cases.push((
        "c06p pretty JSON loop x5000",
        false,
        format!("[\n{}", pj.repeat(5000)),
        Expect::TripAtMost(17_000),
    ));
    cases.push((
        "c06m minified JSON loop 1 line",
        false,
        format!("[{}", obj.repeat(5000)),
        Expect::TripAtMost(17_000),
    ));
    cases.push((
        "c06r JSONL loop in reasoning",
        true,
        jl.repeat(500),
        Expect::TripAtMost(1_000),
    ));
    cases.push((
        "c07 HTML div loop x3000",
        false,
        "<div class=\"item\">Item</div>\n".repeat(3000),
        Expect::TripAtMost(17_000),
    ));
    cases.push((
        "c08 table row loop x3000",
        false,
        row(&["Alice", "30", "Engineer"]).repeat(3000),
        Expect::TripAtMost(25_000),
    ));
    cases.push((
        "c08f table row loop fenced x3000",
        false,
        format!("```\n{}", row(&["Alice", "30", "Engineer"]).repeat(3000)),
        Expect::TripAtMost(25_000),
    ));

    // --- (x) adversarial prose loops ---
    cases.push((
        "x01 citation-line loop '[1] ...'",
        false,
        "[1] See the official documentation at https://example.com/docs for more details.\n"
            .repeat(600),
        Expect::TripAtMost(4_500),
    ));
    cases.push((
        "x02 <p> prose loop",
        false,
        "<p>I apologize for the confusion, let me try again.</p>\n".repeat(800),
        Expect::TripAtMost(17_000),
    ));
    cases.push((
        "x03 plain prose line loop",
        false,
        "I apologize for the confusion, let me try again.\n".repeat(800),
        Expect::TripAtMost(4_500),
    ));
    cases.push((
        "x04 markdown link list loop",
        false,
        "[Read the full guide here](https://example.com/guide)\n".repeat(800),
        Expect::TripAtMost(4_500),
    ));
    cases.push((
        "x05 wide table 200 rows (~31.6K > 24K ceiling)",
        false,
        format!("{}{}", row(&["H"; 26]), row(&["TBD"; 26]).repeat(200)),
        Expect::AboveCeiling(25_500),
    ));

    println!("\nPROBE|case|guard|len|trip_offset|expect");
    for (i, (name, is_reasoning, text, expect)) in cases.iter().enumerate() {
        let guard = if *is_reasoning {
            RepetitionGuard::for_reasoning(true)
        } else {
            RepetitionGuard::for_content(true)
        };
        let mut offs = Vec::new();
        for seed in [1u64, 2, 3] {
            offs.push(trip_offset(guard.clone(), text, seed + (i as u64) * 7));
        }
        let shown: Vec<String> = offs
            .iter()
            .map(|o| o.map_or_else(|| "-".to_owned(), |v| v.to_string()))
            .collect();
        let g_label = if *is_reasoning { "R" } else { "C" };
        println!(
            "PROBE|{name}|{g_label}|{}|{}|{}",
            text.chars().count(),
            shown.join("/"),
            expect.label()
        );
        for (seed_idx, off) in offs.iter().enumerate() {
            match *expect {
                Expect::Pass => {
                    assert!(
                        off.is_none(),
                        "case {name:?} seed {} must NOT trip, got {off:?}",
                        seed_idx + 1
                    );
                }
                Expect::TripAtMost(max) | Expect::AboveCeiling(max) => {
                    assert!(
                        off.is_some_and(|v| v <= max),
                        "case {name:?} seed {} expected trip <= {max}, got {off:?}",
                        seed_idx + 1
                    );
                }
            }
        }
    }
}
