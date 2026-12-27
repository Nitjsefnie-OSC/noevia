//! crates/code-harness review gate: direct Code tasks with the Planner review on, run by core's own
//! code-harness.cjs `start` with code-review.cjs `createPlannerReview` over a scripted role engine
//! (tests/fixtures/review-gate-node.v1.json, tools/gen-review-gate-fixtures.cjs), replayed through
//! the Rust executor with the same fake sandbox and an equivalent role engine: the journal file, the
//! approval cards (the `review_change` card among them), the harness log, the reviewer's log, every
//! pin and call (with the bounded review state) and what the sandbox received must match.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

use crate::added::without_added;
use code_acp::Transport;
use code_actions::policy::{Known, Profile};
use code_harness::executor::{Approvals, Deps, Egress, Engine, Executor, Fail, Jobs};
use code_harness::executor::{PolicyLookup, StartRequest};
use code_harness::review_gate::{self, PlannerReview, ReviewRoles, Reviewer};
use code_harness::session::Ended;
use code_pipeline::driver::{self, Signal};
use code_pipeline::RoleFail;
use code_workspace::{chown_tree, git::Git, Options as WsOptions, Workspaces};
use js_json::{wtf16, JValue};
use server_projects::task_store::{NewJob, Options as StoreOptions, Store};
use std::collections::VecDeque;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::path::Path;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

const FIXTURE: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/fixtures/review-gate-node.v1.json"
);
const TASK: &str = "00000000-0000-4000-8000-0000000000bb";

type Log = Arc<Mutex<Vec<JValue>>>;

fn text(v: &JValue) -> String {
    wtf16::stringify(v).unwrap()
}

fn s(t: &str) -> JValue {
    JValue::Str(t.into())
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

impl Jobs for StoreJobs {
    fn create(&self, project_id: Option<&str>, capabilities: &[String]) -> Result<String, Fail> {
        self.0
            .create(NewJob {
                kind: "code",
                project_id,
                parent_id: None,
                capabilities,
            })
            .map_err(|r| Fail::new(r.status, r.message))
    }
    fn append(&self, id: &str, kind: &str, data: JValue) -> Result<(), Fail> {
        self.0
            .append(id, kind, data)
            .map(|_| ())
            .map_err(|r| Fail::new(r.status, r.message))
    }
    fn status(&self, id: &str) -> Option<String> {
        let job = self.0.get(id).ok().flatten()?;
        job.status.as_str().map(str::to_string)
    }
    fn get(&self, id: &str) -> Option<JValue> {
        let job = self.0.get(id).ok().flatten()?;
        Some(code_harness::pipeline_host::job_value(&job))
    }
}

struct StubEgress(JValue);

impl Egress for StubEgress {
    fn endpoint(&self) -> Option<String> {
        Some("egress:3128".into())
    }
    fn grant(&self, _task_id: &str, _domains: &[String]) -> Result<JValue, Fail> {
        Ok(JValue::obj([
            ("token", s("qa-token")),
            ("id", s("qa-grant")),
        ]))
    }
    fn revoke(&self, _grant: &JValue) -> Result<JValue, Fail> {
        Ok(self.0.clone())
    }
    fn forget(&self, _grant: &JValue, _snapshot: &str) -> Result<JValue, Fail> {
        Ok(JValue::obj([("confirmed", JValue::Bool(true))]))
    }
}

struct Scripted {
    answers: Mutex<VecDeque<String>>,
    asked: Log,
    executor: Arc<OnceLock<Arc<Executor>>>,
}

impl Approvals for Scripted {
    fn ask(&self, request: &JValue, ended: &Arc<Ended>) -> String {
        self.asked.lock().unwrap().push(request.clone());
        let next = self.answers.lock().unwrap().pop_front();
        let answer = next.unwrap_or_else(|| "deny".into());
        if answer != "cancel" {
            return answer;
        }
        // The person cancels the task while this card waits: it is refused as `aborted`.
        self.executor.get().unwrap().cancel(TASK).unwrap();
        let deadline = Instant::now() + Duration::from_secs(20);
        while !ended.is_ended() {
            assert!(Instant::now() < deadline, "the card never ended");
            std::thread::sleep(Duration::from_millis(5));
        }
        "aborted".into()
    }
}

/// The scripted role engine: `pinModel({ taskId })` and its session's `call`.
struct QaRoles {
    sc: JValue,
    calls: Log,
    executor: Arc<OnceLock<Arc<Executor>>>,
}

impl ReviewRoles for QaRoles {
    fn pin(&self, task_id: &str) -> Result<Arc<dyn driver::Session>, RoleFail> {
        let pin = JValue::obj([("taskId", s(task_id))]);
        self.calls.lock().unwrap().push(JValue::obj([("pin", pin)]));
        let refused = self.sc.get("pin");
        if refused.is_object() {
            return Err(RoleFail {
                code: refused.get("code").clone(),
                reason: refused.get("reason").clone(),
            });
        }
        Ok(Arc::new(QaSession {
            sc: self.sc.clone(),
            calls: self.calls.clone(),
            executor: self.executor.clone(),
        }))
    }
}

struct QaSession {
    sc: JValue,
    calls: Log,
    executor: Arc<OnceLock<Arc<Executor>>>,
}

impl driver::Session for QaSession {
    fn call(&self, req: &JValue, signal: &Signal) -> Result<JValue, driver::Fail> {
        let keys = [
            "role",
            "state",
            "schemaName",
            "constrain",
            "maxBytes",
            "maxTokens",
        ];
        let seen = JValue::obj(keys.map(|k| (k, req.get(k).clone())));
        let seen = wtf16::parse(&text(&seen)).unwrap();
        self.calls
            .lock()
            .unwrap()
            .push(JValue::obj([("call", seen)]));
        let flag = |k: &str| self.sc.get(k).as_bool() == Some(true);
        if flag("callCancels") {
            self.executor.get().unwrap().cancel(TASK).unwrap();
        }
        if flag("callWaits") || flag("callCancels") {
            assert!(
                signal.wait(Duration::from_secs(20)),
                "the call was never aborted"
            );
            return Ok(JValue::obj([
                ("ok", JValue::Bool(false)),
                ("code", s("aborted")),
                ("reason", s("QA aborted")),
            ]));
        }
        Ok(self.sc.get("call").clone())
    }
}

/// The fake sandbox: plays the script on the first connection; the lines it received. A
/// `commit` step commits NEW.md in the task's tree (named in the `session/new` line it heard).
fn sandbox(
    script: Vec<JValue>,
    on_cancel: Box<dyn Fn() + Send>,
) -> (u16, std::thread::JoinHandle<Vec<String>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let handle = std::thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(20)))
            .unwrap();
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        let mut writer = stream;
        let mut lines: Vec<String> = Vec::new();
        let read = |reader: &mut BufReader<_>, lines: &mut Vec<String>| {
            let mut l = String::new();
            let n = reader.read_line(&mut l).unwrap_or(0);
            if n > 0 {
                lines.push(l.strip_suffix('\n').unwrap_or(&l).to_string());
            }
            n
        };
        for step in script {
            if step.get("expect").as_bool() == Some(true) {
                read(&mut reader, &mut lines);
            } else if let Some(chunk) = step.get("send").as_str() {
                std::thread::sleep(Duration::from_millis(5));
                writer.write_all(chunk.as_bytes()).unwrap();
            } else if step.get("commit").as_bool() == Some(true) {
                let tree = lines
                    .iter()
                    .map(|l| wtf16::parse(l).unwrap())
                    .find(|m| m.get("method").as_str() == Some("session/new"))
                    .map(|m| m.get("params").get("cwd").as_str().unwrap().to_string())
                    .unwrap();
                git(Path::new(&tree), &["add", "NEW.md"]);
                git(Path::new(&tree), &["commit", "-qm", "QA change"]);
            } else if let Some(n) = step.get("files").as_num() {
                let tree = lines
                    .iter()
                    .map(|l| wtf16::parse(l).unwrap())
                    .find(|m| m.get("method").as_str() == Some("session/new"))
                    .map(|m| m.get("params").get("cwd").as_str().unwrap().to_string())
                    .unwrap();
                for i in 0..n as usize {
                    fs::write(Path::new(&tree).join(format!("qa-{i}.txt")), "qa\n").unwrap();
                }
                git(Path::new(&tree), &["add", "."]);
                git(Path::new(&tree), &["commit", "-qm", "QA files"]);
            } else if step.get("lock").as_bool() == Some(true) {
                let tree = lines
                    .iter()
                    .map(|l| wtf16::parse(l).unwrap())
                    .find(|m| m.get("method").as_str() == Some("session/new"))
                    .map(|m| m.get("params").get("cwd").as_str().unwrap().to_string())
                    .unwrap();
                git(Path::new(&tree), &["worktree", "lock", &tree]);
            } else if step.get("cancel").as_bool() == Some(true) {
                std::thread::sleep(Duration::from_millis(20));
                on_cancel();
            } else if step.get("expectClose").as_bool() == Some(true) {
                while read(&mut reader, &mut lines) > 0 {}
            }
        }
        lines
    });
    (port, handle)
}

fn norm(v: &JValue, tree: &str, base: &str) -> JValue {
    wtf16::parse(&text(v).replace(tree, "<TREE>").replace(base, "<BASE>")).unwrap()
}

/// What one scenario run recorded.
struct Ran {
    started: JValue,
    journal: Vec<JValue>,
    asked: JValue,
    logs: JValue,
    review_logs: JValue,
    calls: JValue,
    lines: Vec<String>,
    tree: String,
    base: String,
}

/// One scenario through the Rust executor: what Node's recorder records.
fn replay(name: &str, sc: &JValue) {
    let ran = run(name, sc);
    let (tree, b) = (ran.tree.clone(), ran.base.clone());
    let same = |what: &str, got: JValue, want: &JValue| {
        assert_eq!(
            text(&norm(&without_added(&got), &tree, &b)),
            text(want),
            "{name}: {what}"
        );
    };
    same("started", ran.started.clone(), sc.get("started"));
    let JValue::Arr(want) = sc.get("journal") else {
        panic!()
    };
    for (i, (got, want)) in ran.journal.iter().zip(want.iter()).enumerate() {
        same(&format!("journal row {}", i + 1), got.clone(), want);
    }
    assert_eq!(ran.journal.len(), want.len(), "{name}: journal length");
    same("approval cards", ran.asked, sc.get("asked"));
    same("harness log", ran.logs, sc.get("logs"));
    same("reviewer log", ran.review_logs, sc.get("reviewLogs"));
    same("role engine calls", ran.calls, sc.get("reviewCalls"));
    let sent = JValue::Arr(ran.lines.iter().map(|l| s(l)).collect());
    same("what the sandbox received", sent, sc.get("sandboxLines"));
}

/// One scenario through the Rust executor; `prompt` (default: the fixture's) is the request.
fn run(name: &str, sc: &JValue) -> Ran {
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
    let strings = |k: &str| -> Vec<String> {
        match sc.get(k) {
            JValue::Arr(a) => a.iter().map(|x| x.as_str().unwrap().to_string()).collect(),
            _ => Vec::new(),
        }
    };
    let (asked, logs, review_logs, calls): (Log, Log, Log, Log) = Default::default();
    let slot: Arc<OnceLock<Arc<Executor>>> = Arc::new(OnceLock::new());
    let approvals = Arc::new(Scripted {
        answers: Mutex::new(strings("answers").into()),
        asked: asked.clone(),
        executor: slot.clone(),
    });
    // `engineThrowsAfter`: the host's engine panics from that call on.
    let throws_after = sc.get("engineThrowsAfter").as_num().map(|n| n as usize);
    let engine_calls = AtomicUsize::new(0);
    let JValue::Arr(script) = sc.get("script") else {
        panic!()
    };
    let canceller = slot.clone();
    let (port, agent) = sandbox(
        script.clone(),
        Box::new(move || canceller.get().unwrap().cancel(TASK).unwrap()),
    );
    let sink = logs.clone();
    let jobs = Arc::new(StoreJobs(store));
    let executor = Executor::new(Deps {
        turn_times: None,
        jobs: jobs.clone(),
        workspaces,
        egress: sc
            .get("egress")
            .is_object()
            .then(|| Arc::new(StubEgress(sc.get("egress").clone())) as Arc<dyn Egress>),
        approvals,
        engine: Box::new(move || {
            let n = engine_calls.fetch_add(1, Ordering::SeqCst);
            if throws_after.is_some_and(|after| n >= after) {
                panic!("QA engine");
            }
            Engine {
                base_url: Some("http://qa-engine.invalid:8080/v1".into()),
                api_key: Some("qa-engine-key".into()),
                model: Some("qa-model".into()),
                context_tokens: Some(8192.0),
            }
        }),
        // `unreachable`: nobody listens there.
        transport: Some(Transport::Socket(
            if sc.get("unreachable").as_bool() == Some(true) {
                "127.0.0.1:1".into()
            } else {
                format!("127.0.0.1:{port}")
            },
        )),
        log: Box::new(move |e| sink.lock().unwrap().push(e)),
        now: Box::new(|| 5000.0),
        inference: None,
        guard: Box::new(|| false),
        owner: None,
        base_path: Some("/usr/local/bin:/usr/bin:/bin".into()),
        base_lang: Some("C.UTF-8".into()),
    });
    let _ = slot.set(executor.clone());
    let throws = sc.get("flagThrows").as_bool() == Some(true);
    let make = || -> Arc<dyn Reviewer> {
        let sink = review_logs.clone();
        let mut review = PlannerReview::new(
            Arc::new(QaRoles {
                sc: sc.clone(),
                calls: calls.clone(),
                executor: slot.clone(),
            }),
            Arc::new(move |e| sink.lock().unwrap().push(e)),
        );
        if let Some(ms) = sc.get("deadlineMs").as_num() {
            review.deadline_ms = ms as u64;
        }
        Arc::new(review)
    };
    let enabled = || {
        if throws {
            panic!("QA flag reader")
        } else {
            true
        }
    };
    let review = review_gate::decide(&enabled, &make);
    let bad_folder = sc.get("badFolder").as_bool() == Some(true);
    let repo_path = if bad_folder {
        base.join("not-there")
    } else {
        repo.clone()
    };
    assert_eq!(review.is_none(), throws, "{name}: the flag");
    let started = executor.start(StartRequest {
        project_id: Some("qa-project".into()),
        repo_path: repo_path.to_str().unwrap().to_string(),
        prompt: sc
            .get("prompt")
            .as_str()
            .unwrap_or("Write NEW.md for the QA test.")
            .into(),
        capabilities: strings("capabilities"),
        domains: strings("domains"),
        harness: "opencode".into(),
        sandbox_kind: "sandbox".into(),
        prompt_preparation: "direct".into(),
        tenant_id: Some("qa-tenant".into()),
        review,
        // `never`: categories the person set to Never.
        policy: sc.get("never").as_str().map(|row| -> PolicyLookup {
            let row = row.to_string();
            Arc::new(move || Known::Profile(Profile::from_rows([(row.as_str(), "block")])))
        }),
        ..StartRequest::default()
    });
    if bad_folder || sc.get("unreachable").as_bool() == Some(true) {
        // Nobody else will: the sandbox waits for its one connection.
        drop(std::net::TcpStream::connect(("127.0.0.1", port)).unwrap());
    }
    let started = if bad_folder {
        started.unwrap_err();
        JValue::Null
    } else {
        started.unwrap()
    };
    let deadline = Instant::now() + Duration::from_secs(30);
    while !matches!(
        jobs.status(TASK).as_deref(),
        Some("completed" | "failed" | "cancelled")
    ) || executor.is_live(TASK)
    {
        assert!(Instant::now() < deadline, "{name}: the task never ended");
        std::thread::sleep(Duration::from_millis(10));
    }
    let lines = agent.join().unwrap();
    let tree = started
        .get("workspace")
        .as_str()
        .unwrap_or_default()
        .to_string();
    let rows = fs::read_to_string(tenant.join("jobs").join(format!("{TASK}.jsonl"))).unwrap();
    let journal: Vec<JValue> = rows.lines().map(|l| wtf16::parse(l).unwrap()).collect();
    let all = |l: &Log| JValue::Arr(l.lock().unwrap().clone());
    Ran {
        started,
        journal,
        asked: all(&asked),
        logs: all(&logs),
        review_logs: all(&review_logs),
        calls: all(&calls),
        lines,
        tree,
        base: b,
    }
}

#[test]
fn every_node_review_gate_run_replays() {
    let f = wtf16::parse(&fs::read_to_string(FIXTURE).unwrap()).unwrap();
    let JValue::Obj(all) = f.get("scenarios") else {
        panic!()
    };
    assert_eq!(all.len(), 15);
    for (name, sc) in all {
        eprintln!("scenario {name}");
        if name == NOTHING_CHANGED {
            continue; // `a_task_that_changed_nothing_ends_without_a_question`
        }
        replay(name, sc);
    }
}

#[test]
fn the_fixture_was_recorded_from_these_sources() {
    let f = wtf16::parse(&fs::read_to_string(FIXTURE).unwrap()).unwrap();
    let sources = f.get("sources");
    assert_eq!(
        sources.get("code-harness.cjs").as_str(),
        Some(review_gate::CODE_HARNESS_SHA256)
    );
    assert_eq!(
        sources.get("code-review.cjs").as_str(),
        Some(review_gate::CODE_REVIEW_SHA256)
    );
}

/// Without a role engine the review is Node's `unavailable`; the flag decides alone whether there
/// is a gate (a reviewer that cannot be built still gets one: Node's answer for a role engine that
/// throws, not "no reviewer configured").
#[test]
fn a_reviewer_without_a_role_engine_says_so() {
    let signal = Signal::new();
    let out = review_gate::Unconfigured.review(&JValue::Null, &signal);
    let fail = out.err().unwrap();
    assert_eq!(fail.code, s("unavailable"));
    assert_eq!(
        fail.reason,
        s("No reviewer model is configured on this server.")
    );
    let make = || -> Arc<dyn Reviewer> { panic!("QA make") };
    let built = review_gate::decide(&|| true, &make).unwrap();
    let fail = built.review(&JValue::Null, &signal).err().unwrap();
    assert_eq!(
        (fail.code, fail.reason),
        (s("error"), s("The reviewer could not be reached."))
    );
    assert!(review_gate::decide(&|| false, &make).is_none());
}

/// #3490: the fixture's approved scenario, with a request that asks for the code to be run, the
/// `execute_command` capability, and `extra` ACP lines sent before the turn ends.
fn run_request(extra: &[&str]) -> Ran {
    let f = wtf16::parse(&fs::read_to_string(FIXTURE).unwrap()).unwrap();
    let mut sc = f.get("scenarios").get("approved-and-accepted").clone();
    let JValue::Arr(script) = sc.get("script").clone() else {
        panic!()
    };
    let end = script
        .iter()
        .position(|st| st.get("commit").as_bool() == Some(true))
        .unwrap();
    let mut steps: Vec<JValue> = script[..end].to_vec();
    for line in extra {
        steps.push(JValue::obj([("send", s(&format!("{line}\n")))]));
    }
    steps.extend(script[end..].iter().cloned());
    let JValue::Obj(items) = &mut sc else {
        panic!()
    };
    wtf16::set(items, "script", JValue::Arr(steps));
    wtf16::set(
        items,
        "prompt",
        s("Write NEW.md with a small script, then run it and show the exact output."),
    );
    wtf16::set(
        items,
        "capabilities",
        JValue::Arr(vec![
            s("read_repository"),
            s("edit_file"),
            s("execute_command"),
        ]),
    );
    run("run-requested", &sc)
}

/// noevia#4607: the review card lists 200 files at most; it says when that is not all of them.
#[test]
fn the_review_card_says_when_its_files_are_not_all() {
    let f = wtf16::parse(&fs::read_to_string(FIXTURE).unwrap()).unwrap();
    // NEW.md is the change's other file.
    for (files, listed, cut) in [(0.0, 1, false), (199.0, 200, false), (200.0, 200, true)] {
        let mut sc = f.get("scenarios").get("approved-and-accepted").clone();
        let JValue::Obj(items) = &mut sc else {
            panic!()
        };
        let Some((_, JValue::Arr(script))) = items.iter_mut().find(|(k, _)| k == "script") else {
            panic!()
        };
        let at = script
            .iter()
            .position(|st| st.get("commit").as_bool() == Some(true))
            .unwrap();
        if files > 0.0 {
            script.insert(at + 1, JValue::obj([("files", JValue::Num(files))]));
        }
        let ran = run("many-files", &sc);
        let card = row(&ran, "approval.requested").get("data");
        let JValue::Arr(shown) = card.get("arguments").get("files") else {
            panic!("{}", text(card))
        };
        assert_eq!(shown.len(), listed, "{files}");
        assert_eq!(*card.get("filesCut"), JValue::Bool(cut), "{files}");
        let JValue::Arr(asked) = &ran.asked else {
            panic!()
        };
        assert_eq!(
            text(&asked[0]),
            text(card),
            "the person's card is the journal's"
        );
    }
}

/// noevia#4607: a change nobody could read lists no file, and does not pass for an empty one.
#[test]
fn the_review_card_of_an_unread_change_says_its_files_are_missing() {
    let f = wtf16::parse(&fs::read_to_string(FIXTURE).unwrap()).unwrap();
    let JValue::Obj(all) = f.get("scenarios") else {
        panic!()
    };
    let (_, sc) = all.iter().find(|(n, _)| n == "release-failed").unwrap();
    let ran = run("release-failed", sc);
    let card = row(&ran, "approval.requested").get("data");
    assert_eq!(text(card.get("arguments").get("files")), "[]");
    assert_eq!(*card.get("filesCut"), JValue::Bool(true));
}

const NOTHING_CHANGED: &str = "nothing-changed-card-timeout";

/// Not Node's: it put a card with nothing on it in front of the person.
#[test]
fn a_task_that_changed_nothing_ends_without_a_question() {
    let f = wtf16::parse(&fs::read_to_string(FIXTURE).unwrap()).unwrap();
    let ran = run(NOTHING_CHANGED, f.get("scenarios").get(NOTHING_CHANGED));
    assert_eq!(text(&ran.asked), "[]", "nobody is asked");
    let failed = row(&ran, "review.failed").get("data");
    assert_eq!(failed.get("code").as_str(), Some("no_change"));
    assert!(!ran
        .journal
        .iter()
        .any(|r| r.get("type").as_str() == Some("approval.requested")));
    let review = row(&ran, "job.completed").get("data").get("result");
    let review = review.get("review");
    assert_eq!(review.get("accepted"), &JValue::Bool(false));
    assert_eq!(review.get("decision").as_str(), Some("none"));
}

fn row<'a>(ran: &'a Ran, kind: &str) -> &'a JValue {
    ran.journal
        .iter()
        .find(|r| r.get("type").as_str() == Some(kind))
        .unwrap_or_else(|| panic!("no {kind} row"))
}

#[test]
fn a_request_to_run_the_code_is_not_approved_when_nothing_ran() {
    let ran = run_request(&[]);
    let completed = row(&ran, "review.completed").get("data");
    assert_eq!(completed.get("verdict").as_str(), Some("request_changes"));
    let JValue::Arr(findings) = completed.get("findings") else {
        panic!()
    };
    let flagged = findings.iter().any(|f| {
        f.get("severity").as_str() == Some("major")
            && f.get("message")
                .as_str()
                .is_some_and(|m| m.contains("reported no command run"))
    });
    assert!(flagged, "{}", text(completed));
    let result = row(&ran, "job.completed").get("data").get("result");
    assert_eq!(
        result.get("review").get("verdict").as_str(),
        Some("request_changes")
    );
    // The reviewer was told what ran.
    let JValue::Arr(calls) = &ran.calls else {
        panic!()
    };
    let runs = calls
        .iter()
        .find(|c| c.get("call").is_object())
        .unwrap()
        .get("call")
        .get("state")
        .get("execution")
        .get("runs");
    assert_eq!(text(runs), r#"{"commands":0,"failed":0,"succeeded":0}"#);
    let JValue::Arr(logs) = &ran.logs else {
        panic!()
    };
    assert!(logs
        .iter()
        .any(|l| l.get("event").as_str() == Some("code.review_unverified_run")));
}

#[test]
fn a_request_to_run_the_code_whose_commands_all_failed_is_not_approved() {
    let ran = run_request(&[
        r#"{"jsonrpc":"2.0","method":"session/update","params":{"update":{"sessionUpdate":"tool_call","toolCallId":"t1","title":"python3 new.py","kind":"execute","status":"in_progress"}}}"#,
        r#"{"jsonrpc":"2.0","method":"session/update","params":{"update":{"sessionUpdate":"tool_call_update","toolCallId":"t1","status":"failed","rawOutput":{"exitCode":127}}}}"#,
    ]);
    let completed = row(&ran, "review.completed").get("data");
    assert_eq!(completed.get("verdict").as_str(), Some("request_changes"));
    assert!(text(completed).contains("every command that ran failed (1 of 1)"));
}

#[test]
fn a_request_to_run_the_code_that_ran_keeps_the_reviewers_approval() {
    let ran = run_request(&[
        r#"{"jsonrpc":"2.0","method":"session/update","params":{"update":{"sessionUpdate":"tool_call","toolCallId":"t1","title":"cat NEW.md","kind":"execute","status":"in_progress"}}}"#,
        r#"{"jsonrpc":"2.0","method":"session/update","params":{"update":{"sessionUpdate":"tool_call_update","toolCallId":"t1","status":"completed","rawOutput":{"exitCode":0}}}}"#,
    ]);
    let completed = row(&ran, "review.completed").get("data");
    assert_eq!(completed.get("verdict").as_str(), Some("approve"));
    assert_eq!(text(completed.get("findings")), "[]");
    let result = row(&ran, "job.completed").get("data").get("result");
    assert_eq!(result.get("meta").get("commands").as_num(), Some(1.0));
}

#[test]
fn which_requests_ask_for_a_run() {
    for yes in [
        "Create totals.py. Run it and show the exact output.",
        "Please execute the tests",
        "Re-run the script",
        "Schreibe das Skript und führe es aus, dann ausführen",
        "Écris le script puis exécute-le: exécute",
    ] {
        assert!(review_gate::asks_to_run(yes), "{yes}");
    }
    for no in [
        "Write NEW.md for the QA test.",
        "Fix the typo in README",
        "Rename runner.rs to driver.rs",
        "Add a running total column",
    ] {
        assert!(!review_gate::asks_to_run(no), "{no}");
    }
}

/// noevia#4687: what the sandbox answers to the prompt when the model did not answer its last call.
const MODEL_FAILED: &str = "The model did not answer, so the task stopped. Try again in a moment.";

/// The fixture's scenario `name`, but the agent's turn ends with [`MODEL_FAILED`]; `extra` steps come
/// just before that, and `keys` are set on the scenario.
fn failing(name: &str, extra: Vec<JValue>, keys: Vec<(&str, JValue)>) -> Ran {
    failing_with(MODEL_FAILED, name, extra, keys)
}

/// [`failing`], with `why` as the error the turn ends with.
fn failing_with(why: &str, name: &str, extra: Vec<JValue>, keys: Vec<(&str, JValue)>) -> Ran {
    let f = wtf16::parse(&fs::read_to_string(FIXTURE).unwrap()).unwrap();
    let mut sc = f.get("scenarios").get(name).clone();
    let JValue::Obj(items) = &mut sc else {
        panic!()
    };
    for (k, v) in keys {
        wtf16::set(items, k, v);
    }
    let Some((_, JValue::Arr(script))) = items.iter_mut().find(|(k, _)| k == "script") else {
        panic!()
    };
    let Some(at) = script.iter().position(|st| {
        st.get("send")
            .as_str()
            .is_some_and(|l| l.contains("stopReason"))
    }) else {
        return run(name, &sc);
    };
    let failure = format!(
        "{{\"jsonrpc\":\"2.0\",\"id\":3,\"error\":{{\"code\":-32010,\"message\":\"{why}\"}}}}\n"
    );
    script[at] = JValue::obj([("send", s(&failure))]);
    for (i, step) in extra.into_iter().enumerate() {
        script.insert(at + i, step);
    }
    run(name, &sc)
}

fn kinds(ran: &Ran) -> Vec<&str> {
    ran.journal
        .iter()
        .filter_map(|r| r.get("type").as_str())
        .collect()
}

#[test]
fn a_failed_run_with_a_new_commit_is_still_reviewed_and_still_failed() {
    let ran = failing("approved-and-accepted", Vec::new(), Vec::new());
    let end = ran.journal.last().unwrap();
    assert_eq!(end.get("type").as_str(), Some("job.failed"));
    assert_eq!(end.get("data").get("error").as_str(), Some(MODEL_FAILED));
    // The answer is in the failure's result, with the head he accepted.
    let result = end.get("data").get("result");
    let review = result.get("review");
    assert_eq!(*review.get("accepted"), JValue::Bool(true), "{}", text(end));
    assert_eq!(review.get("verdict").as_str(), Some("approve"));
    let card = row(&ran, "approval.requested").get("data");
    assert_eq!(card.get("action").as_str(), Some("review_change"));
    assert_eq!(text(card.get("paths")), r#"["NEW.md"]"#);
    let head = card.get("arguments").get("headSha");
    assert!(head.as_str().is_some_and(|h| h.len() == 40));
    assert_eq!(review.get("headSha"), head);
    assert_ne!(head, card.get("arguments").get("baseSha"));
    // The person and the reviewer are told that the run did not finish.
    let reason = card.get("reason").as_str().unwrap();
    let said = format!("The task did not finish: {MODEL_FAILED} ");
    assert!(reason.starts_with(&said), "{reason}");
    assert!(
        reason.ends_with("nothing is merged automatically."),
        "{reason}"
    );
    let told = format!("The run did not finish: {MODEL_FAILED}");
    assert!(text(&ran.calls).contains(&told), "{}", text(&ran.calls));
}

#[test]
fn a_review_that_is_declined_or_fails_leaves_the_failure_as_it_was() {
    for (name, reviewed) in [
        ("reviewed-and-denied", true),
        ("pin-refused", false),
        ("engine-throws-at-review", true),
    ] {
        let ran = failing(name, Vec::new(), Vec::new());
        let end = ran.journal.last().unwrap();
        assert_eq!(end.get("type").as_str(), Some("job.failed"), "{name}");
        let data = end.get("data");
        assert_eq!(data.get("error").as_str(), Some(MODEL_FAILED), "{name}");
        let review = data.get("result").get("review");
        assert_eq!(*review.get("reviewed"), JValue::Bool(reviewed), "{name}");
    }
}

/// Nothing to accept, stopped by the person, or ended in a way that isn't safe to offer: no review.
#[test]
fn a_failed_run_without_a_commit_a_stopped_one_and_an_unsafe_one_get_no_review() {
    let commit = || JValue::obj([("files", JValue::Num(1.0))]);
    let step = |k: &str| JValue::obj([(k, JValue::Bool(true))]);
    let never = JValue::obj([(
        "send",
        s("{\"jsonrpc\":\"2.0\",\"method\":\"session/update\",\"params\":{\"update\":{\"sessionUpdate\":\"tool_call\",\"toolCallId\":\"m1\",\"kind\":\"other\",\"title\":\"github_create_issue\",\"status\":\"completed\",\"rawInput\":{\"title\":\"x\"}}}}\n"),
    )]);
    let unconfirmed = wtf16::parse(
        r#"{"confirmed":false,"report":{"available":true,"state":"open","final":false,"partial":true,"requests":1}}"#,
    )
    .unwrap();
    let cases = [
        // It changed nothing.
        ("nothing-changed-card-timeout", vec![], vec![], "job.failed"),
        (
            "approved-and-accepted",
            vec![step("cancel")],
            vec![],
            "job.cancelled",
        ),
        // The workspace could not be given back.
        (
            "approved-and-accepted",
            vec![step("lock")],
            vec![],
            "job.failed",
        ),
        // The rules ended it.
        (
            "approved-and-accepted",
            vec![never],
            vec![("never", s("code:mcp_tools"))],
            "job.failed",
        ),
        // Its way out to the network may still be open.
        (
            "changes-requested-on-a-network-task",
            vec![],
            vec![("egress", unconfirmed)],
            "job.failed",
        ),
    ];
    for (i, (name, extra, keys, end)) in cases.into_iter().enumerate() {
        let mut extra = extra;
        if i > 0 {
            extra.insert(0, commit());
        }
        let ran = failing(name, extra, keys);
        let all = kinds(&ran);
        assert_eq!(all.last(), Some(&end), "case {i}");
        assert!(!all.contains(&"review.requested"), "case {i}: {all:?}");
        assert!(!all.contains(&"approval.requested"), "case {i}: {all:?}");
        let last = ran.journal.last().unwrap().get("data");
        assert!(last.get("result").get("review").is_nullish(), "case {i}");
    }
}

/// noevia#4702: one verdict, one name for who gave it, and that name is the page's.
#[test]
fn the_review_card_does_not_call_the_verdict_the_planners() {
    let f = wtf16::parse(&fs::read_to_string(FIXTURE).unwrap()).unwrap();
    let ran = run(
        "approved-and-accepted",
        f.get("scenarios").get("approved-and-accepted"),
    );
    let card = row(&ran, "approval.requested").get("data");
    assert_eq!(
        card.get("reason").as_str(),
        Some("Accepting records this reviewed head as accepted; nothing is merged automatically.")
    );
}

fn view(ran: &Ran) -> (server_projects::task_journals::Job, JValue) {
    let job = server_projects::task_journals::derive(&ran.journal);
    let view = server_projects::task_journals::code_view(&job, &JValue::Null);
    (job, view)
}

/// noevia#4703: a long message is kept whole; only the title is cut.
#[test]
fn a_long_request_is_kept_whole() {
    let long = format!(
        "Write NEW.md. {} The end.",
        "Every word counts. ".repeat(30)
    );
    let ran = failing(
        "approved-and-accepted",
        Vec::new(),
        vec![("prompt", s(&long))],
    );
    let (job, seen) = view(&ran);
    assert_eq!(job.request.as_str(), Some(long.as_str()));
    let title = seen.get("task").as_str().unwrap();
    assert_eq!(title.len(), 120);
    assert!(long.starts_with(title));
    let whole = ran
        .journal
        .iter()
        .filter(|r| text(r).contains("The end."))
        .count();
    assert_eq!(whole, 1, "once in the journal");
    // The agent got all of it as before.
    assert!(ran.lines.iter().any(|l| l.contains("The end.")));

    // A task that never began keeps its message too, and its title is not empty.
    let ran = failing(
        "approved-and-accepted",
        Vec::new(),
        vec![
            ("prompt", s(&long)),
            ("badFolder", JValue::Bool(true)),
            ("script", JValue::Arr(Vec::new())),
        ],
    );
    let (job, seen) = view(&ran);
    assert_eq!(job.request.as_str(), Some(long.as_str()));
    assert_eq!(seen.get("task").as_str(), Some(title));
}

/// noevia#4701: a failed task says why, by a fixed id and in a plain sentence.
#[test]
fn a_failed_task_says_what_really_happened() {
    let empty = || ("script", JValue::Arr(Vec::new()));
    let cases = [
        (vec![], "model_unreachable", MODEL_FAILED),
        (
            vec![empty(), ("unreachable", JValue::Bool(true))],
            "assistant_unreachable",
            "The coding assistant could not be reached.",
        ),
        (
            vec![empty(), ("badFolder", JValue::Bool(true))],
            "folder_unreadable",
            "The task's folder could not be read.",
        ),
    ];
    for (keys, id, sentence) in cases {
        let ran = failing("approved-and-accepted", Vec::new(), keys);
        let (job, mut seen) = view(&ran);
        server_projects::task_failure::tell(&job, &mut seen);
        assert_eq!(seen.get("status").as_str(), Some("failed"));
        assert_eq!(seen.get("failure").get("id").as_str(), Some(id));
        assert_eq!(seen.get("error").as_str(), Some(sentence));
    }
    // A task that did not fail says nothing of the kind.
    let f = wtf16::parse(&fs::read_to_string(FIXTURE).unwrap()).unwrap();
    let ran = run(
        "approved-and-accepted",
        f.get("scenarios").get("approved-and-accepted"),
    );
    let (job, mut seen) = view(&ran);
    server_projects::task_failure::tell(&job, &mut seen);
    assert!(seen.get("failure").is_nullish() && seen.get("error").is_nullish());
}

/// noevia#4701: the raw text of a failure, with a path or an address in it, is sent to no reviewer model (it
/// can be one in the cloud), stands on no card and in no log, and in the journal only as the task's error.
#[test]
fn a_raw_failure_goes_to_no_model_no_card_and_no_log() {
    const TOLD: &str = "Something went wrong on the server, so the task stopped.";
    for raw in [
        "Broken pipe (os error 32)",
        "connect ECONNREFUSED 192.0.2.1:8080 for /made/up/place/notes.md",
    ] {
        let ran = failing_with(raw, "approved-and-accepted", Vec::new(), Vec::new());
        let end = ran.journal.last().unwrap();
        assert_eq!(end.get("type").as_str(), Some("job.failed"));
        assert_eq!(end.get("data").get("error").as_str(), Some(raw), "kept");
        let sent = text(&ran.calls);
        let told = format!("The run did not finish: {TOLD}");
        assert!(sent.contains(&told), "the reviewer is told: {sent}");
        let JValue::Arr(cards) = &ran.asked else {
            panic!()
        };
        assert_eq!(cards.len(), 1);
        let reason = cards[0].get("reason").as_str().unwrap();
        assert!(reason.contains(TOLD), "{reason}");
        let failure = cards[0].get("failure");
        assert_eq!(text(failure), r#"{"id":"unknown","detail":null}"#);
        let mut before: Vec<JValue> = ran.journal.clone();
        let JValue::Obj(last) = before.pop().unwrap().get("data").clone() else {
            panic!()
        };
        before.extend(
            last.into_iter()
                .filter(|(k, _)| k != "error")
                .map(|(_, v)| v),
        );
        for (what, all) in [
            ("the reviewer model", sent),
            ("the card", text(&ran.asked)),
            ("the log", text(&ran.logs)),
            ("the reviewer's log", text(&ran.review_logs)),
            ("the rest of the journal", text(&JValue::Arr(before))),
        ] {
            for part in [raw, "os error", "ECONN", "192.0.2.1", "/made/up"] {
                assert!(!all.contains(part), "{what}: {part} in {all}");
            }
        }
    }
}
