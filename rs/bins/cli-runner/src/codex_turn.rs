//! Slice 3b: owner-started Codex turns, text only. The pinned `codex app-server` already speaks JSON-RPC on its stdio,
//! so the runner drives it itself (no sidecar): one process per turn, under the account's uid, its own egress grant
//! and `CODEX_HOME`, then killed.
//!
//! Text only is enforced several ways, none of which relies on the model behaving:
//! - every tool-bearing feature is off, the sandbox is read-only and approvals are `never` ([`args`]), so a call the
//!   model makes anyway is answered "unsupported call" or rejected (checked against the pinned build, see the
//!   `the_pinned_codex_stays_text_only` test);
//! - the home holds only the sign-in while a turn starts (`home::sweep_codex_home`): `app-server` has no switch to
//!   ignore `config.toml`, and an MCP server named there would be started;
//! - an item that means something ran ([`FORBIDDEN_ITEMS`]) or an MCP server coming up stops the turn;
//! - every request the server makes of the runner (approvals, tool calls, token refresh) is refused.
//!
//! Nothing codex says on stderr is read, and its error text is never passed on (fixed sentences). Each turn is fresh:
//! the thread is ephemeral, and the home is swept again afterwards.

use crate::{sidecar, spawn};
use cli_runner_proto::{TurnLine, TurnRequest};
use serde_json::{json, Value};
use std::collections::HashSet;
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;
use tokio::io::{AsyncBufRead, AsyncWriteExt, BufReader};
use tokio::sync::Notify;
use tokio::time::Instant;

/// The longest a turn may take.
const TURN_TIMEOUT: Duration = Duration::from_secs(15 * 60);
/// The longest codex may say nothing at all.
const QUIET_TIMEOUT: Duration = Duration::from_secs(5 * 60);
/// Retries in a row (with nothing answered between them) before the turn is given up.
const MAX_RETRIES: u32 = 12;
/// The longest line read from codex (the last one repeats the whole answer).
const MAX_CODEX_LINE: usize = 4 * 1024 * 1024;
/// The longest answer relayed, bytes.
pub(crate) const MAX_ANSWER: usize = 1024 * 1024;
/// A relayed text event's largest piece, bytes (escaped as JSON it still fits the relay's line).
const PIECE: usize = 8 * 1024;

/// Features of the pinned build that offer a tool, run a program, or reach something other than the model.
const DISABLED: [&str; 27] = [
    "shell_tool",
    "unified_exec",
    "shell_snapshot",
    "apps",
    "plugins",
    "remote_plugin",
    "plugin_sharing",
    "hooks",
    "goals",
    "multi_agent",
    "browser_use",
    "browser_use_external",
    "browser_use_full_cdp_access",
    "in_app_browser",
    "computer_use",
    "image_generation",
    "view_image",
    "sleep_tool",
    "tool_suggest",
    "skill_mcp_dependency_install",
    "workspace_dependencies",
    "code_mode_host",
    "in_app_local_automation",
    "daemon_auto_start",
    "daemon_updates",
    // On by default since 0.180.0: feature switches fetched from OpenAI's servers (they could turn on what is off here,
    // and a signed-out codex asks ab.chatgpt.com for them), and reading other agents' memory files.
    "statsig_gates",
    "external_agent_memory_import",
];

/// Settings on top of `CODEX_FLAGS` (which every codex command gets).
const SETTINGS: [&str; 16] = [
    "approval_policy=\"never\"",
    "sandbox_mode=\"read-only\"",
    "web_search=\"disabled\"",
    "agents.enabled=false",
    "otel.exporter=\"none\"",
    "otel.metrics_exporter=\"none\"",
    "otel.trace_exporter=\"none\"",
    "history.persistence=\"none\"",
    "project_doc_max_bytes=0",
    "shell_environment_policy.inherit=\"none\"",
    "skills.include_instructions=false",
    "skills.bundled.enabled=false",
    "include_permissions_instructions=false",
    "include_environment_context=false",
    "include_apps_instructions=false",
    "include_collaboration_mode_instructions=false",
];

/// Thread items that mean codex ran or fetched something. None can happen with [`args`]; if one does, the turn stops.
pub const FORBIDDEN_ITEMS: [&str; 7] = [
    "commandExecution",
    "mcpToolCall",
    "dynamicToolCall",
    "collabAgentToolCall",
    "webSearch",
    "imageView",
    "imageGeneration",
];

const INSTRUCTIONS: &str =
    "You are answering one chat message. You have no tools, files or workspace in this \
conversation: answer in text only.";

/// The arguments of the app-server for one turn. `scratch` holds its database and logs; the next sweep removes it.
pub fn args(scratch: &Path) -> Vec<String> {
    let mut out: Vec<String> = ["app-server", "--stdio", "--strict-config"]
        .map(str::to_owned)
        .into();
    for feature in DISABLED {
        out.extend(["--disable".to_owned(), feature.to_owned()]);
    }
    out.extend(crate::CODEX_FLAGS.map(str::to_owned));
    let dir = scratch.display().to_string();
    for setting in SETTINGS
        .iter()
        .map(|s| (*s).to_owned())
        .chain([format!("sqlite_home={dir:?}"), format!("log_dir={dir:?}")])
    {
        out.extend(["-c".to_owned(), setting]);
    }
    out
}

/// One turn's protocol, apart from the process it runs over (codex's here, agy's in agy_turn.rs).
pub trait Conversation {
    /// The first message to send.
    fn hello(&self) -> Value;
    /// Takes one message from the program.
    fn on(&mut self, m: &Value) -> Step;
    /// The one event for a turn that did not work.
    fn failed(&self) -> Value;
    /// While it waits for something that must be quick: how long that may take, and the event if it takes longer.
    fn hurry(&self) -> Option<(Duration, Value)> {
        None
    }
}

/// Lent to [`run`], so that what the turn learned can be read afterwards.
impl<T: Conversation> Conversation for &mut T {
    fn hello(&self) -> Value {
        (**self).hello()
    }
    fn on(&mut self, m: &Value) -> Step {
        (**self).on(m)
    }
    fn failed(&self) -> Value {
        (**self).failed()
    }
    fn hurry(&self) -> Option<(Duration, Value)> {
        (**self).hurry()
    }
}

/// What one line from codex means: messages to send back, events to relay, and whether the turn is over.
#[derive(Default, Debug)]
pub struct Step {
    pub send: Vec<Value>,
    pub events: Vec<Value>,
    pub done: bool,
}

/// The state of one turn's conversation with the app-server. No process or socket here.
pub struct Turn {
    request: TurnRequest,
    cwd: String,
    thread: String,
    streamed: HashSet<String>,
    item: Option<String>,
    written: usize,
    usage: [u64; 2],
    cached: u64,
    retries: u32,
    resets_at: Option<i64>,
}

fn error(kind: &str, message: &str) -> Value {
    json!({"type": "error", "kind": kind, "message": message})
}

/// The one sentence for a turn that did not work.
pub fn failed() -> Value {
    error("failed", "The Codex turn failed.")
}

/// The one sentence for an account that is not signed in.
pub fn not_signed_in() -> Value {
    error(
        "not_signed_in",
        "ChatGPT is not signed in. Sign in again from Settings.",
    )
}

/// The text of `text` in pieces of at most [`PIECE`] bytes, cut between characters.
pub(crate) fn pieces(text: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut rest = text;
    while rest.len() > PIECE {
        let mut cut = PIECE;
        while !rest.is_char_boundary(cut) {
            cut -= 1;
        }
        let (head, tail) = rest.split_at(cut);
        out.push(head);
        rest = tail;
    }
    if !rest.is_empty() {
        out.push(rest);
    }
    out
}

impl Turn {
    pub fn new(request: TurnRequest, cwd: &Path) -> Turn {
        Turn {
            request,
            cwd: cwd.display().to_string(),
            thread: String::new(),
            streamed: HashSet::new(),
            item: None,
            written: 0,
            usage: [0, 0],
            cached: 0,
            retries: 0,
            resets_at: None,
        }
    }

    fn text(&mut self, item: &str, delta: &str, step: &mut Step) {
        if delta.is_empty() {
            return;
        }
        // A second message of the same answer starts on its own paragraph.
        let gap = self.written > 0 && self.item.as_deref() != Some(item);
        self.item = Some(item.to_owned());
        let text = if gap {
            format!("\n\n{delta}")
        } else {
            delta.to_owned()
        };
        self.written = self.written.saturating_add(text.len());
        if self.written > MAX_ANSWER {
            step.events.push(failed());
            step.done = true;
            return;
        }
        for p in pieces(&text) {
            step.events.push(json!({"type": "text", "text": p}));
        }
    }

    fn stop_tool(step: &mut Step) {
        step.events.push(error(
            "failed",
            "Codex tried to use a tool, so the turn was stopped.",
        ));
        step.done = true;
    }

    /// A fixed event for codex's error object (its `codexErrorInfo`; the message is never passed on).
    fn classify(&self, e: &Value) -> Value {
        let info = e.get("codexErrorInfo").unwrap_or(&Value::Null);
        let name = info.as_str().unwrap_or_default();
        let status = info
            .as_object()
            .and_then(|o| o.values().next())
            .and_then(|v| v.get("httpStatusCode"))
            .and_then(Value::as_u64);
        if name.ends_with("LimitExceeded") || name == "sessionBudgetExceeded" || status == Some(429)
        {
            let mut ev = error(
                "usage_limit",
                "The subscription's usage limit is reached. Pick another provider until it resets.",
            );
            if let (Some(at), Some(o)) = (self.resets_at, ev.as_object_mut()) {
                o.insert("resetsAt".to_owned(), at.into());
            }
            ev
        } else if name == "unauthorized" || status == Some(401) {
            not_signed_in()
        } else {
            failed()
        }
    }

    /// Takes one message from codex.
    fn take(&mut self, m: &Value) -> Step {
        let mut step = Step::default();
        let method = m.get("method").and_then(Value::as_str);
        let id = m.get("id");
        match (method, id) {
            // A request of ours would be an approval, a tool call or a token: none is given.
            (Some(_), Some(id)) => step.send.push(
                json!({"id": id, "error": {"code": -32601, "message": "not available here"}}),
            ),
            (None, Some(id)) => self.answer(id.as_u64(), m, &mut step),
            (Some(method), None) => {
                self.notice(method, m.get("params").unwrap_or(&Value::Null), &mut step)
            }
            (None, None) => {}
        }
        step
    }

    fn answer(&mut self, id: Option<u64>, m: &Value, step: &mut Step) {
        let Some(result) = m.get("result") else {
            step.events.push(failed());
            step.done = true;
            return;
        };
        match id {
            Some(1) => {
                step.send.push(json!({"method": "initialized"}));
                let mut params = json!({
                    "cwd": self.cwd,
                    "ephemeral": true,
                    "sandbox": "read-only",
                    "approvalPolicy": "never",
                    "developerInstructions": INSTRUCTIONS,
                });
                if let (Some(model), Some(p)) = (&self.request.model, params.as_object_mut()) {
                    p.insert("model".to_owned(), model.clone().into());
                }
                step.send
                    .push(json!({"id": 2, "method": "thread/start", "params": params}));
            }
            Some(2) => {
                let thread = result
                    .pointer("/thread/id")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                if thread.is_empty() {
                    step.events.push(failed());
                    step.done = true;
                    return;
                }
                self.thread = thread.to_owned();
                step.events
                    .push(json!({"type": "init", "model": result.get("model")}));
                let mut params = json!({
                    "threadId": self.thread,
                    "input": [{"type": "text", "text": self.request.prompt}],
                });
                if let (Some(effort), Some(p)) = (&self.request.effort, params.as_object_mut()) {
                    p.insert("effort".to_owned(), effort.clone().into());
                }
                step.send
                    .push(json!({"id": 3, "method": "turn/start", "params": params}));
            }
            _ => {}
        }
    }

    fn notice(&mut self, method: &str, p: &Value, step: &mut Step) {
        let str_at = |ptr: &str| p.pointer(ptr).and_then(Value::as_str).unwrap_or_default();
        let num_at = |ptr: &str| p.pointer(ptr).and_then(Value::as_u64).unwrap_or_default();
        match method {
            "item/agentMessage/delta" => {
                self.retries = 0;
                let item = str_at("/itemId").to_owned();
                self.text(&item, str_at("/delta"), step);
                self.streamed.insert(item);
            }
            "item/started" | "item/completed" => {
                let kind = str_at("/item/type");
                if FORBIDDEN_ITEMS.contains(&kind) {
                    Self::stop_tool(step);
                } else if method == "item/completed" && kind == "agentMessage" {
                    // A message that came whole, without pieces.
                    let item = str_at("/item/id").to_owned();
                    if !self.streamed.contains(&item) {
                        self.text(&item, str_at("/item/text"), step);
                    }
                }
            }
            "mcpServer/startupStatus/updated" => Self::stop_tool(step),
            "thread/tokenUsage/updated" => {
                self.usage = [
                    num_at("/tokenUsage/total/inputTokens"),
                    num_at("/tokenUsage/total/outputTokens"),
                ];
                self.cached = num_at("/tokenUsage/total/cachedInputTokens");
            }
            "account/rateLimits/updated" => {
                for window in ["primary", "secondary"] {
                    let used = p
                        .pointer(&format!("/rateLimits/{window}/usedPercent"))
                        .and_then(Value::as_f64);
                    if used.is_some_and(|u| u >= 100.0) {
                        self.resets_at = p
                            .pointer(&format!("/rateLimits/{window}/resetsAt"))
                            .and_then(Value::as_i64);
                    }
                }
            }
            "error" => {
                if p.get("willRetry").and_then(Value::as_bool) == Some(true) {
                    self.retries += 1;
                    if self.retries > MAX_RETRIES {
                        step.events
                            .push(self.classify(p.get("error").unwrap_or(&Value::Null)));
                        step.done = true;
                    }
                }
            }
            "turn/completed" => {
                step.done = true;
                step.events.push(if str_at("/turn/status") == "completed" {
                    let [input, output] = self.usage;
                    json!({"type": "result", "ok": true, "usage": {
                        "input": input.saturating_sub(self.cached),
                        "output": output,
                        "cacheRead": self.cached,
                        "cacheCreate": 0,
                    }})
                } else {
                    self.classify(p.pointer("/turn/error").unwrap_or(&Value::Null))
                });
            }
            _ => {}
        }
    }
}

impl Conversation for Turn {
    fn hello(&self) -> Value {
        json!({"id": 1, "method": "initialize", "params": {"clientInfo": {"name": "noevia", "title": "noevia", "version": "1"}}})
    }

    fn on(&mut self, m: &Value) -> Step {
        self.take(m)
    }

    fn failed(&self) -> Value {
        failed()
    }
}

async fn send(w: &mut (impl AsyncWriteExt + Unpin), v: &Value) -> bool {
    crate::write_line(w, v).await
}

/// The conversation, until the turn ends or the caller goes away.
async fn drive(
    out: &mut (impl AsyncWriteExt + Unpin),
    stdin: &mut (impl AsyncWriteExt + Unpin),
    stdout: &mut (impl AsyncBufRead + Unpin),
    mut turn: impl Conversation,
) {
    let fail = TurnLine::Turn { ev: turn.failed() };
    if !send(stdin, &turn.hello()).await {
        crate::write_line(out, &fail).await;
        return;
    }
    // Set while the conversation is in a hurry, from when it began to be.
    let mut due: Option<Instant> = None;
    loop {
        let (quick, late) = turn.hurry().unzip();
        due = quick.map(|d| due.unwrap_or_else(|| Instant::now() + d));
        let quiet = Instant::now() + QUIET_TIMEOUT;
        let line = tokio::time::timeout_at(
            due.map_or(quiet, |d| d.min(quiet)),
            sidecar::next_line_max(stdout, MAX_CODEX_LINE),
        )
        .await;
        let Ok(Ok(Some(line))) = line else {
            match late {
                Some(ev) if line.is_err() => {
                    crate::write_line(out, &TurnLine::Turn { ev }).await;
                }
                _ => {
                    crate::write_line(out, &fail).await;
                }
            }
            return;
        };
        let Ok(message) = serde_json::from_slice::<Value>(&line) else {
            continue;
        };
        let step = turn.on(&message);
        for m in &step.send {
            if !send(stdin, m).await {
                crate::write_line(out, &fail).await;
                return;
            }
        }
        for ev in step.events {
            if !crate::write_line(out, &TurnLine::Turn { ev }).await {
                return;
            }
        }
        if step.done {
            return;
        }
    }
}

/// Runs one turn: starts `command` (codex's app-server, or `agy acp`), relays its events to `out`, and leaves no process behind,
/// however it ends (done, cancelled, timed out, the caller gone).
pub async fn run(
    out: &mut (impl AsyncWriteExt + Unpin),
    mut command: std::process::Command,
    turn: impl Conversation,
    cancel: &Notify,
) {
    let failed = turn.failed();
    command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let child = tokio::process::Command::from(command)
        .kill_on_drop(true)
        .spawn();
    let Ok(mut child) = child else {
        crate::write_line(out, &TurnLine::Turn { ev: failed }).await;
        return;
    };
    let pid = child.id();
    if let (Some(mut stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) {
        let mut stdout = BufReader::new(stdout);
        let timed_out = tokio::select! {
            r = tokio::time::timeout(TURN_TIMEOUT, drive(out, &mut stdin, &mut stdout, turn)) => r.is_err(),
            () = cancel.notified() => false,
        };
        if timed_out {
            crate::write_line(out, &TurnLine::Turn { ev: failed }).await;
        }
    }
    if let Some(pid) = pid {
        spawn::kill_group(pid);
    }
    let _ = child.wait().await;
    if let Some(pid) = pid {
        spawn::kill_leftovers(pid);
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;

    fn turn() -> Turn {
        Turn::new(
            TurnRequest {
                prompt: "hi".into(),
                ..TurnRequest::default()
            },
            Path::new("/h/work"),
        )
    }

    fn note(method: &str, params: Value) -> Value {
        json!({"method": method, "params": params})
    }

    #[test]
    fn the_handshake_starts_an_ephemeral_read_only_thread_that_never_asks() {
        let mut t = turn();
        let s = t.on(&json!({"id": 1, "result": {}}));
        assert_eq!(s.send[0]["method"], "initialized");
        assert_eq!(s.send[1]["method"], "thread/start");
        let p = &s.send[1]["params"];
        assert_eq!(p["ephemeral"], true);
        assert_eq!(p["sandbox"], "read-only");
        assert_eq!(p["approvalPolicy"], "never");
        assert!(p.get("model").is_none());
        let s = t.on(&json!({"id": 2, "result": {"thread": {"id": "t1"}, "model": "m"}}));
        assert_eq!(s.send[0]["method"], "turn/start");
        assert_eq!(s.send[0]["params"]["input"][0]["text"], "hi");
        assert_eq!(s.events[0], json!({"type": "init", "model": "m"}));
    }

    #[test]
    fn text_is_relayed_once_and_the_end_carries_the_counts() {
        let mut t = turn();
        let s = t.on(&note(
            "item/agentMessage/delta",
            json!({"itemId": "a", "delta": "he"}),
        ));
        assert_eq!(s.events, vec![json!({"type": "text", "text": "he"})]);
        let whole = note(
            "item/completed",
            json!({"item": {"type": "agentMessage", "id": "a", "text": "he"}}),
        );
        assert!(t.on(&whole).events.is_empty(), "already streamed");
        let other = note(
            "item/completed",
            json!({"item": {"type": "agentMessage", "id": "b", "text": "llo"}}),
        );
        assert_eq!(t.on(&other).events[0]["text"], "\n\nllo");
        t.on(&note(
            "thread/tokenUsage/updated",
            json!({"tokenUsage": {"total": {"inputTokens": 10, "cachedInputTokens": 4, "outputTokens": 3}}}),
        ));
        let s = t.on(&note(
            "turn/completed",
            json!({"turn": {"status": "completed"}}),
        ));
        assert!(s.done);
        assert_eq!(s.events[0]["usage"]["input"], 6);
        assert_eq!(s.events[0]["usage"]["cacheRead"], 4);
        assert_eq!(s.events[0]["usage"]["output"], 3);
    }

    #[test]
    fn a_long_message_is_cut_into_pieces_between_characters() {
        let long = "é".repeat(PIECE);
        let mut t = turn();
        let s = t.on(&note(
            "item/completed",
            json!({"item": {"type": "agentMessage", "id": "a", "text": long}}),
        ));
        assert!(s.events.len() == 2);
        let joined: String = s
            .events
            .iter()
            .map(|e| e["text"].as_str().unwrap())
            .collect();
        assert_eq!(joined, long);
    }

    #[test]
    fn anything_that_would_run_stops_the_turn_and_codex_is_given_nothing() {
        for kind in FORBIDDEN_ITEMS {
            let s = turn().on(&note("item/started", json!({"item": {"type": kind}})));
            assert!(s.done, "{kind}");
            assert_eq!(s.events[0]["type"], "error");
        }
        assert!(
            turn()
                .on(&note("mcpServer/startupStatus/updated", json!({})))
                .done
        );
        for method in [
            "item/commandExecution/requestApproval",
            "item/fileChange/requestApproval",
            "item/tool/call",
            "account/chatgptAuthTokens/refresh",
        ] {
            let s = turn().on(&json!({"id": 7, "method": method, "params": {}}));
            assert_eq!(s.send.len(), 1);
            assert_eq!(s.send[0]["id"], 7);
            assert!(s.send[0].get("result").is_none(), "{method}");
        }
    }

    #[test]
    fn errors_are_fixed_sentences_without_codex_s_words() {
        let ended = |info: Value| {
            turn()
                .on(&note(
                    "turn/completed",
                    json!({"turn": {"status": "failed", "error": {"message": "SECRET-WORDS", "codexErrorInfo": info}}}),
                ))
                .events[0]
                .clone()
        };
        assert_eq!(ended(json!("usageLimitExceeded"))["kind"], "usage_limit");
        assert_eq!(ended(json!("unauthorized"))["kind"], "not_signed_in");
        assert_eq!(
            ended(json!({"httpConnectionFailed": {"httpStatusCode": 401}}))["kind"],
            "not_signed_in"
        );
        assert_eq!(ended(json!("other"))["kind"], "failed");
        assert!(!ended(json!("other")).to_string().contains("SECRET"));
    }

    #[test]
    fn a_retry_loop_is_given_up() {
        let mut t = turn();
        let retry = note("error", json!({"willRetry": true, "error": {}}));
        for _ in 0..MAX_RETRIES {
            assert!(!t.on(&retry).done);
        }
        assert!(t.on(&retry).done);
    }

    #[test]
    fn the_arguments_lock_codex_to_text() {
        let a = args(Path::new("/h/20001/codex/.tmp"));
        assert_eq!(&a[..3], ["app-server", "--stdio", "--strict-config"]);
        for feature in ["shell_tool", "unified_exec", "apps", "plugins", "hooks"] {
            assert!(
                a.windows(2).any(|w| w == ["--disable", feature]),
                "{feature}"
            );
        }
        for setting in [
            "approval_policy=\"never\"",
            "sandbox_mode=\"read-only\"",
            "web_search=\"disabled\"",
            "agents.enabled=false",
            "forced_login_method=\"chatgpt\"",
            "analytics.enabled=false",
            "otel.metrics_exporter=\"none\"",
            "sqlite_home=\"/h/20001/codex/.tmp\"",
        ] {
            assert!(a.windows(2).any(|w| w == ["-c", setting]), "{setting}");
        }
    }
}
