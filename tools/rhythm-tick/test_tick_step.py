#!/usr/bin/env python3
"""Unit and parity tests for Wave 4 Mechanic 1 zero-LLM sandbox tick runner."""
from __future__ import annotations

import json
import math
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

            # Fail immediately if any network socket is ever opened during tick.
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
            now_tel = json.loads((out / "telemetry" / "now.json").read_text(encoding="utf-8"))
            self.assertEqual(now_tel["v"], 1)
            self.assertEqual(now_tel["wake_skipped_total"], 20)

    def test_loss_aversion_7_5x_and_nan_clamping(self) -> None:
        st0 = tick_step.default_tick_state()
        win = tick_step.record_outcome(
            st0, family="passion_explore", ok=True, rejected_approval=False, now_utc_ms=1_766_000_000_000
        )
        loss = tick_step.record_outcome(
            st0, family="passion_explore", ok=False, rejected_approval=False, now_utc_ms=1_766_000_000_000
        )
        win_delta = win["feeling"]["mood"] - st0["feeling"]["mood"]
        loss_delta = st0["feeling"]["mood"] - loss["feeling"]["mood"]
        self.assertAlmostEqual(win_delta, 0.04, places=6)
        self.assertAlmostEqual(loss_delta, 0.30, places=6)
        self.assertAlmostEqual(loss_delta / win_delta, 7.5, places=6)

        bad = {
            "feeling": {"mood": math.nan, "energy": math.inf},
            "needs": {"maintenance": -999.0, "curiosity": 999.0, "quiet": -math.inf},
        }
        norm = tick_step.normalize_state(bad)
        self.assertTrue(-1.0 <= norm["feeling"]["mood"] <= 1.0)
        self.assertTrue(-1.0 <= norm["feeling"]["energy"] <= 1.0)
        self.assertEqual(norm["needs"]["maintenance"], 0.0)
        self.assertEqual(norm["needs"]["curiosity"], 1.0)
        self.assertTrue(0.0 <= norm["needs"]["quiet"] <= 1.0)

    def test_habituation_decay_and_lockout(self) -> None:
        st = tick_step.default_tick_state()
        t0 = 1_766_000_000_000
        for idx, exp in enumerate((1.0, 0.5, 0.25, 0.15)):
            got = tick_step.habituation_relief_for_count(
                tick_step.recent_family_count(st, "passion_explore", t0 + idx * 60_000)
            )
            self.assertAlmostEqual(got, exp, places=6)
            st = tick_step.record_outcome(
                st, family="passion_explore", ok=True, rejected_approval=False, now_utc_ms=t0 + idx * 60_000
            )
        st["needs"]["curiosity"] = 0.85
        st["needs"]["quiet"] = 0.10
        signals = {
            "now_utc_ms": t0 + 600_000,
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
        _, decision = tick_step.step_tick(st, signals)
        self.assertEqual(decision["decision"], "skip_keep_going")
        self.assertEqual(decision["reason_code"], "habituation_cooled_down")

    def test_delayed_after_effect_fires_once(self) -> None:
        st = tick_step.default_tick_state()
        t0 = 1_766_000_000_000
        due = t0 + tick_step.BRIEF_AFTER_DELAY_MS
        st["delayed_effects"].append(
            {
                "id": "after-1",
                "due_at_utc_ms": due,
                "family": "brief_nudge",
                "mood_delta": -0.05,
                "need_deltas": {"quiet": 0.20},
                "felt": "Brief settled.",
            }
        )
        base_sig = {
            "local_hour": 11,
            "run_all_exit_code": 0,
            "failure_signature": "",
            "aging_thread_count": 0,
            "oldest_thread_hours": 0,
            "passion_count": 0,
            "active_plan_count": 0,
            "waiting_room_count": 0,
            "is_brief_pass": False,
            "gpu_idle": True,
        }
        st1, d1 = tick_step.step_tick(st, {**base_sig, "now_utc_ms": due - 60_000})
        self.assertEqual(d1["fired_after_count"], 0)
        self.assertEqual(len(st1["delayed_effects"]), 1)

        st2, d2 = tick_step.step_tick(st1, {**base_sig, "now_utc_ms": due})
        self.assertEqual(d2["fired_after_count"], 1)
        self.assertEqual(len(st2["delayed_effects"]), 0)

        st3, d3 = tick_step.step_tick(st2, {**base_sig, "now_utc_ms": due + 60_000})
        self.assertEqual(d3["fired_after_count"], 0)
        self.assertEqual(len(st3["delayed_effects"]), 0)

    def test_diary_seal_refuses_workspace_and_writes_nothing(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            ws = self._make_workspace(Path(tmp) / "ws")
            (ws / "Wiki" / "bad.md").write_text("do not read /diary/2026-12.md\n", encoding="utf-8")
            out = Path(tmp) / "out"
            rc = tick_step.main(
                [
                    "--workspace",
                    str(ws),
                    "--state",
                    str(out / "tick_state.json"),
                    "--out",
                    str(out),
                    "--now-ms",
                    "1766000000000",
                ]
            )
            self.assertEqual(rc, 3)
            self.assertFalse((out / "tick_state.json").exists())
            self.assertFalse((out / "tick_proposal.json").exists())

    def test_shared_parity_fixture_matches_python_engine(self) -> None:
        fixture = Path(__file__).resolve().parent / "parity_cases.v1.json"
        doc = json.loads(fixture.read_text(encoding="utf-8"))
        for case in doc["habituation_cases"]:
            got = tick_step.habituation_relief_for_count(case["recent_count"])
            self.assertAlmostEqual(got, case["expected_relief"], places=6)
        for case in doc["loss_aversion_cases"]:
            st = tick_step.default_tick_state()
            st["feeling"]["mood"] = case["start_mood"]
            nxt = tick_step.record_outcome(
                st,
                family="passion_explore",
                ok=case["ok"],
                rejected_approval=case["rejected_approval"],
                now_utc_ms=1_766_000_000_000,
            )
            self.assertAlmostEqual(nxt["feeling"]["mood"], case["expected_mood"], places=6)


if __name__ == "__main__":
    unittest.main()
