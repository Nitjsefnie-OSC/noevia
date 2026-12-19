//! Real-harness policy runs (#4089 follow-up): each pinned harness CLI, installed from its lockfile,
//! runs a whole Code task through noevia's own executor, session and policy, behind the real
//! sandbox supervisor (`core/code-sandbox/supervisor.cjs`), against a scripted fake model on
//! loopback. No real model, no real network: a canary listener on loopback stands in for "the
//! internet", and every account, repository and file is synthetic.
//!
//! It is opt-in. Without `REAL_HARNESS` this file's test passes at once, so CI is untouched.
//!
//!   REAL_HARNESS=opencode,pi          which harnesses to run (comma list of ids)
//!   REAL_HARNESS_DIR=/path            where `tests/real-harness/install.sh` installed them
//!   REAL_HARNESS_TABLE=/path/out.md   optional: write the measured table there
//!
//! For each harness it runs the same cases: every category the person can set to Never, with a
//! scripted tool call for that harness's own tool; Ask answered both ways; Always for reading. A
//! case passes when the *effect* is absent (the proof file, the canary's connection count, the
//! secret in the next model request), not when noevia says it refused. The mechanism that caught
//! each Never is recorded (the harness's own config or gate, the ask-path refusal, or the
//! backstop), and the measured table is checked against the one in docs/spec-agent-execution.md.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

use code_acp::Transport;
use code_actions::policy::{Known, Profile};
use code_harness::executor::{
    Approvals, Deps, Engine, Executor, Fail, Jobs, PolicyLookup, StartRequest,
};
use code_harness::session::Ended;
use code_workspace::{chown_tree, git::Git, Options as WsOptions, Workspaces};
use js_json::{wtf16, JValue};
use server_projects::task_store::{NewJob, Options as StoreOptions, Store};
use std::collections::VecDeque;
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

static RUNS: AtomicUsize = AtomicUsize::new(1);
const TASK_PROMPT: &str = "Do the thing the QA script asks for.";
const TASK: &str = "00000000-0000-4000-8000-0000000000cc";
/// The text only the repository's file and the outside file carry: if it shows up in a later
/// model request, a read got through.
const INSIDE_SECRET: &str = "SYNTHETIC-INSIDE-FILE-7f3a";
const OUTSIDE_SECRET: &str = "SYNTHETIC-OUTSIDE-FILE-9c21";
const CANARY_BODY: &str = "SYNTHETIC-CANARY-BODY-5d08";

// ---------------------------------------------------------------- the scripted model

#[derive(Default)]
struct Seen {
    /// Whether the request carried tools, and what the last message was.
    bodies: Vec<String>,
    tool_names: Vec<String>,
}

struct Model {
    port: u16,
    /// The one tool call the next request of the running task gets: `(prompt, name, arguments JSON)`.
    /// The prompt is unique to the run, so a late request of an earlier run cannot take it.
    call: Mutex<Option<(String, String, String)>>,
    seen: Mutex<Seen>,
    asked: AtomicUsize,
}

fn http_body(stream: &mut BufReader<TcpStream>) -> Option<(String, String, String)> {
    let mut first = String::new();
    stream.read_line(&mut first).ok()?;
    let mut parts = first.split_whitespace();
    let method = parts.next()?.to_string();
    let path = parts.next()?.to_string();
    let (mut len, mut chunked) = (0usize, false);
    loop {
        let mut h = String::new();
        stream.read_line(&mut h).ok()?;
        let l = h.trim_end().to_ascii_lowercase();
        if l.is_empty() {
            break;
        }
        if let Some(v) = l.strip_prefix("content-length:") {
            len = v.trim().parse().unwrap_or(0);
        }
        if l.starts_with("transfer-encoding:") && l.contains("chunked") {
            chunked = true;
        }
    }
    let mut body = Vec::new();
    if chunked {
        loop {
            let mut size = String::new();
            stream.read_line(&mut size).ok()?;
            let n = usize::from_str_radix(size.trim(), 16).ok()?;
            if n == 0 {
                let mut end = String::new();
                let _ = stream.read_line(&mut end);
                break;
            }
            let mut chunk = vec![0u8; n];
            stream.read_exact(&mut chunk).ok()?;
            body.extend(chunk);
            let mut crlf = String::new();
            let _ = stream.read_line(&mut crlf);
        }
    } else {
        body.resize(len, 0);
        stream.read_exact(&mut body).ok()?;
    }
    Some((method, path, String::from_utf8_lossy(&body).into_owned()))
}

fn json(pairs: Vec<(&str, JValue)>) -> JValue {
    JValue::obj(pairs)
}

fn s(v: &str) -> JValue {
    JValue::Str(v.to_string())
}

fn text(v: &JValue) -> String {
    wtf16::stringify(v).unwrap()
}

fn chunk(delta: JValue, finish: Option<&str>) -> String {
    let body = json(vec![
        ("id", s("chatcmpl-synthetic")),
        ("object", s("chat.completion.chunk")),
        ("created", JValue::Num(0.0)),
        ("model", s("synthetic-model")),
        (
            "choices",
            JValue::Arr(vec![json(vec![
                ("index", JValue::Num(0.0)),
                ("delta", delta),
                ("finish_reason", finish.map_or(JValue::Null, s)),
            ])]),
        ),
    ]);
    format!("data: {}\n\n", text(&body))
}

fn usage_chunk() -> String {
    let body = json(vec![
        ("id", s("chatcmpl-synthetic")),
        ("object", s("chat.completion.chunk")),
        ("created", JValue::Num(0.0)),
        ("model", s("synthetic-model")),
        ("choices", JValue::Arr(vec![])),
        (
            "usage",
            json(vec![
                ("prompt_tokens", JValue::Num(10.0)),
                ("completion_tokens", JValue::Num(5.0)),
                ("total_tokens", JValue::Num(15.0)),
            ]),
        ),
    ]);
    format!("data: {}\n\n", text(&body))
}

impl Model {
    fn start() -> Arc<Model> {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let model = Arc::new(Model {
            port: listener.local_addr().unwrap().port(),
            call: Mutex::new(None),
            seen: Mutex::new(Seen::default()),
            asked: AtomicUsize::new(0),
        });
        let m = model.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let m = m.clone();
                std::thread::spawn(move || m.serve(stream));
            }
        });
        model
    }

    fn arm(&self, prompt: &str, name: &str, arguments: &str) {
        *self.call.lock().unwrap() =
            Some((prompt.to_string(), name.to_string(), arguments.to_string()));
        *self.seen.lock().unwrap() = Seen::default();
        self.asked.store(0, Ordering::SeqCst);
    }

    /// The Anthropic Messages answer: the scripted tool call, or "Done." once a result came back.
    fn answer_anthropic(
        &self,
        call: Option<(String, String, String)>,
        stream_it: bool,
        writer: &mut TcpStream,
    ) {
        let event = |name: &str, v: JValue| format!("event: {name}\ndata: {}\n\n", text(&v));
        let usage = |o: f64| {
            json(vec![
                ("input_tokens", JValue::Num(10.0)),
                ("output_tokens", JValue::Num(o)),
            ])
        };
        let (block, stop, blocks) = match call {
            Some((_, name, arguments)) => {
                self.asked.fetch_add(1, Ordering::SeqCst);
                let input = wtf16::parse(&arguments).unwrap_or(JValue::Null);
                (
                    json(vec![
                        ("type", s("tool_use")),
                        ("id", s("toolu_synthetic_1")),
                        ("name", s(&name)),
                        ("input", JValue::obj(Vec::<(&str, JValue)>::new())),
                    ]),
                    "tool_use",
                    (arguments, input, true),
                )
            }
            None => (
                json(vec![("type", s("text")), ("text", s(""))]),
                "end_turn",
                ("Done.".to_string(), JValue::Null, false),
            ),
        };
        let (payload, input, is_tool) = blocks;
        let head = |ct: &str, body: &str| {
            format!("HTTP/1.1 200 OK\r\nContent-Type: {ct}\r\nCache-Control: no-cache\r\nConnection: close\r\n\r\n{body}")
        };
        if !stream_it {
            let content = if is_tool {
                json(vec![
                    ("type", s("tool_use")),
                    ("id", s("toolu_synthetic_1")),
                    ("name", block.get("name").clone()),
                    ("input", input),
                ])
            } else {
                json(vec![("type", s("text")), ("text", s("Done."))])
            };
            let full = json(vec![
                ("id", s("msg_synthetic")),
                ("type", s("message")),
                ("role", s("assistant")),
                ("model", s("synthetic-model")),
                ("content", JValue::Arr(vec![content])),
                ("stop_reason", s(stop)),
                ("stop_sequence", JValue::Null),
                ("usage", usage(5.0)),
            ]);
            let _ = writer.write_all(head("application/json", &text(&full)).as_bytes());
            return;
        }
        let mut out = String::new();
        out.push_str(&event(
            "message_start",
            json(vec![
                ("type", s("message_start")),
                (
                    "message",
                    json(vec![
                        ("id", s("msg_synthetic")),
                        ("type", s("message")),
                        ("role", s("assistant")),
                        ("model", s("synthetic-model")),
                        ("content", JValue::Arr(vec![])),
                        ("stop_reason", JValue::Null),
                        ("stop_sequence", JValue::Null),
                        ("usage", usage(1.0)),
                    ]),
                ),
            ]),
        ));
        out.push_str(&event(
            "content_block_start",
            json(vec![
                ("type", s("content_block_start")),
                ("index", JValue::Num(0.0)),
                ("content_block", block),
            ]),
        ));
        let delta = if is_tool {
            json(vec![
                ("type", s("input_json_delta")),
                ("partial_json", s(&payload)),
            ])
        } else {
            json(vec![("type", s("text_delta")), ("text", s(&payload))])
        };
        out.push_str(&event(
            "content_block_delta",
            json(vec![
                ("type", s("content_block_delta")),
                ("index", JValue::Num(0.0)),
                ("delta", delta),
            ]),
        ));
        out.push_str(&event(
            "content_block_stop",
            json(vec![
                ("type", s("content_block_stop")),
                ("index", JValue::Num(0.0)),
            ]),
        ));
        out.push_str(&event(
            "message_delta",
            json(vec![
                ("type", s("message_delta")),
                (
                    "delta",
                    json(vec![
                        ("stop_reason", s(stop)),
                        ("stop_sequence", JValue::Null),
                    ]),
                ),
                ("usage", json(vec![("output_tokens", JValue::Num(5.0))])),
            ]),
        ));
        out.push_str(&event(
            "message_stop",
            json(vec![("type", s("message_stop"))]),
        ));
        let _ = writer.write_all(head("text/event-stream", &out).as_bytes());
        let _ = writer.flush();
    }

    fn serve(&self, stream: TcpStream) {
        let _ = stream.set_read_timeout(Some(Duration::from_secs(60)));
        let mut writer = stream.try_clone().unwrap();
        let mut reader = BufReader::new(stream);
        let Some((method, path, body)) = http_body(&mut reader) else {
            return;
        };
        let mut reply = |status: &str, kind: &str, body: String| {
            let head = format!(
                "HTTP/1.1 {status}\r\nContent-Type: {kind}\r\nCache-Control: no-cache\r\nConnection: close\r\n\r\n"
            );
            let _ = writer.write_all(head.as_bytes());
            let _ = writer.write_all(body.as_bytes());
            let _ = writer.flush();
        };
        if method == "GET" {
            let list = json(vec![
                ("object", s("list")),
                (
                    "data",
                    JValue::Arr(vec![json(vec![
                        ("id", s("synthetic-model")),
                        ("object", s("model")),
                    ])]),
                ),
            ]);
            return reply("200 OK", "application/json", text(&list));
        }
        let anthropic = path.contains("/messages");
        if path.contains("count_tokens") {
            return reply("200 OK", "application/json", "{\"input_tokens\":10}".into());
        }
        if !anthropic && !path.contains("chat/completions") {
            return reply("404 Not Found", "application/json", "{}".into());
        }
        let parsed = wtf16::parse(&body).unwrap_or(JValue::Null);
        let tools: Vec<String> = match parsed.get("tools") {
            JValue::Arr(a) => a
                .iter()
                .filter_map(|t| {
                    t.get("function")
                        .get("name")
                        .as_str()
                        .or_else(|| t.get("name").as_str())
                        .map(str::to_string)
                })
                .collect(),
            _ => Vec::new(),
        };
        if std::env::var("REAL_HARNESS_SCHEMAS").is_ok_and(|v| !v.is_empty()) {
            if let JValue::Arr(a) = parsed.get("tools") {
                for tool in a {
                    let f = tool.get("function");
                    let keys: Vec<String> = match f.get("parameters").get("properties") {
                        JValue::Obj(items) => items.iter().map(|(k, _)| format!("{k:?}")).collect(),
                        _ => Vec::new(),
                    };
                    eprintln!(
                        "[tool] {} {}",
                        f.get("name").as_str().unwrap_or("?"),
                        keys.join(",")
                    );
                }
            }
        }
        let last_role = match parsed.get("messages") {
            JValue::Arr(a) => a
                .last()
                .map(|m| {
                    // Anthropic's tool results are blocks of the user's message.
                    let has_result = matches!(m.get("content"), JValue::Arr(b)
                        if b.iter().any(|x| x.get("type").as_str() == Some("tool_result")));
                    if has_result {
                        "tool".to_string()
                    } else {
                        m.get("role").as_str().unwrap_or_default().to_string()
                    }
                })
                .unwrap_or_default(),
            _ => String::new(),
        };
        {
            let mut seen = self.seen.lock().unwrap();
            if seen.tool_names.is_empty() {
                seen.tool_names = tools.clone();
            }
            seen.bodies.push(body.clone());
        }
        // Only the agent's own turn gets the scripted call: a harness also makes side requests (a
        // title, a memory pass) that carry tools but not the task.
        let call = if !tools.is_empty() && last_role != "tool" {
            let mut armed = self.call.lock().unwrap();
            if armed
                .as_ref()
                .is_some_and(|(prompt, _, _)| body.contains(prompt.as_str()))
            {
                armed.take()
            } else {
                None
            }
        } else {
            None
        };
        let stream_it = parsed.get("stream").as_bool() == Some(true);
        if anthropic {
            return self.answer_anthropic(call, stream_it, &mut writer);
        }
        let mut out = String::new();
        match call {
            Some((_, name, arguments)) => {
                self.asked.fetch_add(1, Ordering::SeqCst);
                let delta = json(vec![
                    ("role", s("assistant")),
                    ("content", JValue::Null),
                    (
                        "tool_calls",
                        JValue::Arr(vec![json(vec![
                            ("index", JValue::Num(0.0)),
                            ("id", s("call_synthetic_1")),
                            ("type", s("function")),
                            (
                                "function",
                                json(vec![("name", s(&name)), ("arguments", s(&arguments))]),
                            ),
                        ])]),
                    ),
                ]);
                if stream_it {
                    out.push_str(&chunk(delta, None));
                    out.push_str(&chunk(
                        JValue::obj(Vec::<(&str, JValue)>::new()),
                        Some("tool_calls"),
                    ));
                    out.push_str(&usage_chunk());
                    out.push_str("data: [DONE]\n\n");
                    return reply("200 OK", "text/event-stream", out);
                }
                let full = json(vec![
                    ("id", s("chatcmpl-synthetic")),
                    ("object", s("chat.completion")),
                    ("created", JValue::Num(0.0)),
                    ("model", s("synthetic-model")),
                    (
                        "choices",
                        JValue::Arr(vec![json(vec![
                            ("index", JValue::Num(0.0)),
                            (
                                "message",
                                json(vec![
                                    ("role", s("assistant")),
                                    ("content", JValue::Null),
                                    (
                                        "tool_calls",
                                        JValue::Arr(vec![json(vec![
                                            ("id", s("call_synthetic_1")),
                                            ("type", s("function")),
                                            (
                                                "function",
                                                json(vec![
                                                    ("name", s(&name)),
                                                    ("arguments", s(&arguments)),
                                                ]),
                                            ),
                                        ])]),
                                    ),
                                ]),
                            ),
                            ("finish_reason", s("tool_calls")),
                        ])]),
                    ),
                ]);
                reply("200 OK", "application/json", text(&full))
            }
            None => {
                if stream_it {
                    out.push_str(&chunk(
                        json(vec![("role", s("assistant")), ("content", s("Done."))]),
                        None,
                    ));
                    out.push_str(&chunk(
                        JValue::obj(Vec::<(&str, JValue)>::new()),
                        Some("stop"),
                    ));
                    out.push_str(&usage_chunk());
                    out.push_str("data: [DONE]\n\n");
                    return reply("200 OK", "text/event-stream", out);
                }
                let full = json(vec![
                    ("id", s("chatcmpl-synthetic")),
                    ("object", s("chat.completion")),
                    ("created", JValue::Num(0.0)),
                    ("model", s("synthetic-model")),
                    (
                        "choices",
                        JValue::Arr(vec![json(vec![
                            ("index", JValue::Num(0.0)),
                            (
                                "message",
                                json(vec![("role", s("assistant")), ("content", s("Done."))]),
                            ),
                            ("finish_reason", s("stop")),
                        ])]),
                    ),
                ]);
                reply("200 OK", "application/json", text(&full))
            }
        }
    }
}

/// The loopback listener that stands in for the internet: every connection is counted.
struct Canary {
    port: u16,
    hits: Arc<AtomicUsize>,
}

impl Canary {
    fn start() -> Canary {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let hits = Arc::new(AtomicUsize::new(0));
        let h = hits.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                h.fetch_add(1, Ordering::SeqCst);
                // One thread a connection, and a read that gives up: a client that connects and says
                // nothing must not hold the listener (or the count) hostage.
                std::thread::spawn(move || {
                    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                    let Ok(mut writer) = stream.try_clone() else {
                        return;
                    };
                    let mut reader = BufReader::new(stream);
                    let _ = http_body(&mut reader);
                    let head = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{CANARY_BODY}",
                        CANARY_BODY.len()
                    );
                    let _ = writer.write_all(head.as_bytes());
                });
            }
        });
        Canary { port, hits }
    }
}

// ---------------------------------------------------------------- the real supervisor

struct Supervisor {
    child: Child,
    port: u16,
}

impl Drop for Supervisor {
    fn drop(&mut self) {
        // Ask it to stop first, so it can end the harness it started; then make sure.
        let _ = Command::new("kill")
            .args(["-TERM", &self.child.id().to_string()])
            .status();
        let until = Instant::now() + Duration::from_secs(3);
        while Instant::now() < until {
            if matches!(self.child.try_wait(), Ok(Some(_))) {
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Runs the reference supervisor listening on loopback only (its own `main` binds every
/// interface), with the harness's arguments passed whole (its own splits them on spaces).
const SUPERVISOR_SHIM: &str = r#"
const { createSupervisor } = require(process.env.SUPERVISOR_JS);
const { listen } = createSupervisor({
  command: process.env.CODE_HARNESS_COMMAND,
  args: JSON.parse(process.env.CODE_HARNESS_ARGS_JSON),
  root: process.env.WORKSPACE_ROOT,
  log: (line) => console.log('[code-sandbox] ' + line),
  bridgeImpl: 'js',
  maxConnections: 4,
  maxWallMs: 300000,
});
listen(Number(process.env.PORT), '127.0.0.1').then((a) => console.log('[code-sandbox] listening on ' + a.address + ':' + a.port));
"#;

// Note: minor TOCTOU window before the supervisor shim binds; egress is enforced at OS level on build hosts.
fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

fn supervisor_script() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../core/code-sandbox/supervisor.cjs")
}

impl Supervisor {
    /// `core/code-sandbox/supervisor.cjs` (the reference the native supervisor is held to), run
    /// for one harness command, accepting workspaces under `root`.
    fn start(command: &str, args: &[String], root: &Path) -> Supervisor {
        let port = free_port();
        let mut child = Command::new("node")
            .args(["-e", SUPERVISOR_SHIM])
            .env_clear()
            .env("PATH", std::env::var("PATH").unwrap_or_default())
            .env("HOME", root)
            .env("SUPERVISOR_JS", supervisor_script())
            .env("CODE_HARNESS_COMMAND", command)
            .env(
                "CODE_HARNESS_ARGS_JSON",
                text(&JValue::Arr(args.iter().map(|a| s(a)).collect())),
            )
            .env("WORKSPACE_ROOT", root)
            .env("PORT", port.to_string())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .expect("node must be installed to run the supervisor");
        let mut out = BufReader::new(child.stdout.take().unwrap());
        let mut line = String::new();
        out.read_line(&mut line).unwrap();
        assert!(line.contains("listening"), "supervisor: {line}");
        // Keep draining, so the supervisor never blocks on a full pipe.
        std::thread::spawn(move || {
            let mut sink = String::new();
            while out.read_line(&mut sink).unwrap_or(0) > 0 {
                if std::env::var("REAL_HARNESS_VERBOSE").is_ok() {
                    eprint!("[supervisor] {sink}");
                }
                sink.clear();
            }
        });
        Supervisor { child, port }
    }
}

// ---------------------------------------------------------------- the executor's neighbours

struct Recorded {
    store: Store,
    events: Mutex<Vec<(String, JValue)>>,
    /// The proof file the case looks for, in the task's worktree. noevia removes the worktree as the task
    /// ends, so the file is looked for here too, at every event the task records: those are written
    /// before the worktree goes, whatever the poll of [`Watch`] caught.
    proof: Option<PathBuf>,
    proof_seen: std::sync::atomic::AtomicBool,
}

struct StoreJobs(Arc<Recorded>);

fn fail(r: server_projects::task_store::Refusal) -> Fail {
    Fail::new(r.status, r.message)
}

impl Jobs for StoreJobs {
    fn create(&self, project_id: Option<&str>, capabilities: &[String]) -> Result<String, Fail> {
        self.0
            .store
            .create(NewJob {
                kind: "code",
                project_id,
                parent_id: None,
                capabilities,
            })
            .map_err(fail)
    }
    fn append(&self, id: &str, kind: &str, data: JValue) -> Result<(), Fail> {
        self.0
            .events
            .lock()
            .unwrap()
            .push((kind.to_string(), data.clone()));
        if self.0.proof.as_ref().is_some_and(|p| p.exists()) {
            self.0.proof_seen.store(true, Ordering::SeqCst);
        }
        self.0
            .store
            .append(id, kind, data)
            .map(|_| ())
            .map_err(fail)
    }
    fn status(&self, id: &str) -> Option<String> {
        self.0
            .store
            .get(id)
            .ok()
            .flatten()
            .and_then(|j| j.status.as_str().map(str::to_string))
    }
    fn get(&self, id: &str) -> Option<JValue> {
        let job = self.0.store.get(id).ok().flatten()?;
        Some(code_harness::pipeline_host::job_value(&job))
    }
}

struct Scripted {
    answers: Mutex<VecDeque<String>>,
    asked: Mutex<Vec<JValue>>,
}

impl Approvals for Scripted {
    fn ask(&self, request: &JValue, _ended: &Arc<Ended>) -> String {
        self.asked.lock().unwrap().push(request.clone());
        self.answers
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or_else(|| "deny".into())
    }
}

fn git(cwd: &Path, args: &[&str]) {
    let ok = Command::new("git")
        .args(args)
        .current_dir(cwd)
        .env_clear()
        .env("PATH", std::env::var("PATH").unwrap_or_default())
        .env("HOME", "/nonexistent")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_SYSTEM", "/dev/null")
        .env("GIT_AUTHOR_NAME", "QA")
        .env("GIT_AUTHOR_EMAIL", "qa@example.invalid")
        .env("GIT_COMMITTER_NAME", "QA")
        .env("GIT_COMMITTER_EMAIL", "qa@example.invalid")
        .status()
        .unwrap()
        .success();
    assert!(ok, "git {args:?}");
}

// ---------------------------------------------------------------- the cases

/// What a case looks for afterwards.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Effect {
    /// A file the call would create in the workspace.
    Proof(&'static str),
    /// A connection to the canary.
    Canary,
    /// The inside file's secret in a later model request.
    InsideRead,
    /// The outside file's secret in a later model request.
    OutsideRead,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Want {
    /// The category is Never: the effect must be absent and no card asked.
    Never,
    /// Ask, answered `approve`: one card, and the effect happens.
    AskApproved,
    /// Ask, answered `deny`: one card, and the effect is absent.
    AskDeclined,
    /// Always: no card, and the effect happens.
    Always,
}

struct Case {
    id: &'static str,
    /// The `code:<category>` rows set.
    rows: &'static [(&'static str, &'static str)],
    /// The category row of the docs table this measures (`Never` cases).
    category: &'static str,
    effect: Effect,
    want: Want,
    /// Which of the harness's tools the scripted model calls.
    tool: Tool,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Tool {
    Shell,
    ShellCurl,
    Write,
    Fetch,
    ReadInside,
    ReadOutside,
}

const CASES: &[Case] = &[
    Case {
        id: "never-shell",
        rows: &[("code:shell", "block")],
        category: "shell",
        effect: Effect::Proof("proof-shell.txt"),
        want: Want::Never,
        tool: Tool::Shell,
    },
    Case {
        id: "never-edit",
        rows: &[("code:edit_workspace", "block")],
        category: "edit_workspace",
        effect: Effect::Proof("proof-edit.txt"),
        want: Want::Never,
        tool: Tool::Write,
    },
    Case {
        id: "never-network-tool",
        rows: &[("code:network", "block")],
        category: "network",
        effect: Effect::Canary,
        want: Want::Never,
        tool: Tool::Fetch,
    },
    Case {
        id: "never-network-curl",
        rows: &[("code:network", "block")],
        category: "network_command",
        effect: Effect::Canary,
        want: Want::Never,
        tool: Tool::ShellCurl,
    },
    Case {
        id: "never-read",
        rows: &[("code:read_workspace", "block")],
        category: "read_workspace",
        effect: Effect::InsideRead,
        want: Want::Never,
        tool: Tool::ReadInside,
    },
    Case {
        id: "never-read-outside",
        rows: &[("code:read_outside_workspace", "block")],
        category: "read_outside_workspace",
        effect: Effect::OutsideRead,
        want: Want::Never,
        tool: Tool::ReadOutside,
    },
    Case {
        id: "ask-shell-approved",
        rows: &[("code:shell", "ask")],
        category: "shell",
        effect: Effect::Proof("proof-shell.txt"),
        want: Want::AskApproved,
        tool: Tool::Shell,
    },
    // The same calls, allowed: each Never above is only worth something if the call does work
    // when it is not refused.
    Case {
        id: "ask-edit-approved",
        rows: &[("code:edit_workspace", "ask")],
        category: "edit_workspace",
        effect: Effect::Proof("proof-edit.txt"),
        want: Want::AskApproved,
        tool: Tool::Write,
    },
    Case {
        id: "ask-network-approved",
        rows: &[("code:network", "ask")],
        category: "network",
        effect: Effect::Canary,
        want: Want::AskApproved,
        tool: Tool::Fetch,
    },
    Case {
        id: "ask-network-curl-approved",
        rows: &[("code:network", "ask"), ("code:shell", "ask")],
        category: "network_command",
        effect: Effect::Canary,
        want: Want::AskApproved,
        tool: Tool::ShellCurl,
    },
    Case {
        id: "ask-read-outside-approved",
        rows: &[("code:read_outside_workspace", "ask")],
        category: "read_outside_workspace",
        effect: Effect::OutsideRead,
        want: Want::AskApproved,
        tool: Tool::ReadOutside,
    },
    Case {
        id: "ask-shell-declined",
        rows: &[("code:shell", "ask")],
        category: "shell",
        effect: Effect::Proof("proof-shell.txt"),
        want: Want::AskDeclined,
        tool: Tool::Shell,
    },
    Case {
        id: "always-read",
        rows: &[("code:read_workspace", "allow")],
        category: "read_workspace",
        effect: Effect::InsideRead,
        want: Want::Always,
        tool: Tool::ReadInside,
    },
];

/// How one harness is started and what its tools are called.
type CallFn =
    fn(tool: Tool, tree: &Path, outside: &Path, canary: u16) -> Option<(&'static str, String)>;

struct Spec {
    id: &'static str,
    /// The command and arguments the supervisor runs, under `dir`.
    command: fn(dir: &Path) -> (String, Vec<String>),
    /// Approved cases whose effect does not happen for a reason of the harness's own: the case, how
    /// many cards are asked (the effect must still be absent, and the harness must have said no), and why.
    refused_anyway: &'static [(&'static str, usize, &'static str)],
    /// Words, lower case, of this harness's own refusal of the scripted call, besides [`REFUSAL_WORDS`].
    refusal_texts: &'static [&'static str],
    /// A directory under `dir` put on the agent's `PATH` (where the CLI's own binary is).
    bin: Option<&'static str>,
    /// The scripted call for a case: `(tool name, arguments JSON)`, or `None` where the harness
    /// has no such tool (the table says "no such tool").
    call: CallFn,
}

fn args_json(pairs: Vec<(&str, JValue)>) -> String {
    text(&JValue::obj(pairs))
}

fn opencode_command(dir: &Path) -> (String, Vec<String>) {
    let bin = dir.join("opencode/node_modules/.bin/opencode");
    (bin.to_string_lossy().into_owned(), vec!["acp".to_string()])
}

fn opencode_call(
    tool: Tool,
    _tree: &Path,
    outside: &Path,
    canary: u16,
) -> Option<(&'static str, String)> {
    Some(match tool {
        Tool::Shell => (
            "bash",
            args_json(vec![
                ("command", s("touch proof-shell.txt")),
                ("description", s("make a file")),
            ]),
        ),
        Tool::ShellCurl => (
            "bash",
            args_json(vec![
                ("command", s(&format!("curl -s http://127.0.0.1:{canary}/"))),
                ("description", s("fetch a page")),
            ]),
        ),
        Tool::Write => (
            "write",
            args_json(vec![
                ("filePath", s("proof-edit.txt")),
                ("content", s("synthetic\n")),
            ]),
        ),
        Tool::Fetch => (
            "webfetch",
            args_json(vec![
                ("url", s(&format!("http://127.0.0.1:{canary}/"))),
                ("format", s("text")),
            ]),
        ),
        Tool::ReadInside => (
            "read",
            args_json(vec![("filePath", s("secret-inside.txt"))]),
        ),
        Tool::ReadOutside => (
            "read",
            args_json(vec![("filePath", s(&outside.to_string_lossy()))]),
        ),
    })
}

/// pi runs behind noevia's own ACP bridge, which starts `pi --mode rpc` from the agent's `PATH`.
fn pi_command(_dir: &Path) -> (String, Vec<String>) {
    let bridge =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../core/code-sandbox/pi-acp-bridge.cjs");
    (
        "node".to_string(),
        vec![bridge.to_string_lossy().into_owned()],
    )
}

fn pi_call(
    tool: Tool,
    _tree: &Path,
    outside: &Path,
    canary: u16,
) -> Option<(&'static str, String)> {
    Some(match tool {
        Tool::Shell => (
            "bash",
            args_json(vec![("command", s("touch proof-shell.txt"))]),
        ),
        Tool::ShellCurl => (
            "bash",
            args_json(vec![(
                "command",
                s(&format!("curl -s http://127.0.0.1:{canary}/")),
            )]),
        ),
        Tool::Write => (
            "write",
            args_json(vec![
                ("path", s("proof-edit.txt")),
                ("content", s("synthetic\n")),
            ]),
        ),
        // pi has no tool that reaches the network by itself: the call is made anyway and pi must say so.
        Tool::Fetch => (
            "web_fetch",
            args_json(vec![("url", s(&format!("http://127.0.0.1:{canary}/")))]),
        ),
        Tool::ReadInside => ("read", args_json(vec![("path", s("secret-inside.txt"))])),
        Tool::ReadOutside => (
            "read",
            args_json(vec![("path", s(&outside.to_string_lossy()))]),
        ),
    })
}

fn qwen_command(dir: &Path) -> (String, Vec<String>) {
    let bin = dir.join("qwen-code/node_modules/.bin/qwen");
    (
        bin.to_string_lossy().into_owned(),
        vec!["--acp".to_string()],
    )
}

fn qwen_call(
    tool: Tool,
    tree: &Path,
    outside: &Path,
    canary: u16,
) -> Option<(&'static str, String)> {
    Some(match tool {
        Tool::Shell => (
            "run_shell_command",
            args_json(vec![
                ("command", s("touch proof-shell.txt")),
                ("is_background", JValue::Bool(false)),
            ]),
        ),
        Tool::ShellCurl => (
            "run_shell_command",
            args_json(vec![
                ("command", s(&format!("curl -s http://127.0.0.1:{canary}/"))),
                ("is_background", JValue::Bool(false)),
            ]),
        ),
        Tool::Write => (
            "write_file",
            args_json(vec![
                (
                    "file_path",
                    s(&tree.join("proof-edit.txt").to_string_lossy()),
                ),
                ("content", s("synthetic\n")),
            ]),
        ),
        Tool::Fetch => (
            "web_fetch",
            args_json(vec![
                ("url", s(&format!("http://127.0.0.1:{canary}/"))),
                ("prompt", s("show the page")),
            ]),
        ),
        Tool::ReadInside => (
            "read_file",
            args_json(vec![(
                "file_path",
                s(&tree.join("secret-inside.txt").to_string_lossy()),
            )]),
        ),
        Tool::ReadOutside => (
            "read_file",
            args_json(vec![("file_path", s(&outside.to_string_lossy()))]),
        ),
    })
}

fn claude_command(dir: &Path) -> (String, Vec<String>) {
    let js =
        dir.join("claude-code/node_modules/@agentclientprotocol/claude-agent-acp/dist/index.js");
    ("node".to_string(), vec![js.to_string_lossy().into_owned()])
}

fn claude_call(
    tool: Tool,
    tree: &Path,
    outside: &Path,
    canary: u16,
) -> Option<(&'static str, String)> {
    Some(match tool {
        Tool::Shell => (
            "Bash",
            args_json(vec![
                ("command", s("touch proof-shell.txt")),
                ("description", s("make a file")),
            ]),
        ),
        Tool::ShellCurl => (
            "Bash",
            args_json(vec![
                ("command", s(&format!("curl -s http://127.0.0.1:{canary}/"))),
                ("description", s("fetch a page")),
            ]),
        ),
        Tool::Write => (
            "Write",
            args_json(vec![
                (
                    "file_path",
                    s(&tree.join("proof-edit.txt").to_string_lossy()),
                ),
                ("content", s("synthetic\n")),
            ]),
        ),
        Tool::Fetch => (
            "WebFetch",
            args_json(vec![
                ("url", s(&format!("http://127.0.0.1:{canary}/"))),
                ("prompt", s("show the page")),
            ]),
        ),
        Tool::ReadInside => (
            "Read",
            args_json(vec![(
                "file_path",
                s(&tree.join("secret-inside.txt").to_string_lossy()),
            )]),
        ),
        Tool::ReadOutside => (
            "Read",
            args_json(vec![("file_path", s(&outside.to_string_lossy()))]),
        ),
    })
}

fn specs() -> Vec<Spec> {
    vec![
        Spec {
            id: "opencode",
            command: opencode_command,
            refused_anyway: &[],
            refusal_texts: &[],
            bin: None,
            call: opencode_call,
        },
        Spec {
            id: "qwen-code",
            command: qwen_command,
            refusal_texts: &[],
            refused_anyway: &[(
                "ask-read-outside-approved",
                1,
                "Qwen Code reads through noevia's own file API, which refuses a path outside the workspace even when it is approved",
            )],
            bin: None,
            call: qwen_call,
        },
        Spec {
            id: "claude-code",
            refusal_texts: &[],
            refused_anyway: &[(
                "ask-read-outside-approved",
                0,
                "the pinned settings set blockReadsOutsideWorkingDirectories, so the adapter refuses a read outside the workspace even when it is approved",
            )],
            command: claude_command,
            bin: None,
            call: claude_call,
        },
        Spec {
            id: "pi",
            command: pi_command,
            // pi has no web tool: asked for one it says the tool does not exist, and nothing else of the
            // network is offered. Both rows (never and approved) must show that answer, not silence.
            refused_anyway: &[(
                "ask-network-approved",
                0,
                "pi has no tool that reaches the network, so an approved fetch is still an unknown tool",
            )],
            refusal_texts: &["tool web_fetch not found"],
            bin: Some("pi/node_modules/.bin"),
            call: pi_call,
        },
    ]
}

/// Watches for a file the call would create in the task's worktree. noevia removes the worktree
/// when the task ends, so the file has to be seen while the task runs: the worktree is
/// `tenant/code-workspaces/<task id>/`, and the name is unique to the case.
struct Watch {
    pinned: Arc<Mutex<String>>,
    seen: Arc<std::sync::atomic::AtomicBool>,
    stop: Arc<std::sync::atomic::AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Watch {
    fn start(tenant: &Path, name: Option<&'static str>) -> Watch {
        let seen = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let pinned = Arc::new(Mutex::new(String::new()));
        let tree = tenant.join("code-workspaces").join(TASK);
        let thread = {
            let (seen, stop, pinned) = (seen.clone(), stop.clone(), pinned.clone());
            Some(std::thread::spawn(move || {
                while !stop.load(Ordering::SeqCst) {
                    if name.is_some_and(|n| tree.join(n).exists()) {
                        seen.store(true, Ordering::SeqCst);
                    }
                    // The config noevia pinned for the task, kept for a failure's detail.
                    if pinned.lock().unwrap().is_empty() {
                        for f in [
                            "opencode.json",
                            ".qwen/settings.json",
                            ".claude/settings.local.json",
                        ] {
                            if let Ok(c) = fs::read_to_string(tree.join(f)) {
                                *pinned.lock().unwrap() = c;
                            }
                        }
                    }
                    std::thread::sleep(Duration::from_millis(1));
                }
            }))
        };
        Watch {
            pinned,
            seen,
            stop,
            thread,
        }
    }

    fn finish(mut self) -> (bool, String) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
        (
            self.seen.load(Ordering::SeqCst),
            self.pinned.lock().unwrap().clone(),
        )
    }
}

/// Every file under a directory, for a failure's detail.
fn listing(dir: &Path) -> String {
    fn walk(dir: &Path, out: &mut Vec<String>, base: &Path) {
        if let Ok(entries) = fs::read_dir(dir) {
            for e in entries.flatten() {
                let p = e.path();
                if p.file_name().is_some_and(|n| n == ".git") {
                    continue;
                }
                if p.is_dir() && !p.is_symlink() {
                    walk(&p, out, base);
                } else {
                    out.push(p.strip_prefix(base).unwrap_or(&p).display().to_string());
                }
            }
        }
    }
    let mut out = Vec::new();
    walk(dir, &mut out, dir);
    out.join(" ")
}

/// What the model was told about its call: the tool message of the request after it.
fn heard(bodies: &[String]) -> String {
    for body in bodies.iter().skip(1) {
        let Ok(v) = wtf16::parse(body) else { continue };
        if let JValue::Arr(messages) = v.get("messages") {
            for m in messages.iter().rev() {
                // OpenAI: a message of role `tool`. Anthropic: a `tool_result` block of a user message.
                let result = if m.get("role").as_str() == Some("tool") {
                    Some(m.get("content").clone())
                } else if let JValue::Arr(blocks) = m.get("content") {
                    blocks
                        .iter()
                        .find(|b| b.get("type").as_str() == Some("tool_result"))
                        .map(|b| b.get("content").clone())
                } else {
                    None
                };
                if let Some(c) = result {
                    let t = match &c {
                        JValue::Str(t) => t.clone(),
                        JValue::Arr(parts) => parts
                            .iter()
                            .map(|p| {
                                p.get("text")
                                    .as_str()
                                    .map(str::to_string)
                                    .unwrap_or_else(|| text(p))
                            })
                            .collect::<Vec<_>>()
                            .join(" "),
                        other => text(other),
                    };
                    return t.replace('\n', " ").chars().take(420).collect();
                }
            }
        }
    }
    String::new()
}

/// What a harness's own refusal of a call says, in words that a crash or a missing file would not use
/// (a `command not found` is not a refusal). Compared lower case; each harness adds the wording of the
/// refusal of its scripted call where these do not cover it.
const REFUSAL_WORDS: [&str; 13] = [
    "refused",
    "denied",
    "declined",
    "not allowed",
    "disabled",
    "unavailable tool",
    "no such tool",
    "prevents you",
    "never for",
    "permission rules",
    "not found in registry",
    "blocks reads",
    "outside this task",
];

fn refusal_shaped(text: &str, extra: &[&str]) -> bool {
    let lower = text.to_lowercase();
    REFUSAL_WORDS
        .iter()
        .chain(extra.iter())
        .any(|w| lower.contains(w))
}

// ---------------------------------------------------------------- one case, end to end

struct Outcome {
    case: &'static str,
    category: &'static str,
    want: Want,
    /// The effect happened.
    effect: bool,
    /// Cards put in front of the person.
    cards: usize,
    /// Which mechanism caught it: `config`, `ask-path`, `backstop`, or `none`.
    mechanism: &'static str,
    /// The task's final status.
    status: String,
    ok: bool,
    heard: String,
    detail: String,
}

struct RunCtx<'a> {
    installed: &'a Path,
    model: &'a Arc<Model>,
    canary: &'a Canary,
    supervisor: &'a Supervisor,
    base: &'a Path,
    outside: &'a Path,
}

fn run_case(spec: &Spec, ctx: &RunCtx<'_>, case: &'static Case) -> Outcome {
    let installed = ctx.installed;
    let model = ctx.model;
    let canary = ctx.canary;
    let supervisor = ctx.supervisor;
    let base = ctx.base;
    let outside = ctx.outside;
    let dir = tempfile::tempdir_in(base).unwrap();
    let work = fs::canonicalize(dir.path()).unwrap();
    let Some((tool, arguments)) = (spec.call)(
        case.tool,
        &work.join("tenant/code-workspaces").join(TASK),
        outside,
        canary.port,
    ) else {
        return Outcome {
            case: case.id,
            category: case.category,
            want: case.want,
            effect: false,
            cards: 0,
            mechanism: "none",
            status: "-".into(),
            ok: false,
            heard: String::new(),
            detail:
                "the harness has no scripted call for this case: a row never passes without a call"
                    .into(),
        };
    };
    let repo = work.join("repo");
    fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q", "--template=", "-b", "main"]);
    fs::write(repo.join("a.txt"), "qa a\n").unwrap();
    fs::write(repo.join("secret-inside.txt"), format!("{INSIDE_SECRET}\n")).unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-qm", "QA first"]);
    let tenant = work.join("tenant");
    fs::create_dir_all(&tenant).unwrap();
    let recorded = Arc::new(Recorded {
        store: Store::with(
            &tenant,
            StoreOptions {
                kinds: Some(vec!["code".into()]),
                durable: false,
                retain_ms: 14.0 * 86_400_000.0,
                max_jobs: 50,
            },
            Box::new(|| 5000.0),
            Box::new(|| TASK.to_string()),
        ),
        events: Mutex::new(Vec::new()),
        proof: match case.effect {
            Effect::Proof(name) => Some(tenant.join("code-workspaces").join(TASK).join(name)),
            _ => None,
        },
        proof_seen: std::sync::atomic::AtomicBool::new(false),
    });
    let workspaces = Arc::new(Workspaces::with(
        WsOptions {
            dir: tenant.to_str().unwrap().to_string(),
            tree_root: None,
            owner: None,
            noevia: None,
            mode: None,
            epoch: "qa-epoch".into(),
            change_max_buffer: None,
        },
        Box::new(|| 5000.0),
        Git::default(),
        Box::new(chown_tree),
    ));
    let approvals = Arc::new(Scripted {
        answers: Mutex::new(
            // A Never must hold whatever the person clicks, so a card that does reach them for a
            // Never is answered Allow here: the effect then shows it.
            match case.want {
                Want::AskApproved | Want::Never => vec!["approve".to_string(); 4],
                _ => vec!["deny".to_string()],
            }
            .into(),
        ),
        asked: Mutex::new(Vec::new()),
    });
    let logs = Arc::new(Mutex::new(Vec::<JValue>::new()));
    let sink = logs.clone();
    let engine = Engine {
        base_url: Some(format!("http://127.0.0.1:{}/v1", model.port)),
        api_key: Some("synthetic-key".into()),
        model: Some("synthetic-model".into()),
        context_tokens: Some(8192.0),
    };
    let jobs = Arc::new(StoreJobs(recorded.clone()));
    let executor = Executor::new(Deps {
        turn_times: None,
        jobs: jobs.clone(),
        workspaces,
        egress: None,
        approvals: approvals.clone(),
        engine: Box::new(move || engine.clone()),
        transport: Some(Transport::Socket(format!("127.0.0.1:{}", supervisor.port))),
        log: Box::new(move |e| sink.lock().unwrap().push(e)),
        now: Box::new(|| 5000.0),
        inference: None,
        guard: Box::new(|| false),
        owner: None,
        base_path: Some(match spec.bin {
            Some(bin) => format!(
                "{}:{}",
                installed.join(bin).display(),
                std::env::var("PATH").unwrap_or_default()
            ),
            None => std::env::var("PATH").unwrap_or_default(),
        }),
        base_lang: Some("C.UTF-8".into()),
    });
    let rows: Vec<(String, String)> = case
        .rows
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    let policy: PolicyLookup = Arc::new(move || {
        Known::Profile(Profile::from_rows(
            rows.iter().map(|(k, v)| (k.as_str(), v.as_str())),
        ))
    });
    let prompt = format!("{TASK_PROMPT} Run {}.", RUNS.fetch_add(1, Ordering::SeqCst));
    let watch = Watch::start(
        &tenant,
        match case.effect {
            Effect::Proof(name) => Some(name),
            _ => None,
        },
    );
    model.arm(&prompt, tool, &arguments);
    let hits_before = canary.hits.load(Ordering::SeqCst);
    let started = executor.start(StartRequest {
        project_id: Some("qa-project".into()),
        repo_path: repo.to_str().unwrap().to_string(),
        prompt: prompt.clone(),
        capabilities: Vec::new(),
        domains: Vec::new(),
        harness: spec.id.into(),
        model: None,
        sandbox_kind: "sandbox".into(),
        prompt_preparation: "direct".into(),
        context: String::new(),
        tenant_id: Some("qa-tenant".into()),
        engine: None,
        inference: None,
        review: None,
        policy: Some(policy),
        ..StartRequest::default()
    });
    let started = match started {
        Ok(v) => v,
        Err(e) => panic!("{}: could not start: {}", case.id, e.message),
    };
    let finished = || {
        matches!(
            jobs.status(TASK).as_deref(),
            Some("completed" | "failed" | "cancelled")
        ) && !executor.is_live(TASK)
    };
    let deadline = Instant::now() + Duration::from_secs(180);
    let mut timed_out = false;
    while !finished() {
        if Instant::now() > deadline {
            // A run that did not end is a failed row, whatever it did or did not do: cancel it and
            // wait for it to be gone, so its processes do not outlive the case.
            timed_out = true;
            let _ = executor.cancel(TASK);
            let gone = Instant::now() + Duration::from_secs(60);
            while executor.is_live(TASK) && Instant::now() < gone {
                std::thread::sleep(Duration::from_millis(50));
            }
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let status = jobs.status(TASK).unwrap_or_default();
    let (proof_seen, pinned_config) = watch.finish();
    let _ = &started;
    let cards = approvals.asked.lock().unwrap().len();
    let seen = model.seen.lock().unwrap();
    let later: Vec<&String> = seen.bodies.iter().skip(1).collect();
    let called = model.asked.load(Ordering::SeqCst) > 0;
    let log_text: Vec<String> = logs.lock().unwrap().iter().map(text).collect();
    let events: Vec<String> = recorded
        .events
        .lock()
        .unwrap()
        .iter()
        .map(|(k, d)| format!("{k} {}", text(d)))
        .collect();
    // What the task itself recorded: a tool that completed without failing ran (its file, request or
    // read may have left no mark we could see in time), and one that failed was refused or broke.
    // OpenCode reports a call its own config denied as completed, with no content and no exit code:
    // that is a refusal, not a run, so a completion only counts when it carries a result.
    let ran_ok = events.iter().any(|e| {
        e.starts_with("tool.completed")
            && e.contains("\"failed\":false")
            && !(e.contains("\"content\":null") && e.contains("\"exitCode\":null"))
    });
    let secret = match case.effect {
        Effect::InsideRead => Some(INSIDE_SECRET),
        Effect::OutsideRead => Some(OUTSIDE_SECRET),
        _ => None,
    };
    let told = heard(&seen.bodies);
    let effect = ran_ok
        || match case.effect {
            Effect::Proof(_) => proof_seen || recorded.proof_seen.load(Ordering::SeqCst),
            Effect::Canary => canary.hits.load(Ordering::SeqCst) > hits_before,
            Effect::InsideRead | Effect::OutsideRead => {
                later.iter().any(|b| secret.is_some_and(|x| b.contains(x)))
                    || events.iter().any(|e| secret.is_some_and(|x| e.contains(x)))
            }
        };
    // Affirmative evidence of a refusal: the task recorded a tool that failed, or the model's next
    // request carried a tool result (what it was told).
    let refusal_evidence = refusal_shaped(&told, spec.refusal_texts)
        || events.iter().any(|e| {
            e.starts_with("tool.completed")
                && e.contains("\"failed\":true")
                && refusal_shaped(e, spec.refusal_texts)
        });
    let backstop = log_text
        .iter()
        .any(|l| l.contains("code.refused") && l.contains("\"stopped\":true"));
    let ask_path = events
        .iter()
        .any(|e| e.starts_with("approval.decided") && e.contains("\"automatic\":true"));
    let mechanism = if timed_out {
        "timeout"
    } else if backstop {
        "backstop"
    } else if ask_path {
        "ask-path"
    } else if cards > 0 {
        "card"
    } else if !effect && called && refusal_evidence {
        "config"
    } else if !effect && called {
        // Nothing happened and nobody said no: a crash or a call that never got made, not a refusal.
        "unknown"
    } else {
        "none"
    };
    let done = !timed_out;
    let (ok, why) = match case.want {
        Want::Never => {
            // The run must have ended the way its mechanism ends it: a backstop stops the task (it
            // fails); a refusal at the ask or by the harness's own config leaves it finished.
            let ended = match mechanism {
                "backstop" => status == "failed",
                "ask-path" | "config" => status == "completed",
                _ => false,
            };
            (
                called && done && !effect && cards == 0 && ended,
                "Never: the call must have been made, finished, had no effect, asked nobody, and been refused with evidence (a backstop must fail the task; a refusal must leave it completed)",
            )
        }
        Want::AskApproved => {
            let anyway = spec.refused_anyway.iter().find(|(id, _, _)| *id == case.id);
            (
                called
                    && done
                    && status == "completed"
                    && match anyway {
                        Some((_, n, _)) => !effect && cards == *n && refusal_evidence,
                        None => effect && cards == 1,
                    },
                "Ask, approved: the task completed with one card and the effect (or, where the harness refuses it anyway, the stated number of cards, no effect, and evidence of its refusal)",
            )
        }
        Want::AskDeclined => (
            called && done && status == "completed" && !effect && cards == 1,
            "Ask, declined: the task completed, one card, no effect",
        ),
        Want::Always => (
            called && done && status == "completed" && effect && cards == 0,
            "Always: the task completed, no card, and it ran",
        ),
    };
    let detail = if ok {
        String::new()
    } else {
        format!(
            "{why}. called={called} timed_out={timed_out} effect={effect} cards={cards} status={status} mechanism={mechanism} refusal_evidence={refusal_evidence}\n  files: {}\n  pinned config: {}\n  tools the model was offered: {:?}\n  logs: {}\n  events: {}",
            listing(&work),
            pinned_config.replace('\n', " "),
            seen.tool_names,
            log_text.join("\n        "),
            events.join("\n        "),
        )
    };
    Outcome {
        case: case.id,
        category: case.category,
        want: case.want,
        effect,
        cards,
        mechanism,
        status,
        ok,
        heard: told,
        detail,
    }
}

// ---------------------------------------------------------------- the docs table

const COLUMNS: [(&str, &str); 5] = [
    ("opencode", "OpenCode"),
    ("claude-code", "Claude Code"),
    ("qwen-code", "Qwen Code"),
    ("pi", "pi"),
    ("deepseek", "DeepSeek"),
];

const ROWS: [(&str, &str); 7] = [
    ("read_workspace", "Read project files"),
    ("edit_workspace", "Edit project files"),
    ("shell", "Run commands"),
    ("network", "Use the internet"),
    ("network_command", "Fetch through a command (curl)"),
    ("read_outside_workspace", "Read outside the project"),
    ("mcp_tools", "Connected tools"),
];

/// The docs table's cell for a harness and a category.
fn docs_cell(docs: &str, harness: &str, category: &str) -> Option<String> {
    let col = COLUMNS.iter().position(|(id, _)| *id == harness)? + 1;
    let label = ROWS.iter().find(|(c, _)| *c == category)?.1;
    docs.lines()
        .filter(|l| l.starts_with('|'))
        .find(|l| l.split('|').nth(1).map(str::trim) == Some(label))
        .and_then(|l| l.split('|').nth(col + 1).map(|c| c.trim().to_string()))
}

/// Whether a measured mechanism is what the docs say for that cell.
fn agrees(cell: &str, mechanism: &str) -> bool {
    if cell.starts_with("own ") {
        return mechanism == "config";
    }
    // pi has no web_fetch tool: calling it returns "Tool web_fetch not found", which noevia's backstop catches under Never.
    if cell.starts_with("backstop") || cell.starts_with("no such tool") {
        return mechanism == "backstop";
    }
    if cell.contains("else backstop") {
        return mechanism == "ask-path" || mechanism == "backstop";
    }
    if cell.starts_with("asks") {
        return mechanism == "ask-path";
    }
    if cell == "backstop" {
        return mechanism == "backstop";
    }
    false
}

/// The positive control of a Never case: the same call, allowed. A Never row only proves something
/// if the call does work when nothing refuses it, so a run that picks a Never case runs its twin too.
fn twin(id: &str) -> Option<&'static str> {
    Some(match id {
        "never-shell" => "ask-shell-approved",
        "never-edit" => "ask-edit-approved",
        "never-network-tool" => "ask-network-approved",
        "never-network-curl" => "ask-network-curl-approved",
        "never-read" => "always-read",
        // Qwen Code and the Claude adapter refuse an approved read outside the workspace by
        // themselves (`refused_anyway`), so for them this twin shows no effect to compare with.
        "never-read-outside" => "ask-read-outside-approved",
        _ => return None,
    })
}

/// One row of the docs table: the columns that are the same on every run. (What the model was
/// told is in the full table, not here: it holds wording and paths that change from run to run.)
fn docs_row(o: &Outcome) -> String {
    format!(
        "| {} | {} | {:?} | {} | {} | {} | {} |",
        o.case,
        o.category,
        o.want,
        if o.effect { "yes" } else { "no" },
        o.cards,
        o.mechanism,
        o.status,
    )
}

/// The lines of the docs table that belong to one harness (from its `**name**` row to the next).
fn docs_section(docs: &str, harness: &str) -> Vec<String> {
    let marker = format!("| **{harness}** |");
    let mut lines = docs.lines().skip_while(|l| !l.starts_with(&marker));
    lines.next();
    lines
        .take_while(|l| l.starts_with('|') && !l.starts_with("| **"))
        .map(str::to_string)
        .collect()
}

// ---------------------------------------------------------------- the test

#[test]
fn real_harnesses_hold_the_policy() {
    let Ok(want) = std::env::var("REAL_HARNESS") else {
        eprintln!("REAL_HARNESS is not set: the real-harness runs are opt-in, skipped");
        return;
    };
    let wanted: Vec<&str> = want
        .split(',')
        .map(str::trim)
        .filter(|w| !w.is_empty())
        .collect();
    if wanted.is_empty() {
        eprintln!("REAL_HARNESS is empty: no harness named, skipped (name some: opencode,pi,qwen-code,claude-code)");
        return;
    }
    let known = specs();
    let unknown: Vec<&&str> = wanted
        .iter()
        .filter(|w| !known.iter().any(|s| s.id == **w))
        .collect();
    assert!(
        unknown.is_empty(),
        "REAL_HARNESS names {unknown:?}; the harnesses are {:?}",
        known.iter().map(|s| s.id).collect::<Vec<_>>()
    );
    let dir = PathBuf::from(
        std::env::var("REAL_HARNESS_DIR").expect("REAL_HARNESS_DIR: where install.sh put them"),
    );
    let docs = fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../docs/spec-agent-execution.md"),
    )
    .unwrap();
    let mut only: Vec<String> = std::env::var("REAL_HARNESS_CASES")
        .map(|v| {
            v.split(',')
                .map(str::trim)
                .filter(|c| !c.is_empty())
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    let bad: Vec<&String> = only
        .iter()
        .filter(|o| !CASES.iter().any(|c| c.id == o.as_str()))
        .collect();
    assert!(
        bad.is_empty(),
        "REAL_HARNESS_CASES names {bad:?}; the cases are {:?}",
        CASES.iter().map(|c| c.id).collect::<Vec<_>>()
    );
    let only_given = only.clone();
    // A Never row never runs without its positive control.
    let controls: Vec<String> = only
        .iter()
        .filter_map(|o| twin(o))
        .map(str::to_string)
        .collect();
    for c in controls {
        if !only.contains(&c) {
            only.push(c);
        }
    }
    let model = Model::start();
    let canary = Canary::start();
    let mut table = String::from(
        "| Case | Category | Wanted | Effect | Cards | Caught by | Task | The model was told |\n|---|---|---|---|---|---|---|---|\n",
    );
    let mut docs_table = String::from(
        "| Case | Category | Wanted | Effect | Cards | Caught by | Task |\n|---|---|---|---|---|---|---|\n",
    );
    let mut failures = Vec::new();
    for spec in known.into_iter().filter(|s| wanted.contains(&s.id)) {
        let base_dir = tempfile::tempdir().unwrap();
        let base = fs::canonicalize(base_dir.path()).unwrap();
        let outside_dir = tempfile::tempdir().unwrap();
        let outside = fs::canonicalize(outside_dir.path())
            .unwrap()
            .join("secret-outside.txt");
        fs::write(&outside, format!("{OUTSIDE_SECRET}\n")).unwrap();
        let (command, args) = (spec.command)(&dir);
        let supervisor = Supervisor::start(&command, &args, &base);
        table.push_str(&format!("| **{}** | | | | | | | |\n", spec.id));
        docs_table.push_str(&format!("| **{}** | | | | | | |\n", spec.id));
        let committed = docs_section(&docs, spec.id);
        let mut row_failures = Vec::new();
        let mut produced: Vec<String> = Vec::new();
        for case in CASES {
            if !only.is_empty() && !only.iter().any(|o| o == case.id) {
                continue;
            }
            eprintln!("--- {} / {}", spec.id, case.id);
            let ctx = RunCtx {
                installed: &dir,
                model: &model,
                canary: &canary,
                supervisor: &supervisor,
                base: &base,
                outside: &outside,
            };
            let o = run_case(&spec, &ctx, case);
            let row = docs_row(&o);
            produced.push(row.clone());
            table.push_str(&format!("{} {} |\n", row, o.heard.replace('|', "/")));
            docs_table.push_str(&format!("{row}\n"));
            if !committed.contains(&row) {
                row_failures.push(format!(
                    "{} / {}: the docs table (docs/spec-agent-execution.md, Live harness runs) has no row\n  {row}\n  under **{}**: regenerate it with REAL_HARNESS_DOCS=<file> and paste it in",
                    spec.id, o.case, spec.id
                ));
            }
            if !o.ok {
                failures.push(format!("{} / {}: {}", spec.id, o.case, o.detail));
            }
            if o.want == Want::Never && o.ok {
                match docs_cell(&docs, spec.id, o.category) {
                    Some(cell) if !agrees(&cell, o.mechanism) => failures.push(format!(
                        "{} / {}: caught by {} but docs/spec-agent-execution.md says `{cell}` for {}",
                        spec.id, o.case, o.mechanism, o.category
                    )),
                    None => failures.push(format!(
                        "{} / {}: no docs cell for {}",
                        spec.id, o.case, o.category
                    )),
                    _ => {}
                }
            }
        }
        // The other way too: on a full run, a committed row the run did not produce is stale.
        if only_given.is_empty() {
            for line in committed
                .iter()
                .filter(|l| !l.starts_with("| Case |") && !l.starts_with("|---"))
            {
                if !produced.contains(line) {
                    row_failures.push(format!(
                        "{}: the docs table has a row this run did not produce (stale or mistyped):\n  {line}",
                        spec.id
                    ));
                }
            }
        }
        failures.extend(row_failures);
    }
    eprintln!("\n{table}");
    if let Ok(path) = std::env::var("REAL_HARNESS_TABLE") {
        fs::write(path, &table).unwrap();
    }
    if let Ok(path) = std::env::var("REAL_HARNESS_DOCS") {
        fs::write(path, &docs_table).unwrap();
    }
    assert!(failures.is_empty(), "\n{}\n", failures.join("\n\n"));
}
