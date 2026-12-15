"""Behaviour tests for deploy/cli-runner/array-hooks.sh (the array start/stop hooks for the CLI homes).

They run the real script against a temporary tools directory holding fake release-hooks.sh, cli-homes.sh and
backup-prerun.sh that record how they were called, plus a fake `docker`, Compose command and Unraid `notify` on PATH.
Nothing here touches Docker, emhttp or the host.
"""

import os
import shutil
import signal
import stat
import subprocess
import tempfile
import time
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
SCRIPT = REPO / "deploy" / "cli-runner" / "array-hooks.sh"

# Records "<script>|<arg>|<CLI_RUNNER_COMPOSE>|<cwd>"; FAKE_SLEEP_<arg> and FAKE_RC_<script>_<arg> shape its behaviour;
# cli-homes.sh status reports open=$FAKE_OPEN (a file holding yes/no, so a close can change it).
RECORDER = r"""#!/usr/bin/env bash
me=$(basename "$0" .sh); me=${me//-/_}; arg=${1:-none}; arg=${arg//-/_}
printf '%s|%s|%s|%s\n' "$me" "${1:-}" "${CLI_RUNNER_COMPOSE:-}" "$PWD" >> "$(dirname "$0")/calls.log"
state="$(dirname "$0")/../open.state"
if [ "$me" = cli_homes ] && [ "$arg" = status ]; then
  o=$(cat "$state" 2>/dev/null || echo no); echo "cli-homes: image=yes key=yes open=$o mounted=$o marker=yes"; exit 0
fi
s=FAKE_SLEEP_$arg; sleep "${!s:-0}"
r=FAKE_RC_${me}_$arg; rc=${!r:-0}
if [ "$rc" = 0 ] && { [ "$me/$arg" = cli_homes/close ] || [ "$me/$arg" = release_hooks/stop ]; }; then echo no > "$state"; fi
exit "$rc"
"""

FAKE_DOCKER = r"""#!/usr/bin/env bash
d=$(dirname "$0")
echo "$*" >> "$d/docker.log"
if [ "$1" = info ]; then
  n=$(( $(cat "$d/info.calls" 2>/dev/null || echo 0) + 1 )); echo "$n" > "$d/info.calls"
  up=${DOCKER_UP_AT:-1}; [ "$up" != 0 ] && [ "$n" -ge "$up" ]
fi
"""
FAKE_COMPOSE = r"""#!/usr/bin/env bash
echo "$*" >> "$(dirname "$0")/compose.log"
case " $* " in *" ps -q "*) echo cid-runner; echo cid-egress ;; esac
"""
FAKE_NOTIFY = '#!/usr/bin/env bash\nprintf "%s\\n" "$*" >> "$(dirname "$0")/notify.log"\n'


class ArrayHooks(unittest.TestCase):
    def setUp(self):
        self.sessions = []
        self.tmp = Path(tempfile.mkdtemp(prefix="array-hooks-"))
        self.tools = self.tmp / "tools"
        self.tools.mkdir(mode=0o700)
        self.project = self.tmp / "project"
        self.project.mkdir()
        shutil.copy(SCRIPT, self.tools / "array-hooks.sh")
        for name in ("release-hooks.sh", "cli-homes.sh", "backup-prerun.sh"):
            (self.tools / name).write_text(RECORDER)
        self.bin = self.tmp / "bin"
        self.bin.mkdir()
        for name, body in (("docker", FAKE_DOCKER), ("compose", FAKE_COMPOSE), ("notify", FAKE_NOTIFY)):
            (self.bin / name).write_text(body)
            (self.bin / name).chmod(0o755)
        self.compose = f"{self.bin}/compose -p qa-x -f a.yml"
        self.write_conf(f"CLI_RUNNER_COMPOSE={self.compose}\nCLI_RUNNER_PROJECT_DIR={self.project}\n")
        self.set_open(True)
        self.events = self.tmp / "plugin" / "event"
        self.prerun = self.tmp / "plugin" / "backup-prerun"
        (self.tmp / "plugin").mkdir()
        self.log = self.tmp / "hooks.log"
        self.env = dict(
            os.environ,
            PATH=f"{self.bin}:{os.environ['PATH']}",
            DOCKER=str(self.bin / "docker"),
            CLI_HOOKS_EVENT_DIR=str(self.events),
            CLI_HOOKS_PRERUN=str(self.prerun),
            CLI_HOOKS_LOG=str(self.log),
            CLI_HOOKS_NOTIFY=str(self.bin / "notify"),
            CLI_HOMES_ROOT_UID=str(os.getuid()),
            CLI_HOOKS_DOCKER_WAIT_S="5",
        )
        self.private()

    def tearDown(self):
        # Every process a test started runs in its own session: kill what is left of each (a hung fake, the background
        # "started"), so nothing outlives the test on the build host.
        for pid in self.sessions:
            try:
                os.killpg(pid, signal.SIGKILL)
            except (ProcessLookupError, PermissionError):
                pass
        shutil.rmtree(self.tmp, ignore_errors=True)

    def sh(self, cmd, env, timeout=60, check=False):
        p = subprocess.Popen(cmd, env=env, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True,
                             start_new_session=True)
        self.sessions.append(p.pid)
        try:
            out, err = p.communicate(timeout=timeout)
        except subprocess.TimeoutExpired:
            os.killpg(p.pid, signal.SIGKILL)
            out, err = p.communicate()
            raise
        r = subprocess.CompletedProcess(cmd, p.returncode, out, err)
        if check and r.returncode:
            raise subprocess.CalledProcessError(r.returncode, cmd, out, err)
        return r

    def private(self):
        for p in self.tools.iterdir():
            if p.name != "calls.log":
                p.chmod(0o600)
        self.tools.chmod(0o700)

    def write_conf(self, text):
        (self.tools / "array-hooks.conf").write_text(text)
        (self.tools / "array-hooks.conf").chmod(0o600)

    def set_open(self, is_open):
        (self.tmp / "open.state").write_text("yes" if is_open else "no")

    def run_hooks(self, *args, timeout=60, **env):
        return self.sh(["bash", str(self.tools / "array-hooks.sh"), *args], {**self.env, **env}, timeout=timeout)

    def calls(self, who=None):
        log = self.tools / "calls.log"
        lines = log.read_text().splitlines() if log.exists() else []
        return [l for l in lines if who is None or l.startswith(who + "|")]

    def notified(self):
        log = self.bin / "notify.log"
        return log.read_text() if log.exists() else ""

    def wait_for(self, cond, secs=10):
        end = time.time() + secs
        while time.time() < end:
            if cond():
                return True
            time.sleep(0.1)
        return cond()

    def test_install_writes_the_events_and_the_executable_backup_entry(self):
        r = self.run_hooks("install")
        self.assertEqual(r.returncode, 0, r.stderr)
        for f in ("started", "stopping_docker", "unmounting_disks"):
            p = self.events / f
            self.assertTrue(p.stat().st_mode & stat.S_IXUSR, p)
            self.assertIn(f"'{self.tools}/array-hooks.sh'", p.read_text())
        self.assertEqual(stat.S_IMODE(self.prerun.stat().st_mode), 0o755, "Appdata Backup skips a non-executable script")
        # The installed stopping_docker and unmounting_disks events, and the pre-run entry, reach their actions.
        self.sh(["bash", str(self.events / "stopping_docker")], self.env, check=True)
        self.assertEqual(self.calls("release_hooks"), [f"release_hooks|stop|{self.compose}|{self.project}"])
        self.set_open(True)
        self.sh(["bash", str(self.events / "unmounting_disks")], self.env, check=True)
        self.assertIn("cli_homes|close", "\n".join(self.calls("cli_homes")))
        self.sh([str(self.prerun)], self.env, check=True)
        self.assertEqual(self.calls("backup_prerun"), [f"backup_prerun||{self.compose}|{self.project}"])

    def test_the_started_event_never_holds_up_the_array_start(self):
        # emhttp waits for every event script: "started" must hand off and return at once, whatever the start takes.
        self.run_hooks("install")
        t0 = time.time()
        self.sh(["bash", str(self.events / "started")], {**self.env, "FAKE_SLEEP_start": "5"}, check=True)
        self.assertLess(time.time() - t0, 2.0, "the started event blocked")
        self.assertTrue(self.wait_for(lambda: self.calls("release_hooks"), 15))
        self.assertEqual(self.calls("release_hooks"), [f"release_hooks|start|{self.compose}|{self.project}"])

    def test_started_waits_for_docker_to_come_up(self):
        r = self.run_hooks("started", DOCKER_UP_AT="3")
        self.assertEqual(r.returncode, 0, r.stderr)
        self.assertEqual((self.bin / "info.calls").read_text().strip(), "3")
        self.assertEqual(len(self.calls("release_hooks")), 1)

    def test_started_never_starts_without_docker_and_says_so(self):
        r = self.run_hooks("started", DOCKER_UP_AT="0", CLI_HOOKS_DOCKER_WAIT_S="2")
        self.assertEqual(r.returncode, 1)
        self.assertIn("Docker did not come up", r.stderr)
        self.assertEqual(self.calls("release_hooks"), [])
        self.assertIn("-i alert", self.notified())

    def test_a_hung_stop_is_bounded_and_falls_back_to_docker_stop_and_close(self):
        t0 = time.time()
        r = self.run_hooks("stopping", FAKE_SLEEP_stop="60", CLI_HOOKS_STOP_TIMEOUT_S="2", CLI_HOOKS_STEP_TIMEOUT_S="5")
        self.assertLess(time.time() - t0, 20, "the stop event was not bounded")
        self.assertEqual(r.returncode, 0, r.stderr)
        self.assertIn("stop -t 10 cid-runner cid-egress", (self.bin / "docker.log").read_text())
        self.assertIn("cli_homes|close", "\n".join(self.calls("cli_homes")))
        self.assertIn("stopping the containers with docker", r.stdout)

    def test_a_stop_that_cannot_close_the_homes_raises_an_alert(self):
        r = self.run_hooks("stopping", FAKE_RC_release_hooks_stop="1", FAKE_RC_cli_homes_close="1")
        self.assertEqual(r.returncode, 1)
        self.assertIn("could not be closed", r.stderr)
        self.assertIn("-i alert", self.notified())

    def test_unmounting_closes_only_homes_that_are_still_open(self):
        self.set_open(False)
        self.assertEqual(self.run_hooks("unmounting").returncode, 0)
        self.assertNotIn("cli_homes|close", "\n".join(self.calls("cli_homes")))
        self.set_open(True)
        self.assertEqual(self.run_hooks("unmounting").returncode, 0)
        self.assertIn("cli_homes|close", "\n".join(self.calls("cli_homes")))
        self.set_open(True)
        r = self.run_hooks("unmounting", FAKE_RC_cli_homes_close="1")
        self.assertEqual(r.returncode, 1)
        self.assertIn("still open at unmount", self.notified())

    def test_a_refused_backup_check_closes_the_homes_and_alerts(self):
        # The plugin ignores the pre-run exit code: the homes must be closed by the time it returns.
        self.set_open(True)
        r = self.run_hooks("backup-prerun", FAKE_RC_backup_prerun_none="1")
        self.assertEqual(r.returncode, 1)
        self.assertIn("release_hooks|stop", "\n".join(self.calls("release_hooks")))
        self.assertIn("backup-check refused", self.notified())
        self.assertEqual((self.tmp / "open.state").read_text().strip(), "no")
        # A passing check does nothing else.
        (self.tools / "calls.log").unlink()
        self.assertEqual(self.run_hooks("backup-prerun").returncode, 0)
        self.assertEqual(self.calls("release_hooks"), [])

    def test_the_last_settings_line_wins(self):
        self.write_conf(f"CLI_RUNNER_COMPOSE=first -p qa-old\nCLI_RUNNER_PROJECT_DIR={self.project}\n"
                        f"CLI_RUNNER_COMPOSE={self.compose}\n")
        self.assertEqual(self.run_hooks("stopping").returncode, 0)
        self.assertEqual(self.calls("release_hooks"), [f"release_hooks|stop|{self.compose}|{self.project}"])

    def test_writable_or_foreign_owned_scripts_are_never_run_as_root(self):
        cases = [
            ("group-writable release hook", lambda: (self.tools / "release-hooks.sh").chmod(0o620)),
            ("group-writable backup pre-run", lambda: (self.tools / "backup-prerun.sh").chmod(0o620)),
            ("world-writable settings", lambda: (self.tools / "array-hooks.conf").chmod(0o602)),
            ("group-writable directory", lambda: self.tools.chmod(0o770)),
        ]
        for name, spoil in cases:
            with self.subTest(name):
                spoil()
                for event in ("install", "started", "stopping", "unmounting", "backup-prerun"):
                    r = self.run_hooks(event)
                    self.assertEqual(r.returncode, 1, (event, r.stdout))
                    self.assertIn("writable", r.stderr)
                self.assertEqual(self.calls(), [])
                self.assertFalse((self.events / "started").exists())
                self.private()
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

    def test_a_quote_in_a_path_is_refused_before_anything_is_written(self):
        # The paths are written into the event scripts inside single quotes.
        odd = self.tmp / "it's"
        shutil.copytree(self.tools, odd)
        odd.chmod(0o700)
        r = self.sh(["bash", str(odd / "array-hooks.sh"), "install"], self.env)
        self.assertEqual(r.returncode, 1)
        self.assertIn("holds a quote", r.stderr)
        self.assertFalse((self.events / "started").exists())
        self.assertFalse(self.prerun.exists())

    def test_settings_must_name_the_compose_command_and_project(self):
        self.write_conf("CLI_RUNNER_PROJECT_DIR=/nonexistent\n")
        r = self.run_hooks("stopping")
        self.assertEqual(r.returncode, 1)
        self.assertIn("CLI_RUNNER_COMPOSE is not set", r.stderr)
        self.assertEqual(self.calls(), [])


if __name__ == "__main__":
    unittest.main()
