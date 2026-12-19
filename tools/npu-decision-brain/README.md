# NPU Decision Brain — Policy Reference, Invariant Tests & Eval Harness

Accompanies [`docs/spec-npu-decision-brain.md`](../../docs/spec-npu-decision-brain.md).

## Contents

- `decision_policy.py` — Pure stdlib Python 3 reference implementation of the NPU Decision Brain policy contract:
  - Hardcoded residency guard (`S1_HARDCODED_RESIDENT`, `guard_s1_lifecycle`)
  - Per-model automation policy with forbidden global disable (`PerModelAutomationPolicy`)
  - Never-evict background dispatch guard (`guard_background_dispatch`)
  - Strict default-OFF admin feature flags (`FeatureFlags`)
  - Auto-thinking-depth tier mapping & Qwen4/NemoChonk wire translation
  - Single/dual brain switcher & `/brain single|dual|auto` override precedence
  - Auto web/tool gating under fail-closed Rung-0 Diary/privacy lock
- `eval_dataset.json` — 100-item synthetic labelled eval set (20 prompts per thinking-depth tier `off/low/medium/high/max`, plus `brain_mode` and `web_tool_gate` ground truth). Zero personal or Diary data.
- `test_npu_decision_brain.py` — Offline `unittest` suite covering all hard invariants, default-OFF behavior, override precedence, Qwen4 vs NemoChonk translation, Diary privacy lock, and dataset integrity.
- `eval_harness.py` — Live head-to-head evaluator for Option A (`--mode npu`) and Option B (`--mode gpu-probe`).

## Running Offline Tests

```bash
python3 -m unittest discover -s tools/npu-decision-brain -v
```

## Running Live Option A vs Option B Benchmarks

```bash
# Option A (local NPU s1-router)
python3 tools/npu-decision-brain/eval_harness.py --mode npu --url http://127.0.0.1:18096

# Option B (resident GPU model with reasoning OFF, grammar-constrained 3-token probe)
python3 tools/npu-decision-brain/eval_harness.py --mode gpu-probe \
  --url http://127.0.0.1:18000 --model <resident-model-id>
```
