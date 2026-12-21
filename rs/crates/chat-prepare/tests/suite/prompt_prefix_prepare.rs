//! Tests for `NOEVIA_STABLE_SYSTEM_PREFIX` in `chat-prepare` (flags-OFF identity, flags-ON
//! dynamic placement, compact fallback, deterministic sorting of Code tasks and skills).
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

use chat_prepare::prompt_prefix::DYNAMIC_CONTEXT_LEAD;
use chat_prepare::{prepare, prepare_with_options, PartKind, ProjectTurn, Turn};
use js_json::JValue;

fn no_carry(_: &str) -> bool {
    false
}

fn no_tool(_: &str) -> bool {
    false
}

fn sample_project() -> JValue {
    js_json::wtf16::parse(
        r#"{
            "id": "proj-1",
            "name": "QA Project",
            "goal": "Ship safely",
            "instructions": "Be concise",
            "sharedContext": { "chat": true, "code": false },
            "files": [
                { "id": "f1", "name": "notes.txt", "attachment": { "state": "stored" } },
                { "id": "f2", "name": "wait.pdf", "attachment": { "state": "pending" } }
            ]
        }"#,
    )
    .unwrap()
}

#[test]
fn prepare_with_options_false_matches_prepare_byte_for_byte_across_shapes() {
    let instr = chat_prepare::account::read(None);
    let mem = chat_prepare::memory::read(None);
    let proj = sample_project();
    let tasks = vec![
        js_json::wtf16::parse(
            r#"{"id":"t-b","updatedAt":100,"branch":"main","task":"second","status":"done"}"#,
        )
        .unwrap(),
        js_json::wtf16::parse(
            r#"{"id":"t-a","updatedAt":100,"branch":"main","task":"first","status":"done"}"#,
        )
        .unwrap(),
    ];
    let empty_hist = JValue::Arr(Vec::new());
    let history = js_json::wtf16::parse(
        r#"[{"role":"user","content":"old q"},{"role":"assistant","content":"old a"}]"#,
    )
    .unwrap();
    let trailing = vec![(PartKind::Other("runtimeIdentity"), "IDENTITY".into())];
    let msg = Some("current question");

    let shapes = vec![
        Turn {
            instructions: &instr,
            memory: &mem,
            now_ms: 1_794_571_200_000,
            time_zone: "UTC",
            history: &empty_hist,
            history_cap: 40,
            message: msg,
            carry_orphan_tool: &no_carry,
            known_tool: &no_tool,
            project: None,
            trailing: &[],
        },
        Turn {
            instructions: &instr,
            memory: &mem,
            now_ms: 1_794_571_200_000,
            time_zone: "UTC",
            history: &history,
            history_cap: 40,
            message: msg,
            carry_orphan_tool: &no_carry,
            known_tool: &no_tool,
            project: Some(ProjectTurn {
                project: &proj,
                code_tasks: &tasks,
                files_block: Some("excerpt"),
                not_ready: &[],
                partial_reads: &[],
                skills: &[],
            }),
            trailing: &trailing,
        },
        Turn {
            instructions: &instr,
            memory: &mem,
            now_ms: 1_794_571_200_000,
            time_zone: "UTC",
            history: &history,
            history_cap: 40,
            message: None,
            carry_orphan_tool: &no_carry,
            known_tool: &no_tool,
            project: Some(ProjectTurn {
                project: &proj,
                code_tasks: &tasks,
                files_block: Some("excerpt"),
                not_ready: &[],
                partial_reads: &[],
                skills: &[],
            }),
            trailing: &trailing,
        },
    ];

    for (i, turn) in shapes.iter().enumerate() {
        let a = prepare(turn).unwrap();
        let b = prepare_with_options(turn, false).unwrap();
        assert_eq!(a, b, "shape {i} differed with flag OFF");
    }
}

#[test]
fn prepare_with_options_true_moves_dynamic_parts_and_keeps_system_intact() {
    let instr = chat_prepare::account::read(None);
    let mem = chat_prepare::memory::read(None);
    let proj = sample_project();
    let empty_hist = JValue::Arr(Vec::new());
    let tasks_ab = vec![
        js_json::wtf16::parse(
            r#"{"id":"t-a","updatedAt":100,"branch":"main","task":"same","status":"done"}"#,
        )
        .unwrap(),
        js_json::wtf16::parse(
            r#"{"id":"t-b","updatedAt":100,"branch":"main","task":"same","status":"done"}"#,
        )
        .unwrap(),
    ];
    let tasks_ba = vec![tasks_ab[1].clone(), tasks_ab[0].clone()];
    let skills = vec![
        (PartKind::Other("skill index"), "INDEX".to_string()),
        (PartKind::Other("skill block"), "AUTO_SKILL".to_string()),
    ];
    let trailing = vec![(PartKind::Other("runtimeIdentity"), "IDENTITY".into())];

    let run = |tasks: &[JValue]| {
        prepare_with_options(
            &Turn {
                instructions: &instr,
                memory: &mem,
                now_ms: 1_794_571_200_000,
                time_zone: "UTC",
                history: &empty_hist,
                history_cap: 40,
                message: Some("user question"),
                carry_orphan_tool: &no_carry,
                known_tool: &no_tool,
                project: Some(ProjectTurn {
                    project: &proj,
                    code_tasks: tasks,
                    files_block: Some("EXCERPT_CHUNK"),
                    not_ready: &[],
                    partial_reads: &[],
                    skills: &skills,
                }),
                trailing: &trailing,
            },
            true,
        )
        .unwrap()
    };

    let p1 = run(&tasks_ab);
    let p2 = run(&tasks_ba);
    assert_eq!(
        p1.messages, p2.messages,
        "Code task tie-breaking must be deterministic"
    );

    // Prepared.system stays intact for routing-mode sensitivity checks.
    assert!(p1.system.contains("EXCERPT_CHUNK"));
    assert!(p1.system.contains("AUTO_SKILL"));

    // Wire messages: leading system holds stable parts only; dynamic parts moved before user message.
    let sys_text = p1.messages[0].get("content").as_str().unwrap();
    let user_text = p1.messages[1].get("content").as_str().unwrap();
    assert!(sys_text.contains("Ship safely"));
    assert!(sys_text.contains("INDEX"));
    assert!(sys_text.contains("IDENTITY"));
    assert!(!sys_text.contains("EXCERPT_CHUNK"));
    assert!(!sys_text.contains("AUTO_SKILL"));
    assert!(!sys_text.contains("stored only"));

    assert!(user_text.starts_with(DYNAMIC_CONTEXT_LEAD));
    assert!(user_text.contains("EXCERPT_CHUNK"));
    assert!(user_text.contains("AUTO_SKILL"));
    assert!(user_text.contains("stored only"));
    assert!(user_text.ends_with("\n\nuser question"));

    // Compact turn (no trailing user message): falls back to keeping dynamic parts in system.
    let compact = prepare_with_options(
        &Turn {
            instructions: &instr,
            memory: &mem,
            now_ms: 1_794_571_200_000,
            time_zone: "UTC",
            history: &empty_hist,
            history_cap: 40,
            message: None,
            carry_orphan_tool: &no_carry,
            known_tool: &no_tool,
            project: Some(ProjectTurn {
                project: &proj,
                code_tasks: &tasks_ab,
                files_block: Some("EXCERPT_CHUNK"),
                not_ready: &[],
                partial_reads: &[],
                skills: &skills,
            }),
            trailing: &trailing,
        },
        true,
    )
    .unwrap();
    assert!(compact.messages[0]
        .get("content")
        .as_str()
        .unwrap()
        .contains("EXCERPT_CHUNK"));
}
