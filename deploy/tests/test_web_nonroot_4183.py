"""#4183: web runs unprivileged: non-root user, every capability dropped, no-new-privileges, one-shot state hand-over.

Static checks of both compose copies and the rollback override, behaviour checks of the supervisor's
`--check-hardened`, `--require-hardened` and `--chown-state` modes (no root needed), and, when Docker and a local web
image are available, the same flags run for real in a disposable container (no network, no pull).
"""
import os
import pathlib
import re
import shutil
import stat
import subprocess
import tempfile
import unittest

ROOT = pathlib.Path(__file__).resolve().parents[2]
SUPERVISOR = ROOT / "build/web-supervisor.sh"
FILES = ["compose.yaml", "deploy/examples/unraid-compose-manager.yml"]
STATE_MOUNT = "/app/server/ui-data"
INIT_CAPS = {"CHOWN", "DAC_OVERRIDE"}


def block(text, name):
    match = re.search(rf"(?m)^  {re.escape(name)}:\n((?:(?:    .*|\s*)\n)+)", text)
    assert match, name
    return match.group(1)


def code(text):
    """The block without comment lines, so a comment that names a setting does not count as setting it."""
    return "\n".join(l for l in text.splitlines() if not l.lstrip().startswith("#"))


def run(args, env=None, **kw):
    e = {k: v for k, v in os.environ.items() if k not in ("NOEVIA_PROC_STATUS",)}
    e.update(env or {})
    return subprocess.run(args, env=e, capture_output=True, text=True, timeout=60, **kw)


def status_file(directory, uid=10001, capeff="0000000000000000", nonewprivs=1):
    path = pathlib.Path(directory) / "status"
    path.write_text(
        "Name:\tnode\nUid:\t%d\t%d\t%d\t%d\nGid:\t10001\t10001\t10001\t10001\n"
        "CapInh:\t0000000000000000\nCapPrm:\t%s\nCapEff:\t%s\nCapBnd:\t0000000000000000\nNoNewPrivs:\t%d\n"
        % (uid, uid, uid, uid, capeff, capeff, nonewprivs)
    )
    return str(path)


class ComposeTests(unittest.TestCase):
    def test_web_is_unprivileged_in_both_copies(self):
        for rel in FILES:
            with self.subTest(file=rel):
                web = block((ROOT / rel).read_text(), "web")
                self.assertRegex(web, r'(?m)^    user: "10001:10001"\s*$')
                self.assertRegex(web, r"(?m)^    cap_drop: \[ALL\]\s*$")
                self.assertRegex(web, r"(?m)^    security_opt: \[no-new-privileges:true\]\s*$")
                self.assertRegex(web, r'(?m)^    command: \["bash", "/app/web-supervisor.sh", "--require-hardened"\]\s*$')

    def test_web_gains_nothing_back(self):
        for rel in FILES:
            with self.subTest(file=rel):
                web = code(block((ROOT / rel).read_text(), "web"))
                for forbidden in (r"cap_add", r"privileged", r"docker\.sock", r"pid:\s*host", r"network_mode:\s*host", r"\n    devices:"):
                    self.assertIsNone(re.search(forbidden, web), forbidden)
                self.assertNotRegex(web, r'(?m)^    user: "?(0|root)')

    def test_web_waits_for_the_hand_over(self):
        for rel in FILES:
            with self.subTest(file=rel):
                web = block((ROOT / rel).read_text(), "web")
                self.assertRegex(web, r"web-init:\n\s+condition: service_completed_successfully")

    def test_web_init_is_the_only_root_part_and_stays_small(self):
        for rel in FILES:
            with self.subTest(file=rel):
                text = (ROOT / rel).read_text()
                init = block(text, "web-init")
                web = block(text, "web")
                self.assertRegex(init, r'(?m)^    user: "0:0"\s*$')
                self.assertRegex(init, r"(?m)^    network_mode: none\s*$")
                self.assertRegex(init, r"(?m)^    read_only: true\s*$")
                self.assertRegex(init, r"(?m)^    cap_drop: \[ALL\]\s*$")
                self.assertRegex(init, r"(?m)^    security_opt: \[no-new-privileges:true\]\s*$")
                self.assertRegex(init, r'(?m)^    restart: "no"\s*$')
                caps = set(re.findall(r"[A-Z_]+", re.search(r"(?m)^    cap_add: \[(.*)\]\s*$", init).group(1)))
                self.assertEqual(caps, INIT_CAPS)
                self.assertNotIn("environment:", init, "no secrets reach the root part")
                self.assertNotRegex(init, r"(?m)^    ports:")
                self.assertRegex(init, r"--chown-state\", \"10001:10001\", \"%s\"" % re.escape(STATE_MOUNT))
                # Exactly web's state volume, nothing else.
                mounts = re.findall(r"(?m)^      - (.+):%s\s*$" % re.escape(STATE_MOUNT), init)
                web_mounts = re.findall(r"(?m)^      - (.+):%s\s*$" % re.escape(STATE_MOUNT), web)
                self.assertEqual(len(mounts), 1)
                self.assertEqual(mounts, web_mounts)
                self.assertEqual(len(re.findall(r"(?m)^      - ", init)), 1)

    def test_the_image_names_the_unprivileged_user(self):
        dockerfile = (ROOT / "build/web.Dockerfile").read_text()
        self.assertRegex(dockerfile, r"groupadd --gid 10001 noevia && useradd --uid 10001 --gid 10001")
        self.assertNotRegex(dockerfile, r"(?m)^USER\s", "the image default stays root (restore harness, older compose files)")

    def test_the_rollback_override_returns_to_root_and_nothing_else(self):
        text = (ROOT / "deploy/examples/web-root.override.yml").read_text()
        body = "\n".join(l for l in text.splitlines() if not l.lstrip().startswith("#"))
        self.assertIn('user: "0:0"', body)
        for key in ("cap_drop", "security_opt", "command"):
            self.assertRegex(body, rf"(?m)^    {key}: !reset ", key)
        self.assertNotIn("cap_add", body)
        self.assertNotIn("web-init", body)

    @unittest.skipUnless(shutil.which("docker"), "no docker")
    def test_compose_merges_as_documented(self):
        env = {
            "COWORK_SOURCE_DIR": "/stub/src", "COWORK_STATE_DIR": "/stub/state", "OCR_VERSION": "stub",
            "COWORK_VERSION": "stub",
            "DIARY_VERSION": "stub", "LAYA_VERSION": "stub", "LAYA_IMAGE_TAG": "stub",
        }
        probe = run(["docker", "compose", "version"])
        if probe.returncode != 0:
            self.skipTest("no docker compose")
        for rel in FILES:
            with self.subTest(file=rel):
                base = run(["docker", "compose", "-f", rel, "config", "--format", "json"], env=env, cwd=ROOT)
                self.assertEqual(base.returncode, 0, base.stderr)
                import json
                web = json.loads(base.stdout)["services"]["web"]
                self.assertEqual(web["user"], "10001:10001")
                self.assertEqual(web["cap_drop"], ["ALL"])
                self.assertNotIn("cap_add", web)
                self.assertEqual(web["security_opt"], ["no-new-privileges:true"])
                init = json.loads(base.stdout)["services"]["web-init"]
                self.assertEqual(sorted(init["cap_add"]), sorted(INIT_CAPS))
                rolled = run(["docker", "compose", "-f", rel, "-f", "deploy/examples/web-root.override.yml", "config", "--format", "json"], env=env, cwd=ROOT)
                self.assertEqual(rolled.returncode, 0, rolled.stderr)
                web = json.loads(rolled.stdout)["services"]["web"]
                self.assertEqual(web["user"], "0:0")
                self.assertNotIn("cap_drop", web)
                self.assertNotIn("security_opt", web)
                self.assertIn(web.get("command"), (None, []))


class HardeningCheckTests(unittest.TestCase):
    def check(self, status, *args, mode="--check-hardened"):
        return run(["bash", str(SUPERVISOR), mode, *args], env={"NOEVIA_PROC_STATUS": status})

    def test_unprivileged_with_no_capability_passes(self):
        with tempfile.TemporaryDirectory() as d:
            r = self.check(status_file(d))
            self.assertEqual(r.returncode, 0, r.stderr)
            self.assertIn("uid=10001 capeff=0000000000000000 nonewprivs=1", r.stderr)

    def test_root_is_refused(self):
        with tempfile.TemporaryDirectory() as d:
            r = self.check(status_file(d, uid=0))
            self.assertEqual(r.returncode, 1)
            self.assertIn("running as root", r.stderr)

    def test_any_capability_is_refused_unless_allowed(self):
        with tempfile.TemporaryDirectory() as d:
            held = status_file(d, capeff="0000000000000001")
            self.assertEqual(self.check(held).returncode, 1)
            self.assertEqual(self.check(held, "1").returncode, 0)
            self.assertEqual(self.check(held, "0").returncode, 1)
            wider = status_file(d, capeff="00000000a80425fb")
            self.assertEqual(self.check(wider, "1").returncode, 1, "docker's default set is far more than one capability")
            self.assertEqual(self.check(wider, "ffffffffffffffff").returncode, 0)

    def test_no_new_privileges_is_required(self):
        with tempfile.TemporaryDirectory() as d:
            r = self.check(status_file(d, nonewprivs=0))
            self.assertEqual(r.returncode, 1)
            self.assertIn("no-new-privileges", r.stderr)

    def test_an_unreadable_or_malformed_status_fails_closed(self):
        with tempfile.TemporaryDirectory() as d:
            self.assertEqual(self.check(str(pathlib.Path(d) / "missing")).returncode, 2)
            bad = pathlib.Path(d) / "bad"
            bad.write_text("Uid:\tx\t0\nCapEff:\tzz\nNoNewPrivs:\t1\n")
            self.assertEqual(self.check(str(bad)).returncode, 2)
            self.assertEqual(self.check(status_file(d), "nothex").returncode, 2)

    def test_require_hardened_refuses_before_anything_starts(self):
        with tempfile.TemporaryDirectory() as d:
            r = self.check(status_file(d, uid=0), mode="--require-hardened")
            self.assertEqual(r.returncode, 1)
            self.assertNotIn("NOEVIA_FRONT", r.stderr, "it stopped before the start-up checks ran")

    def test_the_real_status_of_this_process_is_what_is_read_by_default(self):
        r = run(["bash", str(SUPERVISOR), "--check-hardened", "ffffffffffffffff"])
        self.assertIn("web-supervisor: hardening: uid=%d" % os.geteuid(), r.stderr)


class ChownStateTests(unittest.TestCase):
    def chown(self, *args):
        return run(["bash", str(SUPERVISOR), "--chown-state", *args])

    def test_refusals(self):
        with tempfile.TemporaryDirectory() as d:
            self.assertEqual(self.chown("0:0", d).returncode, 2)
            self.assertEqual(self.chown("10001", d).returncode, 2)
            self.assertEqual(self.chown("a:b", d).returncode, 2)
            self.assertEqual(self.chown("10001:10001").returncode, 2)
            for bad in ("/", ".", "..", "", str(pathlib.Path(d) / "missing")):
                self.assertEqual(self.chown("10001:10001", bad).returncode, 2, bad)
            link = pathlib.Path(d) / "link"
            link.symlink_to(d)
            self.assertEqual(self.chown("10001:10001", str(link)).returncode, 2, "a symlink is not followed")
            plain = pathlib.Path(d) / "file"
            plain.write_text("x")
            self.assertEqual(self.chown("10001:10001", str(plain)).returncode, 2)

    def test_only_root_owned_entries_are_touched_and_a_second_run_changes_nothing(self):
        # Not root here, so nothing is root-owned: the run counts zero and changes nothing, and never fails.
        with tempfile.TemporaryDirectory() as d:
            root = pathlib.Path(d)
            (root / "sub").mkdir()
            (root / "sub" / "a").write_text("a")
            os.symlink("/etc/passwd", root / "sub" / "out")
            before = {p: p.lstat() for p in [root, root / "sub", root / "sub" / "a", root / "sub" / "out"]}
            for _ in range(2):
                r = self.chown("10001:10001", d)
                self.assertEqual(r.returncode, 0, r.stderr)
                self.assertIn("0 root-owned entries handed to 10001:10001", r.stderr)
            for p, st in before.items():
                self.assertEqual((p.lstat().st_uid, p.lstat().st_gid), (st.st_uid, st.st_gid), str(p))
            self.assertEqual(stat.S_IMODE((root / "sub" / "a").stat().st_mode), stat.S_IMODE(before[root / "sub" / "a"].st_mode))

    def test_the_file_names_are_not_printed(self):
        with tempfile.TemporaryDirectory() as d:
            (pathlib.Path(d) / "secret-name.db").write_text("x")
            r = self.chown("10001:10001", d)
            self.assertNotIn("secret-name", r.stdout + r.stderr)


def local_image():
    if not shutil.which("docker"):
        return None
    pinned = os.environ.get("NOEVIA_TEST_WEB_IMAGE")
    if pinned:
        return pinned
    listed = run(["docker", "image", "ls", "--format", "{{.Repository}}:{{.Tag}}", "cowork-web"])
    for line in listed.stdout.split():
        if not line.endswith(":<none>"):
            return line
    return None


class RealContainerTests(unittest.TestCase):
    """The flags compose sets, applied to a disposable container with no network, and the check run in it."""

    def setUp(self):
        self.image = local_image()
        if not self.image:
            self.skipTest("no docker or no local web image")

    def container(self, flags, script):
        return run(
            ["docker", "run", "--rm", "--pull", "never", "--network", "none", "--entrypoint", "bash",
             "-v", f"{SUPERVISOR}:/t/web-supervisor.sh:ro", *flags, self.image, "-c", script]
        )

    def test_the_compose_flags_give_uid_10001_and_an_empty_capability_set(self):
        r = self.container(
            ["--user", "10001:10001", "--cap-drop", "ALL", "--security-opt", "no-new-privileges:true"],
            "bash /t/web-supervisor.sh --check-hardened && grep -E '^(Uid|CapEff|NoNewPrivs)' /proc/self/status",
        )
        self.assertEqual(r.returncode, 0, r.stderr)
        self.assertIn("uid=10001 capeff=0000000000000000 nonewprivs=1", r.stderr)

    def test_a_default_root_container_is_refused(self):
        r = self.container([], "bash /t/web-supervisor.sh --require-hardened")
        self.assertEqual(r.returncode, 1)
        self.assertIn("running as root", r.stderr)

    def test_dropped_capabilities_without_no_new_privileges_are_refused(self):
        r = self.container(["--user", "10001:10001", "--cap-drop", "ALL"], "bash /t/web-supervisor.sh --require-hardened")
        self.assertEqual(r.returncode, 1)
        self.assertIn("no-new-privileges", r.stderr)

    def test_a_capability_added_to_a_non_root_user_does_not_become_effective(self):
        r = self.container(
            ["--user", "10001:10001", "--cap-drop", "ALL", "--cap-add", "CHOWN", "--security-opt", "no-new-privileges:true"],
            "bash /t/web-supervisor.sh --check-hardened",
        )
        self.assertEqual(r.returncode, 0, "docker leaves CapEff empty for a non-root user, so adding one changes nothing")

    def test_the_hand_over_works_as_root_with_the_init_service_capabilities_only(self):
        # Under rootless Docker the container's root is this user, so the files do move; under rootful Docker
        # they are not root's and stay as they are. Either way the mount is given back before the test ends.
        with tempfile.TemporaryDirectory() as d:
            (pathlib.Path(d) / "note").write_text("x")
            r = self.container(
                ["--user", "0:0", "--cap-drop", "ALL", "--cap-add", "CHOWN", "--cap-add", "DAC_OVERRIDE",
                 "--security-opt", "no-new-privileges:true", "--read-only", "-v", f"{d}:/data"],
                "orig=$(stat -c %u:%g /data); bash /t/web-supervisor.sh --chown-state 10001:10001 /data; rc=$?; "
                "after=$(stat -c %u /data); chown -R \"$orig\" /data; echo \"$orig $after\"; exit $rc",
            )
            self.assertEqual(r.returncode, 0, r.stderr)
            orig, after = r.stdout.split()
            self.assertEqual(after, "10001" if orig.startswith("0:") else orig.split(":")[0])


if __name__ == "__main__":
    unittest.main()
