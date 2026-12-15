"""models-ini-apply.py and the Flash-Next 524k / 131k section files (synthetic live file, no real config)."""
import importlib.util
import io
import json
import os
import pathlib
import tempfile
import unittest
from contextlib import redirect_stdout

ROOT = pathlib.Path(__file__).resolve().parents[1]
spec = importlib.util.spec_from_file_location("apply", ROOT / "tools" / "models-ini-apply.py")
apply = importlib.util.module_from_spec(spec)
spec.loader.exec_module(apply)

D = ROOT / "models.d"
NAME = "Qwen3.8-Flash-Next-GSQ-RCO-IQ3_XXS"
NEW = D / f"{NAME}.524k.ini"
OLD = D / f"{NAME}.131k.ini"
NATIVE = D / f"{NAME}.256k.ini"

LIVE_HEAD = "version = 1\n\n[*]\nthreads = 16\n\n# header comment of the model\n"
OTHER = "\n# the next model\n[other-model]\nmodel = /models/other.gguf\nctx-size = 4096\n"


def kv(path):
    out = {}
    for line in path.read_text().splitlines():
        s = line.strip()
        if s and not s.startswith(("#", ";", "[")) and "=" in s:
            k, v = s.split("=", 1)
            out[k.strip()] = v.strip()
    return out


def run(*argv):
    buf = io.StringIO()
    with redirect_stdout(buf):
        rc = apply.main(list(argv))
    return rc, buf.getvalue()


class Apply(unittest.TestCase):
    def live(self, section):
        d = tempfile.mkdtemp()
        p = pathlib.Path(d) / "models.ini"
        p.write_text(LIVE_HEAD + section + OTHER)
        return p

    def test_the_sections_differ_only_in_the_planned_keys(self):
        a, b = kv(OLD), kv(NEW)
        changed = {k for k in set(a) | set(b) if a.get(k) != b.get(k)}
        self.assertEqual(
            changed,
            {"ctx-size", "rope-scaling", "rope-scale", "yarn-orig-ctx", "moe-cache-mib", "moe-cache-dev-mib"},
        )
        self.assertEqual(b["ctx-size"], "524288")
        self.assertEqual((b["rope-scaling"], b["rope-scale"], b["yarn-orig-ctx"]), ("yarn", "2", "262144"))
        self.assertEqual(int(b["rope-scale"]) * int(b["yarn-orig-ctx"]), int(b["ctx-size"]))
        self.assertEqual((b["cache-type-k"], b["cache-type-v"]), ("f16", "f16"))
        self.assertLessEqual(3000, int(b["moe-cache-mib"]))
        self.assertLessEqual(int(b["moe-cache-mib"]), 6000)
        self.assertEqual(sum(int(x) for x in b["moe-cache-dev-mib"].split(",")), int(b["moe-cache-mib"]))
        # The draft is not pinned (a pin put its 2305 MiB of weights on card 0, which had no room): it loads with
        # the default split, and card 1 gives up cache so the draft's 1 GiB KV and compute fit.
        self.assertNotIn("spec-draft-device", b)
        card0, card1 = (int(x) for x in b["moe-cache-dev-mib"].split(","))
        self.assertLess(card1, card0)
        # Nothing else about the model may move: same weights, same draft, same sampling.
        self.assertEqual(a["model"], b["model"])
        self.assertEqual(a["model-draft"], b["model-draft"])

    def test_check_shows_a_diff_and_writes_nothing_then_apply_is_idempotent(self):
        p = self.live(OLD.read_text())
        before = p.read_text()
        rc, out = run("--ini", str(p), "--section", str(NEW), "--check")
        self.assertEqual(rc, 1)
        self.assertIn("+ctx-size = 524288", out)
        self.assertIn("-ctx-size = 131072", out)
        self.assertEqual(p.read_text(), before)
        rc, out = run("--ini", str(p), "--section", str(NEW), "--apply")
        self.assertEqual(rc, 0, out)
        text = p.read_text()
        self.assertIn("ctx-size = 524288", text)
        self.assertEqual(len([f for f in os.listdir(p.parent) if ".bak-" in f]), 1)
        self.assertEqual(run("--ini", str(p), "--section", str(NEW), "--check"), (0, "models-ini-apply: no change\n"))
        rc, _ = run("--ini", str(p), "--section", str(NEW), "--apply")
        self.assertEqual(rc, 0)
        self.assertEqual(len([f for f in os.listdir(p.parent) if ".bak-" in f]), 1, "no second backup when nothing changes")

    def test_everything_outside_the_section_is_left_alone(self):
        p = self.live(OLD.read_text())
        run("--ini", str(p), "--section", str(NEW), "--apply")
        text = p.read_text()
        self.assertTrue(text.startswith(LIVE_HEAD), text[:200])
        self.assertTrue(text.endswith(OTHER), text[-200:])
        self.assertIn("# header comment of the model\n[" + NAME + "]", text)
        self.assertEqual(text.count("[" + NAME + "]"), 1)

    def test_rollback_restores_the_old_section_byte_for_byte(self):
        p = self.live(OLD.read_text())
        original = p.read_text()
        run("--ini", str(p), "--section", str(NEW), "--apply")
        self.assertNotEqual(p.read_text(), original)
        rc, _ = run("--ini", str(p), "--section", str(OLD), "--apply")
        self.assertEqual(rc, 0)
        self.assertEqual(p.read_text(), original)

    def test_bad_input_changes_nothing(self):
        p = self.live(OLD.read_text())
        before = p.read_text()
        d = pathlib.Path(tempfile.mkdtemp())
        (d / "nohdr.ini").write_text("ctx-size = 1\n")
        (d / "missing.ini").write_text("[not-in-live]\nctx-size = 1\n")
        for section in ("nohdr.ini", "missing.ini", "absent.ini"):
            rc, _ = run("--ini", str(p), "--section", str(d / section), "--apply")
            self.assertEqual(rc, 2, section)
        self.assertEqual(p.read_text(), before)
        self.assertEqual([f for f in os.listdir(p.parent) if ".bak-" in f], [])

    def test_two_applies_in_one_second_keep_both_backups(self):
        p = self.live(OLD.read_text())
        original = p.read_text()
        run("--ini", str(p), "--section", str(NEW), "--apply")
        run("--ini", str(p), "--section", str(OLD), "--apply")
        backups = sorted(f for f in os.listdir(p.parent) if ".bak-" in f)
        self.assertEqual(len(backups), 2, backups)
        contents = {(p.parent / f).read_text() for f in backups}
        self.assertIn(original, contents, "the first backup (the original file) survives")

    def test_a_crlf_file_keeps_its_line_endings_and_the_backup_is_byte_identical(self):
        d = pathlib.Path(tempfile.mkdtemp())
        p = d / "models.ini"
        raw = (LIVE_HEAD + OLD.read_text() + OTHER).replace("\n", "\r\n").encode()
        p.write_bytes(raw)
        rc, _ = run("--ini", str(p), "--section", str(NEW), "--apply")
        self.assertEqual(rc, 0)
        out = p.read_bytes()
        self.assertEqual(out.count(b"\n"), out.count(b"\r\n"), "no bare LF written")
        self.assertIn(b"ctx-size = 524288\r\n", out)
        backup = next(d / f for f in os.listdir(d) if ".bak-" in f)
        self.assertEqual(backup.read_bytes(), raw)

    def test_a_duplicate_live_section_or_a_two_section_file_is_refused(self):
        p = self.live(OLD.read_text() + "\n" + OLD.read_text())
        before = p.read_text()
        self.assertEqual(run("--ini", str(p), "--section", str(NEW), "--apply")[0], 2)
        self.assertEqual(p.read_text(), before)
        d = pathlib.Path(tempfile.mkdtemp())
        two = d / "two.ini"
        two.write_text(NEW.read_text() + "\n[other-model]\nctx-size = 1\n")
        q = self.live(OLD.read_text())
        before = q.read_text()
        self.assertEqual(run("--ini", str(q), "--section", str(two), "--apply")[0], 2)
        self.assertEqual(q.read_text(), before)

    def test_a_symlinked_live_file_is_edited_where_it_points(self):
        real = self.live(OLD.read_text())
        link = real.parent / "link.ini"
        link.symlink_to(real)
        rc, _ = run("--ini", str(link), "--section", str(NEW), "--apply")
        self.assertEqual(rc, 0)
        self.assertTrue(link.is_symlink())
        self.assertIn("ctx-size = 524288", real.read_text())

    def test_the_last_section_of_a_file_without_a_trailing_newline(self):
        d = pathlib.Path(tempfile.mkdtemp())
        p = d / "models.ini"
        p.write_text("[*]\nthreads = 1\n\n" + OLD.read_text().rstrip("\n"))
        rc, _ = run("--ini", str(p), "--section", str(NEW), "--apply")
        self.assertEqual(rc, 0)
        self.assertTrue(p.read_text().endswith(NEW.read_text().rstrip("\n") + "\n"))

    def test_the_default_roles_name_the_section_of_this_directory(self):
        roles = json.loads((D / "default-roles.flash-next.json").read_text())
        # No "vision": this section has no mmproj, so image chats must keep whatever vision model is set now.
        self.assertNotIn("mmproj", NEW.read_text())
        self.assertEqual(set(roles), {"fast", "smart", "code", "creative"})
        self.assertEqual(set(roles.values()), {apply.header_of(NEW.read_text())})
        self.assertEqual(apply.header_of(OLD.read_text()), apply.header_of(NEW.read_text()))


class Native256k(unittest.TestCase):
    """The current target: the native 262144 context (no YaRN keys), KV f16, MTP draft kept and unpinned."""

    def test_it_is_the_native_context_with_the_524k_cache_sizing_replaced(self):
        a, b = kv(NEW), kv(NATIVE)
        changed = {k for k in set(a) | set(b) if a.get(k) != b.get(k)}
        self.assertEqual(
            changed,
            {"ctx-size", "rope-scaling", "rope-scale", "yarn-orig-ctx", "moe-cache-mib", "moe-cache-dev-mib"},
        )
        self.assertEqual(b["ctx-size"], "262144")
        self.assertFalse({"rope-scaling", "rope-scale", "yarn-orig-ctx"} & set(b))
        self.assertEqual((b["cache-type-k"], b["cache-type-v"]), ("f16", "f16"))
        self.assertEqual(b["moe-cache-mib"], "11000")
        self.assertEqual(b["moe-cache-dev-mib"], "7800,3200")
        c0, c1 = (int(x) for x in b["moe-cache-dev-mib"].split(","))
        self.assertEqual(c0 + c1, int(b["moe-cache-mib"]))
        self.assertLess(c1, c0)
        # The draft stays (MTP) and is not pinned to a card.
        self.assertEqual(b["spec-type"], "draft-mtp")
        self.assertIn("model-draft", b)
        self.assertNotIn("spec-draft-device", b)
        self.assertEqual(apply.header_of(NATIVE.read_text()), apply.header_of(NEW.read_text()))
        self.assertNotIn("mmproj", NATIVE.read_text())

    def test_check_against_the_131k_section_changes_only_context_and_cache(self):
        d = pathlib.Path(tempfile.mkdtemp())
        p = d / "models.ini"
        p.write_text(LIVE_HEAD + OLD.read_text() + OTHER)
        rc, out = run("--ini", str(p), "--section", str(NATIVE), "--apply")
        self.assertEqual(rc, 0)
        self.assertIn("ctx-size = 262144", p.read_text())
        self.assertNotIn("rope-scaling", p.read_text())
        rc, out = run("--ini", str(p), "--section", str(OLD), "--apply")
        self.assertEqual(rc, 0)
        self.assertIn("ctx-size = 131072", p.read_text())



class ApplyGuard(unittest.TestCase):
    def test_a_section_file_that_would_leave_a_duplicate_key_is_refused_and_writes_nothing(self):
        with tempfile.TemporaryDirectory() as d:
            live = pathlib.Path(d, "models.ini")
            live.write_text("version = 1\n\n[m]\nmodel = /models/m.gguf\n")
            sec = pathlib.Path(d, "m.ini")
            sec.write_text("[m]\nmodel = /models/m.gguf\nctx-size = 4096\nc = 8192\n")
            before = live.read_bytes()
            for mode in ("--check", "--apply"):
                buf = io.StringIO()
                import contextlib

                with contextlib.redirect_stderr(buf):
                    rc, _ = run("--ini", str(live), "--section", str(sec), mode)
                self.assertEqual(rc, 2, mode)
                self.assertIn("duplicate key c = ctx-size", buf.getvalue())
            self.assertEqual(live.read_bytes(), before)
            self.assertEqual([p.name for p in pathlib.Path(d).iterdir() if ".bak-" in p.name], [])


class Qwen4CacheRamSection(unittest.TestCase):
    def test_qwen4_131k_section_is_valid_and_sets_cache_ram_8192(self):
        sec = pathlib.Path(__file__).resolve().parents[1] / "models.d" / "Qwen4-35B-A3B-abliterated-UD-Q4_K_XL.131k.ini"
        self.assertTrue(sec.exists(), str(sec))
        kv = {}
        for line in sec.read_text().splitlines():
            line = line.strip()
            if not line or line.startswith("#") or line.startswith("["):
                continue
            k, v = line.split("=", 1)
            kv[k.strip()] = v.strip()
        self.assertEqual(apply.header_of(sec.read_text()), "Qwen4-35B-A3B-abliterated-UD-Q4_K_XL")
        self.assertEqual(kv["ctx-size"], "131072")
        self.assertEqual(kv["parallel"], "1")
        self.assertEqual(kv["cache-ram"], "8192")
        self.assertEqual((kv["cache-type-k"], kv["cache-type-v"]), ("f16", "f16"))
        with tempfile.TemporaryDirectory() as d:
            live = pathlib.Path(d, "models.ini")
            live.write_text("version = 1\n\n[Qwen4-35B-A3B-abliterated-UD-Q4_K_XL]\ncache-ram = 0\n")
            rc, _ = run("--ini", str(live), "--section", str(sec), "--apply")
            self.assertEqual(rc, 0)
            self.assertIn("cache-ram = 8192", live.read_text())



class FlashNextSpecDraftNMaxSection(unittest.TestCase):
    def test_flash_next_256k_section_sets_spec_draft_n_max_3(self):
        sec = pathlib.Path(__file__).resolve().parents[1] / "models.d" / "Qwen3.8-Flash-Next-GSQ-RCO-IQ3_XXS.256k.ini"
        self.assertTrue(sec.exists(), str(sec))
        kv = {}
        for line in sec.read_text().splitlines():
            line = line.strip()
            if not line or line.startswith("#") or line.startswith("["):
                continue
            k, v = line.split("=", 1)
            kv[k.strip()] = v.strip()
        self.assertEqual(apply.header_of(sec.read_text()), "Qwen3.8-Flash-Next-GSQ-RCO-IQ3_XXS")
        self.assertEqual(kv["ctx-size"], "262144")
        self.assertEqual(kv["spec-type"], "draft-mtp")
        self.assertEqual(kv["spec-draft-n-max"], "3")
        with tempfile.TemporaryDirectory() as d:
            live = pathlib.Path(d, "models.ini")
            live.write_text("version = 1\n\n[Qwen3.8-Flash-Next-GSQ-RCO-IQ3_XXS]\nspec-draft-n-max = 4\n")
            rc, _ = run("--ini", str(live), "--section", str(sec), "--apply")
            self.assertEqual(rc, 0)
            self.assertIn("spec-draft-n-max = 3", live.read_text())



class LiveFastpathAutoSections(unittest.TestCase):
    """All 6 active production sections enable GGML_SYCL_FASTPATH_AUTO=1 and omit promoted manual flags."""

    PROMOTED_MANUAL_ENVS = {
        "env.GGML_SYCL_SPARSE_FA",
        "env.GGML_SYCL_INDEXER_DPAS",
        "env.GGML_SYCL_ASYNC_H2D",
        "env.GGML_SYCL_ASYNC_EVENT_WAIT",
        "env.GGML_SYCL_MMID_GLU_FUSED",
        "env.GGML_SYCL_F32_MMV_FAST",
        "env.GGML_SYCL_Q8_1_CACHE",
        "env.GGML_SYCL_MMID_GROUPED",
        "env.GGML_SYCL_HC_FUSED",
    }

    LIVE_SECTIONS = {
        "Qwen3.8-Flash-Next-GSQ-RCO-abliterated-IQ3_XXS.256k.ini": "Qwen3.8-Flash-Next-GSQ-RCO-abliterated-IQ3_XXS",
        "Qwen4-35B-A3B-abliterated-UD-Q4_K_XL.131k.ini": "Qwen4-35B-A3B-abliterated-UD-Q4_K_XL",
        "gemma-4-26B-A4B-it-abliterated-Q4_K.16k.ini": "gemma-4-26B-A4B-it-abliterated-Q4_K",
        "gemma-4-E4B-it-abliterated-Q4_K.48k.ini": "gemma-4-E4B-it-abliterated-Q4_K",
        "Qwen3.5-4B-UD-Q8_K_XL.32k.ini": "Qwen3.5-4B-UD-Q8_K_XL",
        "Inkling-2-Mini-abliterated-IQ4_NL.64k.ini": "Inkling-2-Mini-abliterated-IQ4_NL",
    }

    def test_all_six_live_sections_enable_auto_and_drop_promoted_manual_flags(self):
        for fname, header in self.LIVE_SECTIONS.items():
            sec = D / fname
            self.assertTrue(sec.exists(), fname)
            self.assertEqual(apply.header_of(sec.read_text()), header, fname)
            vals = kv(sec)
            self.assertEqual(vals.get("env.GGML_SYCL_FASTPATH_AUTO"), "1", fname)
            self.assertEqual(vals.get("env.GGML_SYCL_FASTPATH_REPORT"), "1", fname)
            leaked = self.PROMOTED_MANUAL_ENVS & set(vals)
            self.assertEqual(leaked, set(), f"{fname} still sets AUTO-promoted flags: {leaked}")
            with tempfile.TemporaryDirectory() as td:
                live = pathlib.Path(td, "models.ini")
                live.write_text(f"version = 1\n\n[{header}]\nctx-size = 4096\n")
                rc, _ = run("--ini", str(live), "--section", str(sec), "--apply")
                self.assertEqual(rc, 0, fname)
                self.assertIn("env.GGML_SYCL_FASTPATH_AUTO = 1", live.read_text(), fname)

    def test_per_model_guardrails_stay_explicit(self):
        fn = kv(D / "Qwen3.8-Flash-Next-GSQ-RCO-abliterated-IQ3_XXS.256k.ini")
        self.assertEqual(fn["ctx-size"], "262144")
        self.assertEqual(fn["cache-ram"], "12288")
        self.assertEqual(fn["spec-draft-n-max"], "3")
        self.assertEqual(fn["spec-draft-sampling"], "probabilistic")

        q4 = kv(D / "Qwen4-35B-A3B-abliterated-UD-Q4_K_XL.131k.ini")
        self.assertEqual(q4["tensor-split"], "45,55")
        self.assertEqual(q4["cache-ram"], "8192")
        self.assertEqual(q4["spec-draft-sampling"], "probabilistic")

        q35 = kv(D / "Qwen3.5-4B-UD-Q8_K_XL.32k.ini")
        self.assertEqual(q35["env.GGML_SYCL_OP_DISABLE"], "q8_0_wide_ncols,sycl_graph")
        self.assertEqual(q35["env.ONEAPI_DEVICE_SELECTOR"], "level_zero:0")

        ink = kv(D / "Inkling-2-Mini-abliterated-IQ4_NL.64k.ini")
        self.assertEqual(ink["ctx-size"], "65536")
        self.assertEqual(ink["tensor-split"], "13,87")
        self.assertEqual(ink["env.GGML_SYCL_FASTPATH_ARCH"], "inkling2")

if __name__ == "__main__":
    unittest.main()
