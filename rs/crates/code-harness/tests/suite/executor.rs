//! crates/code-harness executor: whole Code task runs core's own code-harness.cjs `start` made in
//! tests/fixtures/executor-node.v1.json (tools/gen-executor-fixtures.cjs: jobs.cjs, code-workspace,
//! the pin files and code-acp over TCP against a scripted fake sandbox, a stub egress), replayed
//! through the Rust executor on server-projects' task store, the code-workspace port and code-acp,
//! against the same fake sandbox: the journal file, the workspace record, the egress calls, the
//! approval cards, the log lines and every line the sandbox received must match. The fixture's
//! `engineHosts` (Node's URL parser on engine addresses) are compared with `engine_host`.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

use crate::added::without_added;
use code_acp::Transport;
use code_harness::executor::{
    engine_host, Approvals, Deps, Egress, Engine, Executor, Fail, Jobs, Lease, StartRequest,
    INFERENCE_PAUSED,
};
use code_harness::session::Ended;
use code_workspace::{chown_tree, git::Git, Options as WsOptions, Workspaces};
use js_json::{wtf16, JValue};
use server_projects::task_store::{NewJob, Options as StoreOptions, Store};
use std::collections::VecDeque;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::net::{Shutdown, TcpListener};
use std::path::Path;
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

const FIXTURE: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/fixtures/executor-node.v1.json"
);
const TASK: &str = "00000000-0000-4000-8000-0000000000bb";

fn text(v: &JValue) -> String {
    wtf16::stringify(v).unwrap()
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
        .env("GIT_AUTHOR_DATE", "2026-01-01T00:00:00Z")
        .env("GIT_COMMITTER_DATE", "2026-01-01T00:00:00Z")
        .status()
        .unwrap()
        .success();
    assert!(ok, "git {args:?}");
}

struct StoreJobs(Store);

fn fail(r: server_projects::task_store::Refusal) -> Fail {
    Fail::new(r.status, r.message)
}

impl Jobs for StoreJobs {
    fn create(&self, project_id: Option<&str>, capabilities: &[String]) -> Result<String, Fail> {
        self.0
            .create(NewJob {
                kind: "code",
                project_id,
                parent_id: None,
                capabilities,
            })
            .map_err(fail)
    }
    fn append(&self, id: &str, kind: &str, data: JValue) -> Result<(), Fail> {
        self.0.append(id, kind, data).map(|_| ()).map_err(fail)
    }
    fn status(&self, id: &str) -> Option<String> {
        self.0
            .get(id)
            .ok()
            .flatten()
            .and_then(|j| j.status.as_str().map(str::to_string))
    }
    fn get(&self, id: &str) -> Option<JValue> {
        let job = self.0.get(id).ok().flatten()?;
        Some(code_harness::pipeline_host::job_value(&job))
    }
}

struct StubEgress {
    calls: Mutex<Vec<JValue>>,
    revoke: JValue,
    fails: bool,
    grant_null: bool,
}

impl Egress for StubEgress {
    fn endpoint(&self) -> Option<String> {
        Some("egress:3128".into())
    }
    fn grant(&self, task_id: &str, domains: &[String]) -> Result<JValue, Fail> {
        self.calls.lock().unwrap().push(JValue::obj([(
            "grant",
            JValue::obj([
                ("taskId", JValue::Str(task_id.into())),
                (
                    "domains",
                    JValue::Arr(domains.iter().map(|d| JValue::Str(d.clone())).collect()),
                ),
            ]),
        )]));
        if self.grant_null {
            return Ok(JValue::Null);
        }
        Ok(JValue::obj([
            ("token", JValue::Str("qa-token".into())),
            ("id", JValue::Str("qa-grant".into())),
        ]))
    }
    fn revoke(&self, grant: &JValue) -> Result<JValue, Fail> {
        self.calls
            .lock()
            .unwrap()
            .push(JValue::obj([("revoke", grant.get("id").clone())]));
        if self.fails {
            return Err(Fail::new(None, "QA egress down"));
        }
        Ok(self.revoke.clone())
    }
    fn forget(&self, grant: &JValue, snapshot_id: &str) -> Result<JValue, Fail> {
        self.calls.lock().unwrap().push(JValue::obj([(
            "forget",
            JValue::Arr(vec![
                grant.get("id").clone(),
                JValue::Str(snapshot_id.into()),
            ]),
        )]));
        Ok(JValue::obj([("confirmed", JValue::Bool(true))]))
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

/// The fake sandbox: plays the script on the first connection; the lines it received.
fn sandbox(
    script: Vec<JValue>,
    on_cancel: Box<dyn Fn() + Send>,
    pinned: Arc<Mutex<String>>,
) -> (u16, std::thread::JoinHandle<Vec<String>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let handle = std::thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(20)))
            .unwrap();
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        let mut writer = stream.try_clone().unwrap();
        let mut lines = Vec::new();
        for step in script {
            if step.get("expect").as_bool() == Some(true) {
                let mut l = String::new();
                reader.read_line(&mut l).unwrap();
                lines.push(l.strip_suffix('\n').unwrap_or(&l).to_string());
                // The first line says where the agent starts: the config pinned for it is there now.
                if lines.len() == 1 {
                    let cwd = wtf16::parse(&lines[0])
                        .ok()
                        .and_then(|v| v.get("cwd").as_str().map(str::to_string));
                    if let Some(cwd) = cwd {
                        let file = Path::new(&cwd).join("opencode.json");
                        *pinned.lock().unwrap() = fs::read_to_string(file).unwrap_or_default();
                    }
                }
            } else if let Some(chunk) = step.get("send").as_str() {
                std::thread::sleep(Duration::from_millis(5));
                writer.write_all(chunk.as_bytes()).unwrap();
            } else if step.get("close").as_bool() == Some(true) {
                stream.shutdown(Shutdown::Both).unwrap();
            } else if step.get("cancel").as_bool() == Some(true) {
                std::thread::sleep(Duration::from_millis(20));
                on_cancel();
            } else if step.get("expectClose").as_bool() == Some(true) {
                // Whatever noevia still sends before it closes is recorded, as Node's sandbox does.
                loop {
                    let mut l = String::new();
                    if reader.read_line(&mut l).unwrap_or(0) == 0 {
                        break;
                    }
                    lines.push(l.strip_suffix('\n').unwrap_or(&l).to_string());
                }
            }
        }
        lines
    });
    (port, handle)
}

fn norm(v: &JValue, tree: &str, base: &str) -> JValue {
    let mut t = text(v).replace(tree, "<TREE>").replace(base, "<BASE>");
    for key in ["uid", "gid"] {
        let pat = format!("\"{key}\":");
        let mut out = String::new();
        let mut rest = t.as_str();
        while let Some(i) = rest.find(&pat) {
            out.push_str(&rest[..i + pat.len()]);
            rest = &rest[i + pat.len()..];
            let digits = rest.chars().take_while(char::is_ascii_digit).count();
            if digits > 0 {
                out.push_str(&format!("\"<{key}>\""));
                rest = &rest[digits..];
            }
        }
        out.push_str(rest);
        t = out;
    }
    wtf16::parse(&t).unwrap()
}

#[test]
fn every_node_task_run_replays() {
    let f = wtf16::parse(&fs::read_to_string(FIXTURE).unwrap()).unwrap();
    let JValue::Obj(all) = f.get("scenarios") else {
        panic!()
    };
    for (name, sc) in all {
        replay(&f, name, sc, None);
    }
}

/// #4089: the person's permission profile reaches the session of a real task: with a Never for
/// commands, the recorded run that asked about a command is refused without a card, and the task
/// still ends; with a profile that cannot be read, the card is still asked.
#[test]
fn the_persons_profile_reaches_the_task_session() {
    use code_actions::policy::{Known, Profile};
    use std::sync::atomic::AtomicUsize;
    let f = wtf16::parse(&fs::read_to_string(FIXTURE).unwrap()).unwrap();
    let sc = f.get("scenarios").get("completes");
    let reads = Arc::new(AtomicUsize::new(0));
    let counted = reads.clone();
    let never_shell: code_harness::executor::PolicyLookup = Arc::new(move || {
        counted.fetch_add(1, Ordering::SeqCst);
        Known::Profile(Profile::from_rows([("code:shell", "block")]))
    });
    let asked = replay(&f, "completes", sc, Some(never_shell));
    assert!(
        asked.is_empty(),
        "a Never for commands is refused without a card: {asked:?}"
    );
    assert!(
        reads.load(Ordering::SeqCst) > 0,
        "the session read the profile"
    );
    let unreadable: code_harness::executor::PolicyLookup = Arc::new(|| Known::Unreadable);
    let asked = replay(&f, "completes", sc, Some(unreadable));
    assert_eq!(asked.len(), 1, "an unreadable profile still asks");
}

/// #4089: what a person set to Never reaches the harness itself: the `opencode.json` written for
/// the task denies it, and so does the permission list the agent is sent when the session opens;
/// with nothing set to Never both still only ask about edits, commands and fetches.
#[test]
fn a_never_reaches_the_files_the_harness_is_given() {
    use code_actions::policy::{Known, Profile};
    let f = wtf16::parse(&fs::read_to_string(FIXTURE).unwrap()).unwrap();
    let sc = f.get("scenarios").get("completes");
    let run = |rows: &'static [(&'static str, &'static str)]| {
        let seen = Mutex::new(Vec::new());
        let lookup: code_harness::executor::PolicyLookup =
            Arc::new(move || Known::Profile(Profile::from_rows(rows.iter().copied())));
        replay_capturing(&f, "completes", sc, Some(lookup), &seen);
        seen.into_inner().unwrap()
    };
    let never = run(&[
        ("code:shell", "block"),
        ("code:read_workspace", "block"),
        ("code:network", "block"),
    ]);
    let (sent, pinned) = (&never[0], &never[1]);
    for denied in [
        "\"bash\":\"deny\"",
        "\"read\":\"deny\"",
        "\"webfetch\":\"deny\"",
    ] {
        assert!(
            pinned.replace([' ', '\n'], "").contains(denied),
            "{denied} is not in the pinned opencode.json: {pinned}"
        );
        assert!(
            sent.contains(denied),
            "{denied} is not sent to the agent: {sent}"
        );
    }
    let nothing = run(&[]);
    assert!(!nothing[1].contains("deny"), "{}", nothing[1]);
    assert!(!nothing[0].contains("\"deny\""), "{}", nothing[0]);
}

/// One recorded run through a real executor and the fake sandbox. With `policy` `None` every
/// answer is compared with Node's; with one, the run is only played and the cards asked returned.
fn replay(
    f: &JValue,
    name: &str,
    sc: &JValue,
    policy: Option<code_harness::executor::PolicyLookup>,
) -> Vec<JValue> {
    replay_capturing(f, name, sc, policy, &Mutex::new(Vec::new()))
}

/// [`replay`], also handing back what the harness was given: the lines the agent's side of the
/// socket received and the `opencode.json` pinned into the task's working tree.
fn replay_capturing(
    f: &JValue,
    name: &str,
    sc: &JValue,
    policy: Option<code_harness::executor::PolicyLookup>,
    capture: &Mutex<Vec<String>>,
) -> Vec<JValue> {
    {
        eprintln!("scenario {name}");
        let dir = tempfile::tempdir().unwrap();
        let base = fs::canonicalize(dir.path()).unwrap();
        let b = base.to_str().unwrap().to_string();
        let repo = base.join("qa-repo");
        fs::create_dir_all(&repo).unwrap();
        git(&repo, &["init", "-q", "--template=", "-b", "main"]);
        fs::write(repo.join("a.txt"), "qa a\n").unwrap();
        git(&repo, &["add", "."]);
        git(&repo, &["commit", "-qm", "QA first"]);
        let tenant = base.join("tenant");
        fs::create_dir_all(&tenant).unwrap();
        let store = Store::with(
            &tenant,
            StoreOptions {
                kinds: Some(vec!["code".into()]),
                durable: false,
                retain_ms: 14.0 * 86_400_000.0,
                max_jobs: 50,
            },
            Box::new(|| 5000.0),
            Box::new(|| TASK.to_string()),
        );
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
        let egress_spec = sc.get("egress");
        let egress: Option<Arc<StubEgress>> = match egress_spec {
            JValue::Null => None,
            v => Some(Arc::new(StubEgress {
                calls: Mutex::new(Vec::new()),
                revoke: v.clone(),
                fails: v.as_str() == Some("fails"),
                grant_null: sc.get("grantNull").as_bool() == Some(true),
            })),
        };
        let strings = |k: &str| -> Vec<String> {
            match sc.get(k) {
                JValue::Arr(a) => a.iter().map(|x| x.as_str().unwrap().to_string()).collect(),
                _ => Vec::new(),
            }
        };
        let approvals = Arc::new(Scripted {
            answers: Mutex::new(strings("answers").into()),
            asked: Mutex::new(Vec::new()),
        });
        let logs = Arc::new(Mutex::new(Vec::<JValue>::new()));
        let JValue::Arr(script) = sc.get("script") else {
            panic!()
        };
        let slot: Arc<OnceLock<Arc<Executor>>> = Arc::new(OnceLock::new());
        let canceller = slot.clone();
        // Node's generator opens no sandbox for a task that cannot start.
        // Node's sandbox heard nothing: the run never connected, so none is opened here either.
        let connects = matches!(sc.get("sandboxLines"), JValue::Arr(l) if !l.is_empty());
        let pinned = Arc::new(Mutex::new(String::new()));
        let sandboxed = (!script.is_empty() && connects).then(|| {
            sandbox(
                script.clone(),
                Box::new(move || canceller.get().unwrap().cancel(TASK).unwrap()),
                pinned.clone(),
            )
        });
        let port = sandboxed.as_ref().map_or(9, |(p, _)| *p);
        let sink = logs.clone();
        let engine = match sc.get("engine") {
            JValue::Obj(_) => {
                let e = sc.get("engine");
                Engine {
                    base_url: e.get("baseUrl").as_str().map(str::to_string),
                    api_key: e.get("apiKey").as_str().map(str::to_string),
                    model: e.get("model").as_str().map(str::to_string),
                    context_tokens: e.get("contextTokens").as_num(),
                }
            }
            _ => Engine {
                base_url: Some("http://qa-engine.invalid:8080/v1".into()),
                api_key: Some("qa-engine-key".into()),
                model: Some("qa-model".into()),
                context_tokens: Some(8192.0),
            },
        };
        let jobs = Arc::new(StoreJobs(store));
        let executor = Executor::new(Deps {
            turn_times: None,
            jobs: jobs.clone(),
            workspaces: workspaces.clone(),
            egress: egress.clone().map(|e| e as Arc<dyn Egress>),
            approvals: approvals.clone(),
            engine: Box::new(move || engine.clone()),
            transport: Some(Transport::Socket(format!("127.0.0.1:{port}"))),
            log: Box::new(move |e| sink.lock().unwrap().push(e)),
            now: Box::new(|| 5000.0),
            inference: None,
            guard: Box::new(|| false),
            owner: None,
            base_path: f.get("env").get("PATH").as_str().map(str::to_string),
            base_lang: f.get("env").get("LANG").as_str().map(str::to_string),
        });
        let _ = slot.set(executor.clone());
        let started = executor.start(StartRequest {
            project_id: Some("qa-project".into()),
            repo_path: repo.to_str().unwrap().to_string(),
            prompt: sc
                .get("prompt")
                .as_str()
                .unwrap_or("Write NEW.md for the QA test.")
                .to_string(),
            capabilities: strings("capabilities"),
            domains: strings("domains"),
            harness: "opencode".into(),
            model: None,
            sandbox_kind: "sandbox".into(),
            prompt_preparation: "direct".into(),
            context: String::new(),
            tenant_id: Some("qa-tenant".into()),
            engine: None,
            inference: None,
            review: None,
            // A run compared with Node is a person who has chosen nothing: a missing lookup asks about everything.
            policy: policy
                .clone()
                .or_else(|| Some(code_harness::executor::default_policy())),
            ..StartRequest::default()
        });
        let started = match started {
            Ok(v) => v,
            Err(e) => JValue::obj([("error", JValue::Str(e.message))]),
        };
        let deadline = Instant::now() + Duration::from_secs(30);
        while started.get("error").as_str().is_none()
            && !matches!(
                jobs.status(TASK).as_deref(),
                Some("completed" | "failed" | "cancelled")
            )
            || executor.is_live(TASK)
        {
            assert!(Instant::now() < deadline, "{name}: the task never ended");
            std::thread::sleep(Duration::from_millis(10));
        }
        let lines = sandboxed
            .map(|(_, t)| t.join().unwrap())
            .unwrap_or_default();
        if policy.is_some() {
            let mut seen = capture.lock().unwrap();
            seen.push(lines.join("\n"));
            seen.push(pinned.lock().unwrap().clone());
            return approvals.asked.lock().unwrap().clone();
        }
        // Node's recorder learns the tree only when the agent connects (`connect`'s `cwd`).
        let tree = started
            .get("workspace")
            .as_str()
            .filter(|_| connects)
            .unwrap_or("\u{0}no tree\u{0}")
            .to_string();
        assert_eq!(
            text(&norm(&started, &tree, &b)),
            text(sc.get("started")),
            "{name}: started"
        );
        let rows = fs::read_to_string(tenant.join("jobs").join(format!("{TASK}.jsonl")));
        let record =
            fs::read_to_string(tenant.join("code-workspaces").join(format!("{TASK}.json")));
        let JValue::Arr(want) = sc.get("journal") else {
            assert!(sc.get("journal").is_nullish(), "{name}");
            assert!(
                rows.is_err() && record.is_err(),
                "{name}: a task that never started left files"
            );
            assert!(
                lines.is_empty() && logs.lock().unwrap().is_empty(),
                "{name}"
            );
            return Vec::new();
        };
        let journal: Vec<JValue> = rows
            .unwrap()
            .lines()
            .map(|l| norm(&without_added(&wtf16::parse(l).unwrap()), &tree, &b))
            .collect();
        if std::env::var("QA_SHOW").is_ok() {
            for r in &journal {
                eprintln!(
                    "{name} rust: {} {}",
                    text(r.get("seq")),
                    text(r.get("type"))
                );
            }
        }
        for (i, (got, want)) in journal.iter().zip(want.iter()).enumerate() {
            assert_eq!(text(got), text(want), "{name}: journal row {}", i + 1);
        }
        assert_eq!(journal.len(), want.len(), "{name}: journal length");
        let record = wtf16::parse(&record.unwrap()).unwrap();
        assert_eq!(
            text(&norm(&record, &tree, &b)),
            text(sc.get("record")),
            "{name}: workspace record"
        );
        let calls = JValue::Arr(
            egress
                .map(|e| e.calls.lock().unwrap().clone())
                .unwrap_or_default(),
        );
        assert_eq!(
            text(&calls),
            text(sc.get("egressCalls")),
            "{name}: egress calls"
        );
        let asked = JValue::Arr(approvals.asked.lock().unwrap().clone());
        assert_eq!(
            text(&norm(&without_added(&asked), &tree, &b)),
            text(sc.get("asked")),
            "{name}: approval cards"
        );
        let logged = JValue::Arr(logs.lock().unwrap().clone());
        assert_eq!(
            text(&norm(&logged, &tree, &b)),
            text(sc.get("logs")),
            "{name}: log lines"
        );
        let sent: Vec<JValue> = lines
            .iter()
            .map(|l| norm(&JValue::Str(l.clone()), &tree, &b))
            .collect();
        assert_eq!(
            text(&JValue::Arr(sent)),
            text(sc.get("sandboxLines")),
            "{name}: what the sandbox received"
        );
        Vec::new()
    }
}

#[test]
fn engine_hosts_are_what_nodes_url_parser_makes_of_them() {
    let f = wtf16::parse(&fs::read_to_string(FIXTURE).unwrap()).unwrap();
    let JValue::Arr(rows) = f.get("engineHosts") else {
        panic!()
    };
    assert!(rows.len() > 10);
    for row in rows {
        let JValue::Arr(pair) = row else { panic!() };
        let base = pair[0].as_str().unwrap();
        assert_eq!(
            engine_host(Some(base)),
            pair[1].as_str().unwrap(),
            "{base:?}"
        );
    }
    assert_eq!(engine_host(None), "");
}

struct Held(Arc<AtomicBool>);

impl code_harness::executor::Holding for Held {}

impl Drop for Held {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

/// code-service.cjs `leased` (not recordable through code-harness.cjs alone): a refused lease
/// fails the job with INFERENCE_PAUSED's words and gives the claim back; start still answers.
/// A granted lease is held until the run has ended.
#[test]
fn the_inference_lease_is_taken_before_the_run_and_held_until_it_ends() {
    for refuse in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let base = fs::canonicalize(dir.path()).unwrap();
        let repo = base.join("qa-repo");
        fs::create_dir_all(&repo).unwrap();
        git(&repo, &["init", "-q", "--template=", "-b", "main"]);
        fs::write(repo.join("a.txt"), "qa a\n").unwrap();
        git(&repo, &["add", "."]);
        git(&repo, &["commit", "-qm", "QA first"]);
        let tenant = base.join("tenant");
        fs::create_dir_all(&tenant).unwrap();
        let store = Store::with(
            &tenant,
            StoreOptions {
                kinds: Some(vec!["code".into()]),
                durable: false,
                retain_ms: 14.0 * 86_400_000.0,
                max_jobs: 50,
            },
            Box::new(|| 5000.0),
            Box::new(|| TASK.to_string()),
        );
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
        // The agent answers the prompt only once the test has looked at the lease.
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let (go, wait) = std::sync::mpsc::channel::<()>();
        let agent = std::thread::spawn(move || {
            if refuse {
                return;
            }
            let (stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(20)))
                .unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut writer = stream;
            let mut l = String::new();
            let mut next = |reader: &mut BufReader<std::net::TcpStream>| {
                l.clear();
                reader.read_line(&mut l).unwrap();
            };
            next(&mut reader);
            next(&mut reader);
            writer
                .write_all(b"{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{\"protocolVersion\":1}}\n")
                .unwrap();
            next(&mut reader);
            writer
                .write_all(b"{\"jsonrpc\":\"2.0\",\"id\":2,\"result\":{\"sessionId\":\"qa\"}}\n")
                .unwrap();
            next(&mut reader);
            wait.recv_timeout(Duration::from_secs(20)).unwrap();
            writer
                .write_all(
                    b"{\"jsonrpc\":\"2.0\",\"id\":3,\"result\":{\"stopReason\":\"end_turn\"}}\n",
                )
                .unwrap();
            let mut rest = String::new();
            let _ = reader.read_line(&mut rest);
        });
        let held = Arc::new(AtomicBool::new(false));
        let lease_flag = held.clone();
        let jobs = Arc::new(StoreJobs(store));
        let executor = Executor::new(Deps {
            turn_times: None,
            jobs: jobs.clone(),
            workspaces: workspaces.clone(),
            egress: None,
            approvals: Arc::new(Scripted {
                answers: Mutex::new(VecDeque::new()),
                asked: Mutex::new(Vec::new()),
            }),
            engine: Box::new(|| Engine {
                base_url: Some("http://qa-engine.invalid:8080/v1".into()),
                api_key: Some("qa-engine-key".into()),
                model: Some("qa-model".into()),
                context_tokens: Some(8192.0),
            }),
            transport: Some(Transport::Socket(format!("127.0.0.1:{port}"))),
            log: Box::new(|_| {}),
            now: Box::new(|| 5000.0),
            inference: Some(Box::new(move || {
                if refuse {
                    return Err(Fail::new(Some(503), "the gate is held"));
                }
                lease_flag.store(true, Ordering::SeqCst);
                Ok(Box::new(Held(lease_flag.clone())) as Lease)
            })),
            guard: Box::new(|| false),
            owner: None,
            base_path: None,
            base_lang: None,
        });
        let started = executor
            .start(StartRequest {
                project_id: Some("qa-project".into()),
                repo_path: repo.to_str().unwrap().to_string(),
                prompt: "QA lease task".into(),
                capabilities: vec!["read_repository".into()],
                harness: "opencode".into(),
                sandbox_kind: "sandbox".into(),
                prompt_preparation: "direct".into(),
                ..StartRequest::default()
            })
            .unwrap();
        assert_eq!(started.get("taskId").as_str(), Some(TASK));
        let record = || {
            wtf16::parse(
                &fs::read_to_string(tenant.join("code-workspaces").join(format!("{TASK}.json")))
                    .unwrap(),
            )
            .unwrap()
        };
        if refuse {
            assert_eq!(jobs.status(TASK).as_deref(), Some("failed"));
            let job = jobs.0.get(TASK).unwrap().unwrap();
            assert_eq!(job.error.as_str(), Some(INFERENCE_PAUSED));
            assert!(!executor.is_live(TASK));
            assert_eq!(record().get("status").as_str(), Some("released"));
        } else {
            // Live from the moment start answers, and holding the lease while it runs.
            assert!(executor.is_live(TASK));
            assert!(held.load(Ordering::SeqCst));
            go.send(()).unwrap();
            let deadline = Instant::now() + Duration::from_secs(30);
            while executor.is_live(TASK) {
                assert!(Instant::now() < deadline, "the task never ended");
                std::thread::sleep(Duration::from_millis(10));
            }
            assert_eq!(jobs.status(TASK).as_deref(), Some("completed"));
            let deadline = Instant::now() + Duration::from_secs(5);
            while held.load(Ordering::SeqCst) {
                assert!(
                    Instant::now() < deadline,
                    "the lease was kept after the run"
                );
                std::thread::sleep(Duration::from_millis(10));
            }
        }
        agent.join().unwrap();
    }
}

/// #3869 review: the production setting (`turn_times: Some(zone)`) puts the line in front of the step's prompt,
/// in the requester's zone and with the requester's send time; a request that names none gets "not stated" and the
/// server's zone; the replay setting (`None`) leaves the prompt as it was.
#[test]
fn turn_times_state_the_requesters_zone_and_send_time() {
    use code_harness::executor::{run_prompt, StartRequest};
    // 2026-12-14T09:21:03Z
    const T: i64 = 1_797_240_063_000;
    let named = StartRequest {
        client_sent_at: Some(T - 2_000),
        time_zone: Some("Australia/Sydney".into()),
        received_ms: Some(T),
        ..StartRequest::default()
    };
    let got = run_prompt("do it", &named, Some("Europe/Berlin"), T + 500, T + 3_000);
    assert_eq!(
        got,
        "Turn times (Australia/Sydney, UTC+11:00): sent 2026-12-14 20:21:01 +11:00; received 2026-12-14 20:21:03 +11:00; processing started 2026-12-14 20:21:06 +11:00.\n\ndo it"
    );
    let bare = StartRequest::default();
    let got = run_prompt("do it", &bare, Some("Europe/Berlin"), T, T + 1_000);
    assert!(got.starts_with("Turn times (Europe/Berlin, UTC+01:00): sent not stated (the client sent no time); received 2026-12-14 10:21:03 +01:00;"), "{got}");
    assert_eq!(run_prompt("do it", &named, None, T, T), "do it");
}

/// Counts who was asked for a grant.
struct Asked(std::sync::atomic::AtomicUsize);

impl Egress for Asked {
    fn endpoint(&self) -> Option<String> {
        None
    }
    fn grant(&self, _: &str, _: &[String]) -> Result<JValue, Fail> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Ok(JValue::obj([("token", JValue::Str("qa-token".into()))]))
    }
    fn revoke(&self, _: &JValue) -> Result<JValue, Fail> {
        Ok(JValue::Null)
    }
    fn forget(&self, _: &JValue, _: &str) -> Result<JValue, Fail> {
        Ok(JValue::Null)
    }
}

/// A planned task claims its run on a thread of its own, long after the request that started it: the grant
/// is still asked for as that request's caller, when the host gave one.
#[test]
fn a_planned_runs_grant_is_asked_for_by_the_starts_own_caller() {
    use code_harness::pipeline_host::PipeHarness;
    use code_pipeline::driver::Harness as _;
    let dir = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(dir.path()).unwrap();
    let repo = base.join("qa-repo");
    fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q", "--template=", "-b", "main"]);
    git(&repo, &["commit", "-q", "--allow-empty", "-m", "QA first"]);
    let tenant = base.join("tenant");
    fs::create_dir_all(&tenant).unwrap();
    let store = Store::with(
        &tenant,
        StoreOptions {
            kinds: Some(vec!["code".into()]),
            durable: false,
            retain_ms: 86_400_000.0,
            max_jobs: 50,
        },
        Box::new(|| 5000.0),
        Box::new(|| TASK.to_string()),
    );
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
    let (nobody, caller) = (Arc::new(Asked(0.into())), Arc::new(Asked(0.into())));
    let executor = Executor::new(Deps {
        turn_times: None,
        jobs: Arc::new(StoreJobs(store)),
        workspaces,
        egress: Some(nobody.clone()),
        approvals: Arc::new(Scripted {
            answers: Mutex::new(VecDeque::new()),
            asked: Mutex::new(Vec::new()),
        }),
        engine: Box::new(Engine::default),
        transport: None,
        log: Box::new(|_| {}),
        now: Box::new(|| 5000.0),
        inference: None,
        guard: Box::new(|| false),
        owner: None,
        base_path: None,
        base_lang: None,
    });
    let claim = |task: &str, grants: Option<Arc<dyn Egress>>| {
        let harness = PipeHarness::new(executor.clone(), None, false).with_grants(grants);
        let list = |v: &str| JValue::Arr(vec![JValue::Str(v.into())]);
        let req = JValue::obj([
            ("taskId", JValue::Str(task.into())),
            ("repoPath", JValue::Str(repo.to_str().unwrap().into())),
            ("harness", JValue::Str("opencode".into())),
            ("capabilities", list("network")),
            ("domains", list("example.com")),
        ]);
        std::thread::spawn(move || harness.claim_run(&req).map(|_| ()).map_err(|e| e.message))
            .join()
            .unwrap()
            .unwrap();
        [&nobody, &caller].map(|e| e.0.load(Ordering::SeqCst))
    };
    let other = "00000000-0000-4000-8000-0000000000cc";
    assert_eq!(claim(TASK, Some(caller.clone())), [0, 1]);
    assert_eq!(claim(other, None), [1, 1], "without one, as before");
}
