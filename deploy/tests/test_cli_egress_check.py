"""deploy/cli-runner/check-cli-egress.sh against a fake docker: only an image that refuses a broken `=` rule passes."""
import os
import pathlib
import subprocess
import tempfile
import unittest

SCRIPT = pathlib.Path(__file__).resolve().parents[1] / "cli-runner" / "check-cli-egress.sh"
FAKE = """#!/bin/sh
echo "$*" >> "$FAKE_DIR/calls"
case "$1" in
  image) [ -z "$FAKE_MISSING" ] ;;
  run) echo c0ffee ;;
  logs) echo "$FAKE_LOG" >&2 ;;
  rm) ;;
  *) exit 9 ;;
esac
"""


class CliEgressCheck(unittest.TestCase):
    def check(self, log, missing=""):
        with tempfile.TemporaryDirectory() as d:
            docker = pathlib.Path(d, "docker")
            docker.write_text(FAKE)
            docker.chmod(0o755)
            env = {**os.environ, "DOCKER": str(docker), "FAKE_DIR": d, "FAKE_LOG": log, "FAKE_MISSING": missing,
                   "CLI_EGRESS_CHECK_S": "1"}
            r = subprocess.run(["bash", str(SCRIPT), "proxy:x"], env=env, capture_output=True, text=True, timeout=30)
            return r, pathlib.Path(d, "calls").read_text().splitlines()

    def test_a_proxy_that_reads_the_rules_passes(self):
        r, calls = self.check('egress-proxy: CODE_EGRESS_STATIC_DOMAINS: invalid exact-host entry "="')
        self.assertEqual(r.returncode, 0, r.stderr)
        run = next(c for c in calls if c.startswith("run "))
        self.assertIn("--network none", run)
        self.assertNotIn(" -v ", run)
        self.assertEqual(calls[-1], "rm -f c0ffee")

    def test_an_older_silent_or_missing_one_is_refused(self):
        for log, missing in [('{"event":"egress.listening","grants":0}', ""), ("", ""), ("", "1")]:
            r, calls = self.check(log, missing)
            self.assertEqual(r.returncode, 1, (log, missing, r.stdout))
            self.assertIn("REFUSED", r.stderr)
            if not missing:
                self.assertEqual(calls[-1], "rm -f c0ffee", "the container is removed")


if __name__ == "__main__":
    unittest.main()
