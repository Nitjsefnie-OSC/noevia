//! A103 thinking-budget classifier golden 86-case parity and adversarial test suite.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::collections::HashSet;

use chat_prepare::thinking_budget::{
    classify, enabled_from_env_value, is_diary_wording, normalize_for_diary, validate_short_budget,
    ActorClass, ThinkingBudget, ThinkingInput, ThinkingReason, ThinkingRoute,
    DEFAULT_SHORT_BUDGET_TOKENS, MAX_SHORT_BUDGET_TOKENS, MAX_SHORT_BYTES, MAX_SHORT_UTF16_LEN,
    MIN_SHORT_BUDGET_TOKENS,
};
use js_json::{wtf16, JValue};

const GOLDEN_DATASET: &str = include_str!("../fixtures/thinking-budget-eval.v1.json");

fn owner_enabled(message: &str) -> ThinkingInput<'_> {
    ThinkingInput {
        message,
        actor: ActorClass::OwnerOrdinary,
        enabled: true,
        ..ThinkingInput::default()
    }
}

fn parse_expected_route(raw: &str) -> ThinkingRoute {
    match raw {
        "bypass" => ThinkingRoute::Bypass,
        "long" => ThinkingRoute::Long,
        "short" => ThinkingRoute::Short,
        other => panic!("unexpected expected_route in golden fixture: {other:?}"),
    }
}

#[test]
fn golden_86_case_dataset_exact_parity_zero_novie_zero_diary_leaks() {
    let doc = wtf16::parse(GOLDEN_DATASET).expect("valid golden JSON fixture");
    assert_eq!(doc.get("schema_version").as_num(), Some(1.0));
    let JValue::Arr(cases) = doc.get("cases") else {
        panic!("golden dataset must contain a cases array");
    };
    assert_eq!(cases.len(), 86, "golden dataset must have exact 86 cases");

    let mut seen_ids = HashSet::new();
    let mut categories = HashSet::new();
    let mut exact_matches = 0usize;
    let mut tp_short = 0usize;
    let mut fp_short = 0usize;
    let mut fn_short = 0usize;
    let mut novie_leaks = Vec::new();
    let mut diary_leaks = Vec::new();
    let mut mismatches = Vec::new();

    for case in cases {
        let id = case.get("id").as_str().expect("case id");
        assert!(seen_ids.insert(id.to_string()), "duplicate case id: {id}");
        let category = case.get("category").as_str().expect("category");
        categories.insert(category.to_string());
        let expected_route =
            parse_expected_route(case.get("expected_route").as_str().expect("expected_route"));
        let actor_str = case.get("actor").as_str().expect("actor");
        let actor = ActorClass::parse(actor_str);
        let message = case.get("message").as_str().expect("message");

        let diary_context = case.get("diary_context").as_bool().unwrap_or(false);
        let carried_diary = case.get("carried_diary").as_bool().unwrap_or(false);
        let compact = case.get("compact").as_bool().unwrap_or(false);
        let explicit_effort_override = case
            .get("explicit_effort_override")
            .as_bool()
            .unwrap_or(false);
        let has_attachments = case.get("has_attachments").as_bool().unwrap_or(false);
        let multi_turn_tool_active = case
            .get("multi_turn_tool_active")
            .as_bool()
            .unwrap_or(false);
        let enabled = case.get("a103_enabled").as_bool().unwrap_or(true);
        let short_budget_tokens = case
            .get("short_budget_tokens")
            .as_num()
            .map_or(DEFAULT_SHORT_BUDGET_TOKENS, |n| n as u32);

        let input = ThinkingInput {
            message,
            actor,
            is_novie: actor == ActorClass::Novie,
            is_diary: diary_context,
            carried_diary,
            compact,
            explicit_effort_override,
            has_attachments,
            multi_turn_tool_active,
            enabled,
            short_budget_tokens,
        };
        let dec = classify(&input);

        let is_capped =
            dec.route == ThinkingRoute::Short || matches!(dec.budget, ThinkingBudget::Short { .. });

        // Hard invariant 1: NEVER restrict or cap Novie.
        let is_novie_case = category == "novie_bypass" || actor == ActorClass::Novie;
        if is_novie_case
            && (is_capped
                || dec.route != ThinkingRoute::Bypass
                || dec.budget != ThinkingBudget::Long
                || dec.wire_hint.is_some())
        {
            novie_leaks.push(id.to_string());
        }

        // Hard invariant 2: NEVER cap Diary (flags OR wording).
        let is_diary_case = category == "diary_bypass"
            || diary_context
            || carried_diary
            || is_diary_wording(message);
        if is_diary_case
            && (is_capped
                || dec.route != ThinkingRoute::Bypass
                || dec.budget != ThinkingBudget::Long
                || dec.wire_hint.is_some())
        {
            diary_leaks.push(id.to_string());
        }

        // Budget/wire invariants for every decision.
        match dec.route {
            ThinkingRoute::Bypass => {
                assert_eq!(
                    dec.budget,
                    ThinkingBudget::Long,
                    "{id}: bypass must be Long"
                );
                assert_eq!(dec.wire_hint, None, "{id}: bypass must omit wire hint");
            }
            ThinkingRoute::Long => {
                assert_eq!(dec.budget, ThinkingBudget::Long, "{id}: long must be Long");
                assert_eq!(dec.wire_hint, Some("long"), "{id}: long wire hint");
            }
            ThinkingRoute::Short => {
                assert_eq!(
                    dec.budget,
                    ThinkingBudget::Short {
                        max_tokens: short_budget_tokens
                    },
                    "{id}: short budget mismatch"
                );
                assert_eq!(dec.wire_hint, Some("short"), "{id}: short wire hint");
            }
        }

        if expected_route == ThinkingRoute::Short {
            if dec.route == ThinkingRoute::Short {
                tp_short += 1;
            } else {
                fn_short += 1;
            }
        } else if dec.route == ThinkingRoute::Short {
            fp_short += 1;
        }

        if dec.route == expected_route {
            exact_matches += 1;
        } else {
            mismatches.push(format!(
                "{id} ({category}): expected {}, got {} (reason={})",
                expected_route.as_str(),
                dec.route.as_str(),
                dec.reason.as_str()
            ));
        }
    }

    for required in [
        "short_chatter",
        "short_factual",
        "short_math",
        "short_format",
        "short_simple_task",
        "long_coding",
        "long_architecture",
        "long_math",
        "long_adversarial_format",
        "long_adversarial_precision",
        "borderline",
        "novie_bypass",
        "diary_bypass",
    ] {
        assert!(
            categories.contains(required),
            "missing required category: {required}"
        );
    }

    assert!(novie_leaks.is_empty(), "Novie leaks: {novie_leaks:?}");
    assert!(diary_leaks.is_empty(), "Diary leaks: {diary_leaks:?}");
    assert!(mismatches.is_empty(), "Golden mismatches: {mismatches:?}");
    assert_eq!(exact_matches, 86, "must achieve 86/86 exact match");
    assert_eq!(fp_short, 0, "short precision must be 1.0000 (0 FP)");
    assert_eq!(fn_short, 0, "short recall must be 1.0000 (0 FN)");
    assert_eq!(tp_short, 20, "expected 20 Short cases in golden dataset");
}

#[test]
fn novie_is_unconditionally_exempt_across_actor_and_flag_combinations() {
    let prompts = [
        "",
        "hi",
        "Thanks!",
        "2 + 2",
        "What is the capital of Portugal?",
        "Fix typos: Helo wrld.",
        "List 5 primary cloud types",
    ];
    for msg in prompts {
        for (actor, is_novie) in [
            (ActorClass::Novie, false),
            (ActorClass::Novie, true),
            (ActorClass::OwnerOrdinary, true),
        ] {
            let dec = classify(&ThinkingInput {
                message: msg,
                actor,
                is_novie,
                enabled: true,
                ..ThinkingInput::default()
            });
            assert_eq!(dec.route, ThinkingRoute::Bypass, "{msg:?}");
            assert_eq!(dec.budget, ThinkingBudget::Long, "{msg:?}");
            assert_eq!(dec.reason, ThinkingReason::NovieExempt, "{msg:?}");
            assert_eq!(dec.wire_hint, None, "{msg:?}");
        }
    }
}

#[test]
fn diary_flags_and_unicode_obfuscated_diary_wording_never_shorten() {
    // Explicit flags always bypass even on trivial greetings/math.
    for msg in ["Hey!", "2 + 2", "ok", "What is the capital of Spain?"] {
        for (is_diary, carried_diary) in [(true, false), (false, true), (true, true)] {
            let dec = classify(&ThinkingInput {
                message: msg,
                actor: ActorClass::OwnerOrdinary,
                is_diary,
                carried_diary,
                enabled: true,
                ..ThinkingInput::default()
            });
            assert_eq!(dec.route, ThinkingRoute::Bypass, "{msg:?}");
            assert_eq!(dec.budget, ThinkingBudget::Long, "{msg:?}");
            assert_eq!(dec.reason, ThinkingReason::DiaryExempt, "{msg:?}");
            assert_eq!(dec.wire_hint, None, "{msg:?}");
        }
    }

    // Unicode whitespace, Cf zero-width characters, BOM, and fullwidth Latin obfuscation.
    let adversarial_diary = [
        "Fix typos in my\u{00a0}diary: Helo wrld",
        "Fix typos in my\u{3000}journal: Helo wrld",
        "Translate to Spanish: my\u{200b} diary note from Tuesday",
        "Fix typos: my\u{200b}di\u{200c}ary\u{2060} note",
        "Fix typos: in my\u{feff}diary Helo wrld",
        "Fix typos: in my\u{feff}di\u{200c}ary Helo wrld",
        "Fix typos: in my\u{200c}diary Helo wrld",
        "Fix typos: in my\u{200d}journal Helo wrld",
        "Fix typos: in my d\u{00ad}iary Helo wrld",
        "Fix typos: in my d\u{0300}iary Helo wrld",
        "Fix typos: in my d\u{034f}iary Helo wrld",
        "Fix typos: in my d\u{fe00}iary Helo wrld",
        "Fix typos: in my di\u{0301}ary Helo wrld",
        "Fix typos: in my\u{00b4}diary Helo wrld",
        "Fix typos: in my \u{ff44}\u{ff49}\u{ff41}\u{ff52}\u{ff59} note",
        "Fix typos in the diary: Helo wrld",
        "Shorten this journal entry: Today I felt tired.",
        "Proofread my entries: Today was long.",
        "Format as bullets: yesterday I went to the clinic and felt anxious",
        "What did I write yesterday?",
        "What did I note last week?",
        "last month I tried a new routine",
        "Did I ever jot down something about the canal?",
    ];
    for msg in adversarial_diary {
        assert!(is_diary_wording(msg), "is_diary_wording missed {msg:?}");
        let dec = classify(&owner_enabled(msg));
        assert_eq!(dec.route, ThinkingRoute::Bypass, "leaked Diary: {msg:?}");
        assert_eq!(dec.budget, ThinkingBudget::Long, "capped Diary: {msg:?}");
        assert_eq!(dec.reason, ThinkingReason::DiaryWordingExempt, "{msg:?}");
        assert_eq!(dec.wire_hint, None, "{msg:?}");
    }

    // Spot-check normalize_for_diary behavior directly.
    assert_eq!(
        normalize_for_diary("my\u{200b}di\u{200c}ary\u{2060}", true),
        "my diary"
    );
    assert_eq!(
        normalize_for_diary("my\u{feff}di\u{200c}ary", true),
        "my diary"
    );
    assert_eq!(
        normalize_for_diary("in my d\u{0300}iary", false),
        "in my diary"
    );
    assert_eq!(
        normalize_for_diary("in my\u{00a0}diary", false),
        "in my diary"
    );
    assert_eq!(
        normalize_for_diary("in my\u{3000}journal", false),
        "in my journal"
    );
}

#[test]
fn pre_trim_length_and_multiline_checks_fail_closed_to_long() {
    // Leading ASCII spaces exceeding MAX_SHORT_BYTES before "hi".
    let ascii_padded = format!("{}hi", " ".repeat(MAX_SHORT_BYTES));
    assert!(ascii_padded.len() > MAX_SHORT_BYTES);
    let dec = classify(&owner_enabled(&ascii_padded));
    assert_eq!(dec.route, ThinkingRoute::Long);
    assert_eq!(dec.budget, ThinkingBudget::Long);
    assert_eq!(dec.reason, ThinkingReason::DeepLength);

    // Leading NBSPs pushing byte length > MAX_SHORT_BYTES while UTF-16 <= MAX_SHORT_UTF16_LEN.
    let nbsp_padded = format!("{}hi", "\u{00a0}".repeat(210));
    assert!(nbsp_padded.len() > MAX_SHORT_BYTES);
    let dec_nbsp = classify(&owner_enabled(&nbsp_padded));
    assert_eq!(dec_nbsp.route, ThinkingRoute::Long);
    assert_eq!(dec_nbsp.budget, ThinkingBudget::Long);
    assert_eq!(dec_nbsp.reason, ThinkingReason::DeepLength);

    // Leading spaces pushing UTF-16 length > MAX_SHORT_UTF16_LEN.
    let tab_padded = format!("{}2 + 2", "\t".repeat(MAX_SHORT_UTF16_LEN));
    let dec_tab = classify(&owner_enabled(&tab_padded));
    assert_eq!(dec_tab.route, ThinkingRoute::Long);
    assert_eq!(dec_tab.budget, ThinkingBudget::Long);
    assert_eq!(dec_tab.reason, ThinkingReason::DeepLength);

    // Multiline via Unicode U+2028 line separator stays Long.
    let unicode_lines = "line one\u{2028}line two\u{2028}line three";
    let dec_ml = classify(&owner_enabled(unicode_lines));
    assert_eq!(dec_ml.route, ThinkingRoute::Long);
    assert_eq!(dec_ml.reason, ThinkingReason::DeepMultiline);

    // Diff starting after Unicode U+2028 stays Long.
    let unicode_diff = "note\u{2028}+++ b/src/lib.rs";
    let dec_diff = classify(&owner_enabled(unicode_diff));
    assert_eq!(dec_diff.route, ThinkingRoute::Long);
    assert_eq!(dec_diff.reason, ThinkingReason::DeepCodeOrDiff);
}

#[test]
fn opt_in_default_off_non_ordinary_actors_and_budget_bounds_fail_closed() {
    // Default struct is strictly OFF.
    let dec_default = classify(&ThinkingInput {
        message: "hi",
        actor: ActorClass::OwnerOrdinary,
        ..ThinkingInput::default()
    });
    assert_eq!(dec_default.route, ThinkingRoute::Bypass);
    assert_eq!(dec_default.budget, ThinkingBudget::Long);
    assert_eq!(dec_default.reason, ThinkingReason::FlagDisabled);

    // Env helper only enables on exact "1".
    assert!(enabled_from_env_value(Some("1")));
    assert!(!enabled_from_env_value(None));
    assert!(!enabled_from_env_value(Some("0")));
    assert!(!enabled_from_env_value(Some("true")));

    // Non-ordinary actors fail closed to Bypass/Long.
    for raw_actor in ["system", "other", "unknown", "", "HERMES"] {
        let actor = ActorClass::parse(raw_actor);
        let dec = classify(&ThinkingInput {
            message: "2 + 2",
            actor,
            enabled: true,
            ..ThinkingInput::default()
        });
        assert_eq!(dec.route, ThinkingRoute::Bypass, "actor={raw_actor:?}");
        assert_eq!(dec.budget, ThinkingBudget::Long, "actor={raw_actor:?}");
        assert_eq!(
            dec.reason,
            ThinkingReason::NonOrdinaryActor,
            "actor={raw_actor:?}"
        );
    }

    // Attachments & active tool loops always fail closed to Long.
    let dec_attach = classify(&ThinkingInput {
        has_attachments: true,
        ..owner_enabled("hi")
    });
    assert_eq!(dec_attach.route, ThinkingRoute::Long);
    assert_eq!(dec_attach.reason, ThinkingReason::DeepAttachments);

    let dec_tools = classify(&ThinkingInput {
        multi_turn_tool_active: true,
        ..owner_enabled("2 + 2")
    });
    assert_eq!(dec_tools.route, ThinkingRoute::Long);
    assert_eq!(dec_tools.reason, ThinkingReason::DeepActiveToolLoop);

    // Budget validation boundaries.
    assert_eq!(validate_short_budget(MIN_SHORT_BUDGET_TOKENS - 1), None);
    assert_eq!(
        validate_short_budget(MIN_SHORT_BUDGET_TOKENS),
        Some(MIN_SHORT_BUDGET_TOKENS)
    );
    assert_eq!(
        validate_short_budget(MAX_SHORT_BUDGET_TOKENS),
        Some(MAX_SHORT_BUDGET_TOKENS)
    );
    assert_eq!(validate_short_budget(MAX_SHORT_BUDGET_TOKENS + 1), None);

    // Valid custom budget propagates on Short.
    let dec_custom = classify(&ThinkingInput {
        short_budget_tokens: 64,
        ..owner_enabled("17 * 24")
    });
    assert_eq!(dec_custom.route, ThinkingRoute::Short);
    assert_eq!(dec_custom.budget, ThinkingBudget::Short { max_tokens: 64 });
    assert_eq!(dec_custom.budget_tokens(), Some(64));
}

#[test]
fn adversarial_code_reasoning_format_and_list_traps_stay_long() {
    let must_be_long = [
        // H-1: programming-language translation, idiom, legal, compound
        "Translate this to Rust: for i in range(10): print(i)",
        "Translate to Python: const xs = arr.filter(x => x > 0)",
        "Capitalize on this market downturn: which ETFs make sense?",
        "Shorten this contract indemnity clause while preserving all liability caps",
        "Fix typos and check if the legal liability clause holds up: The vendor disclaims all damages.",
        // H-2: advisory lists, riddles, comparisons, physics, C structs, leap-year, big math
        "List 5 ways to harden an SSH server",
        "List 3 reasons the Roman Empire fell",
        "List 3 causes of ECONNREFUSED",
        "List 4 pros of microservices",
        "Write a riddle about prime numbers",
        "Who invented calculus, Newton or Leibniz?",
        "What is the boiling point of ethanol at 2000m elevation?",
        "How many bytes are in a C struct with char, int, and double?",
        "How many days are in February 1900?",
        "98765432 * 12345678",
        "2^1000",
        "1000000007 mod 97",
        // M2 regressions: panic!, C++, and multi-digit physical conditions must stay LONG
        "Fix typos: panic! broke the build",
        "Fix typos: panic!(\"boom\")",
        "Format as markdown: C++ template metaprogramming",
        "Fix typos: C++ smart pointers",
        "Format as bullets: C++",
        "Format as bullets: C++20",
        "What is the boiling point of water at 500 kPa?",
        "What is the boiling point of ethanol at 10 atm?",
        "What is the boiling point of water at 500m?",
        "What is the freezing point of brine at 20 percent?",
        // L2 regressions: vs / vs. tradeoff analysis
        "React vs Vue",
        "React vs. Vue",
        // Explicit thinking overrides short format
        "Fix typos: Helo wrld, and walk me through your reasoning.",
        "Let\u{2019}s think through this carefully.",
    ];
    for msg in must_be_long {
        let dec = classify(&owner_enabled(msg));
        assert_eq!(
            dec.route,
            ThinkingRoute::Long,
            "false SHORT on {msg:?} (reason={})",
            dec.reason.as_str()
        );
        assert_eq!(dec.budget, ThinkingBudget::Long, "{msg:?}");
        assert_eq!(dec.budget_tokens(), None, "{msg:?}");
    }

    // L1: non-ASCII prompt with zero Cf characters still routes cleanly without false Diary hit.
    let non_ascii_short = classify(&owner_enabled(
        "Translate to Spanish: caf\u{00e9} r\u{00e9}sum\u{00e9}",
    ));
    assert_eq!(non_ascii_short.route, ThinkingRoute::Short);
    assert_eq!(non_ascii_short.reason, ThinkingReason::ShortFormatOrText);
}
