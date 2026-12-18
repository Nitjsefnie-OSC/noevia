//! Parity test against the shared Node + Rust vector table (noevia#4222).
#![allow(clippy::unwrap_used, clippy::expect_used)]

use policy_leaves::diary_scope::{
    is_diary_chat_id, is_diary_or_journal_marker, is_diary_space, is_diary_tool,
};
use serde_json::Value;

const VECTORS_JSON: &str =
    include_str!("../../../../core/contracts/diary-scope-parity.v1.vectors.json");

fn cases(root: &Value, key: &str) -> Vec<(String, bool)> {
    root.get(key)
        .and_then(Value::as_array)
        .expect("vector group")
        .iter()
        .map(|row| {
            let input = row
                .get("input")
                .and_then(Value::as_str)
                .expect("string input")
                .to_owned();
            let want = row.get("want").and_then(Value::as_bool).expect("bool want");
            (input, want)
        })
        .collect()
}

#[test]
fn shared_parity_table_matches_node_vectors() {
    let root: Value = serde_json::from_str(VECTORS_JSON).expect("valid vectors JSON");

    let space = cases(&root, "space");
    assert!(
        space.len() >= 50,
        "expected full space table, got {}",
        space.len()
    );
    for (input, want) in space {
        assert_eq!(is_diary_space(&input), want, "space vector {input:?}");
    }

    let chat_id = cases(&root, "chatId");
    assert!(chat_id.len() >= 10);
    for (input, want) in chat_id {
        assert_eq!(is_diary_chat_id(&input), want, "chatId vector {input:?}");
    }

    let tool = cases(&root, "tool");
    assert!(tool.len() >= 15);
    for (input, want) in tool {
        assert_eq!(is_diary_tool(&input), want, "tool vector {input:?}");
    }

    let marker = cases(&root, "marker");
    assert!(marker.len() >= 10);
    for (input, want) in marker {
        assert_eq!(
            is_diary_or_journal_marker(&input),
            want,
            "marker vector {input:?}"
        );
    }
}
