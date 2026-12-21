# Design Note: Lane Slot Affinity, Cache-Stat Logging, and Fail-Closed `X-Noevia-No-Persist`

- **Status:** Default-OFF behind flags — zero behavior change until explicitly enabled in a gated gate roll.
- **Related:** Prefill-speed step-1 investigation (plan items 3 and 4).
- **Components:** `rs/bins/noevia-inference-gate` (`src/prefill_policy.rs`, `src/env.rs`, `src/lib.rs`, `src/forward.rs`) and `lane_proxy.py` (in the separate private Hermes autonomy-loop repository, branch `l37/hermes-1.0`).

---

## 1. Environment Flags (all default OFF)

| Variable | Default | Purpose |
|---|---|---|
| `INFERENCE_GATE_LANE_SLOT_AFFINITY` | `0` | Pins authenticated lanes to preferred `llama-server` slot ids (`id_slot`) and sets `cache_prompt: true` only when absent (never overrides an explicit `cache_prompt: false`). |
| `INFERENCE_GATE_LANE_SLOT_MAP` | unset (defaults to `user=0,hermes-agent=1` when affinity is ON) | Strict comma-separated `<lane>=<slot>` pairs. Distinct from `lane_proxy.py`'s `<model>=<slot>` `NV_LANE_SLOT_MAP`. |
| `INFERENCE_GATE_LOG_CACHE_STATS` | `0` | Adds numeric-only cache fields to `gate.done`: `lane`, `slot_requested`, `slot_served`, `prompt_tokens`, `cache_n`, `prefill_ms`, `decode_ms`, `cache_hit_ratio`. |
| `INFERENCE_GATE_EMIT_NO_PERSIST` | `0` | Fail-closed emission of canonical `X-Noevia-No-Persist: 1` upstream for any request not positively verified non-Diary and non-sealed (used by engine `MFlashKV` / `--ssd-kv-dir`). |

### Why `INFERENCE_GATE_LANE_SLOT_MAP` is distinct from `NV_LANE_SLOT_MAP`

In the repository, `NV_LANE_SLOT_MAP` is **not** consumed by `noevia-inference-gate`; it appears only as a future note in `docs/design-notes/model-autodetect-presets.md` and as a `<model>=<slot>` map in the external `lane_proxy.py` runtime. The gate routes multiple authenticated lanes onto the same resident model, so its map uses `<lane>=<slot>` pairs:

- Known lane names: `user`, `hermes-agent`, `agent`, `n8n`, `background`.
- Syntax: comma-separated `<lane>=<slot>` pairs; no empty entries, exactly one `=`, lane names matching `[a-z0-9_-]{1,32}`, ASCII digits only for `<slot>`.
- Valid-syntax unknown lanes are ignored after validating their slot id is in range.
- Out-of-range slots (`>= 64`, or `>= INFERENCE_GATE_SLOTS` when `> 0`) and duplicate known lanes are refused with a startup error.
- Preset alignment: `deploy/presets/model-presets.toml` defines `slot_pin = 1` for parallel-2 Qwen4 presets (omitted when `parallel == 1`). The gate's default affinity map matches that convention (`user=0,hermes-agent=1`) without adding a TOML parser dependency to the gate.

### Hybrid A Invariants

- **Single-slot / unknown-slot guard:** affinity is a no-op when observed `/props` `total_slots` is unknown or `< 2`.
- **Reserved user slot (`INFERENCE_GATE_RESERVE_USER_SLOT=1`):**
  - Startup check refuses explicit maps that assign any non-user lane (`hermes-agent`, `agent`, `n8n`, `background`) to the user's reserved slot (mapped `user` slot if `< total_slots`, else slot `0`).
  - Runtime guard in `choose_slot` never assigns the user's reserved slot to a non-user lane, and `apply_slot_to_body` strips a caller-supplied `id_slot` targeting the reserved slot on non-user lanes.
- **No starvation / busy fallback:** if a lane's preferred slot is currently occupied by another in-flight request on that model, the gate omits `id_slot` and degrades to upstream LRU selection.
- **No privilege escalation:** `user`, `hermes-agent`, and `agent` are derived strictly from authenticated `Lane` + effective `Priority`, never from unauthenticated `x-noevia-client`. `n8n` applies only when `Lane::Unproven` and `x-noevia-client: n8n`.
- **409 `engine_busy` and decode budget unchanged:** slot affinity runs after admission and does not alter queueing or preemption logic.

### Privacy-Safe Structured Logging

When `INFERENCE_GATE_LOG_CACHE_STATS=1`, a bounded scanner (`MAX_STATS_SSE_LINE = 256 KiB`, `MAX_STATS_JSON_BYTES = 512 KiB`) extracts **only** numeric fields from upstream `timings`, `usage`, `id_slot`, and `slot_id`:

- `lane` (fixed enum label)
- `slot_requested`, `slot_served` (`usize` or `null`)
- `prompt_tokens`, `cache_n` (`u64` or `null`)
- `prefill_ms`, `decode_ms` (finite non-negative `f64` or `null`)
- `cache_hit_ratio` (`cache_n / prompt_tokens` clamped to `[0.0, 1.0]`, or `null`)

No prompt text, completion text, header value, error body, or arbitrary string from upstream JSON ever enters logs.

---

## 2. Diary / Sealed-Session Taint-Signal Analysis

### Signals that exist today

| Surface | Existing signal | Sent to `noevia-inference-gate`? |
|---|---|---|
| `core/server/diary-scope.cjs` | `isDiarySpace`, `isDiaryChatId`, `isDiaryScope`, `isDiaryTool`, `diaryToolIn`, `diaryMarked`, `diaryTouched` | **No.** Local to the web server only. |
| `core/server/chat.cjs` | `diaryScope`, `diaryInChat()`, `inDiary()`, egress `taint` | **No.** `upstreamHeaders` / `core/server/inference-gate-client.cjs` send no Diary taint header. |
| `lane_proxy.py` (private autonomy-loop repo, `l37/hermes-1.0`) | Diary bridge routes (`/noevia-diary/v1/*`) | **No.** Bridge calls are not correlated to subsequent `/v1/chat/completions` turns; no taint flag is emitted. |
| `noevia-inference-gate` | `Lane::{User, Agent, HermesAgent, Unproven}` and `Priority::{User, Agent, Background}` | None of these distinguish Diary-derived or sealed-session turns from clean turns. |
| `llama-server` (`server-ssd-kv.h`) | Checks `X-Noevia-No-Persist: 1\|true\|yes` (case-insensitive) | Present in engine binary, currently unused (`--ssd-kv-dir` not configured). |

### What is missing for positive "clean" (`VerifiedClean`) omission

There is **no** authenticated, per-request positive attestation proving a turn is both **non-Diary** and **non-sealed** on any path reaching `noevia-inference-gate` (web chat, Hermes/Novie lane, agent mode, or background callers). Unauthenticated client headers such as `X-Noevia-No-Persist: 0`, `X-Noevia-Clean: 1`, or `X-Noevia-Diary: 0` cannot be trusted.

### Chosen fail-closed design

- `TaintStatus` has three variants: `Tainted`, `Unknown`, `VerifiedClean`.
- `classify_taint` inspects incoming `X-Noevia-No-Persist` values: if **any** value matches `1|true|yes` (case-insensitive, trimmed), it returns `Tainted`; otherwise it returns `Unknown`. It **never** returns `VerifiedClean` from untrusted HTTP headers.
- `should_emit_no_persist(flag_on, status)`:
  - When `INFERENCE_GATE_EMIT_NO_PERSIST=1`: emits `x-noevia-no-persist: 1` for `Tainted` and `Unknown` (i.e. **every** request today); omits only for `VerifiedClean`.
  - When `INFERENCE_GATE_EMIT_NO_PERSIST=0`: default-OFF unless the caller explicitly asked to tighten privacy (`Tainted`), in which case it emits canonical `x-noevia-no-persist: 1` (tighten-only).
- **Anti-spoofing & no echo:**
  - `x-noevia-no-persist` is listed in `GATE_HEADERS` so caller values are always dropped in the copy loop.
  - `forward()` inserts `x-noevia-no-persist: 1` **after** copying/filtering headers, so client `X-Noevia-No-Persist: 0`, duplicate headers, mixed case, or `Connection: x-noevia-no-persist` cannot remove or override it.
  - Every upstream response path (`respond_with`, `buffer_response`, and the 400-retry error response path) strips `x-noevia-no-persist` so it is never echoed back to clients.
  - Because `forward()` is the single choke point for all upstream calls, the header is present on non-streaming requests, SSE streams, retries (400 reasoning-effort retry), and passthrough calls.
- **Future path to selective persistence:** before `VerifiedClean` can ever be emitted, web (`chat.cjs` / `inference-gate-client.cjs`) and `lane_proxy.py` must carry a credential-bound attestation verified by the gate (e.g., bound to the lane token or signed by the front), defaulting to `Unknown` on any parse error, missing flag, or unknown lane.

---

## 3. A/B Method for the Later Enable

1. Enable `INFERENCE_GATE_LOG_CACHE_STATS=1` first (observability only) with `INFERENCE_GATE_LANE_SLOT_AFFINITY=0` as baseline **A**.
2. Run interleaved **A / B / A / B / A / B** (median of 3) with concurrent synthetic web (`user`) + Hermes (`hermes-agent`) 5-turn conversations on a `parallel = 2` model, comparing:
   - `slot_requested` vs `slot_served` match rate
   - `cache_hit_ratio` (`cache_n / prompt_tokens`) per lane
   - `prefill_ms` and `decode_ms` median / p90
   - queue wait time and slot evictions
3. Verify bit-exact `temperature=0` parity on canonical synthetic prompts.
4. For `INFERENCE_GATE_EMIT_NO_PERSIST=1`, verify in a disposable sandbox with `--ssd-kv-dir` and synthetic prompts that zero slabs are written to disk while the flag is ON.

---

## 4. Rollout & Rollback

Because this changes the `noevia-inference-gate` binary, any live enable requires a **gated gate roll** (never performed by the implementation PR):

- Acquire GPU claim for the inference host.
- Schedule outside the `08:55-09:45Z` window and never overlap an engine restart.
- Run strict health checks (`/gate/v1/health`, `/gate/v1/status`, smoke request on synthetic prompt).
- **Rollback:** flip the relevant env flag back to `0` (`INFERENCE_GATE_LANE_SLOT_AFFINITY=0`, `INFERENCE_GATE_LOG_CACHE_STATS=0`, `INFERENCE_GATE_EMIT_NO_PERSIST=0`), or roll back to the previous gate image tag.
