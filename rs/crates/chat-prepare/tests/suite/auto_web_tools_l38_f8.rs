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
    /// `false`: no tools can be offered to the model (its template rejects them).
    tools_possible: Option<bool>,
    compact: bool,
    /// Leave the web search box out of the catalogue.
    no_web_box: bool,
}

struct Out {
    selected: Vec<String>,
    tools: Vec<String>,
    /// How many times the decision service was asked.
    asked: usize,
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
    let mut boxes = catalogue();
    if i.no_web_box {
        boxes.retain(|b| b.id != "web-search");
    }
    let project = i.project.unwrap_or(JValue::Null);
    let policy = i
        .policy
        .unwrap_or_else(|| ToolPolicy::for_turn(false, vec![], vec![]));
    // The same three steps the server runs (chat_prepare_native.rs): plan, ask when the rules cannot decide,
    // conclude. Only the service itself is the stub.
    let plan = web_need::plan(&web_need::Inputs {
        web_mode: i.web_mode,
        web_chip: i.web_chip,
        user_off: policy.off.iter().any(|o| o == "web-search"),
        diary_context: policy.diary_context,
        compact: i.compact,
        has_web_box: boxes.iter().any(|b| b.id == "web-search"),
        tools_possible: i.tools_possible.unwrap_or(true),
    });
    let mut asked = 0;
    let answer = if web_need::needs_model(&plan, message) {
        asked += 1;
        match i.ask_model {
            Some(false) => None,
            _ => stub_model(message),
        }
    } else {
        None
    };
    let web_chip = web_need::conclude(&plan, message, answer).chip;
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
        compact_only: i.compact,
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
        asked,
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
            policy: Some(ToolPolicy::for_turn(
                false,
                vec![],
                vec!["web-search".into()],
            )),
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
            policy: Some(ToolPolicy::for_turn(
                false,
                vec![],
                vec!["web-search".into()],
            )),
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
    let policy = ToolPolicy::for_turn(true, vec![], vec![]);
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
    // The Diary box is a default there, whatever the message; Automatic (where the project has it on) may add
    // the rest on request.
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
            policy: Some(ToolPolicy::for_turn(true, vec![], vec![])),
            ..In::default()
        },
    );
    assert!(!out.has_tool("web_search"), "{:?}", out.tools);
}

#[test]
fn a_saved_opt_in_turns_individual_personal_boxes_on_in_every_chat() {
    let policy = ToolPolicy::for_turn(
        false,
        vec!["nextcloud-notes".into(), "gdrive".into()],
        vec![],
    );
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
    let policy = ToolPolicy::for_turn(
        false,
        vec![],
        vec!["offline-wikipedia".into(), "core".into()],
    );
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

// ── T2 review of #3960: an automatic "no" is a closed web, not an open one ─────────────────────────────

/// A project that saved both web boxes in its own list, as a manual-mode project does.
fn project_with_web_boxes() -> JValue {
    JValue::obj([
        ("id", JValue::Str("qa-project".to_string())),
        ("toolsMode", JValue::Str("manual".to_string())),
        ("toolboxes", strs(&["core", "web-search", "web-crawl"])),
    ])
}

fn no_web_at_all(out: &Out, what: &str) {
    for b in ["web-search", "web-crawl"] {
        assert!(!out.has_box(b), "{what}: {b} in {:?}", out.selected);
    }
    for t in ["web_search", "web_crawl"] {
        assert!(!out.has_tool(t), "{what}: {t} in {:?}", out.tools);
    }
    assert!(out.has_tool("get_current_time"), "{what}");
}

#[test]
fn an_automatic_no_closes_the_saved_web_boxes_as_the_chip_off_did() {
    // The rules say no ("summarise ..."); the old client's chip OFF rides along, which is not a choice.
    let out = run(
        "summarise this paragraph",
        In {
            project: Some(project_with_web_boxes()),
            web_chip: Some(false),
            ..In::default()
        },
    );
    no_web_at_all(&out, "rule no");
    // The same message with no chip at all.
    let out = run(
        "summarise this paragraph",
        In {
            project: Some(project_with_web_boxes()),
            ..In::default()
        },
    );
    no_web_at_all(&out, "rule no, no chip");
}

#[test]
fn no_answer_from_the_service_closes_the_saved_web_boxes() {
    let out = run(
        "How did the Lakers do last night?",
        In {
            project: Some(project_with_web_boxes()),
            web_chip: Some(false),
            ask_model: Some(false),
            ..In::default()
        },
    );
    no_web_at_all(&out, "no answer");
}

#[test]
fn a_diary_turn_closes_the_saved_web_boxes_and_never_asks() {
    let out = run(
        "what's the weather in Osaka",
        In {
            project: Some(project_with_web_boxes()),
            web_chip: Some(false),
            policy: Some(ToolPolicy::for_turn(true, vec![], vec![])),
            ..In::default()
        },
    );
    no_web_at_all(&out, "diary");
    assert_eq!(out.asked, 0);
}

#[test]
fn an_automatic_decision_for_web_still_opens_it_and_web_mode_on_still_wins_a_no() {
    let out = run(
        "what's the weather in Osaka",
        In {
            project: Some(project_with_web_boxes()),
            ..In::default()
        },
    );
    assert!(
        out.has_tool("web_search") && out.has_tool("web_crawl"),
        "{:?}",
        out.tools
    );
    // The person's own `webMode: on` opens the web for a message the rules say needs none.
    let on = run(
        "summarise this paragraph",
        In {
            project: Some(project_with_web_boxes()),
            web_mode: Some("on"),
            ..In::default()
        },
    );
    assert!(on.has_tool("web_search"), "{:?}", on.tools);
}

#[test]
fn the_web_chip_every_automatic_turn_hands_the_offer_is_never_left_unset() {
    for auto_web in [false, true] {
        assert_eq!(
            web_need::effective_chip(WebChoice::Auto, auto_web),
            Some(auto_web)
        );
    }
    assert_eq!(web_need::effective_chip(WebChoice::Off, true), Some(false));
    assert_eq!(web_need::effective_chip(WebChoice::On, false), Some(true));
}

// ── the decision runs only when it can matter ─────────────────────────────────────────────────────────

#[test]
fn the_decision_service_is_asked_only_for_a_turn_that_can_use_the_answer() {
    let msg = "How did the Lakers do last night?";
    let one = run(msg, In::default());
    assert_eq!(one.asked, 1);
    for (what, i) in [
        (
            "diary",
            In {
                policy: Some(ToolPolicy::for_turn(true, vec![], vec![])),
                ..In::default()
            },
        ),
        (
            "no tools",
            In {
                tools_possible: Some(false),
                ..In::default()
            },
        ),
        (
            "compaction",
            In {
                compact: true,
                ..In::default()
            },
        ),
        (
            "no web box",
            In {
                no_web_box: true,
                ..In::default()
            },
        ),
        (
            "web mode off",
            In {
                web_mode: Some("off"),
                ..In::default()
            },
        ),
        (
            "web mode on",
            In {
                web_mode: Some("on"),
                ..In::default()
            },
        ),
    ] {
        let out = run(msg, i);
        assert_eq!(out.asked, 0, "{what}");
    }
    // A message the rules decide is never sent to the service either.
    assert_eq!(run("summarise this paragraph", In::default()).asked, 0);
    assert_eq!(run("what's the weather in Osaka", In::default()).asked, 0);
}

// ── the live policy ───────────────────────────────────────────────────────────────────────────────────

#[test]
fn the_live_policy_turns_the_personal_gate_on() {
    // The server builds its policy only with `for_turn`; the default is the legacy (recorded-fixture) behaviour.
    assert!(ToolPolicy::for_turn(false, vec![], vec![]).personal_gate);
    assert!(ToolPolicy::for_turn(true, vec![], vec![]).personal_gate);
    assert!(!ToolPolicy::default().personal_gate);
    let live = run("find my notes about the garden", In::default());
    assert!(!live.has_box("nextcloud-notes"), "{:?}", live.selected);
}

#[test]
fn the_diary_is_the_diary_extras_project_alone() {
    let extras = JValue::obj([("id", JValue::Str("qa-diary-extras".to_string()))]);
    let other = JValue::obj([("id", JValue::Str("qa-project".to_string()))]);
    assert!(offer::is_diary_extras_project(&extras, "qa-diary-extras"));
    assert!(!offer::is_diary_extras_project(&other, "qa-diary-extras"));
    assert!(!offer::is_diary_extras_project(
        &JValue::Null,
        "qa-diary-extras"
    ));
}

// ── #4080: project tools only inside a project ────────────────────────────────────────────────────────

#[test]
fn free_chat_never_offers_read_project_file_or_project_docs_4080() {
    let core = chat_prepare::toolboxes::core_box().unwrap();
    let project_docs = qa_box("project-docs", "project_read_file");
    let wiki = qa_box("offline-wikipedia", "wiki_lookup");
    let boxes = vec![core, project_docs, wiki];
    let writes = Writes::new(&boxes, &|_| false);
    let ready = |_: &Toolbox| true;
    let account_ready = |_: &str| true;
    let turn_boxes = strs(&["project-docs", "offline-wikipedia"]);

    let turn = ToolTurn {
        policy: ToolPolicy::for_turn(false, vec![], vec![]),
        project: &JValue::Null,
        diary_extras_id: None,
        message: "Using Offline Wikipedia, what year did Rust first appear?",
        history: &[],
        turn_toolboxes: &turn_boxes,
        web_chip: Some(false),
        compact_only: false,
        boxes: &boxes,
        connected: &[],
        diary_enabled: false,
        oauth_ids: &[],
        account_ready: &account_ready,
        automatic_ready: &ready,
        writes: &writes,
        local: true,
        strip_private: false,
        cloud_ungranted: false,
    };
    let sel = offer::select(&turn);
    assert!(
        !sel.selected.iter().any(|id| id == "project-docs"),
        "free chat must not select project-docs: {:?}",
        sel.selected
    );
    let offered = offer::offer(
        &turn,
        &sel,
        OfferInput {
            ranked: None,
            model: "qa-model",
            prefill: &|_, _| None,
            machine_scope: None,
            policy_blocks: &|_, _| false,
            template_gate: false,
        },
    )
    .unwrap();
    let names: Vec<&str> = offered
        .active_tools
        .iter()
        .filter_map(|t| t.get("function").get("name").as_str())
        .collect();
    assert!(
        !names.contains(&"read_project_file"),
        "free chat must not offer read_project_file: {names:?}"
    );
    assert!(
        !names.contains(&"project_read_file"),
        "free chat must not offer project-docs tools: {names:?}"
    );
    assert!(
        names.contains(&"get_current_time"),
        "free chat still keeps non-project core tools: {names:?}"
    );
    assert!(
        names.contains(&"wiki_lookup"),
        "free chat still offers offline-wikipedia: {names:?}"
    );
}

#[test]
fn project_chat_keeps_read_project_file_and_project_docs_4080() {
    let core = chat_prepare::toolboxes::core_box().unwrap();
    let project_docs = qa_box("project-docs", "project_read_file");
    let boxes = vec![core, project_docs];
    let writes = Writes::new(&boxes, &|_| false);
    let ready = |_: &Toolbox| true;
    let account_ready = |_: &str| true;
    let project = JValue::obj([
        ("id", JValue::Str("qa-project".to_string())),
        ("toolsMode", JValue::Str("auto".to_string())),
        ("docsToolboxDefaulted", JValue::Bool(true)),
        ("toolboxes", strs(&["project-docs"])),
    ]);

    let turn = ToolTurn {
        policy: ToolPolicy::for_turn(false, vec![], vec![]),
        project: &project,
        diary_extras_id: None,
        message: "Read the attached notes.",
        history: &[],
        turn_toolboxes: &JValue::Undefined,
        web_chip: Some(false),
        compact_only: false,
        boxes: &boxes,
        connected: &[],
        diary_enabled: false,
        oauth_ids: &[],
        account_ready: &account_ready,
        automatic_ready: &ready,
        writes: &writes,
        local: true,
        strip_private: false,
        cloud_ungranted: false,
    };
    let sel = offer::select(&turn);
    assert!(
        sel.selected.iter().any(|id| id == "project-docs"),
        "project chat must keep project-docs: {:?}",
        sel.selected
    );
    let offered = offer::offer(
        &turn,
        &sel,
        OfferInput {
            ranked: None,
            model: "qa-model",
            prefill: &|_, _| None,
            machine_scope: None,
            policy_blocks: &|_, _| false,
            template_gate: false,
        },
    )
    .unwrap();
    let names: Vec<&str> = offered
        .active_tools
        .iter()
        .filter_map(|t| t.get("function").get("name").as_str())
        .collect();
    assert!(
        names.contains(&"read_project_file"),
        "project chat must keep read_project_file: {names:?}"
    );
    assert!(
        names.contains(&"project_read_file"),
        "project chat must keep project-docs tools: {names:?}"
    );
}
