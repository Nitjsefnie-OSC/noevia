//! `inference-budget.cjs` `get()` (the figure core enforces) through [`model_writes::budget`]:
//! the hand-worked answers in `fixtures/budget-get-cases.json`, and the same cases through core's
//! own `createInferenceBudget` (`budget-get-oracle.cjs`) when `NOEVIA_CORE_CHECKOUT` names a core
//! checkout (pinned: `budget-get-oracle.core-ref`). `BUDGET_GET_ORACLE_REQUIRED=1` turns a skipped oracle
//! into a failure.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use js_json::{wtf16, JValue};
use model_writes::budget::{self, Figure, Memory, Parsed, Saved, Stored};

const CASES: &str = include_str!("fixtures/budget-get-cases.json");
const DEFAULT_MEMINFO: &str = "MemTotal:       67108864 kB\nMemAvailable:   1 kB\n";

fn cases() -> Vec<JValue> {
    match wtf16::parse(CASES).expect("the cases parse").get("cases") {
        JValue::Arr(items) if !items.is_empty() => items.clone(),
        _ => panic!("no cases"),
    }
}

fn name(c: &JValue) -> String {
    c.get("name").as_str().expect("a case name").to_owned()
}

/// Standard base64 (the oracle's `Buffer.from(text, 'base64')`).
fn unbase64(text: &str) -> Vec<u8> {
    let value = |c: u8| -> u32 {
        u32::from(match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => panic!("base64"),
        })
    };
    let digits: Vec<u32> = text.bytes().filter(|&c| c != b'=').map(value).collect();
    let mut out = Vec::new();
    for chunk in digits.chunks(4) {
        let n = chunk
            .iter()
            .enumerate()
            .fold(0u32, |n, (i, d)| n | (d << (18 - 6 * i)));
        out.extend(n.to_be_bytes().iter().skip(1).take(chunk.len() - 1));
    }
    out
}

fn stored(row: &JValue) -> Stored {
    let bytes = || match (row.get("text"), row.get("base64")) {
        (_, JValue::Str(b)) => unbase64(b),
        (JValue::Str(t), _) => t.as_bytes().to_vec(),
        _ => Vec::new(),
    };
    match row.get("class").as_str().expect("a storage class") {
        "missing" => Stored::Missing,
        "null" => Stored::Null,
        "integer" => Stored::Integer(row.get("value").as_num().expect("an integer") as i64),
        "real" => Stored::Real(row.get("value").as_num().expect("a real")),
        "text" => Stored::Text(bytes()),
        "blob" => Stored::Blob(bytes()),
        "throws" => Stored::Failed,
        other => panic!("unknown storage class {other}"),
    }
}

/// What the port does with one case: the start-up logs, then each get's answer and logs
/// (`None`: the port has no figure).
struct Run {
    startup_logs: Vec<String>,
    gets: Vec<Option<(Figure, Vec<String>)>>,
}

fn run(c: &JValue) -> Run {
    let reads = match c.get("reads") {
        JValue::Arr(r) => r.clone(),
        _ => panic!("{}: no reads", name(c)),
    };
    let env = c.get("env").as_str();
    let meminfo = match c.get("meminfo") {
        JValue::Null => Err(()),
        JValue::Str(s) => Ok(s.as_str()),
        _ => Ok(DEFAULT_MEMINFO),
    };
    let mut memory = Memory::default();
    let startup_logs = match memory.saved_gib(&stored(&reads[0]), " at startup") {
        Saved::Figure(_, line) => line.into_iter().collect(),
        Saved::Unsupported => Vec::new(),
    };
    let gets = reads[1..]
        .iter()
        .map(|row| {
            let r = budget::range(budget::host_ram_gib(meminfo));
            match memory.saved_gib(&stored(row), "") {
                Saved::Figure(saved, line) => Some((
                    budget::figure(saved, budget::default_gib(env), r),
                    line.into_iter().collect(),
                )),
                Saved::Unsupported => None,
            }
        })
        .collect();
    Run { startup_logs, gets }
}

fn strings(v: &JValue) -> Vec<String> {
    match v {
        JValue::Arr(items) => items
            .iter()
            .map(|s| s.as_str().expect("a string").to_owned())
            .collect(),
        JValue::Undefined => Vec::new(),
        _ => panic!("not a list of strings"),
    }
}

fn show(v: &JValue) -> String {
    wtf16::stringify(v).expect("stringifies")
}

/// The full `get()` object for a hand-written expectation.
fn expected(e: &JValue) -> JValue {
    JValue::obj([
        ("budgetGib", e.get("b").clone()),
        ("source", e.get("s").clone()),
        ("defaultGib", e.get("d").clone()),
        ("minGib", JValue::Num(2.0)),
        ("maxGib", e.get("max").clone()),
        ("hostRamGib", e.get("host").clone()),
        ("limited", e.get("lim").clone()),
    ])
}

#[test]
fn every_case_matches_its_hand_worked_answer() {
    let mut checked = 0;
    for c in cases() {
        if c.get("unsupported") == &JValue::Bool(true) {
            continue;
        }
        let n = name(&c);
        let got = run(&c);
        assert_eq!(
            got.startup_logs,
            strings(c.get("startupLogs")),
            "{n}: start-up logs"
        );
        let expect = match c.get("expect") {
            JValue::Arr(e) => e.clone(),
            _ => panic!("{n}: no expect"),
        };
        assert_eq!(
            got.gets.len(),
            expect.len(),
            "{n}: one answer per later read"
        );
        for (i, (g, e)) in got.gets.iter().zip(&expect).enumerate() {
            let (figure, logs) = g.as_ref().unwrap_or_else(|| panic!("{n} #{i}: no figure"));
            assert_eq!(show(&figure.to_json()), show(&expected(e)), "{n} #{i}");
            assert_eq!(logs, &strings(e.get("logs")), "{n} #{i}: logs");
            checked += 1;
        }
    }
    assert!(checked >= 60, "only {checked} answers checked");
}

#[test]
fn a_row_the_port_cannot_hold_gives_no_figure_and_keeps_the_memory() {
    let unsupported: Vec<JValue> = cases()
        .into_iter()
        .filter(|c| c.get("unsupported") == &JValue::Bool(true))
        .collect();
    assert!(!unsupported.is_empty());
    for c in unsupported {
        let got = run(&c);
        assert!(got.gets.iter().all(Option::is_none), "{}", name(&c));
    }
    let mut memory = Memory {
        last_known: Some(24.0),
        last_known_auto: true,
        unreadable_logged: true,
    };
    let row = Stored::Text(br#"{"budgetGib":1e999}"#.to_vec());
    assert_eq!(budget::parse_stored(&row), Parsed::Unsupported);
    assert_eq!(memory.saved_gib(&row, ""), Saved::Unsupported);
    assert_eq!(
        memory,
        Memory {
            last_known: Some(24.0),
            last_known_auto: true,
            unreadable_logged: true
        }
    );
}

#[test]
fn number_is_javascripts() {
    let n = |text: &str| budget::js_number(&wtf16::parse(text).unwrap());
    assert_eq!(n("24").unwrap(), 24.0);
    assert_eq!(n("null").unwrap(), 0.0);
    assert_eq!(n("true").unwrap(), 1.0);
    assert_eq!(n("false").unwrap(), 0.0);
    assert_eq!(n("\"\"").unwrap(), 0.0);
    assert_eq!(n("\" 12 \"").unwrap(), 12.0);
    assert_eq!(n("\"0b11\"").unwrap(), 3.0);
    assert_eq!(n("[]").unwrap(), 0.0);
    assert_eq!(n("[null]").unwrap(), 0.0);
    assert_eq!(n("[[[7]]]").unwrap(), 7.0);
    assert_eq!(n("[\" 7 \"]").unwrap(), 7.0);
    assert!(n("[1,2]").unwrap().is_nan());
    assert!(n("[true]").unwrap().is_nan());
    assert!(n("{}").unwrap().is_nan());
    assert!(n("{\"valueOf\":1}").unwrap().is_nan());
    assert!(n("{\"toString\":1}").is_err());
    assert!(n("[[{\"toString\":1}]]").is_err());
    assert!(budget::js_number(&JValue::Undefined).unwrap().is_nan());
}

#[test]
fn the_figure_is_held_to_the_range() {
    let r = budget::range(Some(64.0));
    let f = budget::figure(Some(f64::INFINITY), 16.0, r);
    assert_eq!(
        (f.budget_gib, f.admin, f.limited),
        (1_000_000.0, true, true)
    );
    let f = budget::figure(None, 16.0, r);
    assert_eq!((f.budget_gib, f.admin, f.limited), (16.0, false, false));
    let f = budget::figure(Some(0.5), 16.0, r);
    assert_eq!((f.budget_gib, f.limited), (2.0, true));
    let wide = budget::range(None);
    let f = budget::figure(Some(500.0), 16.0, wide);
    assert_eq!((f.budget_gib, f.limited), (500.0, false));
    assert_eq!(
        show(&f.to_json()),
        r#"{"budgetGib":500,"source":"admin","defaultGib":16,"minGib":2,"maxGib":1000000,"hostRamGib":null,"limited":false}"#
    );
}

/// Every case through core's own code, byte for byte.
#[test]
fn core_answers_every_case_the_same() {
    let required = std::env::var("BUDGET_GET_ORACLE_REQUIRED").as_deref() == Ok("1");
    let Some(core) = std::env::var_os("NOEVIA_CORE_CHECKOUT") else {
        assert!(
            !required,
            "BUDGET_GET_ORACLE_REQUIRED=1 but NOEVIA_CORE_CHECKOUT is unset"
        );
        eprintln!("skipped: NOEVIA_CORE_CHECKOUT is unset");
        return;
    };
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests");
    let node = std::env::var_os("NODE").unwrap_or_else(|| "node".into());
    let out = match std::process::Command::new(node)
        .arg(dir.join("budget-get-oracle.cjs"))
        .arg(dir.join("fixtures/budget-get-cases.json"))
        .env("NOEVIA_CORE_CHECKOUT", core)
        .output()
    {
        Ok(out) => out,
        Err(e) => {
            assert!(!required, "the oracle did not start: {e}");
            eprintln!("skipped: node did not start: {e}");
            return;
        }
    };
    assert!(
        out.status.success(),
        "the oracle failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let answers = match wtf16::parse(&String::from_utf8(out.stdout).unwrap()).unwrap() {
        JValue::Arr(a) => a,
        _ => panic!("the oracle answered no list"),
    };
    let cases = cases();
    assert_eq!(answers.len(), cases.len());
    let mut equal = 0;
    for (c, node) in cases.iter().zip(&answers) {
        let n = name(c);
        assert_eq!(node.get("name").as_str(), Some(n.as_str()));
        let got = run(c);
        if c.get("unsupported") == &JValue::Bool(true) {
            // Node has a figure the port refuses to guess.
            assert!(got.gets.iter().all(Option::is_none), "{n}");
            continue;
        }
        assert_eq!(
            got.startup_logs,
            strings(node.get("startupLogs")),
            "{n}: start-up logs"
        );
        let node_gets = match node.get("gets") {
            JValue::Arr(g) => g,
            _ => panic!("{n}: no gets"),
        };
        assert_eq!(got.gets.len(), node_gets.len(), "{n}");
        for (i, (g, ng)) in got.gets.iter().zip(node_gets).enumerate() {
            let (figure, logs) = g.as_ref().unwrap();
            assert_eq!(show(&figure.to_json()), show(ng.get("get")), "{n} #{i}");
            assert_eq!(logs, &strings(ng.get("logs")), "{n} #{i}: logs");
            equal += 1;
        }
    }
    eprintln!("{equal} answers equal to core's");
    assert!(equal >= 60);
}

/// Owner 2026-12-01: the host's RAM (29.7 GiB here) no longer caps the budget.
#[test]
fn the_host_ram_does_not_cap_the_budget() {
    let r = budget::range(Some(29.7));
    assert_eq!(r.host_ram_gib, Some(29.7));
    let f = budget::figure(Some(100_000.0), 16.0, r);
    assert_eq!((f.budget_gib, f.limited), (100_000.0, false));
    let put = budget::put(true, Some(br#"{"budgetGib":100000}"#), 16.0, Some(29.7)).unwrap();
    assert_eq!((put.status, put.save), (200, Some(100_000.0)));
    let put = budget::put(true, Some(br#"{"budgetGib":64.5}"#), 16.0, Some(29.7)).unwrap();
    assert_eq!((put.status, put.save), (200, Some(64.5)));
    let put = budget::put(true, Some(br#"{"budgetGib":1.9}"#), 16.0, Some(29.7)).unwrap();
    assert_eq!(put.status, 400);
}
