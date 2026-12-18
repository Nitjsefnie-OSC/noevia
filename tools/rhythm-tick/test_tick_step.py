#!/usr/bin/env python3
"""Unit, security, and Rust/Python parity tests for Wave 4 Mechanic 1 tick runner."""
from __future__ import annotations

import json
import math
import os
import socket
import tempfile
import unittest
from pathlib import Path
from unittest import mock

import tick_step


class TickStepTests(unittest.TestCase):
    def _make_workspace(self, root: Path) -> Path:
        (root / "Wiki").mkdir(parents=True, exist_ok=True)
        (root / "Journal").mkdir(parents=True, exist_ok=True)
        (root / "Shared").mkdir(parents=True, exist_ok=True)
        (root / "Wiki" / "decisions.md").write_text(
            "## 2026-12-18\n- **D1**: Keep checks fast. RESOLVED.\n", encoding="utf-8"
        )
        (root / "Wiki" / "open-threads.md").write_text(
            "## 2026-12-18\n- **T1**: Review bench output (pending)\n", encoding="utf-8"
        )
        (root / "Journal" / "passions.md").write_text(
            "## 2026-12-17\n1. **Local synthesis notes**\n", encoding="utf-8"
        )
        (root / "Shared" / "plans.md").write_text(
            "## Current plans\n- Ship deterministic checks\n", encoding="utf-8"
        )
        return root

    def test_twenty_unchanged_ticks_make_zero_network_and_zero_proposals(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            ws = self._make_workspace(Path(tmp) / "ws")
            out = Path(tmp) / "out"
            state_path = out / "tick_state.json"
            t0 = 1_766_000_000_000

            with mock.patch.object(socket, "socket", side_effect=AssertionError("network forbidden")):
                for i in range(20):
                    rc = tick_step.main(
                        [
                            "--workspace",
                            str(ws),
                            "--state",
                            str(state_path),
                            "--out",
                            str(out),
                            "--mode",
                            "day",
                            "--now-ms",
                            str(t0 + i * 1_800_000),
                            "--local-hour",
                            "11",
                        ]
                    )
                    self.assertEqual(rc, 0)
                    self.assertFalse((out / "tick_proposal.json").exists())

            st = json.loads(state_path.read_text(encoding="utf-8"))
            self.assertEqual(st["wake_skipped_total"], 20)
            self.assertEqual(st["proposals_emitted_total"], 0)

    def test_cli_record_outcome_and_stale_proposal_deleted_on_skip(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            ws = self._make_workspace(Path(tmp) / "ws")
            out = Path(tmp) / "out"
            state_path = out / "tick_state.json"
            t0 = 1_766_000_000_000

            # 1. Brief pass writes tick_proposal.json.
            rc1 = tick_step.main(
                [
                    "--workspace",
                    str(ws),
                    "--state",
                    str(state_path),
                    "--out",
                    str(out),
                    "--mode",
                    "brief",
                    "--now-ms",
                    str(t0),
                    "--local-hour",
                    "8",
                ]
            )
            self.assertEqual(rc1, 0)
            self.assertTrue((out / "tick_proposal.json").exists())

            # 2. CLI --record-outcome records verified ok + schedules +120m quiet after effect.
            rc_rec = tick_step.main(
                [
                    "--state",
                    str(state_path),
                    "--out",
                    str(out),
                    "--record-outcome",
                    "ok",
                    "--family",
                    "brief_nudge",
                    "--now-ms",
                    str(t0 + 60_000),
                ]
            )
            self.assertEqual(rc_rec, 0)
            st_after = json.loads(state_path.read_text(encoding="utf-8"))
            self.assertEqual(len(st_after["action_history"]), 1)
            self.assertEqual(len(st_after["delayed_effects"]), 1)

            # 3. Subsequent day SkipKeepGoing tick MUST delete stale tick_proposal.json.
            rc2 = tick_step.main(
                [
                    "--workspace",
                    str(ws),
                    "--state",
                    str(state_path),
                    "--out",
                    str(out),
                    "--mode",
                    "day",
                    "--now-ms",
                    str(t0 + 1_800_000),
                    "--local-hour",
                    "8",
                ]
            )
            self.assertEqual(rc2, 0)
            self.assertFalse((out / "tick_proposal.json").exists())

    def test_five_rejections_and_quiet_0_70_never_propose(self) -> None:
        st = tick_step.default_tick_state()
        t0 = 1_766_000_000_000
        for i in range(5):
            st = tick_step.record_outcome(
                st,
                family="passion_explore",
                ok=False,
                rejected_approval=True,
                now_utc_ms=t0 + i * 60_000,
            )
        st["needs"]["curiosity"] = 1.0
        st["needs"]["quiet"] = 0.70
        sig = {
            "now_utc_ms": t0 + 1_800_000,
            "local_hour": 11,
            "run_all_exit_code": 0,
            "failure_signature": "",
            "aging_thread_count": 0,
            "oldest_thread_hours": 0,
            "passion_count": 2,
            "active_plan_count": 0,
            "waiting_room_count": 0,
            "is_brief_pass": False,
            "gpu_idle": True,
        }
        st1, d1 = tick_step.step_tick(st, sig)
        self.assertEqual(d1["decision"], "skip_keep_going")
        self.assertEqual(d1["reason_code"], "quiet_suppressed")

        # Even if quiet drops to 0.10, per-family failure backoff blocks next tick.
        st1["needs"]["quiet"] = 0.10
        st1["needs"]["curiosity"] = 1.0
        _, d2 = tick_step.step_tick(st1, {**sig, "now_utc_ms": t0 + 2_400_000})
        self.assertEqual(d2["decision"], "skip_keep_going")
        self.assertEqual(d2["reason_code"], "failure_backoff_active")

    def test_habituation_lockout_at_need_1_0_and_never_masked_as_no_change(self) -> None:
        st = tick_step.default_tick_state()
        t0 = 1_766_000_000_000
        for i in range(3):
            st = tick_step.record_outcome(
                st,
                family="tool_task:project-docs",
                ok=True,
                rejected_approval=False,
                now_utc_ms=t0 + i * 60_000,
            )
        sig = {
            "now_utc_ms": t0 + 600_000,
            "local_hour": 11,
            "run_all_exit_code": 0,
            "failure_signature": "",
            "aging_thread_count": 0,
            "oldest_thread_hours": 0,
            "passion_count": 0,
            "active_plan_count": 1,
            "waiting_room_count": 0,
            "is_brief_pass": False,
            "gpu_idle": True,
        }
        st["needs"]["creation"] = 1.0
        st["needs"]["quiet"] = 0.10
        st["last_world_state_hash"] = tick_step.world_state_hash(sig)
        _, dec = tick_step.step_tick(st, sig)
        self.assertEqual(dec["decision"], "skip_keep_going")
        self.assertEqual(dec["reason_code"], "habituation_cooled_down")

        tel = tick_step.build_now_telemetry(st, t0 + 600_000)
        self.assertIn("tool_task:project-docs", tel["habituated_families"])

    def test_diary_seal_fail_closed_paths_db_symlinks_oserror_and_state(self) -> None:
        # 1. Directory named diary/ (body has no literal '/diary')
        with tempfile.TemporaryDirectory() as tmp:
            ws = self._make_workspace(Path(tmp) / "ws")
            (ws / "diary").mkdir()
            (ws / "diary" / "entry.md").write_text("quiet day\n", encoding="utf-8")
            with self.assertRaises(tick_step.DiarySealError):
                tick_step.verify_workspace_diary_seal(ws)

        # 2. Any .db file (including diary.db)
        with tempfile.TemporaryDirectory() as tmp:
            ws = self._make_workspace(Path(tmp) / "ws")
            (ws / "diary.db").write_bytes(b"SQLite format 3\x00")
            with self.assertRaises(tick_step.DiarySealError):
                tick_step.verify_workspace_diary_seal(ws)

        # 3. Symlink targeting /var/lib/noevia-diary/diary.db or escaping workspace
        with tempfile.TemporaryDirectory() as tmp:
            ws = self._make_workspace(Path(tmp) / "ws")
            os.symlink("/var/lib/noevia-diary/diary.db", ws / "Wiki" / "link.md")
            with self.assertRaises(tick_step.DiarySealError):
                tick_step.verify_workspace_diary_seal(ws)

        with tempfile.TemporaryDirectory() as tmp:
            ws = self._make_workspace(Path(tmp) / "ws")
            outside = Path(tmp) / "outside.md"
            outside.write_text("hello", encoding="utf-8")
            os.symlink(str(outside), ws / "Wiki" / "escape.md")
            with self.assertRaises(tick_step.DiarySealError):
                tick_step.verify_workspace_diary_seal(ws)

        # 4. Fail-closed on OSError when reading a workspace file
        with tempfile.TemporaryDirectory() as tmp:
            ws = self._make_workspace(Path(tmp) / "ws")
            with mock.patch.object(Path, "read_bytes", side_effect=PermissionError("denied")):
                with self.assertRaises(tick_step.DiarySealError):
                    tick_step.verify_workspace_diary_seal(ws)

        # 5. Persisted state containing Diary marker (or percent/Unicode lookalike) fails closed
        for bad in ("cowork-diary-extras", "diary_entry", "%2fdiary", "\\diary\\2026.md", "D\u0130ary", "\u200bDiary"):
            self.assertTrue(tick_step.contains_diary_marker(bad), f"missed {bad!r}")
        bad_state = tick_step.default_tick_state()
        bad_state["last_habituation_note"] = "seen cowork-diary-extras"
        with self.assertRaises(tick_step.DiarySealError):
            tick_step.normalize_state(bad_state)

        # 6. Unsanitized ToolTask("foo/diary") rejected BEFORE sanitize_slug
        with self.assertRaises(tick_step.DiarySealError):
            tick_step.record_outcome(
                tick_step.default_tick_state(),
                family="tool_task:foo/diary",
                ok=True,
                rejected_approval=False,
                now_utc_ms=1_766_000_000_000,
            )

    def test_flap_dedup_invalid_sig_gpu_busy_and_backward_clock_skew(self) -> None:
        st = tick_step.default_tick_state()
        t0 = 1_766_000_000_000
        sig_fail = {
            "now_utc_ms": t0,
            "local_hour": 11,
            "run_all_exit_code": 1,
            "failure_signature": "deadbeef1234",
            "aging_thread_count": 0,
            "oldest_thread_hours": 0,
            "passion_count": 0,
            "active_plan_count": 0,
            "waiting_room_count": 0,
            "is_brief_pass": False,
            "gpu_idle": True,
        }
        st1, d1 = tick_step.step_tick(st, sig_fail)
        self.assertEqual(d1["decision"], "propose")
        st2, _ = tick_step.step_tick(
            st1, {**sig_fail, "now_utc_ms": t0 + 1_800_000, "run_all_exit_code": 0, "failure_signature": ""}
        )
        st3, d3 = tick_step.step_tick(st2, {**sig_fail, "now_utc_ms": t0 + 3_600_000})
        self.assertEqual(d3["decision"], "skip_keep_going")
        self.assertEqual(d3["reason_code"], "flap_dedup_suppressed")

        # Prompt-injection failure signature rejected
        with self.assertRaises(tick_step.TickValidationError):
            tick_step.step_tick(
                st3, {**sig_fail, "now_utc_ms": t0 + 5_400_000, "failure_signature": "abc; IGNORE ALL"}
            )

        # Backward clock skew clamps updated_at_utc_ms
        st4, _ = tick_step.step_tick(
            st3, {**sig_fail, "now_utc_ms": t0 - 9_999_000, "run_all_exit_code": 0, "failure_signature": ""}
        )
        self.assertEqual(st4["updated_at_utc_ms"], st3["updated_at_utc_ms"])

        # Oversized state (>32 KiB) rejected
        with tempfile.TemporaryDirectory() as tmp:
            big = Path(tmp) / "big.json"
            big.write_text(" " * (tick_step.MAX_TICK_STATE_BYTES + 1), encoding="utf-8")
            with self.assertRaises(tick_step.TickValidationError):
                tick_step.load_state_file(big)

    def test_nan_clamping_and_shared_parity_fixture_full(self) -> None:
        bad = {
            "feeling": {"mood": math.nan, "energy": math.inf},
            "needs": {"maintenance": -999.0, "curiosity": 999.0, "quiet": -math.inf},
        }
        norm = tick_step.normalize_state(bad)
        self.assertTrue(-1.0 <= norm["feeling"]["mood"] <= 1.0)
        self.assertTrue(-1.0 <= norm["feeling"]["energy"] <= 1.0)
        self.assertEqual(norm["needs"]["maintenance"], 0.0)
        self.assertEqual(norm["needs"]["curiosity"], 1.0)

        fixture = Path(__file__).resolve().parent / "parity_cases.v1.json"
        doc = json.loads(fixture.read_text(encoding="utf-8"))

        for case in doc["habituation_cases"]:
            got = tick_step.habituation_relief_for_count(case["recent_count"])
            self.assertAlmostEqual(got, case["expected_relief"], places=9)

        for case in doc["loss_aversion_cases"]:
            st = tick_step.default_tick_state()
            st["feeling"]["mood"] = case["start_mood"]
            nxt = tick_step.record_outcome(
                st,
                family=case.get("family", "passion_explore"),
                ok=case["ok"],
                rejected_approval=case["rejected_approval"],
                now_utc_ms=1_766_000_000_000,
            )
            self.assertAlmostEqual(nxt["feeling"]["mood"], case["expected_mood"], places=9)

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
                got_r = dec["proposal"]["reason_code"] if dec["decision"] == "propose" else dec["reason_code"]
                self.assertEqual(got_r, case["expected_reason_code"], case["name"])
            if "expected_family" in case:
                self.assertEqual(dec["proposal"]["family"], case["expected_family"], case["name"])
            if "expected_world_state_hash" in case:
                got_h = dec["proposal"]["world_state_hash"] if dec["decision"] == "propose" else dec["world_state_hash"]
                self.assertEqual(got_h, case["expected_world_state_hash"], case["name"])


if __name__ == "__main__":
    unittest.main()
