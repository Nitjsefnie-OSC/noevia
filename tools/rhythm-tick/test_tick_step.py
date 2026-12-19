"""Unit & pure-function tests for tools/rhythm-tick/tick_step.py (100% TMPDIR-portable)."""

from __future__ import annotations

import json
import subprocess
import unittest
from pathlib import Path

import tick_step


class TickStepTests(unittest.TestCase):
    def _fixture(self) -> dict:
        fixture_path = Path(__file__).resolve().parent / "parity_cases.v1.json"
        return json.loads(fixture_path.read_text(encoding="utf-8"))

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

    def _sample_workspace_files(self) -> dict[str, str]:
        return {
            "Wiki/decisions.md": "- [ ] Open: verify release notes\n",
            "Wiki/open-threads.md": "- [x] Done item\n",
            "Journal/passions.md": "- Local search indexing\n- Clean UI\n",
            "Shared/plans.md": "- [ ] Ship Wave 4 PR 1\n",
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

        # Exponential progression 1h -> 2h -> 4h -> 8h -> 16h -> 24h -> 24h.
        exp_st = tick_step.default_state()
        for i, hrs in enumerate((1, 2, 4, 8, 16, 24, 24)):
            at = t0 + i * 60_000
            exp_st = tick_step.record_outcome(exp_st, "health_check", False, True, at)
            until = tick_step.failure_backoff_until(exp_st, "health_check")
            self.assertEqual(until - at, hrs * 3_600_000)

        # BriefNudge backoff blocks scheduled brief.
        brief_st = tick_step.record_outcome(tick_step.default_state(), "brief_nudge", False, True, t0)
        brief_sig = self._base_signals(t0 + 1_800_000)
        brief_sig["is_brief_pass"] = True
        _, d_brief = tick_step.step_tick(brief_st, brief_sig)
        self.assertEqual(d_brief["decision"], "skip_keep_going")
        self.assertEqual(d_brief["reason_code"], "failure_backoff_active")

    def test_r4_3_fail_closed_on_tainted_family_workspace_diary_and_constants_digest_mismatch(self) -> None:
        # 1. Tainted family in state MUST raise (fail-closed, NEVER silently drop!).
        for bad_fam in ("tool_task:diary_read", "tool_task:diary-secret", "tool_task:%2fdiary", "diary_read"):
            with self.assertRaises((tick_step.DiarySealError, tick_step.TickValidationError)):
                tick_step.parse_family_wire(bad_fam)
            with self.assertRaises((tick_step.DiarySealError, tick_step.TickValidationError)):
                tick_step.normalize_state({"action_history": [{"family": bad_fam, "at_utc_ms": 1, "ok": True}]})
            with self.assertRaises((tick_step.DiarySealError, tick_step.TickValidationError)):
                tick_step.normalize_state(
                    {"family_failure_backoff": {bad_fam: {"consecutive_failures": 1, "cooldown_until_utc_ms": 100}}}
                )

        # 2. Workspace files with Diary markers, NUL bytes, or unexpected filenames fail closed.
        with self.assertRaises(tick_step.DiarySealError):
            tick_step.sense_workspace_files({"Wiki/decisions.md": "check /var/lib/noevia-diary/diary.db\n"})
        with self.assertRaises(tick_step.DiarySealError):
            tick_step.sense_workspace_files({"Wiki/decisions.md": "ok\x00hidden"})
        with self.assertRaises(tick_step.TickValidationError):
            tick_step.sense_workspace_files({"../etc/passwd": "root:x:0:0"})

        # 3. Constants digest mismatch fails closed in run_pure_request.
        fx = self._fixture()
        req = {
            "v": 1,
            "constants_digest": "0" * 64,
            "constants": fx["constants"],
            "workspace_files": self._sample_workspace_files(),
            "state": None,
            "signals": self._base_signals(1_766_000_000_000),
            "record_outcome": None,
        }
        with self.assertRaises(tick_step.TickValidationError):
            tick_step.run_pure_request(req)

    def test_32kib_trim_post_trim_now_consistency_and_last_reason_code_validation(self) -> None:
        # Huge floats clamp cleanly without OverflowError.
        self.assertEqual(tick_step._float_to_milli_clamped(1e306, 0, 1000, 250), 1000)
        self.assertEqual(tick_step._float_to_milli_clamped(-1e306, -1000, 1000, 0), -1000)

        # \Z regexes reject trailing newline and normalize_state fails closed on control chars.
        self.assertIsNone(tick_step.HEX_RE.match(("a" * 64) + "\n"))
        with self.assertRaises(tick_step.DiarySealError):
            tick_step.normalize_state({"last_world_state_hash": ("a" * 64) + "\n"})
        with self.assertRaises(tick_step.TickValidationError):
            tick_step.validate_failure_signature("deadbeef\n")

        # 35 KiB arbitrary last_reason_code is reset to no_change_keep_going.
        huge_reason = "arbitrary " + ("x" * 35_000)
        cleaned = tick_step.normalize_state({"last_reason_code": huge_reason})
        self.assertEqual(cleaned["last_reason_code"], "no_change_keep_going")

        # Max-populated state (>40 KiB) trims <= 32 KiB AND serialize_stdout_bundle rebuilds `now`!
        big = tick_step.default_state()
        for i in range(tick_step._c("max_action_history")):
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
        for i in range(tick_step._c("max_emitted_sigs")):
            big["emitted_failure_sigs_day"][f"{i:064x}"] = 20_440 + (i % 2)
        for i in range(tick_step._c("max_delayed_effects")):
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
        fx = self._fixture()
        trimmed = tick_step.normalize_state(big)
        out_str = tick_step.serialize_stdout_bundle(
            trimmed,
            1_766_000_000_000,
            {
                "decision": "skip_keep_going",
                "reason_code": "no_change_keep_going",
                "world_state_hash": "a" * 64,
                "fired_after_count": 0,
            },
            fx["constants_digest"],
        )
        self.assertLessEqual(len(out_str.encode("utf-8")), tick_step._c("max_tick_state_bytes"))
        parsed = json.loads(out_str)
        # R4-3: bundle["now"] MUST agree with trimmed bundle["state"]!
        self.assertEqual(parsed["now"]["pending_after_count"], len(parsed["state"]["delayed_effects"]))

    def test_pure_stdin_json_cli_step_record_outcome_gpu_busy_and_non_utf8(self) -> None:
        script = Path(__file__).resolve().parent / "tick_step.py"
        fx = self._fixture()
        t0 = 1_766_000_000_000

        def invoke(payload: bytes) -> subprocess.CompletedProcess:
            return subprocess.run(
                ["python3", "-I", str(script), "--stdin-json"],
                input=payload,
                capture_output=True,
                check=False,
            )

        # 1. gpu_idle=False defers brief pass.
        req_gpu = {
            "v": 1,
            "constants_digest": fx["constants_digest"],
            "constants": fx["constants"],
            "workspace_files": self._sample_workspace_files(),
            "state": None,
            "signals": {**self._base_signals(t0), "local_hour": 8, "is_brief_pass": True, "gpu_idle": False},
            "record_outcome": None,
        }
        p_gpu = invoke(json.dumps(req_gpu).encode("utf-8"))
        self.assertEqual(p_gpu.returncode, 0, p_gpu.stderr.decode("utf-8", "replace"))
        b_gpu = json.loads(p_gpu.stdout.decode("utf-8"))
        self.assertEqual(b_gpu["decision"]["reason_code"], "gpu_busy_deferred")
        self.assertEqual(b_gpu["constants_digest"], fx["constants_digest"])

        # 2. gpu_idle=True emits scheduled_brief.
        req_brief = {**req_gpu, "signals": {**req_gpu["signals"], "gpu_idle": True}}
        p_brief = invoke(json.dumps(req_brief).encode("utf-8"))
        self.assertEqual(p_brief.returncode, 0)
        b_brief = json.loads(p_brief.stdout.decode("utf-8"))
        self.assertEqual(b_brief["decision"]["decision"], "propose")
        self.assertEqual(b_brief["decision"]["proposal"]["reason_code"], "scheduled_brief")

        # 3. record_outcome rejected clears pending_proposal and records 7.5x setback + need backoff.
        req_rej = {
            "v": 1,
            "constants_digest": fx["constants_digest"],
            "constants": fx["constants"],
            "workspace_files": {},
            "state": b_brief["state"],
            "signals": None,
            "record_outcome": {
                "family": "brief_nudge",
                "ok": False,
                "rejected_approval": True,
                "now_utc_ms": t0 + 60_000,
            },
        }
        p_rej = invoke(json.dumps(req_rej).encode("utf-8"))
        self.assertEqual(p_rej.returncode, 0)
        b_rej = json.loads(p_rej.stdout.decode("utf-8"))
        self.assertAlmostEqual(b_rej["now"]["feeling"]["mood"], -0.1, places=6)
        self.assertIn("brief_nudge", b_rej["now"]["backed_off_families"])
        self.assertIn("follow_through", b_rej["now"]["backed_off_needs"])
        self.assertFalse(b_rej["now"]["pending_proposal_active"])

        # 4. Non-UTF-8 stdin -> exit 2; NUL control char -> exit 3 (fail closed, no traceback).
        self.assertEqual(invoke(b"\xff\xfe\x00").returncode, 2)
        self.assertEqual(invoke(b'{"v":1}\x00').returncode, 3)

    def test_shared_parity_fixture_full_49_constants_and_all_24_hours(self) -> None:
        doc = self._fixture()
        self.assertEqual(len(doc["constants"]), 49)
        self.assertEqual(tick_step.compute_constants_digest(doc["constants"]), doc["constants_digest"])

        for case in doc["rounding_cases"]:
            got = tick_step._float_to_milli_clamped(case["raw"], case["lo_milli"], case["hi_milli"], 0)
            self.assertEqual(got, case["expected_milli"], case["name"])

        for case in doc["habituation_cases"]:
            self.assertAlmostEqual(tick_step.habituation_relief_for_count(case["recent_count"]), case["expected_relief"], places=9)

        for case in doc["loss_aversion_cases"]:
            st = tick_step.default_state()
            st["feeling"]["mood"] = case["start_mood"]
            st = tick_step.record_outcome(st, case["family"], case["ok"], case["rejected_approval"], 1_766_000_000_000)
            self.assertAlmostEqual(st["feeling"]["mood"], case["expected_mood"], places=9)

        for case in doc["world_state_hash_cases"]:
            self.assertEqual(tick_step.world_state_hash(case["signals"]), case["expected_hash"], case["name"])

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
            st["needs"] = {"maintenance": 0.20, "curiosity": 0.85, "creation": 0.20, "follow_through": 0.20, "quiet": 0.65}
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


    def test_r5_5_sense_workspace_files_counts_and_none_signal_fallback(self):
        # Kills zero-count mutation in sense_workspace_files and verifies None overrides use sensed counts.
        populated = {
            "Wiki/decisions.md": "- [ ] Open: verify release notes\n- [ ] Pending: sync roadmap\n",
            "Wiki/open-threads.md": "- [ ] Awaiting: review checklist\n",
            "Journal/passions.md": "- Local indexing\n- Systems reliability\n",
            "Shared/plans.md": "- [ ] Ship Wave 4 PR 1\n- [ ] Write PR 2 spec\n- [ ] Audit alerts\n",
        }
        sensed = tick_step.sense_workspace_files(populated)
        self.assertEqual(sensed["aging_thread_count"], 3)
        self.assertEqual(sensed["oldest_thread_hours"], 24)
        self.assertEqual(sensed["passion_count"], 2)
        self.assertEqual(sensed["active_plan_count"], 3)

        t0 = 1_766_000_000_000
        req_pop = {
            "v": 1,
            "constants": tick_step.SHARED_CONSTANTS,
            "constants_digest": tick_step.compute_constants_digest(tick_step.SHARED_CONSTANTS),
            "workspace_files": populated,
            "state": None,
            "signals": {
                "now_utc_ms": t0,
                "local_hour": 11,
                "run_all_exit_code": 0,
                "failure_signature": "",
                "aging_thread_count": None,
                "oldest_thread_hours": None,
                "passion_count": None,
                "active_plan_count": None,
                "waiting_room_count": 0,
                "is_brief_pass": False,
                "gpu_idle": True,
            },
        }
        req_empty = dict(req_pop, workspace_files={})
        out_pop = json.loads(tick_step.run_pure_request(req_pop))
        out_empty = json.loads(tick_step.run_pure_request(req_empty))
        self.assertGreater(
            out_pop["state"]["needs"]["follow_through"],
            out_empty["state"]["needs"]["follow_through"],
        )
        self.assertGreater(
            out_pop["state"]["needs"]["creation"],
            out_empty["state"]["needs"]["creation"],
        )
        self.assertNotEqual(
            out_pop["state"]["last_world_state_hash"],
            out_empty["state"]["last_world_state_hash"],
        )


if __name__ == "__main__":
    unittest.main()
