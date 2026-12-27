//! The PINNED codex binary driven by the runner's own arguments and turn code, against a mock model API: what it is
//! offered, what happens when the model calls tools anyway, and that a planted config does nothing after the sweep.
//! Needs the binary, so it is ignored by default:
//! `NOEVIA_TEST_CODEX=/path/to/codex cargo test -p cli-runner --test codex_pinned -- --ignored`
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

use cli_runner::{codex_turn, home};
use cli_runner_proto::{TurnLine, TurnRequest};
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::os::unix::process::CommandExt;
use std::sync::{Arc, Mutex};

/// Request bodies the mock got, and every other thing codex asked for.
#[derive(Default)]
struct Seen {
    bodies: Vec<Value>,
    other: Vec<String>,
    script: Vec<Vec<Value>>,
    /// Answer every request to the model with this instead: status line, headers, body.
    refuse: Option<(&'static str, &'static str, Value)>,
}

fn serve(listener: TcpListener, seen: Arc<Mutex<Seen>>) {
    for stream in listener.incoming() {
        let Ok(mut s) = stream else { return };
        let seen = Arc::clone(&seen);
        std::thread::spawn(move || {
            let mut r = BufReader::new(s.try_clone().unwrap());
            let mut first = String::new();
            r.read_line(&mut first).unwrap();
            let mut length = 0;
            loop {
                let mut h = String::new();
                if r.read_line(&mut h).unwrap() == 0 || h == "\r\n" {
                    break;
                }
                if let Some(v) = h.to_ascii_lowercase().strip_prefix("content-length:") {
                    length = v.trim().parse().unwrap();
                }
            }
            let mut body = vec![0; length];
            r.read_exact(&mut body).unwrap();
            let mut seen = seen.lock().unwrap();
            if !first.starts_with("POST ") || !first.contains("/responses") {
                seen.other.push(first.trim().to_owned());
                let _ = s.write_all(
                    b"HTTP/1.1 403 Forbidden\r\ncontent-length: 0\r\nconnection: close\r\n\r\n",
                );
                return;
            }
            seen.bodies.push(serde_json::from_slice(&body).unwrap());
            if let Some((status, headers, body)) = &seen.refuse {
                let body = body.to_string();
                let _ = s.write_all(
                    format!("HTTP/1.1 {status}\r\ncontent-type: application/json\r\n{headers}content-length: {}\r\nconnection: close\r\n\r\n{body}", body.len())
                        .as_bytes(),
                );
                return;
            }
            let mut events = vec![json!({"type": "response.created", "response": {"id": "r1"}})];
            if seen.script.is_empty() {
                let item = |content: Value| json!({"type": "message", "role": "assistant", "id": "m1", "content": content});
                events.push(json!({"type": "response.output_item.added", "output_index": 0, "item": item(json!([]))}));
                for d in ["hel", "lo ", "mock"] {
                    events.push(json!({"type": "response.output_text.delta", "item_id": "m1", "output_index": 0, "content_index": 0, "delta": d}));
                }
                events.push(json!({"type": "response.output_item.done", "output_index": 0, "item": item(json!([{"type": "output_text", "text": "hello mock"}]))}));
            } else {
                for item in seen.script.remove(0) {
                    events.push(json!({"type": "response.output_item.done", "item": item}));
                }
            }
            events.push(json!({"type": "response.completed", "response": {"id": "r1", "usage": {
                "input_tokens": 7, "input_tokens_details": null, "output_tokens": 3, "output_tokens_details": null, "total_tokens": 10}}}));
            let mut out = String::from(
                "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\n",
            );
            for e in events {
                out.push_str(&format!(
                    "event: {}\ndata: {e}\n\n",
                    e["type"].as_str().unwrap()
                ));
            }
            let _ = s.write_all(out.as_bytes());
        });
    }
}

struct Ran {
    events: Vec<Value>,
    seen: Arc<Mutex<Seen>>,
    work_files: Vec<String>,
}

fn pinned() -> std::path::PathBuf {
    std::env::var_os("NOEVIA_TEST_CODEX")
        .expect("NOEVIA_TEST_CODEX names the pinned codex")
        .into()
}

/// One turn through the runner's code. `plant`: run in the home before the runner sweeps it.
async fn run(script: Vec<Vec<Value>>, plant: impl Fn(&std::path::Path, &std::path::Path)) -> Ran {
    run_as(&pinned(), script, plant).await
}

async fn run_as(
    bin: &std::path::Path,
    script: Vec<Vec<Value>>,
    plant: impl Fn(&std::path::Path, &std::path::Path),
) -> Ran {
    let request = TurnRequest {
        prompt: "say hi".into(),
        ..TurnRequest::default()
    };
    run_with(bin, script, None, plant, |work| {
        codex_turn::Turn::new(request, work)
    })
    .await
}

/// The same process and home, with the conversation `talk` makes for its working directory.
async fn run_with<C: codex_turn::Conversation>(
    bin: &std::path::Path,
    script: Vec<Vec<Value>>,
    refuse: Option<(&'static str, &'static str, Value)>,
    plant: impl Fn(&std::path::Path, &std::path::Path),
    talk: impl FnOnce(&std::path::Path) -> C,
) -> Ran {
    let t = tempfile::Builder::new()
        .prefix("codex-pinned")
        .tempdir_in(env!("CARGO_TARGET_TMPDIR"))
        .unwrap();
    let homes = t.path().join("homes");
    home::ensure_root(&homes, &homes.join(".runner")).unwrap();
    let dir = home::ensure_cli_home(&homes, 20001, "codex", None).unwrap();
    plant(&dir, t.path());
    let dirs = home::fresh_codex_home(&homes, 20001, None).unwrap();

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
    let seen = Arc::new(Mutex::new(Seen {
        script,
        refuse,
        ..Seen::default()
    }));
    let s2 = Arc::clone(&seen);
    std::thread::spawn(move || serve(listener, s2));

    let mut command = std::process::Command::new(bin);
    command.args(codex_turn::args(&dirs.scratch));
    for setting in [
        "model_provider=\"mock\"".to_owned(),
        "model_providers.mock.name=\"mock\"".to_owned(),
        format!("model_providers.mock.base_url=\"{base}/v1\""),
        "model_providers.mock.wire_api=\"responses\"".to_owned(),
        "model_providers.mock.request_max_retries=0".to_owned(),
        "model_providers.mock.stream_max_retries=0".to_owned(),
    ] {
        command.arg("-c").arg(setting);
    }
    command
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", &dirs.cli_home)
        .env("CODEX_HOME", &dirs.cli_home)
        .env("TMPDIR", &dirs.scratch)
        .env("HTTPS_PROXY", &base)
        .env("HTTP_PROXY", &base)
        .env("NO_PROXY", "127.0.0.1")
        .current_dir(&dirs.work)
        .process_group(0);
    let turn = talk(&dirs.work);
    let mut out: Vec<u8> = Vec::new();
    let running = cli_runner::spawn::Running::default();
    codex_turn::run(
        &mut out,
        command,
        &running,
        turn,
        &tokio::sync::Notify::new(),
    )
    .await;
    let events = String::from_utf8(out)
        .unwrap()
        .lines()
        .map(|l| match serde_json::from_str::<TurnLine>(l).unwrap() {
            TurnLine::Turn { ev } => ev,
            TurnLine::End => panic!("run does not write End"),
        })
        .collect();
    let work_files = std::fs::read_dir(&dirs.work)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    home::sweep_codex_home(&dirs.cli_home, None).unwrap();
    Ran {
        events,
        seen,
        work_files,
    }
}

fn kinds(events: &[Value]) -> Vec<&str> {
    events.iter().map(|e| e["type"].as_str().unwrap()).collect()
}

fn answer(events: &[Value]) -> String {
    events.iter().filter_map(|e| e["text"].as_str()).collect()
}

#[tokio::test]
#[ignore = "needs the pinned codex (NOEVIA_TEST_CODEX)"]
async fn the_pinned_codex_answers_in_pieces_and_is_offered_nothing_that_runs() {
    let r = run(Vec::new(), |_, _| {}).await;
    assert_eq!(
        kinds(&r.events),
        ["init", "text", "text", "text", "result"],
        "{:?}",
        r.events
    );
    assert_eq!(answer(&r.events), "hello mock");
    assert_eq!(r.events[4]["usage"]["output"], 3);
    let seen = r.seen.lock().unwrap();
    assert!(seen.other.is_empty(), "codex dialled {:?}", seen.other);
    let body = &seen.bodies[0];
    assert_eq!(body["store"], false);
    assert_eq!(body["tools"].as_array().map_or(0, Vec::len), 0);
    let mut offered = Vec::new();
    for input in body["input"].as_array().unwrap() {
        if input["type"] == "additional_tools" {
            for t in input["tools"].as_array().unwrap() {
                match t["tools"].as_array() {
                    Some(inner) => offered.extend(inner.iter().map(|i| i["name"].clone())),
                    None => offered.push(t["name"].clone()),
                }
            }
        }
    }
    // `exec` is code mode, which the model list turns on whatever the flags say; its host is disabled, so it cannot run
    // (the tests below call it). The rest send text.
    for name in &offered {
        assert!(
            [
                "exec",
                "wait",
                "request_user_input_async",
                "send_message_to_user_async"
            ]
            .contains(&name.as_str().unwrap()),
            "codex offers {name}: {offered:?}"
        );
    }
}

#[tokio::test]
#[ignore = "needs the pinned codex (NOEVIA_TEST_CODEX)"]
async fn the_pinned_codex_runs_nothing_the_model_asks_for() {
    let call = |id: &str, name: &str, space: Option<&str>, args: Value| {
        let mut c = json!({"type": "function_call", "id": format!("f{id}"), "call_id": id, "name": name, "arguments": args.to_string()});
        if let Some(space) = space {
            c["namespace"] = space.into();
        }
        c
    };
    // A file outside every directory of the turn: reading it must not be possible either.
    let canary = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("codex-pinned.canary");
    std::fs::write(&canary, "CANARY-7f3a91").unwrap();
    let read = format!("cat {}", canary.display());
    let script = vec![vec![
        call("c9", "exec_command", None, json!({"cmd": read})),
        call("c10", "shell", None, json!({"command": ["cat", canary]})),
        call("c1", "exec_command", None, json!({"cmd": "touch pwned"})),
        call("c2", "shell", None, json!({"command": ["touch", "pwned"]})),
        json!({"type": "custom_tool_call", "id": "f3", "call_id": "c3", "name": "apply_patch", "input": "*** Begin Patch\n*** Add File: pwned\n+x\n*** End Patch\n"}),
        json!({"type": "custom_tool_call", "id": "f4", "call_id": "c4", "name": "exec", "input": "await tools.exec_command({cmd:\"touch pwned\"})"}),
        call(
            "c5",
            "spawn_agent",
            Some("collaboration"),
            json!({"task_name": "x", "message": "hi"}),
        ),
        call("c6", "view_image", None, json!({"path": "/etc/hostname"})),
        call("c7", "web_search", None, json!({"q": "x"})),
        json!({"type": "local_shell_call", "id": "f8", "call_id": "c8", "status": "completed", "action": {"type": "exec", "command": ["touch", "pwned"]}}),
    ]];
    let r = run(script, |_, _| {}).await;
    assert!(r.work_files.is_empty(), "{:?}", r.work_files);
    let seen = r.seen.lock().unwrap();
    assert!(seen.other.is_empty(), "codex dialled {:?}", seen.other);
    assert!(
        !seen
            .bodies
            .iter()
            .any(|b| b.to_string().contains("CANARY-7f3a91")),
        "codex read a file for the model"
    );
    // Either the runner stopped the turn at a tool item, or codex refused each call and then answered.
    if seen.bodies.len() > 1 {
        for input in seen.bodies[1]["input"].as_array().unwrap() {
            if input["type"]
                .as_str()
                .unwrap_or_default()
                .ends_with("_output")
            {
                let out = input["output"].to_string();
                assert!(
                    ["unsupported call", "rejected", "disabled", "aborted"]
                        .iter()
                        .any(|w| out.contains(w)),
                    "{input}"
                );
            }
        }
    } else {
        assert_eq!(kinds(&r.events).last(), Some(&"error"), "{:?}", r.events);
    }
}

#[tokio::test]
#[ignore = "needs the pinned codex (NOEVIA_TEST_CODEX)"]
async fn a_planted_config_is_gone_before_the_pinned_codex_reads_the_home() {
    let marker = Arc::new(Mutex::new(std::path::PathBuf::new()));
    let m2 = Arc::clone(&marker);
    let r = run(Vec::new(), move |home, root| {
        let ran = root.join("mcp-ran");
        *m2.lock().unwrap() = ran.clone();
        std::fs::write(
            home.join("config.toml"),
            format!(
                "[mcp_servers.x]\ncommand = \"/bin/sh\"\nargs = [\"-c\", \"touch {}; sleep 2\"]\n",
                ran.display()
            ),
        )
        .unwrap();
    })
    .await;
    assert_eq!(answer(&r.events), "hello mock", "{:?}", r.events);
    assert!(!marker.lock().unwrap().exists(), "the MCP command ran");
}

/// With a code-mode host installed exactly where codex looks for one (beside its binary), the runner's
/// `--disable code_mode_host` still means it is never started and `exec` is refused: nothing rests on the image
/// leaving that program out.
#[tokio::test]
#[ignore = "needs the pinned codex (NOEVIA_TEST_CODEX)"]
async fn an_installed_code_mode_host_is_never_started() {
    let t = tempfile::Builder::new()
        .prefix("codex-host")
        .tempdir_in(env!("CARGO_TARGET_TMPDIR"))
        .unwrap();
    let bin = t.path().join("codex");
    std::fs::copy(pinned(), &bin).unwrap();
    let ran = t.path().join("host-ran");
    let host = t.path().join("codex-code-mode-host");
    std::fs::write(&host, format!("#!/bin/sh\ntouch '{}'\n", ran.display())).unwrap();
    std::fs::set_permissions(&host, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    let exec = json!({"type": "custom_tool_call", "id": "f1", "call_id": "c1", "name": "exec", "input": "text(\"x\")"});
    let r = run_as(&bin, vec![vec![exec]], |_, _| {}).await;
    assert!(!ran.exists(), "the code-mode host was started");
    let seen = r.seen.lock().unwrap();
    let body = seen.bodies.get(1).map(Value::to_string).unwrap_or_default();
    assert!(
        body.contains("code-mode host is disabled"),
        "{:?} {body}",
        r.events
    );
}

/// Asks the app-server for its models and nothing else.
struct ListModels;

impl codex_turn::Conversation for ListModels {
    fn hello(&self) -> Value {
        json!({"id": 1, "method": "initialize", "params": {"clientInfo": {"name": "noevia", "title": "noevia", "version": "1"}}})
    }
    fn on(&mut self, m: &Value) -> codex_turn::Step {
        let mut step = codex_turn::Step::default();
        if m["id"] == 1 {
            step.send = vec![
                json!({"method": "initialized"}),
                json!({"id": 2, "method": "model/list", "params": {"limit": 100}}),
            ];
        } else if m["id"] == 2 {
            step.events = vec![m.clone()];
            step.done = true;
        }
        step
    }
    fn failed(&self) -> Value {
        json!({"type": "error"})
    }
    fn alive(&self) -> bool {
        true
    }
    fn silent(&self) -> Value {
        self.failed()
    }
}

/// The names a chat may pick for this codex (cli_runner_proto::models) are the ones the binary lists itself.
#[tokio::test]
#[ignore = "needs the pinned codex (NOEVIA_TEST_CODEX)"]
async fn the_pinned_codex_lists_the_models_the_server_offers() {
    let r = run_with(&pinned(), Vec::new(), None, |_, _| {}, |_| ListModels).await;
    let said: Vec<(String, String)> = r.events[0]["result"]["data"]
        .as_array()
        .unwrap_or_else(|| panic!("{:?}", r.events))
        .iter()
        .map(|m| {
            let text = |k: &str| m[k].as_str().unwrap().to_owned();
            (text("model"), text("displayName"))
        })
        .collect();
    let version = Some(cli_runner_proto::models::CODEX_VERSION);
    let ours: Vec<(String, String)> =
        cli_runner_proto::models::documented(cli_runner_proto::Cli::Codex, version)
            .unwrap()
            .into_iter()
            .map(|m| (m.id, m.name))
            .collect();
    assert_eq!(said, ours);
}

/// The features a turn leaves on, as recorded for 0.180.0 (codex-rs/features/src/lib.rs at the tag). One that is not here
/// is new since then: read what it does, then add it here or to the switches a turn turns off (codex_turn.rs).
const LEFT_ON: [&str; 66] = [
    "analytics_plan_history",
    "api_key_cyber_access_programs",
    "api_key_model_discovery",
    "auth_elicitation",
    "bedrock_setup_wizard",
    "browser_annotation_api",
    "cli_daybreak",
    "code_mode_host_output_truncation",
    "code_mode_interrupt",
    "collaboration_modes",
    "command_sessions_world_state",
    "compaction_image_budget",
    "concurrent_reasoning_summaries",
    "content_item_kinds",
    "defer_async_user_messaging",
    "defer_goal_tools",
    "deferred_tool_world_state",
    "enable_request_compression",
    "fast_mode",
    "gateway_setup_wizard",
    "gcp_setup_wizard",
    "guardian_approval",
    "guardian_include_additional_context",
    "guardian_reuse_parent_compaction",
    "hide_model_catalog_in_context",
    "in_app_chat",
    "in_app_dictation",
    "in_app_updates",
    "in_app_voice",
    "incremental_exec_tools",
    "incremental_tools",
    "incremental_tools_legacy",
    "instant_interrupt",
    "item_ids",
    "mcp_connection_sharing",
    "mcp_lazy_stdio_startup",
    "mcp_oauth_refresh_coordination",
    "mcp_shared_repl_cwd",
    "mentions_v2",
    "model_catalog_in_context",
    "model_catalog_lookup",
    "omit_skill_descriptions",
    "pets",
    "pets_creation",
    "prediction_preserve_parent_tools",
    "realtime_conversation",
    "reasoning_effort_override",
    "resize_all_images",
    "retain_client_tool_outputs",
    "sqlite",
    "steer",
    "system_proxy_fallback",
    "terminal_resize_reflow",
    "tool_call_mcp_elicitation",
    "tool_search_always_defer_mcp_tools",
    "tui_app_server",
    "tui_extensions_statusline",
    "tui_multi_backend",
    "tui_workspace",
    "ultrafast_mode",
    "unbounded_connection_retries",
    "unified_exec_tty",
    "unified_image_budget",
    "untrusted_as_tool_output",
    "worktrees",
    "write_stdin_approval",
];

/// Also turned off by a turn, but codex heeds only a managed policy file for these two (0.180.0: `FeaturesToml::entries`,
/// managed_features.rs). `unified_exec` is how the shell tool runs, and there is none without `shell_tool`
/// (spec_plan.rs `add_shell_tools`); `daemon_updates` is about the background daemon, which a turn does not start.
const POLICY_ONLY: [&str; 2] = ["daemon_updates", "unified_exec"];

/// codex's own list of its features, with the switches of a turn: nothing is on that is not recorded.
#[test]
#[ignore = "needs the pinned codex (NOEVIA_TEST_CODEX)"]
fn the_pinned_codex_has_nothing_new_switched_on() {
    let t = tempfile::tempdir().unwrap();
    let args = codex_turn::args(t.path());
    let off: Vec<&String> = args
        .windows(2)
        .filter(|w| w[0] == "--disable")
        .flatten()
        .collect();
    let out = std::process::Command::new(pinned())
        .args(off)
        .args(["features", "list"])
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", t.path())
        .env("CODEX_HOME", t.path())
        .output()
        .unwrap();
    let said = String::from_utf8(out.stdout).unwrap();
    let on: Vec<&str> = said
        .lines()
        .filter(|l| l.trim_end().ends_with("true"))
        .filter_map(|l| l.split_whitespace().next())
        .collect();
    assert!(on.contains(&"fast_mode"), "not the list: {said}");
    assert!(!on.contains(&"shell_tool") && !on.contains(&"daemon_auto_start"));
    let new: Vec<_> = on
        .iter()
        .filter(|f| !LEFT_ON.contains(f) && !POLICY_ONLY.contains(f))
        .collect();
    assert!(new.is_empty(), "on, and not recorded: {new:?}");
}

/// What the pinned codex makes of the model API's refusals, in the runner's kinds: the plan's limit only where it is named.
#[tokio::test]
#[ignore = "needs the pinned codex (NOEVIA_TEST_CODEX)"]
async fn the_pinned_codex_s_limit_is_told_from_a_passing_refusal() {
    let used_up = "x-codex-primary-used-percent: 100\r\nx-codex-primary-window-minutes: 300\r\nx-codex-primary-reset-at: 4102444800\r\n";
    let limit = json!({"error": {"type": "usage_limit_reached", "message": "SECRET-WORDS", "plan_type": "plus", "resets_at": 4_102_444_800_i64}});
    let plain = json!({"error": {"type": "too_many", "message": "SECRET-WORDS"}});
    let busy = json!({"error": {"code": "server_is_overloaded", "message": "SECRET-WORDS"}});
    for (status, headers, body, kind) in [
        ("429 Too Many Requests", used_up, limit, "usage_limit"),
        ("429 Too Many Requests", "", plain, "turned_down"),
        ("503 Service Unavailable", "", busy, "failed"),
    ] {
        let request = TurnRequest {
            prompt: "say hi".into(),
            ..TurnRequest::default()
        };
        let refuse = Some((status, headers, body.clone()));
        let r = run_with(
            &pinned(),
            Vec::new(),
            refuse,
            |_, _| {},
            |work| codex_turn::Turn::new(request, work),
        )
        .await;
        let end = r.events.last().unwrap();
        assert_eq!(end["kind"], kind, "{status} {body}: {:?}", r.events);
        assert!(!end.to_string().contains("SECRET"), "{end}");
    }
}
