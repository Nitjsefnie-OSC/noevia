# Design Note: Lane Slot Affinity, Cache-Stat Logging, and Fail-Closed `X-Noevia-No-Persist`

- **Status:** Default-OFF behind flags — strictly byte-identical to `origin/main` in request/response handling when all flags are unset/`0`, even when `X-Noevia-No-Persist` is present on the wire (`gate.start` always emits every strict flag's resolved state so silent downgrades are impossible to miss).
- **Related:** Prefill-speed step-1 investigation (plan items 3 and 4).
- **Components:** `rs/bins/noevia-inference-gate` (`src/prefill_policy.rs`, `src/env.rs`, `src/lib.rs`, `src/forward.rs`) and `hermes-ui/lane_proxy.py` (in the separate private Hermes autonomy-loop repository, rebased onto the deployed live baseline carrying `NV_LANE_CACHE_PROMPT` and `NV_LANE_SLOT_MAP`).

---

## 1. Environment Flags (all default OFF)

| Variable | Default | Purpose |
|---|---|---|
| `INFERENCE_GATE_LANE_SLOT_AFFINITY` | `0` | Pins authenticated lanes to preferred `llama-server` slot ids (`id_slot`) and sets `cache_prompt: true` only when absent (never overrides an explicit `cache_prompt: false`). |
| `INFERENCE_GATE_LANE_SLOT_MAP` | unset (defaults to `user=0,hermes-agent=1` when affinity is ON; not parsed when affinity is OFF) | Strict comma-separated `<lane>=<slot>` pairs. Distinct from `lane_proxy.py`'s `<model>=<slot>` `NV_LANE_SLOT_MAP`. |
| `INFERENCE_GATE_LOG_CACHE_STATS` | `0` | Adds numeric-only cache fields to `gate.done`: `lane`, `slot_requested`, `slot_served`, `prompt_tokens`, `cache_n`, `prefill_ms`, `decode_ms`, `cache_hit_ratio`. |
| `INFERENCE_GATE_EMIT_NO_PERSIST` | `0` | Fail-closed emission of canonical `X-Noevia-No-Persist: 1` on every upstream request (proxied and internal control probes) not positively verified non-Diary and non-sealed (used by engine `MFlashKV` / `--ssd-kv-dir`). |

### Strict `"1"`-Only Flag Parsing (No Trimming, Fail-Closed Exit 2)

The four flags `INFERENCE_GATE_EMIT_NO_PERSIST`, `INFERENCE_GATE_LANE_SLOT_AFFINITY`,
`INFERENCE_GATE_RESERVE_USER_SLOT`, and `INFERENCE_GATE_LOG_CACHE_STATS` are parsed strictly
without trimming:

- Exact `"1"` enables (`true`).
- Unset, `""`, and `"0"` disable silently (`false`).
- **Any other value** — including `"1 "`, `" 1"`, `"1\r"`, `"true"`, `"yes"`, `"on"`, `"false"`,
  `"no"`, `"off"`, `"2"`, `"maybe"`, Unicode digits/whitespace, or non-UTF-8 bytes — is a
  **startup error (exit code `2`)** before the gate binds its listen socket.
- The error line on `stderr` is content-free (never prints the raw value):
  `noevia-inference-gate: flag_invalid flag=<FLAG> reason=<whitespace|legacy_truthy|legacy_falsy|invalid|non_utf8> len=<BYTE_LEN>`.
- `gate.start` on `stdout` always includes `reserve_user_slot`, `lane_slot_affinity`,
  `lane_slot_map_entries`, `log_cache_stats`, and `emit_no_persist` (never omitted when OFF).
- If `INFERENCE_GATE_LANE_SLOT_AFFINITY` is OFF and `INFERENCE_GATE_LANE_SLOT_MAP` is configured
  (non-empty), the map is still not parsed eagerly, and startup emits one content-free line on
  `stderr`: `noevia-inference-gate: lane_slot_map_ignored_affinity_off`.
- **Operator note — how to recover:** if the gate exits with code `2` and `flag_invalid`, inspect
  the named variable in your gate environment file/override (watch for trailing spaces, quotes,
  CRLF, or legacy `true`/`false`), set it to exactly `1` (enabled) or `0` (disabled), and restart
  the gate.

### Strict Flags-OFF Byte-Identity

When all flags are unset or `0`:

- `INFERENCE_GATE_LANE_SLOT_MAP` is not parsed or validated eagerly at startup (if set, emits only
  the content-free `lane_slot_map_ignored_affinity_off` line).
- Client `X-Noevia-No-Persist` request headers pass through untouched (neither stripped nor rewritten).
- Upstream `X-Noevia-No-Persist` response headers and HTTP/1.1 chunked trailers pass through untouched.
- `gate.done` logs emit the exact `origin/main` field set (no extra cache-stat keys).
- `gate.start` always includes the resolved boolean state for all four strict flags (`reserve_user_slot`,
  `lane_slot_affinity`, `log_cache_stats`, `emit_no_persist`) plus `lane_slot_map_entries`.
- Request bodies are never modified for slot selection.

### Why `INFERENCE_GATE_LANE_SLOT_MAP` is distinct from `NV_LANE_SLOT_MAP`

In this repository, `NV_LANE_SLOT_MAP` is **not** consumed by `noevia-inference-gate`; it is a `<model>=<slot>` map in the external `lane_proxy.py` runtime. The gate routes multiple authenticated lanes onto the same resident model, so its map uses `<lane>=<slot>` pairs:

- Known lane names: `user`, `hermes-agent`, `agent`, `n8n`, `background`.
- Syntax (validated fail-closed when `INFERENCE_GATE_LANE_SLOT_AFFINITY=1`): comma-separated `<lane>=<slot>` pairs; no empty entries, exactly one `=`, lane names matching `[a-z0-9_-]{1,32}`, ASCII digits only for `<slot>`.
- Valid-syntax unknown lanes are ignored after validating their slot id is in range.
- Out-of-range slots (`>= 64`, or `>= INFERENCE_GATE_SLOTS` when `> 0`) and duplicate known lanes are refused with a startup error.
- Preset alignment: `deploy/presets/model-presets.toml` defines `slot_pin = 1` for parallel-2 presets (omitted when `parallel == 1`). The gate's default affinity map matches that convention (`user=0,hermes-agent=1`) without adding a TOML parser dependency to the gate.

### Engine Slot-Key Audit & Gate-Owned Slot Selection

Auditing the engine source (`tools/server/`):

- `server-context.cpp:6471`: `task.id_slot = json_value(data, "id_slot", -1);`
- `server-chat.cpp:653`: copies `"id_slot"` from Anthropic-format requests into OpenAI format.
- `server-common.h:46-58`: `json_value` uses `nlohmann::json::get<int>()` (coerces floats/bools).
- `server-slot-sched.cpp:980` and `server-context.cpp:2194`: `task.id_slot % slots.size()` (unsigned `size_t` wrap-around, so `2`, `-2`, and `0.0` can all select slot `0` when `parallel = 2`).
- `server-context.cpp:7022`: query param `id_slot` is only read on `/slots/*`, which `inference-admission/src/classify.rs` blocks with `403 path_not_allowed`.

When `INFERENCE_GATE_LANE_SLOT_AFFINITY=1`, the gate **owns** slot selection by construction:

- Every client-supplied slot-selecting key (`id_slot`, `slot_id`, `n_slot`, `n_slots`, ASCII case-insensitive, including unicode-escaped and duplicate keys) is stripped recursively across all JSON nesting levels (objects and arrays) regardless of value type (wrap-around ints, negative ints, floats, `i64::MAX`, `u64::MAX`, booleans, strings, `null`) and regardless of lane.
- Only when `choose_slot` assigns a slot strictly `< total_slots` does the gate emit a single top-level integer `id_slot` and set `cache_prompt: true` if absent (never overriding an explicit `cache_prompt: false`).
- Every non-empty buffered `POST` JSON body — regardless of classification (`Class::Model` chat and non-chat routes such as `/v1/embeddings` and `/tokenize`, `Class::Passthrough` requests omitting `"model"` or carrying top-level arrays/primitives, and `Class::Unload`) — is sanitized when affinity is ON.
- **Fail-closed JSON depth/parse enforcement:** an iterative nesting-depth guard (`MAX_JSON_NESTING_DEPTH = 128`) runs before `serde_json::from_slice::<Value>`, and any nesting-limit violation, parse error (e.g. BOM, truncated JSON, invalid UTF-8, out-of-range numbers), or re-serialization error returns `400 invalid_json` with zero upstream requests and zero slot leases acquired. This closes parser differentials between `classify_body` (`IgnoredAny`, iterative) and `Value` / engine `nlohmann::json::parse` (which has no 128-level limit). (`/v1/completions` itself is already blocked `403` by `inference-admission/src/classify.rs`.)

### RAII Slot Reservation Lifecycle

Every `Gate::reserve_slot` call that assigns a slot returns a standalone RAII `SlotLease` carrying `(model_gen, global_gen)`. Whether the request holds an `InflightGuard` or takes the `Arrival::Pass` path (`guard == None`), the lease is held across the upstream call and streaming body (`GuardedBody` / `ProxyBody`) and released automatically on every exit path (normal completion, early return, error, retry, future cancellation, client disconnect). `invalidate_non_loaded_caps_locked`, `invalidate_model_caps`, and `clear_model_caps` clear `slot_busy` and advance the generation counters so stale leases dropped after an unload/reload cannot decrement post-reload counts.

### Hybrid A Invariants & Exact Residuals

- **Single-slot / unknown-slot guard:** affinity is a no-op when observed `/props` `total_slots` is unknown or `< 2`.
- **Reserved user slot (`INFERENCE_GATE_RESERVE_USER_SLOT=1`):**
  - Startup check refuses explicit maps that assign any non-user lane (`hermes-agent`, `agent`, `n8n`, `background`) to the user's reserved slot (mapped `user` slot if `< total_slots`, else slot `0`).
  - Runtime guard in `choose_slot` never assigns the user's reserved slot to a non-user lane.
- **No starvation / busy fallback:** if a lane's preferred slot is currently occupied by another in-flight request on that model, the gate omits `id_slot` and degrades to upstream LRU selection.
- **No privilege escalation:** `user`, `hermes-agent`, and `agent` are derived strictly from authenticated `Lane` + effective `Priority`, never from unauthenticated `x-noevia-client`. `n8n` applies only when `Lane::Unproven` and `x-noevia-client: n8n`.
- **Exact residuals:**
  - Unmapped lanes (`agent`, `n8n`, `background`) and busy-fallback requests omit `id_slot` (`-1`). `llama-server`'s LRU selector (`server-slot-sched.cpp:1006-1060`) may place them on slot `0` whenever slot `0` is idle and slot `1` is busier/newer.
  - `llama-server`'s `prompt_cache` (`--cache-ram`) is process-global across all slots (not lane-partitioned). `/slots` remains blocked (`403 path_not_allowed`).
  - A `Priority::User`-leased turn that omits `x-noevia-class-token` resolves to `AffinityLane::Background` (fail-safe downward, no privilege escalation).
  - Detached session holds (`X-Conversation-Id`) release their `SlotLease` immediately on client disconnect (`InflightGuard::drop`), which is fail-safe against `slot_busy` leaks though the upstream slot may remain occupied briefly until background generation completes.
  - With `INFERENCE_GATE_EMIT_NO_PERSIST=1`, every request carries `x-noevia-no-persist: 1`, so NVMe persistence remains impossible until a trusted `VerifiedClean` attestation exists.
- **409 `engine_busy` and decode budget unchanged:** slot affinity runs after admission and does not alter queueing or preemption logic.

### Privacy-Safe Structured Logging

When `INFERENCE_GATE_LOG_CACHE_STATS=1`, a bounded scanner (`MAX_STATS_SSE_LINE = 256 KiB`, `MAX_STATS_JSON_BYTES = 512 KiB`) with a fast SSE pre-filter (skips `serde_json` parsing on frames lacking `timings`, `usage`, `id_slot`, or `slot_id`) extracts **only** numeric fields:

- `lane` (fixed enum label)
- `slot_requested`, `slot_served` (`usize` or `null`)
- `prompt_tokens`, `cache_n` (`u64` or `null`)
- `prefill_ms`, `decode_ms` (finite non-negative `f64` or `null`)
- `cache_hit_ratio` (`cache_n / prompt_tokens` clamped to `[0.0, 1.0]`, or `null`)

No prompt text, completion text, header value, error string, or token is ever logged.

---

## 2. Fail-Closed `X-Noevia-No-Persist` Design

- **Invariant:** the gate must never allow a Diary or sealed-session prompt to be persisted to NVMe (`--ssd-kv-dir` / `MFlashKV`).
- **Taint model (`prefill_policy::TaintStatus`):**
  - `Tainted`: explicit privacy marker (`X-Noevia-No-Persist: 1|true|yes`) present on any header instance.
  - `Unknown`: no authenticated positive "non-Diary AND non-sealed" attestation exists yet.
  - `VerifiedClean`: unreachable today — reserved for a future authenticated verifier.
- **Current behavior when `INFERENCE_GATE_EMIT_NO_PERSIST=1`:**
  - Every request resolves to `Tainted` or `Unknown`, so **every** upstream request receives exactly one canonical `x-noevia-no-persist: 1` header — both all proxied requests through `forward()` (non-streaming, SSE streaming, 400 reasoning-effort retry, passthrough) AND all five internal gate-to-router control probes (`POST /models/unload`, both `GET /props` probes, `POST /v1/streams/lookup`, `GET /models`).
  - Caller-supplied `x-noevia-no-persist` headers are stripped before inserting canonical `1` so `0`, duplicates, mixed case, or `Connection: x-noevia-no-persist` can never suppress it.
  - Every upstream response path (`respond_with`, `buffer_response`, and the non-retryable 400 error response path) strips `x-noevia-no-persist` from response headers, AND both `GuardedBody` and `ProxyBody` strip `x-noevia-no-persist` from HTTP/1.1 chunked response trailers (`Frame::trailers`).
- **Interim reality for flip-on:** with `INFERENCE_GATE_EMIT_NO_PERSIST=1`, **every** request carries `x-noevia-no-persist: 1`, so SSD KV persistence stays impossible until the trusted clean signal exists. `INFERENCE_GATE_LANE_SLOT_AFFINITY` and `INFERENCE_GATE_LOG_CACHE_STATS` are the flags that deliver prefill value now.

---

## 3. Enable Gates (Required Before Any Live Flip-On)

These are prerequisites for enabling the flags or SSD KV caching in production (not blockers for merging the default-OFF PR):

1. **Real `--ssd-kv-dir` disposable-sandbox spill test:** run real `llama-server --ssd-kv-dir` (including `--ssd-kv-spill-on-shutdown`) with synthetic prompts in a disposable sandbox and prove **0 slabs written** when `INFERENCE_GATE_EMIT_NO_PERSIST=1`.
2. **NEVER enable `--cache-disk`:** `server_prompt_cache::save_to_disk` (`server-slot-sched.cpp:755-765`) ignores `allow_ssd_spill` / `X-Noevia-No-Persist`. Only `--ssd-kv-dir` (MFlashKV) enforces `X-Noevia-No-Persist`.
3. **Trusted clean-signal (`VerifiedClean`) design & audit:** before `classify_taint` may ever return `VerifiedClean`, web (`core/server/chat.cjs` / `inference-gate-client.cjs`) and `lane_proxy.py` (including Diary-bridge session-taint tracking) must carry a credential-bound / signed attestation verified by the gate, failing closed to `Unknown` on any parse error, missing flag, or unknown lane.
4. **PR #4422 security review:** complete security review of the NVMe KV-save design (including `CacheSignature` completeness, encryption at rest, and write-budget enforcement).
5. **Note on engine taint LRU cap (1024):** `server-ssd-kv.h:758-768` caps in-memory tainted prefix hashes at 1024 and clears them on restart; fail-closed `INFERENCE_GATE_EMIT_NO_PERSIST=1` avoids relying on that LRU until selective `VerifiedClean` is audited.

---

## 4. A/B Method for the Later Enable

1. Enable `INFERENCE_GATE_LOG_CACHE_STATS=1` first (observability only) with `INFERENCE_GATE_LANE_SLOT_AFFINITY=0` as baseline **A**.
2. Run interleaved **A / B / A / B / A / B** (median of 3) with concurrent synthetic web (`user`) + Hermes (`hermes-agent`) 5-turn conversations on a `parallel = 2` model, comparing `slot_requested` vs `slot_served` match rate, `cache_hit_ratio`, `prefill_ms` / `decode_ms` median and p90, queue wait time, and slot evictions.
3. Verify bit-exact `temperature=0` parity on canonical synthetic prompts.
4. For `INFERENCE_GATE_EMIT_NO_PERSIST=1`, execute the `--ssd-kv-dir` + `--ssd-kv-spill-on-shutdown` disposable-sandbox test above.

---

## 5. Rollout & Rollback

Because this changes the `noevia-inference-gate` binary, any live enable requires a **gated gate roll** (never performed by the implementation PR):

- Acquire GPU claim for the inference host.
- Schedule outside the `08:55-09:45Z` window and never overlap an engine restart.
- Run strict health checks (`/gate/v1/health`, `/gate/v1/status`, smoke request on synthetic prompt).
- **Rollback:** flip the relevant env flag back to `0` (`INFERENCE_GATE_LANE_SLOT_AFFINITY=0`, `INFERENCE_GATE_LOG_CACHE_STATS=0`, `INFERENCE_GATE_EMIT_NO_PERSIST=0`), or roll back to the previous gate image tag.
