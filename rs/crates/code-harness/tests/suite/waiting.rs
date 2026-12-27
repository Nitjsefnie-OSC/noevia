//! Questions that wait for the person: for hours (a made-up clock), with the page closed, over a
//! restart, next to a stop, answered late and answered twice. An unanswered one is never a yes, and
//! while one waits nothing is held: no agent program, no inference lease, no place in the project.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

use code_acp::Transport;
use code_harness::executor::{Egress, Engine, Fail, Holding, Lease};
use code_harness::review_gate::{Outcome, Reviewer};
use code_harness::service::{
    default_harnesses, Inference, Options, Parts, Project, Repo, Resolved, Service, Setup,
};
use code_pipeline::driver::{self, Signal};
use code_pipeline::Verdict;
use code_workspace::Ids;
use js_json::{wtf16, JValue};
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const HOUR: u64 = 3_600_000;
const PROJECT: &str = "qa-project";

fn git(cwd: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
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
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {out:?}");
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn until(what: &str, done: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while !done() {
        assert!(Instant::now() < deadline, "never: {what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// What one turn of the fake agent does, in order.
#[derive(Clone)]
enum Act {
    Write(&'static str),
    Commit,
    /// Takes a file away again and commits that.
    Remove(&'static str),
    /// Rewrites the last commit it finds.
    Amend,
    /// Asks to run this command and keeps the answer.
    Ask(&'static str),
    /// Asks to read `a.txt` with the tool of this name: a call without a command.
    Look(&'static str),
    /// Asks for something that says of itself only its name, as pi's reads outside the folder do.
    Named(&'static str),
    /// Tells of a command that ran, with its exit code 0.
    Ran,
    /// The turn ends with this error instead of an answer.
    Fail(&'static str),
    /// Asks to run this command and does not wait for the answer.
    AskOn(&'static str),
    /// Waits until the test says [`Seen::go`].
    Wait,
}

#[derive(Default)]
struct Seen {
    prompts: Vec<String>,
    /// `allowed` or `refused` for each question answered to a turn that still listened.
    answers: Vec<String>,
    open: usize,
    go: bool,
}

/// The fake sandbox: each connection plays the next turn.
fn sandbox(turns: Vec<Vec<Act>>) -> (u16, Arc<Mutex<Seen>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let seen = Arc::new(Mutex::new(Seen::default()));
    let all = seen.clone();
    std::thread::spawn(move || {
        for turn in turns {
            let Ok((stream, _)) = listener.accept() else {
                return;
            };
            all.lock().unwrap().open += 1;
            let seen = all.clone();
            std::thread::spawn(move || {
                let _ = play(stream, &turn, &seen);
                seen.lock().unwrap().open -= 1;
            });
        }
    });
    (port, seen)
}

/// `None`: the server hung up.
fn play(stream: TcpStream, turn: &[Act], seen: &Mutex<Seen>) -> Option<()> {
    let mut reader = BufReader::new(stream.try_clone().ok()?);
    let mut writer = stream;
    let mut next = || -> Option<JValue> {
        let mut line = String::new();
        (reader.read_line(&mut line).ok()? > 0).then(|| wtf16::parse(line.trim_end()).unwrap())
    };
    let mut tree = PathBuf::new();
    loop {
        let m = next()?;
        let id = m.get("id").as_num();
        let result = match m.get("method").as_str() {
            Some("initialize") => {
                r#"{"protocolVersion":1,"agentInfo":{"name":"qa-agent","version":"0.1"}}"#
            }
            Some("session/new") => {
                tree = m.get("params").get("cwd").as_str()?.into();
                r#"{"sessionId":"qa-session"}"#
            }
            Some("session/prompt") => {
                let prompt = wtf16::stringify(m.get("params")).unwrap();
                seen.lock().unwrap().prompts.push(prompt);
                for (n, act) in turn.iter().enumerate() {
                    match act {
                        Act::AskOn(command) => {
                            let ask = format!(
                                r#"{{"jsonrpc":"2.0","id":{},"method":"session/request_permission","params":{{"sessionId":"qa-session","options":[{{"optionId":"allow_once","kind":"allow_once","name":"QA"}},{{"optionId":"reject_once","kind":"reject_once","name":"QA"}}],"toolCall":{{"toolCallId":"qa-{n}","title":"{command}","kind":"execute","rawInput":{{"command":"{command}"}}}}}}}}"#,
                                900 + n
                            );
                            writer.write_all(format!("{ask}\n").as_bytes()).ok()?;
                        }
                        Act::Wait => until("the test says go", || seen.lock().unwrap().go),
                        Act::Fail(why) => {
                            let line = format!(
                                r#"{{"jsonrpc":"2.0","id":{},"error":{{"code":-32010,"message":"{why}"}}}}"#,
                                id?
                            );
                            writer.write_all(format!("{line}\n").as_bytes()).ok()?;
                            while next().is_some() {}
                            return None;
                        }
                        Act::Write(name) => fs::write(tree.join(name), "QA work\n").unwrap(),
                        Act::Remove(name) => {
                            fs::remove_file(tree.join(name)).unwrap();
                            git(&tree, &["add", "--all"]);
                            git(&tree, &["commit", "-qm", "QA took it back"]);
                        }
                        Act::Commit => {
                            git(&tree, &["add", "--all"]);
                            git(&tree, &["commit", "-qm", "QA change"]);
                        }
                        Act::Amend => {
                            git(&tree, &["add", "--all"]);
                            git(&tree, &["commit", "-q", "--amend", "-m", "QA rewritten"]);
                        }
                        Act::Ran => {
                            for update in [
                                r#""sessionUpdate":"tool_call","toolCallId":"qa-ran","kind":"execute","title":"npm test","status":"in_progress","rawInput":{"command":"npm test"}"#,
                                r#""sessionUpdate":"tool_call_update","toolCallId":"qa-ran","status":"completed","rawOutput":{"exitCode":0}"#,
                            ] {
                                let line = format!(
                                    r#"{{"jsonrpc":"2.0","method":"session/update","params":{{"sessionId":"qa-session","update":{{{update}}}}}}}"#
                                );
                                writer.write_all(format!("{line}\n").as_bytes()).ok()?;
                            }
                        }
                        Act::Ask(command) | Act::Look(command) | Act::Named(command) => {
                            let call = match act {
                                Act::Look(_) => {
                                    r#""kind":"read","rawInput":{"path":"a.txt"}"#.to_string()
                                }
                                Act::Named(_) => {
                                    r#""kind":"other","rawInput":{"id":5}"#.to_string()
                                }
                                _ => format!(
                                    r#""kind":"execute","rawInput":{{"command":"{command}"}}"#
                                ),
                            };
                            let ask = format!(
                                r#"{{"jsonrpc":"2.0","id":{},"method":"session/request_permission","params":{{"sessionId":"qa-session","options":[{{"optionId":"allow_once","kind":"allow_once","name":"QA"}},{{"optionId":"reject_once","kind":"reject_once","name":"QA"}}],"toolCall":{{"toolCallId":"qa-{n}","title":"{command}",{call}}}}}}}"#,
                                900 + n
                            );
                            writer.write_all(format!("{ask}\n").as_bytes()).ok()?;
                            let answer = loop {
                                let m = next()?;
                                if m.get("id").as_num() == Some((900 + n) as f64) {
                                    break m;
                                }
                            };
                            let outcome = answer.get("result").get("outcome");
                            let yes = outcome.get("optionId").as_str() == Some("allow_once");
                            let said = if yes { "allowed" } else { "refused" };
                            seen.lock()
                                .unwrap()
                                .answers
                                .push(format!("{command}: {said}"));
                        }
                    }
                }
                r#"{"stopReason":"end_turn"}"#
            }
            _ => continue,
        };
        let line = format!(
            "{{\"jsonrpc\":\"2.0\",\"id\":{},\"result\":{result}}}\n",
            id?
        );
        writer.write_all(line.as_bytes()).ok()?;
    }
}

struct Approves;

impl Reviewer for Approves {
    fn review(&self, _: &JValue, _: &Signal) -> Outcome {
        Ok((
            Verdict {
                verdict: "approve",
                summary: "QA change looks right.".encode_utf16().collect(),
                findings: Vec::new(),
            },
            false,
        ))
    }
}

struct Host {
    review: bool,
}

impl Setup for Host {
    fn enabled(&self) -> bool {
        false
    }
    fn create(&self, _: Parts, _: &Resolved) -> Option<driver::Deps> {
        None
    }
    fn review_enabled(&self) -> bool {
        self.review
    }
    fn reviewer(&self, _: &Resolved) -> Arc<dyn Reviewer> {
        Arc::new(Approves)
    }
}

/// The gate a tune waits for: how many leases are out, and whether a tune runs.
#[derive(Default)]
struct Gate {
    held: Arc<AtomicUsize>,
    tuning: AtomicBool,
}

struct Out(Arc<AtomicUsize>);

impl Holding for Out {}

impl Drop for Out {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

impl Inference for Gate {
    fn enter(&self) -> Result<Lease, Fail> {
        self.held.fetch_add(1, Ordering::SeqCst);
        Ok(Box::new(Out(self.held.clone())))
    }
    fn paused(&self) -> bool {
        self.tuning.load(Ordering::SeqCst)
    }
}

/// A network grant whose end takes a moment, so a task takes a moment to fall asleep.
struct SlowEgress;

impl Egress for SlowEgress {
    fn endpoint(&self) -> Option<String> {
        Some("egress:3128".into())
    }
    fn grant(&self, _: &str, _: &[String]) -> Result<JValue, Fail> {
        Ok(JValue::obj([("token", JValue::Str("qa-token".into()))]))
    }
    fn revoke(&self, _: &JValue) -> Result<JValue, Fail> {
        std::thread::sleep(Duration::from_millis(700));
        let report = JValue::obj([("final", JValue::Bool(true))]);
        Ok(JValue::obj([
            ("confirmed", JValue::Bool(true)),
            ("report", report),
        ]))
    }
    fn forget(&self, _: &JValue, _: &str) -> Result<JValue, Fail> {
        Ok(JValue::Null)
    }
}

/// One tenant's disk and what outlives a server.
struct World {
    _dir: tempfile::TempDir,
    base: PathBuf,
    tenant: String,
    port: u16,
    seen: Arc<Mutex<Seen>>,
    clock: Arc<AtomicU64>,
    gate: Arc<Gate>,
    review: bool,
    slow: bool,
    /// How long a question may hold the program.
    hold: Duration,
}

impl World {
    fn new(review: bool, hold_ms: u64, turns: Vec<Vec<Act>>) -> World {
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
        let (port, seen) = sandbox(turns);
        World {
            tenant: tenant.to_str().unwrap().into(),
            base,
            _dir: dir,
            port,
            seen,
            clock: Arc::new(AtomicU64::new(1_000_000)),
            gate: Arc::default(),
            review,
            slow: false,
            hold: Duration::from_millis(hold_ms),
        }
    }

    /// A server over this disk; a second one is what comes after a restart: before it serves, the
    /// stored tasks go through the same reconcile as at every start (restore_reconcile.rs).
    fn server(&self) -> Arc<Service> {
        let kinds = Some(vec!["code".to_string(), "browser".to_string()]);
        server_projects::task_store::Store::new(
            Path::new(&self.tenant),
            server_projects::task_store::Options {
                kinds,
                ..Default::default()
            },
        )
        .recover_reconcile(&|_| false)
        .unwrap();
        let me = fs::metadata(&self.base).unwrap();
        let clock = self.clock.clone();
        Service::new(Options {
            turn_times: None,
            repos: vec![Repo {
                id: "qa-repo".into(),
                path: self.repo().to_str().unwrap().into(),
            }],
            harnesses: default_harnesses(None, None),
            sandboxed: true,
            transport: Some(Transport::Socket(format!("127.0.0.1:{}", self.port))),
            tree_root: None,
            harness_user: Some(Ids {
                uid: me.uid(),
                gid: me.gid(),
            }),
            egress: self.slow.then(|| Arc::new(SlowEgress) as Arc<dyn Egress>),
            engine: Arc::new(Engine::default),
            inference: Some(self.gate.clone()),
            guard: Arc::new(|| false),
            log: Arc::new(|_| {}),
            now: Arc::new(move || clock.load(Ordering::SeqCst) as f64),
            timeout: self.hold,
            base_path: std::env::var("PATH").ok(),
            base_lang: None,
            new_id: Arc::new(server_projects::source_jobs::new_id),
            epoch: server_projects::source_jobs::new_id(),
            pipeline: Some(Arc::new(Host {
                review: self.review,
            })),
        })
    }

    fn repo(&self) -> PathBuf {
        self.base.join("qa-repo")
    }

    fn pass(&self, hours: u64) {
        self.clock.fetch_add(hours * HOUR, Ordering::SeqCst);
    }

    fn start(&self, server: &Service) -> Result<String, Fail> {
        let record = JValue::obj([("id", JValue::Str(PROJECT.into()))]);
        let project = Project {
            id: PROJECT,
            record: &record,
        };
        let more = if self.slow {
            r#","network"],"domains":["example.com"]"#
        } else {
            "]"
        };
        let body = format!(
            r#"{{"repository":"qa-repo","prompt":"QA: tidy the notes.","capabilities":["read_repository","edit_file","execute_command"{more}}}"#
        );
        let body = wtf16::parse(&body).unwrap();
        let resolve = || Ok(resolved());
        server
            .start(&self.tenant, Some("qa-user"), &project, &resolve, &body)
            .map(|v| v.get("taskId").as_str().unwrap().to_string())
    }

    fn rows(&self, task: &str) -> Vec<JValue> {
        fs::read_to_string(self.journal(task))
            .unwrap_or_default()
            .lines()
            .map(|l| wtf16::parse(l).unwrap())
            .collect()
    }

    fn journal(&self, task: &str) -> PathBuf {
        Path::new(&self.tenant)
            .join("jobs")
            .join(format!("{task}.jsonl"))
    }

    /// The question as it waits on disk, with nothing behind it.
    fn parked(&self, task: &str) -> JValue {
        until("the question waits in the journal", || {
            self.job(task).waits().is_some()
        });
        until("the sandbox is let go", || {
            self.seen.lock().unwrap().open == 0
        });
        until("the lease is back", || self.held() == 0);
        self.job(task).waits().unwrap().card()
    }

    fn job(&self, task: &str) -> server_projects::task_journals::Job {
        server_projects::task_journals::derive(&self.rows(task))
    }

    fn status(&self, task: &str) -> String {
        self.job(task).status.as_str().unwrap().to_string()
    }

    fn ended(&self, task: &str) -> server_projects::task_journals::Job {
        until("the task ends", || {
            server_projects::task_journals::terminal(&self.job(task).status)
        });
        self.job(task)
    }

    fn held(&self) -> usize {
        self.gate.held.load(Ordering::SeqCst)
    }

    fn answer(&self, server: &Service, task: &str, said: &str, card: &str) -> Result<JValue, Fail> {
        let resolve = |_: Option<&str>| Ok(resolved());
        server.decide_with(
            &self.tenant,
            Some("qa-user"),
            PROJECT,
            task,
            said,
            card,
            &resolve,
        )
    }

    fn live_card(&self, server: &Service, task: &str) -> String {
        let id = || {
            let facts = server.facts(&self.tenant).unwrap();
            let id = facts.get("approvals").get(task).get("id").as_str();
            id.map(str::to_string)
        };
        until("a question", || id().is_some());
        id().unwrap()
    }

    fn count(&self, task: &str, kind: &str) -> usize {
        self.rows(task)
            .iter()
            .filter(|r| r.get("type").as_str() == Some(kind))
            .count()
    }
}

fn resolved() -> Resolved {
    Resolved {
        engine: Some(Engine {
            base_url: Some("http://qa-engine.invalid:8080/v1".into()),
            api_key: None,
            model: Some("qa-model".into()),
            context_tokens: Some(8192.0),
        }),
        ..Resolved::default()
    }
}

fn id_of(card: &JValue) -> String {
    card.get("id").as_str().unwrap().to_string()
}

fn accepted(job: &server_projects::task_journals::Job) -> (Option<bool>, Option<String>) {
    let review = job.result.get("review");
    (
        review.get("accepted").as_bool(),
        review.get("decision").as_str().map(str::to_string),
    )
}

fn finished_change() -> Vec<Act> {
    vec![Act::Write("NEW.md"), Act::Commit]
}

// ── "Accept the finished change?" ───────────────────────────────────────────────────────────

/// Three days with the page closed: nobody reads the task in between, and nothing is held for it.
#[test]
fn a_finished_change_waits_for_days_with_the_page_closed_and_holds_nothing() {
    let w = World::new(true, 60, vec![finished_change(), finished_change()]);
    let server = w.server();
    let task = w.start(&server).unwrap();
    let card = w.parked(&task);
    assert_eq!(card.get("action").as_str(), Some("review_change"));
    assert_eq!(card.get("parked"), &JValue::Undefined);
    std::thread::sleep(Duration::from_millis(400));
    w.pass(72);
    assert_eq!(w.status(&task), "waiting_approval");
    assert_eq!(w.count(&task, "approval.decided"), 0);
    assert_eq!((w.held(), w.seen.lock().unwrap().open), (0, 0));
    // The project goes on meanwhile.
    let second = w.start(&server).unwrap();
    w.parked(&second);

    w.answer(&server, &task, "approve", &id_of(&card)).unwrap();
    let job = w.ended(&task);
    assert_eq!(job.status.as_str(), Some("completed"));
    assert_eq!(accepted(&job), (Some(true), Some("approve".into())));
    assert_eq!(w.status(&second), "waiting_approval", "its own question");
}

#[test]
fn a_finished_change_waits_over_restarts_and_a_no_is_a_no() {
    let w = World::new(true, 60, vec![finished_change()]);
    let task = w.start(&w.server()).unwrap();
    let card = w.parked(&task);
    for _ in 0..2 {
        let server = w.server();
        server.facts(&w.tenant).unwrap();
        w.pass(9);
        assert_eq!(w.status(&task), "waiting_approval");
        assert_eq!(w.count(&task, "job.interrupted"), 0);
    }
    let server = w.server();
    w.answer(&server, &task, "deny", &id_of(&card)).unwrap();
    let job = w.ended(&task);
    assert_eq!(accepted(&job), (Some(false), Some("deny".into())));
}

/// The answer was on file and the server ended before it wrote the task's end.
#[test]
fn an_answer_on_file_counts_after_a_restart_and_only_as_what_it_was() {
    for (said, yes) in [("approve", true), ("deny", false)] {
        let w = World::new(true, 60, vec![finished_change()]);
        let server = w.server();
        let task = w.start(&server).unwrap();
        let card = w.parked(&task);
        w.answer(&server, &task, said, &id_of(&card)).unwrap();
        w.ended(&task);
        let text = fs::read_to_string(w.journal(&task)).unwrap();
        let cut = text.trim_end().rfind('\n').unwrap();
        assert!(text[cut..].contains("job.completed"));
        fs::write(w.journal(&task), &text[..=cut]).unwrap();
        w.server().facts(&w.tenant).unwrap();
        let job = w.job(&task);
        assert_eq!(job.status.as_str(), Some("completed"), "{said}");
        assert_eq!(accepted(&job), (Some(yes), Some(said.into())));
    }
}

#[test]
fn a_stop_while_a_finished_change_waits_is_not_a_yes_and_a_late_yes_is_refused() {
    for restart in [false, true] {
        let w = World::new(true, 60, vec![finished_change()]);
        let mut server = w.server();
        let task = w.start(&server).unwrap();
        let card = w.parked(&task);
        if restart {
            server = w.server();
        }
        w.pass(8);
        let view = server.cancel(&w.tenant, PROJECT, &task).unwrap();
        assert_eq!(view.get("status").as_str(), Some("cancelled"), "at once");
        let late = w.answer(&server, &task, "approve", &id_of(&card));
        let late = late.unwrap_err();
        assert_eq!(late.status, Some(409));
        assert_eq!(late.result.get("code").as_str(), Some("ended"));
        let job = w.job(&task);
        assert_eq!(job.status.as_str(), Some("cancelled"));
        assert_ne!(accepted(&job).0, Some(true));
    }
}

#[test]
fn of_many_answers_at_once_one_counts() {
    let w = World::new(true, 60, vec![finished_change()]);
    let server = w.server();
    let task = w.start(&server).unwrap();
    let card = id_of(&w.parked(&task));
    let ok = std::thread::scope(|s| {
        let all: Vec<_> = (0..8)
            .map(|n| {
                let (w, server, task, card) = (&w, &server, &task, &card);
                let said = if n % 2 == 0 { "approve" } else { "deny" };
                s.spawn(move || match w.answer(server, task, said, card) {
                    Ok(_) => Some(said),
                    Err(e) => {
                        assert_eq!(e.status, Some(409));
                        None
                    }
                })
            })
            .collect();
        all.into_iter()
            .filter_map(|h| h.join().unwrap())
            .collect::<Vec<_>>()
    });
    assert_eq!(ok.len(), 1, "{ok:?}");
    assert_eq!(w.count(&task, "approval.decided"), 1);
    assert_eq!(accepted(&w.job(&task)).1.as_deref(), Some(ok[0]));
}

const FAILED: &str = "The model did not answer, so the task stopped. Try again in a moment.";

/// noevia#4687: the work of a run that failed is offered as a finished one's is, also after a restart,
/// and whatever the person says the task has still failed, with the same sentence.
#[test]
fn the_work_of_a_failed_run_waits_for_the_person_and_the_run_stays_failed() {
    for (said, yes) in [("approve", true), ("deny", false)] {
        let mut turn = finished_change();
        turn.push(Act::Fail(FAILED));
        let w = World::new(true, 60, vec![turn]);
        let task = w.start(&w.server()).unwrap();
        let card = w.parked(&task);
        assert_eq!(card.get("action").as_str(), Some("review_change"));
        let reason = card.get("reason").as_str().unwrap();
        assert!(
            reason.starts_with(&format!("The task did not finish: {FAILED} ")),
            "{reason}"
        );
        w.pass(9);
        let server = w.server();
        w.answer(&server, &task, said, &id_of(&card)).unwrap();
        let job = w.ended(&task);
        assert_eq!(job.status.as_str(), Some("failed"), "{said}");
        assert_eq!(job.error.as_str(), Some(FAILED), "{said}");
        assert_eq!(accepted(&job), (Some(yes), Some(said.into())));

        // The answer was on file and the server ended before it wrote the end: the same end.
        let text = fs::read_to_string(w.journal(&task)).unwrap();
        let cut = text.trim_end().rfind('\n').unwrap();
        fs::write(w.journal(&task), &text[..=cut]).unwrap();
        w.server().facts(&w.tenant).unwrap();
        let job = w.ended(&task);
        assert_eq!(job.status.as_str(), Some("failed"), "{said}");
        assert_eq!(job.error.as_str(), Some(FAILED), "{said}");
        assert_eq!(accepted(&job), (Some(yes), Some(said.into())));
    }
}

/// Nothing saved, nothing to ask: it fails at once. And a stop is a stop.
#[test]
fn a_failed_run_without_work_asks_nothing_and_a_stop_at_the_card_is_a_stop() {
    let w = World::new(true, 60, vec![vec![Act::Fail(FAILED)]]);
    let server = w.server();
    let task = w.start(&server).unwrap();
    let job = w.ended(&task);
    assert_eq!(job.status.as_str(), Some("failed"));
    assert_eq!(w.count(&task, "approval.requested"), 0);

    let mut turn = finished_change();
    turn.push(Act::Fail(FAILED));
    let w = World::new(true, 60, vec![turn]);
    let server = w.server();
    let task = w.start(&server).unwrap();
    w.parked(&task);
    server.cancel(&w.tenant, PROJECT, &task).unwrap();
    let job = w.ended(&task);
    assert_eq!(job.status.as_str(), Some("cancelled"));
    assert_ne!(accepted(&job).0, Some(true));
}

/// Every answer the page gets about a task, and what the journal says beside its own note (`parked`) and
/// the task's recorded error.
fn shown(w: &World, server: &Service, task: &str) -> String {
    let job = w.job(task);
    let card = job.waits().map_or(JValue::Null, |p| p.card());
    let mut view = server_projects::task_journals::code_view(&job, &card);
    server_projects::task_failure::tell(&job, &mut view);
    let row = server_projects::task_journals::active_row(&job, &JValue::Null, &card);
    let mut all = vec![view, row, server.facts(&w.tenant).unwrap()];
    for line in w.rows(task) {
        let JValue::Obj(mut items) = line.get("data").clone() else {
            continue;
        };
        let kind = line.get("type").as_str();
        items.retain(|(k, _)| k != "parked" && !(kind == Some("job.failed") && k == "error"));
        all.push(JValue::Obj(items));
    }
    wtf16::stringify(&JValue::Arr(all)).unwrap()
}

/// noevia#4701: the system's own text of a broken connection is on no card and in no answer; the card says
/// the same sentence, with the same id, as the task does in the end.
#[test]
fn the_card_of_a_failed_run_shows_no_raw_text() {
    const UNKNOWN: &str = "Something went wrong on the server, so the task stopped.";
    for raw in [
        "Broken pipe (os error 32)",
        "connect ECONNREFUSED 192.0.2.1:8080",
        "ENOENT: no such file or directory, open '/made/up/place'",
    ] {
        let mut turn = finished_change();
        turn.push(Act::Fail(raw));
        let w = World::new(true, 60, vec![turn]);
        let server = w.server();
        let task = w.start(&server).unwrap();
        let card = w.parked(&task);
        let reason = card.get("reason").as_str().unwrap();
        assert!(
            reason.starts_with(&format!("The task did not finish: {UNKNOWN} ")),
            "{reason}"
        );
        assert_eq!(card.get("failure").get("id").as_str(), Some("unknown"));
        let clean = |at: &str| {
            let all = shown(&w, &server, &task);
            for part in [raw, "os error", "ECONN", "192.0.2.1", "/made/up"] {
                assert!(!all.contains(part), "{at}: {part} in {all}");
            }
        };
        clean("waiting");
        w.answer(&server, &task, "deny", &id_of(&card)).unwrap();
        // The record keeps what really happened; the person gets the same sentence as on the card.
        let job = w.ended(&task);
        assert_eq!(job.error.as_str(), Some(raw));
        clean("ended");
        let late = server.cancel(&w.tenant, PROJECT, &task).unwrap();
        assert_eq!(late.get("error").as_str(), Some(UNKNOWN));
        assert_eq!(late.get("failure"), card.get("failure"));
    }
}

/// noevia#4711: a question that was open when the run failed is over. Its answer, a yes too, is refused and
/// does not answer the card for the work, which has an id of its own.
#[test]
fn a_question_open_at_the_failure_cannot_answer_the_card_for_the_work() {
    let mut turn = finished_change();
    turn.extend([Act::AskOn("npm test"), Act::Wait, Act::Fail(FAILED)]);
    let w = World::new(true, 60_000, vec![turn]);
    let server = w.server();
    let task = w.start(&server).unwrap();
    let old = w.live_card(&server, &task);
    w.seen.lock().unwrap().go = true;
    let card = w.parked(&task);
    assert_eq!(card.get("action").as_str(), Some("review_change"));
    assert_ne!(id_of(&card), old);
    for said in ["approve", "approve_all", "deny"] {
        let late = w.answer(&server, &task, said, &old).unwrap_err();
        assert_eq!(late.status, Some(409), "{said}");
    }
    // Also where the server has forgotten the old one.
    let server = w.server();
    let late = w.answer(&server, &task, "approve", &old).unwrap_err();
    assert_eq!(late.status, Some(409));
    let waits = w.job(&task);
    assert_eq!(
        waits.waits().map(|p| p.id().to_string()),
        Some(id_of(&card))
    );

    w.answer(&server, &task, "deny", &id_of(&card)).unwrap();
    let job = w.ended(&task);
    assert_eq!(job.status.as_str(), Some("failed"));
    assert_eq!(accepted(&job), (Some(false), Some("deny".into())));
}

fn ends_without_a_question(w: &World, server: &Service, task: &str) {
    let job = w.ended(task);
    assert_eq!(job.status.as_str(), Some("completed"));
    assert!(!w.rows(task).iter().any(|r| {
        r.get("type").as_str() == Some("approval.requested")
            && r.get("data").get("action").as_str() == Some("review_change")
    }));
    let review = job.review.clone().unwrap();
    assert_eq!(review.get("code").as_str(), Some("no_change"));
    assert_eq!(accepted(&job), (Some(false), Some("none".into())));
    let next = w.start(server).unwrap();
    w.parked(&next);
}

#[test]
fn a_task_that_changed_nothing_ends_by_itself() {
    let w = World::new(true, 60_000, vec![vec![], finished_change()]);
    let server = w.server();
    let task = w.start(&server).unwrap();
    ends_without_a_question(&w, &server, &task);
}

#[test]
fn declining_the_only_action_ends_the_task_by_itself() {
    let w = World::new(
        true,
        60_000,
        vec![vec![Act::Ask("npm test")], finished_change()],
    );
    let server = w.server();
    let task = w.start(&server).unwrap();
    let card = w.live_card(&server, &task);
    w.answer(&server, &task, "deny", &card).unwrap();
    ends_without_a_question(&w, &server, &task);
}

#[test]
fn a_change_that_was_taken_back_ends_the_task_by_itself() {
    let back = vec![Act::Write("NEW.md"), Act::Commit, Act::Remove("NEW.md")];
    let w = World::new(true, 60_000, vec![back, finished_change()]);
    let server = w.server();
    let task = w.start(&server).unwrap();
    ends_without_a_question(&w, &server, &task);
}

/// One was declined, the other is there: he is still asked about that one.
#[test]
fn declining_one_of_two_leaves_the_question_for_the_other() {
    let two = vec![Act::Ask("npm test"), Act::Write("NEW.md"), Act::Commit];
    let w = World::new(true, 60_000, vec![two]);
    let server = w.server();
    let task = w.start(&server).unwrap();
    let card = w.live_card(&server, &task);
    w.answer(&server, &task, "deny", &card).unwrap();
    let card = w.parked(&task);
    assert_eq!(card.get("action").as_str(), Some("review_change"));
    let files = card.get("paths");
    assert_eq!(files, &JValue::Arr(vec![JValue::Str("NEW.md".into())]));
}

// ── a question in the middle of a run ───────────────────────────────────────────────────────

fn asks(command: &'static str) -> Vec<Act> {
    vec![Act::Write("WORK.md"), Act::Ask(command)]
}

/// The program is let go with its work saved; after nine hours and a restart the yes goes on in the
/// same folder, and allows that one command once.
#[test]
fn a_question_sleeps_over_hours_and_a_restart_and_a_yes_allows_that_one_action_once() {
    let on = vec![
        Act::Ask("npm test -- other"),
        Act::Ask("npm test"),
        Act::Ask("npm test"),
    ];
    let w = World::new(false, 250, vec![asks("npm test"), on]);
    let task = w.start(&w.server()).unwrap();
    let card = w.parked(&task);
    assert_eq!(card.get("command").as_str(), Some("npm test"));
    assert_eq!(card.get("asleep"), &JValue::Bool(true));
    assert_eq!(w.count(&task, "approval.decided"), 0, "nobody answered");
    assert!(!w
        .seen
        .lock()
        .unwrap()
        .answers
        .iter()
        .any(|a| a.contains("allowed")));
    let work = git(&w.repo(), &["show", &format!("noevia/task-{task}:WORK.md")]);
    assert_eq!(
        work, "QA work",
        "saved, though the agent never committed it"
    );

    w.pass(9);
    let mut w = w;
    w.hold = Duration::from_secs(60);
    w.seen.lock().unwrap().answers.clear();
    let server = w.server();
    w.answer(&server, &task, "approve", &id_of(&card)).unwrap();
    // Another command is another question.
    let other = w.live_card(&server, &task);
    assert_ne!(other, id_of(&card));
    w.answer(&server, &task, "deny", &other).unwrap();
    // The allowed one runs without a question; the second time it is one again.
    until("the third question", || {
        w.seen.lock().unwrap().answers.len() == 2
    });
    let again = w.live_card(&server, &task);
    w.answer(&server, &task, "deny", &again).unwrap();
    assert_eq!(w.ended(&task).status.as_str(), Some("completed"));
    let seen = w.seen.lock().unwrap();
    assert_eq!(
        seen.answers,
        [
            "npm test -- other: refused",
            "npm test: allowed",
            "npm test: refused"
        ]
    );
    assert_eq!(seen.prompts.len(), 2);
    assert!(seen.prompts[1].contains("QA: tidy the notes."));
    assert!(seen.prompts[1].contains("The person allowed it."));
}

#[test]
fn a_no_to_a_sleeping_question_goes_on_without_the_action() {
    let w = World::new(false, 250, vec![asks("npm test"), vec![Act::Write("B.md")]]);
    let server = w.server();
    let task = w.start(&server).unwrap();
    let card = w.parked(&task);
    w.answer(&server, &task, "deny", &id_of(&card)).unwrap();
    assert_eq!(w.ended(&task).status.as_str(), Some("completed"));
    let seen = w.seen.lock().unwrap();
    assert!(seen.prompts[1].contains("The person declined it."));
    let twice = w.answer(&server, &task, "approve", &id_of(&card));
    assert_eq!(twice.unwrap_err().status, Some(409));
}

#[test]
fn a_stop_ends_a_sleeping_task_and_a_late_yes_starts_nothing() {
    let w = World::new(false, 250, vec![asks("npm test"), asks("npm test")]);
    let task = w.start(&w.server()).unwrap();
    let card = w.parked(&task);
    let server = w.server();
    server.cancel(&w.tenant, PROJECT, &task).unwrap();
    assert_eq!(w.status(&task), "cancelled");
    let late = w.answer(&server, &task, "approve", &id_of(&card));
    assert_eq!(late.unwrap_err().status, Some(409));
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(w.seen.lock().unwrap().prompts.len(), 1);
}

/// He answers in the moment the task is being put aside.
#[test]
fn an_answer_while_the_task_falls_asleep_is_not_lost() {
    let mut w = World::new(
        false,
        250,
        vec![asks("npm test"), vec![Act::Ask("npm test")]],
    );
    w.slow = true;
    let server = w.server();
    let task = w.start(&server).unwrap();
    let card = w.live_card(&server, &task);
    until("the program is gone", || w.seen.lock().unwrap().open == 0);
    assert!(w.job(&task).waits().is_none(), "still on its way");
    w.seen.lock().unwrap().answers.clear();
    w.answer(&server, &task, "approve", &card).unwrap();
    assert_eq!(w.ended(&task).status.as_str(), Some("completed"));
    assert_eq!(w.seen.lock().unwrap().answers, ["npm test: allowed"]);
}

/// What refuses the wake-up leaves the question waiting: a tune, or the project's running task.
#[test]
fn an_answer_that_cannot_go_on_yet_leaves_the_question() {
    let mut w = World::new(
        false,
        250,
        vec![asks("npm test"), asks("npm run a"), vec![]],
    );
    let task = w.start(&w.server()).unwrap();
    let card = id_of(&w.parked(&task));
    w.hold = Duration::from_secs(60);
    let server = w.server();
    w.gate.tuning.store(true, Ordering::SeqCst);
    let tuned = w.answer(&server, &task, "approve", &card);
    assert_eq!(tuned.unwrap_err().status, Some(503));
    assert_eq!(w.status(&task), "waiting_approval");
    w.gate.tuning.store(false, Ordering::SeqCst);

    let other = w.start(&server).unwrap();
    w.live_card(&server, &other);
    let busy = w.answer(&server, &task, "approve", &card).unwrap_err();
    assert_eq!(busy.status, Some(409));
    assert!(busy.message.contains("still waits"), "{busy:?}");
    assert_eq!(w.status(&task), "waiting_approval");
    server.cancel(&w.tenant, PROJECT, &other).unwrap();
    w.ended(&other);
    until("the lease is back", || w.held() == 0);
    w.answer(&server, &task, "approve", &card).unwrap();
    assert_eq!(w.ended(&task).status.as_str(), Some("completed"));
}

/// The yes was to one tool. Another one with the same arguments is another question.
#[test]
fn a_yes_fits_only_the_tool_he_was_asked_about() {
    let on = vec![Act::Look("open_file"), Act::Look("list_folder")];
    let mut w = World::new(false, 250, vec![vec![Act::Look("list_folder")], on]);
    let task = w.start(&w.server()).unwrap();
    let card = w.parked(&task);
    assert_eq!(card.get("command").as_str(), Some(""));
    w.hold = Duration::from_secs(60);
    w.seen.lock().unwrap().answers.clear();
    let server = w.server();
    w.answer(&server, &task, "approve", &id_of(&card)).unwrap();
    let other = w.live_card(&server, &task);
    w.answer(&server, &task, "deny", &other).unwrap();
    w.ended(&task);
    assert_eq!(
        w.seen.lock().unwrap().answers,
        ["open_file: refused", "list_folder: allowed"]
    );
}

/// Where the page offers no "Allow" there is none: not for a waiting program, not for a sleeping
/// task. The question stays, and a no is a no.
#[test]
fn a_question_that_hides_what_it_does_cannot_be_allowed() {
    let named = || vec![Act::Named("tracker_close")];
    for hold in [60_000, 250] {
        let w = World::new(false, hold, vec![named(), vec![]]);
        let server = w.server();
        let task = w.start(&server).unwrap();
        let card = if hold == 250 {
            id_of(&w.parked(&task))
        } else {
            w.live_card(&server, &task)
        };
        for yes in ["approve", "approve_all"] {
            let refused = w.answer(&server, &task, yes, &card).unwrap_err();
            assert_eq!(refused.status, Some(409));
            assert_eq!(refused.result.get("code").as_str(), Some("not_whole"));
        }
        assert_eq!(w.status(&task), "waiting_approval");
        w.answer(&server, &task, "deny", &card).unwrap();
        assert_eq!(w.ended(&task).status.as_str(), Some("completed"));
    }
}

/// The tests ran before the task slept: its result, and so its review, still know of them.
#[test]
fn what_ran_before_the_sleep_still_counts() {
    let first = vec![Act::Ran, Act::Ask("npm run build")];
    let w = World::new(false, 250, vec![first, vec![Act::Ran]]);
    let server = w.server();
    let task = w.start(&server).unwrap();
    let card = w.parked(&task);
    w.answer(&server, &task, "deny", &id_of(&card)).unwrap();
    let job = w.ended(&task);
    let ran = job.result.get("meta").get("commands").as_num();
    assert_eq!(ran, Some(2.0), "{:?}", job.result);
}

/// The server ended while the task took its folder up again, or git failed there: the question can
/// still be answered.
#[test]
fn a_wake_up_that_was_cut_off_can_be_done_again() {
    for claimed in [false, true] {
        let w = World::new(false, 250, vec![asks("npm test"), vec![]]);
        let task = w.start(&w.server()).unwrap();
        let card = w.parked(&task);
        let spaces = code_workspace::Workspaces::new(code_workspace::Options {
            dir: w.tenant.clone(),
            tree_root: None,
            owner: None,
            noevia: None,
            mode: None,
            epoch: "the server that ended".into(),
            change_max_buffer: None,
        });
        if claimed {
            spaces.reclaim(&task, &[]).unwrap();
        } else {
            let half = Path::new(spaces.trees_root()).join(&task);
            fs::create_dir_all(half.join("half")).unwrap();
        }
        let server = w.server();
        w.answer(&server, &task, "deny", &id_of(&card)).unwrap();
        assert_eq!(
            w.ended(&task).status.as_str(),
            Some("completed"),
            "{claimed}"
        );
        let branch = format!("noevia/task-{task}:WORK.md");
        assert_eq!(git(&w.repo(), &["show", &branch]), "QA work");
    }
}

/// The sleep leaves a commit on the branch, and the turn after it rewrites that one. The work is saved
/// beside the old branch, nothing is forced, and everything he is shown names the branch it is on.
#[test]
fn a_task_that_slept_and_rewrote_its_commits_is_saved_beside() {
    let after = vec![Act::Write("B.md"), Act::Amend];
    let w = World::new(true, 250, vec![asks("npm test"), after]);
    let server = w.server();
    let task = w.start(&server).unwrap();
    let card = w.parked(&task);
    let old = format!("noevia/task-{task}");
    let tip = git(&w.repo(), &["rev-parse", &old]);
    w.answer(&server, &task, "deny", &id_of(&card)).unwrap();
    until("the finished change", || {
        w.job(&task).waits().is_some_and(|p| p.kind() == "review")
    });
    assert_eq!(git(&w.repo(), &["rev-parse", &old]), tip, "left as it was");
    let new = format!("{old}-2");
    let files = git(&w.repo(), &["ls-tree", "--name-only", &new]);
    assert!(
        files.contains("B.md") && files.contains("WORK.md"),
        "{files}"
    );
    let job = w.job(&task);
    let card = job.waits().unwrap().card();
    let named = card.get("arguments").get("branch").as_str();
    assert_eq!(named, Some(new.as_str()), "the card");
    assert_eq!(
        job.checkpoint.get("branch").as_str(),
        Some(new.as_str()),
        "the row"
    );
    w.answer(&server, &task, "approve", &id_of(&card)).unwrap();
    let result = w.ended(&task).result;
    assert_eq!(
        result.get("branch").as_str(),
        Some(new.as_str()),
        "the result"
    );
}

/// The same, where the turn after the sleep does not come to its end: he stops it, or it asks again and
/// sleeps again. The row names the branch the work is on.
#[test]
fn a_rewriting_turn_that_does_not_end_still_names_its_branch() {
    for stopped in [true, false] {
        let after = vec![Act::Write("B.md"), Act::Amend, Act::Ask("npm run a")];
        let mut w = World::new(false, 250, vec![asks("npm test"), after]);
        let task = w.start(&w.server()).unwrap();
        let card = id_of(&w.parked(&task));
        if stopped {
            // The second question holds its program until he stops it.
            w.hold = Duration::from_secs(60);
        }
        let server = w.server();
        w.answer(&server, &task, "deny", &card).unwrap();
        if stopped {
            w.live_card(&server, &task);
            server.cancel(&w.tenant, PROJECT, &task).unwrap();
            assert_eq!(w.ended(&task).status.as_str(), Some("cancelled"));
        } else {
            until("it sleeps again", || {
                let job = w.job(&task);
                job.waits().is_some_and(|p| p.id() != card)
            });
        }
        let new = format!("noevia/task-{task}-2");
        let files = git(&w.repo(), &["ls-tree", "--name-only", &new]);
        assert!(files.contains("B.md"), "{files}");
        let row = w.job(&task).checkpoint;
        assert_eq!(row.get("branch").as_str(), Some(&*new), "stopped: {stopped}");
        let tip = git(&w.repo(), &["rev-parse", &new]);
        assert_eq!(row.get("headSha").as_str(), Some(&*tip));
    }
}

/// And where it fails: the card for the work it saved, the row and the failure's result name that branch
/// too, and the task still ends as failed.
#[test]
fn a_rewriting_turn_that_fails_offers_its_work_under_its_branch() {
    let why = "QA: the model did not answer.";
    let after = vec![Act::Write("B.md"), Act::Amend, Act::Fail(why)];
    let w = World::new(true, 250, vec![asks("npm test"), after]);
    let server = w.server();
    let task = w.start(&server).unwrap();
    let card = id_of(&w.parked(&task));
    w.answer(&server, &task, "deny", &card).unwrap();
    until("the question for the saved work", || {
        w.job(&task).waits().is_some_and(|p| p.kind() == "review")
    });
    let new = format!("noevia/task-{task}-2");
    let job = w.job(&task);
    let card = job.waits().unwrap().card();
    let named = card.get("arguments").get("branch").as_str();
    assert_eq!(named, Some(&*new), "the card");
    let row = job.checkpoint.get("branch").as_str();
    assert_eq!(row, Some(&*new), "the row");
    w.answer(&server, &task, "approve", &id_of(&card)).unwrap();
    let job = w.ended(&task);
    assert_eq!(job.status.as_str(), Some("failed"));
    let result = job.result.get("branch").as_str();
    assert_eq!(result, Some(&*new), "the result");
}
