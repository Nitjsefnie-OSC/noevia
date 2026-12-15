"""Behaviour tests for deploy/cli-runner/array-hooks.sh (the array start/stop hooks for the CLI homes).

They run the real script against a temporary tools directory holding fake release-hooks.sh / cli-homes.sh that record
how they were called, and a fake `docker` on PATH. Nothing here touches Docker, emhttp or the host.
"""

import os
import shutil
import stat
import subprocess
import tempfile
import time
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
SCRIPT = REPO / "deploy" / "cli-runner" / "array-hooks.sh"

RECORDER = """#!/usr/bin/env bash
printf '%s|%s|%s\\n' "$1" "$CLI_RUNNER_COMPOSE" "$PWD" >> "$(dirname "$0")/calls.log"
exit "${FAKE_RC:-0}"
"""


class ArrayHooks(unittest.TestCase):
    def setUp(self):
        self.tmp = Path(tempfile.mkdtemp(prefix="array-hooks-"))
        self.tools = self.tmp / "tools"
        self.tools.mkdir(mode=0o700)
        self.project = self.tmp / "project"
        self.project.mkdir()
        shutil.copy(SCRIPT, self.tools / "array-hooks.sh")
        for name in ("release-hooks.sh", "cli-homes.sh"):
            (self.tools / name).write_text(RECORDER)
        (self.tools / "array-hooks.conf").write_text(
            "# settings\nCLI_RUNNER_COMPOSE=docker compose -p qa-x -f a.yml\n"
            f"CLI_RUNNER_PROJECT_DIR={self.project}\n"
        )
        for p in self.tools.iterdir():
            p.chmod(0o600)
        self.bin = self.tmp / "bin"
        self.bin.mkdir()
        self.docker = self.bin / "docker"
        self.set_docker(up=True)
        self.events = self.tmp / "event"
        self.log = self.tmp / "hooks.log"
        self.env = dict(
            os.environ,
            PATH=f"{self.bin}:{os.environ['PATH']}",
            CLI_HOOKS_EVENT_DIR=str(self.events),
            CLI_HOOKS_LOG=str(self.log),
            CLI_HOMES_ROOT_UID=str(os.getuid()),
            CLI_HOOKS_DOCKER_WAIT_S="2",
        )

    def tearDown(self):
        shutil.rmtree(self.tmp, ignore_errors=True)

    def set_docker(self, up):
        self.docker.write_text("#!/bin/sh\nexit %d\n" % (0 if up else 1))
        self.docker.chmod(0o755)

    def run_hooks(self, *args, **env):
        return subprocess.run(
            ["bash", str(self.tools / "array-hooks.sh"), *args],
            env={**self.env, **env},
            capture_output=True,
            text=True,
            timeout=60,
        )

    def calls(self):
        log = self.tools / "calls.log"
        return log.read_text().splitlines() if log.exists() else []

    def test_install_writes_both_event_scripts_that_call_back_into_this_directory(self):
        r = self.run_hooks("install")
        self.assertEqual(r.returncode, 0, r.stderr)
        started = self.events / "started"
        stopping = self.events / "stopping_docker"
        for f in (started, stopping):
            self.assertTrue(f.stat().st_mode & stat.S_IXUSR, f)
            self.assertIn(f"'{self.tools}/array-hooks.sh'", f.read_text())
        self.assertIn(" started ", started.read_text())
        self.assertIn("nohup", started.read_text())
        self.assertIn(" stopping ", stopping.read_text())

        # The installed "started" event runs in the background and ends in release-hooks.sh start, in the project
        # directory, with the Compose command from the settings file.
        subprocess.run(["bash", str(started)], env=self.env, check=True, timeout=30)
        for _ in range(100):
            if self.calls():
                break
            time.sleep(0.1)
        self.assertEqual(self.calls(), [f"start|docker compose -p qa-x -f a.yml|{self.project}"])
        subprocess.run(["bash", str(stopping)], env=self.env, check=True, timeout=30)
        self.assertEqual(self.calls()[-1], f"stop|docker compose -p qa-x -f a.yml|{self.project}")
        self.assertIn("release-hooks.sh stop", self.log.read_text())

    def test_started_waits_for_docker_and_never_starts_without_it(self):
        self.set_docker(up=False)
        r = self.run_hooks("started")
        self.assertEqual(r.returncode, 1)
        self.assertIn("Docker did not come up", r.stderr)
        self.assertEqual(self.calls(), [])

    def test_a_failed_start_or_stop_is_reported(self):
        r = self.run_hooks("stopping", FAKE_RC="3")
        self.assertEqual(r.returncode, 1)
        self.assertIn("close the homes by hand", r.stderr)

    def test_writable_or_foreign_owned_scripts_are_never_run_as_root(self):
        cases = [
            ("group-writable release hook", lambda: (self.tools / "release-hooks.sh").chmod(0o620)),
            ("world-writable settings", lambda: (self.tools / "array-hooks.conf").chmod(0o602)),
            ("group-writable directory", lambda: self.tools.chmod(0o770)),
        ]
        for name, spoil in cases:
            with self.subTest(name):
                spoil()
                for event in ("install", "started", "stopping"):
                    r = self.run_hooks(event)
                    self.assertEqual(r.returncode, 1, (event, r.stdout))
                    self.assertIn("writable", r.stderr)
                self.assertEqual(self.calls(), [])
                self.assertFalse((self.events / "started").exists())
                for p in self.tools.iterdir():
                    p.chmod(0o600)
                self.tools.chmod(0o700)
        r = self.run_hooks("stopping", CLI_HOMES_ROOT_UID=str(os.getuid() + 1))
        self.assertEqual(r.returncode, 1)
        self.assertIn("must be owned by root", r.stderr)
        self.assertEqual(self.calls(), [])

    def test_a_symlinked_script_is_refused(self):
        real = self.tmp / "elsewhere.sh"
        real.write_text(RECORDER)
        (self.tools / "cli-homes.sh").unlink()
        (self.tools / "cli-homes.sh").symlink_to(real)
        r = self.run_hooks("stopping")
        self.assertEqual(r.returncode, 1)
        self.assertIn("is a symlink", r.stderr)
        self.assertEqual(self.calls(), [])

    def test_settings_must_name_the_compose_command_and_project(self):
        (self.tools / "array-hooks.conf").write_text("CLI_RUNNER_PROJECT_DIR=/nonexistent\n")
        (self.tools / "array-hooks.conf").chmod(0o600)
        r = self.run_hooks("stopping")
        self.assertEqual(r.returncode, 1)
        self.assertIn("CLI_RUNNER_COMPOSE is not set", r.stderr)
        self.assertEqual(self.calls(), [])


if __name__ == "__main__":
    unittest.main()
