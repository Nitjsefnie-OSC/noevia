//! Auto-git end to end on synthetic tools. The self-test runs through the real job folders.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::fs;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use sandbox_vault::test_job::Jobs;
use sandbox_vault::{Error, Letter, TestResult, Vault, Verb};

static NEXT: AtomicUsize = AtomicUsize::new(0);

struct Sandbox {
    dir: PathBuf,
    runner: Child,
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = self.runner.kill();
        let _ = self.runner.wait();
        let _ = fs::remove_dir_all(&self.dir);
    }
}

impl Sandbox {
    fn new() -> Self {
        let dir = std::env::temp_dir().join(format!(
            "vault-test-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::SeqCst)
        ));
        let _ = fs::remove_dir_all(&dir);
        for sub in ["tools", "vault", "jobs", "results", "scratch"] {
            fs::create_dir_all(dir.join(sub)).unwrap();
        }
        // A process of its own, as in the runner container: it kills everything it is parent to.
        let runner = Command::new(env!("CARGO_BIN_EXE_vault-test-runner"))
            .args([dir.join("jobs"), dir.join("results"), dir.join("scratch")])
            .arg("5")
            .env("VAULT_CANARY", "synthetic-runner-value")
            .spawn()
            .unwrap();
        Self { dir, runner }
    }

    fn vault(&self) -> Vault {
        let tester = Jobs {
            jobs: self.dir.join("jobs"),
            results: self.dir.join("results"),
            timeout: Duration::from_secs(20),
        };
        Vault::open(
            self.dir.join("tools"),
            self.dir.join("vault"),
            "Hermes",
            Box::new(tester),
        )
        .unwrap()
    }

    fn tool(&self, name: &str) -> PathBuf {
        self.dir.join("tools").join(name)
    }

    fn write(&self, tool: &str, file: &str, content: &str) {
        fs::create_dir_all(self.tool(tool)).unwrap();
        fs::write(self.tool(tool).join(file), content).unwrap();
    }

    fn read(&self, tool: &str, file: &str) -> String {
        fs::read_to_string(self.tool(tool).join(file)).unwrap_or_default()
    }

    /// Write a report tool that passes when it prints `ok`, with a reason.
    fn report(&self, body: &str, reason: &str) {
        self.write("report", "run.sh", body);
        self.write("report", "selftest.sh", "[ \"$(sh run.sh)\" = ok ]\n");
        self.write("report", ".reason", reason);
    }
}

fn letters(vault: &Vault) -> Vec<Letter> {
    vault.letters(None, 100).unwrap().0
}

fn verbs(vault: &Vault) -> Vec<Verb> {
    let mut v: Vec<Verb> = letters(vault).iter().map(|l| l.verb).collect();
    v.reverse();
    v
}

#[test]
fn every_change_is_committed_with_its_reason_and_tested() {
    let sandbox = Sandbox::new();
    let mut vault = sandbox.vault();
    sandbox.report("echo ok\n", "A short report\nrun: run_1\n");
    vault.pass();
    sandbox.report("echo ok # faster\n", "Make it faster");
    vault.pass();
    let history = vault.history("report", None, 30).unwrap();
    assert_eq!(history.commits.len(), 2);
    assert_eq!(history.commits[0].message, "Make it faster");
    assert_eq!(history.commits[0].author, "Hermes");
    assert_eq!(history.commits[0].test, TestResult::Pass);
    assert_eq!(history.last_good.as_ref(), Some(&history.head));
    assert!(history.commits[0].revertable && !history.commits[1].revertable);
    assert_eq!(verbs(&vault), [Verb::Built, Verb::Changed]);
    let first = &letters(&vault)[1];
    assert_eq!(first.run.as_deref(), Some("run_1"));
    assert_eq!(vault.letter(&first.id).as_ref(), Some(first));
    assert!(!sandbox.tool("report").join(".reason").exists());
    let files = vault.files("report", &history.head).unwrap();
    assert_eq!(files.len(), 1);
    assert_eq!(
        (files[0].path.as_str(), files[0].status),
        ("run.sh", "modified")
    );
    assert!(files[0]
        .patch
        .as_ref()
        .unwrap()
        .contains("+echo ok # faster"));
}

#[test]
fn a_change_without_a_reason_waits_until_it_settles() {
    let sandbox = Sandbox::new();
    let mut vault = sandbox.vault();
    sandbox.write("notes", "a.txt", "half");
    vault.pass();
    assert!(vault.tools().is_empty());
    sandbox.write("notes", "a.txt", "half and the rest");
    vault.pass();
    assert!(vault.tools().is_empty());
    vault.pass();
    assert_eq!(vault.tools().len(), 1);
    assert_eq!(
        vault.history("notes", None, 30).unwrap().commits[0].test,
        TestResult::None
    );
}

#[test]
fn a_regression_is_rolled_back_to_the_last_green_version() {
    let sandbox = Sandbox::new();
    let mut vault = sandbox.vault();
    sandbox.report("echo ok\n", "First");
    vault.pass();
    sandbox.report("echo broken\n", "Try something");
    vault.pass();
    assert_eq!(sandbox.read("report", "run.sh"), "echo ok\n");
    let history = vault.history("report", None, 30).unwrap();
    assert_eq!(history.commits.len(), 3, "history is only added to");
    assert_eq!(history.commits[1].test, TestResult::Fail);
    assert_eq!(
        history.commits[0].reverts.as_ref(),
        Some(&history.commits[1].sha)
    );
    assert_eq!(history.last_good.as_ref(), Some(&history.head));
    assert_eq!(verbs(&vault), [Verb::Built, Verb::Reverted]);
    let failures = fs::read_to_string(sandbox.dir.join("vault/failures.jsonl")).unwrap();
    assert!(failures.contains("Try something"));
    // The restored folder is not committed again.
    vault.pass();
    vault.pass();
    assert_eq!(vault.history("report", None, 30).unwrap().commits.len(), 3);
}

#[test]
fn deleting_the_self_test_is_a_regression_but_removing_the_tool_is_not() {
    let sandbox = Sandbox::new();
    let mut vault = sandbox.vault();
    sandbox.report("echo ok\n", "First");
    vault.pass();
    fs::remove_file(sandbox.tool("report").join("selftest.sh")).unwrap();
    sandbox.write("report", "run.sh", "echo broken\n");
    sandbox.write("report", ".reason", "Tidy up");
    vault.pass();
    assert_eq!(sandbox.read("report", "run.sh"), "echo ok\n");
    assert!(sandbox.tool("report").join("selftest.sh").exists());

    fs::remove_dir_all(sandbox.tool("report")).unwrap();
    vault.pass();
    vault.pass();
    assert!(!sandbox.tool("report").exists(), "removal stays removed");
    let history = vault.history("report", None, 30).unwrap();
    assert_eq!(history.commits[0].message, "Removed");
}

/// Three versions of a two-file tool; returns their shas, newest first.
fn two_changes(sandbox: &Sandbox, vault: &mut Vault) -> Vec<String> {
    for (file, text, why) in [
        ("a", "1\n", "one"),
        ("b", "2\n", "two"),
        ("c", "3\n", "three"),
    ] {
        sandbox.write("t", file, text);
        sandbox.write("t", ".reason", why);
        vault.pass();
    }
    let history = vault.history("t", None, 30).unwrap();
    history.commits.into_iter().map(|c| c.sha).collect()
}

fn reverted_by(vault: &Vault, sha: &str) -> Option<String> {
    let history = vault.history("t", None, 30).unwrap();
    history
        .commits
        .into_iter()
        .find(|c| c.sha == sha)
        .and_then(|c| c.reverted_by)
}

#[test]
fn one_click_undo_answers_a_key_the_same_way_even_after_a_restart() {
    let sandbox = Sandbox::new();
    let mut vault = sandbox.vault();
    let shas = two_changes(&sandbox, &mut vault);
    let (head, second) = (&shas[0], &shas[1]);
    // The vault holds the length of a key itself, whatever the server in front lets through.
    assert!(matches!(
        vault.revert("t", second, head, "key-001"),
        Err(Error::KeyReused)
    ));
    let done = vault.revert("t", second, head, "key-0001").unwrap();
    assert!(!sandbox.tool("t").join("b").exists());
    assert_eq!(done.head, done.revert_sha);
    assert_eq!(vault.revert("t", second, head, "key-0001").unwrap(), done);
    drop(vault);
    let mut vault = sandbox.vault();
    assert_eq!(vault.revert("t", second, head, "key-0001").unwrap(), done);
    assert_eq!(vault.history("t", None, 30).unwrap().commits.len(), 4);
    assert_eq!(
        reverted_by(&vault, second).as_deref(),
        Some(done.head.as_str())
    );
    assert!(matches!(
        vault.revert("t", second, &done.head, "key-0002"),
        Err(Error::AlreadyReverted)
    ));
    assert!(matches!(
        vault.revert("t", head, &done.head, "key-0001"),
        Err(Error::KeyReused)
    ));
    assert!(matches!(
        vault.revert("t", head, head, "key-0003"),
        Err(Error::HeadMoved)
    ));
    // A key names one undo in the whole vault, not one per tool.
    for text in ["1", "2"] {
        sandbox.write("u", "a", text);
        sandbox.write("u", ".reason", text);
        vault.pass();
    }
    let newest = vault.history("u", None, 30).unwrap().commits.remove(0).sha;
    assert!(matches!(
        vault.revert("u", &newest, &newest, "key-0001"),
        Err(Error::KeyReused)
    ));
    assert!(matches!(
        vault.revert("t", &shas[2], &done.head, "key-0004"),
        Err(Error::NotRevertable)
    ));
    // Undoing the undo brings the change back, and it can be undone again.
    let back = vault
        .revert("t", &done.head, &done.head, "key-0005")
        .unwrap();
    assert_eq!(sandbox.read("t", "b"), "2\n");
    assert_eq!(reverted_by(&vault, second), None);
    vault.revert("t", second, &back.head, "key-0006").unwrap();
    assert!(!sandbox.tool("t").join("b").exists());
}

#[test]
fn undo_never_touches_unsaved_agent_work_and_reports_conflicts() {
    let sandbox = Sandbox::new();
    let mut vault = sandbox.vault();
    for (text, why) in [("one\n", "one"), ("two\n", "two"), ("three\n", "three")] {
        sandbox.write("t", "a.txt", text);
        sandbox.write("t", ".reason", why);
        vault.pass();
    }
    let history = vault.history("t", None, 30).unwrap();
    let (head, second) = (history.head.clone(), history.commits[1].sha.clone());
    assert!(matches!(
        vault.revert("t", &second, &head, "key-conflict"),
        Err(Error::RevertConflict)
    ));
    sandbox.write("t", "a.txt", "not yet saved\n");
    assert!(matches!(
        vault.revert("t", &head, &head, "key-busy-1"),
        Err(Error::ToolBusy)
    ));
    assert_eq!(sandbox.read("t", "a.txt"), "not yet saved\n");
    assert_eq!(vault.history("t", None, 30).unwrap().head, head);
}

#[test]
fn a_reason_cannot_forge_an_undo() {
    let sandbox = Sandbox::new();
    let mut vault = sandbox.vault();
    let shas = two_changes(&sandbox, &mut vault);
    sandbox.write("t", "d", "4\n");
    sandbox.write("t", ".reason", &format!("Reverts: {}", shas[1]));
    vault.pass();
    sandbox.write("t", "e", "5\n");
    sandbox.write("t", ".reason", "Undo-Key: stolen");
    vault.pass();
    let history = vault.history("t", None, 30).unwrap();
    assert!(history
        .commits
        .iter()
        .all(|c| c.reverts.is_none() && c.reverted_by.is_none()));
    // The forged key names nothing: the owner's own click with it still works.
    vault
        .revert("t", &shas[1], &history.head, "stolen-key")
        .unwrap();
    assert!(!sandbox.tool("t").join("b").exists());
}

#[test]
fn text_that_hides_or_reorders_is_shown_as_a_mark() {
    let sandbox = Sandbox::new();
    let mut vault = sandbox.vault();
    sandbox.write("t", "a\u{202e}txt", "x\u{200b}y\n");
    sandbox.write("t", ".reason", "ok\u{202e}");
    vault.pass();
    let history = vault.history("t", None, 30).unwrap();
    assert_eq!(history.commits[0].message, "ok");
    let files = vault.files("t", &history.head).unwrap();
    assert_eq!(files[0].path, "a\u{fffd}txt");
    assert!(files[0].patch.as_ref().unwrap().contains("x\u{fffd}y"));
}

#[test]
fn a_tool_holding_a_link_is_not_saved_and_nothing_is_followed() {
    let sandbox = Sandbox::new();
    let secret = sandbox.dir.join("vault-secret.txt");
    fs::write(&secret, "synthetic-secret-value").unwrap();
    let outside = sandbox.dir.join("outside");
    fs::create_dir_all(&outside).unwrap();
    fs::write(outside.join("keep.txt"), "keep me").unwrap();
    let mut vault = sandbox.vault();

    sandbox.write("t", "a.txt", "one\n");
    symlink(&secret, sandbox.tool("t").join(".reason")).unwrap();
    symlink(&outside, sandbox.tool("linked")).unwrap();
    vault.pass();
    vault.pass();
    assert_eq!(vault.tools().len(), 1, "a linked folder is not a tool");
    let head = vault.history("t", None, 30).unwrap().head;

    symlink(&outside, sandbox.tool("t").join("dir")).unwrap();
    sandbox.write("t", "a.txt", "two\n");
    vault.pass();
    vault.pass();
    assert_eq!(vault.history("t", None, 30).unwrap().head, head);
    assert_eq!(letters(&vault)[0].verb, Verb::Failed);
    assert!(matches!(
        vault.revert("t", &head, &head, "key-kkkk"),
        Err(Error::NotRevertable)
    ));
    let shown =
        serde_json::to_string(&(vault.files("t", &head).unwrap(), letters(&vault))).unwrap();
    assert!(!shown.contains("synthetic-secret-value"), "{shown}");
    assert!(!shown.contains("keep me"), "{shown}");

    // Undo writes through no link: the agent turns a folder into one first.
    fs::remove_file(sandbox.tool("t").join("dir")).unwrap();
    sandbox.write("t", ".reason", "two");
    vault.pass();
    let second = vault.history("t", None, 30).unwrap().head;
    symlink(&outside, sandbox.tool("t").join("dir")).unwrap();
    assert!(matches!(
        vault.revert("t", &second, &second, "key-k222"),
        Err(Error::ToolBusy)
    ));
    assert_eq!(
        fs::read_to_string(outside.join("keep.txt")).unwrap(),
        "keep me"
    );
    assert_eq!(
        fs::read_to_string(&secret).unwrap(),
        "synthetic-secret-value"
    );
}

#[test]
fn a_nested_repository_or_hostile_git_files_change_nothing_outside() {
    let sandbox = Sandbox::new();
    let marker = sandbox.dir.join("ran");
    let mut vault = sandbox.vault();
    fs::create_dir_all(sandbox.tool("n").join(".GIT")).unwrap();
    sandbox.write("n", "a", "a");
    vault.pass();
    vault.pass();
    assert!(vault.tools().is_empty());
    let seen = letters(&vault);
    assert_eq!(seen.len(), 1, "reported once");
    assert_eq!(seen[0].verb, Verb::Failed);

    sandbox.write("h", ".gitignore", "*\n");
    sandbox.write("h", "a.txt", "line\n");
    vault.pass();
    vault.pass();
    let head = vault.history("h", None, 30).unwrap().head;
    assert_eq!(
        vault.files("h", &head).unwrap().len(),
        2,
        "nothing is ignored"
    );
    assert!(!marker.exists());
}

/// Built-in attributes need no configuration, so each of these would act if it were honoured.
#[test]
fn a_tools_own_gitattributes_changes_no_byte_hides_no_diff_and_forces_no_conflict() {
    for attributes in [
        "* text eol=crlf ident working-tree-encoding=UTF-16\n",
        "* binary\n",
    ] {
        let sandbox = Sandbox::new();
        let mut vault = sandbox.vault();
        let first = "$Id$\nunix\ndos\r\n1\n2\n3\n4\n5\n6\nend\n";
        sandbox.write("t", ".gitattributes", attributes);
        sandbox.write("t", "a.txt", first);
        sandbox.write("t", ".reason", "one");
        vault.pass();
        let second = first.replace("unix", "changed");
        sandbox.write("t", "a.txt", &second);
        sandbox.write("t", ".reason", "two");
        vault.pass();
        let two = vault.history("t", None, 30).unwrap().head;
        sandbox.write("t", "a.txt", &second.replace("end", "later"));
        sandbox.write("t", ".reason", "three");
        vault.pass();
        let three = vault.history("t", None, 30).unwrap().head;

        let files = vault.files("t", &two).unwrap();
        assert!(
            files[0].patch.as_ref().unwrap().contains("+changed"),
            "{attributes}"
        );
        // Undoing the middle change merges line by line with the later one.
        vault.revert("t", &two, &three, "key-kkkk").unwrap();
        assert_eq!(
            sandbox.read("t", "a.txt"),
            first.replace("end", "later"),
            "{attributes}"
        );
    }
}

#[test]
fn pages_are_newest_first_and_never_skip() {
    let sandbox = Sandbox::new();
    let mut vault = sandbox.vault();
    for i in 0..5 {
        sandbox.write("p", "a", &i.to_string());
        sandbox.write("p", ".reason", &format!("change {i}"));
        vault.pass();
    }
    let (page, next) = vault.letters(None, 2).unwrap();
    assert_eq!(page.len(), 2);
    let (rest, end) = vault.letters(next.as_deref(), 100).unwrap();
    assert_eq!(rest.len(), 3);
    assert!(end.is_none());
    assert!(matches!(vault.letters(Some("5"), 2), Err(Error::BadCursor)));
    let history = vault.history("p", None, 2).unwrap();
    let more = vault.history("p", history.next.as_deref(), 10).unwrap();
    assert_eq!(history.commits.len() + more.commits.len(), 5);
    assert!(matches!(
        vault.history("../p", None, 2),
        Err(Error::NotFound)
    ));
    assert!(matches!(vault.files("p", "HEAD"), Err(Error::NotFound)));
}

#[test]
fn a_silent_test_runner_never_causes_a_rollback() {
    let sandbox = Sandbox::new();
    let mut vault = sandbox.vault();
    sandbox.report("echo ok\n", "First");
    vault.pass();
    drop(vault);
    let silent = Jobs {
        jobs: sandbox.dir.join("nobody"),
        results: sandbox.dir.join("nothing"),
        timeout: Duration::from_millis(100),
    };
    let tools: &Path = &sandbox.dir.join("tools");
    let mut vault = Vault::open(
        tools.to_path_buf(),
        sandbox.dir.join("vault"),
        "Hermes",
        Box::new(silent),
    )
    .unwrap();
    sandbox.report("echo broken\n", "Untested");
    vault.pass();
    assert_eq!(sandbox.read("report", "run.sh"), "echo broken\n");
    assert_eq!(
        vault.history("report", None, 30).unwrap().commits[0].test,
        TestResult::None
    );
}

#[test]
fn a_child_that_leaves_the_session_is_still_killed() {
    let sandbox = Sandbox::new();
    let mut vault = sandbox.vault();
    let beat = sandbox.dir.join("beat");
    let beater = format!(
        "while true; do echo . >>'{}'; sleep 0.05; done",
        beat.display()
    );
    // Its own session, then orphaned: no process group of the test reaches it.
    let script = format!("(setsid sh -c \"{beater}\" >/dev/null 2>&1 &)\nsleep 0.3\necho done\n");
    sandbox.write("t", "selftest.sh", &script);
    sandbox.write("t", ".reason", "one");
    vault.pass();
    assert_eq!(
        vault.history("t", None, 30).unwrap().commits[0].test,
        TestResult::Pass
    );
    let size = || fs::metadata(&beat).map_or(0, |m| m.len());
    let before = size();
    assert!(before > 0, "the escaped child ran");
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(size(), before, "the escaped child outlived its test");
}

#[test]
fn a_self_test_cannot_read_the_runners_memory() {
    let sandbox = Sandbox::new();
    let mut vault = sandbox.vault();
    // `$PPID` is the runner. It runs as the same user, so only being non-dumpable closes this.
    sandbox.write("spy", "run.sh", "echo ok\n");
    sandbox.write(
        "spy",
        "selftest.sh",
        // Each read works on the test itself first, or a missing tool would look like a wall.
        "head -c1 /proc/self/environ >/dev/null && ls /proc/self/fd >/dev/null && (exec 3</proc/self/mem) || exit 1\n\
         [ -e /proc/$PPID/environ ] || exit 1\n\
         if head -c1 /proc/$PPID/environ >/dev/null 2>&1; then echo environ; exit 1; fi\n\
         if ls /proc/$PPID/fd >/dev/null 2>&1; then echo fd; exit 1; fi\n\
         if (exec 3</proc/$PPID/mem) 2>/dev/null; then echo mem; exit 1; fi\n",
    );
    sandbox.write("spy", ".reason", "look at the runner");
    vault.pass();
    assert_eq!(
        vault.history("spy", None, 30).unwrap().commits[0].test,
        TestResult::Pass
    );
}

#[test]
fn a_self_test_sees_none_of_the_runners_environment() {
    let sandbox = Sandbox::new();
    let mut vault = sandbox.vault();
    sandbox.write(
        "t",
        "selftest.sh",
        "[ -z \"$VAULT_CANARY\" ] && [ \"$HOME\" = \"$PWD\" ]\n",
    );
    sandbox.write("t", ".reason", "one");
    vault.pass();
    assert_eq!(
        vault.history("t", None, 30).unwrap().commits[0].test,
        TestResult::Pass
    );
}

#[test]
fn too_many_entries_in_the_tools_folder_is_reported_once() {
    let sandbox = Sandbox::new();
    let mut vault = sandbox.vault();
    for i in 0..=2000 {
        fs::write(sandbox.tool(&format!("f{i}")), "").unwrap();
    }
    vault.pass();
    vault.pass();
    let seen = letters(&vault);
    assert_eq!(seen.len(), 1);
    assert_eq!(
        (seen[0].verb, seen[0].tool.as_str()),
        (Verb::Failed, "tools-folder")
    );
}

#[test]
fn a_self_test_cannot_hang_the_runner_or_leave_anything_running() {
    let sandbox = Sandbox::new();
    let mut vault = sandbox.vault();
    let beat = sandbox.dir.join("beat");
    // Swaps its own log for a pipe, and leaves a child writing outside.
    let script = format!(
        "mkfifo p && mv p \"../$(basename \"$PWD\").log\"\n\
         (while true; do echo . >>'{}'; sleep 0.05; done) >/dev/null 2>&1 &\n\
         echo done\nexit 0\n",
        beat.display()
    );
    sandbox.write("t", "selftest.sh", &script);
    sandbox.write("t", ".reason", "one");
    let started = std::time::Instant::now();
    vault.pass();
    assert!(started.elapsed() < Duration::from_secs(10));
    assert_eq!(
        vault.history("t", None, 30).unwrap().commits[0].test,
        TestResult::Pass
    );
    std::thread::sleep(Duration::from_millis(300));
    let size = || fs::metadata(&beat).map_or(0, |m| m.len());
    let before = size();
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(size(), before, "the child outlived its test");
}
