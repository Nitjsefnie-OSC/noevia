//! Tests for `NOEVIA_STABLE_SYSTEM_PREFIX` in `chat-prepare` (flags-OFF identity, flags-ON
//! dynamic placement, compact fallback, deterministic sorting of Code tasks and skills).
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

use chat_prepare::modes::RouteTarget;
use chat_prepare::offbox::{
    settle, OffBox, OffBoxTurn, Reply, Seam, BRAIN_PART, RAG_READ_FILE_HINT,
    SKILL_INDEX_LEAD_NO_READER,
};
use chat_prepare::prompt_prefix::DYNAMIC_CONTEXT_LEAD;
use chat_prepare::skills::SKILL_INDEX_LEAD;
use chat_prepare::{prepare, prepare_with_options, skills, PartKind, ProjectTurn, Turn};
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

    let shapes = [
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
    // Vary branch/task/status (not only id, which shared::for_chat omits) so disabling
    // sort_tasks_deterministic in project::parts_with_options changes the rendered prompt.
    let tasks_ab = vec![
        js_json::wtf16::parse(
            r#"{"id":"t-a","updatedAt":100,"branch":"alpha","task":"first task","status":"open"}"#,
        )
        .unwrap(),
        js_json::wtf16::parse(
            r#"{"id":"t-b","updatedAt":100,"branch":"zeta","task":"second task","status":"done"}"#,
        )
        .unwrap(),
    ];
    let tasks_ba = vec![tasks_ab[1].clone(), tasks_ab[0].clone()];
    let skills_list = vec![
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
                    skills: &skills_list,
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
    let user_text_check = p1.messages[1].get("content").as_str().unwrap();
    let alpha_pos = user_text_check.find("alpha").unwrap();
    let zeta_pos = user_text_check.find("zeta").unwrap();
    assert!(
        alpha_pos < zeta_pos,
        "expected alpha before zeta in {user_text_check:?}"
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
                skills: &skills_list,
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

#[test]
fn skills_parts_with_options_sorts_index_deterministically_when_enabled() {
    let a = "---\nname: Alpha\ndescription: First\n---\nbody a";
    let z = "---\nname: Zeta\ndescription: Last\n---\nbody z";
    let on = |c: &str| {
        JValue::obj([
            ("enabled", JValue::Bool(true)),
            ("reviewedHash", skills::hash(c).into()),
        ])
    };
    let proj_za = JValue::obj([
        ("id", "proj-sort".into()),
        (
            "files",
            JValue::Arr(vec![
                JValue::obj([("name", "z/SKILL.md".into()), ("content", z.into())]),
                JValue::obj([("name", "a/SKILL.md".into()), ("content", a.into())]),
            ]),
        ),
        (
            "instructionSkills",
            JValue::obj([("z/SKILL.md", on(z)), ("a/SKILL.md", on(a))]),
        ),
    ]);
    let idx = skills::index(&proj_za, &[], &[], false).unwrap();

    let off = skills::parts_with_options(&idx, &[], None, false).unwrap();
    let off_text = &off[0].1;
    assert!(
        off_text.find("z/SKILL.md").unwrap() < off_text.find("a/SKILL.md").unwrap(),
        "flags OFF preserves input order: {off_text:?}"
    );

    let on_parts = skills::parts_with_options(&idx, &[], None, true).unwrap();
    let on_text = &on_parts[0].1;
    assert!(
        on_text.find("a/SKILL.md").unwrap() < on_text.find("z/SKILL.md").unwrap(),
        "flags ON sorts skill index by (file, name): {on_text:?}"
    );
}

fn cloud_ungranted_target() -> RouteTarget {
    RouteTarget {
        route: "cloud",
        reason: JValue::from("auto"),
        detail: None,
        cloud: JValue::from("cloud-p"),
        row: None,
        hybrid_ungranted: true,
    }
}

fn run_offbox_case(with_brain: bool) -> chat_prepare::offbox::Settled {
    let instr = chat_prepare::account::read(None);
    let mem = chat_prepare::memory::read(None);
    let proj = sample_project();
    let msg_text = "tell me about the doc";
    let history = JValue::Arr(Vec::new());
    let excerpt = format!("EXCERPT_CHUNK{RAG_READ_FILE_HINT}");
    let skill_index = format!("{SKILL_INDEX_LEAD}\n{{\"file\":\"a/SKILL.md\"}}");
    let skill_block = format!("AUTO_SKILL_BODY{}", chat_prepare::sources::READ_FILE_HINT);
    let skills_list = vec![
        (PartKind::Other("skill index"), skill_index),
        (PartKind::Other("skill block"), skill_block),
    ];
    let mut trailing = vec![(PartKind::Other("runtimeIdentity"), "IDENTITY".into())];
    if with_brain {
        trailing.push((BRAIN_PART, "LINKED_BRAIN_BLOCK".into()));
    }
    let prepared = prepare_with_options(
        &Turn {
            instructions: &instr,
            memory: &mem,
            now_ms: 1_794_571_200_000,
            time_zone: "UTC",
            history: &history,
            history_cap: 40,
            message: Some(msg_text),
            carry_orphan_tool: &no_carry,
            known_tool: &no_tool,
            project: Some(ProjectTurn {
                project: &proj,
                code_tasks: &[],
                files_block: Some(&excerpt),
                not_ready: &[],
                partial_reads: &[],
                skills: &skills_list,
            }),
            trailing: &trailing,
        },
        true,
    )
    .unwrap();

    let replay_entries = Vec::new();
    let provider = JValue::obj([
        ("id", JValue::from("cloud-p")),
        ("external", JValue::Bool(true)),
    ]);
    let turn = OffBoxTurn {
        wants_auto: true,
        routed_role: Some("smart"),
        compact_only: false,
        default_provider_id: "local-default",
        now_ms: 1_794_571_200_000,
        time_zone: "UTC",
        replay_source: &replay_entries,
        message: msg_text,
        carry_orphan_tool: &no_carry,
        known_tool: &no_tool,
        project_files: true,
    };
    let machine = OffBox::new(
        turn,
        prepared,
        Some(cloud_ungranted_target()),
        provider.clone(),
        true,
    );
    *settle(machine, |seam| match seam {
        Seam::Wanted => Reply::Wanted(false),
        Seam::Settled => Reply::Provider {
            row: provider.clone(),
            external: true,
        },
        Seam::Boxes { .. } => Reply::Boxes(vec!["core".to_string()]),
        _ => Reply::Done,
    })
    .unwrap()
}

#[test]
fn offbox_preserves_moved_dynamic_blocks_without_brain_part() {
    let settled = run_offbox_case(false);
    let sys_text = settled.prepared.messages[0]
        .get("content")
        .as_str()
        .unwrap();
    let user_text = settled.prepared.messages[1]
        .get("content")
        .as_str()
        .unwrap();

    assert!(
        !sys_text.contains("EXCERPT_CHUNK"),
        "sys leaked excerpt: {sys_text:?}"
    );
    assert!(
        !sys_text.contains("AUTO_SKILL_BODY"),
        "sys leaked skill: {sys_text:?}"
    );
    assert!(
        !sys_text.contains("stored only"),
        "sys leaked stored-only: {sys_text:?}"
    );
    assert!(
        sys_text.contains(SKILL_INDEX_LEAD_NO_READER),
        "skill index lead not rewritten"
    );

    assert!(user_text.starts_with(DYNAMIC_CONTEXT_LEAD), "{user_text:?}");
    assert!(
        user_text.contains("EXCERPT_CHUNK"),
        "dropped excerpt: {user_text:?}"
    );
    assert!(
        user_text.contains("AUTO_SKILL_BODY"),
        "dropped skill: {user_text:?}"
    );
    assert!(
        user_text.contains("stored only"),
        "dropped stored-only: {user_text:?}"
    );
    assert!(
        !user_text.contains(RAG_READ_FILE_HINT),
        "RAG hint not stripped: {user_text:?}"
    );
    assert!(
        !user_text.contains(chat_prepare::sources::READ_FILE_HINT),
        "READ_FILE_HINT not stripped: {user_text:?}"
    );
    assert!(user_text.ends_with("\n\ntell me about the doc"));
}

#[test]
fn offbox_preserves_moved_dynamic_blocks_with_brain_part() {
    let settled = run_offbox_case(true);
    assert!(settled.brain_dropped);
    let sys_text = settled.prepared.messages[0]
        .get("content")
        .as_str()
        .unwrap();
    let user_text = settled.prepared.messages[1]
        .get("content")
        .as_str()
        .unwrap();

    assert!(
        !sys_text.contains("LINKED_BRAIN_BLOCK"),
        "brain not dropped"
    );
    assert!(
        !sys_text.contains("EXCERPT_CHUNK"),
        "dynamic reverted to system: {sys_text:?}"
    );
    assert!(
        !sys_text.contains("AUTO_SKILL_BODY"),
        "dynamic reverted to system: {sys_text:?}"
    );
    assert!(
        !sys_text.contains("stored only"),
        "dynamic reverted to system: {sys_text:?}"
    );
    assert!(sys_text.contains(SKILL_INDEX_LEAD_NO_READER));

    assert!(user_text.starts_with(DYNAMIC_CONTEXT_LEAD), "{user_text:?}");
    assert!(
        user_text.contains("EXCERPT_CHUNK"),
        "dropped excerpt: {user_text:?}"
    );
    assert!(
        user_text.contains("AUTO_SKILL_BODY"),
        "dropped skill: {user_text:?}"
    );
    assert!(
        user_text.contains("stored only"),
        "dropped stored-only: {user_text:?}"
    );
    assert!(!user_text.contains(RAG_READ_FILE_HINT));
    assert!(!user_text.contains(chat_prepare::sources::READ_FILE_HINT));
}

fn build_nested_val(depth: usize, kind: &str) -> JValue {
    let mut v = JValue::Num(1.0);
    for i in 0..depth {
        let use_obj = match kind {
            "obj" => true,
            "arr" => false,
            "alternating" => i % 2 == 1,
            "wide_deep" => {
                if i % 50 == 0 && depth >= 50 {
                    v = if i % 100 == 0 {
                        JValue::Obj(vec![
                            ("a".to_string(), JValue::Num(1.0)),
                            ("x".to_string(), v),
                        ])
                    } else {
                        JValue::Arr(vec![JValue::Num(0.0), v])
                    };
                    continue;
                }
                i % 2 == 0
            }
            _ => i % 2 == 0,
        };
        v = if use_obj {
            JValue::Obj(vec![("x".to_string(), v)])
        } else {
            JValue::Arr(vec![v])
        };
    }
    v
}

#[test]
fn prepare_with_options_deep_matrix_and_fail_closed_fallback() {
    let run = |target_field: &str, depth: usize, kind: &str| {
        let deep = build_nested_val(depth, kind);
        let (instructions, project, tasks) = match target_field {
            "instructions" => (
                JValue::Obj(vec![("meta".to_string(), deep)]),
                JValue::obj([
                    ("id", JValue::from("p1")),
                    ("name", JValue::from("QA Deep")),
                    ("sharedContext", JValue::obj([("chat", JValue::Bool(true))])),
                    (
                        "files",
                        JValue::Arr(vec![JValue::obj([
                            ("id", JValue::from("f1")),
                            ("name", JValue::from("doc.txt")),
                        ])]),
                    ),
                ]),
                vec![
                    JValue::obj([
                        ("id", JValue::from("t2")),
                        ("updatedAt", JValue::Num(100.0)),
                        ("branch", JValue::from("main")),
                        ("task", JValue::from("beta")),
                        ("status", JValue::from("open")),
                    ]),
                    JValue::obj([
                        ("id", JValue::from("t1")),
                        ("updatedAt", JValue::Num(100.0)),
                        ("branch", JValue::from("main")),
                        ("task", JValue::from("alpha")),
                        ("status", JValue::from("open")),
                    ]),
                ],
            ),
            "project" => (
                JValue::Null,
                JValue::obj([
                    ("id", JValue::from("p1")),
                    ("name", JValue::from("QA Deep")),
                    ("sharedContext", JValue::obj([("chat", JValue::Bool(true))])),
                    ("meta", deep),
                    (
                        "files",
                        JValue::Arr(vec![JValue::obj([
                            ("id", JValue::from("f1")),
                            ("name", JValue::from("doc.txt")),
                        ])]),
                    ),
                ]),
                vec![
                    JValue::obj([
                        ("id", JValue::from("t2")),
                        ("updatedAt", JValue::Num(100.0)),
                        ("branch", JValue::from("main")),
                        ("task", JValue::from("beta")),
                        ("status", JValue::from("open")),
                    ]),
                    JValue::obj([
                        ("id", JValue::from("t1")),
                        ("updatedAt", JValue::Num(100.0)),
                        ("branch", JValue::from("main")),
                        ("task", JValue::from("alpha")),
                        ("status", JValue::from("open")),
                    ]),
                ],
            ),
            "code_tasks" => (
                JValue::Null,
                JValue::obj([
                    ("id", JValue::from("p1")),
                    ("name", JValue::from("QA Deep")),
                    ("sharedContext", JValue::obj([("chat", JValue::Bool(true))])),
                    (
                        "files",
                        JValue::Arr(vec![JValue::obj([
                            ("id", JValue::from("f1")),
                            ("name", JValue::from("doc.txt")),
                        ])]),
                    ),
                ]),
                vec![
                    JValue::obj([
                        ("id", JValue::from("t2")),
                        ("updatedAt", JValue::Num(100.0)),
                        ("branch", JValue::from("main")),
                        ("task", JValue::from("beta")),
                        ("status", JValue::from("open")),
                        ("meta", deep),
                    ]),
                    JValue::obj([
                        ("id", JValue::from("t1")),
                        ("updatedAt", JValue::Num(100.0)),
                        ("branch", JValue::from("main")),
                        ("task", JValue::from("alpha")),
                        ("status", JValue::from("open")),
                    ]),
                ],
            ),
            other => panic!("unknown field {other}"),
        };
        let memory = JValue::Null;
        let history = JValue::Arr(vec![JValue::obj([
            ("role", JValue::from("user")),
            ("content", JValue::from("prior")),
        ])]);
        let turn = Turn {
            instructions: &instructions,
            memory: &memory,
            now_ms: 1_700_000_000_000,
            time_zone: "UTC",
            history: &history,
            history_cap: 100,
            message: Some("hi"),
            carry_orphan_tool: &|_| false,
            known_tool: &|_| false,
            project: Some(ProjectTurn {
                project: &project,
                code_tasks: &tasks,
                files_block: Some("EXCERPT_FOR_GATE"),
                not_ready: &[],
                partial_reads: &[],
                skills: &[],
            }),
            trailing: &[],
        };
        let on = prepare_with_options(&turn, true).unwrap();
        let off = prepare_with_options(&turn, false).unwrap();
        // Verify `sharedContext: { chat: true }` really activated the SharedCode part.
        assert!(
            off.system.contains("beta") && off.system.contains("alpha"),
            "SharedCode tasks missing from off.system for field={target_field}"
        );
        let off_beta = off.system.find("beta").unwrap();
        let off_alpha = off.system.find("alpha").unwrap();
        assert!(
            off_beta < off_alpha,
            "flags-OFF should keep original order beta before alpha"
        );
        if depth + 1 > chat_prepare::prompt_prefix::MAX_CANONICAL_DEPTH {
            // Single entry gate must make the entire turn byte-identical to flags-OFF
            // (neither moving dynamic excerpts nor sorting `code_tasks`).
            assert_eq!(
                on.messages, off.messages,
                "field={target_field} depth={depth} kind={kind}: deep input must fail closed"
            );
            assert_eq!(
                on.system, off.system,
                "field={target_field} depth={depth} kind={kind}: code_tasks must not sort"
            );
        } else {
            let on_beta = on.system.find("beta").unwrap();
            let on_alpha = on.system.find("alpha").unwrap();
            assert!(
                on_alpha < on_beta,
                "field={target_field} depth={depth} kind={kind}: flags-ON must sort alpha before beta"
            );
            assert_ne!(
                on.messages, off.messages,
                "field={target_field} depth={depth} kind={kind}: shallow request should apply flags-ON"
            );
        }
        chat_prepare::prompt_prefix::drop_jvalue(instructions);
        chat_prepare::prompt_prefix::drop_jvalue(project);
        for t in tasks {
            chat_prepare::prompt_prefix::drop_jvalue(t);
        }
    };

    let configs_256k: &[(&str, usize, &str)] = &[
        ("instructions", 127, "obj"),
        ("instructions", 128, "obj"),
        ("instructions", 1_000, "arr"),
        ("instructions", 10_000, "obj"),
        ("instructions", 50_000, "mixed"),
        ("instructions", 200_000, "alternating"),
        ("project", 127, "obj"),
        ("project", 128, "obj"),
        ("project", 1_000, "arr"),
        ("project", 10_000, "mixed"),
        ("project", 50_000, "obj"),
        ("code_tasks", 127, "obj"),
        ("code_tasks", 128, "obj"),
        ("code_tasks", 1_000, "arr"),
        ("code_tasks", 10_000, "mixed"),
        ("code_tasks", 50_000, "obj"),
    ];
    let configs_64k: &[(&str, usize, &str)] = &[
        ("instructions", 10_000, "arr"),
        ("instructions", 50_000, "wide_deep"),
        ("project", 10_000, "arr"),
        ("code_tasks", 10_000, "obj"),
    ];

    std::thread::Builder::new()
        .stack_size(256 * 1024)
        .spawn(move || {
            for &(field, depth, kind) in configs_256k {
                run(field, depth, kind);
            }
        })
        .unwrap()
        .join()
        .unwrap();

    std::thread::Builder::new()
        .stack_size(64 * 1024)
        .spawn(move || {
            for &(field, depth, kind) in configs_64k {
                run(field, depth, kind);
            }
        })
        .unwrap()
        .join()
        .unwrap();
}

#[test]
fn project_parts_with_options_deep_code_tasks_never_aborts() {
    // Regression test for H1-r3: direct call to `chat_prepare::project::parts_with_options`
    // with deep `code_tasks` must fail closed without SIGABRT on 64 KiB and 256 KiB stacks.
    let run = |depth: usize, kind: &str| {
        let project = JValue::obj([
            ("id", JValue::from("p1")),
            ("name", JValue::from("QA H1")),
            ("sharedContext", JValue::obj([("chat", JValue::Bool(true))])),
        ]);
        let tasks = vec![
            JValue::obj([
                ("id", JValue::from("t2")),
                ("updatedAt", JValue::Num(100.0)),
                ("branch", JValue::from("main")),
                ("task", JValue::from("beta")),
                ("status", JValue::from("open")),
                ("meta", build_nested_val(depth, kind)),
            ]),
            JValue::obj([
                ("id", JValue::from("t1")),
                ("updatedAt", JValue::Num(100.0)),
                ("branch", JValue::from("main")),
                ("task", JValue::from("alpha")),
                ("status", JValue::from("open")),
            ]),
        ];
        let turn = ProjectTurn {
            project: &project,
            code_tasks: &tasks,
            files_block: None,
            not_ready: &[],
            partial_reads: &[],
            skills: &[],
        };
        let on = chat_prepare::project::parts_with_options(&turn, None, false, true).unwrap();
        let off = chat_prepare::project::parts_with_options(&turn, None, false, false).unwrap();
        if depth + 1 > chat_prepare::prompt_prefix::MAX_CANONICAL_DEPTH {
            assert_eq!(on, off, "depth={depth} kind={kind}: must fail closed");
        } else {
            assert_ne!(on, off, "depth={depth} kind={kind}: shallow must sort");
        }
        for t in tasks {
            chat_prepare::prompt_prefix::drop_jvalue(t);
        }
    };

    for stack in [64 * 1024usize, 256 * 1024] {
        std::thread::Builder::new()
            .stack_size(stack)
            .spawn(move || {
                for &(depth, kind) in &[
                    (127, "obj"),
                    (128, "obj"),
                    (1_000, "arr"),
                    (10_000, "obj"),
                    (50_000, "mixed"),
                ] {
                    run(depth, kind);
                }
            })
            .unwrap()
            .join()
            .unwrap();
    }
}

#[test]
fn skills_parts_with_options_deep_file_fails_closed_safely() {
    // Regression test for L3-r3: `skills::parts_with_options` gates `raw_rows` before
    // `stable_sort_skills` and preserves original order on gate trip.
    let project = js_json::wtf16::parse(
        r#"{
            "id": "proj-sk",
            "files": [
                {"name": "z/SKILL.md", "content": "---\nname: Z\ndescription: z\n---\nbody z"},
                {"name": "a/SKILL.md", "content": "---\nname: A\ndescription: a\n---\nbody a"}
            ],
            "instructionSkills": {}
        }"#,
    )
    .unwrap();
    let hash_z = skills::hash("---\nname: Z\ndescription: z\n---\nbody z");
    let hash_a = skills::hash("---\nname: A\ndescription: a\n---\nbody a");
    let mut proj = project;
    if let JValue::Obj(entries) = &mut proj {
        if let Some((_, is)) = entries.iter_mut().find(|(k, _)| k == "instructionSkills") {
            *is = JValue::obj([
                (
                    "z/SKILL.md",
                    JValue::obj([
                        ("enabled", JValue::Bool(true)),
                        ("reviewedHash", hash_z.into()),
                    ]),
                ),
                (
                    "a/SKILL.md",
                    JValue::obj([
                        ("enabled", JValue::Bool(true)),
                        ("reviewedHash", hash_a.into()),
                    ]),
                ),
            ]);
        }
    }
    let idx = skills::index(&proj, &[], &[], false).unwrap();
    let on = skills::parts_with_options(&idx, &[], None, true).unwrap();
    let off = skills::parts_with_options(&idx, &[], None, false).unwrap();
    let on_text = &on[0].1;
    let off_text = &off[0].1;
    assert!(on_text.find("a/SKILL.md").unwrap() < on_text.find("z/SKILL.md").unwrap());
    assert!(off_text.find("z/SKILL.md").unwrap() < off_text.find("a/SKILL.md").unwrap());
}

fn wrap_arr(leaf: &str, depth: usize) -> String {
    let mut s = String::with_capacity(depth * 2 + leaf.len());
    for _ in 0..depth {
        s.push('[');
    }
    s.push_str(leaf);
    for _ in 0..depth {
        s.push(']');
    }
    s
}

#[test]
fn account_and_memory_read_depth_limits_and_nested_node_counts() {
    use chat_prepare::prompt_prefix::{check_value_bounds, MAX_CANONICAL_DEPTH, MAX_REQUEST_NODES};
    use chat_prepare::{account, memory};

    // Deeply nested JSON files at/past depth 128 are rejected by wtf16::parse (serde_json limit
    // 128) and return empty() cleanly without recursing or aborting.
    let empty_acct = account::empty();
    let empty_mem = memory::empty();
    for depth in [128usize, 129, 200, 1_000, 10_000] {
        let acct_json = format!(r#"{{"style":{}}}"#, wrap_arr(r#""concise""#, depth));
        let mem_json = format!(r#"{{"memories":[{}]}}"#, wrap_arr(r#""m""#, depth));
        assert_eq!(
            account::read(Some(acct_json.as_bytes())),
            empty_acct,
            "account::read at depth {depth} should return empty()"
        );
        assert_eq!(
            memory::read(Some(mem_json.as_bytes())),
            empty_mem,
            "memory::read at depth {depth} should return empty()"
        );
    }

    // Depths below serde_json's limit ARE accepted by account::read and cloned into the returned
    // JValue, so account::read can return far more than 10 nodes (up to ~610+ nodes across style
    // + 4 advanced controls).
    let d125 = wrap_arr(r#""concise""#, 125);
    let d125_short = wrap_arr(r#""short""#, 125);
    let d125_casual = wrap_arr(r#""casual""#, 125);
    let d125_min = wrap_arr(r#""minimal""#, 125);
    let d125_none = wrap_arr(r#""none""#, 125);
    let wide_nested_acct = format!(
        r#"{{"text":"hi","style":{d125},"advanced":{{"length":{d125_short},"tone":{d125_casual},"formatting":{d125_min},"emoji":{d125_none}}},"language":"English","updatedAt":42}}"#
    );
    let parsed_acct = account::read(Some(wide_nested_acct.as_bytes()));
    let acct_nodes =
        check_value_bounds(&parsed_acct, MAX_CANONICAL_DEPTH, MAX_REQUEST_NODES).unwrap();
    assert!(
        acct_nodes > 500,
        "expected nested single-element array account::read to exceed 500 nodes, got {acct_nodes}"
    );

    // Depth 126 nested inside {"style": ...} is depth 127 total; depth 127 inside {"style": ...}
    // is depth 128 total (exact serde_json/MAX_CANONICAL_DEPTH boundary).
    let d126 = format!(r#"{{"style":{}}}"#, wrap_arr(r#""concise""#, 126));
    let parsed_126 = account::read(Some(d126.as_bytes()));
    assert!(check_value_bounds(&parsed_126, MAX_CANONICAL_DEPTH, MAX_REQUEST_NODES).is_ok());
    let d127 = format!(r#"{{"style":{}}}"#, wrap_arr(r#""concise""#, 127));
    let parsed_127 = account::read(Some(d127.as_bytes()));
    assert!(
        check_value_bounds(&parsed_127, MAX_CANONICAL_DEPTH, MAX_REQUEST_NODES).is_ok(),
        "parsed depth <= 128 must pass MAX_CANONICAL_DEPTH"
    );

    // memory::read caps at MAX_ITEMS (50) => at most 54 nodes, depth 2.
    let mem_items: Vec<String> = (0..100).map(|i| format!(r#""item {i}""#)).collect();
    let mem_raw = format!(
        r#"{{"memories":[{}],"useProjectMemories":true,"updatedAt":7}}"#,
        mem_items.join(",")
    );
    let parsed_mem = memory::read(Some(mem_raw.as_bytes()));
    let mem_nodes =
        check_value_bounds(&parsed_mem, MAX_CANONICAL_DEPTH, MAX_REQUEST_NODES).unwrap();
    assert_eq!(mem_nodes, 54);
}

#[test]
fn request_within_bounds_exact_depth_and_node_caps_with_account_and_memory() {
    use chat_prepare::prompt_prefix::{
        request_within_bounds, MAX_CANONICAL_DEPTH, MAX_REQUEST_NODES,
    };
    use chat_prepare::{account, memory};

    // Exact MAX_CANONICAL_DEPTH (128 passes, 129 fails) in an account-like slot.
    let build_depth = |d: usize| {
        let mut v = JValue::Str("concise".into());
        for _ in 0..d {
            v = JValue::Arr(vec![v]);
        }
        v
    };
    let ok_128 = build_depth(MAX_CANONICAL_DEPTH);
    let bad_129 = build_depth(MAX_CANONICAL_DEPTH + 1);
    assert!(request_within_bounds(&[std::slice::from_ref(&ok_128)]));
    assert!(!request_within_bounds(&[std::slice::from_ref(&bad_129)]));

    // Exact MAX_REQUEST_NODES (1_000_000 passes, 1_000_001 fails) shared with account & memory.
    let instr = account::read(Some(
        br#"{"text":"t","style":"concise","language":"English"}"#,
    ));
    let mem = memory::read(Some(br#"{"memories":["m1","m2","m3"]}"#));
    // instr = 10 nodes, mem = 7 nodes (root + memories arr + 3 strs + useProjectMemories + updatedAt).
    let exact_pad_len = MAX_REQUEST_NODES - 10 - 7 - 1;
    let pad_ok = JValue::Arr(vec![JValue::Num(0.0); exact_pad_len]);
    let pad_over = JValue::Arr(vec![JValue::Num(0.0); exact_pad_len + 1]);
    assert!(request_within_bounds(&[
        std::slice::from_ref(&pad_ok),
        std::slice::from_ref(&instr),
        std::slice::from_ref(&mem),
    ]));
    assert!(!request_within_bounds(&[
        std::slice::from_ref(&pad_over),
        std::slice::from_ref(&instr),
        std::slice::from_ref(&mem),
    ]));
    // Without instr + mem, pad_over fits (proves shared budget accounts for both).
    assert!(request_within_bounds(&[std::slice::from_ref(&pad_over)]));
}

#[test]
fn differential_320_valid_account_memory_frames_flags_off_and_tripped_gate_identical() {
    use chat_prepare::prompt_prefix::{request_within_bounds, MAX_REQUEST_NODES};
    use chat_prepare::{account, memory};

    let styles = ["default", "concise", "detailed", "unknown"];
    let lengths = ["auto", "short", "long", "bad"];
    let tones = ["auto", "casual", "formal", "bad"];
    let formattings = ["auto", "minimal", "structured", "bad"];
    let emojis = ["auto", "none", "some", "bad"];
    let langs = ["", "English", "French", "German", "Japanese"];
    let proj = sample_project();
    let history = JValue::Arr(vec![JValue::obj([
        ("role", JValue::Str("user".into())),
        ("content", JValue::Str("prior".into())),
    ])]);

    // 320 deterministic synthetic account/memory pairs.
    let mut verified = 0usize;
    for i in 0..320usize {
        let style = styles[i % styles.len()];
        let style_json = if i % 7 == 0 && style != "unknown" {
            wrap_arr(&format!(r#""{style}""#), (i % 6) + 1)
        } else {
            format!(r#""{style}""#)
        };
        let len_s = lengths[(i / 4) % lengths.len()];
        let tone_s = tones[(i / 16) % tones.len()];
        let fmt_s = formattings[(i / 64) % formattings.len()];
        let emoji_s = emojis[(i / 3) % emojis.len()];
        let lang = langs[(i / 5) % langs.len()];
        let text = if i % 2 == 0 {
            format!("Custom instruction #{i}")
        } else {
            String::new()
        };
        let acct_raw = format!(
            r#"{{"text":"{text}","style":{style_json},"advanced":{{"length":"{len_s}","tone":"{tone_s}","formatting":"{fmt_s}","emoji":"{emoji_s}"}},"language":"{lang}","updatedAt":{}}}"#,
            if i % 3 == 0 {
                "null".to_owned()
            } else {
                (1000 + i).to_string()
            }
        );
        let mem_count = i % 51; // 0..=50
        let mem_items: Vec<String> = (0..mem_count)
            .map(|m| format!(r#""fact {i}-{m}""#))
            .collect();
        let use_proj = if i % 4 == 0 { "false" } else { "true" };
        let mem_raw = format!(
            r#"{{"memories":[{}],"useProjectMemories":{use_proj},"updatedAt":{i}}}"#,
            mem_items.join(",")
        );

        let instr = account::read(Some(acct_raw.as_bytes()));
        let mem = memory::read(Some(mem_raw.as_bytes()));

        fn make_turn<'a>(
            instr: &'a JValue,
            mem: &'a JValue,
            history: &'a JValue,
            p: &'a JValue,
        ) -> Turn<'a> {
            Turn {
                instructions: instr,
                memory: mem,
                now_ms: 1_700_000_000_000,
                time_zone: "UTC",
                history,
                history_cap: 1000,
                message: Some("Hello"),
                carry_orphan_tool: &no_carry,
                known_tool: &no_tool,
                project: Some(ProjectTurn {
                    project: p,
                    code_tasks: &[],
                    files_block: None,
                    not_ready: &[],
                    partial_reads: &[],
                    skills: &[],
                }),
                trailing: &[],
            }
        }

        // 1. Flags-OFF byte identity between `prepare` and `prepare_with_options(..., false)`.
        let off_a = prepare(&make_turn(&instr, &mem, &history, &proj)).unwrap();
        let off_b = prepare_with_options(&make_turn(&instr, &mem, &history, &proj), false).unwrap();
        assert_eq!(
            js_json::wtf16::stringify(&JValue::Arr(off_a.messages.clone())).unwrap(),
            js_json::wtf16::stringify(&JValue::Arr(off_b.messages.clone())).unwrap(),
            "flags-OFF mismatch on frame {i}"
        );

        // 2. Both prefix flags ON on normal-sized valid frame passes joint gate.
        assert!(request_within_bounds(&[
            std::slice::from_ref(&proj),
            std::slice::from_ref(&history),
            std::slice::from_ref(&instr),
            std::slice::from_ref(&mem),
        ]));
        let on = prepare_with_options(&make_turn(&instr, &mem, &history, &proj), true).unwrap();
        assert_eq!(
            off_a.system, on.system,
            "system must stay intact on frame {i}"
        );

        // 3. When gate trips via a wide payload, flags-ON matches flags-OFF byte-for-byte.
        if i < 20 {
            let mut wide_proj = proj.clone();
            if let JValue::Obj(entries) = &mut wide_proj {
                entries.push((
                    "pad".into(),
                    JValue::Arr(vec![JValue::Num(0.0); MAX_REQUEST_NODES]),
                ));
            }
            let wide_off =
                prepare_with_options(&make_turn(&instr, &mem, &history, &wide_proj), false)
                    .unwrap();
            let wide_on =
                prepare_with_options(&make_turn(&instr, &mem, &history, &wide_proj), true).unwrap();
            assert_eq!(
                js_json::wtf16::stringify(&JValue::Arr(wide_off.messages)).unwrap(),
                js_json::wtf16::stringify(&JValue::Arr(wide_on.messages)).unwrap(),
                "tripped-gate mismatch on frame {i}"
            );
        }
        verified += 1;
    }
    assert_eq!(verified, 320);
}
