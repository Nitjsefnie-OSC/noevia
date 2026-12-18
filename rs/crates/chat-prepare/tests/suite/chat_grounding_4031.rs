//! Shared Node + Rust test table for #4031 bound-tool capability grounding
//! (declared Code policy categories, uncategorized MCP honesty, offered-but-empty).
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use chat_prepare::identity::{self, BoundTool, Runtime, ServedBy};
use js_json::{wtf16, JValue};

const SHARED_TABLE: &str =
    include_str!("../../../../../core/tests/fixtures/chat-grounding-4031.v1.json");

#[test]
fn shared_table_grounding_matches_node_4031() {
    let doc = wtf16::parse(SHARED_TABLE).expect("valid JSON");
    let JValue::Arr(cases) = doc.get("cases") else {
        panic!("cases must be an array");
    };
    assert!(cases.len() >= 14);

    for case in cases {
        let name = case.get("name").as_str().unwrap();
        let model = case.get("model").as_str();
        let local = case.get("isLocal").as_bool().unwrap();
        let machine = case.get("machine").as_str();
        let provider_label = case.get("providerLabel").as_str();
        let tools_offered = case.get("toolsOffered").as_bool().unwrap();
        let bound_tools: Vec<BoundTool> = match case.get("boundTools") {
            JValue::Arr(items) => items
                .iter()
                .filter_map(|v| {
                    let tool_name = v.get("name").as_str()?.to_owned();
                    let category = v.get("category").as_str().map(str::to_owned);
                    let description = v.get("description").as_str().map(str::to_owned);
                    Some(BoundTool {
                        name: tool_name,
                        category,
                        description,
                    })
                })
                .collect(),
            _ => Vec::new(),
        };
        let filtered: Vec<BoundTool> = bound_tools
            .iter()
            .filter(|t| t.name != "more_tools")
            .cloned()
            .collect();
        let want_exec = case.get("expectCouldExecute").as_bool().unwrap();
        assert_eq!(
            identity::has_code_execution_tool(&filtered),
            want_exec,
            "{name}: has_code_execution_tool"
        );
        let served_by = if local {
            ServedBy::Local { machine }
        } else {
            ServedBy::Provider {
                label: provider_label,
            }
        };
        let text = identity::part(&Runtime {
            model,
            served_by,
            tools_offered,
            bound_tools: &bound_tools,
        });
        if let JValue::Arr(expects) = case.get("expectContains") {
            for needle in expects {
                let s = needle.as_str().unwrap();
                assert!(text.contains(s), "{name}: expected {s:?} in:\n{text}");
            }
        }
        if let JValue::Arr(excludes) = case.get("expectExcludes") {
            for needle in excludes {
                let s = needle.as_str().unwrap();
                assert!(!text.contains(s), "{name}: unexpected {s:?} in:\n{text}");
            }
        }
    }
}
