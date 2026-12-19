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
                # Code mode is stated, not left to the saved admin setting: the unprivileged start refuses unless it is false
                self.assertRegex(web, r"(?m)^      NOEVIA_FEATURE_CODE_HARNESS: \$\{NOEVIA_FEATURE_CODE_HARNESS:-false\}\s*$")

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
        self.assertRegex(dockerfile, r"(?m)^USER 10001:10001\s*$", "#4317: image default must be unprivileged 10001:10001")
        self.assertRegex(
            dockerfile,
            r"install -d -o 10001 -g 10001 -m 0700 /srv/noevia-home /var/lib/noevia-owner-loop",
            "home and owner-loop mount points must be pre-created owned by 10001:10001",
        )
        self.assertRegex(
            dockerfile,
            r"install -d -o 10001 -g 10001 -m 0750 /app/server/ui-data",
            "default data mount point must be pre-created owned by 10001:10001",
        )
        self.assertRegex(
            dockerfile,
            r"install -d -o 0 -g 10001 -m 0750 /run/tick-executor",
            "tick-executor socket mount point must have group 10001",
        )

    def override(self, name):
        text = (ROOT / "deploy/examples" / name).read_text()
        return "\n".join(l for l in text.splitlines() if not l.lstrip().startswith("#"))

    def test_the_rollback_override_returns_to_root_and_cuts_web_init_out(self):
        body = self.override("web-root.override.yml")
        self.assertIn('user: "0:0"', body)
        for key in ("cap_drop", "security_opt", "command", "tmpfs"):
            self.assertRegex(body, rf"(?m)^    {key}: !reset ", key)
        self.assertNotIn("cap_add", body)
        self.assertRegex(body, r"depends_on:\n      web-init: !reset null")
        self.assertNotIn("NOEVIA_FEATURE_CODE_HARNESS", body, "a rollback must not change the flag a live file sets")
        self.assertNotRegex(body, r"(?m)^    environment:", "an override added after the live file would replace what it says")
        self.assertNotIn("!override", body, "only web-init's wait goes; docling, embed and n8n keep their start order")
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
        self.assertRegex(body, r"depends_on:\n      web-init: !reset null")
        self.assertNotIn("!override", body)
        self.assertNotIn("NOEVIA_FEATURE_CODE_HARNESS", body, "the live file's value must survive this override")
        self.assertNotRegex(body, r"(?m)^    environment:", "an override added after the live file would replace what it says")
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
        # the image that was just built is checked before anything is cut over
        built, gate, cutover = text.index('docker build -q -t "cowork-web:$NEW"'), text.index("--require-hardened /app/web-supervisor.sh"), text.index('cp -p "$config" "$config.bak.before-$NEW"')
        self.assertLess(built, gate)
        self.assertLess(gate, cutover)
        check = re.search(r"docker run --rm --network none --entrypoint sh \"cowork-web:\$NEW\" -c '([^']+)'[^\n]*\n\s+\|\| \{ echo [^}]*exit 1; \}", text)
        self.assertIsNotNone(check, "a failed check must abort the overlay, and the check runs with no network")
        self.assertIn('id -u noevia', check.group(1))
        self.assertIn('= 10001', check.group(1))
        # the newest functions are asked for by name after sourcing (a word in a comment cannot satisfy that)
        self.assertIn('. /app/web-supervisor.sh; declare -F', check.group(1))
        for name in ("check_hardened", "chown_state", "nested_mounts", "code_mode_detect", "profile_gate"):
            self.assertIn(name, check.group(1))
            self.assertRegex(SUPERVISOR.read_text(), r"(?m)^%s\(\) " % name, "the check asks for a function the supervisor really defines")
        self.assertNotIn("grep -q profile_gate", text)
        # and the image carries the release's own script, byte for byte, before anything is cut over
        sha = text.index("sha256sum")
        self.assertLess(built, sha)
        self.assertLess(sha, cutover)
        self.assertIn('"$base/releases/$NEW/noevia/build/web-supervisor.sh"', text[sha:cutover])

    def test_the_doc_names_the_exact_canary_lines(self):
        doc = (ROOT / "deploy/examples/web-nonroot.md").read_text()
        self.assertIn("uid=0/0/0/0", doc)
        self.assertIn("capbnd=000000000000000b", doc)
        self.assertIn("uid=10001/10001/10001/10001", doc)
        self.assertIn("0 still root-owned", doc)
        self.assertIn("NOEVIA_WEB_INIT_ALLOW_LEFTOVERS", doc)
        self.assertIn("silently ignores `--require-hardened --root b`", doc)
        self.assertIn("NOEVIA_FEATURE_CODE_HARNESS=false", doc)
        self.assertIn("saved admin setting", doc)
        self.assertIn("find <host state dir> -xdev -user 0", doc)
        self.assertIn("Mandatory before any manual Phase 2", doc)
        self.assertIn("code_mode_source=", doc)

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
        sidecar = tempfile.NamedTemporaryFile("w", suffix=".yml", delete=False)
        sidecar.write("services:\n  web:\n    depends_on:\n      extra-sidecar:\n        condition: service_started\n  extra-sidecar:\n    image: stub\n")
        sidecar.close()
        self.addCleanup(os.unlink, sidecar.name)
        live_file = tempfile.NamedTemporaryFile("w", suffix=".yml", delete=False)
        live_file.write('services:\n  web:\n    environment:\n      NOEVIA_FEATURE_CODE_HARNESS: "true"\n')
        live_file.close()
        self.addCleanup(os.unlink, live_file.name)
        for rel in FILES:
            with self.subTest(file=rel):
                def render(*extra):
                    # an optional compose file that makes web wait for another service (as docling, embed and n8n do) sits between
                    args = ["docker", "compose", "-f", rel, "-f", sidecar.name] + [x for o in extra for x in ("-f", o)] + ["config", "--format", "json"]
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
                self.assertIn("diary", rolled["web"]["depends_on"])
                self.assertIn("extra-sidecar", rolled["web"]["depends_on"], "the start order other compose files add is kept")
                self.assertNotIn("web-init", rolled, "its profile is off, so it is not part of the project")
                reduced = render("deploy/examples/web-code-root.override.yml")
                self.assertEqual(reduced["web"]["user"], "0:0")
                self.assertEqual(reduced["web"]["cap_drop"], ["ALL"])
                self.assertEqual(set(reduced["web"]["cap_add"]), CODE_ROOT_CAPS)
                self.assertEqual(reduced["web"]["security_opt"], ["no-new-privileges:true"])
                self.assertNotIn("web-init", reduced["web"]["depends_on"])
                self.assertIn("extra-sidecar", reduced["web"]["depends_on"])
                self.assertIn("diary", reduced["web"]["depends_on"])
                self.assertNotIn("web-init", reduced)
                self.assertEqual(reduced["web"]["command"][-2:], ["--root", CODE_ROOT_MASK])
                # neither override touches the flag: it is what the earlier files say
                self.assertEqual(rolled["web"]["environment"]["NOEVIA_FEATURE_CODE_HARNESS"], "false", "the base default, inherited")
                self.assertEqual(reduced["web"]["environment"]["NOEVIA_FEATURE_CODE_HARNESS"], "false")
                for override in ("deploy/examples/web-root.override.yml", "deploy/examples/web-code-root.override.yml"):
                    live = render(live_file.name, override)
                    self.assertEqual(live["web"]["environment"]["NOEVIA_FEATURE_CODE_HARNESS"], "true", "a live file that states true keeps it under %s" % override)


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



def sourced(script, env=None):
    """Run `script` in a shell that has sourced the supervisor's functions (nothing else starts)."""
    return run(["bash", "-c", 'source "$1"; shift; eval "$1"', "x", str(SUPERVISOR), script], env=env)


class ChownLeftoversTests(unittest.TestCase):
    """finding 1: a hand-over that leaves root-owned entries behind fails at init, with counts only."""

    SHIM = r"""
nested_mounts() { echo "${NESTED-0}"; return ${MOUNTS_RC:-0}; }
find() { # the walk (with -execdir) matched 5 and a chown failed; the recount (without it) still sees 2
  if [[ "$*" == *-execdir* ]]; then printf '.....'; return ${WALK_RC:-0}; fi
  printf '%s' "${LEFT-..}"; return ${COUNT_RC:-0}
}
"""

    def go(self, env=None):
        with tempfile.TemporaryDirectory() as d:
            return run(["bash", "-c", 'source "$1"; ' + self.SHIM + ' chown_state 10001:10001 "$2"; echo "rc=$?"', "x", str(SUPERVISOR), d], env=env)

    def test_leftovers_fail_by_default_with_the_right_counts_and_no_names(self):
        r = self.go({"WALK_RC": "1", "LEFT": ".."})
        self.assertIn("rc=1", r.stdout)
        self.assertIn("5 root-owned entries found, 3 handed to 10001:10001, 2 still root-owned", r.stderr)
        self.assertIn("refusing: 2 root-owned entries remain", r.stderr)

    def test_the_opt_out_must_be_exactly_one_and_then_continues_loudly(self):
        r = self.go({"WALK_RC": "1", "LEFT": "..", "NOEVIA_WEB_INIT_ALLOW_LEFTOVERS": "1"})
        self.assertIn("rc=0", r.stdout)
        self.assertIn("WARNING: 2 root-owned entries remain", r.stderr)
        for value in ("0", "true", "yes", ""):
            with self.subTest(value=value):
                self.assertIn("rc=1", self.go({"WALK_RC": "1", "LEFT": "..", "NOEVIA_WEB_INIT_ALLOW_LEFTOVERS": value}).stdout)

    def test_a_recount_that_cannot_finish_fails_too(self):
        r = self.go({"LEFT": "", "COUNT_RC": "1"})
        self.assertIn("rc=1", r.stdout, "a directory the recount could not read may hide root-owned entries")

    def test_the_refusal_names_the_host_side_command_and_still_no_file(self):
        r = self.go({"WALK_RC": "1", "LEFT": ".."})
        self.assertIn("find <host state dir> -xdev -user 0", r.stderr)
        self.assertIn("lsattr", r.stderr)

    def test_the_opt_out_is_logged_on_every_start_even_with_nothing_left(self):
        r = self.go({"LEFT": "", "NOEVIA_WEB_INIT_ALLOW_LEFTOVERS": "1"})
        self.assertIn("rc=0", r.stdout)
        self.assertIn("WARNING: NOEVIA_WEB_INIT_ALLOW_LEFTOVERS=1 is set", r.stderr)
        self.assertNotIn("NOEVIA_WEB_INIT_ALLOW_LEFTOVERS", self.go({"LEFT": ""}).stderr, "no line when it is not set")

    def test_a_mount_below_the_state_directory_is_refused_by_default(self):
        r = self.go({"LEFT": "", "NESTED": "2"})
        self.assertIn("rc=1", r.stdout)
        self.assertIn("2 mount(s) lie below it", r.stderr)
        self.assertIn("one filesystem", r.stderr)
        r = self.go({"LEFT": "", "NESTED": "2", "NOEVIA_WEB_INIT_ALLOW_LEFTOVERS": "1"})
        self.assertIn("rc=0", r.stdout, "the opt-out lets it through, loudly")
        self.assertIn("2 mount(s) lie below it", r.stderr)

    def test_an_unreadable_mount_table_fails_closed(self):
        r = self.go({"LEFT": "", "MOUNTS_RC": "1", "NESTED": ""})
        self.assertIn("rc=1", r.stdout)
        self.assertIn("cannot read the mount table", r.stderr)

    def test_a_clean_run_passes_and_the_counts_never_go_negative(self):
        r = self.go({"LEFT": ""})
        self.assertIn("rc=0", r.stdout)
        self.assertIn("5 root-owned entries found, 5 handed to 10001:10001, 0 still root-owned", r.stderr)
        r = self.go({"WALK_RC": "1", "LEFT": "........", "NOEVIA_WEB_INIT_ALLOW_LEFTOVERS": "1"})
        self.assertIn("0 handed to 10001:10001, 8 still root-owned", r.stderr)


class NestedMountsTests(unittest.TestCase):
    """finding C: mounts strictly below the directory are counted from the mount table (a count, never names)."""

    def count(self, lines):
        with tempfile.TemporaryDirectory() as d:
            state = pathlib.Path(d) / "st"
            state.mkdir()
            real = os.path.realpath(state)
            esc = real.replace("\\", "\\134").replace(" ", "\\040")
            table = pathlib.Path(d) / "mountinfo"
            table.write_text("".join(l.replace("@", esc) + "\n" for l in lines))
            return run(["bash", "-c", 'source "$1"; nested_mounts "$2" "$3"; echo "rc=$?"', "x", str(SUPERVISOR), str(state), str(table)])

    def test_only_mounts_strictly_below_are_counted(self):
        r = self.count(["1 0 0:1 / / rw - x", "2 1 0:2 / @/sub rw - tmpfs x", "3 1 0:3 / @/a\\040b/c rw - tmpfs x",
                        "4 1 0:4 / @x/y rw - tmpfs x", "5 1 0:5 / @ rw - tmpfs x", "6 1 0:6 / /elsewhere rw - tmpfs x"])
        self.assertEqual(r.stdout.split(), ["2", "rc=0"], "the directory's own mount, a sibling prefix and others do not count")

    def test_none_below_is_zero_and_a_missing_table_is_an_error(self):
        self.assertEqual(self.count(["1 0 0:1 / / rw - x"]).stdout.split(), ["0", "rc=0"])
        r = run(["bash", "-c", 'source "$1"; nested_mounts / /nonexistent-table; echo "rc=$?"', "x", str(SUPERVISOR)])
        self.assertIn("rc=1", r.stdout)


class ProfileGateTests(unittest.TestCase):
    """finding 2: the profile has to match Code mode, and the environment can only make the start stricter."""

    def gate(self, root, env):
        base = {"NOEVIA_FEATURE_CODE_HARNESS": "", "CODE_HARNESS_USER": "", "CODE_HARNESS_ENDPOINT": ""}
        base.update(env)
        r = run(["bash", "-c", 'source "$1"; profile_gate "$2"; echo "rc=$?"', "x", str(SUPERVISOR), str(root)], env=base)
        return r

    def test_code_mode_state_from_the_environment(self):
        cases = [
            ({}, "unknown"),
            ({"NOEVIA_FEATURE_CODE_HARNESS": "true"}, "on"), ({"NOEVIA_FEATURE_CODE_HARNESS": "TRUE"}, "on"),
            ({"NOEVIA_FEATURE_CODE_HARNESS": "1"}, "on"), ({"NOEVIA_FEATURE_CODE_HARNESS": "yes"}, "on"), ({"NOEVIA_FEATURE_CODE_HARNESS": "on"}, "on"),
            ({"NOEVIA_FEATURE_CODE_HARNESS": " true"}, "on"), ({"NOEVIA_FEATURE_CODE_HARNESS": "\tTrue \n"}, "on"),
            ({"NOEVIA_FEATURE_CODE_HARNESS": "false"}, "off"), ({"NOEVIA_FEATURE_CODE_HARNESS": " False "}, "off"),
            ({"NOEVIA_FEATURE_CODE_HARNESS": "0"}, "off"), ({"NOEVIA_FEATURE_CODE_HARNESS": "no"}, "off"), ({"NOEVIA_FEATURE_CODE_HARNESS": "off"}, "off"),
            ({"CODE_HARNESS_ENDPOINT": "code-sandbox:8030"}, "on"),
            ({"CODE_HARNESS_ENDPOINT": "   "}, "unknown"),
            ({"CODE_HARNESS_USER": "1000:1000"}, "on"),
            ({"CODE_HARNESS_USER": "1000:1000", "NOEVIA_FEATURE_CODE_HARNESS": "false"}, "off"),
            ({"CODE_HARNESS_ENDPOINT": "code-sandbox:8030", "NOEVIA_FEATURE_CODE_HARNESS": " false"}, "off"),
            ({"CODE_HARNESS_USER": "1000:1000", "NOEVIA_FEATURE_CODE_HARNESS": "true"}, "on"),
            ({"NOEVIA_FEATURE_CODE_HARNESS": "banana"}, "unknown"),
            ({"NOEVIA_FEATURE_CODE_HARNESS": "banana", "CODE_HARNESS_USER": "1000:1000"}, "on"),
        ]
        for env, want in cases:
            with self.subTest(env=env):
                base = {"NOEVIA_FEATURE_CODE_HARNESS": "", "CODE_HARNESS_USER": "", "CODE_HARNESS_ENDPOINT": ""}
                base.update(env)
                r = run(["bash", "-c", 'source "$1"; code_mode_state', "x", str(SUPERVISOR)], env=base)
                self.assertEqual(r.stdout.strip(), want)

    def test_the_source_of_the_verdict_is_logged(self):
        for env, source in (({"NOEVIA_FEATURE_CODE_HARNESS": "false"}, "flag"), ({"CODE_HARNESS_ENDPOINT": "code-sandbox:8030"}, "endpoint"),
                            ({"CODE_HARNESS_USER": "1000:1000"}, "user"), ({}, "unset"), ({"NOEVIA_FEATURE_CODE_HARNESS": "banana"}, "flag-unparsed")):
            with self.subTest(env=env):
                self.assertIn("code_mode_source=%s" % source, self.gate(1, env).stderr)

    def test_unprivileged_with_code_on_is_refused_and_points_at_the_override(self):
        for env in ({"NOEVIA_FEATURE_CODE_HARNESS": "true"}, {"NOEVIA_FEATURE_CODE_HARNESS": " true"},
                    {"CODE_HARNESS_ENDPOINT": "code-sandbox:8030"}, {"CODE_HARNESS_USER": "1000:1000"}):
            with self.subTest(env=env):
                r = self.gate(0, env)
                self.assertIn("rc=1", r.stdout)
                self.assertIn("web-code-root.override.yml", r.stderr)
                self.assertIn("run_as=unprivileged code_mode=on", r.stderr)

    def test_a_refusal_from_the_endpoint_or_user_alone_says_how_it_was_detected(self):
        r = self.gate(0, {"CODE_HARNESS_USER": "1000:1000"})
        self.assertIn("detected from CODE_HARNESS_USER alone", r.stderr)
        self.assertIn("set NOEVIA_FEATURE_CODE_HARNESS=false", r.stderr)
        r = self.gate(0, {"CODE_HARNESS_ENDPOINT": "code-sandbox:8030"})
        self.assertIn("CODE_HARNESS_ENDPOINT is set and NOEVIA_FEATURE_CODE_HARNESS is not", r.stderr)
        self.assertIn("set NOEVIA_FEATURE_CODE_HARNESS=false", r.stderr)

    def test_unprivileged_needs_an_explicit_false_and_unset_is_refused(self):
        for env in ({}, {"NOEVIA_FEATURE_CODE_HARNESS": "banana"}, {"CODE_HARNESS_ENDPOINT": "  "}):
            with self.subTest(env=env):
                r = self.gate(0, env)
                self.assertIn("rc=1", r.stdout)
                self.assertIn("needs NOEVIA_FEATURE_CODE_HARNESS=false set explicitly", r.stderr)
                self.assertIn("saved admin setting", r.stderr)
                self.assertIn("code_mode=unknown", r.stderr)

    def test_the_explicit_false_passes_unprivileged_whatever_else_is_set(self):
        for env in ({"NOEVIA_FEATURE_CODE_HARNESS": "false"}, {"NOEVIA_FEATURE_CODE_HARNESS": " FALSE "},
                    {"NOEVIA_FEATURE_CODE_HARNESS": "0", "CODE_HARNESS_ENDPOINT": "code-sandbox:8030", "CODE_HARNESS_USER": "1000:1000"}):
            with self.subTest(env=env):
                r = self.gate(0, env)
                self.assertIn("rc=0", r.stdout)
                self.assertIn("profile: run_as=unprivileged code_mode=off code_mode_source=flag", r.stderr)

    def test_reduced_root_passes_with_code_on_and_only_warns_otherwise(self):
        r = self.gate(1, {"NOEVIA_FEATURE_CODE_HARNESS": "true"})
        self.assertIn("rc=0", r.stdout)
        self.assertIn("profile: run_as=reduced-root code_mode=on code_mode_source=flag", r.stderr)
        self.assertNotIn("WARNING", r.stderr)
        for env, mode in (({"NOEVIA_FEATURE_CODE_HARNESS": "false"}, "off"), ({}, "unknown")):
            with self.subTest(env=env):
                r = self.gate(1, env)
                self.assertIn("rc=0", r.stdout, "Code can be switched on at run time; the environment cannot prove it is off")
                self.assertIn("WARNING", r.stderr)
                self.assertIn("run_as=reduced-root code_mode=%s" % mode, r.stderr)

    def test_the_gate_runs_after_the_hardening_check_and_never_before(self):
        text = SUPERVISOR.read_text()
        i = text.index("--require-hardened)\n    shift")
        block = text[i:i + 400]
        self.assertLess(block.index("check_hardened"), block.index("profile_gate"))
        self.assertIn("check_hardened \"$@\" || exit $?", block)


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
                self.assertIn("0 root-owned entries found, 0 handed to 10001:10001, 0 still root-owned", r.stderr)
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
            "a default root container": (["--user", "0:0"], "running as root"),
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
        r = self.container(self.HARDENED + ["-e", "NOEVIA_FEATURE_CODE_HARNESS=false"], "bash /t/web-supervisor.sh --require-hardened")
        self.assertIn("web-supervisor: hardening: uid=10001", r.stderr)
        self.assertNotIn("not hardened", r.stderr, "the check passed; what follows is the normal start refusing its own missing settings")

    def test_the_reduced_root_profile_passes_only_with_its_exact_mask(self):
        ok = self.container(self.REDUCED, "bash /t/web-supervisor.sh --check-hardened --root %s" % CODE_ROOT_MASK)
        self.assertEqual(ok.returncode, 0, ok.stderr)
        plain = self.container(self.REDUCED, "bash /t/web-supervisor.sh --check-hardened")
        self.assertEqual(plain.returncode, 1, "root needs --root")
        more = self.container(self.REDUCED + ["--cap-add", "SETUID"], "bash /t/web-supervisor.sh --check-hardened --root %s" % CODE_ROOT_MASK)
        self.assertEqual(more.returncode, 1, "one capability more than the three")
        default_root = self.container(["--user", "0:0"], "bash /t/web-supervisor.sh --check-hardened --root %s" % CODE_ROOT_MASK)
        self.assertEqual(default_root.returncode, 1, "docker's default root set is far wider")

    def test_the_phase_1_canary_line_is_what_the_reduced_root_container_prints(self):
        r = self.container(self.REDUCED, "bash /t/web-supervisor.sh --check-hardened --root %s" % CODE_ROOT_MASK)
        self.assertEqual(r.returncode, 0, r.stderr)
        for part in ("uid=0/0/0/0", "capprm=000000000000000b", "capeff=000000000000000b", "capamb=0000000000000000", "capbnd=000000000000000b", "nonewprivs=1"):
            self.assertIn(part, r.stderr)

    def test_code_mode_with_the_unprivileged_profile_is_refused_before_anything_starts(self):
        for env in (["-e", "NOEVIA_FEATURE_CODE_HARNESS=true"], ["-e", "NOEVIA_FEATURE_CODE_HARNESS= true"], ["-e", "CODE_HARNESS_USER=1000:1000"],
                    ["-e", "CODE_HARNESS_ENDPOINT=code-sandbox:8030"]):
            with self.subTest(env=env):
                r = self.container(self.HARDENED + env, "bash /t/web-supervisor.sh --require-hardened")
                self.assertEqual(r.returncode, 1, r.stderr)
                self.assertIn("web-code-root.override.yml", r.stderr)
                self.assertIn("profile: run_as=unprivileged code_mode=on", r.stderr)

    def test_the_unprivileged_start_without_an_explicit_false_is_refused_in_a_real_container(self):
        r = self.container(self.HARDENED, "bash /t/web-supervisor.sh --require-hardened")
        self.assertEqual(r.returncode, 1, r.stderr)
        self.assertIn("needs NOEVIA_FEATURE_CODE_HARNESS=false set explicitly", r.stderr)
        self.assertIn("profile: run_as=unprivileged code_mode=unknown code_mode_source=unset", r.stderr)

    def test_the_environment_can_only_tighten_never_relax(self):
        # root, wrong capabilities or no NNP stay refused whatever the Code switches say
        for flags in (["--user", "0:0"], ["--user", "10001:10001"], self.REDUCED + ["--cap-add", "SETUID"]):
            with self.subTest(flags=flags):
                r = self.container(flags + ["-e", "NOEVIA_FEATURE_CODE_HARNESS=false"], "bash /t/web-supervisor.sh --require-hardened --root %s" % CODE_ROOT_MASK
                                   if "--cap-add" in flags else "bash /t/web-supervisor.sh --require-hardened")
                self.assertEqual(r.returncode, 1, r.stderr)
                self.assertNotIn("profile:", r.stderr, "the hardening check refused first")

    def test_the_overlay_gate_command_rejects_an_image_without_the_hardened_pieces(self):
        text = (ROOT / "deploy/examples/overlay-release.sh").read_text()
        cmd = re.search(r"docker run --rm --network none --entrypoint sh \"cowork-web:\$NEW\" -c '([^']+)'", text).group(1)
        with tempfile.TemporaryDirectory() as d:
            legacy_passwd = pathlib.Path(d) / "passwd.legacy"
            legacy_passwd.write_text("root:x:0:0:root:/root:/bin/bash\n")
            legacy_sup = pathlib.Path(d) / "legacy-supervisor.sh"
            legacy_sup.write_text("#!/usr/bin/env bash\nexit 0\n")
            old = run(["docker", "run", "--rm", "--pull", "never", "--network", "none", "--user", "0:0", "--entrypoint", "sh",
                       "-v", f"{legacy_passwd}:/etc/passwd:ro", "-v", f"{legacy_sup}:/app/web-supervisor.sh:ro", self.image, "-c", cmd])
            self.assertNotEqual(old.returncode, 0, "a pre-#4183 image has neither uid 10001 nor the hardened supervisor")
            passwd = pathlib.Path(d) / "passwd"
            passwd.write_text("noevia:x:10001:10001::/srv/noevia-home:/usr/sbin/nologin\n")
            # A #4318 image defaults to 10001:10001; root runtime is rejected by id -u/-g check (L1)
            root_run = run(["docker", "run", "--rm", "--pull", "never", "--network", "none", "--user", "0:0", "--entrypoint", "sh",
                            "-v", f"{passwd}:/etc/passwd:ro", "-v", f"{SUPERVISOR}:/app/web-supervisor.sh:ro", self.image, "-c", cmd])
            self.assertNotEqual(root_run.returncode, 0, "overlay gate must reject an image whose default runtime user is root")
            new = run(["docker", "run", "--rm", "--pull", "never", "--network", "none", "--user", "10001:10001", "--entrypoint", "sh",
                       "-v", f"{passwd}:/etc/passwd:ro", "-v", f"{SUPERVISOR}:/app/web-supervisor.sh:ro", self.image, "-c", cmd])
            self.assertEqual(new.returncode, 0, new.stderr)
            wrong = pathlib.Path(d) / "passwd2"
            wrong.write_text("noevia:x:10002:10002::/srv/noevia-home:/usr/sbin/nologin\n")
            bad = run(["docker", "run", "--rm", "--pull", "never", "--network", "none", "--user", "10001:10001", "--entrypoint", "sh",
                       "-v", f"{wrong}:/etc/passwd:ro", "-v", f"{SUPERVISOR}:/app/web-supervisor.sh:ro", self.image, "-c", cmd])
            self.assertNotEqual(bad.returncode, 0, "a user named noevia with another uid does not count")
            stale = pathlib.Path(d) / "stale-supervisor.sh"
            stale.write_text("#!/usr/bin/env bash\n# --require-hardened profile_gate nested_mounts code_mode_detect: only in this comment\ncheck_hardened() { :; }\n")
            old_script = run(["docker", "run", "--rm", "--pull", "never", "--network", "none", "--user", "10001:10001", "--entrypoint", "sh",
                              "-v", f"{passwd}:/etc/passwd:ro", "-v", f"{stale}:/app/web-supervisor.sh:ro", self.image, "-c", cmd])
            self.assertNotEqual(old_script.returncode, 0, "a supervisor that only mentions the new names in a comment is not the new one")

    def test_a_chown_that_cannot_happen_fails_the_hand_over_and_names_nothing(self):
        script = r'''
set -e
cd /data
touch secret-name.db secret-name.db-wal; mkdir sub; touch sub/secret-name-2
set +e
bash /t/web-supervisor.sh --chown-state 10001:10001 /data; echo "strict=$?"
NOEVIA_WEB_INIT_ALLOW_LEFTOVERS=1 bash /t/web-supervisor.sh --chown-state 10001:10001 /data; echo "optout=$?"
'''
        r = self.container(
            ["--user", "0:0", "--cap-drop", "ALL", "--cap-add", "DAC_READ_SEARCH", "--security-opt", "no-new-privileges:true", "--read-only"],
            script, tmpfs="/data:size=64m",
        )
        self.assertIn("strict=1", r.stdout)
        self.assertIn("optout=0", r.stdout)
        self.assertRegex(r.stderr, r"5 root-owned entries found, 0 handed to 10001:10001, 5 still root-owned")
        self.assertIn("refusing: 5 root-owned entries remain", r.stderr)
        self.assertNotIn("secret-name", r.stdout + r.stderr, "not even the tools' own error text names a file")
        self.assertNotIn("changing ownership", r.stdout + r.stderr)

    def test_a_mount_below_the_state_directory_is_refused_in_a_real_container(self):
        script = r'''
bash /t/web-supervisor.sh --chown-state 10001:10001 /data; echo "strict=$?"
NOEVIA_WEB_INIT_ALLOW_LEFTOVERS=1 bash /t/web-supervisor.sh --chown-state 10001:10001 /data; echo "optout=$?"
'''
        r = run(["docker", "run", "--rm", "--pull", "never", "--network", "none", "--entrypoint", "bash", "-v", f"{SUPERVISOR}:/t/web-supervisor.sh:ro",
                 "--user", "0:0", "--cap-drop", "ALL", "--cap-add", "CHOWN", "--cap-add", "DAC_READ_SEARCH", "--security-opt", "no-new-privileges:true", "--read-only",
                 "--tmpfs", "/data:size=64m", "--tmpfs", "/data/inner:size=8m", self.image, "-c", script])
        self.assertIn("strict=1", r.stdout)
        self.assertIn("optout=0", r.stdout)
        self.assertIn("1 mount(s) lie below it", r.stderr)
        self.assertNotIn("inner", r.stdout + r.stderr, "a count, never a name")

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
bash /t/web-supervisor.sh --chown-state 10001:10001 /data 2>&1 | grep -c " 0 root-owned entries found, 0 handed"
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
