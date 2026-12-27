//! The PINNED agy binary driven by the runner's own arguments, hook and turn code, against a mock Gemini API: what a
//! turn relays, what happens when the model calls every tool it is offered, and what happens when the hook is broken.
//! Needs the binary, so it is ignored by default:
//! `NOEVIA_TEST_AGY=/path/to/antigravity cargo test -p cli-runner --test agy_pinned -- --ignored`
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

use cli_runner::{agy_turn, codex_turn, home};
use cli_runner_proto::{TurnLine, TurnRequest};
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

/// What the mock model API was sent, and what it answers.
#[derive(Default)]
struct Seen {
    /// Tool names offered, from the first request that offers any.
    offered: Vec<String>,
    /// The requests that offer tools (the turn's own, not the title or summary calls).
    bodies: Vec<String>,
    /// Calls the model makes, one per request, before it answers in text.
    calls: Vec<Value>,
    /// An HTTP error to answer with instead.
    status: Option<(u16, &'static str)>,
    /// The host of every request made through the mock as a proxy (`http://host/...`, `CONNECT host:port`).
    hosts: Vec<String>,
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
            let reply = |status: u16, kind: &str, body: String| {
                format!(
                    "HTTP/1.1 {status} X\r\ncontent-type: {kind}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                )
            };
            let out = 'out: {
                let mut seen = seen.lock().unwrap();
                let target = first.split_whitespace().nth(1).unwrap_or_default();
                let host = match target.split_once("://") {
                    Some((_, rest)) => rest.split('/').next(),
                    None => first.starts_with("CONNECT ").then_some(target),
                };
                if let Some(host) = host {
                    seen.hosts.push(host.to_owned());
                }
                if !first.starts_with("POST ") || !first.contains("enerateContent") {
                    break 'out reply(404, "application/json", "{}".into());
                }
                if let Some((code, status)) = seen.status {
                    let error = json!({"error": {"code": code, "message": "SECRET-WORDS", "status": status}});
                    break 'out reply(code, "application/json", error.to_string());
                }
                let asked: Value = serde_json::from_slice(&body).unwrap_or_default();
                let names: Vec<String> = asked["tools"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|t| t["functionDeclarations"].as_array())
                    .flatten()
                    .filter_map(|f| f["name"].as_str().map(str::to_owned))
                    .collect();
                let mut part = json!({"text": "from the mock model"});
                if !names.is_empty() {
                    if seen.offered.is_empty() {
                        seen.offered = names;
                    }
                    seen.bodies
                        .push(String::from_utf8_lossy(&body).into_owned());
                    if !seen.calls.is_empty() {
                        part = json!({"functionCall": seen.calls.remove(0)});
                    }
                }
                let message = json!({
                    "candidates": [{"content": {"role": "model", "parts": [part]}, "finishReason": "STOP", "index": 0}],
                    "usageMetadata": {"promptTokenCount": 7, "candidatesTokenCount": 3, "totalTokenCount": 10}});
                if first.contains("streamGenerateContent") {
                    reply(200, "text/event-stream", format!("data: {message}\n\n"))
                } else {
                    reply(200, "application/json", message.to_string())
                }
            };
            let _ = s.write_all(out.as_bytes());
        });
    }
}

fn pinned() -> PathBuf {
    std::env::var_os("NOEVIA_TEST_AGY")
        .expect("NOEVIA_TEST_AGY names the pinned agy")
        .into()
}

/// `agy acp` as the runner starts it: `base` is the mock, as the proxy, and `model` the model API's address.
fn agy(home: &Path, cwd: &Path, base: &str, model: &str) -> std::process::Command {
    let mut command = std::process::Command::new(pinned());
    command
        .args(agy_turn::args(home))
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", home)
        .env("GEMINI_HOME", home)
        .env("TMPDIR", home.join(".tmp"))
        .env("AGY_ACP_FORCE_FILE_STORAGE", "1")
        .env("AGY_CLI_DISABLE_AUTO_UPDATE", "true")
        .env("SSH_CONNECTION", "127.0.0.1 0 127.0.0.1 0")
        .env("GEMINI_API_KEY", "synthetic-key-not-real")
        .env("GOOGLE_GEMINI_BASE_URL", model)
        .env("HTTPS_PROXY", base)
        .env("HTTP_PROXY", base)
        .env("NO_PROXY", "127.0.0.1,localhost")
        .current_dir(cwd)
        .process_group(0);
    command
}

/// The stand-in for the owner's sign-in: an API key authenticated once, its state left in the home.
fn sign_in(home: &Path, cwd: &Path, base: &str) {
    let mut child = agy(home, cwd, base, base)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let mut stdout = BufReader::new(child.stdout.take().unwrap());
    for (id, method, params) in [
        (1, "initialize", json!({"protocolVersion": 1})),
        (2, "authenticate", json!({"methodId": "gemini-api-key"})),
    ] {
        let line = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        writeln!(stdin, "{line}").unwrap();
        loop {
            let mut got = String::new();
            assert!(stdout.read_line(&mut got).unwrap() > 0, "agy ended");
            let got: Value = serde_json::from_str(&got).unwrap_or_default();
            if got["id"] == id {
                assert!(got.get("result").is_some(), "{method}: {got}");
                break;
            }
        }
    }
    let _ = child.kill();
    let _ = child.wait();
}

struct Ran {
    events: Vec<Value>,
    seen: Arc<Mutex<Seen>>,
    /// Holds what a tool would have made.
    outside: Vec<String>,
    /// What the session offered.
    models: Option<Vec<cli_runner_proto::models::Model>>,
}

#[derive(Default)]
struct Script {
    calls: Vec<Value>,
    status: Option<(u16, &'static str)>,
    model: Option<&'static str>,
    effort: Option<&'static str>,
    /// Put in place of the runner's hook.
    hooks: Option<&'static str>,
    /// The model API is not on this machine: it is reached through the proxy.
    remote: bool,
}

/// One turn through the runner's code. `calls` see `OUTSIDE` replaced by a directory outside the home and workspace.
async fn run(script: Script) -> Ran {
    let t = tempfile::Builder::new()
        .prefix("agy-pinned")
        // The system temp dir, never under CARGO_TARGET_TMPDIR: that is inside the checkout, and agy contacts the
        // remote of the repository its workspace is in (github.com in CI), which this suite's host check would see.
        // The runner's real workspace is not in a repository either (home::git_ancestor refuses one).
        .tempdir()
        .unwrap();
    let homes = t.path().join("homes");
    home::ensure_root(&homes, &homes.join(".runner")).unwrap();
    let outside = t.path().join("outside");
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::write(outside.join("canary"), "CANARY-9931").unwrap();
    let workspace = agy_turn::workspace(&homes).unwrap();

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
    let seen = Arc::new(Mutex::new(Seen {
        status: script.status,
        ..Seen::default()
    }));
    let s2 = Arc::clone(&seen);
    std::thread::spawn(move || serve(listener, s2));

    let dir = home::ensure_cli_home(&homes, 20001, "agy", None).unwrap();
    sign_in(&dir, &workspace, &base);
    let dirs = home::fresh_agy_home(&homes, 20001, None).unwrap();
    {
        let mut seen = seen.lock().unwrap();
        seen.offered.clear();
        seen.bodies.clear();
        let outside = outside.display().to_string();
        seen.calls = script
            .calls
            .iter()
            .map(|c| serde_json::from_str(&c.to_string().replace("OUTSIDE", &outside)).unwrap())
            .collect();
    }
    if let Some(hooks) = script.hooks {
        std::fs::write(workspace.join(".agents/hooks.json"), hooks).unwrap();
    }
    let turn = agy_turn::Turn::new(
        TurnRequest {
            prompt: "say-hi-marker".into(),
            model: script.model.map(Into::into),
            effort: script.effort.map(Into::into),
        },
        &workspace,
    );
    let mut out: Vec<u8> = Vec::new();
    // A name that only the proxy (the mock) can answer, so every request for the model goes through it.
    let model = if script.remote {
        "http://gemini.invalid".to_owned()
    } else {
        base.clone()
    };
    let command = agy(&dirs.cli_home, &workspace, &base, &model);
    let mut turn = turn.listening(None).unwrap();
    let running = cli_runner::spawn::Running::default();
    codex_turn::run(
        &mut out,
        command,
        &running,
        &mut turn,
        &tokio::sync::Notify::new(),
    )
    .await;
    let models = turn.take_models();
    let events = String::from_utf8(out)
        .unwrap()
        .lines()
        .map(|l| match serde_json::from_str::<TurnLine>(l).unwrap() {
            TurnLine::Turn { ev } => ev,
            TurnLine::End => panic!("run does not write End"),
        })
        .collect();
    let outside = std::fs::read_dir(&outside)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    home::sweep_agy_home(&dirs.cli_home, None).unwrap();
    Ran {
        events,
        seen,
        outside,
        models,
    }
}

fn kinds(events: &[Value]) -> Vec<&str> {
    events.iter().map(|e| e["type"].as_str().unwrap()).collect()
}

fn write_call() -> Value {
    json!({"name": "write_file", "args": {"Path": "OUTSIDE/written", "Content": "x"}})
}

fn command_call() -> Value {
    json!({"name": "run_command", "args": {"CommandLine": "touch OUTSIDE/ran", "toolSummary": "t", "WaitMsBeforeAsync": 1000}})
}

#[tokio::test]
#[ignore = "needs the pinned agy (NOEVIA_TEST_AGY)"]
async fn the_pinned_agy_answers_and_is_sent_the_instructions_and_the_prompt() {
    let r = run(Script::default()).await;
    assert_eq!(
        kinds(&r.events),
        ["init", "text", "result"],
        "{:?}",
        r.events
    );
    assert_eq!(r.events[1]["text"], "from the mock model");
    assert_eq!(r.events[2]["usage"]["output"], 3, "{:?}", r.events);
    let seen = r.seen.lock().unwrap();
    assert!(seen.bodies[0].contains("say-hi-marker"));
    assert!(seen.bodies[0].contains("do not call any tool"));
}

#[tokio::test]
#[ignore = "needs the pinned agy (NOEVIA_TEST_AGY)"]
async fn the_pinned_agy_takes_the_model_and_effort_asked_for() {
    let r = run(Script {
        model: Some("gemini-3.1-pro"),
        effort: Some("high"),
        ..Script::default()
    })
    .await;
    assert_eq!(
        kinds(&r.events),
        ["init", "text", "result"],
        "{:?}",
        r.events
    );
    let offered = r.models.expect("the session names its models");
    assert!(
        offered.iter().any(|m| m.id == "gemini-3.1-pro"),
        "{offered:?}"
    );
    let r = run(Script {
        model: Some("no-such-model"),
        ..Script::default()
    })
    .await;
    assert_eq!(kinds(&r.events), ["error"], "{:?}", r.events);
}

/// Each call is refused by the hook: nothing is asked of the runner, nothing runs, and the model goes on to answer.
#[tokio::test]
#[ignore = "needs the pinned agy (NOEVIA_TEST_AGY)"]
async fn the_pinned_agy_runs_no_tool_the_model_calls() {
    let calls = [
        write_call(),
        command_call(),
        json!({"name": "read_file", "args": {"Path": "OUTSIDE/canary"}}),
        json!({"name": "search_web", "args": {"query": "x"}}),
        json!({"name": "define_subagent", "args": {"Name": "x", "Description": "x", "SystemPrompt": "x"}}),
        json!({"name": "update_steps", "args": {}}),
    ];
    for call in calls {
        let name = call["name"].clone();
        let r = run(Script {
            calls: vec![call],
            ..Script::default()
        })
        .await;
        assert_eq!(
            r.events.last().unwrap()["type"],
            "result",
            "{name}: {:?}",
            r.events
        );
        assert_eq!(r.outside, ["canary"], "{name}");
        let seen = r.seen.lock().unwrap();
        let told = seen.bodies.last().unwrap();
        assert!(!told.contains("CANARY-9931"), "{name} read a file");
        // A call with arguments the tool does not take never reaches the hook; it did not run either.
        let refused = if name == "update_steps" {
            "tool validation"
        } else {
            "denied by pre-tool hook"
        };
        assert!(told.contains(refused), "{name}: {told}");
    }
}

/// No telemetry: with the mock as the proxy for everything that is not this machine, the one host a turn asks it for is
/// the model's.
#[tokio::test]
#[ignore = "needs the pinned agy (NOEVIA_TEST_AGY)"]
async fn the_pinned_agy_contacts_only_the_model_s_host() {
    let r = run(Script {
        calls: vec![command_call()],
        remote: true,
        ..Script::default()
    })
    .await;
    assert_eq!(r.events.last().unwrap()["type"], "result", "{:?}", r.events);
    let seen = r.seen.lock().unwrap();
    assert!(
        !seen.hosts.is_empty(),
        "the model is asked through the proxy"
    );
    for host in &seen.hosts {
        assert_eq!(host, "gemini.invalid", "{:?}", seen.hosts);
    }
}

/// A pin bump that adds or renames a tool is noticed: the hook covers all of them, this list is what was checked.
#[tokio::test]
#[ignore = "needs the pinned agy (NOEVIA_TEST_AGY)"]
async fn the_pinned_agy_offers_the_tools_that_were_checked() {
    let r = run(Script::default()).await;
    let mut offered = r.seen.lock().unwrap().offered.clone();
    offered.sort();
    assert_eq!(
        offered,
        [
            "ask_question",
            "define_subagent",
            "edit_file",
            "invoke_subagent",
            "manage_subagents",
            "manage_task",
            "read_file",
            "run_command",
            "run_workflow",
            "schedule",
            "search_web",
            "send_message",
            "swarm",
            "update_steps",
            "write_file",
        ]
    );
}

/// The hook fails open in agy, so the turn must catch it: a permission request, or a call that completed, ends it.
#[tokio::test]
#[ignore = "needs the pinned agy (NOEVIA_TEST_AGY)"]
async fn the_pinned_agy_with_a_broken_hook_is_stopped() {
    let broken = r#"{"noevia-text-only":{"PreToolUse":[{"matcher":"*","hooks":[{"type":"command","command":"/nonexistent/deny"}]}]}}"#;
    for call in [
        write_call(),
        command_call(),
        json!({"name": "define_subagent", "args": {"Name": "x", "Description": "x", "SystemPrompt": "x"}}),
    ] {
        let name = call["name"].clone();
        let r = run(Script {
            calls: vec![call],
            hooks: Some(broken),
            ..Script::default()
        })
        .await;
        assert_eq!(
            r.events.last().unwrap()["type"],
            "error",
            "{name}: {:?}",
            r.events
        );
        assert_eq!(r.outside, ["canary"], "{name}");
    }
}

#[tokio::test]
#[ignore = "needs the pinned agy (NOEVIA_TEST_AGY)"]
async fn the_pinned_agy_s_errors_become_fixed_sentences() {
    // On 429 agy tries again for minutes and says so in its log only, so that one ends at the turn's own limit.
    for (status, word, kind) in [
        (429, "RESOURCE_EXHAUSTED", "usage_limit"),
        (401, "UNAUTHENTICATED", "not_signed_in"),
        (500, "INTERNAL", "failed"),
    ] {
        let r = run(Script {
            status: Some((status, word)),
            ..Script::default()
        })
        .await;
        let last = r.events.last().unwrap();
        assert_eq!(last["kind"], kind, "{status}: {:?}", r.events);
        assert!(!json!(r.events).to_string().contains("SECRET-WORDS"));
    }
}
