#!/usr/bin/env python3
"""Tests for sweep.py: a fake cargo and a fake pcrun, synthetic targets only. No cargo, no network."""
import json
import os
import shutil
import subprocess
import sys
import tempfile
import textwrap
import time
import unittest

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import sweep  # noqa: E402


def write(path, text=""):
    with open(path, "w") as f:
        f.write(text)


def read(path):
    with open(path) as f:
        return f.read()


def script(path, body):
    write(path, "#!%s\n%s" % (sys.executable, textwrap.dedent(body)))
    os.chmod(path, 0o755)
    return path


class Scratch(unittest.TestCase):
    def setUp(self):
        self.dir = tempfile.mkdtemp()
        self.addCleanup(shutil.rmtree, self.dir, True)

    def path(self, name):
        return os.path.join(self.dir, name)


class RunOne(Scratch):
    def run_body(self, body, limit=10):
        return sweep.run_one([script(self.path("t"), body)], self.dir, dict(os.environ), limit)

    def test_pass(self):
        self.assertEqual(self.run_body("print('ok')")["status"], "pass")

    def test_fail_names_the_failed_tests(self):
        row = self.run_body(
            """
            print("failures:\\n\\n---- a::one stdout ----\\nboom\\n\\nfailures:\\n    a::one\\n    two\\n\\ntest result: FAILED")
            raise SystemExit(101)
            """
        )
        self.assertEqual((row["status"], row["tests"]), ("fail", ["a::one", "two"]))

    def test_a_hang_is_a_timeout(self):
        start = time.monotonic()
        row = self.run_body("import time\ntime.sleep(60)", limit=1)
        self.assertEqual(row["status"], "timeout")
        self.assertLess(time.monotonic() - start, 20)

    def test_nothing_the_binary_started_outlives_it(self):
        mark = self.path("late")
        child = "import time,sys; time.sleep(1.5); open(%r, 'w').close()" % mark
        self.run_body("import subprocess,sys\nsubprocess.Popen([sys.executable, '-c', %r])" % child)
        time.sleep(3)
        self.assertFalse(os.path.exists(mark))

    @unittest.skipUnless(os.path.isdir("/proc"), "GUARD_ENV cleanup scans /proc on Linux")
    def test_setsid_grandchild_is_killed(self):
        mark = self.path("escaped")
        child = "import time; time.sleep(1.5); open(%r, 'w').close()" % mark
        row = self.run_body(
            "import subprocess,sys\n"
            "subprocess.Popen([sys.executable, '-c', %r], start_new_session=True)" % child
        )
        self.assertEqual(row["status"], "pass")
        self.assertNotIn("guard_leftover", row)
        time.sleep(2.5)
        self.assertFalse(os.path.exists(mark))


class CargoTimeout(Scratch):
    @unittest.skipUnless(os.path.isdir("/proc"), "GUARD_ENV cleanup scans /proc on Linux")
    def test_cargo_timeout_kills_group_and_setsid_grandchild(self):
        mark = self.path("cargo-escaped")
        fake = script(
            self.path("hang-cargo"),
            """
            import subprocess, sys, time
            child = "import time; time.sleep(3.0); open(%r, 'w').close()"
            subprocess.Popen([sys.executable, "-c", child], start_new_session=True)
            time.sleep(60)
            """
            % (mark,),
        )
        old = os.environ.get("CARGO")
        os.environ["CARGO"] = fake
        try:
            start = time.monotonic()
            code, out = sweep.cargo(["build"], self.dir, timeout=1)
        finally:
            if old is None:
                os.environ.pop("CARGO", None)
            else:
                os.environ["CARGO"] = old
        self.assertEqual(code, sweep.TIMEOUT_EXIT)
        self.assertEqual(out, "")
        self.assertLess(time.monotonic() - start, 15)
        time.sleep(3.5)
        self.assertFalse(os.path.exists(mark))

    def test_cargo_normal_exit_kills_group_child_without_guard_env(self):
        mark = self.path("cargo-stripped-guard")
        fake = script(
            self.path("exit-cargo"),
            """
            import os, subprocess, sys
            env = dict(os.environ)
            env.pop(%r, None)
            child = "import time; time.sleep(2.0); open(%r, 'w').close()"
            subprocess.Popen(
                [sys.executable, "-c", child],
                env=env,
                stdin=subprocess.DEVNULL,
                stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL,
            )
            """
            % (sweep.GUARD_ENV, mark),
        )
        old = os.environ.get("CARGO")
        os.environ["CARGO"] = fake
        try:
            code, _ = sweep.cargo(["build"], self.dir, timeout=10)
        finally:
            if old is None:
                os.environ.pop("CARGO", None)
            else:
                os.environ["CARGO"] = old
        self.assertEqual(code, 0)
        time.sleep(2.5)
        self.assertFalse(os.path.exists(mark))


class DoneFile(Scratch):
    def test_header_roundtrip_and_stale_cleanup(self):
        p = self.path(sweep.DONE_FILE)
        sweep.write_done_file(p, "run-abc-1", {"a:lib:a": {}, "b:test:b": {}})
        header, done = sweep.parse_done_file(p)
        self.assertEqual(header.get("run_id"), "run-abc-1")
        self.assertEqual(header.get("pid"), str(os.getpid()))
        self.assertEqual(done, {"a:lib:a", "b:test:b"})
        # Live PID file is preserved.
        self.assertFalse(sweep.cleanup_stale_done_file(p))
        self.assertTrue(os.path.exists(p))
        # Dead PID file is removed.
        write(p, sweep.format_done_header("old-run", pid=999999999, started=1) + "a:lib:a\n")
        self.assertTrue(sweep.cleanup_stale_done_file(p))
        self.assertFalse(os.path.exists(p))
        # Headerless legacy file is removed.
        write(p, "a:lib:a\n")
        self.assertTrue(sweep.cleanup_stale_done_file(p))
        self.assertFalse(os.path.exists(p))


class Judge(unittest.TestCase):
    rows = {
        "a:lib:a": {"status": "pass"},
        "b:test:b": {"status": "fail", "tests": ["x", "y"]},
        "c:test:c": {"status": "timeout", "tests": []},
    }

    def test_empty_list_makes_every_failure_a_regression(self):
        self.assertEqual(sweep.judge(self.rows, {}), (["b:test:b", "c:test:c"], []))

    def test_listed_targets_and_tests_are_not(self):
        known = {"b:test:b": {"x", "y"}, "c:test:c": None, "a:lib:a": None}
        self.assertEqual(sweep.judge(self.rows, known), ([], ["a:lib:a"]))

    def test_a_new_failing_test_in_a_listed_target_is(self):
        self.assertEqual(sweep.judge(self.rows, {"b:test:b": {"x"}, "c:test:c": None})[0], ["b:test:b"])

    def test_a_listed_test_does_not_cover_a_timeout(self):
        self.assertIn("c:test:c", sweep.judge(self.rows, {"c:test:c": {"x"}})[0])


# `metadata` declares three targets, one behind a feature; `build` produces two, one of them only when asked
# for with its feature; `gone` never builds.
FAKE_CARGO = """
import json, os, sys, time
root = os.getcwd()
args = sys.argv[1:]
if args[0] == "metadata":
    target = lambda name, **extra: dict({"name": name, "kind": ["test"], "test": True, "doctest": False}, **extra)
    print(json.dumps({"target_directory": root + "/target", "packages": [{
        "id": "p1", "name": "p", "version": "1.0.0", "manifest_path": root + "/rs/Cargo.toml",
        "targets": [target("good"), target("gone"), target("gated", **{"required-features": ["f"]})]}]}))
    raise SystemExit(0)
if os.environ.get("FAKE_CARGO_HANG"):
    time.sleep(60)
name = "gated" if "--features" in args else "good"
print(json.dumps({"reason": "compiler-artifact", "package_id": "p1", "executable": root + "/" + name,
                  "target": {"name": name, "kind": ["test"]}, "profile": {"test": True}}))
"""

# Runs the inner mode here, as the build host would; FAKE_ONCE cuts the first run off after one result.
FAKE_PCRUN = """
import os, subprocess, sys
state = os.environ["FAKE_STATE"]
count = int(open(state).read()) if os.path.exists(state) else 0
open(state, "w").write(str(count + 1))
if count < int(os.environ.get("FAKE_REFUSE", "0")):
    raise SystemExit(75)
if os.environ.get("FAKE_DEAD"):
    print("sync failed")
    raise SystemExit(2)
command = sys.argv[sys.argv.index("--") + 1].split()
command[0:2] = [sys.executable, os.environ["SWEEP"]]
done = subprocess.run(command, stdout=subprocess.PIPE, text=True)
out = done.stdout.splitlines(True)
if os.environ.get("FAKE_ONCE") and count == 0:
    out = out[:2]
sys.stdout.write("".join(out))
raise SystemExit(done.returncode)
"""


class EndToEnd(Scratch):
    def setUp(self):
        super().setUp()
        os.mkdir(self.path("rs"))
        write(self.path("rs/Cargo.toml"))
        subprocess.run(["git", "init", "-q", self.dir], check=True)
        subprocess.run(
            ["git", "-c", "user.name=qa", "-c", "user.email=qa@example.com", "commit", "-q", "--allow-empty", "-m", "qa"],
            cwd=self.dir,
            check=True,
        )
        script(self.path("good"), "print('ok')")
        script(self.path("gated"), "print('ok')")
        script(self.path("cargo"), FAKE_CARGO)
        script(self.path("pcrun"), FAKE_PCRUN)
        write(self.path("known"), "# empty\n")

    def sweep(self, extra_args=(), **env):
        full = dict(
            os.environ,
            CARGO=self.path("cargo"),
            FAKE_STATE=self.path("state"),
            SWEEP=os.path.abspath(sweep.__file__),
            **env,
        )
        done = subprocess.run(
            [sys.executable, sweep.__file__, "--pcrun", self.path("pcrun"), "--known", self.path("known"),
             "--report", self.path("report.txt"), "--inbox", self.path("inbox"), "--retry", "0", "--wait", "30"]
            + list(extra_args),
            cwd=self.dir,
            env=full,
            stdout=subprocess.PIPE,
            text=True,
        )
        return done.returncode, read(self.path("inbox"))

    def test_a_target_that_does_not_build_is_a_regression(self):
        code, inbox = self.sweep()
        self.assertEqual(code, 1, inbox)
        self.assertIn(" rs-sweep -> main ", inbox)
        self.assertIn("3 targets, 2 pass, 0 fail, 0 timeout, 1 build-fail; regressions: p:test:gone", inbox)
        self.assertFalse(os.path.exists(self.path(sweep.DONE_FILE)))

    def test_listed_it_passes(self):
        write(self.path("known"), "p:test:gone  # never builds\n")
        code, inbox = self.sweep()
        self.assertEqual(code, 0, inbox)
        self.assertIn("no regressions", inbox)

    def test_a_cut_off_run_is_resumed_and_refusals_are_waited_out(self):
        code, inbox = self.sweep(FAKE_ONCE="1")
        self.assertEqual(code, 1, inbox)
        self.assertIn("2 pass", inbox)
        self.assertEqual(read(self.path("state")), "2")
        os.remove(self.path("state"))
        code, inbox = self.sweep(FAKE_REFUSE="2")
        self.assertEqual((code, read(self.path("state"))), (1, "3"), inbox)

    def test_a_sweep_that_cannot_run_says_so(self):
        code, inbox = self.sweep(FAKE_DEAD="1")
        self.assertEqual(code, 2, inbox)
        self.assertIn("INCOMPLETE: a run made no progress (exit 2): sync failed", inbox)

    def test_build_timeout_aborts_cleanly_as_incomplete(self):
        code, inbox = self.sweep(extra_args=("--build-timeout", "1"), FAKE_CARGO_HANG="1")
        self.assertEqual(code, 2, inbox)
        self.assertIn("INCOMPLETE: a run made no progress (exit 124)", inbox)
        self.assertIn("build timed out after 1s", inbox)
        self.assertNotIn("build-fail", inbox.split("INCOMPLETE")[0])

    def test_stale_done_file_is_removed_before_run(self):
        write(
            self.path(sweep.DONE_FILE),
            sweep.format_done_header("stale-run", pid=999999999, started=1) + "p:test:good\n",
        )
        code, inbox = self.sweep()
        self.assertEqual(code, 1, inbox)
        self.assertIn("3 targets, 2 pass, 0 fail, 0 timeout, 1 build-fail", inbox)
        self.assertFalse(os.path.exists(self.path(sweep.DONE_FILE)))

    def test_inner_ignores_mismatched_run_id_done_file(self):
        write(
            self.path(sweep.DONE_FILE),
            sweep.format_done_header("other-run", pid=os.getpid(), started=1) + "p:test:good\n",
        )
        done = subprocess.run(
            [sys.executable, sweep.__file__, "--inner", "--run-id", "expected-run"],
            cwd=self.dir,
            env=dict(os.environ, CARGO=self.path("cargo")),
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
        )
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertIn("ignoring stale", done.stderr)
        self.assertIn('"id": "p:test:good"', done.stdout)


if __name__ == "__main__":
    unittest.main()
