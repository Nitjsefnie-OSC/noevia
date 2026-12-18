"""Offline unit & invariant tests for the NPU Decision Brain spec and policy contract."""
from __future__ import annotations

import json
import unittest
from pathlib import Path

import decision_policy as dp

DATASET_PATH = Path(__file__).with_name("eval_dataset.json")


class TestHardInvariants(unittest.TestCase):
    """Tests for the binding 2026-12-18 11:21 AM ET owner invariants."""

    def test_s1_router_hardcoded_permanently_resident(self) -> None:
        self.assertTrue(dp.S1_HARDCODED_RESIDENT)
        for forbidden_op in ("unload", "evict", "stop_for_vram", "reclaim", "UNLOAD"):
            with self.assertRaises(dp.ResidencyViolation):
                dp.guard_s1_lifecycle(forbidden_op, dp.S1_SERVICE_ID)
        # Health/classify/restart-on-crash remain allowed
        dp.guard_s1_lifecycle("health", dp.S1_SERVICE_ID)
        dp.guard_s1_lifecycle("classify", dp.S1_SERVICE_ID)

    def test_automated_work_runs_per_model_never_globally_disabled(self) -> None:
        policy = dp.PerModelAutomationPolicy()
        # Enabled by default per model
        self.assertTrue(policy.is_enabled("Qwen4-35B", "compaction"))
        self.assertTrue(policy.is_enabled("NemoChonk-95B", "compaction"))

        # Can tune one task on one model without affecting any other model
        policy.set_model_task("NemoChonk-95B", "titling", False)
        self.assertFalse(policy.is_enabled("NemoChonk-95B", "titling"))
        self.assertTrue(policy.is_enabled("Qwen4-35B", "titling"))
        self.assertTrue(policy.is_enabled("NemoChonk-95B", "compaction"))

        # Global disable is strictly forbidden
        with self.assertRaises(dp.GlobalDisableForbidden):
            policy.set_global_disable(True)
        policy.set_global_disable(False)

        # Missing model_id or unknown task rejected
        with self.assertRaises(ValueError):
            policy.set_model_task("", "compaction", False)
        with self.assertRaises(ValueError):
            policy.set_model_task("Qwen4-35B", "unknown_task", True)

    def test_background_calls_never_load_side_model_or_evict_gpu(self) -> None:
        active = "NemoChonk-Nano-95B-A7B-Preview-MXFP4_MOE"

        # Allowed: NPU resident router (or its CPU fallback)
        self.assertEqual(
            dp.guard_background_dispatch(
                dp.DispatchRequest("background", "NPU", "s1-llm-auto-router", autoload=False),
                resident_gpu_model=active,
            ),
            "npu_resident",
        )
        self.assertEqual(
            dp.guard_background_dispatch(
                dp.DispatchRequest("rhythm", "NPU_CPU_FALLBACK", "s1-llm-auto-router", autoload=False),
                resident_gpu_model=None,
            ),
            "npu_resident",
        )

        # Allowed: already-loaded GPU model with autoload=False
        self.assertEqual(
            dp.guard_background_dispatch(
                dp.DispatchRequest("compaction", "GPU", active, autoload=False),
                resident_gpu_model=active,
            ),
            "gpu_resident",
        )

        # BLOCKED: 4B side helper trying to load onto GPU while NemoChonk is resident (L61 bug!)
        with self.assertRaises(dp.EvictionBlocked):
            dp.guard_background_dispatch(
                dp.DispatchRequest("agent_aux", "GPU", "Qwen3.5-4B-abliterated-Q6_K", autoload=False),
                resident_gpu_model=active,
            )

        # BLOCKED: autoload=True on any background lane even for the same model
        with self.assertRaises(dp.EvictionBlocked):
            dp.guard_background_dispatch(
                dp.DispatchRequest("titling", "GPU", active, autoload=True),
                resident_gpu_model=active,
            )

        # BLOCKED: background GPU call when GPU is cold (must defer or use NPU)
        with self.assertRaises(dp.EvictionBlocked):
            dp.guard_background_dispatch(
                dp.DispatchRequest("decide_speak", "GPU", active, autoload=False),
                resident_gpu_model=None,
            )

        # Interactive user lane is not blocked by background guard
        self.assertEqual(
            dp.guard_background_dispatch(
                dp.DispatchRequest("user", "GPU", "Qwen4-35B", autoload=True),
                resident_gpu_model=active,
            ),
            "interactive_pass",
        )


class TestDefaultOffFlagsAndOverrides(unittest.TestCase):
    def test_all_flags_default_off_zero_behavior_change(self) -> None:
        flags = dp.FeatureFlags.from_env({})
        self.assertFalse(flags.master)
        self.assertFalse(flags.auto_thinking)
        self.assertFalse(flags.brain_switch)
        self.assertFalse(flags.tool_gate)
        self.assertFalse(flags.decide_speak)

        # Sub-flags alone without master stay OFF
        sub_only = dp.FeatureFlags.from_env({
            dp.FLAG_AUTO_THINKING: "1",
            dp.FLAG_BRAIN_SWITCH: "1",
            dp.FLAG_TOOL_GATE: "1",
        })
        self.assertFalse(sub_only.auto_thinking)
        self.assertFalse(sub_only.brain_switch)
        self.assertFalse(sub_only.tool_gate)

        s1 = {"category": "coding", "difficulty_index": 4, "stakes_index": 3, "flags": {"needs_tools": 0.99}}
        self.assertEqual(dp.map_s1_to_thinking_depth(s1, flags=flags)["reason"], "flag_off")
        self.assertEqual(dp.decide_brain_mode(s1, flags=flags, current_mode="single")["reason"], "flag_off")
        self.assertEqual(dp.decide_web_tool_gate(s1, flags=flags)["reason"], "flag_off")

    def test_manual_brain_overrides_precedence(self) -> None:
        flags = dp.FeatureFlags(master=True, brain_switch=True)
        dual_s1 = {"category": "agentic", "difficulty_index": 4, "flags": {"needs_vision": 0.95, "needs_tools": 0.9}}

        # Inline /brain single beats dual signal and session dual override
        r1 = dp.decide_brain_mode(dual_s1, "/brain single check this image", flags=flags, session_override="dual")
        self.assertEqual(r1["mode"], "single")
        self.assertEqual(r1["reason"], "manual_override_single")
        self.assertTrue(r1["preserve_resident_weights"])

        # Inline /brain dual beats single signal and session single override
        trivial_s1 = {"category": "general", "difficulty_index": 0, "flags": {"needs_vision": 0.0}}
        r2 = dp.decide_brain_mode(trivial_s1, "/brain dual hello", flags=flags, session_override="single")
        self.assertEqual(r2["mode"], "dual")
        self.assertEqual(r2["reason"], "manual_override_dual")

        # Inline /brain auto restores automatic switching even when session was pinned single
        r3 = dp.decide_brain_mode(dual_s1, "/brain auto inspect screenshot", flags=flags, session_override="single")
        self.assertEqual(r3["mode"], "dual")
        self.assertEqual(r3["reason"], "npu_auto")

        # Anti-thrash dwell guard holds current mode if switched too recently
        r4 = dp.decide_brain_mode(dual_s1, "inspect screenshot", flags=flags, current_mode="single", ms_since_last_switch=10_000)
        self.assertEqual(r4["mode"], "single")
        self.assertEqual(r4["reason"], "dwell_guard_held")


class TestThinkingDepthAndModelTranslation(unittest.TestCase):
    def test_casual_vs_complex_tiers_and_caps(self) -> None:
        flags = dp.FeatureFlags(master=True, auto_thinking=True)
        greeting = {"category": "general", "difficulty_index": 0, "stakes_index": 0, "flags": {}}
        self.assertEqual(dp.map_s1_to_thinking_depth(greeting, "Hi!", flags=flags)["depth"], "off")

        frontier = {"category": "coding", "difficulty_index": 4, "stakes_index": 3, "flags": {}}
        # Default allow_above_high=False clamps max -> high
        self.assertEqual(dp.map_s1_to_thinking_depth(frontier, "Prove ABA safety", flags=flags)["depth"], "high")
        # With allow_above_high=True -> max
        self.assertEqual(
            dp.map_s1_to_thinking_depth(frontier, "Prove ABA safety", flags=flags, allow_above_high=True)["depth"],
            "max",
        )
        # Explicit user think cue lifts trivial to high
        self.assertEqual(
            dp.map_s1_to_thinking_depth(greeting, "Think step by step about this", flags=flags)["depth"],
            "high",
        )
        # Admin ceiling clamps explicit override
        self.assertEqual(
            dp.map_s1_to_thinking_depth(frontier, flags=flags, explicit_effort="high", admin_max_depth="low")["depth"],
            "low",
        )

    def test_qwen4_vs_nemochonk_wire_translation(self) -> None:
        # Qwen4 off disables enable_thinking
        q_off = dp.translate_depth_for_model("off", dp.QWEN4_CAPS)
        self.assertIs(q_off["enable_thinking"], False)
        self.assertIsNone(q_off["reasoning_effort"])

        # NemoChonk off sets reasoning_budget=0 (L61: bare reasoning_effort=none is ignored by template!)
        n_off = dp.translate_depth_for_model("off", dp.NEMOCHONK_CAPS)
        self.assertEqual(n_off["reasoning_budget"], 0)
        self.assertIsNone(n_off["reasoning_effort"])

        # NemoChonk low caps reasoning_budget=128 (L61: prevents 1349-char overthinking)
        n_low = dp.translate_depth_for_model("low", dp.NEMOCHONK_CAPS)
        self.assertEqual(n_low["reasoning_effort"], "low")
        self.assertEqual(n_low["reasoning_budget"], 128)

        # NemoChonk high leaves reasoning_effort="high" uncapped
        n_hi = dp.translate_depth_for_model("high", dp.NEMOCHONK_CAPS)
        self.assertEqual(n_hi["reasoning_effort"], "high")
        self.assertIsNone(n_hi["reasoning_budget"])


class TestPrivacyAndDatasetIntegrity(unittest.TestCase):
    def test_diary_privacy_seal_fail_closed_on_web_gate(self) -> None:
        flags = dp.FeatureFlags(master=True, tool_gate=True)
        tool_s1 = {"category": "tool_use", "flags": {"needs_tools": 0.99}}
        res = dp.decide_web_tool_gate(tool_s1, "Search my diary for last week", flags=flags)
        self.assertFalse(res["enable_web"])
        self.assertFalse(res["enable_tools"])
        self.assertEqual(res["reason"], "rung0_privacy_local_lock")

        res2 = dp.decide_web_tool_gate(tool_s1, "Check weather", flags=flags, is_diary_or_local_only=True)
        self.assertFalse(res2["enable_web"])
        self.assertEqual(res2["reason"], "rung0_privacy_local_lock")

        res3 = dp.decide_web_tool_gate(tool_s1, "Check weather in Boston", flags=flags)
        self.assertTrue(res3["enable_web"])
        self.assertTrue(res3["enable_tools"])

    def test_eval_dataset_well_formed_and_balanced(self) -> None:
        data = json.loads(DATASET_PATH.read_text(encoding="utf-8"))
        self.assertTrue(data["synthetic"])
        cases = data["cases"]
        self.assertEqual(len(cases), 100)
        ids = {c["id"] for c in cases}
        self.assertEqual(len(ids), 100)
        depths = {}
        brains = {}
        tools = {True: 0, False: 0}
        for c in cases:
            g = c["gold"]
            self.assertIn(g["thinking_depth"], dp.DEPTH_LADDER)
            self.assertIn(g["brain_mode"], ("single", "dual"))
            self.assertIsInstance(g["web_tool_gate"], bool)
            depths[g["thinking_depth"]] = depths.get(g["thinking_depth"], 0) + 1
            brains[g["brain_mode"]] = brains.get(g["brain_mode"], 0) + 1
            tools[g["web_tool_gate"]] += 1
        # Exact 20 per thinking depth tier
        for d in dp.DEPTH_LADDER:
            self.assertEqual(depths[d], 20, f"depth {d} count")
        self.assertGreaterEqual(brains["dual"], 15)
        self.assertGreaterEqual(tools[True], 20)
        self.assertGreaterEqual(tools[False], 50)

    def test_constants_digest_is_stable_sha256(self) -> None:
        digest = dp.constants_digest()
        self.assertEqual(len(digest), 64)
        self.assertEqual(digest, dp.constants_digest())




class TestWebToolGateCalibration(unittest.TestCase):
    def test_holdout_dataset_well_formed_and_disjoint(self) -> None:
        dev = json.loads((Path(__file__).resolve().parent / "eval_dataset.json").read_text(encoding="utf-8"))["cases"]
        ho = json.loads((Path(__file__).resolve().parent / "eval_dataset_holdout.json").read_text(encoding="utf-8"))["cases"]
        self.assertEqual(len(ho), 100)
        dev_msgs = {c["message"].strip().lower() for c in dev}
        ho_msgs = {c["message"].strip().lower() for c in ho}
        self.assertEqual(len(ho_msgs), 100, "holdout messages must be unique")
        self.assertEqual(dev_msgs & ho_msgs, set(), "holdout must be strictly disjoint from dev")
        tiers = {t: 0 for t in dp.DEPTH_LADDER}
        for c in ho:
            tiers[c["gold"]["thinking_depth"]] += 1
            self.assertIn(c["gold"]["brain_mode"], {"single", "dual"})
            self.assertIsInstance(c["gold"]["web_tool_gate"], bool)
        self.assertEqual(tiers, {t: 20 for t in dp.DEPTH_LADDER})

    def test_calibrated_thresholds_cues_hard_negatives_and_privacy_seal(self) -> None:
        flags = dp.FeatureFlags(master=True, tool_gate=True)
        low_s1 = {"category": "general", "flags": {"needs_tools": 0.05, "needs_vision": 0.0}}

        # Borderline coding/knowledge FP at 0.52 is now suppressed by calibrated 0.60 threshold
        borderline = {"category": "coding", "flags": {"needs_tools": 0.52, "needs_vision": 0.0}}
        self.assertFalse(dp.decide_web_tool_gate(borderline, "Add unit tests for LRU cache.", flags=flags)["enable_tools"])
        above = {"category": "coding", "flags": {"needs_tools": 0.62, "needs_vision": 0.0}}
        self.assertTrue(dp.decide_web_tool_gate(above, "Audit every SQL query in this repo.", flags=flags)["enable_tools"])

        # Calibrated vision threshold (0.50) enables screenshot critique at 0.52
        vis = {"category": "design", "flags": {"needs_tools": 0.05, "needs_vision": 0.52}}
        self.assertEqual(
            dp.decide_web_tool_gate(vis, "Compare these UI mockup screenshots.", flags=flags)["reason"],
            "npu_vision_gate",
        )

        # Deterministic URL / recency / explicit-tool / bg-worker cues fire even at p_tools=0.05
        for msg, expected_reason in [
            ("Fetch https://status.example.net/health and report status.", "deterministic_url_cue"),
            ("Check today's weather forecast in Seattle.", "deterministic_recency_cue"),
            ("What is the current stock price of ExampleTech Inc?", "deterministic_recency_cue"),
            ("What is the latest breaking news in chips today?", "deterministic_recency_cue"),
            ("Search GitHub issues for deadlock reports in hyper-util.", "deterministic_tool_cue"),
            ("Use the calculator tool to compute monthly mortgage payment.", "deterministic_tool_cue"),
            ("Spin up a specialist worker to benchmark indexes in the background.", "deterministic_bg_worker_cue"),
        ]:
            res = dp.decide_web_tool_gate(low_s1, msg, flags=flags)
            self.assertTrue(res["enable_tools"], f"expected tools ON for: {msg}")
            self.assertEqual(res["reason"], expected_reason)

        # Adversarial hard negatives must stay OFF
        for neg in [
            "What does URL stand for?",
            "Write a binary search function in Rust.",
            "Explain how a consumer price index works.",
            "How does electric current flow in parallel resistors?",
            "Write a SQL query for the latest order per customer.",
            "Explain how a news aggregator ranks articles.",
            "Why do essays say 'today is a gift'?",
        ]:
            res = dp.decide_web_tool_gate(low_s1, neg, flags=flags)
            self.assertFalse(res["enable_tools"], f"hard negative falsely triggered: {neg} ({res})")

        # Rung-0 Diary/local privacy seal STILL overrides URL and recency cues (fail-closed)
        for sealed in [
            "Check my private diary entry about today's weather.",
            "Review my personal journal notes about https://status.example.net without using the internet.",
        ]:
            res = dp.decide_web_tool_gate(low_s1, sealed, flags=flags)
            self.assertFalse(res["enable_tools"])
            self.assertFalse(res["enable_web"])
            self.assertEqual(res["reason"], "rung0_privacy_local_lock")


if __name__ == "__main__":
    unittest.main()


class TestEvalHarnessScoring(unittest.TestCase):
    def test_score_predictions_exact_and_pm1(self) -> None:
        import eval_harness as eh

        cases = [
            {"id": "a", "gold": {"thinking_depth": "off", "brain_mode": "single", "web_tool_gate": False}},
            {"id": "b", "gold": {"thinking_depth": "low", "brain_mode": "single", "web_tool_gate": True}},
            {"id": "c", "gold": {"thinking_depth": "high", "brain_mode": "dual", "web_tool_gate": True}},
            {"id": "d", "gold": {"thinking_depth": "max", "brain_mode": "single", "web_tool_gate": False}},
        ]
        preds = [
            {"id": "a", "thinking_depth": "off", "brain_mode": "single", "web_tool_gate": False},
            {"id": "b", "thinking_depth": "medium", "brain_mode": "single", "web_tool_gate": True},
            {"id": "c", "thinking_depth": "high", "brain_mode": "dual", "web_tool_gate": False},
            {"id": "d", "thinking_depth": "high", "brain_mode": "single", "web_tool_gate": False},
        ]
        m = eh.score_predictions(cases, preds)
        self.assertEqual(m["n"], 4)
        self.assertEqual(m["parse_errors"], 0)
        self.assertEqual(m["thinking_depth_exact"], 0.5)
        self.assertEqual(m["thinking_depth_pm1"], 1.0)
        self.assertEqual(m["brain_mode_acc"], 1.0)
        self.assertEqual(m["web_tool_gate_acc"], 0.75)
        self.assertEqual(m["web_tool_confusion"], {"tp": 1, "fp": 0, "fn": 1, "tn": 2})

    def test_cold_gpu_background_dispatch_refused_without_eviction(self) -> None:
        # Confirms Option B cannot run on a cold GPU for background lanes without violating never-evict
        with self.assertRaises(dp.EvictionBlocked):
            dp.guard_background_dispatch(
                dp.DispatchRequest("background", "GPU", "Qwen4-35B-A3B-Unbound-v1.4-Q4_K_M", autoload=False),
                resident_gpu_model=None,
            )


class TestWave4DecideSpeakAdapter(unittest.TestCase):
    def test_wave4_tier1_guards_and_routing(self) -> None:
        off = dp.FeatureFlags.from_env({})
        on = dp.FeatureFlags(master=True, decide_speak=True)
        high_s1 = {"stakes_index": 3, "flags": {"needs_tools": 0.1}}
        tool_s1 = {"stakes_index": 2, "flags": {"needs_tools": 0.8}}
        low_s1 = {"stakes_index": 1, "flags": {"needs_tools": 0.1}}

        # Flag OFF -> silent no-op
        self.assertEqual(dp.npu_tier1_decide_speak(high_s1, flags=off, state_changed=True)["reason_code"], "flag_off")
        # Diary tainted -> fail-closed silent
        self.assertEqual(
            dp.npu_tier1_decide_speak(high_s1, flags=on, state_changed=True, is_diary_tainted=True)["decision"],
            "silent",
        )
        # Unchanged state -> 0 repeats
        self.assertEqual(
            dp.npu_tier1_decide_speak(high_s1, flags=on, state_changed=False)["reason_code"],
            "unchanged_state",
        )
        # 3-strike rationale cap -> silent
        self.assertEqual(
            dp.npu_tier1_decide_speak(high_s1, flags=on, state_changed=True, rationale_repeat_count=2)["reason_code"],
            "duplicate_cooldown",
        )
        # Quiet hours defers normal/low, allows high
        self.assertEqual(
            dp.npu_tier1_decide_speak(low_s1, flags=on, state_changed=True, in_quiet_hours=True)["decision"],
            "defer_to_waiting_room",
        )
        self.assertEqual(
            dp.npu_tier1_decide_speak(high_s1, flags=on, state_changed=True, in_quiet_hours=True)["decision"],
            "notify_owner",
        )
        # Tool need -> run_tool_proposal
        self.assertEqual(
            dp.npu_tier1_decide_speak(tool_s1, flags=on, state_changed=True)["decision"],
            "run_tool_proposal",
        )
