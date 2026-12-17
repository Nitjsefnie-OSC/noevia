"""#4183: web runs hardened: non-root user (or, with Code mode on, root reduced to three capabilities), every other
capability dropped, no-new-privileges, one-shot state hand-over, and a start check that refuses anything weaker.

Static checks of both compose copies, the two override profiles and the overlay release script; the supervisor's
hardening verdict against fixtures of /proc/<pid>/status (functions sourced, nothing started); and, when Docker and a
local web image are present, the same flags run for real in disposable containers (no network, no pull).
"""
import json
import os
import pathlib
import re
import shutil
import subprocess
import tempfile
import unittest

ROOT = pathlib.Path(__file__).resolve().parents[2]
SUPERVISOR = ROOT / "build/web-supervisor.sh"
FILES = ["compose.yaml", "deploy/examples/unraid-compose-manager.yml"]
STATE_MOUNT = "/app/server/ui-data"
INIT_CAPS = {"CHOWN", "DAC_READ_SEARCH"}
CODE_ROOT_CAPS = {"CHOWN", "DAC_OVERRIDE", "FOWNER"}
CODE_ROOT_MASK = "b"  # bits 0 (CHOWN), 1 (DAC_OVERRIDE), 3 (FOWNER)
HAVE_PROC = pathlib.Path("/proc/self/status").exists()


def block(text, name):
    match = re.search(rf"(?m)^  {re.escape(name)}:\n((?:(?:    .*|\s*)\n)+)", text)
    assert match, name
    return match.group(1)


def code(text):
    """Without comment lines, so a comment that names a setting does not count as setting it."""
    return "\n".join(l for l in text.splitlines() if not l.lstrip().startswith("#"))


def run(args, env=None, **kw):
    e = dict(os.environ)
    e.update(env or {})
    return subprocess.run(args, env=e, capture_output=True, text=True, timeout=120, **kw)


def status(directory, uids=(10001,) * 4, gids=(10001,) * 4, groups="", prm="0", eff="0", amb="0", bnd="0", inh="0", nnp=1):
    path = pathlib.Path(directory) / "status"
    path.write_text(
        "Name:\tnode\nUid:\t%s\nGid:\t%s\nGroups:\t%s\nCapInh:\t%s\nCapPrm:\t%s\nCapEff:\t%s\nCapBnd:\t%s\nCapAmb:\t%s\nNoNewPrivs:\t%d\n"
        % ("\t".join(map(str, uids)), "\t".join(map(str, gids)), groups, inh.zfill(16), prm.zfill(16), eff.zfill(16), bnd.zfill(16), amb.zfill(16), nnp)
    )
    return str(path)


def verdict(path, root=0, mask="0"):
    """hardening_verdict from the supervisor's own functions (sourced: nothing starts)."""
    return run(["bash", "-c", 'source "$1"; hardening_verdict "$2" "$3" "$4"', "x", str(SUPERVISOR), path, str(root), mask])


class ComposeTests(unittest.TestCase):
    def test_web_is_unprivileged_in_both_copies(self):
        for rel in FILES:
            with self.subTest(file=rel):
                web = code(block((ROOT / rel).read_text(), "web"))
                self.assertRegex(web, r'(?m)^    user: "10001:10001"\s*$')
                self.assertRegex(web, r"(?m)^    cap_drop: \[ALL\]\s*$")
                self.assertRegex(web, r"(?m)^    security_opt: \[no-new-privileges:true\]\s*$")
                self.assertRegex(web, r'(?m)^    command: \["bash", "/app/web-supervisor.sh", "--require-hardened"\]\s*$')
                self.assertRegex(web, r"(?m)^      - /srv/noevia-home:size=\d+,uid=10001,gid=10001,mode=0700\s*$")

    def test_web_gains_nothing_back(self):
        for rel in FILES:
            with self.subTest(file=rel):
                web = code(block((ROOT / rel).read_text(), "web"))
                for forbidden in (r"cap_add", r"privileged", r"docker\.sock", r"pid:\s*host", r"network_mode:\s*host", r"\n    devices:"):
                    self.assertIsNone(re.search(forbidden, web), forbidden)
                self.assertNotRegex(web, r'(?m)^    user: "?(0|root)')

    def test_web_waits_for_the_hand_over_and_is_the_only_one_that_builds(self):
        for rel in FILES:
            with self.subTest(file=rel):
                text = (ROOT / rel).read_text()
                web, init = code(block(text, "web")), code(block(text, "web-init"))
                self.assertRegex(web, r"web-init:\n\s+condition: service_completed_successfully")
                self.assertRegex(web, r"(?m)^    build:")
                self.assertNotRegex(init, r"(?m)^    build:", "one build: web builds the image, web-init only runs it")
                self.assertRegex(init, r"(?m)^    pull_policy: never\s*$")
                self.assertRegex(init, r"(?m)^    image: (.+)\s*$")
                self.assertEqual(re.search(r"(?m)^    image: (.+)$", init).group(1), re.search(r"(?m)^    image: (.+)$", web).group(1))

    def test_web_init_is_the_only_root_part_and_stays_small(self):
        for rel in FILES:
            with self.subTest(file=rel):
                text = (ROOT / rel).read_text()
                init, web = code(block(text, "web-init")), code(block(text, "web"))
                self.assertRegex(init, r'(?m)^    user: "0:0"\s*$')
                self.assertRegex(init, r"(?m)^    network_mode: none\s*$")
                self.assertRegex(init, r"(?m)^    read_only: true\s*$")
                self.assertRegex(init, r"(?m)^    cap_drop: \[ALL\]\s*$")
                self.assertRegex(init, r"(?m)^    security_opt: \[no-new-privileges:true\]\s*$")
                self.assertRegex(init, r'(?m)^    restart: "no"\s*$')
                caps = set(re.findall(r"[A-Z_]+", re.search(r"(?m)^    cap_add: \[(.*)\]\s*$", init).group(1)))
                self.assertEqual(caps, INIT_CAPS, "it walks and chowns; it cannot write anything")
                self.assertNotIn("environment:", init, "no secrets reach the root part")
                self.assertNotRegex(init, r"(?m)^    ports:")
                self.assertRegex(init, r"--chown-state\", \"10001:10001\", \"%s\"" % re.escape(STATE_MOUNT))
                mounts = re.findall(r"(?m)^      - (.+):%s\s*$" % re.escape(STATE_MOUNT), init)
                web_mounts = re.findall(r"(?m)^      - (.+):%s\s*$" % re.escape(STATE_MOUNT), web)
                self.assertEqual(len(mounts), 1)
                self.assertEqual(mounts, web_mounts)
                self.assertEqual(len(re.findall(r"(?m)^      - ", init)), 1)

    def test_the_image_names_the_unprivileged_user_and_its_home(self):
        dockerfile = (ROOT / "build/web.Dockerfile").read_text()
        self.assertRegex(dockerfile, r"groupadd --gid 10001 noevia && useradd --uid 10001 --gid 10001 --no-create-home --home-dir /srv/noevia-home")
        self.assertNotRegex(dockerfile, r"(?m)^USER\s", "the image default stays root (restore harness, older compose files)")

    def override(self, name):
        text = (ROOT / "deploy/examples" / name).read_text()
        return "\n".join(l for l in text.splitlines() if not l.lstrip().startswith("#"))

    def test_the_rollback_override_returns_to_root_and_cuts_web_init_out(self):
        body = self.override("web-root.override.yml")
        self.assertIn('user: "0:0"', body)
        for key in ("cap_drop", "security_opt", "command", "tmpfs"):
            self.assertRegex(body, rf"(?m)^    {key}: !reset ", key)
        self.assertNotIn("cap_add", body)
        self.assertRegex(body, r"depends_on: !override\n\s+diary:\n\s+condition: service_healthy")
        self.assertNotRegex(body, r"depends_on: !override[\s\S]*web-init:\n\s+condition")
        self.assertRegex(body, r'web-init:\n    profiles: \["web-init-off"\]')

    def test_the_code_profile_is_root_with_exactly_three_capabilities(self):
        body = self.override("web-code-root.override.yml")
        self.assertIn('user: "0:0"', body)
        caps = set(re.findall(r"[A-Z_]+", re.search(r"(?m)^    cap_add: \[(.*)\]", body).group(1)))
        self.assertEqual(caps, CODE_ROOT_CAPS)
        self.assertNotRegex(body, r"cap_drop:\s*!reset", "ALL stays dropped; only those three come back")
        self.assertNotRegex(body, r"security_opt:\s*!reset", "no-new-privileges stays")
        self.assertIn('"--require-hardened", "--root", "%s"]' % CODE_ROOT_MASK, body)
        self.assertRegex(body, r'web-init:\n    profiles: \["web-init-off"\]')
        # the mask is those three bits and nothing more
        self.assertEqual(int(CODE_ROOT_MASK, 16), (1 << 0) | (1 << 1) | (1 << 3))

    def test_the_overlay_release_carries_the_hardened_pieces(self):
        text = (ROOT / "deploy/examples/overlay-release.sh").read_text()
        self.assertIn("noevia/build/web-supervisor.sh web/package.json", text, "the release tree must have the supervisor")
        self.assertRegex(text, r'cp "\$base/releases/\$NEW/noevia/build/web-supervisor.sh" "\$work/web-supervisor.sh"')
        dockerfile = re.search(r"<<DOCKER\n(.*?)\nDOCKER", text, re.S).group(1)
        self.assertIn("COPY web-supervisor.sh /app/web-supervisor.sh", dockerfile)
        self.assertRegex(dockerfile, r"groupadd --gid 10001 noevia.*useradd --uid 10001 --gid 10001 --no-create-home --home-dir /srv/noevia-home")
        # web-init runs before web starts, and a failure takes the rollback path
        self.assertRegex(text, r"run_web_init\(\) \{[\s\S]*?run --rm --no-deps web-init")
        self.assertRegex(text, r"if ! \{ run_web_init && bash \"\$base/tools/preflight/up\.sh\"")
        self.assertLess(text.index("run_web_init()"), text.index("if ! { run_web_init"))

    @unittest.skipUnless(shutil.which("docker"), "no docker")
    def test_compose_merges_as_documented(self):
        env = {"COWORK_SOURCE_DIR": "/stub/src", "COWORK_STATE_DIR": "/stub/state", "OCR_VERSION": "stub", "COWORK_VERSION": "stub",
               "DIARY_VERSION": "stub", "LAYA_VERSION": "stub", "LAYA_IMAGE_TAG": "stub"}
        probe = run(["docker", "compose", "version"])
        if probe.returncode != 0:
            self.skipTest("no docker compose")
        # `!reset` and `!override` need Compose 2.24
        version = re.search(r"(\d+)\.(\d+)", probe.stdout)
        if version and (int(version.group(1)), int(version.group(2))) < (2, 24):
            self.skipTest("compose older than 2.24")
        for rel in FILES:
            with self.subTest(file=rel):
                def render(*extra):
                    args = ["docker", "compose", "-f", rel] + [x for o in extra for x in ("-f", o)] + ["config", "--format", "json"]
                    out = run(args, env=env, cwd=ROOT)
                    self.assertEqual(out.returncode, 0, out.stderr)
                    return json.loads(out.stdout)["services"]
                base = render()
                self.assertEqual(base["web"]["user"], "10001:10001")
                self.assertEqual(base["web"]["cap_drop"], ["ALL"])
                self.assertNotIn("cap_add", base["web"])
                self.assertEqual(sorted(base["web-init"]["cap_add"]), sorted(INIT_CAPS))
                self.assertIn("web-init", base["web"]["depends_on"])
                rolled = render("deploy/examples/web-root.override.yml")
                self.assertEqual(rolled["web"]["user"], "0:0")
                for key in ("cap_drop", "security_opt", "tmpfs"):
                    self.assertFalse(rolled["web"].get(key), key)
                self.assertIn(rolled["web"].get("command"), (None, []))
                self.assertNotIn("web-init", rolled["web"]["depends_on"])
                self.assertNotIn("web-init", rolled, "its profile is off, so it is not part of the project")
                reduced = render("deploy/examples/web-code-root.override.yml")
                self.assertEqual(reduced["web"]["user"], "0:0")
                self.assertEqual(reduced["web"]["cap_drop"], ["ALL"])
                self.assertEqual(set(reduced["web"]["cap_add"]), CODE_ROOT_CAPS)
                self.assertEqual(reduced["web"]["security_opt"], ["no-new-privileges:true"])
                self.assertNotIn("web-init", reduced["web"]["depends_on"])
                self.assertNotIn("web-init", reduced)
                self.assertEqual(reduced["web"]["command"][-2:], ["--root", CODE_ROOT_MASK])


class VerdictTests(unittest.TestCase):
    def setUp(self):
        self._d = tempfile.TemporaryDirectory()
        self.d = self._d.name
        self.addCleanup(self._d.cleanup)

    def test_unprivileged_with_nothing_held_passes(self):
        r = verdict(status(self.d))
        self.assertEqual(r.returncode, 0, r.stderr)
        self.assertIn("uid=10001/10001/10001/10001", r.stderr)

    def test_any_uid_zero_is_refused(self):
        for uids in ((0, 0, 0, 0), (10001, 0, 10001, 10001), (10001, 10001, 0, 10001), (10001, 10001, 10001, 0)):
            with self.subTest(uids=uids):
                r = verdict(status(self.d, uids=uids))
                self.assertEqual(r.returncode, 1)
                self.assertIn("running as root", r.stderr)

    def test_gid_zero_and_a_supplementary_group_zero_are_refused(self):
        r = verdict(status(self.d, gids=(0, 0, 0, 0)))
        self.assertEqual(r.returncode, 1)
        self.assertIn("gid 0", r.stderr)
        r = verdict(status(self.d, gids=(10001, 10001, 10001, 0)))
        self.assertEqual(r.returncode, 1)
        r = verdict(status(self.d, groups="10001 0 1005"))
        self.assertEqual(r.returncode, 1)
        self.assertIn("supplementary group is 0", r.stderr)
        self.assertEqual(verdict(status(self.d, groups="10001 1005")).returncode, 0, "other groups are fine")

    def test_every_capability_set_but_inheritable_must_sit_inside_the_mask(self):
        for field in ("prm", "eff", "amb", "bnd"):
            with self.subTest(field=field):
                r = verdict(status(self.d, **{field: "1"}))
                self.assertEqual(r.returncode, 1)
                self.assertIn("Cap%s holds capabilities" % field.capitalize(), r.stderr)
                self.assertEqual(verdict(status(self.d, **{field: "1"}), mask="1").returncode, 0)
        self.assertEqual(verdict(status(self.d, inh="ffffffffffffffff")).returncode, 0, "inheritable alone grants nothing")

    def test_a_permitted_capability_a_process_could_raise_is_caught_even_with_an_empty_effective_set(self):
        # Docker gives a non-root user CapBnd of what was added and CapEff 0: still refused, the cap_drop is missing.
        self.assertEqual(verdict(status(self.d, bnd="a80425fb")).returncode, 1)
        self.assertEqual(verdict(status(self.d, prm="1", eff="0")).returncode, 1)

    def test_no_new_privileges_is_required(self):
        r = verdict(status(self.d, nnp=0))
        self.assertEqual(r.returncode, 1)
        self.assertIn("no-new-privileges", r.stderr)

    def test_the_root_profile_accepts_root_but_only_the_exact_capabilities(self):
        root = dict(uids=(0,) * 4, gids=(0,) * 4, groups="0 1005")
        caps = dict(prm=CODE_ROOT_MASK, eff=CODE_ROOT_MASK, bnd=CODE_ROOT_MASK)
        self.assertEqual(verdict(status(self.d, **root, **caps), root=1, mask=CODE_ROOT_MASK).returncode, 0)
        self.assertEqual(verdict(status(self.d, **root, **caps), root=0, mask=CODE_ROOT_MASK).returncode, 1, "root needs the flag")
        more = dict(prm="f", eff="f", bnd="f")  # one more capability than the three
        self.assertEqual(verdict(status(self.d, **root, **more), root=1, mask=CODE_ROOT_MASK).returncode, 1)
        default = dict(prm="a80425fb", eff="a80425fb", bnd="a80425fb")  # docker's default root set
        self.assertEqual(verdict(status(self.d, **root, **default), root=1, mask=CODE_ROOT_MASK).returncode, 1)
        self.assertEqual(verdict(status(self.d, **root, **caps, nnp=0), root=1, mask=CODE_ROOT_MASK).returncode, 1, "NNP still required")

    def test_unreadable_or_malformed_status_fails_closed(self):
        self.assertEqual(verdict(str(pathlib.Path(self.d) / "missing")).returncode, 2)
        bad = pathlib.Path(self.d) / "bad"
        for text in ("Uid:\tx\t0\nNoNewPrivs:\t1\n", "", "Uid:\t1\t1\t1\t1\nGid:\t1\t1\t1\t1\nNoNewPrivs:\t1\n"):
            bad.write_text(text)
            self.assertEqual(verdict(str(bad)).returncode, 2, text)
        good = status(self.d)
        self.assertEqual(verdict(good, mask="nothex").returncode, 2)
        text = pathlib.Path(good).read_text().replace("CapAmb:\t0000000000000000", "CapAmb:\tzz")
        bad.write_text(text)
        self.assertEqual(verdict(str(bad)).returncode, 2)

    @unittest.skipUnless(HAVE_PROC, "needs /proc (Linux)")
    def test_the_real_status_is_read_and_no_environment_value_changes_that(self):
        fixture = status(self.d)
        r = run(["bash", str(SUPERVISOR), "--check-hardened", "ffffffffffffffff"], env={"NOEVIA_PROC_STATUS": fixture})
        self.assertIn("uid=%d/%d" % (os.geteuid(), os.geteuid()), r.stderr)
        self.assertNotIn("uid=10001/10001/10001/10001", r.stderr, "a fixture named in the environment is ignored")
        self.assertNotIn("NOEVIA_PROC_STATUS", SUPERVISOR.read_text())

    def test_sourcing_the_supervisor_starts_nothing(self):
        r = run(["bash", "-c", 'source "$1"; declare -F hardening_verdict chown_state check_hardened', "x", str(SUPERVISOR)])
        self.assertEqual(r.returncode, 0, r.stderr)
        self.assertEqual(r.stderr.strip(), "")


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

    @unittest.skipUnless(shutil.which("find") and subprocess.run(["find", "--version"], capture_output=True).returncode == 0, "needs GNU find")
    def test_nothing_is_touched_when_nothing_is_root_owned_and_names_are_not_printed(self):
        with tempfile.TemporaryDirectory() as d:
            root = pathlib.Path(d)
            (root / "sub").mkdir()
            (root / "sub" / "secret-name.db").write_text("a")
            os.symlink("/etc/passwd", root / "sub" / "out")
            before = {p: p.lstat() for p in [root, root / "sub", root / "sub" / "secret-name.db", root / "sub" / "out"]}
            for _ in range(2):
                r = self.chown("10001:10001", d)
                self.assertEqual(r.returncode, 0, r.stderr)
                self.assertIn("0 root-owned entries handed to 10001:10001", r.stderr)
                self.assertNotIn("secret-name", r.stdout + r.stderr)
            for p, st in before.items():
                self.assertEqual((p.lstat().st_uid, p.lstat().st_gid), (st.st_uid, st.st_gid), str(p))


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
    """The flags compose sets, applied to disposable containers with no network and no pull, running the supervisor's own check."""

    def setUp(self):
        self.image = local_image()
        if not self.image:
            self.skipTest("no docker or no local web image")

    def container(self, flags, script, tmpfs=None):
        extra = ["--tmpfs", tmpfs] if tmpfs else []
        return run(
            ["docker", "run", "--rm", "--pull", "never", "--network", "none", "--entrypoint", "bash",
             "-v", f"{SUPERVISOR}:/t/web-supervisor.sh:ro", *extra, *flags, self.image, "-c", script]
        )

    HARDENED = ["--user", "10001:10001", "--cap-drop", "ALL", "--security-opt", "no-new-privileges:true"]
    REDUCED = ["--user", "0:0", "--cap-drop", "ALL", "--cap-add", "CHOWN", "--cap-add", "DAC_OVERRIDE", "--cap-add", "FOWNER",
               "--security-opt", "no-new-privileges:true"]

    def test_the_compose_flags_pass_and_show_every_set_empty(self):
        r = self.container(self.HARDENED, "bash /t/web-supervisor.sh --check-hardened && grep -E '^(Uid|Gid|CapPrm|CapEff|CapAmb|CapBnd|NoNewPrivs)' /proc/self/status")
        self.assertEqual(r.returncode, 0, r.stderr)
        self.assertIn("uid=10001/10001/10001/10001", r.stderr)
        for line in ("CapPrm:\t0000000000000000", "CapEff:\t0000000000000000", "CapAmb:\t0000000000000000", "CapBnd:\t0000000000000000", "NoNewPrivs:\t1"):
            self.assertIn(line, r.stdout)

    def test_weaker_starts_are_refused(self):
        cases = {
            "a default root container": ([], "running as root"),
            "dropped capabilities without no-new-privileges": (["--user", "10001:10001", "--cap-drop", "ALL"], "no-new-privileges"),
            "uid 10001 with the default capabilities": (["--user", "10001:10001", "--security-opt", "no-new-privileges:true"], "CapBnd holds capabilities"),
            "gid 0": (["--user", "10001:0", "--cap-drop", "ALL", "--security-opt", "no-new-privileges:true"], "gid 0"),
            "group 0 added": (self.HARDENED + ["--group-add", "0"], "supplementary group is 0"),
        }
        for name, (flags, message) in cases.items():
            with self.subTest(name):
                r = self.container(flags, "bash /t/web-supervisor.sh --require-hardened")
                self.assertEqual(r.returncode, 1, r.stderr)
                self.assertIn(message, r.stderr)

    def test_require_hardened_lets_a_hardened_start_through_to_the_normal_start(self):
        r = self.container(self.HARDENED, "bash /t/web-supervisor.sh --require-hardened")
        self.assertIn("web-supervisor: hardening: uid=10001", r.stderr)
        self.assertNotIn("not hardened", r.stderr, "the check passed; what follows is the normal start refusing its own missing settings")

    def test_the_reduced_root_profile_passes_only_with_its_exact_mask(self):
        ok = self.container(self.REDUCED, "bash /t/web-supervisor.sh --check-hardened --root %s" % CODE_ROOT_MASK)
        self.assertEqual(ok.returncode, 0, ok.stderr)
        plain = self.container(self.REDUCED, "bash /t/web-supervisor.sh --check-hardened")
        self.assertEqual(plain.returncode, 1, "root needs --root")
        more = self.container(self.REDUCED + ["--cap-add", "SETUID"], "bash /t/web-supervisor.sh --check-hardened --root %s" % CODE_ROOT_MASK)
        self.assertEqual(more.returncode, 1, "one capability more than the three")
        default_root = self.container([], "bash /t/web-supervisor.sh --check-hardened --root %s" % CODE_ROOT_MASK)
        self.assertEqual(default_root.returncode, 1, "docker's default root set is far wider")

    def test_a_capability_added_to_a_non_root_user_stays_ineffective(self):
        r = self.container(self.HARDENED + ["--cap-add", "CHOWN"], "bash /t/web-supervisor.sh --check-hardened; rc=$?; grep -E '^(CapEff|CapBnd)' /proc/self/status; exit $rc")
        self.assertIn("CapEff:\t0000000000000000", r.stdout)
        self.assertEqual(r.returncode, 1, "CapBnd is not empty, so the check refuses it")

    def test_the_hand_over_moves_what_root_owns_and_only_that(self):
        script = r'''
set -e
cd /data
mkdir -p keep/inner locked plain
touch top rootfile keep/inner/f keep/already locked/rootfile
ln -s /dev/shm/outside out-link
ln -s /dev/shm/outside locked/out-link2
echo target > /dev/shm/outside
chown 10001:10001 keep keep/already
chmod 0700 locked && chown 2000:2000 locked
bash /t/web-supervisor.sh --chown-state 10001:10001 /data
echo "first=$(find /data -xdev ! -user 10001 | wc -l)"
echo "top=$(stat -c %u /data) file=$(stat -c %u rootfile) nested=$(stat -c %u keep/inner/f) lockedfile=$(stat -c %u locked/rootfile)"
echo "lockeddir=$(stat -c %u locked) link=$(stat -c %u -- out-link) link2=$(stat -c %u -- locked/out-link2) target=$(stat -c %u /dev/shm/outside)"
bash /t/web-supervisor.sh --chown-state 10001:10001 /data 2>&1 | grep -c " 0 root-owned entries"
'''
        r = self.container(
            ["--user", "0:0", "--cap-drop", "ALL", "--cap-add", "CHOWN", "--cap-add", "DAC_READ_SEARCH", "--security-opt", "no-new-privileges:true", "--read-only"],
            script, tmpfs="/data:size=64m",
        )
        self.assertEqual(r.returncode, 0, r.stderr)
        out = dict(re.findall(r"(\w+)=(\d+)", r.stdout))
        self.assertEqual(out["first"], "1", "only the 2000-owned directory is left, and it was never root's")
        self.assertEqual(out["top"], "10001")
        self.assertEqual(out["file"], "10001")
        self.assertEqual(out["nested"], "10001", "a root-owned file under a directory already handed over")
        self.assertEqual(out["lockedfile"], "10001", "a root file in a 0700 directory another user owns (needs DAC_READ_SEARCH)")
        self.assertEqual(out["lockeddir"], "2000", "an entry root does not own is left alone")
        self.assertEqual(out["link"], "10001", "the link itself moved")
        self.assertEqual(out["link2"], "10001")
        self.assertEqual(out["target"], "0", "its target, outside the volume, did not")
        self.assertTrue(r.stdout.strip().endswith("1"), "the second run finds nothing to hand over")


if __name__ == "__main__":
    unittest.main()
