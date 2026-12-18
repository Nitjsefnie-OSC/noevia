"""Unit & behavioural tests for tools/rhythm-tick/tick_step.py and run-sealed-tick.sh."""

from __future__ import annotations

import json
import os
import shutil
import stat
import subprocess
import tempfile
import unittest
from pathlib import Path
from unittest import mock

import tick_step


class TickStepTests(unittest.TestCase):
    def _make_workspace(self, root: Path) -> Path:
        ws = root / "workspace"
        (ws / "Wiki").mkdir(parents=True)
        (ws / "Journal").mkdir(parents=True)
        (ws / "Shared").mkdir(parents=True)
        (ws / "Wiki" / "decisions.md").write_text("- [ ] Open: verify release notes\n", encoding="utf-8")
        (ws / "Wiki" / "open-threads.md").write_text("- [x] Done item\n", encoding="utf-8")
        (ws / "Journal" / "passions.md").write_text("- Local search indexing\n- Clean UI\n", encoding="utf-8")
        (ws / "Shared" / "plans.md").write_text("- [ ] Ship Wave 4 PR 1\n", encoding="utf-8")
        return ws

    def _base_signals(self, now_ms: int) -> dict:
        return {
            "now_utc_ms": now_ms,
            "local_hour": 11,
            "run_all_exit_code": 0,
            "failure_signature": "",
            "aging_thread_count": 1,
            "oldest_thread_hours": 12,
            "passion_count": 2,
            "active_plan_count": 1,
            "waiting_room_count": 0,
            "is_brief_pass": False,
            "gpu_idle": True,
        }

    def test_twenty_unchanged_ticks_emit_zero_proposals_and_hash_changes_on_delta(self) -> None:
        state = tick_step.default_state()
        t0 = 1_766_000_000_000
        h0 = tick_step.world_state_hash(self._base_signals(t0))
        self.assertEqual(len(h0), 64)
        self.assertRegex(h0, r"\A[0-9a-f]{64}\Z")
        changed_sig = self._base_signals(t0)
        changed_sig["active_plan_count"] = 2
        self.assertNotEqual(h0, tick_step.world_state_hash(changed_sig))

        for i in range(20):
            state, decision = tick_step.step_tick(state, self._base_signals(t0 + i * 1_800_000))
            self.assertEqual(decision["decision"], "skip_keep_going")
        self.assertEqual(state["wake_skipped_total"], 20)
        self.assertEqual(state["proposals_emitted_total"], 0)

    def test_habituation_lockout_at_need_1_0_and_five_rejections_quiet_0_70(self) -> None:
        t0 = 1_766_000_000_000
        state = tick_step.default_state()
        for i in range(5):
            state = tick_step.record_outcome(state, "passion_explore", False, True, t0 + i * 60_000)

        state["needs"]["curiosity"] = 1.0
        state["needs"]["quiet"] = 0.70
        state["updated_at_utc_ms"] = t0 + 300_000
        st1, d1 = tick_step.step_tick(state, self._base_signals(t0 + 300_000 + 1_800_000))
        self.assertEqual(d1["decision"], "skip_keep_going")
        self.assertEqual(d1["reason_code"], "quiet_suppressed")

        st1["needs"]["quiet"] = 0.10
        _, d2 = tick_step.step_tick(st1, self._base_signals(t0 + 300_000 + 3_600_000))
        self.assertEqual(d2["decision"], "skip_keep_going")
        self.assertEqual(d2["reason_code"], "failure_backoff_active")

        hab = tick_step.default_state()
        for i in range(3):
            hab = tick_step.record_outcome(hab, "tool_task:project-docs", True, False, t0 + i * 60_000)
        sig = self._base_signals(t0 + 600_000)
        hab["needs"]["creation"] = 1.0
        hab["needs"]["quiet"] = 0.10
        hab["last_world_state_hash"] = tick_step.world_state_hash(sig)
        _, dh = tick_step.step_tick(hab, sig)
        self.assertEqual(dh["decision"], "skip_keep_going")
        self.assertEqual(dh["reason_code"], "habituation_cooled_down")

        tel = tick_step.build_now_telemetry(hab, t0 + 600_000)
        self.assertIn("tool_task:project-docs", tel["habituated_families"])

    def test_pending_proposal_cooldown_and_need_backoff_prevent_runaway_and_spillover(self) -> None:
        t0 = 1_766_000_000_000
        st = tick_step.default_state()
        st["needs"]["curiosity"] = 0.85
        st["needs"]["quiet"] = 0.10
        st, first = tick_step.step_tick(st, self._base_signals(t0))
        self.assertEqual(first["decision"], "propose")
        self.assertTrue(tick_step.build_now_telemetry(st, t0 + 60_000)["pending_proposal_active"])

        for i in range(1, 6):
            st, dec = tick_step.step_tick(st, self._base_signals(t0 + i * 1_800_000))
            self.assertEqual(dec["decision"], "skip_keep_going")
            self.assertEqual(dec["reason_code"], "pending_proposal_active")
        self.assertEqual(st["proposals_emitted_total"], 1)

        st = tick_step.record_outcome(st, "passion_explore", True, False, t0 + 6 * 1_800_000)
        self.assertNotIn("pending_proposal", st)
        self.assertFalse(tick_step.build_now_telemetry(st, t0 + 6 * 1_800_000 + 1000)["pending_proposal_active"])

        # HealthCheck rejection backs off Maintenance need -> blocks sibling WikiGarden spillover.
        hc = tick_step.default_state()
        hc["needs"]["maintenance"] = 0.50
        hc["needs"]["quiet"] = 0.05
        fail_sig = self._base_signals(t0)
        fail_sig["run_all_exit_code"] = 1
        fail_sig["failure_signature"] = "deadbeef01"
        hc, d1 = tick_step.step_tick(hc, fail_sig)
        self.assertEqual(d1["decision"], "propose")
        self.assertEqual(d1["proposal"]["family"], "health_check")

        hc = tick_step.record_outcome(hc, "health_check", False, True, t0 + 60_000)
        self.assertIn("maintenance", tick_step.build_now_telemetry(hc, t0 + 120_000)["backed_off_needs"])

        fail_sig["now_utc_ms"] = t0 + 1_800_000
        hc, d_spill = tick_step.step_tick(hc, fail_sig)
        self.assertEqual(d_spill["decision"], "skip_keep_going")
        self.assertEqual(d_spill["reason_code"], "failure_backoff_active")

        fail_sig2 = self._base_signals(t0 + 2_400_000)
        fail_sig2["run_all_exit_code"] = 1
        fail_sig2["failure_signature"] = "cafebabe02"
        _, d_hc_bo = tick_step.step_tick(hc, fail_sig2)
        self.assertEqual(d_hc_bo["decision"], "skip_keep_going")
        self.assertEqual(d_hc_bo["reason_code"], "failure_backoff_active")

        exp_st = tick_step.default_state()
        for i, hrs in enumerate((1, 2, 4, 8, 16, 24, 24)):
            at = t0 + i * 60_000
            exp_st = tick_step.record_outcome(exp_st, "health_check", False, True, at)
            until = tick_step.failure_backoff_until(exp_st, "health_check")
            self.assertEqual(until - at, hrs * 3_600_000)

        brief_st = tick_step.record_outcome(tick_step.default_state(), "brief_nudge", False, True, t0)
        brief_sig = self._base_signals(t0 + 1_800_000)
        brief_sig["is_brief_pass"] = True
        _, d_brief = tick_step.step_tick(brief_st, brief_sig)
        self.assertEqual(d_brief["decision"], "skip_keep_going")
        self.assertEqual(d_brief["reason_code"], "failure_backoff_active")

    def test_structural_diary_seal_refuses_symlinks_fifos_db_prose_and_broken_state_links(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)

            real_ws = self._make_workspace(root)
            ws_link = root / "safe_ws_link"
            os.symlink(real_ws, ws_link)
            with self.assertRaises(tick_step.DiarySealError):
                tick_step.verify_workspace_diary_seal(ws_link)

            ws_dir_sym = self._make_workspace(root / "case_dir_sym")
            os.symlink(ws_dir_sym / "Wiki", ws_dir_sym / "AliasDir")
            with self.assertRaises(tick_step.DiarySealError):
                tick_step.verify_workspace_diary_seal(ws_dir_sym)

            ws_file_sym = self._make_workspace(root / "case_file_sym")
            os.symlink(ws_file_sym / "Wiki" / "decisions.md", ws_file_sym / "Wiki" / "link.md")
            with self.assertRaises(tick_step.DiarySealError):
                tick_step.verify_workspace_diary_seal(ws_file_sym)

            ws_fifo = self._make_workspace(root / "case_fifo")
            os.mkfifo(ws_fifo / "Wiki" / "pipe.fifo")
            with self.assertRaises(tick_step.DiarySealError):
                tick_step.verify_workspace_diary_seal(ws_fifo)

            ws_db = self._make_workspace(root / "case_db")
            (ws_db / "Wiki" / "notes.db").write_bytes(b"SQLite format 3\x00")
            with self.assertRaises(tick_step.DiarySealError):
                tick_step.verify_workspace_diary_seal(ws_db)

            ws_diary_dir = self._make_workspace(root / "case_diary_dir")
            (ws_diary_dir / "diary").mkdir()
            (ws_diary_dir / "diary" / "entry.md").write_text("benign prose\n", encoding="utf-8")
            with self.assertRaises(tick_step.DiarySealError):
                tick_step.verify_workspace_diary_seal(ws_diary_dir)

            # Spec §5.5 #6 defence-in-depth: workspace prose mentioning Diary path is refused.
            ws_prose = self._make_workspace(root / "case_prose")
            (ws_prose / "Wiki" / "decisions.md").write_text(
                "- [ ] inspect /var/lib/noevia-diary/diary.db\n", encoding="utf-8"
            )
            with self.assertRaises(tick_step.DiarySealError):
                tick_step.verify_workspace_diary_seal(ws_prose, capture_rel_paths=("Wiki/decisions.md",))

            # R3-1: tool_task:diary_* families refused in Python too.
            for bad_fam in ("tool_task:diary_read", "tool_task:diary-secret", "tool_task:%2fdiary"):
                with self.assertRaises(tick_step.TickValidationError):
                    tick_step.parse_family_wire(bad_fam)

            # load_state_file refuses BOTH broken and valid symlinks AND non-UTF-8 bytes.
            out_dir = root / "state_cases"
            out_dir.mkdir()
            broken_state = out_dir / "broken_state.json"
            os.symlink("/nonexistent/diary/state.json", broken_state)
            with self.assertRaises(tick_step.DiarySealError):
                tick_step.load_state_file(broken_state)

            valid_target = out_dir / "real_target.json"
            valid_target.write_text("{}", encoding="utf-8")
            valid_link = out_dir / "link_state.json"
            os.symlink(valid_target, valid_link)
            with self.assertRaises(tick_step.DiarySealError):
                tick_step.load_state_file(valid_link)

            non_utf8_state = out_dir / "bad_utf8.json"
            non_utf8_state.write_bytes(b"\xff\xfe\x00\x00")
            with self.assertRaises(tick_step.TickValidationError):
                tick_step.load_state_file(non_utf8_state)

            ws_ok = self._make_workspace(root / "case_ok")
            with mock.patch("tick_step.os.listdir", side_effect=PermissionError("denied")):
                with self.assertRaises(tick_step.DiarySealError):
                    tick_step.verify_workspace_diary_seal(ws_ok)

    def test_n4_and_r3_4_32kib_trim_last_reason_code_out_sandbox_and_stdout_bundle(self) -> None:
        # 1. Huge finite float 1e306 clamps cleanly without OverflowError.
        self.assertEqual(tick_step._float_to_milli_clamped(1e306, 0, 1000, 250), 1000)
        self.assertEqual(tick_step._float_to_milli_clamped(-1e306, -1000, 1000, 0), -1000)

        # 2. Trailing newline rejected by \Z regexes.
        st_nl = tick_step.normalize_state({"last_world_state_hash": ("a" * 64) + "\n"})
        self.assertIsNone(st_nl["last_world_state_hash"])
        with self.assertRaises(tick_step.TickValidationError):
            tick_step.validate_failure_signature("deadbeef\n")

        # 3. R3-4: 35 KiB arbitrary/Diary last_reason_code is rejected to no_change_keep_going.
        huge_reason = "read /var/lib/noevia-diary/diary.db " + ("x" * 35_000)
        cleaned = tick_step.normalize_state({"last_reason_code": huge_reason})
        self.assertEqual(cleaned["last_reason_code"], "no_change_keep_going")
        cleaned_bytes = len((json.dumps(cleaned, indent=2, sort_keys=True) + "\n").encode("utf-8"))
        self.assertLessEqual(cleaned_bytes, tick_step.MAX_TICK_STATE_BYTES)
        tel = tick_step.build_now_telemetry(cleaned, 1_766_000_000_000)
        self.assertEqual(tel["last_reason_code"], "no_change_keep_going")

        # 4. Max-populated state (>40 KiB raw) trims deterministically to <= 32 KiB.
        big = tick_step.default_state()
        for i in range(tick_step.MAX_ACTION_HISTORY):
            big["action_history"].append(
                {
                    "family": f"tool_task:project-task-slug-{i:02}-abcdefghij",
                    "at_utc_ms": 1_766_000_000_000 + i * 1000,
                    "ok": True,
                }
            )
            big["family_failure_backoff"][f"tool_task:project-backoff-{i:02}-abcdefghij"] = {
                "consecutive_failures": 3,
                "cooldown_until_utc_ms": 1_766_000_000_000 + i * 60_000,
            }
        for i in range(tick_step.MAX_EMITTED_SIGS):
            big["emitted_failure_sigs_day"][f"{i:064x}"] = 20_440 + (i % 2)
        for i in range(tick_step.MAX_DELAYED_EFFECTS):
            big["delayed_effects"].append(
                {
                    "id": f"after-effect-{i:02}-" + ("a" * 40),
                    "due_at_utc_ms": 1_766_000_000_000 + i * 60_000,
                    "family": f"tool_task:eff-slug-{i:02}-abcdefghij",
                    "mood_delta": 0.05,
                    "need_deltas": {"quiet": 0.15, "curiosity": 0.10},
                    "felt": "w" * 190,
                }
            )
        raw_bytes = len((json.dumps(big, indent=2, sort_keys=True) + "\n").encode("utf-8"))
        self.assertGreater(raw_bytes, tick_step.MAX_TICK_STATE_BYTES)
        trimmed = tick_step.normalize_state(big)
        trimmed_bytes = len((json.dumps(trimmed, indent=2, sort_keys=True) + "\n").encode("utf-8"))
        self.assertLessEqual(trimmed_bytes, tick_step.MAX_TICK_STATE_BYTES)

        # 5. R3-1: --out ancestor symlink into Diary dir & --out outside sandbox both refused (exit 3)!
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            ws = self._make_workspace(root)
            fake_diary = root / "noevia-diary"
            fake_diary.mkdir()
            alias = root / "safe_alias"
            os.symlink(fake_diary, alias)
            rc_anc = tick_step.main(
                [
                    "--workspace",
                    str(ws),
                    "--out",
                    str(alias / "sub"),
                    "--mode",
                    "day",
                    "--now-ms",
                    "1766000000000",
                    "--local-hour",
                    "11",
                ]
            )
            self.assertEqual(rc_anc, 3)
            self.assertFalse((fake_diary / "sub").exists())

            sandbox = root / "allowed_sandbox"
            sandbox.mkdir()
            outside = root / "outside_dir"
            rc_sb = tick_step.main(
                [
                    "--workspace",
                    str(ws),
                    "--out",
                    str(outside),
                    "--out-sandbox",
                    str(sandbox),
                    "--mode",
                    "day",
                    "--now-ms",
                    "1766000000000",
                    "--local-hour",
                    "11",
                ]
            )
            self.assertEqual(rc_sb, 3)

            # Fail-closed unlink of symlink tick_proposal.json on skipped tick -> exit 3.
            out = sandbox / "out"
            out.mkdir()
            os.symlink("/nonexistent/target", out / "tick_proposal.json")
            rc_ul = tick_step.main(
                [
                    "--workspace",
                    str(ws),
                    "--out",
                    str(out),
                    "--out-sandbox",
                    str(sandbox),
                    "--mode",
                    "day",
                    "--now-ms",
                    "1766000000000",
                    "--local-hour",
                    "11",
                ]
            )
            self.assertEqual(rc_ul, 3)

            # atomic_write_json error is caught cleanly (exit 2, no unhandled traceback).
            out2 = sandbox / "out2"
            out2.mkdir()
            with mock.patch("tick_step.atomic_write_json", side_effect=tick_step.TickValidationError("too_big")):
                rc2 = tick_step.main(
                    [
                        "--workspace",
                        str(ws),
                        "--out",
                        str(out2),
                        "--out-sandbox",
                        str(sandbox),
                        "--mode",
                        "day",
                        "--now-ms",
                        "1766000000000",
                        "--local-hour",
                        "11",
                    ]
                )
            self.assertEqual(rc2, 2)

            # --stdout-bundle emits ONE bounded JSON <= 32 KiB with zero filesystem writes.
            bundle_proc = subprocess.run(
                [
                    "python3",
                    "-I",
                    str(Path(__file__).resolve().parent / "tick_step.py"),
                    "--stdout-bundle",
                    "--workspace",
                    str(ws),
                    "--mode",
                    "brief",
                    "--gpu-idle",
                    "1",
                    "--now-ms",
                    "1766000000000",
                    "--local-hour",
                    "8",
                ],
                capture_output=True,
                check=False,
            )
            self.assertEqual(bundle_proc.returncode, 0, bundle_proc.stderr.decode("utf-8", "replace"))
            self.assertLessEqual(len(bundle_proc.stdout), tick_step.MAX_TICK_STATE_BYTES)
            bundle = json.loads(bundle_proc.stdout.decode("utf-8"))
            self.assertEqual(bundle["v"], 1)
            self.assertEqual(bundle["decision"]["decision"], "propose")
            self.assertEqual(bundle["decision"]["proposal"]["reason_code"], "scheduled_brief")

    def test_cli_gpu_idle_0_record_outcome_stale_proposal_cleanup_and_backward_clock_skew(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            ws = self._make_workspace(root)
            out = root / "out"
            t0 = 1_766_000_000_000

            rc_gpu = tick_step.main(
                [
                    "--workspace",
                    str(ws),
                    "--out",
                    str(out),
                    "--out-sandbox",
                    str(root),
                    "--mode",
                    "brief",
                    "--gpu-idle",
                    "0",
                    "--now-ms",
                    str(t0),
                    "--local-hour",
                    "8",
                ]
            )
            self.assertEqual(rc_gpu, 0)
            now_gpu = json.loads((out / "now.json").read_text(encoding="utf-8"))
            self.assertEqual(now_gpu["last_reason_code"], "gpu_busy_deferred")
            self.assertFalse((out / "tick_proposal.json").exists())

            rc1 = tick_step.main(
                [
                    "--workspace",
                    str(ws),
                    "--out",
                    str(out),
                    "--out-sandbox",
                    str(root),
                    "--mode",
                    "brief",
                    "--gpu-idle",
                    "1",
                    "--now-ms",
                    str(t0 + 60_000),
                    "--local-hour",
                    "8",
                ]
            )
            self.assertEqual(rc1, 0)
            self.assertTrue((out / "tick_proposal.json").exists())

            rc2 = tick_step.main(
                [
                    "--workspace",
                    str(ws),
                    "--out",
                    str(out),
                    "--out-sandbox",
                    str(root),
                    "--mode",
                    "day",
                    "--now-ms",
                    str(t0 + 1_800_000),
                    "--local-hour",
                    "11",
                ]
            )
            self.assertEqual(rc2, 0)
            self.assertFalse((out / "tick_proposal.json").exists())

            rc3 = tick_step.main(
                [
                    "--out",
                    str(out),
                    "--out-sandbox",
                    str(root),
                    "--record-outcome",
                    "rejected",
                    "--family",
                    "brief_nudge",
                    "--now-ms",
                    str(t0 + 1_900_000),
                ]
            )
            self.assertEqual(rc3, 0)
            now_rej = json.loads((out / "now.json").read_text(encoding="utf-8"))
            self.assertAlmostEqual(now_rej["feeling"]["mood"], -0.1, places=6)
            self.assertIn("brief_nudge", now_rej["backed_off_families"])
            self.assertIn("follow_through", now_rej["backed_off_needs"])
            self.assertFalse(now_rej["pending_proposal_active"])

            (out / "tick_state.json").write_bytes(b"\xff\xfe\x00")
            rc_bad = tick_step.main(
                [
                    "--workspace",
                    str(ws),
                    "--out",
                    str(out),
                    "--out-sandbox",
                    str(root),
                    "--mode",
                    "day",
                    "--now-ms",
                    str(t0 + 3_600_000),
                    "--local-hour",
                    "11",
                ]
            )
            self.assertEqual(rc_bad, 2)

            st = tick_step.default_state()
            st["updated_at_utc_ms"] = t0 + 10_000_000
            sig = self._base_signals(t0)
            sig["gpu_idle"] = False
            st["needs"]["curiosity"] = 0.90
            st_after, dec_gpu = tick_step.step_tick(st, sig)
            self.assertEqual(dec_gpu["reason_code"], "gpu_busy_deferred")
            self.assertEqual(st_after["updated_at_utc_ms"], t0 + 10_000_000)

    def test_shared_parity_fixture_full_including_all_24_hours_and_constants(self) -> None:
        fixture_path = Path(__file__).resolve().parent / "parity_cases.v1.json"
        doc = json.loads(fixture_path.read_text(encoding="utf-8"))

        # Verify constants loaded from parity_cases.v1.json.
        self.assertEqual(tick_step.NIGHT_START_HOUR, doc["constants"]["night_start_hour"])
        self.assertEqual(tick_step.NIGHT_END_HOUR, doc["constants"]["night_end_hour"])
        self.assertEqual(tick_step.ENERGY_DRIFT_PER_HR_MILLI, doc["constants"]["energy_drift_per_hr_milli"])

        for case in doc["rounding_cases"]:
            got = tick_step._float_to_milli_clamped(case["raw"], case["lo_milli"], case["hi_milli"], 0)
            self.assertEqual(got, case["expected_milli"], f"rounding mismatch on {case['name']}")

        for case in doc["habituation_cases"]:
            self.assertAlmostEqual(
                tick_step.habituation_relief_for_count(case["recent_count"]),
                case["expected_relief"],
                places=9,
            )

        for case in doc["loss_aversion_cases"]:
            st = tick_step.default_state()
            st["feeling"]["mood"] = case["start_mood"]
            st = tick_step.record_outcome(
                st,
                case["family"],
                case["ok"],
                case["rejected_approval"],
                1_766_000_000_000,
            )
            self.assertAlmostEqual(st["feeling"]["mood"], case["expected_mood"], places=9)

        for case in doc["world_state_hash_cases"]:
            self.assertEqual(
                tick_step.world_state_hash(case["signals"]),
                case["expected_hash"],
                f"hash mismatch on {case['name']}",
            )

        for case in doc["step_cases"]:
            st_after, dec = tick_step.step_tick(case["state"], case["signals"])
            self.assertEqual(dec["decision"], case["expected_decision"], case["name"])
            if "expected_reason_code" in case:
                got_reason = dec["proposal"]["reason_code"] if dec["decision"] == "propose" else dec["reason_code"]
                self.assertEqual(got_reason, case["expected_reason_code"], case["name"])
            if "expected_family" in case:
                self.assertEqual(dec["proposal"]["family"], case["expected_family"], case["name"])
            if "expected_world_state_hash" in case:
                got_hash = dec["proposal"]["world_state_hash"] if dec["decision"] == "propose" else dec["world_state_hash"]
                self.assertEqual(got_hash, case["expected_world_state_hash"], case["name"])
            if "expected_energy" in case:
                self.assertAlmostEqual(st_after["feeling"]["energy"], case["expected_energy"], places=9, msg=case["name"])
            if "expected_feeling_words" in case:
                self.assertEqual(st_after["feeling"]["words"], case["expected_feeling_words"], case["name"])

        # R3-2: Cover ALL 24 hours (0..=23) identically to Rust!
        hourly = doc["hourly_drift_cases"]
        self.assertEqual(len(hourly), 24)
        for case in hourly:
            hour = case["local_hour"]
            elapsed_min = case["elapsed_minutes"]
            t0 = 1_766_000_000_000
            st = tick_step.default_state()
            st["updated_at_utc_ms"] = t0
            st["feeling"]["mood"] = 0.20
            st["feeling"]["energy"] = 0.50
            st["needs"] = {
                "maintenance": 0.20,
                "curiosity": 0.85,
                "creation": 0.20,
                "follow_through": 0.20,
                "quiet": 0.65,
            }
            sig = self._base_signals(t0 + elapsed_min * 60_000)
            sig["local_hour"] = hour
            sig["active_plan_count"] = 0
            st_after, dec = tick_step.step_tick(st, sig)
            self.assertEqual(dec["decision"], case["expected_decision"], f"hour {hour}")
            got_reason = dec["proposal"]["reason_code"] if dec["decision"] == "propose" else dec["reason_code"]
            self.assertEqual(got_reason, case["expected_reason_code"], f"hour {hour}")
            self.assertAlmostEqual(st_after["needs"]["quiet"], case["expected_quiet"], places=9, msg=f"hour {hour}")
            self.assertAlmostEqual(st_after["needs"]["curiosity"], case["expected_curiosity"], places=9, msg=f"hour {hour}")
            self.assertAlmostEqual(st_after["needs"]["creation"], case["expected_creation"], places=9, msg=f"hour {hour}")
            self.assertAlmostEqual(st_after["feeling"]["energy"], case["expected_energy"], places=9, msg=f"hour {hour}")
            self.assertEqual(st_after["feeling"]["words"], case["expected_feeling_words"], f"hour {hour}")

    def test_r3_5_execute_run_sealed_tick_wrapper_behavioural_stub_docker(self) -> None:
        """Actually EXECUTE run-sealed-tick.sh across all positive & negative cases (runs everywhere)."""
        wrapper = Path(__file__).resolve().parent / "run-sealed-tick.sh"
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            stub_bin = root / "stub_bin"
            stub_bin.mkdir()
            log_file = root / "docker_calls.log"
            stub_docker = stub_bin / "docker"
            stub_docker.write_text(
                f"#!/bin/sh\nprintf '%s\\n' \"$*\" >> {log_file}\nprintf '{{\"v\":1}}\\n'\n",
                encoding="utf-8",
            )
            os.chmod(stub_docker, 0o755)

            base_env = os.environ.copy()
            base_env["PATH"] = f"{stub_bin}:{base_env.get('PATH', '/usr/bin:/bin')}"

            def run_wrap(ws_env: str | None, args: list[str], state_env: str | None = None) -> subprocess.CompletedProcess:
                env = base_env.copy()
                env.pop("NOEVIA_TICK_WORKSPACE", None)
                env.pop("NOEVIA_TICK_STATE_FILE", None)
                if ws_env is not None:
                    env["NOEVIA_TICK_WORKSPACE"] = ws_env
                if state_env is not None:
                    env["NOEVIA_TICK_STATE_FILE"] = state_env
                return subprocess.run(["sh", str(wrapper), *args], env=env, capture_output=True, text=True)

            # Negative cases: docker stub MUST NEVER be called!
            ws_ok = self._make_workspace(root)

            # 1. System / parent dirs: /, /var/lib, /tmp
            for bad_parent in ("/", "/var/lib", "/tmp"):
                r = run_wrap(bad_parent, ["--mode", "day"])
                self.assertEqual(r.returncode, 3, f"expected rc=3 for {bad_parent}: {r.stderr}")

            # 2. Parent directory containing a Diary subdirectory
            parent_of_diary = root / "parent_holding_diary"
            (parent_of_diary / "noevia-diary").mkdir(parents=True)
            self.assertEqual(run_wrap(str(parent_of_diary), ["--mode", "day"]).returncode, 3)

            parent_of_diary2 = root / "parent_holding_diary2"
            (parent_of_diary2 / "diary").mkdir(parents=True)
            self.assertEqual(run_wrap(str(parent_of_diary2), ["--mode", "day"]).returncode, 3)

            # 3. Symlink workspace WITHOUT and WITH trailing slash
            ws_sym = root / "ws_sym"
            os.symlink(ws_ok, ws_sym)
            self.assertEqual(run_wrap(str(ws_sym), ["--mode", "day"]).returncode, 3)
            self.assertEqual(run_wrap(str(ws_sym) + "/", ["--mode", "day"]).returncode, 3)

            # 4. Ancestor symlink
            anc_link = root / "anc_link"
            os.symlink(root / "workspace", anc_link)
            self.assertEqual(run_wrap(str(anc_link / "Wiki"), ["--mode", "day"]).returncode, 3)

            # 5. Forbidden Diary-named dirs (diaries, diary-ro, diary-reader, cowork-diary-extras)
            for name in ("diaries", "diary-ro", "diary-reader", "cowork-diary-extras"):
                d = root / name
                d.mkdir()
                self.assertEqual(run_wrap(str(d), ["--mode", "day"]).returncode, 3, name)

            # 6. =-form flags and unknown/path flags (no EXTRA_ARGS passthrough!)
            for bad_args in (
                ["--mode=day"],
                ["--workspace=/opt/rhythm-tick"],
                ["--out=/tmp"],
                ["--workspace", str(ws_ok)],
                ["--out", str(root)],
                ["-v", "/:/host"],
            ):
                r = run_wrap(str(ws_ok), bad_args)
                self.assertEqual(r.returncode, 2, f"expected rc=2 for {bad_args}: {r.stderr}")

            # 7. Symlink NOEVIA_TICK_STATE_FILE
            st_sym = root / "state_sym.json"
            os.symlink("/etc/passwd", st_sym)
            self.assertEqual(run_wrap(str(ws_ok), ["--mode", "day"], state_env=str(st_sym)).returncode, 3)

            self.assertFalse(log_file.exists(), "docker stub must NEVER be invoked on any negative case!")

            # Positive case: invokes docker with ONLY readonly mounts and --stdout-bundle!
            # (When /tmp is mounted noexec inside the sealed container, skip only the stub exec.)
            if not os.access(stub_docker, os.X_OK):
                return
            try:
                probe = subprocess.run([str(stub_docker)], capture_output=True, check=False)
                if probe.returncode != 0:
                    return
            except PermissionError:
                return
            log_file.unlink(missing_ok=True)
            r_ok = run_wrap(str(ws_ok), ["--mode", "brief", "--gpu-idle", "1", "--now-ms", "1766000000000", "--local-hour", "8"])
            self.assertEqual(r_ok.returncode, 0, r_ok.stderr)
            logged = log_file.read_text(encoding="utf-8")
            self.assertIn("--network none", logged)
            self.assertIn("--read-only", logged)
            self.assertIn("--cap-drop ALL", logged)
            self.assertIn("--security-opt no-new-privileges", logged)
            self.assertIn("dst=/workspace,readonly", logged)
            self.assertIn("--stdout-bundle", logged)
            self.assertNotIn(":rw", logged)
            self.assertNotIn(",rw", logged)

    def test_r3_5_live_docker_execution_of_run_sealed_tick(self) -> None:
        """Actually EXECUTE run-sealed-tick.sh against real Docker when docker is available (local host)."""
        if shutil.which("docker") is None:
            self.skipTest("docker CLI unavailable inside sealed container")
        wrapper = Path(__file__).resolve().parent / "run-sealed-tick.sh"
        with tempfile.TemporaryDirectory(prefix="noevia-r4-live-") as td:
            root = Path(td)
            ws = self._make_workspace(root)

            def run_real(ws_env: str, args: list[str], state_env: str | None = None) -> subprocess.CompletedProcess:
                env = os.environ.copy()
                env["NOEVIA_TICK_WORKSPACE"] = ws_env
                if state_env is not None:
                    env["NOEVIA_TICK_STATE_FILE"] = state_env
                else:
                    env.pop("NOEVIA_TICK_STATE_FILE", None)
                return subprocess.run(["sh", str(wrapper), *args], env=env, capture_output=True, text=True)

            # Positive live Docker run #1: brief pass -> bounded STDOUT JSON <= 32 KiB
            r1 = run_real(str(ws), ["--mode", "brief", "--gpu-idle", "1", "--now-ms", "1766000000000", "--local-hour", "8"])
            self.assertEqual(r1.returncode, 0, r1.stderr)
            self.assertLessEqual(len(r1.stdout.encode("utf-8")), tick_step.MAX_TICK_STATE_BYTES)
            b1 = json.loads(r1.stdout)
            self.assertEqual(b1["v"], 1)
            self.assertEqual(b1["decision"]["decision"], "propose")
            self.assertEqual(b1["decision"]["proposal"]["reason_code"], "scheduled_brief")

            # Positive live Docker run #2: feed state back via READ-ONLY NOEVIA_TICK_STATE_FILE -> pending_proposal_active
            state_file = root / "prior_state.json"
            state_payload = json.dumps(b1["state"], indent=2, sort_keys=True) + "\n"
            state_file.write_text(state_payload, encoding="utf-8")
            r2 = run_real(
                str(ws),
                ["--mode", "day", "--gpu-idle", "1", "--now-ms", "1766001800000", "--local-hour", "11"],
                state_env=str(state_file),
            )
            self.assertEqual(r2.returncode, 0, r2.stderr)
            self.assertLessEqual(len(r2.stdout.encode("utf-8")), tick_step.MAX_TICK_STATE_BYTES)
            b2 = json.loads(r2.stdout)
            self.assertEqual(b2["decision"]["decision"], "skip_keep_going")
            self.assertEqual(b2["decision"]["reason_code"], "pending_proposal_active")
            # Confirm prior_state.json was mounted read-only and untouched!
            self.assertEqual(state_file.read_text(encoding="utf-8"), state_payload)

            # Negative cases against real wrapper: parent dir, symlink + trailing slash, Diary ancestor, =-flags
            self.assertEqual(run_real("/var/lib", ["--mode", "day"]).returncode, 3)
            ws_sym = root / "live_sym"
            os.symlink(ws, ws_sym)
            self.assertEqual(run_real(str(ws_sym) + "/", ["--mode", "day"]).returncode, 3)
            diary_anc = root / "noevia-diary" / "sub"
            diary_anc.mkdir(parents=True)
            self.assertEqual(run_real(str(diary_anc), ["--mode", "day"]).returncode, 3)
            self.assertEqual(run_real(str(ws), ["--workspace=/opt/rhythm-tick"]).returncode, 2)


if __name__ == "__main__":
    unittest.main()
