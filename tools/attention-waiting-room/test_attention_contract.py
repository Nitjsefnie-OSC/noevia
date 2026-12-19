"""Unit + parity tests for tools/attention-waiting-room/attention_contract.py."""

from __future__ import annotations

import json
import subprocess
import sys
import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))

import attention_contract as ac  # noqa: E402


class AttentionContractTests(unittest.TestCase):
    def test_parity_fixture_digest_and_all_vectors(self) -> None:
        fixture = json.loads((HERE / "attention_parity.json").read_text(encoding="utf-8"))
        self.assertEqual(fixture["constants"], ac.CONSTANTS)
        self.assertEqual(fixture["constants_digest"], ac.constants_digest())

        for v in fixture["effective_load_vectors"]:
            self.assertEqual(
                ac.effective_max_load_milli(v["base_max_load_milli"], v["fatigue_milli"]),
                v["expected_cap_milli"],
                v,
            )

        for v in fixture["quiet_minute_vectors"]:
            self.assertEqual(
                ac.is_quiet_minute(v["local_min"], v["start"], v["end"]),
                v["expected_quiet"],
                v,
            )

        for v in fixture["admit_ratio_vectors"]:
            self.assertEqual(
                ac.can_admit_from_waiting_room(v["active_load_milli"], v["cap_milli"]),
                v["expected_admit"],
                v,
            )

        for v in fixture["fade_vectors"]:
            self.assertEqual(
                ac.should_fade(v["last_touched_ms"], v["now_ms"], v["fade_hours"]),
                v["expected_fade"],
                v,
            )

        for v in fixture["npu_hint_vectors"]:
            self.assertEqual(
                ac.evaluate_npu_priority_hint(v["hook_enabled"], v["signals"]),
                v["expected_hint"],
                v,
            )

        for v in fixture["gate_vectors"]:
            res = ac.evaluate_attention_gate(v["req"])
            self.assertEqual(res["action"], v["expected_action"], v["name"])
            self.assertEqual(res["deferred_reason"], v["expected_deferred_reason"], v["name"])
            self.assertEqual(
                res["counts_toward_budget"], v["expected_counts_toward_budget"], v["name"]
            )

    def test_stdin_stdout_cli_and_template_formatter(self) -> None:
        proc = subprocess.run(
            [sys.executable, str(HERE / "attention_contract.py")],
            input=json.dumps({"op": "digest"}),
            capture_output=True,
            text=True,
            check=True,
        )
        out = json.loads(proc.stdout)
        self.assertTrue(out["ok"])
        self.assertEqual(out["constants_digest"], ac.constants_digest())

        self.assertIsNone(ac.format_morning_brief_waiting_line(0, None, 0))
        self.assertEqual(
            ac.format_morning_brief_waiting_line(4, "Check retrieval bench drift", 18),
            "Waiting room: 4 queued (oldest: 'Check retrieval bench drift', 18h).",
        )

    def test_npu_hint_rejects_bool_for_int_or_float_fields(self) -> None:
        base = {
            "resident": True,
            "autoload": False,
            "latency_ms": 16,
            "stakes_index": 3,
            "difficulty_index": 4,
            "follow_up": 0.9,
        }
        self.assertEqual(ac.evaluate_npu_priority_hint(True, base), 9)
        for key in ("latency_ms", "stakes_index", "difficulty_index", "follow_up"):
            bad = dict(base)
            bad[key] = True
            self.assertEqual(
                ac.evaluate_npu_priority_hint(True, bad),
                0,
                f"LOW-2: bool for {key} must be rejected (return 0) for Rust parity",
            )


if __name__ == "__main__":
    unittest.main()
