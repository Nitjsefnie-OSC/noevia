"""Unit tests for tools/rhythm-tick/tick_step.py and run-sealed-tick.sh (runs in sealed container)."""

from __future__ import annotations

import json
import os
import stat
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

        # Quiet = 0.70 checked BEFORE daytime drift -> quiet_suppressed even with curiosity=1.0
        state["needs"]["curiosity"] = 1.0
        state["needs"]["quiet"] = 0.70
        state["updated_at_utc_ms"] = t0 + 300_000
        st1, d1 = tick_step.step_tick(state, self._base_signals(t0 + 300_000 + 1_800_000))
        self.assertEqual(d1["decision"], "skip_keep_going")
        self.assertEqual(d1["reason_code"], "quiet_suppressed")

        # Even if quiet is lowered to 0.10, failure backoff STILL blocks!
        st1["needs"]["quiet"] = 0.10
        _, d2 = tick_step.step_tick(st1, self._base_signals(t0 + 300_000 + 3_600_000))
        self.assertEqual(d2["decision"], "skip_keep_going")
        self.assertEqual(d2["reason_code"], "failure_backoff_active")

        # Habituated family with matching hash MUST report habituation_cooled_down (not no_change)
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
        # 1. Pending proposal blocks 5 consecutive 30m ticks until record_outcome resolves it.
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

        # 2. HealthCheck rejection backs off Maintenance need -> blocks sibling WikiGarden spillover!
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

        # 3. Different failure signature during HealthCheck backoff is ALSO blocked.
        fail_sig2 = self._base_signals(t0 + 2_400_000)
        fail_sig2["run_all_exit_code"] = 1
        fail_sig2["failure_signature"] = "cafebabe02"
        _, d_hc_bo = tick_step.step_tick(hc, fail_sig2)
        self.assertEqual(d_hc_bo["decision"], "skip_keep_going")
        self.assertEqual(d_hc_bo["reason_code"], "failure_backoff_active")

        # 4. Exponential backoff progression: 1h -> 2h -> 4h -> 8h -> 16h -> 24h -> 24h.
        exp_st = tick_step.default_state()
        for i, hrs in enumerate((1, 2, 4, 8, 16, 24, 24)):
            at = t0 + i * 60_000
            exp_st = tick_step.record_outcome(exp_st, "health_check", False, True, at)
            until = tick_step.failure_backoff_until(exp_st, "health_check")
            self.assertEqual(until - at, hrs * 3_600_000)

        # 5. BriefNudge failure backoff blocks scheduled brief pass.
        brief_st = tick_step.record_outcome(tick_step.default_state(), "brief_nudge", False, True, t0)
        brief_sig = self._base_signals(t0 + 1_800_000)
        brief_sig["is_brief_pass"] = True
        _, d_brief = tick_step.step_tick(brief_st, brief_sig)
        self.assertEqual(d_brief["decision"], "skip_keep_going")
        self.assertEqual(d_brief["reason_code"], "failure_backoff_active")

    def test_structural_diary_seal_refuses_symlinks_fifos_db_and_broken_state_links(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)

            # 1. Workspace root itself is a symlink (even pointing to benign prose) -> refused!
            real_ws = self._make_workspace(root)
            ws_link = root / "safe_ws_link"
            os.symlink(real_ws, ws_link)
            with self.assertRaises(tick_step.DiarySealError):
                tick_step.verify_workspace_diary_seal(ws_link)

            # 2. Subdirectory symlink inside workspace (even pointing inside workspace!) -> refused!
            ws_dir_sym = self._make_workspace(root / "case_dir_sym")
            os.symlink(ws_dir_sym / "Wiki", ws_dir_sym / "AliasDir")
            with self.assertRaises(tick_step.DiarySealError):
                tick_step.verify_workspace_diary_seal(ws_dir_sym)

            # 3. File symlink inside workspace (even pointing inside workspace!) -> refused!
            ws_file_sym = self._make_workspace(root / "case_file_sym")
            os.symlink(ws_file_sym / "Wiki" / "decisions.md", ws_file_sym / "Wiki" / "link.md")
            with self.assertRaises(tick_step.DiarySealError):
                tick_step.verify_workspace_diary_seal(ws_file_sym)

            # 4. Non-regular file (FIFO) inside workspace -> refused!
            ws_fifo = self._make_workspace(root / "case_fifo")
            os.mkfifo(ws_fifo / "Wiki" / "pipe.fifo")
            with self.assertRaises(tick_step.DiarySealError):
                tick_step.verify_workspace_diary_seal(ws_fifo)

            # 5. Forbidden .db file and diary directory -> refused!
            ws_db = self._make_workspace(root / "case_db")
            (ws_db / "Wiki" / "notes.db").write_bytes(b"SQLite format 3\x00")
            with self.assertRaises(tick_step.DiarySealError):
                tick_step.verify_workspace_diary_seal(ws_db)

            ws_diary_dir = self._make_workspace(root / "case_diary_dir")
            (ws_diary_dir / "diary").mkdir()
            (ws_diary_dir / "diary" / "entry.md").write_text("benign prose\n", encoding="utf-8")
            with self.assertRaises(tick_step.DiarySealError):
                tick_step.verify_workspace_diary_seal(ws_diary_dir)

            # 6. load_state_file refuses BOTH broken and valid symlinks AND non-UTF-8 bytes!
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

            # 7. Fail closed on OSError during workspace scan!
            ws_ok = self._make_workspace(root / "case_ok")
            with mock.patch("tick_step.os.listdir", side_effect=PermissionError("denied")):
                with self.assertRaises(tick_step.DiarySealError):
                    tick_step.verify_workspace_diary_seal(ws_ok)

    def test_n4_32kib_trim_float_clamp_regex_z_and_fail_closed_unlink(self) -> None:
        # 1. Huge finite float 1e306 clamps cleanly without OverflowError.
        self.assertEqual(tick_step._float_to_milli_clamped(1e306, 0, 1000, 250), 1000)
        self.assertEqual(tick_step._float_to_milli_clamped(-1e306, -1000, 1000, 0), -1000)

        # 2. Trailing newline rejected by \Z regexes (matches Rust!).
        st_nl = tick_step.normalize_state({"last_world_state_hash": ("a" * 64) + "\n"})
        self.assertIsNone(st_nl["last_world_state_hash"])
        with self.assertRaises(tick_step.TickValidationError):
            tick_step.validate_failure_signature("deadbeef\n")

        # 3. Max-populated state (>40 KiB raw) trims deterministically to <= 32 KiB.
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

        # 4. Fail-closed unlink & try/except around atomic_write_json in main().
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            ws = self._make_workspace(root)
            out = root / "out"
            out.mkdir()
            # Symlink tick_proposal.json on skipped tick -> exit 3 (DiarySealError, NOT exit 0!)
            os.symlink("/nonexistent/target", out / "tick_proposal.json")
            rc = tick_step.main(
                [
                    "--workspace",
                    str(ws),
                    "--out",
                    str(out),
                    "--mode",
                    "day",
                    "--now-ms",
                    "1766000000000",
                    "--local-hour",
                    "11",
                ]
            )
            self.assertEqual(rc, 3)

            # atomic_write_json error is caught cleanly (exit 2, no unhandled traceback).
            out2 = root / "out2"
            out2.mkdir()
            with mock.patch("tick_step.atomic_write_json", side_effect=tick_step.TickValidationError("too_big")):
                rc2 = tick_step.main(
                    [
                        "--workspace",
                        str(ws),
                        "--out",
                        str(out2),
                        "--mode",
                        "day",
                        "--now-ms",
                        "1766000000000",
                        "--local-hour",
                        "11",
                    ]
                )
            self.assertEqual(rc2, 2)

    def test_cli_gpu_idle_0_record_outcome_stale_proposal_cleanup_and_backward_clock_skew(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            ws = self._make_workspace(root)
            out = root / "out"
            t0 = 1_766_000_000_000

            # 1. Brief pass with --gpu-idle 0 defers cleanly (tests --gpu-idle wiring!).
            rc_gpu = tick_step.main(
                [
                    "--workspace",
                    str(ws),
                    "--out",
                    str(out),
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

            # 2. Brief pass with --gpu-idle 1 emits tick_proposal.json.
            rc1 = tick_step.main(
                [
                    "--workspace",
                    str(ws),
                    "--out",
                    str(out),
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

            # 3. Skipped daytime tick removes stale tick_proposal.json.
            rc2 = tick_step.main(
                [
                    "--workspace",
                    str(ws),
                    "--out",
                    str(out),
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

            # 4. --record-outcome rejected records 7.5x setback + backoff + clears pending_proposal.
            rc3 = tick_step.main(
                [
                    "--out",
                    str(out),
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

            # 5. Non-UTF-8 state file exits cleanly with code 2 (no traceback).
            (out / "tick_state.json").write_bytes(b"\xff\xfe\x00")
            rc_bad = tick_step.main(
                [
                    "--workspace",
                    str(ws),
                    "--out",
                    str(out),
                    "--mode",
                    "day",
                    "--now-ms",
                    str(t0 + 3_600_000),
                    "--local-hour",
                    "11",
                ]
            )
            self.assertEqual(rc_bad, 2)

            # 6. Backward clock skew never rewinds updated_at_utc_ms.
            st = tick_step.default_state()
            st["updated_at_utc_ms"] = t0 + 10_000_000
            sig = self._base_signals(t0)
            sig["gpu_idle"] = False
            st["needs"]["curiosity"] = 0.90
            st_after, dec_gpu = tick_step.step_tick(st, sig)
            self.assertEqual(dec_gpu["reason_code"], "gpu_busy_deferred")
            self.assertEqual(st_after["updated_at_utc_ms"], t0 + 10_000_000)

    def test_shared_parity_fixture_full_including_half_even_rounding(self) -> None:
        fixture_path = Path(__file__).resolve().parent / "parity_cases.v1.json"
        doc = json.loads(fixture_path.read_text(encoding="utf-8"))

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
            _, dec = tick_step.step_tick(case["state"], case["signals"])
            self.assertEqual(dec["decision"], case["expected_decision"], case["name"])
            if "expected_reason_code" in case:
                got_reason = dec["proposal"]["reason_code"] if dec["decision"] == "propose" else dec["reason_code"]
                self.assertEqual(got_reason, case["expected_reason_code"], case["name"])
            if "expected_family" in case:
                self.assertEqual(dec["proposal"]["family"], case["expected_family"], case["name"])
            if "expected_world_state_hash" in case:
                got_hash = dec["proposal"]["world_state_hash"] if dec["decision"] == "propose" else dec["world_state_hash"]
                self.assertEqual(got_hash, case["expected_world_state_hash"], case["name"])

    def test_run_sealed_tick_wrapper_enforces_structural_mount_isolation(self) -> None:
        wrapper = Path(__file__).resolve().parent / "run-sealed-tick.sh"
        body = wrapper.read_text(encoding="utf-8")
        self.assertIn("--network none", body)
        self.assertIn("--read-only", body)
        self.assertIn("--cap-drop ALL", body)
        self.assertIn("--security-opt no-new-privileges", body)
        self.assertIn(":/workspace:ro", body)
        self.assertIn(":/out:rw", body)
        self.assertNotIn("/var/lib/noevia-diary", body)


if __name__ == "__main__":
    unittest.main()
