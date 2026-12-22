#!/usr/bin/env python3
"""Unit and stress tests for deploy/novies-place/tideline-ingest."""

import concurrent.futures
import datetime as dt
import importlib.machinery
import importlib.util
import json
import os
import random
import re
import shutil
import stat
import subprocess
import sys
import tempfile
import textwrap
import time
import unittest
from pathlib import Path

SCRIPT_PATH = Path(__file__).with_name("tideline-ingest")
INSTALL_PATH = SCRIPT_PATH.with_name("INSTALL.md")
SERVER_SOURCE = SCRIPT_PATH.parents[2] / "rs/bins/noevia-server/src/novies_place_routes.rs"
SSHD = shutil.which("sshd") or ("/usr/sbin/sshd" if os.path.exists("/usr/sbin/sshd") else None)


def load_module():
    loader = importlib.machinery.SourceFileLoader("tideline_ingest", str(SCRIPT_PATH))
    spec = importlib.util.spec_from_loader(loader.name, loader)
    mod = importlib.util.module_from_spec(spec)
    loader.exec_module(mod)
    return mod


TI = load_module()


def make_envelope(**overrides):
    now = dt.datetime.now(dt.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")
    env = {
        "snapshot_html": "<!doctype html><html><body><p>Calm shore.</p></body></html>",
        "caption": "Morning walk - clear sky",
        "generated_at": now,
        "object_count": 5,
        "cap": 60,
    }
    env.update(overrides)
    return env


def encode(env) -> bytes:
    return json.dumps(env).encode("utf-8")


def attribute_flood(size: int) -> str:
    """One tag with as many distinct attributes as fit."""
    head, tail = "<!doctype html><html><body><div", ">x</div>"
    parts, used, i = [head], len(head) + len(tail), 0
    while used + len(f" a{i:x}") <= size:
        parts.append(f" a{i:x}")
        used += len(parts[-1])
        i += 1
    return "".join(parts) + tail


def formatting_flood(size: int) -> str:
    """Many <b> tags sharing 60 attributes, each with one unique one."""
    head = "<!doctype html><html><body>"
    shared = "".join(f" a{i}" for i in range(60))
    parts, used, i = [head], len(head), 0
    while used + len(f"<b{shared} u{i}>") <= size and i < 3_900:
        parts.append(f"<b{shared} u{i}>")
        used += len(parts[-1])
        i += 1
    return "".join(parts)


def fenced_blocks(language: str) -> list[str]:
    text = INSTALL_PATH.read_text(encoding="utf-8")
    pattern = rf"^([ \t]*)```{language}\n(.*?)^\1```"
    return [textwrap.dedent(m.group(2)) for m in re.finditer(pattern, text, re.M | re.S)]


def sshd_test(config: str) -> subprocess.CompletedProcess:
    """`sshd -t` on a scratch config with a throwaway host key; nothing system-wide is read."""
    with tempfile.TemporaryDirectory() as d:
        key = os.path.join(d, "hostkey")
        subprocess.run(["ssh-keygen", "-q", "-t", "ed25519", "-N", "", "-f", key], check=True)
        config = re.sub(r"(?m)^HostKey .*$", "", config)
        path = Path(d, "sshd_config")
        path.write_text(f'HostKey "{key}"\n{config}', encoding="utf-8")
        return subprocess.run([SSHD, "-t", "-f", str(path)], capture_output=True, text=True, check=False)


def sshd_config_accepted(proc: subprocess.CompletedProcess) -> bool:
    # The privilege-separation directory is checked only after the whole config has parsed.
    return proc.returncode == 0 or proc.stderr.strip().startswith("Missing privilege separation directory")


class TidelineIngestTests(unittest.TestCase):
    def test_valid_push_writes_files_with_0640_and_no_tmp(self):
        with tempfile.TemporaryDirectory() as d:
            raw = encode(make_envelope())
            proc = subprocess.run(
                [sys.executable, str(SCRIPT_PATH), "--dir", d],
                input=raw,
                capture_output=True,
                check=False,
            )
            self.assertEqual(proc.returncode, 0, proc.stderr.decode())
            entries = sorted(os.listdir(d))
            self.assertEqual(entries, ["meta.json", "snapshot.html"])
            for name in entries:
                mode = stat.S_IMODE(os.lstat(os.path.join(d, name)).st_mode)
                self.assertEqual(mode, 0o640)
            meta = json.loads(Path(d, "meta.json").read_text(encoding="utf-8"))
            self.assertEqual(meta["caption"], "Morning walk - clear sky")
            self.assertEqual(meta["object_count"], 5)
            self.assertEqual(meta["cap"], 60)

    def test_size_caps_enforced(self):
        # Exact 1,000,000-byte snapshot_html is accepted (envelope < 1 MiB).
        prefix = "<!doctype html><html><body><p>"
        suffix = "</p></body></html>"
        exact_html = prefix + ("a" * (TI.MAX_HTML_BYTES - len(prefix) - len(suffix))) + suffix
        self.assertEqual(len(exact_html.encode("utf-8")), TI.MAX_HTML_BYTES)
        html_b, _ = TI.validate_envelope(encode(make_envelope(snapshot_html=exact_html)))
        self.assertEqual(len(html_b), TI.MAX_HTML_BYTES)

        # 1,000,001-byte snapshot_html rejected.
        with self.assertRaises(TI.RejectError):
            TI.validate_envelope(encode(make_envelope(snapshot_html=exact_html + "x")))

        # Total stdin 1 MiB + 1 with a VALID JSON envelope rejected (kills P01_stdin_cap_bypass).
        base = encode(make_envelope())
        pad_exact = TI.MAX_STDIN_BYTES - len(base)
        self.assertGreater(pad_exact, 0)
        valid_exact = base[:-1] + (b" " * pad_exact) + b"}"
        self.assertEqual(len(valid_exact), TI.MAX_STDIN_BYTES)
        TI.validate_envelope(valid_exact)

        valid_over = base[:-1] + (b" " * (pad_exact + 1)) + b"}"
        self.assertEqual(len(valid_over), TI.MAX_STDIN_BYTES + 1)
        with self.assertRaises(TI.RejectError):
            TI.validate_envelope(valid_over)

        # Tag-open cap matches server H1 guard (<= 4,000 ok, 4,001 rejected).
        ok_tags = "<!doctype html>" + ("<p></p>" * 1_999) + "<b></b>"
        self.assertEqual(ok_tags.count("<"), TI.MAX_TAG_OPENS + 1)
        with self.assertRaises(TI.RejectError):
            TI.validate_envelope(encode(make_envelope(snapshot_html=ok_tags)))
        ok_tags_exact = "<!doctype html>" + ("<p></p>" * 1_999) + "<b>"
        self.assertEqual(ok_tags_exact.count("<"), TI.MAX_TAG_OPENS)
        TI.validate_envelope(encode(make_envelope(snapshot_html=ok_tags_exact)))

    def test_secret_shapes_and_no_false_positives(self):
        for secret in [
            "nvs_abc123",
            "ndb1.secret",
            "ghp_123456",
            "github_pat_123456",
            "-----BEGIN OPENSSH PRIVATE KEY-----",
            "Bearer abcdef",
            "key=sk-12345",
            "AIzaSyDummy",
            "xoxb-1234",
            "nva_device123",
            "gho_123456",
            "ghu_123456",
            "ghs_123456",
            "ghr_123456",
            "bearer lower123",
            "BEARER upper123",
            "-----begin private key-----",
            "SK-UPPER123",
            "AKIA" + "0123456789ABCDEF",
            "ASIA" + "FEDCBA9876543210",
            "eyJhbGciOiJIUzI1NiJ9." + "eyJzdWIiOiIxMjM0NTY3ODkwIn0.sig",
        ]:
            with self.subTest(secret=secret):
                with self.assertRaises(TI.RejectError):
                    TI.validate_envelope(encode(make_envelope(caption=f"note {secret}")))
                with self.assertRaises(TI.RejectError):
                    TI.validate_envelope(
                        encode(
                            make_envelope(
                                snapshot_html=f"<!doctype html><html><body>{secret}</body></html>"
                            )
                        )
                    )
        # HTML-entity-encoded secret shape rejected.
        with self.assertRaises(TI.RejectError):
            TI.validate_envelope(
                encode(make_envelope(snapshot_html="<!doctype html><p>n&#118;s_secret123</p>"))
            )
        with self.assertRaises(TI.RejectError):
            TI.validate_envelope(
                encode(make_envelope(caption="n&#118;s_secret123"))
            )

        # Ordinary words containing `sk-` / `SK-` must pass.
        TI.validate_envelope(
            encode(
                make_envelope(
                    caption="desk-lamp and task-list ASK-ME-ANYTHING",
                    snapshot_html="<!doctype html><html><body class=\"mask-none\">ok</body></html>",
                )
            )
        )

    def test_control_bidi_nul_utf8_and_doctype_checks(self):
        for bad_caption in [
            "line1\nline2",
            "line1\rline2",
            "tab\there",
            "bidi\u202eoverride",
            "lre\u202atext",
            "del\x7fchar",
            "x" * 241,
        ]:
            with self.subTest(bad_caption=bad_caption):
                with self.assertRaises(TI.RejectError):
                    TI.validate_envelope(encode(make_envelope(caption=bad_caption)))

        with self.assertRaises(TI.RejectError):
            TI.validate_envelope(b"\xff\xfe")
        with self.assertRaises(TI.RejectError):
            TI.validate_envelope(encode(make_envelope(snapshot_html="<html><body>no doctype</body></html>")))
        with self.assertRaises(TI.RejectError):
            TI.validate_envelope(encode(make_envelope(snapshot_html="<!doctype html>\x00<p>x</p>")))

    def test_schema_types_and_future_timestamp_skew(self):
        env = make_envelope()
        env["extra"] = 1
        with self.assertRaises(TI.RejectError):
            TI.validate_envelope(encode(env))

        # Booleans are ints in Python; must be rejected.
        with self.assertRaises(TI.RejectError):
            TI.validate_envelope(encode(make_envelope(object_count=True)))
        with self.assertRaises(TI.RejectError):
            TI.validate_envelope(encode(make_envelope(cap=True)))
        with self.assertRaises(TI.RejectError):
            TI.validate_envelope(encode(make_envelope(object_count=1001)))
        with self.assertRaises(TI.RejectError):
            TI.validate_envelope(encode(make_envelope(cap=0)))

        # Duplicate JSON key rejected.
        dup = b'{"snapshot_html":"<!doctype html>","snapshot_html":"<!doctype html>","caption":"","generated_at":"2026-12-21T12:00:00Z","object_count":0,"cap":1}'
        with self.assertRaises(TI.RejectError):
            TI.validate_envelope(dup)

        # Future skew > 5 min rejected.
        future = (dt.datetime.now(dt.timezone.utc) + dt.timedelta(minutes=10)).strftime("%Y-%m-%dT%H:%M:%SZ")
        with self.assertRaises(TI.RejectError):
            TI.validate_envelope(encode(make_envelope(generated_at=future)))

        # Trailing newline in generated_at rejected (L3: \\Z not $).
        with self.assertRaises(TI.RejectError):
            TI.validate_envelope(encode(make_envelope(generated_at="2026-12-21T12:00:00Z\n")))

        # Lone UTF-16 surrogate rejected cleanly with RejectError (no traceback).
        raw_surrogate = (
            b'{"snapshot_html":"<!doctype html><p>\\uD800</p>","caption":"ok",'
            b'"generated_at":"2026-12-21T12:00:00Z","object_count":0,"cap":1}'
        )
        with self.assertRaises(TI.RejectError):
            TI.validate_envelope(raw_surrogate)
        with tempfile.TemporaryDirectory() as d:
            proc = subprocess.run(
                [sys.executable, str(SCRIPT_PATH), "--dir", d],
                input=raw_surrogate,
                capture_output=True,
                check=False,
            )
            self.assertEqual(proc.returncode, 1)
            self.assertNotIn(b"Traceback", proc.stderr)

        # Deeply nested JSON raises RejectError (not RecursionError).
        deep = b"[" * 2000 + b"]" * 2000
        with self.assertRaises(TI.RejectError):
            TI.validate_envelope(deep)

    def test_path_traversal_and_symlink_refusal(self):
        for bad_dir in ["relative/dir", "/srv/../etc", "/srv/bad\ndir", "/srv/a\\b"]:
            with self.subTest(bad_dir=bad_dir):
                with self.assertRaises(TI.RejectError):
                    TI.validate_target_dir(bad_dir)

        with tempfile.TemporaryDirectory() as root:
            real_dir = os.path.join(root, "real")
            os.mkdir(real_dir)
            link_dir = os.path.join(root, "link")
            os.symlink(real_dir, link_dir)

            html_b, meta_b = TI.validate_envelope(encode(make_envelope()))
            with self.assertRaises(TI.RejectError):
                TI.atomic_install(link_dir, html_b, meta_b)

            # Symlinked ancestor directory refused (L1).
            nested = os.path.join(real_dir, "nested")
            os.mkdir(nested)
            with self.assertRaises(TI.RejectError):
                TI.atomic_install(os.path.join(link_dir, "nested"), html_b, meta_b)

            # Symlink target file refused.
            victim = os.path.join(root, "victim.html")
            Path(victim).write_text("do not touch", encoding="utf-8")
            os.symlink(victim, os.path.join(real_dir, "snapshot.html"))
            with self.assertRaises(TI.RejectError):
                TI.atomic_install(real_dir, html_b, meta_b)
            self.assertEqual(Path(victim).read_text(encoding="utf-8"), "do not touch")
            self.assertEqual(sorted(os.listdir(real_dir)), ["nested", "snapshot.html"])

    def test_partial_write_crash_leaves_prior_snapshot_and_cleans_tmp(self):
        with tempfile.TemporaryDirectory() as d:
            html1, meta1 = TI.validate_envelope(encode(make_envelope(caption="First")))
            TI.atomic_install(d, html1, meta1)

            def crash(_phase):
                raise RuntimeError("simulated mid-write crash")

            html2, meta2 = TI.validate_envelope(encode(make_envelope(caption="Second")))
            with self.assertRaises(RuntimeError):
                TI.atomic_install(d, html2, meta2, hook=crash)

            # No leftover temp files and prior valid pair remains intact.
            self.assertEqual(sorted(os.listdir(d)), ["meta.json", "snapshot.html"])
            meta = json.loads(Path(d, "meta.json").read_text(encoding="utf-8"))
            self.assertEqual(meta["caption"], "First")

    def test_concurrent_pushes_stay_consistent(self):
        with tempfile.TemporaryDirectory() as d:
            def push(i: int) -> None:
                env = make_envelope(
                    snapshot_html=f"<!doctype html><html><body><p>visit-{i}</p></body></html>",
                    caption=f"visit-{i}",
                    object_count=i % 60,
                    cap=60,
                )
                html_b, meta_b = TI.validate_envelope(encode(env))
                TI.atomic_install(d, html_b, meta_b)

            with concurrent.futures.ThreadPoolExecutor(max_workers=8) as pool:
                list(pool.map(push, range(32)))

            self.assertEqual(sorted(os.listdir(d)), ["meta.json", "snapshot.html"])
            meta = json.loads(Path(d, "meta.json").read_text(encoding="utf-8"))
            html = Path(d, "snapshot.html").read_text(encoding="utf-8")
            self.assertIn(meta["caption"], html)

    def assert_fast(self, call):
        start = time.monotonic()
        try:
            return call()
        finally:
            self.assertLess(time.monotonic() - start, 0.5)

    def test_html_cap_is_64_kib_and_matches_server(self):
        self.assertEqual(TI.MAX_HTML_BYTES, 65_536)
        declared = re.search(
            r"^pub const MAX_SNAPSHOT_BYTES: usize = ([0-9_]+);",
            SERVER_SOURCE.read_text(encoding="utf-8"),
            re.M,
        )
        self.assertEqual(int(declared.group(1).replace("_", "")), TI.MAX_HTML_BYTES)

    def test_attribute_and_formatting_floods_are_bounded(self):
        for build in (attribute_flood, formatting_flood):
            with self.subTest(shape=build.__name__):
                at_cap = build(TI.MAX_HTML_BYTES)
                self.assertGreater(len(at_cap), TI.MAX_HTML_BYTES - 1_000)
                self.assertLessEqual(len(at_cap), TI.MAX_HTML_BYTES)
                with self.assertRaisesRegex(TI.RejectError, "attribute cap"):
                    self.assert_fast(lambda: TI.validate_envelope(encode(make_envelope(snapshot_html=at_cap))))
                huge = build(1_000_000)
                self.assertGreater(len(huge), TI.MAX_HTML_BYTES)
                with self.assertRaisesRegex(TI.RejectError, "byte cap"):
                    self.assert_fast(lambda: TI.validate_envelope(encode(make_envelope(snapshot_html=huge))))

    def test_attribute_start_cap_matches_server(self):
        declared = re.search(
            r"^pub const MAX_ATTR_STARTS: usize = ([0-9_]+);",
            SERVER_SOURCE.read_text(encoding="utf-8"),
            re.M,
        )
        self.assertEqual(int(declared.group(1).replace("_", "")), TI.MAX_ATTR_STARTS)
        # "<!doctype html>" holds one run of its own.
        for sep in (" ", "/", '"', "'", "\t", "\n", "\r", "\f", " /\"'"):
            with self.subTest(sep=sep):
                at = "<!doctype html>" + f"x{sep}" * (TI.MAX_ATTR_STARTS - 1)
                TI.validate_envelope(encode(make_envelope(snapshot_html=at)))
                with self.assertRaisesRegex(TI.RejectError, "attribute cap"):
                    TI.validate_envelope(encode(make_envelope(snapshot_html=at + f"x{sep}")))

    def test_jwt_scan_is_linear(self):
        # The old regex needed about 15 s for this input.
        self.assertFalse(self.assert_fast(lambda: TI.contains_secret_shape("eyJ" * 80_000)))
        for flood in ("eyJaaaaaaaaaa." * 20_000, "." * 200_000, "eyJ." * 50_000):
            self.assert_fast(lambda: TI.contains_secret_shape(flood))

    def test_jwt_scan_matches_the_regex_it_replaced(self):
        regex = re.compile(r"eyJ[A-Za-z0-9_-]{10,}\.eyJ[A-Za-z0-9_-]{10,}\.")
        # Whole segments and near misses, so that real matches and off-by-one cases are common.
        tokens = ["eyJaaaaaaaaaa", "eyJaaaaaaaaa", "eyJ", "aaaaaaaaaa", "Z9_-", ".", ".", ".", " ", "é", "y"]
        rng = random.Random(4443)
        hits = 0
        for _ in range(40_000):
            text = "".join(rng.choice(tokens) for _ in range(rng.randrange(2, 14)))
            expected = regex.search(text) is not None
            hits += expected
            self.assertEqual(TI._has_jwt_shape(text), expected, repr(text))
        self.assertGreater(hits, 500)
        head, body = "eyJ" + "a" * 10, "eyJ" + "b" * 10
        self.assertTrue(TI._has_jwt_shape(f"x {head}.{body}."))
        self.assertFalse(TI._has_jwt_shape(f"{head[:-1]}.{body}."))
        self.assertFalse(TI._has_jwt_shape(f"{head}.{body[:-1]}."))
        self.assertFalse(TI._has_jwt_shape(f"{head}.{body}"))

    def test_giant_character_reference_rejected_without_traceback(self):
        html = "<!doctype html><p>&#" + "9" * 6_000 + ";</p>"
        with tempfile.TemporaryDirectory() as d:
            proc = subprocess.run(
                [sys.executable, str(SCRIPT_PATH), "--dir", d],
                input=encode(make_envelope(snapshot_html=html)),
                capture_output=True,
                check=False,
            )
            self.assertNotIn(b"Traceback", proc.stderr)
            if hasattr(sys, "set_int_max_str_digits"):
                self.assertEqual(proc.returncode, 1)
                self.assertIn(b"invalid character reference", proc.stderr)

    def test_lone_surrogate_in_caption_rejected(self):
        raw = (
            b'{"snapshot_html":"<!doctype html><p>ok</p>","caption":"\\uD800",'
            b'"generated_at":"2026-12-21T12:00:00Z","object_count":0,"cap":1}'
        )
        with self.assertRaisesRegex(TI.RejectError, "caption contains invalid unicode surrogate"):
            TI.validate_envelope(raw)

    @unittest.skipUnless(hasattr(__import__("signal"), "SIGALRM"), "needs SIGALRM")
    def test_stalled_stdin_is_rejected(self):
        runner = (
            "import importlib.machinery, importlib.util, sys\n"
            "loader = importlib.machinery.SourceFileLoader('ti', sys.argv[1])\n"
            "mod = importlib.util.module_from_spec(importlib.util.spec_from_loader('ti', loader))\n"
            "loader.exec_module(mod)\n"
            "mod.STDIN_TIMEOUT_SECS = 1\n"
            "raise SystemExit(mod.main(['--dir', sys.argv[2]]))\n"
        )
        with tempfile.TemporaryDirectory() as d:
            proc = subprocess.Popen(
                [sys.executable, "-c", runner, str(SCRIPT_PATH), d],
                stdin=subprocess.PIPE,
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
            )
            try:
                # stdin stays open and empty: only the alarm can end this.
                self.assertEqual(proc.wait(timeout=20), 1)
                self.assertIn(b"timed out", proc.stderr.read())
            finally:
                proc.kill()
                proc.wait()
                for stream in (proc.stdin, proc.stdout, proc.stderr):
                    stream.close()


class InstallGuideTests(unittest.TestCase):
    @unittest.skipUnless(SSHD and shutil.which("ssh-keygen"), "sshd is not installed")
    def test_sshd_accepts_every_config_in_the_guide(self):
        blocks = fenced_blocks("sshd_config")
        self.assertEqual(len(blocks), 1)
        configs = {
            "INSTALL.md Match block": blocks[0],
            "unraid/sshd_config": SCRIPT_PATH.with_name("unraid").joinpath("sshd_config").read_text("utf-8"),
        }
        for name, config in configs.items():
            with self.subTest(config=name):
                proc = sshd_test(config)
                self.assertTrue(sshd_config_accepted(proc), proc.stderr)
        # Proves the check can fail: this directive inside Match stops sshd from starting.
        broken = sshd_test(blocks[0] + "    PermitUserEnvironment no\n")
        self.assertFalse(sshd_config_accepted(broken), broken.stderr)
        self.assertIn("not allowed within a Match block", broken.stderr)

    @unittest.skipUnless(
        subprocess.run(["sed", "--version"], capture_output=True, check=False).returncode == 0,
        "needs GNU sed, as on the server",
    )
    def test_env_flag_commands_keep_other_values(self):
        blocks = fenced_blocks("bash")
        enable = [b for b in blocks if "NOEVIA_WORKSPACE_NOVIE_PLACE=1'" in b]
        rollback = [b for b in blocks if "sed -i" in b and "NOVIE_PLACE=1'" not in b]
        self.assertEqual((len(enable), len(rollback)), (2, 1))

        def run(block, env_path):
            script = block.replace("<compose-dir>/.env", str(env_path)).replace("<env-file>", str(env_path))
            script = re.sub(r"(&& )?docker compose .*", "", script)
            subprocess.run(["bash", "-euo", "pipefail", "-c", script], check=True)

        for block in enable:
            for before in ("PREVIOUS=abc123", "PREVIOUS=abc123\n", "PREVIOUS=abc123\nNOEVIA_WORKSPACE_NOVIE_PLACE=0"):
                with self.subTest(before=before), tempfile.TemporaryDirectory() as d:
                    env = Path(d, ".env")
                    env.write_text(before, encoding="utf-8")
                    run(block, env)
                    run(block, env)
                    self.assertEqual(env.read_text("utf-8"), "PREVIOUS=abc123\nNOEVIA_WORKSPACE_NOVIE_PLACE=1\n")
                    run(rollback[0], env)
                    self.assertEqual(env.read_text("utf-8"), "PREVIOUS=abc123\n")
            with tempfile.TemporaryDirectory() as d:
                env = Path(d, ".env")
                run(block, env)
                self.assertEqual(env.read_text("utf-8"), "NOEVIA_WORKSPACE_NOVIE_PLACE=1\n")

    def test_key_template_has_the_tokens_the_guide_substitutes(self):
        template = SCRIPT_PATH.with_name("authorized_keys.template").read_text("utf-8")
        line = [ln for ln in template.splitlines() if ln and not ln.startswith("#")]
        self.assertEqual(len(line), 1)
        self.assertIn('from="<PRODUCER_ADDRESS>"', line[0])
        self.assertIn(" ssh-ed25519 <PUBLIC_KEY> ", line[0])


if __name__ == "__main__":
    unittest.main(verbosity=2)
