//! Parity test against the shared Node + Rust vector table (noevia#4222).
#![allow(clippy::unwrap_used, clippy::expect_used)]

use policy_leaves::diary_scope::{
    is_diary_chat_id, is_diary_or_journal_marker, is_diary_space, is_diary_tool, is_invisible,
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

#[test]
fn invisible_table_covers_full_default_ignorable_code_points() {
    let ranges: &[(u32, u32)] = &[
        (0x00AD, 0x00AD),
        (0x034F, 0x034F),
        (0x061C, 0x061C),
        (0x115F, 0x1160),
        (0x17B4, 0x17B5),
        (0x180B, 0x180F),
        (0x200B, 0x200F),
        (0x202A, 0x202E),
        (0x2060, 0x206F),
        (0x3164, 0x3164),
        (0xFE00, 0xFE0F),
        (0xFEFF, 0xFEFF),
        (0xFFA0, 0xFFA0),
        (0xFFF0, 0xFFF8),
        (0x1BCA0, 0x1BCA3),
        (0x1D173, 0x1D17A),
        (0xE0000, 0xE0FFF),
    ];
    let total: usize = ('\0'..='\u{10FFFF}').filter(|&c| is_invisible(c)).count();
    assert_eq!(total, 4174, "exact Unicode Default_Ignorable_Code_Point count");
    for &(lo, hi) in ranges {
        assert!(is_invisible(char::from_u32(lo).unwrap()), "lo U+{lo:04X}");
        assert!(is_invisible(char::from_u32(hi).unwrap()), "hi U+{hi:04X}");
        if let Some(prev) = lo.checked_sub(1).and_then(char::from_u32) {
            assert!(!is_invisible(prev), "before lo U+{:04X}", lo - 1);
        }
        if let Some(next) = hi.checked_add(1).and_then(char::from_u32) {
            assert!(!is_invisible(next), "after hi U+{:04X}", hi + 1);
        }
    }
    for sample in [
        "\u{202A}Diary",
        "\u{2066}Diary",
        "D\u{FE0F}iary",
        "\u{061C}Diary",
        "\u{E0001}Diary",
        "\u{3164}Diary",
        "\u{17B4}Diary",
    ] {
        assert!(is_diary_space(sample), "space {sample:?}");
    }
}
