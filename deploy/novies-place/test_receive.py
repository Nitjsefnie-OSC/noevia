#!/usr/bin/env python3
"""Tests for receive.sh, run the way SSH runs it: a command, and bytes on standard input."""

import concurrent.futures
import os
import pathlib
import re
import subprocess
import tempfile
import time
import unittest

HERE = pathlib.Path(__file__).resolve().parent
SCRIPT = HERE / "receive.sh"
LIMIT = 8 * 1024 * 1024


class ReceiveTests(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.dir = pathlib.Path(tmp.name) / "place"
        self.dir.mkdir()
        self.page = self.dir / "snapshot.json"

    def send(self, raw, *args, env=None):
        return subprocess.run(
            ["bash", str(SCRIPT), *(args or [str(self.dir)])],
            input=raw,
            capture_output=True,
            timeout=60,
            env={**os.environ, **(env or {})},
        )

    def push(self, body):
        return self.send(b"%d\n" % len(body) + body)

    def assert_kept(self, proc, message):
        self.assertEqual(proc.returncode, 1, proc)
        self.assertIn(message, proc.stderr.decode())
        self.assertIn("the old page is kept", proc.stderr.decode())
        self.assertEqual(proc.stdout, b"")
        self.assertEqual(self.page.read_bytes(), b"old")
        self.assertEqual(os.listdir(self.dir), ["snapshot.json"])

    def test_stores_the_bytes_exactly_and_only_readable(self):
        body = '{"snapshot_html":"<p>caf\u00e9 $(id) `id` \\n</p>"}\n\n'.encode() + bytes(range(256))
        proc = self.push(body)
        self.assertEqual((proc.returncode, proc.stderr), (0, b""), proc)
        self.assertEqual(proc.stdout, b"stored %d bytes\n" % len(body))
        self.assertEqual(self.page.read_bytes(), body)
        self.assertEqual(self.page.stat().st_mode & 0o777, 0o440)
        self.assertEqual(self.page.stat().st_nlink, 1)
        self.assertEqual(os.listdir(self.dir), ["snapshot.json"])

    def test_exact_limit_is_stored_and_one_byte_more_keeps_the_old_page(self):
        self.page.write_bytes(b"old")
        self.assert_kept(self.push(b"x" * (LIMIT + 1)), f"over the limit of {LIMIT} bytes (8 MiB)")
        self.assertEqual(self.push(b"x" * LIMIT).returncode, 0)
        self.assertEqual(self.page.stat().st_size, LIMIT)

    def test_a_transfer_of_another_length_keeps_the_old_page(self):
        self.page.write_bytes(b"old")
        for raw in (b"10\n123456789", b"10\n", b"10\n12345678901", b"10\n" + b"x" * 5_000_000):
            self.assert_kept(self.send(raw), "does not have the announced 10 bytes")

    def test_a_bad_first_line_keeps_the_old_page(self):
        self.page.write_bytes(b"old")
        for first in (b"", b"\n", b"0\n", b"010\n", b"-1\n", b"1e3\n", b" 5\n", b"a[$(id>x)]\n",
                      b"$(id)\n", b'{"snapshot_html":"x"}\n'):
            self.assert_kept(self.send(first + b"x" * 20), "line 1 must be the byte count")
        self.assert_kept(self.send(b"9" * 40 + b"\nx"), "over the limit")

    def test_the_input_and_the_requested_command_are_never_run(self):
        marker = self.dir.parent / "ran"
        body = f"$(touch {marker})\n`touch {marker}`\n; touch {marker}\n".encode()
        proc = self.send(b"%d\n" % len(body) + body, env={"SSH_ORIGINAL_COMMAND": f"touch {marker}"})
        self.assertEqual(proc.returncode, 0, proc)
        self.assertFalse(marker.exists())
        self.assertEqual(self.page.read_bytes(), body)

    def test_missing_folder_is_reported(self):
        proc = self.send(b"1\nx", str(self.dir / "nowhere"))
        self.assertEqual(proc.returncode, 1)
        self.assertIn("does not exist", proc.stderr.decode())

    def test_a_folder_in_the_way_is_not_written_into(self):
        self.page.mkdir()
        self.assertEqual(self.push(b"x").returncode, 1)
        self.assertEqual(os.listdir(self.page), [])
        self.assertEqual(os.listdir(self.dir), ["snapshot.json"])

    def test_leftovers_of_killed_pushes_go_away_and_running_ones_stay(self):
        old, new = self.dir / ".incoming.old", self.dir / ".incoming.new"
        for f in (old, new):
            f.write_bytes(b"x")
        os.utime(old, (time.time() - 7200,) * 2)
        self.assertEqual(self.push(b"x").returncode, 0)
        self.assertEqual(sorted(os.listdir(self.dir)), [".incoming.new", "snapshot.json"])

    def test_parallel_pushes_leave_one_whole_page(self):
        bodies = [bytes([65 + i % 26]) * (100_000 + i) for i in range(40)]
        with concurrent.futures.ThreadPoolExecutor(20) as pool:
            for proc in pool.map(self.push, bodies):
                self.assertEqual(proc.returncode, 0, proc)
        self.assertIn(self.page.read_bytes(), bodies)
        self.assertEqual(os.listdir(self.dir), ["snapshot.json"])

    def test_a_sender_that_stops_midway_keeps_the_old_page(self):
        self.page.write_bytes(b"old")
        proc = subprocess.Popen(
            ["bash", str(SCRIPT), str(self.dir)], stdin=subprocess.PIPE, stderr=subprocess.PIPE
        )
        proc.stdin.write(b"100\nhalf")
        proc.stdin.flush()
        time.sleep(0.5)
        self.assertEqual(self.page.read_bytes(), b"old")
        _, err = proc.communicate(timeout=30)
        self.assertEqual(proc.returncode, 1)
        self.assertIn(b"the old page is kept", err)
        self.assertEqual(os.listdir(self.dir), ["snapshot.json"])


class GuideTests(unittest.TestCase):
    def test_the_key_line_allows_the_script_and_nothing_else(self):
        lines = [
            line
            for line in (HERE / "authorized_keys.template").read_text().splitlines()
            if line and not line.startswith("#")
        ]
        self.assertEqual(
            lines,
            ['restrict,command="/bin/bash /boot/config/novies-place/receive.sh" '
             "ssh-ed25519 <PUBLIC_KEY> novies-place"],
        )
        self.assertIn(lines[0], (HERE / "INSTALL.md").read_text())

    def test_the_flag_commands_in_the_guide_keep_other_values(self):
        guide = (HERE / "INSTALL.md").read_text()
        on = re.search(r"```bash\n(env_file=<env-file>\n.*?=1'.*?)```", guide, re.S).group(1)
        off = re.search(r"(sed -i '/\^NOEVIA_WORKSPACE_NOVIE_PLACE=/d' <env-file>)", guide).group(1)
        for start in ("OTHER=keep", "OTHER=keep\n", "NOEVIA_WORKSPACE_NOVIE_PLACE=0\nOTHER=keep", ""):
            with tempfile.TemporaryDirectory() as tmp:
                env = pathlib.Path(tmp) / "env"
                env.write_text(start)
                for script, flags in ((on, 1), (on, 1), (off, 0)):
                    subprocess.run(["bash", "-euc", script.replace("<env-file>", str(env))], check=True)
                    got = env.read_text().splitlines()
                    self.assertEqual(got.count("NOEVIA_WORKSPACE_NOVIE_PLACE=1"), flags, got)
                    self.assertEqual("OTHER=keep" in got, "OTHER" in start, got)


if __name__ == "__main__":
    unittest.main()
