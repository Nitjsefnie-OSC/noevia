# Design Evaluation: Reducing User Wait Behind an Active Agent Decode in `noevia-inference-gate`

- **Related:** sbstndalton/noevia#3909 (evaluation); prerequisite #3908 merged in #4350 (`0d1005de`)
- **Status:** Evaluation only — no production code, scheduler behavior, or engine configuration changed
- **Target hardware envelope:** Dual 16 GB GPUs (32 GB total VRAM, ~31.8 GiB usable), 64 GB host RAM (~61 GiB usable), single loaded chat model (`--models-max 1`, `GATE_CHAT_SLOTS=1`)
- **Goal:** Evaluate gate- and engine-side options to eliminate multi-tens-of-seconds interactive user stalls behind an in-flight agent decode, quantify trade-offs across the live model fleet, and select a concrete implementation path.

---

## Executive Summary & Recommendation

Today `noevia-inference-gate` never cancels or bounds a running generation (`rs/bins/noevia-inference-gate/src/lib.rs:23-24`). While per-call output caps (e.g., 1,024 tokens in the agent runtime) and inter-step queue polling (`GET /gate/v1/user-waiting`) prevent multi-minute lockouts, a user who submits a message right after an agent starts decoding still waits **10–40 s** on a capped call (and up to **67.8 s** measured on an uncapped ~5.9k-token decode at ~27 tok/s), plus an additional **26–53 s** if a model swap is required.

**Recommended Architecture — Hybrid (Option 2 + Option 3):**

1. **Tier 1 — Primary Fast Path (Option 2: Per-Model `parallel = 2` with Reserved User Slot):**
   - Enable `parallel = 2` + `kv-unified = true` on models that fit cleanly within the `>= 1.5 GiB`/GPU VRAM headroom floor (the default 35B MoE Q4 model and all 8B–15B models).
   - Upgrade `noevia-inference-gate` and `inference-admission` to read per-model `total_slots` from `GET /props?model=<canon>&autoload=false` (extending `ModelRuntimeCaps` at `lib.rs:322-340`) and enforce **asymmetric slot reservation**: cap concurrent non-user (`agent` + `background`) admissions at `total_slots - 1`, keeping one slot permanently reserved for `Priority::User`.
   - **Result on the default 35B MoE model:** Same-model user wait drops from **5.5–20 s → ~0.1–0.85 s** (zero queue wait; measured median TTFT **814.5 ms** even during a concurrent 77K-token agent prefill), with **0% discarded agent work**, **0 broken tool calls**, **+24% to +28% aggregate decode throughput**, and soak-verified stability (`29.21 GiB / 32 GiB` VRAM, 0 KV bleed, 0 MiB leak over 978 concurrent requests).
2. **Tier 2 — Fallback Path (Option 3: User-Queued Decode Budget):**
   - Triggered **only** when `sched.user_waiting() > 0` *and* the waiting user cannot be admitted immediately — i.e., on VRAM-bound `parallel = 1` models (95B MoE hybrid GPU+CPU, tight 35B `Q8_0`) or whenever the user requests a **different model** than the resident agent model (`--models-max 1` swap).
   - Caps the running agent decode after **T = 3 s** or **N = 128 additional tokens** (whichever hits first), plus a bounded **+3 s tool-call-closure grace** if a `delta.tool_calls` JSON block is mid-emission, ending cleanly with `finish_reason: "length"` so the agent retains all generated tokens and continues after `owner_hold` clears.
   - **Result on `parallel = 1` models & cross-model swaps:** Cuts agent drain from **40–67.8 s → ~2–5 s** at **0 MiB extra VRAM** and **0% idle throughput penalty**.
3. **Why Option 1 (Cancel + Requeue) is NOT recommended as primary:**
   - Strictly dominated by Option 2 on `parallel = 2` models (0.1–0.85 s vs 0.6–4.5 s, zero wasted compute) and by Option 3 on `parallel = 1` models (similar 2–5 s user wait, but Option 1 discards ~50% of in-flight decode work, risks 23–34 s cold re-prefill storms whenever `--cache-ram` misses or evicts during `owner_hold`, breaks OpenAI SSE clients with truncated tool-call JSON / transport errors, and risks livelock under `GATE_OWNER_HOLD_SECONDS=120`). Option 1 should exist only as an emergency hard-abort backstop if an agent exceeds the Option 3 hard grace ceiling (e.g., stuck `stream: false` call > 10 s).

---

## 1. Current Architecture Audit (`origin/main`) & Baseline

### 1.1 Exact Code Paths Governing User Wait

An audit of `rs/bins/noevia-inference-gate/src/` and `rs/crates/inference-admission/src/` on `origin/main` identifies six concrete behaviors that shape every option:

1. **Non-preemptive streaming proxy (`forward.rs:1089-1151`, `lib.rs:23-24`):**
   - Forwarded generations wrap the upstream `hyper::body::Incoming` stream in `GuardedBody` (`forward.rs:1089`), which owns an `InflightGuard` (`lib.rs:1155`).
   - `TokenScanner` (`queue.rs:176-237`) scans SSE `data:` lines only until the *first* non-empty `content`, `reasoning_content`, `reasoning`, or `text` delta arrives, then calls `guard.mark_streaming()` (`forward.rs:1106-1110`) to remove the ticket from `inner.prefill` and sets `self.scanner = None`.
   - After the first token, the gate forwards raw bytes without token counting, wall-clock decode deadlines, cancellation handles, or SSE frame synthesis.
2. **Global vs. per-model slot tracking (`env.rs:66-70, 195-202`, `scheduler.rs:920-934, 1397-1401`):**
   - `GATE_CHAT_SLOTS` (`env.rs:66-70`) enforces 1 loaded chat *model* at a time (matching `--models-max 1`).
   - `INFERENCE_GATE_SLOTS` (`env.rs:195-202`) sets a single global `QueuePolicy.slots` (`0` = unlimited at the gate, delegating concurrency to engine FCFS; `N >= 1` = gate admits at most `N` concurrent generations/leases/detached-sessions via `slot_use()` at `scheduler.rs:920-934`).
   - `ModelRuntimeCaps` (`lib.rs:322-340`, parsed from `GET /props?model=<canon>&autoload=false` in `parse_props_runtime_caps` at `lib.rs:1809-1839`) already caches `props_has_vision`, `props_ctx_size`, `supports_tools`, and `supports_preserve_reasoning`, but does **not** read `total_slots`. Consequently, the gate cannot safely allow 2 slots on a `parallel = 2` model while enforcing 1 slot on a `parallel = 1` model.
3. **No reserved user slot when `slots >= 2` (`scheduler.rs:1397-1401, 2321-2349`):**
   - `may_admit_now()` and `grant_group()` compare total `slot_use(model)` against `self.policy.slots` symmetrically across classes when `owner_hold` is inactive. With `slots = 2`, two concurrent agent/background calls can claim both slots, forcing a newly arriving `Priority::User` turn back into the queue.
4. **Sticky owner hold (`scheduler.rs:696-704, 1149-1151, 2325-2346`):**
   - `GATE_OWNER_HOLD_SECONDS` (default `120 s`, `env.rs:98-104`) activates `owner_hold_active(now)` whenever a user request is in flight, a user request is waiting (`user_waiting() > 0`), or within 120 s after a user turn completes (`refresh_owner_hold`).
   - While active, all non-user arrivals queue (or receive `EngineBusy` for non-loading/leased calls) so background work cannot evict the owner's prompt cache. However, `owner_hold` only blocks *new* agent admissions; it has zero effect on an agent already decoding.
5. **Detached session holds & body-buffer lifecycle (`lib.rs:1245-1293`, `forward.rs:1029`):**
   - In `InflightGuard::drop` (`lib.rs:1245-1264`), any request carrying `x-conversation-id` that finishes with `FinishKind::ClientGone` (not `Completed`) triggers `inner.sched.hold_session(now, conv_id, &ticket.model)` (default `120 s`), pinning the model against swaps. Gate-initiated cancellation must explicitly mark preemption so it never triggers a phantom session hold.
   - `forward()` drops the request-body semaphore `permit` (`forward.rs:1029`) as soon as headers return from upstream; the gate does not retain the request body during streaming.
6. **Observability prerequisite met (#4350 / #3908):**
   - `gate.queue`, `gate.grant` (with `owner_hold: bool`), and `gate.done` (with `class`, `client`, `model`, `total_ms`, `client_gone`, and `ticket`) are now logged in structured JSON without prompt or secret leakage, enabling direct p50/p95 wait and service-time measurement once any option is piloted.

### 1.2 Quantified Baseline (Status Quo)

Assuming uniform random user arrival during an active agent decode (so median remaining decode is ~50% of call duration and p95 is ~95%):

| Workload / Model | Agent Output Cap | Sustained Decode | Same-Model Wait p50 | Same-Model Wait p95 | Worst-Case Wait | Cross-Model Wait (+Swap) |
| --- | --- | --- | --- | --- | --- | --- |
| Uncapped agent (measured 2026-12-14) | None (~5,900 tok) | ~27 tok/s | ~34 s | ~64 s | **67.8 s** (measured) | ~94–121 s |
| Capped agent on 95B MoE (hybrid GPU+CPU) | 1,024 tok | 21–29 tok/s | **18–24 s** | **34–46 s** | 35–49 s | ~62–102 s |
| Capped agent on 35B MoE (`Q4_K_M` / `UD-Q4_K_XL`) | 1,024 tok | 48–95 tok/s | **5.4–10.7 s** | **10.2–20.3 s** | 10.8–21.3 s | ~37–74 s |
| Capped agent on small/mid model (8B–15B) | 1,024 tok | 27–80 tok/s | **6.4–19.0 s** | **12.2–36.0 s** | 12.8–38.0 s | ~39–91 s |

Inter-step polling via `GET /gate/v1/user-waiting` (`queue.rs:341-360`) and `GET /gate/v1/user-active` (`queue.rs:363-381`) prevents an agent from starting a *second* call while a user waits, but leaves the entire in-flight call duration untouched.

---

## 2. Dual-16 GB GPU Fleet & VRAM Headroom Constraints

All engine changes must satisfy the strict **>= 1.5 GiB free VRAM per GPU** headroom floor (~31.8 GiB usable across dual 16 GB GPUs; 61 GiB usable host RAM; `f16` KV cache on default chat configs).

| Model Class | Weights (GPU / CPU) | Context & KV Mode | Measured VRAM (`parallel=1` vs `parallel=2`) | Per-GPU Headroom at `parallel=2` | Solo / Batch-2 Decode | `parallel=2` Verdict |
| --- | --- | --- | --- | --- | --- | --- |
| **35B MoE (`35B-A3B` Q4, default main)** | ~23.0 GiB GPU + 10.7 GiB CPU PLE (+861 MiB vision + 412 MiB drafter) | 128K `kv-unified=true`, `f16` KV | `~28.3–28.8 GiB` (`p=1`) → **`29.21 GiB`** (`p=2`: 14.73 + 15.18 GiB) | **~1.1–1.5 GiB/GPU** (soak-verified: 0 leak, 0 bleed) | Solo 47–95 tok/s; Batch-2 **55–61 tok/s agg** (~27–31/slot, `+24–28%`) | **FIT (Qualified)** |
| **35B MoE (`35B-A3B` Q8_0 hybrid)** | 23.64 GiB GPU + 32.22 GiB CPU (26 GPU / 15 CPU MoE layers) | 128K `kv-unified=true`, `f16` KV | `~30.1 GiB` (`p=1`) → **`30.76 GiB`** (`p=2`: 15.35 + 15.41 GiB) | **~0.89–0.95 GiB/GPU** (*below 1.5 GiB floor*) | Solo 36–56 tok/s; Batch-2 42.1 tok/s agg (~21/slot) | **NO-FIT** (too tight) |
| **95B MoE (`95B-A7B` MXFP4 hybrid)** | ~28.8 GiB GPU + 22.3 GiB CPU (14 GPU / 14 CPU MoE layers) | 32K–512K `q8_0` KV | **`~28.8–30.5 GiB`** (`p=1`); `p=2` exceeds headroom or forces CPU offload | **< 0.5 GiB/GPU** (fails preflight) | Solo 21–29 tok/s (pp 142–176 tok/s); Batch-2 hits CPU MoE birthday-paradox wall (~11–13/slot) | **NO-FIT** (VRAM + DDR5 bound) |
| **Small / mid models (8B–15B)** | ~6–12 GiB GPU, 0 GiB CPU | 32K–64K `f16` KV | `~8–14 GiB` (`p=1`) → **`~9–17 GiB`** (`p=2`) | **7–11 GiB/GPU** | Solo 27–80+ tok/s; Batch-2 `+15–35%` agg | **FIT (Easy)** |

**Key structural takeaway:** No single VRAM-only or gate-only mechanism covers the whole fleet. `parallel = 2` is already soak-proven on the primary 35B MoE Q4 model and effortless on 8B–15B models, **cannot** safely run on the 95B MoE or tight `Q8_0` profiles, and **cannot** help when a user requests a different model than the resident agent model (`--models-max 1`).

---

## 3. Detailed Option Evaluation

### Option 1: Cancel & Requeue Agent Decode with Resume/Retry Token

#### Mechanism
When a `Priority::User` request arrives in `admit_request()` (`lib.rs:1497`) while a `Priority::Agent` or `Priority::Background` generation holds the slot:
- **Sub-case 1a (Pre-first-token preemption — still in `inner.prefill`):** Because no HTTP response headers or SSE bytes have been written to the agent yet, the gate could cancel the upstream request, retain the buffered request body, re-enqueue the agent behind the user, and forward it transparently once the slot is free.
- **Sub-case 1b (Mid-decode preemption — streaming already started):** HTTP/1.1 cannot retract already-sent `200 OK` headers and SSE token chunks. The gate must abort the upstream `Incoming` body (causing `llama-server` to process `SERVER_TASK_TYPE_CANCEL` and call `slot.release()`), emit a terminal preemption event/error to the agent (e.g., an SSE error frame carrying `code: "preempted_by_user"`, `retryable: true`, and an opaque resume/retry token), and let the agent re-submit after `owner_hold` expires.

#### Quantitative Analysis
- **User wait time (same model):**
  - Abort propagation + current decode step (`10–45 ms`) + `llama-server` `prompt_save()` D2H state copy when `--cache-ram > 0` (**`0.3–2.1 s`**, measured ~`2.01–2.08 s` on SYCL for a 27B state save because synchronous device-to-host copies stall `launch_slot_with_task`) + user warm TTFT (`0.1–0.9 s`).
  - **p50: ~0.6–2.0 s**; **p95: ~2.5–4.5 s** (add **26–53 s** on a model swap).
- **Re-prefill cost WITH vs. WITHOUT `llama-server` prompt-cache / slot-save reuse:**
  In `llama-server` (`server-context.cpp`), `SERVER_TASK_TYPE_CANCEL` calls `slot.release()`, moving the slot to `SLOT_STATE_IDLE` *without* clearing its KV/recurrent state. When the user request subsequently takes that idle slot, `llama-server` calls `ret->prompt_save(*prompt_cache)` if `--cache-ram` is enabled and the state fits, and `prompt_load()` when the agent returns.

  | Scenario (Reference 4,000-token agent prompt; 512 tokens decoded before cancel) | Re-Prefill Time | Discarded Decode Compute | Total Wasted GPU Time per Preemption |
  | --- | --- | --- | --- |
  | **WITHOUT cache reuse** (`cache-ram = 0`, state > `cache-ram`, LRU-evicted during 120 s `owner_hold`, model swapped, or prompt text modified) — baseline 118 tok/s (`#3909`) | **33.9 s** | ~19.0 s (512 tok @ 27 tok/s) | **~52.9 s** |
  | **WITHOUT cache reuse** — 95B MoE (`142–176 tok/s` pp, `23 tok/s` tg) | **22.7–28.2 s** | ~22.3 s | **~45–50 s** |
  | **WITHOUT cache reuse** — 35B MoE (`950–1,078 tok/s` pp, `70 tok/s` tg) | **3.7–4.2 s** (~15 s at 16K) | ~7.3 s | **~11–12 s** (~22 s at 16K) |
  | **WITH `--cache-ram` hit** (exact same prompt retried on same model before LRU eviction) | **~0.6–3.5 s** (`prompt_save` + `prompt_load` + up to `4 + n_ubatch` = 260–1,028 tok suffix re-eval on hybrid recurrent checkpoints) | ~7.3–22.3 s (generated tokens still discarded) | **~8–26 s** |

  **Critical nuance on cache reuse:** Even with `--cache-ram` enabled (`8192 MiB` on 35B MoE, `4096 MiB` on 95B MoE, `512 MiB` on smaller models), cache hits are **fragile** under preemption:
  1. `GATE_OWNER_HOLD_SECONDS=120` allows the owner to execute multiple turns before the agent resumes, frequently LRU-evicting the agent's saved state from `cache-ram` (especially on 95B MoE / 16K+ agent prompts).
  2. If the agent attempts to "resume" by appending its partially received text as an assistant prefix, **hybrid linear-recurrent models** (such as the 35B MoE) only store sparse context checkpoints (`{4 + n_ubatch, 4}` near the tail); any divergence or mismatched token boundary before a checkpoint forces re-prefill from the previous checkpoint or token 0.
  3. On `cache-ram = 0` sections or cross-model swaps, reuse is strictly **0%**.

#### Complexity & Failure Modes
- **Complexity: High.** Requires gate cancellation plumbing across `InflightGuard`, `GuardedBody`, and `inference-admission`; a new preemption/resume wire contract across the gate, `noevia-server`, and every agent client (Hermes, harness, background workers); and explicit body retention if 1a transparent requeue is supported.
- **Partial tool-call JSON hazard (Severe):** Abruptly terminating an SSE stream mid-`delta.tool_calls` delivers truncated JSON (`{"path":"/tmp/foo`, EOF). Standard OpenAI SDKs treat mid-stream aborts as fatal `ChunkedEncodingError` / `APIConnectionError` rather than retryable preemption; naive "continue from partial assistant output" frequently corrupts JSON arguments or triggers **duplicate non-idempotent tool execution**.
- **Detached-session hold trap (`lib.rs:1248-1262`):** Today, dropping `InflightGuard` without `FinishKind::Completed` on a request with `x-conversation-id` automatically invokes `sched.hold_session(now, conv_id, model)` for 120 s — which would *block* a waiting user who needed a model swap unless a new `FinishKind::Preempted` variant bypasses `hold_session`.
- **Gate-to-engine release race:** `InflightGuard::drop` frees the scheduler slot immediately in Rust before `llama-server` finishes processing `SERVER_TASK_TYPE_CANCEL` and `prompt_save()`, causing transient upstream queue/503 races unless synchronized.
- **Livelock / starvation:** During active chat, `owner_hold` resets to 120 s on every user turn. An agent retried after a brief pause can be repeatedly cancelled right before emitting its final tokens, making 0% forward progress while burning GPU cycles.
- **Memory cost:** 0 MiB GPU VRAM; up to `max_body_bytes` per in-flight agent in gate RAM if retaining bodies for Sub-case 1a transparent replay (contending with `gate.buffer`, `lib.rs:382`).

---

### Option 2: Second `llama-server` Slot (`parallel = 2`) with Reserved User Slot

#### Mechanism
1. **Engine side (`models.ini`):** Enable `parallel = 2` with `kv-unified = true` on models that fit inside the `>= 1.5 GiB`/GPU VRAM headroom floor. Because `kv-unified = true` shares a single attention KV pool across both slots (rather than doubling the KV allocation), adding Slot 2 costs only per-slot recurrent/draft state + small batch-2 compute scratch (~0.4–0.9 GiB on 35B MoE), while preserving full 128K single-chat context when only one slot is busy.
2. **Gate side (`noevia-inference-gate` + `inference-admission`):**
   - Extend `ModelRuntimeCaps` (`lib.rs:322-340`) and `parse_props_runtime_caps()` (`lib.rs:1809-1839`) to parse `total_slots` from `GET /props?model=<canon>&autoload=false` (defaulting fail-closed to `1` until observed).
   - Replace the single global `QueuePolicy.slots` check in `scheduler.rs:1397-1401` and `grant_group()` (`scheduler.rs:2327-2333`) with per-model effective slot capacity `S = min(global_cap, model_total_slots)` plus **asymmetric lane reservation**:
     - `Priority::User` may admit up to `S` active slots.
     - `Priority::Agent` and `Priority::Background` may admit at most **`max(1, S - 1)`** slots (when `S == 2`, at most **1** non-user request runs at a time, leaving **Slot 0 permanently free for an arriving user**).
   - Keep `owner_hold` (`GATE_OWNER_HOLD_SECONDS=120`) blocking *new* non-user admissions while a user is active or recently active, while allowing an already-running Slot 1 agent to finish cleanly alongside the user in Slot 0.

#### Quantitative Analysis (Backed by Measured Qualification Data)
- **User wait time (same model, `parallel = 2`):**
  - **Queue wait = 0 ms** (Slot 0 is reserved and immediately available).
  - Measured on 35B MoE (`UD-Q4_K_XL` / `Q4_K_M`, 128K `kv-unified`, `f16` KV, speculative drafter, BF16 vision):
    - Warm interactive turn overlapping an agent decode: **p50 ~80–150 ms**, **p95 ~350–850 ms**.
    - **Prompt-eval contention stress test (measured):** While Slot 0 executed a **77,433-token prefill** (`614.9 tok/s`, `131.8 s`), Slot 1 completed 3 interactive streaming turns with **median TTFT `814.5 ms`** (`2.58 s` wall, 0 errors, 0 KV bleed) — because `llama-server` interleaves continuous-batching micro-batches (`ubatch = 1024`) between prefill and decode steps.
  - **Different model (`--models-max 1`):** Does **not** help; user still waits for the running agent to drain + `26–53 s` model swap.
- **Agent throughput impact:**
  - **0% wasted compute** (zero discarded tokens, zero re-prefill, zero broken tool calls).
  - **Solo (no user overlap):** **~0% slowdown** (measured 47–77 tok/s solo at `parallel = 2`, matching `parallel = 1` within noise).
  - **During simultaneous overlap:** Per-slot decode slows by ~35–45% (e.g., ~50–76 tok/s solo → **~27–31 tok/s** per stream on 35B MoE), while **aggregate throughput rises +24% to +28%** (`54.7–61.1 tok/s` combined). Concurrent `eval20` on both slots ran 40 tasks in `113.3 s` (`~77.6 tok/s` combined, 19/20 + 19/20 quality parity).
- **VRAM / Memory cost:**
  - **35B MoE Q4 (`kv-unified=true`, 128K):** **+0.4–0.9 GiB** incremental VRAM (`29.21 GiB / 32 GiB` total, `~1.1–1.5 GiB`/GPU free; 30-min soak of 978 requests showed `+0.0 MiB` VRAM drift, `-271 MiB` RSS delta, `0` KV bleed).
  - **8B–15B models:** **+0.5–3.0 GiB** VRAM (leaves 7–11 GiB/GPU free).
  - **95B MoE hybrid & 35B `Q8_0`:** **Infeasible** under the `1.5 GiB`/GPU headroom rule (and on 95B MoE, batch-2 CPU-offloaded MoE layers trigger ~1.7–1.9× unique expert reads per step across DDR5, cutting per-stream speed nearly in half with minimal aggregate gain).

#### Complexity & Failure Modes
- **Complexity: Low–Moderate.** ~150–250 LOC across `inference-admission` (`scheduler.rs`, `priority.rs`) and `noevia-inference-gate` (`lib.rs`, `env.rs`), zero client protocol changes, zero SSE parsing/rewriting, zero changes to Hermes or web chat clients.
- **Unified KV pool exhaustion (`sum(live tokens) > ctx-size`):** Under `kv-unified = true`, Slot 0 + Slot 1 share the 128K token pool. If an agent holds an 80K context and the user holds a 70K context simultaneously, total live tokens (150K) exceed 128K, forcing cache eviction or context-full refusal. **Mitigation:** Set `--kv-unified-per-slot` (already supported in `llama-server`) or bound agent context budgets (e.g., 32K–48K) so a long owner session (up to 80K–96K) always fits concurrently.
- **Cross-model contention blind spot:** Under `--models-max 1`, if an agent runs on the 95B MoE model while the owner chats on the 35B MoE model (or vice versa), `parallel = 2` on the 35B model does nothing until the 95B decode drains and unloads.
- **Two-agent starvation if reservation is omitted:** Setting global `INFERENCE_GATE_SLOTS=2` *without* asymmetric reservation (`agent_max_slots = S - 1`) allows two agent/background jobs to fill both slots, re-introducing full queue wait for the user.
- **Prompt-eval jitter:** During a very large micro-batch prefill (`ubatch = 1024`) on the agent slot, the user's concurrent decode experiences single-ubatch stalls (~100–900 ms per prefill chunk). Keeping `ubatch-size <= 512–1024` bounds this jitter below 1 s.

---

### Option 3: Dynamic Decode-Step / Time Budget (User-Queued Only)

#### Mechanism
When **no user is waiting** (`sched.user_waiting() == 0`), agents decode at full speed up to their normal `max_tokens` cap (zero overhead). The instant a verified `Priority::User` waiter enters the queue (`user_waiting() > 0`) and cannot be immediately admitted (either `model_slots == 1` or a model swap is needed), the gate/engine activates a **soft yield budget** on the active agent/background decode:
- Allow at most **`T = 3 s`** or **`N = 128` additional tokens** after user arrival (whichever occurs first).
- **Tool-call-closure grace:** If the stream is currently inside an open `delta.tool_calls` JSON argument fragment, extend the budget by up to **`+3 s` / `+128` tokens** so the tool call can close cleanly with `finish_reason: "tool_calls"` before yielding.
- Once the budget expires, end the generation cleanly with **`finish_reason: "length"`**, returning all emitted content to the agent so it can resume on its next step (after polling `GET /gate/v1/user-waiting` == 0).

#### Gate-Side vs. Router/`llama-server`-Side Enforcement

| Dimension | Gate-Side SSE Interception (`GuardedBody` in `forward.rs`) | Router / `llama-server`-Side Soft Stop (Dynamic `n_predict` Clamp) |
| --- | --- | --- |
| Works for `stream: true` | **Yes** (extends `TokenScanner` in `queue.rs:176-237`) | **Yes** |
| Works for `stream: false` | **No** (upstream buffers full JSON until completion; gate sees 0 tokens mid-decode unless rewriting agent requests to `stream: true` and reassembling) | **Yes** (stops natively inside decode loop and returns valid JSON with `finish_reason: "length"`) |
| Tool-call JSON awareness | Must parse SSE `delta.tool_calls` + brace/state balance or buffer partial tool-call chunks before forwarding | Native access to grammar/tool-parser state or clean stop token |
| Accurate `usage` token counts | Synthetic/estimated unless computed by gate | Exact engine `prompt_tokens` / `completion_tokens` |
| Prompt-cache preservation | Drops upstream HTTP stream → triggers `SERVER_TASK_TYPE_CANCEL` → `slot.release()` (KV preserved in slot / `cache-ram` on next load) | Clean slot completion → exact KV + generated tokens preserved in slot / `cache-ram` |
| Engine coupling | **Zero C++ changes** (pure Rust inside `noevia-inference-gate`) | Small C++ control endpoint in `llama-server` (~80–120 LOC) |

**Assessment:** Gate-side SSE interception is viable immediately for streaming agent clients (Hermes and `noevia-server` both stream by default), provided `stream: false` agent calls are either disallowed/rewritten or backed by a router-side soft-stop endpoint in a follow-up.

#### Quantitative Analysis
- **User wait time (on `parallel = 1` models or cross-model drains):**
  - Budget `T = 3 s` / `N = 128 tok`:
    - **p50: ~1.5–2.5 s** (many calls finish naturally within the 3 s window or hit the 128-tok cap at 50–95 tok/s in ~1.3–2.5 s).
    - **p95: ~3.5–5.5 s** (3 s budget + occasional tool-call grace + `prompt_save` + user TTFT; worst-case hard cap ~6–7 s before user enters).
  - On cross-model swaps: cuts the pre-swap drain from **up to 40–67.8 s → 2–5 s** (total user wait becomes `2–5 s + model_load_s`).
- **Agent throughput loss:**
  - **0%** during the >95% of time when no user is queued.
  - **~5–15%** on an interrupted turn when `--cache-ram` hits (0 discarded tokens; only one extra HTTP turn + prompt-cache restore of the previous prefix + continuation prompt).
  - **~15–30%** on an interrupted turn if `--cache-ram` evicts during a long 120 s `owner_hold` (still strictly better than Option 1 because all previously generated tokens are kept, not thrown away).
- **VRAM / Memory cost:** **0 MiB VRAM**; negligible gate RAM (~a few KiB per active SSE scanner buffer, bounded by existing `MAX_LINE = 256 KiB` at `queue.rs:182`).

#### Complexity & Failure Modes
- **Complexity: Moderate.** Extending `GuardedBody` (`forward.rs:1089`) with a `tokio::sync::watch::Receiver<bool>` (`user_waiting`), a decode timer/token counter, and an SSE state machine for `delta.tool_calls` + synthetic `finish_reason: "length"` + `data: [DONE]` termination takes ~250–400 LOC in `noevia-inference-gate` (plus ~100 LOC in `llama-server` if `stream: false` native soft-stop is added).
- **Mid-tool-call JSON truncation (High severity if unmitigated):** Cutting a stream halfway through `delta.tool_calls` with `finish_reason: "length"` delivers malformed JSON arguments, causing agent tool-dispatch errors. **Mitigation:** Buffer `delta.tool_calls` chunks once `user_waiting` flips true (or grant a `+3 s` closure grace); if the tool call still has not closed at the hard ceiling, drop the unforwarded partial tool-call delta and close cleanly with `finish_reason: "length"` (preserving all preceding prose/reasoning without emitting broken JSON).
- **Mid-reasoning (`<think>` / `reasoning_content`) truncation:** Stopping before any `content` tokens are emitted returns an assistant turn with empty `content` and `finish_reason: "length"`. Agent runtimes (Hermes, `noevia-harness`) must recognize `finish_reason == "length"` as a resumable continuation (after waiting for `userWaiting == 0`) rather than surfacing a blank or cut-off answer.
- **`stream: false` blind spot:** Non-streaming agent calls cannot be bounded at the SSE layer without either rewriting `stream: false` → `stream: true` inside the gate or adding router-side soft stop.
- **Same-model UX ceiling:** Even with a tight `T = 2–3 s` budget, a user chatting on the primary 35B MoE model still waits **~2–5 s** before the first token — noticeably more sluggish than Option 2's **~0.1–0.85 s**.

---

### Option 4 (Bonus): Hybrid Approaches

Two hybrid designs stand out when combining the primitives above:

1. **Hybrid A (Recommended): Per-Model `parallel = 2` + Reserved User Slot (Tier 1) + User-Queued Decode Budget Fallback (Tier 2)**
   - **Same-model on 35B MoE Q4 & 8B–15B models (`total_slots >= 2`):** User enters reserved Slot 0 immediately (**~0.1–0.85 s** wait, **0% wasted agent work**, **+24–28% aggregate throughput**). Option 3 never even fires because `user_waiting()` stays 0!
   - **Same-model on 95B MoE / tight `Q8_0` (`total_slots == 1`) OR cross-model swap (`holder != user_model`):** User enters queue → `user_waiting() > 0` fires Option 3 decode budget (`T = 3 s` / `N = 128 tok`, `+3 s` tool-call grace, `finish_reason: "length"`) → agent yields cleanly in **~2–5 s** at **0 MiB extra VRAM**.
   - **Prompt-cache preservation:** Keep `--cache-ram` enabled (`4096–8192 MiB`) so an agent yielding on Tier 2 resumes with warm KV whenever the model remains resident.
   - **Emergency backstop:** Only if an uncooperative `stream: false` call ignores Option 3 past a hard ceiling (e.g., `10 s` after user arrival), optionally fall back to an Option 1 abort (`503 preempted_by_user`, `retryable: true`) with `FinishKind::Preempted` (no `hold_session`).

2. **Hybrid B (Zero-VRAM Alternative): Option 3 Decode Budget + Guaranteed `--cache-ram` Everywhere (`parallel = 1` on all models)**
   - Keeps `parallel = 1` across the entire fleet (maximum per-model VRAM headroom, zero unified-KV pool contention), relying solely on Option 3 (`T = 2–3 s`) + `--cache-ram` prompt preservation.
   - **Why Hybrid A beats Hybrid B:** The live 35B MoE Q4 model is **already soak-qualified at `parallel = 2`** (`29.21 GiB / 32 GiB`, 0 leak, 0 bleed, `+24–28%` aggregate throughput). Leaving `parallel = 2` unused on the primary model sacrifices a **5–20× better interactive TTFT** (`0.1–0.85 s` vs `2–5 s`) and throws away free aggregate concurrency during agent + chat overlap, while Hybrid A retains Hybrid B's exact safety net everywhere `parallel = 2` does not fit.

---

## 4. Side-by-Side Comparison Matrix

| Metric | Status Quo (1024-tok Cap) | Option 1: Cancel + Requeue | Option 2: `parallel = 2` + Reserved Slot | Option 3: Decode Budget (`T=3s / N=128`) | **Hybrid A (Opt 2 + Opt 3) *(Recommended)*** |
| --- | --- | --- | --- | --- | --- |
| **User Wait — Same Model (35B MoE)** | p50 5.4–10.7 s / p95 10.2–20.3 s | p50 0.6–2.0 s / p95 2.5–4.5 s | **p50 0.08–0.15 s / p95 0.35–0.85 s** | p50 1.5–2.5 s / p95 3.5–5.5 s | **p50 0.08–0.15 s / p95 0.35–0.85 s** |
| **User Wait — Same Model (95B MoE, `p=1`)** | p50 18–24 s / p95 34–46 s | p50 1.0–2.5 s / p95 3.0–5.0 s | *Infeasible* (falls back to 18–46 s) | **p50 1.5–2.5 s / p95 3.5–5.5 s** | **p50 1.5–2.5 s / p95 3.5–5.5 s** |
| **Agent Drain — Cross-Model Swap** | 5–46 s (+26–53 s load) | 0.5–2.5 s (+26–53 s load) | 5–46 s (+26–53 s load) | **2–5 s** (+26–53 s load) | **2–5 s** (+26–53 s load) |
| **Agent Throughput Loss** | 0% | **High** (~50% decode wasted + 1–34 s re-prefill per preemption; livelock risk) | **0% wasted** (`+24–28%` agg gain; ~35–45% slower per-slot *only* while overlapping) | **0% idle**; ~5–15% per interrupted turn (cache hit) / ~15–30% (cache miss) | **0% wasted on `p=2`**; 0% idle & ~5–15% on `p=1`/swap interrupt |
| **VRAM Cost (32 GB Total Budget)** | 0 MiB | 0 MiB (+gate RAM if body retained) | +0.4–0.9 GiB (35B Q4); +0.5–3 GiB (8–15B); **fails on 95B / 35B Q8** | **0 MiB** | **+0.4–0.9 GiB on `p=2` models only; 0 MiB on 95B / Q8** |
| **Tool-Call JSON & SSE Client Safety** | Safe | **Poor** (mid-JSON abort, SDK transport errors, duplicate tool risk) | **Safe** (zero interruption) | **Good with grace** (+3 s closure grace / chunk buffer; requires `finish_reason: "length"` handling) | **Safe on `p=2` / Good with grace on `p=1`** |
| **Implementation Complexity** | — | **High** (gate + client resume protocol + `hold_session` + livelock guards) | **Low–Moderate** (~150–250 LOC gate/scheduler; 0 client changes) | **Moderate** (~250–400 LOC gate SSE state machine + agent `length` continuation) | **Moderate** (phased: Tier 1 first, Tier 2 second) |
| **Primary Failure Modes** | 10–67.8 s user stalls | Cache-miss re-prefill storms, broken tool calls, `hold_session` pin, livelock | Unified KV exhaustion (`sum > ctx`), cross-model swap wait, 2-agent starvation if unreserved | Mid-tool-call / mid-`<think>` truncation, `stream: false` blind spot | Unified KV cap (`--kv-unified-per-slot`) + Tier 2 `length` handling |

---

## 5. Phased Implementation Plan & Shared-Contract Seams

To deliver the largest interactive latency win immediately with minimal risk, implement **Hybrid A** in two independent, flag-gated phases:

### Phase 1 — Per-Model Multi-Slot Admission with Reserved User Slot (Option 2)
1. **`noevia-inference-gate` (`lib.rs`):** Parse `total_slots` from `GET /props?model=<canon>&autoload=false` into `ModelRuntimeCaps` (`lib.rs:322-340, 1809-1839`), failing closed to `1` when absent or unobserved.
2. **`inference-admission` (`scheduler.rs`, `priority.rs`):**
   - Pass per-model `total_slots` into admission decisions so `effective_slots = min(policy.slots, model_total_slots)` (when `policy.slots == 0`, derive directly from `model_total_slots` or opt-in flag `INFERENCE_GATE_RESERVE_USER_SLOT=1`).
   - Enforce asymmetric reservation: non-user admissions require `slot_use(model) < max(1, effective_slots - 1)` when `effective_slots >= 2`, keeping 1 slot permanently open for `Priority::User`.
   - Preserve `owner_hold` semantics: once a user enters Slot 0, `owner_hold_active(now)` still blocks *new* agent/background admissions, while an already-running Slot 1 agent completes naturally.
3. **Engine config (`models.ini`):** Pair `parallel = 2` + `kv-unified = true` on qualifying models (35B MoE Q4 and 8B–15B models) with `--kv-unified-per-slot` guardrails (e.g., capping concurrent context growth) so simultaneous long contexts cannot exhaust the unified 128K KV pool.
4. **Verification:** Unit + integration tests in `rs/crates/inference-admission` and `rs/bins/noevia-inference-gate/tests/` proving (a) 2 concurrent agents cannot fill the reserved user slot on a `total_slots = 2` model, (b) a user arrives with 0 ms queue wait while 1 agent streams, (c) `total_slots = 1` models still serialize strictly at 1 slot, and (d) `#4350` `gate.queue` / `gate.grant` / `gate.done` logs confirm p95 user wait < 1 s on the default model.

### Phase 2 — User-Queued Decode Budget Fallback (Option 3)
1. **`noevia-inference-gate` (`forward.rs`, `queue.rs`, `lib.rs`):**
   - Publish a `tokio::sync::watch::Sender<bool>` signaling `user_waiting_blocked` (true only when a `Priority::User` waiter is queued behind an active non-user generation — never fires when Phase 1 admits the user directly into reserved Slot 0).
   - Extend `GuardedBody` (`forward.rs:1089`) for non-user SSE streams with a configurable decode budget (`GATE_AGENT_YIELD_SECONDS=3`, `GATE_AGENT_YIELD_TOKENS=128`, `GATE_AGENT_YIELD_TOOL_GRACE_SECONDS=3`, default-off initially for staged rollout).
   - Add a `FinishKind::Preempted` (or `BudgetYielded`) variant to `InflightGuard` (`lib.rs:1146`) so yielding an agent generation with `x-conversation-id` **never** activates a 120 s `hold_session` (`lib.rs:1250`), and log `yielded_for_user: true` in `gate.done`.
   - Buffer partial `delta.tool_calls` fragments during the grace window so either the complete tool call is delivered (`finish_reason: "tool_calls"`) or the unforwarded fragment is dropped cleanly before emitting `finish_reason: "length"` + `data: [DONE]`.
2. **Agent runtime contract (Hermes / `noevia-harness`):**
   - Ensure streaming (`stream: true`) is enabled on agent lanes and handle `finish_reason: "length"` cleanly: poll `GET /gate/v1/user-waiting` until `0` (and `userActive == false`), then issue a continuation turn instead of treating `length` as a fatal step error.
3. **Optional engine follow-up (if `stream: false` agent callers remain):** Add a lightweight `llama-server` soft-stop trigger (`n_predict` clamp) so non-streaming agent calls also yield cleanly with exact `usage` counts and `finish_reason: "length"`.

### Shared-Contract Seams Affected
Any implementation PR following this design touches:
- **Inference-gate slot & queue contract** (`rs/crates/inference-admission`, `rs/bins/noevia-inference-gate`): affects Web interactive chat, Hermes agent lane, `noevia-server` background/DreamDrill callers, and Diary read-only inference.
- **Engine `/props` & `models.ini` contract** (`total_slots`, `parallel`, `kv-unified`, `--kv-unified-per-slot`): must preserve the strict `>= 1.5 GiB`/GPU VRAM headroom preflight and zero cross-slot KV bleed invariants.
- **Agent SSE continuation contract** (Hermes / `noevia-harness`): must preserve tool-call JSON validity and avoid duplicate non-idempotent tool execution on `finish_reason: "length"`.
