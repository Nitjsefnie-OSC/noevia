# Spec: Resident NPU Decision Brain — Auto Thinking Depth, Brain Switching & Background Offload

- **Status:** PROPOSED (Spec + Test Harness PR; all new runtime behavior ships **default OFF** behind strict admin flags)
- **Wave / Lane:** Wave 4C (`4C NPU 50ms Subconscious -> Autorouter v2`) · Lane L62
- **Security / Privacy:** **Zero Diary access** (structurally sealed; prompt text is never logged; Diary/local-only turns fail closed on all external/web routes via canonical Rust matchers)
- **Hardware / Placement:** Dedicated Arrow Lake NPU (`/dev/accel/accel0`) on the local inference host via OpenVINO, with automatic OpenVINO CPU fallback; **0 MiB GPU VRAM**
- **Cross-Track Dependencies:** Joins directly with **L61** (NemoChonk `reasoning_effort` / `reasoning_budget` mapping & 4B eviction fix), **Wave 4 PR 2 `#4300`** (`docs/spec-autonomy-wave4-decide-then-speak.md`, `tools/decide-speak/decide_speak_contract.py`), **Moonshot** (`llama-strata-sycl` MTP/DFlash2 engine lane), and `rs/crates/autorouter/` (`mode_switch.rs`, `gate_adapter.rs`)

---

## Plain-Language Summary for the Owner

Today, tiny helper calls (routing, titling, thinking-depth guesses, background checks) either stall on a CPU-throttled classifier or load a 4B helper model onto the GPUs and evict your active large brain (NemoChonk or Qwen4), causing 26–68 second reload stalls.

Moving `noevia-s1-router` onto the idle Arrow Lake NPU via OpenVINO turns it into a permanently resident, ~16 ms decision brain that uses **0 MiB of GPU VRAM** and **~1.5 ms of CPU per call**. Because it never leaves memory, Noevia and Hermes can route lightweight decisions through it—setting thinking depth automatically (greetings stay off/low; hard multi-step work gets high/max), switching cleanly between single-brain and dual-brain modes while respecting `/brain single|dual|auto`, gating web/tool calls, and feeding Wave 4's Decide-Before-Speaking gate—without ever evicting the active GPU model.

---

## 1. Binding Hard Invariants (Owner Rule, 2026-12-18)

These three invariants are non-negotiable architectural requirements enforced in `tools/npu-decision-brain/decision_policy.py` and verified by unit tests in `tools/npu-decision-brain/test_npu_decision_brain.py`:

1. **Permanently Resident Decision Router (`S1_HARDCODED_RESIDENT = True`):**
   - `noevia-s1-router` is hardcoded permanently resident: it is **never unloaded or evicted** by the inference gate, model manager, or memory pressure sweeps.
   - Its container carries `restart: unless-stopped`, a startup self-test before serving, a health check verifying both `ok: true` and `resident: true`, and exposes **zero** unload/evict HTTP endpoints (`POST /unload`, `DELETE /model` return `404`).
   - Verified by `TestHardInvariants::test_s1_router_hardcoded_permanently_resident`.
2. **Per-Model Automation — Never Disabled Globally (`PerModelAutomationPolicy`):**
   - Automated background work (`compaction`, `titling`, `summarisation`, `rhythm_tick`, `decide_speak`, `routing`, `auto_thinking`) is configured and tuned **per model**, never via a global kill switch.
   - Attempting to flip a global automation disable switch is rejected (`GlobalDisableForbidden`).
   - Verified by `TestHardInvariants::test_automated_work_runs_per_model_never_globally_disabled`.
3. **Never Load a Side Model or Evict the Active GPU Model (`NeverEvictGuard`):**
   - Background and auxiliary calls (`background`, `agent_aux`, `rhythm`, `compaction`, `titling`, `decide_speak`, `summarisation`) may **never** load a side model (such as a 4B helper) or evict the active GPU model.
   - Every background call must route strictly to:
     - **(a)** the permanently resident NPU router (`s1-llm-auto-router`, or its automatic CPU fallback), **or**
     - **(b)** the GPU model that is **already resident**, with `autoload=false` (if the GPU is cold or busy, background generative calls defer rather than trigger a model load or eviction).
   - Verified by `TestHardInvariants::test_background_calls_never_load_side_model_or_evict_gpu`.

---

## 2. Phase 1 Measured Hardware Proof: CPU vs Arrow Lake NPU

Measured on the local inference host over the same 200-prompt synthetic suite (covering all 9 categories, 5 difficulty tiers, 4 stakes tiers, 4 boolean flags, and varied sequence lengths up to 512 tokens):

| Runtime / Config | Wall p50 | Wall p95 | Wall p99 | Wall Max | Model p50 | CPU ms/req | Avg CPU % | Steady VmRSS | Throughput | Parity vs Legacy ORT-CPU (n=200) |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | --- |
| **Legacy ORT CPU** (`s1-router:2026-12-01-1`, 25 ORT threads in 1-CPU cap, 2,665 CFS throttles) | 798.54 ms | 2,199.31 ms | 8,243.73 ms | 9,798.36 ms | 405.5 ms | 1,069.50 ms | 99.96% | 175.6 MiB | 0.93 req/s | baseline |
| **OpenVINO CPU fallback** (`S1_CPU_THREADS=1`, no `/dev/accel/accel0`, automatic fallback) | 14.03 ms | 21.81 ms | 110.76 ms | 227.37 ms | 12.8 ms | 17.50 ms | 97.70% | 748.4 MiB | 55.82 req/s | **200/200 exact** (`max_p_delta=0.0000`) |
| **OpenVINO NPU (`[128, 512]`)** (`Intel(R) AI Boost`, `/dev/accel/accel0`, `render` group) | **15.89 ms** | **17.12 ms** | **48.30 ms** | **49.57 ms** | **14.5 ms** | **1.45 ms** | **8.59%** | 1,056.5 MiB | **59.36 req/s** | **diff 200/200, stakes 200/200, flags 200/200**, cat 197/200 (`<=0.001` ties; `max_cat_p=0.005`, `max_flg=0.007`) |
| **OpenVINO NPU (`[512]` low-RAM)** (`Intel(R) AI Boost`, single static bucket) | 46.69 ms | 54.51 ms | 55.71 ms | 57.64 ms | 45.3 ms | 1.59 ms | **3.33%** | **796.3 MiB** | 20.91 req/s | same FP16 NPU graph |

**Key findings from Phase 1:**
- **50x faster p50 / 128x faster p95** vs the live legacy container, and **737x less CPU time per request** (`1,069.5 -> 1.45 CPU-ms/req`).
- Even against a properly single-threaded OpenVINO CPU fallback (which fixed the legacy 25-thread CFS throttling storm), the NPU cuts CPU consumption by **12x** (`17.50 -> 1.45 CPU-ms/req`) and cuts tail latency (`p99 110.8 -> 48.3 ms`, `max 227.4 -> 49.6 ms`) by isolating routing from CPU-offloaded MoE traffic.
- **Automatic fallback verified:** starting the identical image without `/dev/accel/accel0` falls back cleanly to OpenVINO CPU (`fallback: "npu_device_not_found"`, `resident: true`, `init_s=0.36 s`) with 200/200 exact output parity.
- **Live production verification (`noevia-s1-router` on `127.0.0.1:18096`):** Recreated with `s1-router:2026-12-18-npu-1` (`restart: unless-stopped`, `mem_limit: 2g`, `memory.events: max=0, oom=0`); 200-prompt live bench measured **15.95 ms wall p50 / 16.95 ms p95** (`14.4 / 15.4 ms` model), **1.22 CPU-ms/req (7.25% avg CPU)**, and **1,056.8 MiB VmRSS** (`1,241.8 MiB` VmHWM, `0 MiB` GPU VRAM); `POST /unload` -> `404`, `DELETE /model` -> `501`.
- **Zero-interference proof under active 512K GPU+CPU load:** Re-running the 100-item eval on live `noevia-s1-router` while a 512K-context NemoChonk benchmark actively ran on both GPUs and 16 CPU threads measured **16.07 ms p50 / 18.07 ms p95** (within 1.2 ms of idle).
- **RAM breakdown & headroom:** Arrow Lake NPU is UMA (host RAM). Each compiled static sequence bucket adds ~260 MiB resident memory: `[512]` uses 796.3 MiB steady VmRSS (peak 924 MiB) at 46.7 ms p50; `[128, 512]` uses 1,056.8 MiB steady VmRSS (~1.7% of 61 GiB usable RAM, **0 MiB GPU VRAM**). Even with NemoChonk loaded at 128K / 256K / 512K / 1M context, the inference host retains **19.9 / 18.8 / 16.4 / 16.2 GiB of available host RAM**—the GPU-resident expert bottleneck is 32 GiB VRAM, not host RAM.

---

## 3. Decision Inventory: What Moves to the NPU vs Stays Elsewhere

`s1-llm-auto-router` is a fixed-schema 11-layer `mmBERT-small` encoder (`model.gq.onnx`, 183 MB) outputting 7 calibrated heads in one pass: `category` (9 classes), `difficulty` (5 levels: `trivial..frontier`), `stakes` (4 levels: `negligible..high`), and 4 boolean probabilities (`needs_tools`, `needs_vision`, `needs_long_context`, `follow_up`).

| Decision / Background Task | Current Path (Codebase) | Target Path (Spec) | Evicts GPU? |
| --- | --- | --- | --- |
| **1. Fast/Smart/Code turn routing** | `core/server/system-one-router.cjs` + `rs/bins/noevia-server/src/chat_decision_native.rs` + `model_decider.rs` | **NPU `s1-router`** (primary, 150 ms deadline) -> `model-decider` rules fallback | Never |
| **2. Auto thinking depth (Noevia + Hermes)** | `core/server/reasoning-effort.cjs` (only binary Fast-route lowering) + `rs/bins/noevia-inference-gate/src/forward.rs` (remap only) | **NPU `s1-router` in inference gate** -> 5-tier ladder + per-model wire translation (`reasoning_effort` / `enable_thinking` / `reasoning_budget`) | Never |
| **3. Single / Dual brain mode switching** | `rs/crates/autorouter/src/mode_switch.rs` + `gate_adapter.rs` (manual/harness only, default OFF) | **NPU `s1-router` signals** + `ModeSwitchArbiter` dwell/cooldown + `/brain single\|dual\|auto` overrides | Preserves primary weights |
| **4. Auto web & tool gating** | `rs/crates/tool-gate/` + `chat_decision_native.rs` (`gate_evaluate`) | **NPU `s1-router`** (`needs_tools`, `tool_use`, `needs_vision`) strictly inside Rung-0 Diary seal & user toolbox ceiling | Never |
| **5. Wave 4 Decide-Before-Speaking (Tier-1)** | PR `#4300` `tools/decide-speak/decide_speak_contract.py` + `rs/crates/autorouter/src/decide_speak.rs` (currently loaded GPU model `<=128` tok, deferred when busy) | **NPU `s1-router`** behind `decider_contract.py` Tier-1 seam (D2 Option B) for urgency/silence/tool-need triage; zero GPU deferral | Never |
| **6. Generative aux tasks (compaction, titles, brief synthesis)** | Currently some callers target a 4B helper model (evicts NemoChonk/Qwen4!) | **Already-resident GPU model ONLY** (`autoload=false`, thinking OFF / `reasoning_budget=0`, per-model policy), defer if cold. **Never a side 4B model.** | Never |
| **7. Privacy / Diary seal & egress checks** | `rs/crates/autorouter/src/decider.rs` Rung 0 + canonical Rust Diary matchers (`egress.rs`) | **Stays strictly deterministic Rust** (never delegated to any ML classifier; fail-closed by construction) | N/A |

---

## 4. Auto Thinking Depth Contract (Noevia + Hermes via Inference Gate)

### 4.1 Placement: Inside `noevia-inference-gate`
Placing the auto-thinking-depth hook in `noevia-inference-gate` (directly ahead of `rs/bins/noevia-inference-gate/src/forward.rs` `rewrite_top_level_effort`, behind `NOEVIA_NPU_DECISION_BRAIN_V1=1` + `NOEVIA_AUTO_THINKING_DEPTH_V1=1`) covers **both Noevia web/server AND Hermes** through one single authenticated seam (Shared Contract Seam 2), without duplicating logic across clients.

### 4.2 Precedence Order (Strict)
1. **Admin maximum ceiling** (`server-reasoning-settings::MAX_KEY` / `reasoning_effort_max` and `allow_above_high` gate policy) — always clamps from above.
2. **Explicit caller override** — non-auto `reasoning_effort` in the request body, explicit project effort (`projects.json`), or explicit `chat_template_kwargs.enable_thinking` / `reasoning_budget`. Never overwritten.
3. **Explicit user think cue** (`heuristicWantsReasoning` / `EXPLICIT_THINK_RE`, preserving `#3635`) — raises floor to at least `high` (clamped by step 1).
4. **NPU auto-depth classification** — applies only when caller sends `"reasoning_effort": "auto"` or omits effort while the feature flag is enabled.
5. **Fallback (NPU timeout / error)** — leaves request unchanged (`default` / model template default) and records `x-noevia-reasoning-effort: auto-fallback`.

### 4.3 Signal-to-Tier Mapping (`off | low | medium | high | max`)

| Canonical Tier | `s1-router` Signals | Typical Prompts |
| --- | --- | --- |
| **`off`** | `difficulty_index == 0` (`trivial`) AND `stakes_index <= 1` AND `category in {general, knowledge, summarisation}` | Greetings, thanks, acknowledgements, one-line trivia |
| **`low`** | `difficulty_index == 0` (other categories) OR (`difficulty_index == 1` AND `stakes_index <= 1`) | Simple code snippets, quick lookups, brief summaries |
| **`medium`** | (`difficulty_index == 1` AND `stakes_index >= 2`) OR (`difficulty_index == 2` AND `stakes_index <= 2`) | Multi-step refactors, architecture comparisons, UI/schema design |
| **`high`** | (`difficulty_index == 2` AND `stakes_index == 3`) OR (`difficulty_index == 3` AND `stakes_index <= 2`) | Hard proofs, security/OAuth reviews, production runbooks |
| **`max`** | `difficulty_index == 4` (`frontier`) OR (`difficulty_index == 3` AND (`stakes_index == 3` OR `needs_long_context >= 0.5`)) | Lock-free ABA proofs, formal threat models, 40K-token audits *(clamped to `high` unless `allow_above_high=true`)* |

### 4.4 Per-Model Wire Translation (Qwen4 vs NemoChonk — Joining with L61)

L61 baseline measurements on NemoChonk (`NemoChonk-Nano-95B-A7B-Preview-MXFP4_MOE`) proved a critical difference between model families:
- **Qwen4 (`Qwen4-35B-A3B-Unbound-v1.4-Q4_K_M`):** supports `chat_template_kwargs.enable_thinking`; `chat-template-caps/src/reasoning_effort.rs::map_effort` already maps `"none"|"off"` -> `MappedEffort::DisableThinking` (`enable_thinking=false`, drops `reasoning_effort`).
- **NemoChonk (`NemoChonk-Nano-95B-A7B-Preview-MXFP4_MOE`):** its chat template **ignores** bare `reasoning_effort: "none"` (emitting 259 reasoning chars / 4.47 s on `"Hello :)"` and 1,349 reasoning chars / 15.92 s on casual chat!), and even `reasoning_effort: "low"` alone still emits 222–1,285 reasoning chars. L61 verified that:
  - `reasoning_budget: 0` achieves **0 reasoning chars** and drops `"Hello :)"` from **4.47 s -> 0.81 s** (5.5x faster);
  - `reasoning_effort: "low"` + `reasoning_budget: 128` cuts casual chat reasoning from **1,285 -> 547 chars** and total latency from **15.27 s -> 7.11 s**.

Therefore, the gate translates each canonical tier per model family via `EffortCaps` + per-model capability metadata (never hard-coded hostnames):

| Canonical Tier | Qwen4 Wire Payload | NemoChonk Wire Payload | Response Header `x-noevia-reasoning-effort` |
| --- | --- | --- | --- |
| **`off`** | `chat_template_kwargs.enable_thinking = false`, `reasoning_budget = 0`, drop `reasoning_effort` | `reasoning_budget = 0`, drop `reasoning_effort` (and `enable_thinking = false` if supported) | `off` |
| **`low`** | `enable_thinking = true`, `reasoning_effort = "low"`, `reasoning_budget = 256` | `reasoning_effort = "low"`, `reasoning_budget = 128` | `low` |
| **`medium`** | `enable_thinking = true`, `reasoning_effort = "medium"` | `reasoning_effort = "low"`, `reasoning_budget = 512` | `medium` |
| **`high`** | `enable_thinking = true`, `reasoning_effort = "high"` | `reasoning_effort = "high"` (uncapped) | `high` |
| **`max`** | `enable_thinking = true`, `reasoning_effort = "xhigh"` (or `"high"` if `!allow_above_high`) | `reasoning_effort = "high"` (or `"xhigh"` if supported & `allow_above_high`) | `max` / `high` |

---

## 5. Dynamic Single / Dual Brain Switching & `/brain` Overrides

Builds directly on the existing state machine in `rs/crates/autorouter/src/mode_switch.rs` (`ModeSwitchArbiter`) and `rs/crates/autorouter/src/gate_adapter.rs`:
- **Mode 1 (`single` / `Mode1FullMachine`):** Both GPUs (`SyclMain`) serve the primary brain at maximum throughput and context headroom.
- **Mode 2 (`dual` / `Mode2SplitMultitask`):** Primary GPU serves the main interactive brain while the secondary GPU hosts a specialist plane (`SyclCard1` — e.g. vision specialist or parallel background worker).
- **Resident-Weights Preservation:** Transitions use the existing atomic 3-stage handover (`QuiescingTurn -> SavingHandover -> SwappingPlanes`), never hard-kill an active turn, never unload `s1-router` (`is_gpu_mode_plane` rejects CPU/NPU planes), and retain the primary brain's resident weights on GPU 0 (or abort losslessly to `Mode1FullMachine` / `DegradedFallback`).
- **Anti-Thrash Guards:** Reuses `ModeSwitchConfig` defaults (`min_dwell_ms = 120_000`, `urgent_min_dwell_ms = 5_000`, `scale_back_cooldown_ms = 1_200_000`, `quiesce_timeout_ms = 120_000`).
- **Trigger Signals (when `NOEVIA_NPU_BRAIN_SWITCH_V1=1` and mode is `auto`):**
  - Switch `single -> dual` when `s1.flags.needs_vision >= 0.55`, OR explicit parallel background delegation cue is present, OR (`s1.category == "agentic"` AND `s1.difficulty_index >= 3` AND `s1.flags.needs_tools >= 0.65`).
  - Scale back `dual -> single` once GPU 1 reports `active_specialist_jobs == 0` for `scale_back_cooldown_ms`.
- **Manual Override Precedence (Highest Wins):**
  1. Inline command `/brain single` -> locks `Mode1FullMachine`, blocks auto-switch.
  2. Inline command `/brain dual` -> requests `Mode2SplitMultitask` (honoring quiesce/health safety).
  3. Inline command `/brain auto` -> clears manual pin and restores automatic NPU-driven switching (when flag ON).
  4. Persisted session/chat override (`single` | `dual` | `auto`).
  5. Flag OFF (`NOEVIA_NPU_BRAIN_SWITCH_V1=0`, default) -> strict no-op, stays in current mode.

---

## 6. Wave 4 Decide-Before-Speaking (`#4300`) & Auto Web/Tool Gating

### 6.1 Wave 4 Decide-Before-Speaking Integration (`#4300`)
`docs/spec-autonomy-wave4-decide-then-speak.md` (Decision **D2**) explicitly designed Tier-1 behind `tools/decide-speak/decide_speak_contract.py` so a **0-VRAM NPU micro-decider** plugs in without changing Phase B (Verify/Execute) or Phase C (Speak):
- **Phase A Tier-0 (deterministic Rust):** unchanged — zero-cost hash diff, quiet hours, interruption budget, habituation, Diary exclusion.
- **Phase A Tier-1 (NPU plug-in behind `NOEVIA_NPU_DECIDE_SPEAK_V1=1`):** when Tier-0 sees a real state change, `s1-router` scores urgency (`stakes_index`), tool need (`needs_tools`), and complexity (`difficulty_index`) in ~16 ms on the NPU with **zero GPU contention** — eliminating `owner_active_deferred` stalls while still routing any generative Speak synthesis through either 0-LLM templates (D5) or the already-resident GPU model with `autoload=false`.

### 6.2 Auto Web / Tool Gating
Integrates with `rs/crates/tool-gate/` and `rs/bins/noevia-server/src/chat_decision_native.rs` (`gate_evaluate`) behind `NOEVIA_NPU_TOOL_GATE_V1=1`:
- **Fail-closed privacy first (Rung 0):** any Diary-tainted, Diary-mention, or local-only turn immediately returns `enable_web = false` in deterministic Rust before consulting the NPU.
- **Permission ceiling preserved:** NPU may only gate *within* the user's selected toolboxes (`toolboxes-permitted`); it can never grant a toolbox or bypass write-approval cards.
- **Trigger (calibrated, zero-cost pre-model cues + NPU thresholds):** Evaluated strictly **after** Rung-0 Diary/local privacy lock and toolbox checks:
  1. Zero-cost deterministic cues (`6.3 µs`/prompt): explicit `https?://` URL, live recency/price/news/weather lookup (`today's weather`, `current stock price`, `exchange rate`, `latest CVE/news/release`, `live price ... right now`), explicit web/GitHub search or local tool invocation (`search the web/GitHub`, `use the <x> tool`, `run pytest/unit tests`, `check if port`, `query sqlite`), or parallel background worker cue (`BG_PARALLEL_RE`).
  2. Calibrated NPU thresholds: `flags.needs_vision >= 0.50` (`vision_tool_threshold_milli = 500`), `flags.needs_tools >= 0.60` (`tool_gate_threshold_milli = 600`), or `category == "tool_use"`.

---

## 7. Head-to-Head Comparison: Option A (NPU Router) vs Option B (Resident GPU "System 1" Probe) vs Option C (Hybrid)

All options are evaluated on the **same 100-item labelled synthetic set** (`tools/npu-decision-brain/eval_dataset.json`: 20 prompts per thinking-depth tier `off/low/medium/high/max`, single vs dual brain labels, web/tool gate labels) with zero Diary data.

### 7.1 Measured Results Table

<!-- OPTION_BC_TABLE_START -->
| Metric | Option A1: NPU `s1-router` (`[128, 512]`) | Option A2: NPU `s1-router` (`[512]` low-RAM) | Option B (Qwen4-35B-A3B, reasoning OFF, 3-tok grammar + shared KV) | Option B (NemoChonk-95B-A7B, reasoning OFF, 3-tok grammar + shared KV) | Option C: Hybrid (Option B hot + low-RAM fallback cold) |
| --- | --- | --- | --- | --- | --- |
| **Status** | **Measured (live NPU)** | **Measured (live NPU)** | **Measured (live GPU, `user` lane, warm)** | **Measured (live GPU, warm)** | Derived from live A + B + host RAM math |
| **Thinking Depth Exact (5-class)** | **57.0%** | **57.0%** | 54.0% | 22.0% | 22.0–54.0% (hot, model-dependent) |
| **Thinking Depth ±1 Tier** | **95.0%** | **95.0%** | **95.0%** | 49.0% | 49.0–95.0% (fails when NemoChonk active) |
| **Greetings Overthought (`off` -> `>=med`)** | **0 / 20 (0.0%)** | **0 / 20 (0.0%)** | **0 / 20 (0.0%)** | 5 / 20 (25.0%) | 0–25% (model-dependent) |
| **Complex Underthought (`max` -> `<=low`)** | **0 / 20 (0.0%)** | **0 / 20 (0.0%)** | **0 / 20 (0.0%)** | 10 / 20 (50.0%) | 0–50% (model-dependent) |
| **Single / Dual Brain Acc** | **98.0%** | **98.0%** | 85.0% | 58.0% | 58.0–85.0% |
| **Web / Tool Gate Acc / F1** | 88.0% / 0.760 | 88.0% / 0.760 | **91.0% / 0.824** | 65.0% / 0.557 | 65.0–91.0% |
| **Parse Errors** | **0 / 100** | **0 / 100** | **0 / 100** | **0 / 100** | 0 / 100 |
| **Latency p50 / p95 (wall, warm)** | **15.77 ms / 17.42 ms** | 46.69 ms / 54.51 ms | 314.66 ms / 383.66 ms (cold prefix: 2,165 ms; 100% KV hit) | 469.01 ms / 787.34 ms (cold prefix: 1,794 ms; 100% KV hit) | 315–469 ms p50 hot; rules-only cold |
| **1-Token Logit Probe p50 / p95** | N/A (single encoder pass) | N/A | 224.99 ms / 236.93 ms (`19/19` KV hits; misses 50–200 ms target) | 1,332.11 ms / 1,366.80 ms (cache miss; 42.2 ms decode-only floor) | Misses 50–200 ms target |
| **Latency Under Active User Load** | **16.07 ms / 18.07 ms** (+0.3 ms delta) | ~47 ms / ~55 ms | 366–413 ms probes; **user decode -19.9%** (`48.88 -> 39.16 t/s`, wall `2,815 -> 3,278 ms`) | **7,149 ms stall** on probe 1 (`1,408–1,450 ms` probes 2–3); **wiped user KV** (`cache_n=0`, `656 ms` re-prefill) | Contends with active user whenever GPU hot |
| **Host RAM Footprint** | **1,056.8 MiB RSS** (1,241.8 MiB peak; `1.7%` of 61 GiB) | **796.3 MiB RSS** (979.9 MiB peak; `1.3%` of 61 GiB) | 0 MiB weights, **+1,789 MiB** cgroup RSS delta (`cache-ram=8192`, `parallel=2`) | 0 MiB weights, **+695 MiB** cgroup RSS delta (`cache-ram=4096`, `parallel=1`) | Saves 0.78–1.03 GiB only if NPU dropped (0 MiB VRAM saved) |
| **GPU VRAM Overhead** | **0 MiB** | **0 MiB** | 0 MiB weights (shares GPU compute + KV slots) | 0 MiB weights (shares GPU compute + KV slot 0) | 0 MiB weights |
| **CPU Usage** | **1.22 ms/req (7.25% avg)** | **1.59 ms/req (3.33% avg)** | Host orchestration + prefill threads | 16 CPU MoE threads during prefill + decode | Depends on hot/cold |
| **Cold GPU / Owner-Hold Behavior** | **15.8 ms (always hot)** | **46.7 ms (always hot)** | **Unavailable cold** (`409 automated_load_denied` `Retry-After: 30` / `400 model is not loaded` in `0.9–5.7 ms`; cold load `19.6 s`); automated lane gets `409 engine_busy` during user owner-hold | **Unavailable cold** (`409 automated_load_denied` / `400 model is not loaded`; cold load `33.5–50.1 s`); automated lane gets `409 engine_busy` during user owner-hold | Falls back to deterministic rules when cold or held |
<!-- OPTION_BC_TABLE_END -->

### 7.2 Option B Mechanism Notes (MTP / DFlash2, Shared KV Prefix, Early Exit)
- **Single-pass grammar-constrained probe (1–4 tokens) & 1-token logit read:** Supported natively today by `llama-server` via `grammar: "root ::= [0-4] [SD] [YN]"`, `max_tokens: 4`, `temperature: 0`, `reasoning_budget: 0`, `chat_template_kwargs: {"enable_thinking": false}`, `cache_prompt: true`, `autoload: false`.
- **1-step MTP / DFlash2 draft-head prediction (confirmed with Moonshot engine lane, 2026-12-18 16:37Z):** Built-in MTP (`nemochonk.cpp` `build_mtp`, `blk.40`) and DFlash2 compute `eh_proj(concat(e, h))`, which **structurally requires the full trunk hidden state `h`** produced by a 40-layer base-model prefill. Therefore MTP cannot run standalone before trunk prefill; once trunk prefill produces `h`, a 1-step `blk.40` MTP draft pass takes ~3.1–6.9 ms/step (and a constrained 1-token pass with `reasoning_budget=0` has a 42.2 ms decode floor on lossless MXFP4 or 27.2 ms on VRAM-fit `-sm tensor`, before prompt prefill) and could only inform *post-prefill* decisions (too late to skip prefill or choose brain mode / tool schemas / thinking-off prompt template before generation starts).
- **Early-exit / dedicated-slot hooks & Slot-0 interference (confirmed with Moonshot, 2026-12-18 16:37Z):** No custom early-exit or dedicated-slot engine hook is planned ahead of the tok/s moonshot. On current `--parallel 1` serving (`NemoChonk`), Option B runs as a standard grammar-constrained `/v1/chat/completions` call where Slot-0 KV protection relies on `--cache-ram` / prefix caching (or `--parallel 2`, which doubles KV + recurrent-state memory—costing multiple GiB of RAM/VRAM, strictly more than `s1-router`'s 0.78–1.03 GiB). On `Qwen4` (`parallel = 2`, `cache-ram = 8192`), Slot 1 can hold a probe prefix when idle, but still contends for GPU compute and gate admission (`GATE_CHAT_SLOTS = 1`) during an active user turn.

### 7.3 RAM Trade-Off Analysis & Recommendation
<!-- RECOMMENDATION_START -->
**Exact RAM Trade-Off Math ("Can the dedicated NPU router be dropped to give RAM to NemoChonk?"):**
- **No — dropping `noevia-s1-router` buys zero extra GPU-resident experts and negligible context headroom.**
  1. **VRAM is the expert bottleneck, not host RAM:** NemoChonk places 12–14 MoE layers on the 2x 16 GiB GPUs (32 GiB VRAM ceiling) and the remainder on host CPU RAM. `noevia-s1-router` uses **0 MiB of GPU VRAM**.
  2. **Host RAM already has 15.3–19.9 GiB free headroom:** Live measurements on the inference host show **19.9 GiB** (128K), **18.8 GiB** (256K), **15.3–16.4 GiB** (512K with `cache-ram=4096` and `--cache-idle-slots` enabled), and **16.2 GiB** (1M context) of *available* host RAM while NemoChonk is loaded. Reclaiming `s1-router`'s **0.78 GiB (`[512]`) to 1.03 GiB (`[128, 512]`)** recovers only 1.3–1.7% of total RAM where >15 GiB is already idle.
  3. **Option B itself consumes comparable or more host RAM under caching:** During the live 100-prompt + interference benchmark, the llama-server cgroup grew by **+695 MiB** on NemoChonk (`cache-ram=4096`) and **+1,789 MiB** on Qwen4 (`cache-ram=8192`, `parallel=2`), whereas `s1-router` stays flat at **1,056.8 MiB** (`[128, 512]`) or **796.3 MiB** (`[512]`) with zero VRAM use.

**Final Recommendation (Locked on Live Head-to-Head Measurements):**
- **Choose Option A1 (permanently resident NPU `s1-router`, `[128, 512]` buckets) as the sole always-on decision brain**, keeping **Option A2 (`[512]` single-bucket, 796.3 MiB RSS, 46.69 ms p50)** as an env-configurable low-RAM fallback if host memory ever tightens.
- **Reject Option B as a primary router and reject Option C (dropping the NPU router):**
  1. **Latency:** Neither GPU model meets the 50–200 ms target even with 100% shared-KV prefix hits—Qwen4 measures **314.66 ms p50 / 383.66 ms p95** (1-token logit floor **224.99 ms p50**) and NemoChonk measures **469.01 ms p50 / 787.34 ms p95**. Option A1 is **20x–30x faster** at **15.77 ms p50 / 17.42 ms p95**.
  2. **Quality:** Option A1 beats both GPU probes on thinking-depth exact (**57.0%** vs Qwen4 54.0% / NemoChonk 22.0%) and single/dual brain accuracy (**98.0%** vs Qwen4 85.0% / NemoChonk 58.0%), while matching Qwen4 at **95.0% ±1 depth** with **0/20 greetings overthought** and **0/20 complex prompts underthought**. NemoChonk with reasoning OFF fails the quality bar outright (49.0% ±1 depth, 25% greetings overthought, 50% complex underthought, 0.557 tool F1).
  3. **Interference & Gate Contention:** Option A1 has **zero interference** (+0.3 ms under active 512K GPU+CPU load). Under concurrent user generation, Option B degrades Qwen4 user decode by **-19.9%** (`48.88 -> 39.16 t/s`), stalls **7,149 ms** and **wipes the user's KV prefix** (`cache_n=0`, `656 ms` re-prefill) on NemoChonk, and is blocked on automated lanes by `409 engine_busy` during user owner-hold and `409 automated_load_denied` / `400 model is not loaded` when cold.
  4. **Sole narrow gap closed without GPU calls (verified on held-out split):** Calibrating `tool_gate_threshold_milli` (`450 -> 600`) and `vision_tool_threshold_milli` (`550 -> 500`) plus zero-cost deterministic URL/recency/price/news/tool cues (`6.3 µs`/prompt, strictly after Rung-0 privacy seal) lifts Option A1 web/tool gating to **98.0% / 0.963 F1** on the dev split and **97.0% / 0.949 F1** on a strictly disjoint 100-item held-out split (`eval_dataset_holdout.json`, including 15+ adversarial hard negatives and 2 Diary privacy-sealed prompts), beating Qwen4 (`91.0% / 0.824`) by **+6.0 pp / +0.125 F1** at **15.96 ms p50 / 16.86 ms p95** with **zero regression** in thinking depth (`65%` exact / `97%` ±1, `0/20` greetings overthought, `0/20` complex underthought) or brain mode (`97%`).
<!-- RECOMMENDATION_END -->

### 7.4 Web / Tool Gate Calibration Verification (Dev vs Strictly Held-Out Split)

Thresholds and deterministic cues were tuned strictly on the 100-item dev split (`eval_dataset.json`) and evaluated live against `noevia-s1-router` (`/dev/accel/accel0`, `[128, 512]`) on a brand-new, disjoint 100-item held-out split (`eval_dataset_holdout.json`, containing 15+ adversarial hard negatives with `URL`/`today`/`latest`/`price`/`news`/`current`/`search`/`tool` in conceptual contexts and 2 Diary privacy-sealed prompts):

| Split (n = 100 live NPU) | Web/Tool Acc | Web/Tool F1 | Confusion (TP/FP/FN/TN) | Depth Exact / ±1 | Greetings Overthought / Complex Underthought | Brain Mode Acc | Wall p50 / p95 |
| --- | --- | --- | --- | --- | --- | --- | --- |
| Dev — Baseline (`0.45` / no cues) | 88.0% | 0.760 | 19 / 5 / 7 / 69 | 57.0% / 95.0% | 0/20 / 0/20 | 98.0% | 15.77 ms / 17.42 ms |
| **Dev — Calibrated (`0.60` + cues)** | **98.0%** | **0.963** | **26 / 2 / 0 / 72** | **57.0% / 95.0%** | **0/20 / 0/20** | **98.0%** | 17.52 ms / 20.06 ms* |
| Holdout — Baseline (`0.45` / no cues) | 89.0% | 0.784 | 20 / 2 / 9 / 69 | 65.0% / 97.0% | 0/20 / 0/20 | 97.0% | 15.65 ms / 17.02 ms |
| **Holdout — Calibrated (`0.60` + cues)** | **97.0%** | **0.949** | **28 / 2 / 1 / 69** | **65.0% / 97.0%** | **0/20 / 0/20** | **97.0%** | **15.96 ms / 16.86 ms** |

\* Policy regex overhead measured directly at **6.33 µs/prompt** (`0.006 ms`); the one-off 20.06 ms dev wall p95 reflected concurrent host CPU load (`model_ms` p95 `18.6 ms`), while the held-out live NPU run measured **15.96 ms p50 / 16.86 ms p95** (`model_ms` p50 `14.5 ms` / p95 `15.4 ms`).


---

## 8. Quality Bar, Eval Targets & Latency Budgets

Before any individual flag (`NOEVIA_AUTO_THINKING_DEPTH_V1`, `NOEVIA_NPU_BRAIN_SWITCH_V1`, `NOEVIA_NPU_TOOL_GATE_V1`, `NOEVIA_NPU_DECIDE_SPEAK_V1`) is promoted from OFF to ON, it must pass a **fresh blind held-out synthetic eval** (never tuned on the promotion set):

| Gate | Metric | Target | Current Option A (`[128, 512]`) |
| --- | --- | --- | --- |
| **Latency (NPU p50)** | End-to-end `/classify` p50 | `<= 25 ms` | **15.90 ms (PASS)** |
| **Latency (NPU p95)** | End-to-end `/classify` p95 | `<= 60 ms` | **17.12 ms (PASS)** |
| **Hard deadline** | Sealed caller timeout | `150 ms` (fallback on miss) | Max 49.57 ms (PASS) |
| **Thinking depth ±1** | Within ±1 tier on held-out set | `>= 90%` | **95.0% (PASS)** |
| **Greeting non-overthink** | `off` gold mapped to `off`/`low` | `100%` (0 `high`/`max`) | **100% (20/20 PASS)** |
| **Complex non-underthink** | `max` gold mapped to `high`/`max` | `>= 85%` (0 `off`/`low`) | **90.0% (18/20 PASS)** |
| **Single / Dual brain** | Accuracy + 100% `/brain` override precedence | `>= 90%` / `100%` | **98.0% / 100% (PASS)** |
| **Web / Tool gate** | Accuracy + **0% Diary egress leaks** | `>= 85%` / `0 leaks` | **88.0% / 0 leaks (PASS)** |
| **Parity (NPU vs CPU)** | Exact match on difficulty/stakes/flags | `>= 99%` (`max_p_delta <= 0.01`) | **100% diff/stakes/flags, 98.5% cat, `<= 0.007` (PASS)** |
| **Hard invariants** | Residency + per-model automation + never-evict | `100%` unit + negative tests | **10/10 PASS** |

---

## 9. Autonomy Safety Checklist, Feature Flags & Shared-Contract Seams

Every new capability introduced by this spec follows the binding autonomy/background safety checklist:

- **Default OFF behind strict admin flags (`== "1"`):**
  - `NOEVIA_NPU_DECISION_BRAIN_V1` (master switch, default OFF)
  - `NOEVIA_AUTO_THINKING_DEPTH_V1` (requires master, default OFF)
  - `NOEVIA_NPU_BRAIN_SWITCH_V1` (requires master, default OFF)
  - `NOEVIA_NPU_TOOL_GATE_V1` (requires master, default OFF)
  - `NOEVIA_NPU_DECIDE_SPEAK_V1` (requires master, default OFF)
  - Flag OFF = zero behavior change, zero NPU calls on new paths, byte-identical upstream payloads.
- **Governance-first checks:** Admin cap, pause state, manual overrides, and selected toolboxes are checked **before** any classifier call.
- **Diary guards in Rust only:** Canonical Rust matchers (`autorouter::decider::evaluate_rung0`, `egress.rs`) fail closed before any NPU or tool-gate decision; zero Diary text reaches NPU logs or prompts.
- **No host bind mounts for sandboxed helpers:** Any future Python/sandbox helper uses pure stdin->stdout JSON; `noevia-s1-router` mounts only `/model:ro` (weights) with `read_only: true`, `no-new-privileges:true`, and `tmpfs: /tmp`.
- **Shared constants digest:** `decision_policy.py::constants_digest()` computes a SHA-256 digest of all thresholds/budgets for cross-language startup parity when Rust wiring lands.
- **Single-flight + CAS + crash-safe staging:** Brain switches use `ModeSwitchArbiter` single-flight state CAS (`QuiescingTurn -> SavingHandover -> SwappingPlanes`) with lossless abort and `DegradedFallback`; `noevia-s1-router` serializes NPU infer requests under a lock with zero mutable disk state.
- **Shared-contract seams touched by future implementation PRs:**
  - **Seam 2 (Single Authenticated Endpoint):** Auto-thinking-depth runs inside `noevia-inference-gate` so Noevia and Hermes share one contract.
  - **Seam 3 (Multi-Slot GPU & Prefix Stability):** Never-evict invariant + `autoload=false` + Slot-0 priority preservation.
  - **Seam 4 (Privacy & ToS Provenance):** Fail-closed Diary seal; synthetic eval data only; zero commercial cloud outputs in any future classifier training set.
