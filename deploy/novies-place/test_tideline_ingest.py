#!/usr/bin/env python3
"""Unit and stress tests for deploy/novies-place/tideline-ingest."""

import concurrent.futures
import datetime as dt
import importlib.machinery
import importlib.util
import json
import os
import stat
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

SCRIPT_PATH = Path(__file__).with_name("tideline-ingest")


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


if __name__ == "__main__":
    unittest.main(verbosity=2)
