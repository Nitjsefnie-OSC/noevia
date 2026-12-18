//! Shared Node + Rust test table for #3635: Auto->Fast explicit think/reason override.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use chat_prepare::effort::{self, Effort, Engine};
use chat_prepare::route::{self, RouteTurn};
use chat_prepare::{router, system_one};
use js_json::{wtf16, JValue};

const SHARED_TABLE: &str =
    include_str!("../../../../../core/tests/fixtures/auto-think-override-3635.v1.json");

#[test]
fn shared_table_matches_node_heuristics_and_fast_thinking_override_3635() {
    let doc = wtf16::parse(SHARED_TABLE).expect("valid JSON");
    let JValue::Arr(cases) = doc.get("cases") else {
        panic!("cases must be an array");
    };
    assert!(cases.len() >= 25);

    let provider = JValue::obj([
        ("id", JValue::from("default")),
        ("baseUrl", JValue::from("http://qa-engine.invalid/v1")),
    ]);
    let engine = Engine {
        kind: Some("llamacpp"),
        inference_base_url: Some("http://qa-engine.invalid/v1"),
    };

    for case in cases {
        let message = case.get("message").as_str().unwrap();
        let want_explicit = case.get("wantsExplicitThinking").as_bool().unwrap();
        let want_smart = case.get("wantsSmart").as_bool().unwrap();
        let want_simple = case.get("clearlySimple").as_bool().unwrap();
        let want_fast_off = case.get("fastThinkingOff").as_bool().unwrap();

        assert_eq!(
            router::wants_explicit_thinking(message),
            want_explicit,
            "wants_explicit_thinking({message:?})"
        );
        assert_eq!(
            router::wants_smart(message),
            want_smart,
            "wants_smart({message:?})"
        );
        assert_eq!(
            system_one::clearly_simple(message),
            want_simple,
            "clearly_simple({message:?})"
        );
        assert_eq!(
            effort::fast_route_thinking_off_for_message(
                true,
                Some("fast"),
                &JValue::Undefined,
                message,
            ),
            want_fast_off,
            "fast_route_thinking_off_for_message({message:?})"
        );

        let want_high_effort = if want_explicit {
            Effort::High
        } else {
            Effort::Low
        };
        assert_eq!(
            effort::effort_for_route_with_message(Effort::High, Some("fast"), message),
            want_high_effort,
            "effort_for_route_with_message(High, fast, {message:?})"
        );
        // Never raises above the admin/account default effort (e.g. Low).
        assert_eq!(
            effort::effort_for_route_with_message(Effort::Low, Some("fast"), message),
            Effort::Low,
            "effort_for_route_with_message(Low, fast, {message:?})"
        );

        let routed = route::route(&RouteTurn {
            project: &JValue::Null,
            effort_default: &JValue::from("default"),
            sampling_presets: &JValue::Undefined,
            wants_auto: true,
            routed_role: Some("fast"),
            provider: &provider,
            default_provider_id: "default",
            engine,
            message,
        });
        assert_eq!(
            routed.thinking_off, want_fast_off,
            "route::route thinking_off({message:?})"
        );
        let want_route_effort = if want_explicit {
            Effort::Default
        } else {
            Effort::Low
        };
        assert_eq!(
            routed.effort, want_route_effort,
            "route::route effort({message:?})"
        );
    }
}
