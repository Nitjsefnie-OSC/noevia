//! L38 F8 (owner, 2026-12-15): web search is chosen per request by the decision service, with no composer chip;
//! personal toolboxes are off outside the Diary unless the person opted in; everything else is available
//! unless they turned it off. The decision service is a deterministic stub here (a perfect answer table keyed on
//! the message, or no answer at all), so the suite is strict: a label is met exactly or the test fails.
//! The labelled messages are `tests/fixtures/web-need-eval.v1.json`, which is also the live eval set (see the
//! PR text; no live model is run here). Synthetic inputs only.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use chat_prepare::offer::{self, OfferInput, ToolPolicy, ToolTurn};
use chat_prepare::toolboxes::{Toolbox, Writes};
use chat_prepare::web_need::{self, Stage1, WebChoice};
use js_json::JValue;

const EVAL: &str = include_str!("../fixtures/web-need-eval.v1.json");

fn qa_box(id: &str, tool: &str) -> Toolbox {
    Toolbox {
        id: id.to_string(),
        label: id.to_string(),
        source: "builtin".to_string(),
        in_app: true,
        server: None,
        tools: vec![JValue::obj([(
            "function",
            JValue::obj([("name", JValue::Str(tool.to_string()))]),
        )])],
        reads: vec![tool.to_string()],
    }
}

fn strs(ids: &[&str]) -> JValue {
    JValue::Arr(ids.iter().map(|s| JValue::Str((*s).to_string())).collect())
}

/// Every box a deployment can offer: the public ones and one of each personal kind.
fn catalogue() -> Vec<Toolbox> {
    vec![
        qa_box("core", "get_current_time"),
        qa_box("web-search", "web_search"),
        qa_box("web-crawl", "web_crawl"),
        qa_box("offline-wikipedia", "wiki_lookup"),
        qa_box("diary", "diary_read_month"),
        qa_box("storage-files", "storage_list_folder"),
        qa_box("gdrive", "gdrive_search"),
        qa_box("nextcloud-notes", "nc_notes_search"),
        qa_box("nextcloud-mail", "nc_mail_list"),
        qa_box("nextcloud-calendar", "nc_calendar_events"),
    ]
}

const PERSONAL: [&str; 7] = [
    "diary",
    "storage-files",
    "gdrive",
    "nextcloud-notes",
    "nextcloud-mail",
    "nextcloud-calendar",
    "nextcloud-files",
];

/// The stub decision service: a perfect answer for a labelled message (confidence 0.9), none otherwise.
fn stub_model(message: &str) -> Option<(&'static str, f64)> {
    let doc = js_json::parse(EVAL).unwrap();
    let JValue::Arr(cases) = doc.get("cases") else {
        panic!("cases")
    };
    cases
        .iter()
        .find(|c| c.get("message").as_str() == Some(message))
        .map(|c| match c.get("expect").as_str() {
            Some("web") => (web_need::WEB, 0.9),
            _ => (web_need::NONE, 0.9),
        })
}

#[derive(Default)]
struct In<'a> {
    project: Option<JValue>,
    turn_toolboxes: Option<&'a [&'a str]>,
    web_mode: Option<&'a str>,
    web_chip: Option<bool>,
    policy: Option<ToolPolicy>,
    /// `false`: the decision service gives no answer.
    ask_model: Option<bool>,
}

struct Out {
    selected: Vec<String>,
    tools: Vec<String>,
}

impl Out {
    fn has_box(&self, id: &str) -> bool {
        self.selected.iter().any(|s| s == id)
    }
    fn has_tool(&self, name: &str) -> bool {
        self.tools.iter().any(|s| s == name)
    }
}

/// A free chat (or the given project) through the same steps chat_prepare_native.rs runs: the web choice, the
/// stub decision, `effective_chip`, then `select` and `offer`.
fn run(message: &str, i: In<'_>) -> Out {
    let boxes = catalogue();
    let project = i.project.unwrap_or(JValue::Null);
    let policy = i.policy.unwrap_or(ToolPolicy {
        personal_gate: true,
        ..ToolPolicy::default()
    });
    let choice = web_need::web_choice(
        i.web_mode,
        i.web_chip,
        policy.off.iter().any(|o| o == "web-search"),
    );
    let verdict = if choice == WebChoice::Auto && !policy.diary_context {
        let answer = match i.ask_model {
            Some(false) => None,
            _ => stub_model(message),
        };
        web_need::resolve(message, answer)
    } else {
        web_need::resolve("", None)
    };
    let web_chip = web_need::effective_chip(choice, verdict.web);
    let turn_toolboxes = i.turn_toolboxes.map_or(JValue::Undefined, strs);
    let writes = Writes::new(&boxes, &|_| false);
    let ready = |_: &Toolbox| true;
    let account_ready = |_: &str| true;
    let connected = vec!["gdrive".to_string()];
    let turn = ToolTurn {
        policy,
        project: &project,
        diary_extras_id: Some("qa-diary-extras"),
        message,
        history: &[],
        turn_toolboxes: &turn_toolboxes,
        web_chip,
        compact_only: false,
        boxes: &boxes,
        connected: &connected,
        diary_enabled: true,
        oauth_ids: &[],
        account_ready: &account_ready,
        automatic_ready: &ready,
        writes: &writes,
        local: true,
        strip_private: false,
        cloud_ungranted: false,
    };
    let sel = offer::select(&turn);
    let blocks = |_: &str, _: bool| false;
    let prefill = |_: &str, _: Option<&str>| Some(100_000.0);
    let o = offer::offer(
        &turn,
        &sel,
        OfferInput {
            ranked: None,
            model: "qa-local-model",
            prefill: &prefill,
            machine_scope: None,
            policy_blocks: &blocks,
            template_gate: false,
        },
    )
    .unwrap();
    Out {
        selected: sel.selected,
        tools: o
            .resolved
            .tools
            .iter()
            .filter_map(|t| t.get("function").get("name").as_str().map(str::to_string))
            .collect(),
    }
}

// ── the strict eval ───────────────────────────────────────────────────────────────────────────────

#[test]
fn every_labelled_message_gets_exactly_the_web_decision_it_is_labelled_with() {
    let doc = js_json::parse(EVAL).unwrap();
    let JValue::Arr(cases) = doc.get("cases") else {
        panic!("cases")
    };
    assert!(cases.len() >= 30);
    let (mut web, mut none) = (0, 0);
    for c in cases {
        let m = c.get("message").as_str().unwrap();
        let expect_web = c.get("expect").as_str() == Some("web");
        let via_rule = c.get("via").as_str() == Some("rule");
        // The rules decide exactly the cases labelled `rule`, and agree with the label.
        match web_need::stage1(m) {
            Stage1::Yes(_) => assert!(via_rule && expect_web, "rule said web: {m:?}"),
            Stage1::No(_) => assert!(via_rule && !expect_web, "rule said none: {m:?}"),
            Stage1::Ask => assert!(!via_rule, "no rule decided: {m:?}"),
        }
        let out = run(m, In::default());
        assert_eq!(
            out.has_box("web-search") && out.has_tool("web_search"),
            expect_web,
            "{m:?} offered {:?}",
            out.tools
        );
        // A normal chat never carries a personal box, whatever the message says.
        for id in PERSONAL {
            assert!(!out.has_box(id), "{id} offered for {m:?}");
        }
        if expect_web {
            web += 1;
        } else {
            none += 1;
        }
    }
    assert!(web >= 10 && none >= 15, "web {web}, none {none}");
}

#[test]
fn the_two_acceptance_messages() {
    let weather = run("what's the weather in Osaka", In::default());
    assert!(weather.has_tool("web_search"), "{:?}", weather.tools);
    let summary = run("summarise this paragraph", In::default());
    assert!(!summary.has_tool("web_search"), "{:?}", summary.tools);
    assert!(summary.has_tool("get_current_time"));
}

#[test]
fn no_answer_from_the_decision_service_means_no_web() {
    // "How did the Lakers do last night?" needs the model; the service is down.
    let out = run(
        "How did the Lakers do last night?",
        In {
            ask_model: Some(false),
            ..In::default()
        },
    );
    assert!(!out.has_tool("web_search"), "{:?}", out.tools);
}

// ── explicit choices beat the automatic one ───────────────────────────────────────────────────────────

#[test]
fn the_web_chip_turned_on_still_forces_web_and_off_is_not_a_choice() {
    // The older client's chip ON forces the search box for a message that needs none.
    let on = run(
        "summarise this paragraph",
        In {
            web_chip: Some(true),
            ..In::default()
        },
    );
    assert!(on.has_tool("web_search"), "{:?}", on.tools);
    // The older client sends `false` on every turn: it is not a choice, so the decision still opens the web.
    let off = run(
        "what's the weather in Osaka",
        In {
            web_chip: Some(false),
            ..In::default()
        },
    );
    assert!(off.has_tool("web_search"), "{:?}", off.tools);
}

#[test]
fn web_mode_off_and_the_saved_opt_out_keep_every_web_tool_off() {
    for i in [
        In {
            web_mode: Some("off"),
            ..In::default()
        },
        In {
            web_mode: Some("off"),
            web_chip: Some(true),
            ..In::default()
        },
        In {
            policy: Some(ToolPolicy {
                personal_gate: true,
                off: vec!["web-search".into()],
                ..ToolPolicy::default()
            }),
            ..In::default()
        },
    ] {
        let out = run("what's the weather in Osaka", i);
        assert!(
            !out.has_box("web-search") && !out.has_tool("web_search"),
            "{:?}",
            out.tools
        );
    }
    // This turn's own `webMode: on` beats the saved opt-out.
    let out = run(
        "what's the weather in Osaka",
        In {
            web_mode: Some("on"),
            policy: Some(ToolPolicy {
                personal_gate: true,
                off: vec!["web-search".into()],
                ..ToolPolicy::default()
            }),
            ..In::default()
        },
    );
    assert!(out.has_tool("web_search"), "{:?}", out.tools);
}

// ── personal tools ────────────────────────────────────────────────────────────────────────────────────

#[test]
fn personal_tools_are_absent_from_a_normal_chat_even_when_the_message_asks_for_them() {
    for m in [
        "what's in my notes about the garden",
        "show my calendar for tomorrow",
        "read my latest email",
        "what did I write in my diary yesterday",
        "list the files in my storage",
        "hello",
    ] {
        let out = run(m, In::default());
        for id in PERSONAL {
            assert!(!out.has_box(id), "{id} for {m:?}: {:?}", out.selected);
        }
        for t in [
            "nc_notes_search",
            "nc_mail_list",
            "nc_calendar_events",
            "diary_read_month",
            "gdrive_search",
            "storage_list_folder",
        ] {
            assert!(!out.has_tool(t), "{t} for {m:?}");
        }
        assert!(out.has_tool("get_current_time"));
    }
}

#[test]
fn personal_tools_are_present_in_the_diary() {
    let policy = ToolPolicy {
        personal_gate: true,
        diary_context: true,
        ..ToolPolicy::default()
    };
    let out = run(
        "what did I write in my diary yesterday",
        In {
            policy: Some(policy.clone()),
            ..In::default()
        },
    );
    assert!(
        out.has_box("diary") && out.has_tool("diary_read_month"),
        "{:?}",
        out.selected
    );
    // The Diary box is a default there, whatever the message; and Automatic may add the rest on request.
    let hello = run(
        "good morning",
        In {
            policy: Some(policy.clone()),
            ..In::default()
        },
    );
    assert!(hello.has_box("diary"), "{:?}", hello.selected);
    let notes = run(
        "find my notes about the garden",
        In {
            policy: Some(policy),
            ..In::default()
        },
    );
    assert!(notes.has_box("nextcloud-notes"), "{:?}", notes.selected);
}

#[test]
fn the_diary_never_searches_the_web_on_its_own() {
    let out = run(
        "what's the weather in Osaka",
        In {
            policy: Some(ToolPolicy {
                personal_gate: true,
                diary_context: true,
                ..ToolPolicy::default()
            }),
            ..In::default()
        },
    );
    assert!(!out.has_tool("web_search"), "{:?}", out.tools);
}

#[test]
fn a_saved_opt_in_turns_individual_personal_boxes_on_in_every_chat() {
    let policy = ToolPolicy {
        personal_gate: true,
        personal_on: vec!["nextcloud-notes".into(), "gdrive".into()],
        ..ToolPolicy::default()
    };
    let out = run(
        "find my notes about the garden",
        In {
            policy: Some(policy),
            ..In::default()
        },
    );
    assert!(out.has_box("nextcloud-notes"), "{:?}", out.selected);
    assert!(out.has_box("gdrive"), "{:?}", out.selected);
    // Only what was opted in.
    for id in [
        "diary",
        "nextcloud-mail",
        "nextcloud-calendar",
        "storage-files",
    ] {
        assert!(!out.has_box(id), "{id}: {:?}", out.selected);
    }
}

#[test]
fn a_project_list_or_a_turn_pick_is_an_explicit_choice() {
    let project = JValue::obj([
        ("id", JValue::Str("qa-project".to_string())),
        ("toolsMode", JValue::Str("manual".to_string())),
        ("toolboxes", strs(&["core", "nextcloud-notes"])),
    ]);
    let out = run(
        "hello there friend",
        In {
            project: Some(project),
            ..In::default()
        },
    );
    assert!(out.has_box("nextcloud-notes"), "{:?}", out.selected);
    assert!(!out.has_box("nextcloud-mail"));
    let picked = run(
        "hello there friend",
        In {
            turn_toolboxes: Some(&["nextcloud-mail"]),
            ..In::default()
        },
    );
    assert!(picked.has_box("nextcloud-mail"), "{:?}", picked.selected);
}

// ── everything else is on unless turned off ───────────────────────────────────────────────────────────

#[test]
fn a_box_the_person_turned_off_is_never_offered_and_core_cannot_be_turned_off() {
    let policy = ToolPolicy {
        personal_gate: true,
        off: vec!["offline-wikipedia".into(), "core".into()],
        ..ToolPolicy::default()
    };
    let out = run(
        "wikipedia: Rust programming language",
        In {
            policy: Some(policy),
            ..In::default()
        },
    );
    assert!(!out.has_box("offline-wikipedia"), "{:?}", out.selected);
    assert!(out.has_box("core"), "{:?}", out.selected);
    let on = run("wikipedia: Rust programming language", In::default());
    assert!(on.has_box("offline-wikipedia"), "{:?}", on.selected);
}

/// The default policy is the old behaviour, which the recorded Node fixtures replay: a personal box is still
/// added by wording and the chip still gates the web.
#[test]
fn the_default_policy_is_the_legacy_behaviour() {
    let out = run(
        "find my notes about the garden",
        In {
            policy: Some(ToolPolicy::default()),
            ..In::default()
        },
    );
    assert!(
        out.has_box("nextcloud-notes") && out.has_box("gdrive"),
        "{:?}",
        out.selected
    );
}
