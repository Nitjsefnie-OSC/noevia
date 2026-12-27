//! Owner-started Gemini turns, text only. The pinned `agy acp` speaks the Agent Client Protocol (JSON-RPC) on its
//! stdio, so the runner drives it as it drives codex (codex_turn.rs): one process per turn, under the account's uid,
//! its own egress grant and home, then killed.
//!
//! agy is an agent: it offers the model tools and has no switch that turns them off. Text only rests on these, none of
//! which relies on the model behaving (checked against the pinned build, `tests/agy_pinned.rs`):
//! - a `PreToolUse` hook that refuses every tool call, in the turn's working directory: the runner's own
//!   ([`workspace`]), which the account can read and not write;
//! - a hook that breaks (no shell, a changed format) lets calls through, so the turn also stops on any sign of that:
//!   a permission request, or a tool call that ends any way but refused by the hook;
//! - the home holds only the sign-in while a turn starts (`home::sweep_agy_home`), and is swept again afterwards;
//! - agy is offered no files, no terminal and no MCP server, and every request it makes is refused;
//! - the egress proxy lets agy reach Google's hosts only.
//!
//! Its error text is never passed on (fixed sentences). When Google's service refuses, agy tries again for minutes without
//! a word over the protocol, so its log goes to the runner ([`Refusals`]), which takes three numbers from it: the
//! tries, the HTTP status, and the wait before the next try.

use crate::codex_turn::{no_answer, pieces, Conversation, Step, FIRST_SIGN, MAX_ANSWER};
use cli_runner_proto::models::Model;
use cli_runner_proto::TurnRequest;
use regex::Regex;
use serde_json::{json, Value};
use std::ffi::OsString;
use std::io::{self, BufRead, Read};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, PoisonError};
use std::time::Duration;
use tokio::time::Instant;

/// `--app-data-dir`: where agy keeps the sign-in under its `--gemini-dir` (the same as sign-in and sign-out use).
const STORE: &str = "antigravity-acp";

/// The whole result the pinned agy reports for a call the hook refused.
const REFUSED: &str = "tool call denied by pre-tool hook: text only";

/// Refused calls before the turn is given up (the model keeps trying).
const MAX_REFUSED: u32 = 8;
/// How long agy may take to a first sign; [`FIRST_SIGN`] from when Google's service began to refuse every try, if that is
/// sooner. It passes a thought on as it comes, but when the service sends none, nothing comes before the answer (seen with the pinned build, at a high level).
const LONG_THOUGHT: Duration = Duration::from_secs(180);
/// How long the end of agy's log is waited for once agy is gone.
const LOG_END: Duration = Duration::from_secs(1);
/// How long `authenticate` may take. It answers at once, unless it waits for a sign-in in a browser there is not.
const AUTHENTICATE_TIMEOUT: Duration = Duration::from_secs(15);

/// The hook: every tool call, refused. Only a shell and its `printf` are needed.
pub const HOOKS: &str = r#"{"noevia-text-only":{"PreToolUse":[{"matcher":"*","hooks":[{"type":"command","command":"printf '{\"decision\":\"deny\",\"reason\":\"text only\"}'"}]}]}}"#;

const INSTRUCTIONS: &str =
    "You are answering one chat message. You have no tools, files or workspace in this \
conversation: do not call any tool, answer in text only.";

/// Request ids.
const INITIALIZE: u64 = 1;
const NEW_SESSION: u64 = 2;
const AUTHENTICATE: u64 = 3;
const NEW_SESSION_SIGNED_IN: u64 = 4;
const SET_OPTION: u64 = 5;
const PROMPT: u64 = 6;

/// The turns' working directory, `<homes>/.agy-workspace`: made (again) before each turn. It belongs to the runner and
/// sits in the homes root, so an account can neither change nor replace it.
pub fn workspace(homes: &Path) -> io::Result<PathBuf> {
    let root = homes.join(".agy-workspace");
    let agents = root.join(".agents");
    std::fs::create_dir_all(&agents)?;
    // Inside a work tree agy contacts the repository's remote before it asks the model anything (home::git_ancestor),
    // so no turn runs there. (The runner already refuses to start with such a homes root; this is the same check at
    // the place the workspace is used, which also sees a `.git` made in or above it since.)
    if let Some(repo) = crate::home::git_ancestor(&root)? {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!(
                "the agy workspace is inside a git work tree ({})",
                repo.display()
            ),
        ));
    }
    let hooks = agents.join("hooks.json");
    // Written beside it and renamed over it, so no agy ever reads half a hook (a broken hook lets the tool run).
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let next = agents.join(format!(
        ".hooks.json.{}",
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::write(&next, HOOKS)?;
    for (path, mode) in [(&root, 0o755), (&agents, 0o755), (&next, 0o644)] {
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))?;
    }
    std::fs::rename(&next, &hooks)?;
    Ok(root)
}

/// The arguments of `agy acp` for one turn.
pub fn args(home: &Path) -> Vec<OsString> {
    vec![
        "acp".into(),
        "--gemini-dir".into(),
        home.as_os_str().to_owned(),
        "--app-data-dir".into(),
        STORE.into(),
        "--disable-telemetry".into(),
        "--include-default-customizations=false".into(),
        // Its own stderr: a pipe to the runner ([`Refusals`]), or nowhere.
        "--log-file".into(),
        "/proc/self/fd/2".into(),
    ]
}

/// How often agy asked Google's service in vain in a turn, the last HTTP status it got, and whether it is still being
/// refused, read from agy's log.
#[derive(Clone, Default)]
pub struct Refusals(Arc<Mutex<Heard>>);

#[derive(Default)]
struct Heard {
    tries: u16,
    last: Option<u16>,
    /// The tries that failed one after the other: since when, and until when the next failure still belongs to them. No
    /// failure by then means that a try got through.
    row: Option<(Instant, Instant)>,
}

/// A try that failed: the HTTP status it got, and how long agy waits before the next.
#[derive(Debug, PartialEq)]
struct FailedTry {
    status: Option<u16>,
    again: Duration,
}

/// How long Google's service may take to refuse a try.
const REFUSAL: Duration = Duration::from_secs(15);

impl Refusals {
    fn heard(&self) -> MutexGuard<'_, Heard> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The last status, if any try got one.
    pub fn last(&self) -> Option<u16> {
        self.heard().last
    }

    /// Since when every try failed; `None` when none did, or one got through since.
    fn refused_since(&self) -> Option<Instant> {
        let (since, until) = self.heard().row?;
        (Instant::now() <= until).then_some(since)
    }

    /// For the runner's log: `None` when no try failed.
    pub fn summary(&self) -> Option<String> {
        let tries = self.heard().tries;
        let status = self
            .last()
            .map_or("no status".to_owned(), |s| format!("HTTP {s}"));
        (tries > 0).then(|| format!("tries in vain: {tries}, last {status}"))
    }

    fn failed(&self, a_try: &FailedTry) {
        let now = Instant::now();
        let since = self.refused_since().unwrap_or(now);
        let mut heard = self.heard();
        heard.tries = heard.tries.saturating_add(1);
        heard.last = a_try.status.or(heard.last);
        heard.row = Some((since, now + a_try.again.min(LONG_THOUGHT) + REFUSAL));
    }

    /// Reads agy's log until it ends. Nothing of it is kept or written anywhere but these numbers.
    pub(crate) fn listen(&self, log: impl io::Read) {
        let mut log = io::BufReader::new(log);
        let mut piece = Vec::new();
        // Only a line's own start says what it is: what follows in a longer one may be anybody's words.
        let mut starts = true;
        loop {
            piece.clear();
            let read = log
                .by_ref()
                .take(MAX_LOG_LINE)
                .read_until(b'\n', &mut piece);
            if !matches!(read, Ok(1..)) {
                return;
            }
            if starts {
                if let Some(a_try) = failed_try(&String::from_utf8_lossy(&piece)) {
                    self.failed(&a_try);
                }
            }
            starts = piece.ends_with(b"\n");
        }
    }
}

/// The longest piece of a log line looked at.
const MAX_LOG_LINE: u64 = 16 * 1024;

/// The whole start of the line the pinned agy logs for a try that failed: severity and day, time, thread, place, number.
static FAILED_TRY: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(concat!(
        r"^[IWEF]\d{4} \d\d:\d\d:\d\d\.\d{6} +\d+ machine_generate\.go:\d+\] ",
        r"Run: attempt \d{1,9} failed \(",
        r"(?:transport error \([^()]*, HTTP (\d{3})\)|Error (\d{3}),)?",
    ))
    .ok()
});

/// A line the pinned agy logs for a try that failed. The HTTP status stands in one of two places, by the way agy is signed
/// in: `... attempt 2 failed (transport error (Unavailable, HTTP 503): ...` or `... attempt 2 failed (Error 503, Message:
/// ...`. No other number in the line counts (a port, the server's own words), and no line that starts another way.
fn failed_try(line: &str) -> Option<FailedTry> {
    let found = FAILED_TRY.as_ref()?.captures(line)?;
    let status = found.get(1).or_else(|| found.get(2));
    Some(FailedTry {
        status: status
            .and_then(|s| s.as_str().parse().ok())
            .filter(|s| (400..600).contains(s)),
        again: line
            .rsplit_once("), retrying in ")
            .and_then(|(_, wait)| go_duration(wait.trim_end()))
            .unwrap_or_default(),
    })
}

/// A wait as Go writes it: `850ms`, `5.850376513s`, `1m2.5s`.
fn go_duration(text: &str) -> Option<Duration> {
    if let Some(ms) = text.strip_suffix("ms") {
        return Duration::try_from_secs_f64(ms.parse::<f64>().ok()? / 1000.0).ok();
    }
    let (minutes, seconds) = text.split_once('m').unwrap_or(("0", text));
    let minutes = f64::from(minutes.parse::<u16>().ok()?);
    let seconds: f64 = seconds.strip_suffix('s')?.parse().ok()?;
    Duration::try_from_secs_f64(minutes * 60.0 + seconds).ok()
}

fn error(kind: &str, message: &str) -> Value {
    json!({"type": "error", "kind": kind, "message": message})
}

fn failed_event() -> Value {
    error("failed", "The Gemini turn failed.")
}

/// The one sentence for an account that is not signed in.
pub fn not_signed_in() -> Value {
    error(
        "not_signed_in",
        "Gemini is not signed in. Sign in again from Settings.",
    )
}

/// agy puts its errors in the answer, marked like this, and ends the turn as if it had worked. What tells them from an
/// answer is the end: it counts no output when no model answered. So a message that starts with the mark waits for it.
const MARK: char = '\u{26a0}';
/// How agy starts the text when the model API failed, maybe after it had answered (and counted) before: known at once.
const REPORTED_ERROR: &str = "\u{26a0} agent executor error";

/// The fixed event for a failure described by `text` (agy's words, never passed on).
fn classify(text: &str) -> Value {
    if text.contains("Error 429") || text.contains("RESOURCE_EXHAUSTED") {
        error(
            "usage_limit",
            "The subscription's usage limit is reached. Pick another provider until it resets.",
        )
    } else if text.contains("Error 401") || text.contains("UNAUTHENTICATED") {
        not_signed_in()
    } else {
        failed_event()
    }
}

/// Whether a call that ended "failed" never ran: the hook refused it, or its arguments were not the tool's. Read from
/// the result alone, since the model writes the arguments, and only as agy words it: a tool that ran writes its own
/// output, which may quote these. A refusal is the whole result; bad arguments are a call's first and only report,
/// never one that was in progress.
fn never_ran(update: &Value) -> bool {
    let first = update.get("sessionUpdate").and_then(Value::as_str) == Some("tool_call");
    let output = update.get("rawOutput").and_then(Value::as_str);
    output.is_some_and(|o| o == REFUSED || (first && o.starts_with("invalid arguments:\n- ")))
}

/// agy's `thought_level` for the request's effort.
fn thought_level(effort: &str) -> &'static str {
    match effort {
        "low" => "low",
        "medium" => "medium",
        _ => "high",
    }
}

fn request(id: u64, method: &str, params: Value) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params})
}

/// The most models kept from a session's answer.
const MAX_MODELS: usize = 50;

/// The models in the session's `model` option, in agy's order: `options` is a list of `{value, name}`, or of groups
/// that each hold one. `None` when it names none (or nothing that can be asked for by name).
fn offered(option: &Value) -> Option<Vec<Model>> {
    let list = |v: &Value| v.get("options").and_then(Value::as_array).cloned();
    let mut models: Vec<Model> = Vec::new();
    for entry in list(option)? {
        for o in list(&entry).unwrap_or_else(|| vec![entry]) {
            let text = |name: &str| o.get(name).and_then(Value::as_str).map(str::to_owned);
            let Some(id) = text("value") else { continue };
            let name = text("name").unwrap_or_else(|| id.clone());
            let model = Model { id, name };
            if model.is_valid() && !models.iter().any(|m| m.id == model.id) {
                models.push(model);
            }
        }
    }
    models.truncate(MAX_MODELS);
    (!models.is_empty()).then_some(models)
}

/// The state of one turn's conversation with agy. No process or socket here.
pub struct Turn {
    request: TurnRequest,
    cwd: String,
    session: String,
    /// Between sending `authenticate` and its answer.
    signing_in: bool,
    model: Value,
    /// What the session offers ([`offered`]).
    models: Option<Vec<Model>>,
    /// Settings still to apply to the session before the prompt, last first.
    to_set: Vec<(&'static str, String)>,
    refused: u32,
    /// A call was refused since the last text: what follows starts a new paragraph.
    gap: bool,
    written: usize,
    /// The answer's message the last text was of (agy's `messageId`).
    message: Option<String>,
    /// What was not relayed yet, from a message's start on, because it may still be an error ([`MARK`]).
    held: Option<String>,
    alive: bool,
    refusals: Refusals,
    log: Option<io::PipeWriter>,
    /// Told when the log was read to its end.
    log_read: Option<tokio::sync::oneshot::Receiver<()>>,
    named: Option<Named>,
}

/// Told the models a session offers.
type Named = Box<dyn FnMut(&[Model]) + Send>;

impl Turn {
    pub fn new(request: TurnRequest, cwd: &Path) -> Turn {
        Turn {
            request,
            cwd: cwd.display().to_string(),
            session: String::new(),
            signing_in: false,
            model: Value::Null,
            models: None,
            to_set: Vec::new(),
            refused: 0,
            gap: false,
            written: 0,
            message: None,
            held: Some(String::new()),
            alive: false,
            refusals: Refusals::default(),
            log: None,
            log_read: None,
            named: None,
        }
    }

    /// `named` is told the models as soon as the session names them, whatever becomes of the turn.
    pub fn telling(mut self, named: impl FnMut(&[Model]) + Send + 'static) -> Turn {
        self.named = Some(Box::new(named));
        self
    }

    /// Listens to agy's log in this turn. `account`: who agy runs as, and so opens the pipe.
    pub fn listening(mut self, account: Option<u32>) -> io::Result<Turn> {
        use rustix::fs::{Gid, Uid};
        let (log, end) = io::pipe()?;
        if let Some(id) = account {
            rustix::fs::fchown(&end, Some(Uid::from_raw(id)), Some(Gid::from_raw(id)))?;
        }
        let refusals = self.refusals.clone();
        let (read, log_read) = tokio::sync::oneshot::channel();
        std::thread::spawn(move || {
            refusals.listen(log);
            let _ = read.send(());
        });
        self.log = Some(end);
        self.log_read = Some(log_read);
        Ok(self)
    }

    /// What [`Turn::listening`] heard, once agy is gone and its log read to the end.
    pub async fn heard(&mut self) -> Refusals {
        if let Some(read) = self.log_read.take() {
            let _ = tokio::time::timeout(LOG_END, read).await;
        }
        self.refusals()
    }

    /// What [`Turn::listening`] hears.
    pub fn refusals(&self) -> Refusals {
        self.refusals.clone()
    }

    /// The models agy offered the account in this turn's session; `None` when it did not say.
    pub fn take_models(&mut self) -> Option<Vec<Model>> {
        self.models.take()
    }

    fn end(step: &mut Step, event: Value) {
        step.events.push(event);
        step.done = true;
    }

    fn stop_tool(step: &mut Step) {
        Self::end(
            step,
            error(
                "failed",
                "Gemini tried to use a tool, so the turn was stopped.",
            ),
        );
    }

    fn new_session(&self, id: u64) -> Value {
        request(
            id,
            "session/new",
            json!({"cwd": self.cwd, "mcpServers": []}),
        )
    }

    /// The next setting, or the prompt once there is none.
    fn advance(&mut self, step: &mut Step) {
        if let Some((option, value)) = self.to_set.pop() {
            step.send.push(request(
                SET_OPTION,
                "session/set_config_option",
                json!({"sessionId": self.session, "configId": option, "value": value}),
            ));
            return;
        }
        step.events
            .push(json!({"type": "init", "model": self.model}));
        step.send.push(request(
            PROMPT,
            "session/prompt",
            json!({"sessionId": self.session, "prompt": [
                {"type": "text", "text": INSTRUCTIONS},
                {"type": "text", "text": self.request.prompt},
            ]}),
        ));
    }

    fn opened(&mut self, result: &Value, step: &mut Step) {
        self.session = result
            .get("sessionId")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        if self.session.is_empty() {
            Self::end(step, failed_event());
            return;
        }
        let option = result
            .get("configOptions")
            .and_then(Value::as_array)
            .and_then(|o| o.iter().find(|o| o.get("id") == Some(&json!("model"))));
        self.model = option
            .and_then(|o| o.get("currentValue"))
            .cloned()
            .unwrap_or_default();
        self.models = option.and_then(offered);
        if let (Some(models), Some(named)) = (&self.models, &mut self.named) {
            named(models);
        }
        // Popped from the end: the model first, as it decides which levels there are.
        if let Some(effort) = &self.request.effort {
            self.to_set
                .push(("thought_level", thought_level(effort).to_owned()));
        }
        if let Some(model) = &self.request.model {
            self.model = json!(model);
            self.to_set.push(("model", model.clone()));
        }
        self.advance(step);
    }

    fn answer(&mut self, id: u64, m: &Value, step: &mut Step) {
        let Some(result) = m.get("result") else {
            let e = m.get("error").unwrap_or(&Value::Null);
            match id {
                // Signed in on disk, but this process has not taken the sign-in up yet.
                NEW_SESSION if e.get("code").and_then(Value::as_i64) == Some(-32000) => {
                    self.signing_in = true;
                    step.send.push(request(
                        AUTHENTICATE,
                        "authenticate",
                        json!({"methodId": "oauth-personal"}),
                    ));
                }
                AUTHENTICATE | NEW_SESSION_SIGNED_IN => Self::end(step, not_signed_in()),
                SET_OPTION => Self::end(
                    step,
                    error("failed", "Gemini does not offer that model or effort."),
                ),
                _ if e.get("code").and_then(Value::as_i64) == Some(-32000) => {
                    Self::end(step, not_signed_in());
                }
                _ => Self::end(step, classify(&e.to_string())),
            }
            return;
        };
        match id {
            INITIALIZE => step.send.push(self.new_session(NEW_SESSION)),
            AUTHENTICATE => {
                self.signing_in = false;
                step.send.push(self.new_session(NEW_SESSION_SIGNED_IN));
            }
            NEW_SESSION | NEW_SESSION_SIGNED_IN => self.opened(result, step),
            SET_OPTION => self.advance(step),
            PROMPT => {
                let reason = result.get("stopReason").and_then(Value::as_str);
                if !matches!(reason, Some("end_turn" | "max_tokens")) {
                    Self::end(step, failed_event());
                    return;
                }
                let n = |name: &str| {
                    result
                        .pointer(&format!("/usage/{name}"))
                        .and_then(Value::as_u64)
                        .unwrap_or_default()
                };
                let output = n("outputTokens").saturating_add(n("thoughtTokens"));
                let held = self.held.take().unwrap_or_default();
                if output == 0 {
                    // No model answered: what agy wrote, if anything, is its own error.
                    Self::end(step, classify(&held));
                    return;
                }
                self.text(&held, step);
                if step.done {
                    return;
                }
                Self::end(
                    step,
                    json!({"type": "result", "ok": true, "usage": {
                        "input": n("inputTokens"),
                        "output": output,
                        "cacheRead": n("cachedReadTokens"),
                        "cacheCreate": n("cachedWriteTokens"),
                    }}),
                );
            }
            _ => {}
        }
    }

    fn text(&mut self, delta: &str, step: &mut Step) {
        if delta.is_empty() {
            return;
        }
        let text = if self.gap && self.written > 0 {
            format!("\n\n{delta}")
        } else {
            delta.to_owned()
        };
        self.gap = false;
        self.written = self.written.saturating_add(text.len());
        if self.written > MAX_ANSWER {
            Self::end(step, failed_event());
            return;
        }
        for p in pieces(&text) {
            step.events.push(json!({"type": "text", "text": p}));
        }
    }

    /// Text of the answer: relayed, or held back while it may be agy's error.
    fn answered(&mut self, message: Option<&str>, delta: &str, step: &mut Step) {
        if message.is_some() && message != self.message.as_deref() {
            self.message = message.map(str::to_owned);
            // Its start may be marked too. What is held already stays held, in order.
            self.held.get_or_insert_default();
        }
        let Some(held) = &mut self.held else {
            self.text(delta, step);
            return;
        };
        held.push_str(delta);
        let start = held.trim_start();
        if held.len() <= MAX_ANSWER && (start.is_empty() || start.starts_with(MARK)) {
            return;
        }
        let text = self.held.take().unwrap_or_default();
        self.text(&text, step);
    }

    fn update(&mut self, u: &Value, step: &mut Step) {
        // The model's words, thoughts and calls, and tokens it used; not agy's own notices.
        self.alive |= match u.get("sessionUpdate").and_then(Value::as_str) {
            Some("agent_message_chunk" | "agent_thought_chunk") => u
                .pointer("/content/text")
                .and_then(Value::as_str)
                .is_some_and(|t| !t.trim().is_empty()),
            Some("usage_update") => u.get("used").and_then(Value::as_u64).unwrap_or_default() > 0,
            Some(kind) => kind.starts_with("tool_call"),
            None => false,
        };
        match u.get("sessionUpdate").and_then(Value::as_str) {
            Some("agent_message_chunk") => {
                let text = u.pointer("/content/text").and_then(Value::as_str);
                let text = text.unwrap_or_default();
                if text.trim_start().starts_with(REPORTED_ERROR) {
                    Self::end(step, classify(text));
                    return;
                }
                let message = u.get("messageId").and_then(Value::as_str);
                self.answered(message, text, step);
            }
            Some("tool_call" | "tool_call_update") => {
                match u.get("status").and_then(Value::as_str) {
                    // Nothing ran: the model is told and goes on.
                    Some("failed") if never_ran(u) => {
                        self.gap = true;
                        self.refused += 1;
                        if self.refused > MAX_REFUSED {
                            Self::stop_tool(step);
                        }
                    }
                    Some("failed" | "completed") => Self::stop_tool(step),
                    _ => {}
                }
            }
            _ => {}
        }
    }
}

impl Conversation for Turn {
    fn hello(&self) -> Value {
        request(
            INITIALIZE,
            "initialize",
            json!({"protocolVersion": 1, "clientCapabilities": {
                "fs": {"readTextFile": false, "writeTextFile": false},
                "terminal": false,
            }}),
        )
    }

    fn failed(&self) -> Value {
        failed_event()
    }

    fn alive(&self) -> bool {
        self.alive
    }

    fn silent(&self) -> Value {
        match (self.refusals.refused_since(), self.refusals.last()) {
            (Some(_), Some(429)) => classify("Error 429"),
            _ => no_answer("Gemini"),
        }
    }

    fn patience(&self, begun: Instant) -> Duration {
        self.refusals.refused_since().map_or(LONG_THOUGHT, |since| {
            let end = since + FIRST_SIGN;
            end.saturating_duration_since(begun)
                .clamp(FIRST_SIGN, LONG_THOUGHT)
        })
    }

    fn stderr(&mut self) -> Stdio {
        self.log.take().map_or_else(Stdio::null, Stdio::from)
    }

    fn hurry(&self) -> Option<(Duration, Value)> {
        self.signing_in
            .then(|| (AUTHENTICATE_TIMEOUT, not_signed_in()))
    }

    fn on(&mut self, m: &Value) -> Step {
        let mut step = Step::default();
        let method = m.get("method").and_then(Value::as_str);
        match (method, m.get("id")) {
            // agy asks before some tools only when the hook did not refuse them: never given, and the turn is over.
            (Some("session/request_permission"), Some(id)) => {
                step.send.push(json!({"jsonrpc": "2.0", "id": id,
                    "result": {"outcome": {"outcome": "cancelled"}}}));
                Self::stop_tool(&mut step);
            }
            (Some(_), Some(id)) => step.send.push(json!({"jsonrpc": "2.0", "id": id,
                "error": {"code": -32601, "message": "not available here"}})),
            (None, Some(id)) => {
                if let Some(id) = id.as_u64() {
                    self.answer(id, m, &mut step);
                }
            }
            (Some("session/update"), None) => {
                if let Some(u) = m.pointer("/params/update") {
                    self.update(u, &mut step);
                }
            }
            (_, None) => {}
        }
        step
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;

    fn turn(model: Option<&str>, effort: Option<&str>) -> Turn {
        Turn::new(
            TurnRequest {
                prompt: "hi".into(),
                model: model.map(Into::into),
                effort: effort.map(Into::into),
            },
            Path::new("/h/.agy-workspace"),
        )
    }

    fn ok(id: u64, result: Value) -> Value {
        json!({"jsonrpc": "2.0", "id": id, "result": result})
    }

    fn update(u: Value) -> Value {
        json!({"jsonrpc": "2.0", "method": "session/update", "params": {"update": u}})
    }

    fn session() -> Value {
        json!({"sessionId": "s1", "configOptions": [{"id": "model", "currentValue": "m0"}]})
    }

    #[test]
    fn the_workspace_is_refused_inside_a_git_work_tree() {
        let t = tempfile::tempdir().unwrap();
        let homes = t.path().join("repo/homes");
        std::fs::create_dir_all(&homes).unwrap();
        workspace(&homes).unwrap();
        std::fs::create_dir(t.path().join("repo/.git")).unwrap();
        let e = workspace(&homes).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::InvalidInput);
        assert!(e.to_string().contains("git work tree"), "{e}");
        // A checkout made in the workspace itself is seen too.
        std::fs::remove_dir(t.path().join("repo/.git")).unwrap();
        workspace(&homes).unwrap();
        std::fs::create_dir(homes.join(".agy-workspace/.git")).unwrap();
        assert!(workspace(&homes).is_err());
    }

    #[test]
    fn the_handshake_offers_nothing_and_sends_the_prompt_to_a_session_in_the_workspace() {
        let mut t = turn(None, None);
        let hello = t.hello();
        assert_eq!(hello["params"]["clientCapabilities"]["terminal"], false);
        assert_eq!(
            hello["params"]["clientCapabilities"]["fs"],
            json!({"readTextFile": false, "writeTextFile": false})
        );
        let s = t.on(&ok(INITIALIZE, json!({})));
        assert_eq!(s.send[0]["method"], "session/new");
        assert_eq!(s.send[0]["params"]["cwd"], "/h/.agy-workspace");
        assert_eq!(s.send[0]["params"]["mcpServers"], json!([]));
        let s = t.on(&ok(NEW_SESSION, session()));
        assert_eq!(s.events, vec![json!({"type": "init", "model": "m0"})]);
        assert_eq!(s.send[0]["method"], "session/prompt");
        assert_eq!(s.send[0]["params"]["prompt"][1]["text"], "hi");
    }

    #[test]
    fn the_model_and_then_the_effort_are_set_before_the_prompt() {
        let mut t = turn(Some("m1"), Some("max"));
        t.on(&ok(INITIALIZE, json!({})));
        let s = t.on(&ok(NEW_SESSION, session()));
        assert_eq!(s.send[0]["params"]["configId"], "model");
        assert_eq!(s.send[0]["params"]["value"], "m1");
        let s = t.on(&ok(SET_OPTION, json!({})));
        assert_eq!(s.send[0]["params"]["configId"], "thought_level");
        assert_eq!(s.send[0]["params"]["value"], "high");
        let s = t.on(&ok(SET_OPTION, json!({})));
        assert_eq!(s.send[0]["method"], "session/prompt");
        assert_eq!(s.events[0]["model"], "m1");
        let mut t = turn(Some("nope"), None);
        let s = t.on(&json!({"id": SET_OPTION, "error": {"code": -32602}}));
        assert!(s.done && s.send.is_empty());
    }

    #[test]
    fn the_session_s_own_models_are_kept_in_its_order() {
        let names = |options: Value| {
            let mut t = turn(None, None);
            t.on(&ok(
                NEW_SESSION,
                json!({"sessionId": "s1", "configOptions": [
                    {"id": "thought_level", "options": [{"value": "low", "name": "Low"}]},
                    {"id": "model", "currentValue": "m0", "options": options}]}),
            ));
            t.take_models()
                .map(|l| l.into_iter().map(|m| (m.id, m.name)).collect::<Vec<_>>())
        };
        let pair = |id: &str, name: &str| (id.to_owned(), name.to_owned());
        let flat = json!([{"value": "m1", "name": "Model 1"}, {"value": "m0"}]);
        let both = Some(vec![pair("m1", "Model 1"), pair("m0", "m0")]);
        assert_eq!(names(flat.clone()), both);
        // Grouped, as the protocol also allows; a repeated or unusable name is left out.
        let grouped = json!([{"group": "a", "name": "A", "options": flat},
            {"group": "b", "name": "B", "options": [{"value": "m1", "name": "again"}, {"value": "-x", "name": "X"}, {"name": "none"}]}]);
        assert_eq!(names(grouped), both);
        for none in [
            json!([]),
            json!(null),
            json!("m1"),
            json!([{"value": "a b"}]),
        ] {
            assert_eq!(names(none.clone()), None, "{none}");
        }
    }

    #[test]
    fn a_session_that_needs_the_sign_in_takes_it_up_once() {
        let no =
            |id| json!({"id": id, "error": {"code": -32000, "message": "Authentication required"}});
        let mut t = turn(None, None);
        let s = t.on(&no(NEW_SESSION));
        assert_eq!(s.send[0]["method"], "authenticate");
        assert_eq!(s.send[0]["params"]["methodId"], "oauth-personal");
        let s = t.on(&ok(AUTHENTICATE, json!({})));
        assert_eq!(s.send[0]["method"], "session/new");
        let s = t.on(&no(NEW_SESSION_SIGNED_IN));
        assert!(s.done);
        assert_eq!(s.events[0]["kind"], "not_signed_in");
        assert_eq!(t.on(&no(AUTHENTICATE)).events[0]["kind"], "not_signed_in");
    }

    #[test]
    fn text_is_relayed_and_the_end_carries_the_counts() {
        let mut t = turn(None, None);
        let chunk = |text: &str| {
            update(
                json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": text}}),
            )
        };
        assert_eq!(
            t.on(&chunk("he")).events,
            vec![json!({"type": "text", "text": "he"})]
        );
        assert!(t
            .on(&update(
                json!({"sessionUpdate": "agent_thought_chunk", "content": {"text": "hm"}})
            ))
            .events
            .is_empty());
        let s = t.on(&ok(
            PROMPT,
            json!({"stopReason": "end_turn", "usage": {"inputTokens": 10, "outputTokens": 3,
                "thoughtTokens": 2, "cachedReadTokens": 4, "cachedWriteTokens": 0}}),
        ));
        assert!(s.done);
        assert_eq!(
            s.events[0]["usage"],
            json!({"input": 10, "output": 5, "cacheRead": 4, "cacheCreate": 0})
        );
        let s = t.on(&ok(PROMPT, json!({"stopReason": "refusal"})));
        assert_eq!(s.events[0]["kind"], "failed");
    }

    /// The very lines agy 1.5.31 and 1.6.4 wrote when their service was refused: an "answer" and a good end, without
    /// counts. The same mark in a real answer stays an answer.
    #[test]
    fn an_error_agy_writes_as_the_answer_fails_the_turn_and_a_marked_answer_does_not() {
        let said = "\n\u{26a0} failed to construct executor: plan model not specified; you must specify a valid model\n";
        let chunk = |id: &str, text: &str| {
            update(json!({"sessionUpdate": "agent_message_chunk",
                "content": {"type": "text", "text": text}, "messageId": id}))
        };
        let end = |usage: Value| {
            let mut result = json!({"stopReason": "end_turn"});
            if !usage.is_null() {
                result["usage"] = usage;
            }
            ok(PROMPT, result)
        };
        let counted = json!({"inputTokens": 5, "outputTokens": 2, "thoughtTokens": 0});
        for usage in [Value::Null, json!({"inputTokens": 0, "outputTokens": 0})] {
            let mut t = turn(None, None);
            assert!(t.on(&chunk("step-1", said)).events.is_empty());
            let s = t.on(&end(usage));
            assert!(s.done);
            assert_eq!(s.events, vec![failed_event()]);
        }
        // Nothing said and nothing counted is no answer either; a limit is still told as one.
        assert_eq!(
            turn(None, None).on(&end(Value::Null)).events[0]["kind"],
            "failed"
        );
        let mut t = turn(None, None);
        t.on(&chunk("step-1", "\u{26a0} stopped: Error 429"));
        assert_eq!(t.on(&end(Value::Null)).events[0]["kind"], "usage_limit");

        let text = |events: &[Value]| -> String {
            events.iter().filter_map(|e| e["text"].as_str()).collect()
        };
        let mut t = turn(None, None);
        assert!(t.on(&chunk("step-1", "\n")).events.is_empty());
        assert!(t
            .on(&chunk("step-1", "\u{26a0} Mind the"))
            .events
            .is_empty());
        assert!(t.on(&chunk("step-1", " gap")).events.is_empty());
        let s = t.on(&end(counted.clone()));
        assert_eq!(text(&s.events), "\n\u{26a0} Mind the gap");
        assert_eq!(s.events.last().unwrap()["ok"], true);
        // Only the start of a message is looked at, of each one: the rest streams as it comes, and what waits keeps its order.
        let mut t = turn(None, None);
        assert_eq!(text(&t.on(&chunk("step-1", "one")).events), "one");
        assert_eq!(text(&t.on(&chunk("step-1", "\u{26a0}")).events), "\u{26a0}");
        for (id, part) in [("step-2", "\u{26a0} two"), ("step-3", " three")] {
            assert!(t.on(&chunk(id, part)).events.is_empty());
        }
        let s = t.on(&end(counted));
        assert_eq!(text(&s.events), "\u{26a0} two three");
        assert_eq!(s.events.last().unwrap()["ok"], true);
    }

    #[test]
    fn a_refused_call_goes_on_and_anything_else_that_ran_stops_the_turn() {
        let call = |status: &str, output: &str| {
            update(
                json!({"sessionUpdate": "tool_call_update", "status": status, "rawOutput": output}),
            )
        };
        let denied = call("failed", "tool call denied by pre-tool hook: text only");
        let mut t = turn(None, None);
        assert!(
            !t.on(&update(
                json!({"sessionUpdate": "tool_call", "status": "in_progress"})
            ))
            .done
        );
        for _ in 0..MAX_REFUSED {
            assert!(!t.on(&denied).done);
        }
        assert!(t.on(&denied).done, "a model that keeps trying");
        // Arguments the tool does not take: a first and only report.
        let bad = "invalid arguments:\n- missing property 'steps'";
        let first =
            update(json!({"sessionUpdate": "tool_call", "status": "failed", "rawOutput": bad}));
        assert!(!turn(None, None).on(&first).done);
        // The hook's words in the arguments are the model's own: they refuse nothing.
        let forged = update(
            json!({"sessionUpdate": "tool_call_update", "status": "failed",
            "rawInput": {"q": "denied by pre-tool hook"}, "rawOutput": "exit status 1"}),
        );
        assert!(turn(None, None).on(&forged).done);
        // A call that ran writes what it likes, agy's own words among it.
        for ran in [
            call("completed", "ok"),
            call("completed", REFUSED),
            call("failed", "exit status 1"),
            call("failed", &format!("{REFUSED}\nexit status 1")),
            call("failed", &format!("exit status 1: {REFUSED}")),
            call("failed", bad),
        ] {
            let s = turn(None, None).on(&ran);
            assert!(s.done);
            assert_eq!(s.events[0]["type"], "error");
        }
        let s = turn(None, None)
            .on(&json!({"id": "p", "method": "session/request_permission", "params": {}}));
        assert!(s.done);
        assert_eq!(s.send[0]["result"]["outcome"]["outcome"], "cancelled");
        let s = turn(None, None).on(&json!({"id": 9, "method": "fs/read_text_file", "params": {}}));
        assert!(!s.done);
        assert!(s.send[0].get("result").is_none());
    }

    #[test]
    fn only_authenticate_is_in_a_hurry() {
        let mut t = turn(None, None);
        t.on(&ok(INITIALIZE, json!({})));
        assert!(t.hurry().is_none());
        let s = t.on(&json!({"id": NEW_SESSION, "error": {"code": -32000}}));
        assert_eq!(s.send[0]["method"], "authenticate");
        let (limit, late) = t.hurry().unwrap();
        assert_eq!(limit, AUTHENTICATE_TIMEOUT);
        assert_eq!(late["kind"], "not_signed_in");
        t.on(&ok(AUTHENTICATE, json!({})));
        assert!(t.hurry().is_none());
    }

    #[test]
    fn errors_are_fixed_sentences_without_agy_s_words() {
        let ended = |code: i64, message: &str| {
            turn(None, None)
                .on(&json!({"id": PROMPT, "error": {"code": code, "message": message}}))
                .events[0]
                .clone()
        };
        assert_eq!(ended(-32603, "Error 429 SECRET")["kind"], "usage_limit");
        assert_eq!(ended(-32000, "SECRET")["kind"], "not_signed_in");
        for (said, kind) in [
            (
                "Error 429, Message: SECRET, Status: RESOURCE_EXHAUSTED",
                "usage_limit",
            ),
            (
                "Error 401, Message: SECRET, Status: UNAUTHENTICATED",
                "not_signed_in",
            ),
            ("Error 500, Message: SECRET, Status: INTERNAL", "failed"),
        ] {
            let text =
                format!("\n\u{26a0} agent executor error: generating and executing: {said}\n");
            let s = turn(None, None).on(&update(json!({"sessionUpdate": "agent_message_chunk",
                "content": {"type": "text", "text": text}})));
            assert!(s.done);
            assert_eq!(s.events.len(), 1);
            assert_eq!(s.events[0]["kind"], kind);
            assert!(!json!(s.events).to_string().contains("SECRET"));
        }
        assert_eq!(
            ended(-32603, "UNAUTHENTICATED SECRET")["kind"],
            "not_signed_in"
        );
        assert_eq!(ended(-32603, "SECRET")["kind"], "failed");
        assert!(!ended(-32603, "Error 429 SECRET")
            .to_string()
            .contains("SECRET"));
    }

    /// The lines the pinned agy wrote when a stand-in service refused it (the caged runs of Dec 25).
    #[test]
    fn a_refusal_of_the_service_is_read_from_the_log_as_numbers_only() {
        let line = |n: &str, why: &str| {
            format!("I1225 14:11:39.698832 237 machine_generate.go:598] Run: attempt {n} failed ({why}), retrying in 5.850376513s\n")
        };
        let unavailable = line(
            "1",
            "transport error (Unavailable, HTTP 503): SECRET: UNAVAILABLE (code 503): SECRET",
        );
        let limit = line(
            "12",
            "Error 429, Message: SECRET, Status: RESOURCE_EXHAUSTED",
        );
        let nothing = line("2", "context deadline exceeded after 60000 ms, x503y");
        let status = |line: &str| failed_try(line).map(|t| t.status);
        assert_eq!(status(&unavailable), Some(Some(503)));
        assert_eq!(status(&limit), Some(Some(429)));
        assert_eq!(status(&nothing), Some(None));
        // Numbers that are no status of the answer.
        for why in [
            "transport error (Unavailable): dial tcp 192.0.2.1:443: 429",
            "transport error (Unavailable, HTTP 4290): Error 429, x",
            "Get \"https://example.com:443/\": Error 429, x",
            "Error 1429, Message: 503",
            // The same form behind other words is not the service's answer.
            "dial through the proxy (Unavailable, HTTP 503): x",
            "retry of a transport error (Unavailable, HTTP 429): x",
        ] {
            assert_eq!(status(&line("1", why)), Some(None), "{why}");
        }
        for other in [
            line("two", "HTTP 503"),
            String::new(),
            // agy's line, or its end, in a person's or a tool's words.
            format!("the person wrote: {limit}"),
            format!("I1225 14:11:39.698832 237 server.go:12] prompt: {limit}"),
            format!("I1225 14:11:39.698832 237 server.go:12] machine_generate.go:598] {limit}"),
            format!("I1225 14:11:39.698832 237 machine_generate.go:598] tool said: {limit}"),
            " attempt 1 failed (Error 429, Message: x), retrying in 4s".to_owned(),
            "Run: attempt 1 failed (Error 429, Message: x), retrying in 4s".to_owned(),
            "machine_generate.go:598] Run: attempt 1 failed (Error 429, x), retrying in 4s"
                .to_owned(),
        ] {
            assert_eq!(failed_try(&other), None, "{other}");
        }
        let heard = |log: String| {
            let t = turn(None, None);
            t.refusals.listen(log.as_bytes());
            let summary = t.refusals().summary();
            assert!(!format!("{summary:?}{}", t.silent()).contains("SECRET"));
            (summary, t.silent()["kind"].clone())
        };
        for (text, millis) in [
            ("850ms", 850),
            ("4s", 4000),
            ("5.85s", 5850),
            ("1m2.5s", 62_500),
        ] {
            let line = format!("I1225 14:33:23.566740     317 machine_generate.go:598] Run: attempt 1 failed (Error 429, Message: ), retrying in 9s, x), retrying in {text}\n");
            let again = failed_try(&line).unwrap().again;
            assert_eq!(again, Duration::from_millis(millis), "{text}");
        }
        for text in ["", "s", "-4s", "infs", "NaNs", "soon"] {
            assert_eq!(go_duration(text), None, "{text}");
        }
        let told = |s: &str| Some(s.to_owned());
        let long = "x".repeat(40_000);
        // A long line's later piece is no line, wherever it is cut.
        let cut = "x".repeat(usize::try_from(MAX_LOG_LINE).unwrap());
        assert_eq!(heard(format!("{cut}{limit}")).0, None);
        assert_eq!(heard(long.clone()), (None, json!("no_answer")));
        assert_eq!(
            heard(format!("{long}\n{unavailable}{nothing}")),
            (told("tries in vain: 2, last HTTP 503"), json!("no_answer"))
        );
        assert_eq!(
            heard(nothing),
            (told("tries in vain: 1, last no status"), json!("no_answer"))
        );
        assert_eq!(
            heard(format!("{unavailable}{limit}")),
            (
                told("tries in vain: 2, last HTTP 429"),
                json!("usage_limit")
            )
        );
    }

    /// agy opens its log as the account, by the pipe's name, although the runner made the pipe as root.
    #[test]
    #[ignore = "needs root with CHOWN, SETUID and SETGID, as the runner has"]
    fn the_account_may_open_the_pipe_its_log_goes_to() {
        use std::os::unix::process::CommandExt;
        let said = "echo 'I1225 14:11:39.698832 237 machine_generate.go:598] Run: attempt 1 failed (transport error (Unavailable, HTTP 503): x), retrying in 4s' > /proc/self/fd/2";
        let mut t = turn(None, None).listening(Some(20001)).unwrap();
        let mut sh = std::process::Command::new("/bin/sh");
        sh.args(["-c", said])
            .uid(20001)
            .gid(20001)
            .stderr(t.stderr());
        assert!(sh.status().unwrap().success());
        drop(sh);
        for _ in 0..100 {
            if t.refusals().last().is_some() {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(t.refusals().last(), Some(503));
    }

    #[test]
    fn the_workspace_holds_only_the_hook_that_refuses_every_tool() {
        let t = tempfile::tempdir().unwrap();
        let cwd = workspace(t.path()).unwrap();
        std::fs::write(cwd.join(".agents/hooks.json"), "{}").unwrap();
        let cwd = workspace(t.path()).unwrap();
        let hooks: Value =
            serde_json::from_slice(&std::fs::read(cwd.join(".agents/hooks.json")).unwrap())
                .unwrap();
        let hook = &hooks["noevia-text-only"]["PreToolUse"][0];
        assert_eq!(hook["matcher"], "*");
        let command = hook["hooks"][0]["command"].as_str().unwrap();
        let out = std::process::Command::new("sh")
            .args(["-c", command])
            .env_clear()
            .output()
            .unwrap();
        assert!(out.status.success());
        let said: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(said["decision"], "deny");
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&cwd), 0o755);
        assert_eq!(mode(&cwd.join(".agents/hooks.json")), 0o644);
    }
}
