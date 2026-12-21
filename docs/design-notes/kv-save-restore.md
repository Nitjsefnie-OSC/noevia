# Design Note: Persistent NVMe KV Cache Save / Restore

**Status:** Design only (no live config or engine changes; default-OFF until all Enable Gates pass).  
**Scope:** Evaluating persistent NVMe KV/state save and restore across model swaps and `sleep-idle-seconds` unloads on the inference host, without risking private or Diary-derived context.  
**Related:** PR #4424 (`docs/design-notes/prefill-slot-affinity-and-no-persist.md`) defines the default-OFF gate flags including `INFERENCE_GATE_EMIT_NO_PERSIST`.  
**Verified against:** `noevia` `main` (`rs/bins/noevia-inference-gate/src/forward.rs`, `rs/crates/inference-admission/src/classify.rs`) and the inference engine's `MFlashKV` / server implementation at commit `ebf8478d0f8e6ea7b0069fbc7ecd35d81e42d3d9` (generic references below; no private repository names).

---

## 1. Context & Problem Statement

In router mode on the inference host, the inference engine runs with `--models-max 1`, `sleep-idle-seconds = 1800`, and an in-RAM prompt cache (`cache-ram = 8192` MiB), with no persistent disk cache configured (`--ssd-kv-dir`, `--cache-disk`, and `--slot-save-path` are all unset). Any idle sleep unload, container restart, or model swap (including a future `/brain <model>` command) drops the entire in-RAM KV cache.

On a representative 65.9-minute live window of `Qwen4-35B-A3B-Unbound-v1.4-Q4_K_M` (`qwen4exp`, 40 layers = 30 recurrent + 10 sparse full-attention indexed, `ctx-size = 262144`, `cache-type-k/v = q8_0`):

- **Prefill dominated GPU time:** 293.36 s prefill (60.9%) vs 188.63 s decode (39.1%).
- **Cold long-context prefill is expensive:** 94,759 tokens cold took **132.32 s** (716.1 tok/s average). At ~102K context, incremental solo prefill dropped to **467–507 tok/s**; 262K qualification measured ~583 tok/s at 200K (~350 s for a cold 200K prompt).
- **Measured state size formula** (validated within 0.3% against a live 96,220-token `prompt_save` of **1,341.15 MiB**):
  - Fixed recurrent/SSM/PLE state per slot: **76.53 MiB**
  - Full-attention KV (`q8_0`, K+V, 10 layers): **10.625 KiB/tok**
  - Indexer K cache (`q8_0`, K only, 10 layers): **2.656 KiB/tok**
  - Draft model KV (bounded SWA): **0.2–12.25 MiB**
  - Total raw state (without mid-prompt checkpoints): `76.5 + (N_tokens × 13.281 / 1024) + draft_MiB`
  - Context checkpoints add **76.6–86.6 MiB each** (default `--ctx-checkpoints 32`, `--checkpoint-min-step 8192`).

The inference engine binary compiles an opt-in NVMe cold-spill tier (`MFlashKV`, `--ssd-kv-dir`) that recognizes `X-Noevia-No-Persist: 1|true|yes` opt-out, alongside two **unsafe** disk-cache flags (`--cache-disk` and `--slot-save-path`). This note specifies the contract, key format, known engine gaps, safety gates, swap flow, rollback procedure, and security posture required before enabling persistent KV storage on the inference host.

> **Hard Prohibition — NEVER ENABLE `--cache-disk` or `--slot-save-path`:**  
> `server_prompt_cache::save_to_disk()` and `flush_to_disk()` (`server-slot-sched.cpp:755-765`) call `disk->save(state)` unconditionally and completely ignore `prompt.allow_ssd_spill` and `X-Noevia-No-Persist`. On shutdown or idle sleep (`destroy()`), `server-context.cpp:1340` calls `flush_prompt_cache()` (`server-context.cpp:1278-1290`) unconditionally. Enabling `--cache-disk` (`-cdisk`, `LLAMA_ARG_CACHE_DISK`; `arg.cpp:1897, 1905`, `server-context.cpp:1922-1933`) or `--slot-save-path` (`LLAMA_ARG_SLOT_SAVE_PATH`; `arg.cpp:4016`) immediately leaks Diary/sealed context to disk.  
> **Required startup-refusal guard:** Before any persistent KV rollout, the engine launcher wrapper and deployment config validator MUST fail closed and refuse to start if `--cache-disk`, `-cdisk`, `LLAMA_ARG_CACHE_DISK`, `--slot-save-path`, or `LLAMA_ARG_SLOT_SAVE_PATH` is set in CLI arguments or environment.

---

## 2. Format & Cache Key

We recommend building on the engine's existing `MFlashKV` format (catalog v6, versioned slab + catalog inside a per-model subdirectory, 4 KiB-aligned entries, optional `direct_io`) rather than `--cache-disk` or ad-hoc `--slot-save-path` files, because `MFlashKV` already enforces atomic temp-file writes with `O_NOFOLLOW | O_EXCL`, per-model directory locking (`flock`), persistent write-budget tracking, and `no_persist` opt-out plumbing (with the verified gaps listed below that MUST be fixed before enable).

### On-Disk Format (`MFlashKV` Catalog v6)

- **Zero raw token IDs on disk:** `MFlashKV` catalog v6 (`kCatalogVersion = 6u`, `kv_checkpoint_bridge.cpp:23`) deliberately stores **no `int32_t` token IDs and no per-token tags** on disk.
  - `pack_state_bundle()` (`seq_cache_adapter.cpp:21-95`) writes only the `MKV2` bundle header (`magic`, `n_ckpts`, `main_bytes`, `drft_bytes`), serialized target KV/recurrent state (`main_data`), optional draft state (`drft_data`), and optional serialized checkpoints (`n_tokens`, `pos_min`, `pos_max`, lengths, and raw state bytes).
  - `save_catalog()` (`kv_checkpoint_bridge.cpp:1277-1328`, verified at engine commit `ebf8478d`) writes only `CacheSignature`, write-budget counters, chunk descriptors (`chunk_key`, `start_block`, `crc32c`), and manifest records keyed by 256-bit `prefix_key`.
- **Integrity today:** Catalog and chunk records use **CRC32C** (`kv_prefix_index.cpp:62-71`), which detects accidental corruption/bit rot only — **not** malicious tampering or KV-slab poisoning (see Section 9).

### Compatibility Signature (`CacheSignature`) & Known Gaps

Every persisted entry MUST be bound to a canonical compatibility signature covering **all** fields that affect numerical equivalence and state layout (`mflashkv_batch.h:63-84`, `server-ssd-kv.h:229-388`):

| Field | Purpose | Status in Engine Today |
|---|---|---|
| Full SHA-256 of every model GGUF shard | Prevents cross-model or re-quantized restore | Yes — folded into `model_sha256` (`server-ssd-kv.h:229-255`) |
| Target `kv_overrides` | Rejects metadata override mismatch | Yes — folded into `model_sha256` (`server-ssd-kv.h:257-286`) |
| Control vectors (layer range, strength, SHA-256) | Ensures steered weights match | Yes — folded into `model_sha256` (`server-ssd-kv.h:288-301`) |
| Static LoRA adapters (scale, task name, SHA-256) | Ensures adapted weights match | Yes — folded into `model_sha256` (`server-ssd-kv.h:303-317`) |
| `engine_build_id` & `kStateFormatVersion` | Invalidates entries on engine upgrade/format change | Yes — folded into `model_sha256` (`server-ssd-kv.h:319-325`) |
| Draft model SHA-256 (or zero if none / target if embedded MTP) | Ensures speculative draft weights match | Yes — `draft_sha256` (`server-ssd-kv.h:352-365`) |
| `kv_type_k`, `kv_type_v` | Rejects target KV quantization mismatch (e.g., `q8_0` vs `f16`) | Yes (`mflashkv_batch.h:66-67`) |
| `n_layer`, `n_embd`, `n_head`, `n_head_kv`, `n_swa` | Rejects geometry mismatch | Yes (`mflashkv_batch.h:68-74`) |
| `n_ctx`, `n_seq_max` | Rejects context-window mismatch | Yes (`mflashkv_batch.h:72-73`) |
| RoPE / YaRN scaling (`rope_scaling_type`, `freq_base`, `freq_scale`, `yarn_ext_factor`, `yarn_attn_factor`, `yarn_beta_fast`, `yarn_beta_slow`) | Rejects positional-encoding mismatch | Yes (`mflashkv_batch.h:75-81`) |
| `kv_unified`, `swa_full`, `flash_attn`, `has_draft` flags | Rejects memory-layout mismatch | Yes (`mflashkv_batch.h:82`, `server-ssd-kv.h:382-386`) |
| **`split_mode` & `tensor_split`** | Prevents restoring state from a different GPU split | **GAP — add before enable** |
| **`yarn_orig_ctx`** | Rejects YaRN original-context mismatch (`common.h:516`) | **GAP — add before enable** |
| **GPU placement (`n_gpu_layers`, `main_gpu`, `no_kv_offload`)** | Rejects kernel/placement numerical drift | **GAP — add before enable** |
| **Draft KV params (`n_ctx_draft`, draft `cache_type_k/v`, draft `kv_overrides` / `control_vectors` / `lora_adapters`)** | `server-ssd-kv.h:357` passes `{}, {}, {}` for draft overrides/adapters | **GAP — add before enable** |
| **Subdir keying (`sub_dir_`)** | Engine currently keys `sub_dir_` on only the first 64 bits (16 hex chars) of `model_sha256` (`server-ssd-kv.h:557-563, 594`). Same model with different `n_ctx` or `kv_type_k` collides and triggers `reset_all()` → `store_.purge_slab()` (`kv_checkpoint_bridge.cpp:1364-1375, 1500-1503`), wiping the sibling config's slab | **GAP — key on full/longer `SHA256(CacheSignature)` before enable** |
| **Multimodal projector (`mmproj`) SHA-256** | If multimodal caching is ever allowed | N/A (currently skipped) |

### Entry Key (Current vs Required)

- **Current engine implementation (`kv_prefix_index.cpp:73-111`):** Computes a **domain-separated chained salted SHA-256** over 256-token blocks (not RFC 2104 HMAC-SHA256):

```text
block_key[0]   = 0^256
block_key[i+1] = SHA256("MFKVPRF2" || block_key[i] || per_slab_256bit_salt
                        || start_index_le64 || count_le64 || int32_tokens[start..start+count])
```

- **Why no raw token IDs:** Lookup uses 256-bit salted prefix keys only (collision resistance ~2⁻²⁵⁶). Do **not** store raw token IDs on disk for `memcmp` (that would regress v6 privacy hardening).
- **Required multi-lane / tenant partitioning (GAP before enable):** Today the key does **not** include an authenticated lane, trust domain, or tenant ID. Before enable, fold the gate-authenticated `lane` / `trust_domain` (and `tenant_id` for multi-user deployments) into the prefix-key domain separation (and ideally per-lane write-budget quotas) so lower-trust lanes (`n8n`, `hermes-agent`, `background`) cannot probe, hit, or evict `user` slabs. If switching to RFC 2104 HMAC-SHA256, document and version it explicitly as a catalog format bump.
- **Checkpoints policy (GAP):** The current engine has **no** CLI flag to cap persisted checkpoints at 1–2 per entry (`arg.cpp:1817-1895`); `server-ssd-kv.h:960-963` packs up to `kMaxBundleCheckpoints = 64` (`seq_cache_adapter.h:48`). Adding `--ssd-kv-max-checkpoints` is tracked as a non-blocking follow-up; without it, entries carry full checkpoint sets (+0.8–2.1 GiB per 100K–200K entry).

---

## 3. Storage Location, Permissions, Capacity & Eviction

- **Location:** Dedicated NVMe directory outside all Diary paths, model stores, snapshot roots, and backup targets — conceptually `<nvme-cache-root>/kv-cache/<sig-prefix>/`.
  - Never placed inside any mounted Diary data directory.
  - Never placed inside model weights directories or backup/sync targets.
  - Must carry `CACHEDIR.TAG` and be explicitly excluded from Nextcloud, offsite backups, `diary-backup`, and host filesystem snapshots (mandatory while pre-v1.0 backups are unencrypted per `#3586`).
- **Permissions (target vs verified engine gaps):**
  - Target: `0700` dirs, `0600` files, owned by the inference service account only, `O_NOFOLLOW | O_CLOEXEC`, refusing startup on wrong owner/mode or any symlink along the path.
  - **Actual engine behavior (gaps to fix before enable):**
    - `open_dir_secure()` (`mflashkv_slab.cpp:61-108`) checks `me != 0 && st.st_uid != me` (line `90`), so UID ownership checks are **skipped when running as root (`geteuid() == 0`)**.
    - `O_NOFOLLOW` is applied to the **leaf** directory only (`mflashkv_slab.cpp:74`), not ancestor path components.
    - When `open_dir_secure()` rejects a directory, `server-ssd-kv.h:586-590` **fails soft** (logs a warning and disables the tier) rather than refusing startup.
    - `open_reg_nofollow()` (`mflashkv_slab.cpp:140-164`) also skips UID check when `geteuid() == 0` (lines `155-159`) and **silently `fchmod(fd, 0600)`s** loose existing files (lines `160-162`) instead of refusing them.
    - Temp files use unlink-then-`O_CREAT | O_EXCL` on fixed `.tmp` names (`kv_checkpoint_bridge.cpp:190-191, 215-216, 1336-1337, 2134-2135`; `server-ssd-kv.h:206-208`, verified at engine commit `ebf8478d`); follow-up hardening should switch to `O_TMPFILE` or randomized per-call temp names.
- **Size Cap, Free-Space Floor & Shutdown Spill (verified engine gaps):**
  - Proposed deployment cap: **16 GiB** total slab via `--ssd-kv-max-mib`, `--ssd-kv-max-entry-mib 4096` (accommodates one 200K entry), global hourly/daily write budgets (`--ssd-kv-budget-gib-hour`, `--ssd-kv-budget-gib-day`), and `--ssd-kv-ttl-sec 86400` (24 h).
  - **Hardcoded free-space floor is 64 MiB, NOT 20 GiB:** `mflashkv_slab.h:26` and `server-ssd-kv.h:61` hardcode `min_free_margin_bytes = 64 MiB`, and `MFlashKvSlab::open()` uses sparse `ftruncate()` (`mflashkv_slab.cpp:493`), so writes can still hit `ENOSPC` mid-write. Expose and enforce a configurable free-space floor before enable.
  - **Default `--ssd-kv-shutdown-max-mib` is 1024 MiB (`server-ssd-kv.h:57`):** `server-context.cpp:1312` skips any entry whose estimated size exceeds `rem_bytes`, so the default silently skips single 100K (~1,589 MiB) and 200K (~2,917 MiB) entries during `/brain` swaps or idle sleep (`handle_sleeping_state(true)` → `destroy()`, `server-context.cpp:1359-1369`).
  - **Strict ownership:** LRU eviction operates exclusively on catalog-tracked entries inside `<nvme-cache-root>/kv-cache/<sig-prefix>/`. The engine never deletes, scans, or modifies model stores, backups, or sibling directories.

---

## 4. What Is NEVER Saved (Positive `VerifiedClean` Posture)

A KV/recurrent cache encodes the exact hidden representation of prior prompt tokens. Therefore, **default is DO NOT PERSIST**. Only requests carrying a trusted, audited positive `VerifiedClean` attestation may ever be eligible to persist.

### Never-Persist Categories

1. **Everything without `VerifiedClean`:** Default-deny. Until a trusted positive attestation exists and is audited, **every** request must carry `X-Noevia-No-Persist: 1`.
2. **Diary-tainted sessions & 24 h tenant taint:** Any conversation/turn that called a Diary tool, accessed Diary spaces/projects, received Diary-bridged content, retrieved RAG/memory containing Diary references (since policy stores Diary references rather than cutting Diary access), or belongs to a tenant within the 24 h server-side taint window.
3. **Explicit opt-out / sealed / ephemeral sessions:** Any request marked private, ephemeral, or `no-persist` by user or client policy.
4. **Multimodal (`has_mtmd`) prompts** (and **text-only turns carrying OCR/captions extracted from private images**, which must inherit the image's taint status in `VerifiedClean` provenance checks).
5. **Short prompts** (`< --ssd-kv-min-tokens`, e.g., `< 2048` tokens): Not worth disk I/O or privacy exposure.

### Current Gate Reality vs Required `VerifiedClean` Model

- **Correction on current `noevia-inference-gate` (`main`):** The gate does **not** strip all `x-noevia-*` headers. `GATE_HEADERS` in `rs/bins/noevia-inference-gate/src/forward.rs:38-46, 1019-1025` strips only **8 explicit headers**:
  - `x-noevia-lease`, `x-noevia-maintenance`, `x-noevia-max-wait-ms`, `x-noevia-client`, `x-noevia-gate-admin`, `x-noevia-class`, `x-noevia-class-token`, `x-noevia-ticket`.
  - On `main`, `x-noevia-no-persist` is **not** stripped and the gate has **no** session-taint store (`core/server/diary-scope.cjs` keeps Diary state local).
- **Why negative taint is unsafe:** Relying on a negative `tainted` bit (emit `X-Noevia-No-Persist: 1` only when known tainted) fails open on any missed code path, new producer, proxy restart, or unmigrated lane.
- **Aligned posture with PR #4424 (`INFERENCE_GATE_EMIT_NO_PERSIST`):**
  - PR #4424 sets `INFERENCE_GATE_EMIT_NO_PERSIST` (default-OFF) to emit exactly one canonical `x-noevia-no-persist: 1` on **every** upstream request (proxied paths and internal control probes) because `VerifiedClean` is unreachable today.
  - Caller-supplied `x-noevia-no-persist` and any future clean-attestation headers MUST be stripped before gate emission, including against `Connection:` hop-by-hop smuggling, duplicate/mixed-case headers, and upstream response headers/trailers (`Frame::trailers`).
- **Required `VerifiedClean` specification (before selective persistence may ever be enabled):**
  1. **Authorized producers only:** Only authenticated trusted producers with full turn provenance (`noevia-server`/web and authenticated Hermes `lane_proxy.py` with Diary-bridge taint tracking) — **never** browsers, never unauthenticated or lower-trust lanes (e.g., `n8n`), never unsigned boolean headers.
  2. **Cryptographic binding & anti-replay:** Signature/MAC bound to caller credential, canonical request/prompt digest, authenticated `lane`/`trust_domain`, and short expiry/nonce. Any missing, expired, malformed, mismatched, or unknown-lane attestation fails closed to `X-Noevia-No-Persist: 1`.
  3. **Full-provenance checks required to assert `VerifiedClean`:**
     - Entire prior turn history in the request (including retries and compaction).
     - Diary tool calls and space/project identifiers using `diary-scope` normalization.
     - RAG, memory, and Diary-reference retrieval provenance (and OCR/caption taint inheritance from private images).
     - Untrusted, prompt-injection-prone tool output policy.
     - **24 h server-side tenant taint backstop** (if the tenant touched Diary/sealed context within 24 h, deny `VerifiedClean` and trigger wipe rules).
  4. **Mandatory wipe triggers:** Both **24 h tenant-taint activation** and **Diary lock/seal events** must trigger immediate cache wipe/invalidation (RAM + NVMe + salt rotation / key destruction).

### Verified Engine Opt-Out & Taint Gaps (Must Fix Before Enable)

The engine currently recognizes `X-Noevia-No-Persist: 1|true|yes` (`server-context.cpp:6507-6508`, `server-ssd-kv.h:68-81`), calling `apply_no_persist_optout()` to taint matching RAM/slot state, cancel queued spills, and erase matching NVMe entries. However, source inspection identified **four verified gaps** that contradict safe fail-closed behavior today:

1. **Restore happens before `no_persist` opt-out (`server-context.cpp:3705-3746` vs `:2463-2475`):** `try_restore_slot()` does **not** check `!task.params.no_persist`. A `no_persist` request still restores an NVMe slab into the slot before `launch_slot_with_task` calls `apply_no_persist_optout()`, and line `3737` only sets `slot->prompt.allow_ssd_spill = !task.params.no_persist` *after* loading the slab.
2. **Donor-slot taint drop (`server-context.cpp:943-959`):** `copy_prefix_to()` copies `prompt.tokens` and `prompt.checkpoints` from a donor slot to `other` **without** propagating `allow_ssd_spill = false`.
3. **Volatile / narrow in-memory taint filter (`server-ssd-kv.h:417-420, 758-768, 1428`; `server-context.cpp:2466`):** `taint_lru_` is capped at `kMaxTaintedPrefixes = 1024`, cleared on restart, matches only entries with `entry.size() >= optout.size()` (`tokens_contains_full_prefix`, missing shorter/diverged branches of a tainted prefix), and `apply_no_persist_optout()` is skipped entirely when `task.tokens.has_mtmd` is true (leaving prior text-only prefixes persisted).
4. **Fail-open default & header-parsing edge cases (`server-slot-sched.h:36, 46`; `server-ssd-kv.h:68-81`):** `allow_ssd_spill` defaults to `true` (and resets to `true` on `clear()`), and `has_no_persist_header()` matches only exact lowercase `"1"`, `"true"`, or `"yes"` — no whitespace trimming and no comma-joined multi-header splitting (so `"1, 0"` or `" 1 "` returns `false`). Harden header parsing to trim/split and fail closed on any non-empty malformed value, and consider a default-deny engine flag (`--ssd-kv-require-allow`) so direct loopback calls bypassing the gate cannot persist by accident.

---

## 5. Restore Validation

On every candidate restore, the engine MUST validate and **refuse (fall back to clean prefill)** on any failure:

1. **Opt-out check first (GAP — fix before enable):** Do **not** call `try_restore_slot()` when `task.params.no_persist` is true (unless an explicit audited policy says otherwise), and re-check the taint filter before promoting an entry into a slot.
2. **Signature match:** Exact equality of the complete `CacheSignature` (Section 2, once the missing fields and subdir keying are fixed).
3. **Integrity vs tamper resistance:** Current `MFlashKV` verifies **CRC32C** (`kv_prefix_index.cpp:62-71`), which catches accidental corruption/bit rot only. Before treating restored slabs as safe against local write tampering, wrap entries/catalog with a **keyed MAC or AEAD** whose key lives outside the NVMe cache directory (Section 9).
4. **Salted prefix-key match (NO raw token `memcmp`):** Match the incoming prompt's domain-separated chained 256-bit salted SHA-256 prefix key (`kv_prefix_index.cpp:73-111`) — partitioned by authenticated `lane`/`trust_domain` (and `tenant_id`). Do **not** store or `memcmp` raw `int32_t` token IDs on disk.
5. **Bounds & deserialize check:** `n_tokens <= n_ctx`, valid `pos_min`/`pos_max`, checkpoint count `<= n_ctx_checkpoints`, expected payload sizes, and strict `llama_state_seq_set_data_ext()` byte-count match with rollback (`server-ssd-kv.h:1116-1136`).
6. **Clean fallback & content-free telemetry:** Any validation failure increments a numeric reason counter, deletes/quarantines the bad entry, never logs prompt text/tokens/keys/salts, and falls back to normal cold prefill.

---

## 6. Swap Flow for Future `/brain <model>`

```mermaid
sequenceDiagram
    participant User
    participant Gate as Inference Gate
    participant Engine as llama-server (router)
    participant NVMe as NVMe KV Tier (0700/0600)

    User->>Gate: /brain <new-model>
    Gate->>Gate: Drain or queue in-flight requests
    Gate->>Engine: Signal clean unload / spill-on-shutdown
    Engine->>Engine: Check allow_ssd_spill (VerifiedClean only; skip tainted/mtmd/short)
    Engine->>NVMe: Spill eligible resident prompts (within shutdown_max_mib & write budget)
    NVMe-->>Engine: Atomic commit + catalog update
    Engine->>Engine: Unload old model, load <new-model>
    Gate->>Engine: Next request for <new-model>
    Gate->>Gate: Emit X-Noevia-No-Persist: 1 unless VerifiedClean attested
    alt no_persist is false & valid lane-scoped hit
        Engine->>NVMe: Lookup salted lane+prefix key under <new-model> sig
        NVMe-->>Engine: Stream KV + RS + checkpoints (validated / AEAD-verified)
        Engine-->>User: Resume generation (skip cold prefill)
    else no_persist is true / miss / mismatch / corrupt / tainted
        Engine-->>User: Clean cold prefill fallback
    end
```

---

## 7. Expected Latency vs Cold Re-Prefill

Derived from the measured `qwen4exp` (`q8_0` KV) state formula `76.5 + (N × 13.281 / 1024) + 12.25` MiB and observed solo prefill rates (`~716 tok/s` average 0→95K; `~583 tok/s` qualified at 200K). NVMe transfer numbers assume **1.5–3.0 GiB/s** sustained sequential read (typical PCIe Gen3/Gen4 NVMe; to be measured on the inference host in a future authorized A/B).

| Context | Raw State (no ckpts) | State + 2 ckpts | Est. NVMe Restore (1.5–3.0 GiB/s) | Cold Re-Prefill Time | Est. Speedup |
|---:|---:|---:|---:|---:|---:|
| **32K** (32,768 tok) | ~514 MiB | ~680 MiB | ~0.23–0.45 s | ~35–45 s | **~80–190×** |
| **100K** (102,400 tok) | ~1,417 MiB | ~1,589 MiB | ~0.53–1.06 s | ~140–170 s | **~130–320×** |
| **200K** (204,800 tok) | ~2,745 MiB | ~2,917 MiB | ~0.97–1.94 s | ~350 s | **~180–360×** |

*Note:* Host-to-GPU upload adds ~0.1–0.5 s over PCIe depending on copy path; total restore remains **two orders of magnitude faster** than cold prefill. Until a checkpoint cap CLI flag exists (today capped at `kMaxBundleCheckpoints = 64`), saving full 32-checkpoint sets instead of 2 strategic checkpoints adds ~0.8–2.1 GiB per 100K–200K entry — which also exceeds the default `--ssd-kv-shutdown-max-mib 1024` limit (Section 3).

---

## 8. Failure Modes, Observability & Mitigations

| Failure Mode | Impact | Mitigation |
|---|---|---|
| **Accidental `--cache-disk` / `--slot-save-path`** | Unconditional Diary/sealed context spill ignoring `X-Noevia-No-Persist` | Hard prohibition + fail-closed startup guard refusing `-cdisk`, `--cache-disk`, `LLAMA_ARG_CACHE_DISK`, `--slot-save-path`, `LLAMA_ARG_SLOT_SAVE_PATH` |
| **Corrupt or truncated file** (power loss, bit rot) | Garbage outputs or crash if unchecked | Atomic write + `fsync` + CRC32C (bit rot) + bounds check; refuse entry, delete bad entry, fall back to cold prefill |
| **Malicious slab/catalog tampering** | Silent KV-cache poisoning steering outputs | CRC32C does **not** defend against forgery; add keyed MAC / AEAD with key outside cache dir (Section 9) |
| **Full disk / sparse `ENOSPC`** | Failed writes or impacting host `/` | Hardcoded floor today is only **64 MiB** (`mflashkv_slab.h:26`) with sparse `ftruncate`; replace with configurable floor, fail soft (never abort inference) |
| **Version skew / subdir collision** | Numerical drift, crash, or wiping sibling config's slab | Complete `CacheSignature` (Section 2) + key `sub_dir_` on `SHA256(CacheSignature)` instead of 64-bit `model_sha256` prefix |
| **Concurrent writer / stale lock** | Torn catalog or double spill | Exclusive `flock` per model signature subdir; fail-closed disable tier if lock cannot be acquired |
| **Taint/restore/header bug** | Diary context restored or spilled to NVMe | Fail-closed `INFERENCE_GATE_EMIT_NO_PERSIST=1` until audited `VerifiedClean`, fix `try_restore_slot`/`copy_prefix_to`/`has_no_persist_header`/`has_mtmd` gaps |
| **Cross-lane probing / budget DoS** | Timing oracle on `user` prefixes; slab eviction or write-budget exhaustion | Partition prefix key and write budgets by gate-authenticated `lane`/`trust_domain` (+ `tenant_id`) |
| **Excessive NVMe wear** | Premature SSD degradation | Minimum token threshold (`>= 2048`), hourly/daily write budgets, spill only on eviction/shutdown (not every turn) |

### Observability & Invariant Alerting (Numeric/Enum Only)

The engine currently tracks internal atomics (`saves_`, `spills_dropped_`, `hits_`, `misses_`, `tokens_reused_`, `no_persist_erases_`; `server-ssd-kv.h:1422-1427`) but does **not** export them to `/metrics`.

- **Strict content-free rule:** Metrics and logs MUST contain only numeric counters and fixed reason enums — **never** prompt text, token IDs, raw prefix keys, or salts.
- **Required `/metrics` counters (paired with PR #4424 `INFERENCE_GATE_LOG_CACHE_STATS`):** `ssd_kv_saves_ok`, `ssd_kv_saves_dropped`, `ssd_kv_hits`, `ssd_kv_misses`, `ssd_kv_tokens_reused`, `ssd_kv_no_persist_erases`, `ssd_kv_integrity_failures`, `ssd_kv_purge_failures`, `ssd_kv_circuit_open`, `ssd_kv_budget_remaining_bytes`.
- **Invariant alerts:**
  - **CRITICAL:** `ssd_kv_saves_ok > 0` (or slab/catalog write activity) while `INFERENCE_GATE_EMIT_NO_PERSIST=1`.
  - **HIGH:** Any `ssd_kv_purge_failures > 0` or `ssd_kv_circuit_open == 1`.
  - **WARN:** Sustained `ssd_kv_integrity_failures > 0` (potential corruption or tampering) or `ssd_kv_saves_dropped` spikes.

---

## 9. Security Review Points

### Threat Model

Although `MFlashKV` v6 stores **no raw `int32_t` token IDs** on disk, saved **KV and recurrent state tensors are invertible / vulnerable to prompt reconstruction attacks** and MUST be classified as **equivalent in sensitivity to plaintext chat history**.

Relevant threats:
1. **Other local users / compromised sibling containers:** Mitigated by `0700` dirs, `0600` files, `O_NOFOLLOW`, strict UID checks even under root (gap today), failing closed on loose existing modes (gap today), and mounting the cache dir **only** into `llama-server` (never into web, Hermes, or backup containers).
2. **Diary / sealed data exfiltration:** Mitigated by default-deny `INFERENCE_GATE_EMIT_NO_PERSIST=1`, audited credential-bound/signed `VerifiedClean` attestation (never negative taint), 24 h server-side tenant taint backstop, fixing `try_restore_slot`/`copy_prefix_to`/`has_mtmd`/header-parsing gaps, never caching `has_mtmd` or short prompts, and banning `--cache-disk` / `--slot-save-path`.
3. **Cross-lane prefix oracle & write-budget DoS (single-owner deployment):** Single-owner Noevia already runs distinct trust lanes (`user`, `hermes-agent`, `n8n`, `background`) against the same engine. Without authenticated `lane`/`trust_domain` (and `tenant_id`) in the prefix key and quotas, a lower-trust or prompt-injected lane can probe whether `user` sent a prefix via prefill latency / `cache_n` (**an online timing oracle unaffected by the per-slab salt**) and can evict `user` entries or exhaust global write budgets.
4. **Offline prompt-existence oracle:** Mitigated against attackers without the salt file by the per-slab random 256-bit salt (`0600`, rotated on purge — gap today for active subdir).
5. **Malicious KV-slab tampering / poisoning:** **Unmitigated by CRC32C** (`kv_prefix_index.cpp:62-71`). An attacker with write access to the cache mount or a backup restore can recompute CRC32C and silently steer outputs. Requires keyed MAC / AEAD with key stored outside the slab directory.
6. **Physical disk theft / decommissioned NVMe & unencrypted backups:** **Unmitigated by app-layer permissions alone** while host storage and pre-v1.0 backups remain unencrypted (`#3586`).
7. **Direct loopback / gate bypass:** Engine `allow_ssd_spill` defaults to `true` (`server-slot-sched.h:36, 46`). Mitigate via strict loopback network isolation plus a fail-closed engine flag (e.g., `--ssd-kv-require-allow` where `allow_ssd_spill` defaults to `false`).

### Encryption-at-Rest & Backup Exclusion (Pre-v1.0)

Consistent with the project's pre-v1.0 stance that backups stay unencrypted until v1.0 (`#3586`):
- Persistent NVMe KV caching MUST remain **default-OFF** until explicitly opted in by the owner and all Enable Gates pass.
- **Enforced backup exclusion (mandatory pre-enable):** Place `<nvme-cache-root>/kv-cache/` on a dedicated non-snapshotted, non-backed-up path containing `CACHEDIR.TAG`, and add an automated check verifying that Nextcloud, offsite backup jobs, `diary-backup`, and host filesystem snapshot configs all exclude it.
- **AEAD at rest (strongly recommended pre-enable, mandatory for v1.0):** Wrap every persisted entry and catalog with per-entry AEAD (e.g., AES-256-GCM / XChaCha20-Poly1305) using a key stored outside the NVMe cache directory (RAM/tmpfs/OS keyring). This simultaneously defeats KV-slab poisoning and enables true crypto-shredding.

### Deletion, Purge Gaps & Erase Caveats

- **Mandatory wipe triggers:** (1) user chat deletion / mark-private, (2) **24 h tenant-taint activation**, (3) **Diary lock/seal events**, (4) owner-requested global purge.
- **Current engine purge gaps (must fix before enable):**
  - **Active-subdir salt not rotated & slab not unlinked:** Neither `--ssd-kv-purge-on-start` (`server-ssd-kv.h:667-671`) nor `POST /slots/ssd-kv/purge` (`server-ssd-kv.h:1199-1234`, `kv_checkpoint_bridge.cpp:1805-1827`) rotates `mflashkv.salt` for the active model subdir (only sibling subdirs unlink `mflashkv.salt` at `server-ssd-kv.h:505`), and the active subdir calls `slab_.purge_and_retruncate()` (`mflashkv_slab.cpp:526-538`), keeping `mflashkv.slab` re-truncated to full size rather than verifying zero `.slab` files.
  - **Admin route blocked by gate:** `rs/crates/inference-admission/src/classify.rs:76-94` refuses `/slots*` with `403 path_not_allowed`. Wire an admin-authenticated purge route through the gate (or host-local admin socket). Do **not** rely on sending a synthetic `X-Noevia-No-Persist: 1` inference request (it triggers generation and fails when the model is unloaded/sleeping).
- **Physical & COW/snapshot erasure caveat:**
  - On SSDs with wear leveling, `unlink` / `ftruncate` does not guarantee immediate physical block erasure.
  - On **copy-on-write (COW) filesystems (btrfs/ZFS/APFS)** and **LVM/filesystem snapshots**, hole-punching (`FALLOC_FL_PUNCH_HOLE`) or zero-overwrite leaves erased KV data readable in old extents and snapshots.
  - Therefore, `<nvme-cache-root>/kv-cache/` MUST NOT reside on snapshotted storage, and true immediate erasure requires **AEAD key destruction (crypto-shredding)**.

---

## 10. Enable Gates (ALL Required Before Any Live Enable)

Even after this design note merges, **none** of `--ssd-kv-dir`, `--ssd-kv-spill-on-shutdown`, or selective persistence may be enabled in production until **all 10** gates below are implemented and verified:

1. **Disposable-sandbox 0-slab spill test:** Run real `llama-server --ssd-kv-dir` + `--ssd-kv-spill-on-shutdown` on synthetic prompts with `INFERENCE_GATE_EMIT_NO_PERSIST=1` (and direct `X-Noevia-No-Persist: 1`) across RAM cache eviction, `sleep-idle-seconds` sleep/wake, and clean shutdown; prove **0 slab writes / 0 catalog entries**.
2. **Audited credential-bound / signed `VerifiedClean` signal:** Implement and security-audit a positive clean attestation between trusted producers (`noevia-server`/web and authenticated Hermes `lane_proxy.py` with Diary-bridge taint tracking) and `noevia-inference-gate` — bound to caller credential, request/prompt digest, lane, and short expiry/nonce; checking full turn history, Diary tool/space/project normalization, RAG/memory/Diary-reference provenance, untrusted tool-output policy, and the 24 h server-side tenant taint backstop; failing closed to `X-Noevia-No-Persist: 1` on any error or missing/invalid attestation.
3. **`--cache-disk` startup refusal guard:** Add a hard startup/config check in the engine wrapper and deployment config validator refusing to start if `--cache-disk`, `-cdisk`, `LLAMA_ARG_CACHE_DISK`, `--slot-save-path`, or `LLAMA_ARG_SLOT_SAVE_PATH` is configured.
4. **Engine taint, restore, header & `has_mtmd` fixes:**
   - Skip `ssd_kv_tier->try_restore_slot()` when `task.params.no_persist` is true (`server-context.cpp:3705-3746`).
   - Propagate `other.prompt.allow_ssd_spill = other.prompt.allow_ssd_spill && prompt.allow_ssd_spill` (and trim checkpoints to `<= n_tokens`) in `copy_prefix_to()` (`server-context.cpp:943-959`).
   - Harden `has_no_persist_header()` (`server-ssd-kv.h:68-81`) to trim whitespace, split comma-joined multi-headers, and fail closed on non-empty malformed values (and add a fail-closed `--ssd-kv-require-allow` mode where `allow_ssd_spill` defaults to `false`).
   - Ensure `has_mtmd` + `no_persist` does not silently leave prior text-only prefixes persisted on NVMe.
5. **Lane/tenant key partitioning:** Partition `PrefixKey` (and write-budget quotas) by gate-authenticated `lane` / `trust_domain` (and `tenant_id`) so lower-trust lanes cannot timing-probe, hit, or evict `user` slabs.
6. **Complete `CacheSignature` & subdir keying:** Add `split_mode`, `tensor_split`, `yarn_orig_ctx`, `n_gpu_layers`, `main_gpu`, `no_kv_offload`, and draft KV params (`n_ctx_draft`, draft `cache_type_k/v`, draft `kv_overrides`/`control_vectors`/`lora_adapters`) to `CacheSignature`, and key `sub_dir_` on `SHA256(CacheSignature)` instead of 64-bit `model_sha256[0..8]`.
7. **Active-subdir salt rotation & admin purge route:** Rotate `mflashkv.salt` on active-subdir purge (`--ssd-kv-purge-on-start` and `POST /slots/ssd-kv/purge`), wire an admin-authenticated purge route through the gate (or host-local admin socket) for wipe-on-taint / wipe-on-Diary-lock / user deletion, and ensure `--ssd-kv-purge-on-start` is never left enabled across `sleep-idle-seconds` wake cycles.
8. **AEAD at rest + crypto-shredding (strongly recommended pre-enable, mandatory for v1.0):** Replace CRC32C-only checks with per-entry/catalog AEAD (e.g., AES-256-GCM / XChaCha20-Poly1305) using a key stored outside the NVMe cache dir (RAM/tmpfs/OS keyring) to defeat KV-slab poisoning and enable crypto-shredding on wear-leveled / COW storage.
9. **Enforced backup exclusion (pre-v1.0 `#3586`):** Place `<nvme-cache-root>/kv-cache/` on a dedicated non-snapshotted, non-backed-up path with `CACHEDIR.TAG`, and add an automated check verifying Nextcloud, offsite backup, `diary-backup`, and host snapshot configs exclude it.
10. **Capacity & permission hardening:** Replace the hardcoded 64 MiB free-space floor with a configurable margin, align `--ssd-kv-shutdown-max-mib` with 100K–200K entry sizes (or add the checkpoint cap), enforce UID ownership checks even when `geteuid() == 0`, fail closed on loose existing file modes instead of silently `fchmod`-ing, and verify ancestor directory permissions and non-symlink invariants.

---

## 11. Rollout & Safe Rollback Sequence (Future Authorized Work)

1. Complete and verify all 10 Enable Gates in Section 10.
2. Run interleaved A/B on the inference host (median of 3, synthetic data only, `GPU CLAIM`/`RELEASE`, strict VRAM floor `>= 1.5 GiB` per GPU): warm 96K → sleep/restart → restore, verifying bit-exact `temperature=0` parity, actual NVMe restore latency, and numeric-only `/metrics` counters.
3. Keep `--ssd-kv-dir` opt-in behind an explicit owner decision. Never leave `--ssd-kv-purge-on-start` set alongside `--ssd-kv-dir` in router mode with `sleep-idle-seconds`, because waking from sleep calls `load_model()` → `tier->init()` (`server-context.cpp:1359-1375, 1959`) and wipes the cache on every sleep wake.
4. **Safe rollback sequence** (note: `--ssd-kv-purge-on-start` is a **silent no-op** when `--ssd-kv-dir` is unset because `server-context.cpp:1944` skips `ssd_kv_tier` initialization):
   1. Force `INFERENCE_GATE_EMIT_NO_PERSIST=1`, drain in-flight requests, and purge via the admin purge route (or stop the inference engine cleanly).
   2. Remove `--ssd-kv-dir`, `--ssd-kv-spill-on-shutdown`, and `--ssd-kv-purge-on-start` from config/env, and **stop/restart the engine WITHOUT `--ssd-kv-dir` before** Step 4.3 deletes the cache directory (essential if Step 4.1 used the admin purge route instead of stopping the engine, so no running router/child process retains open unlinked slab/lock FDs or recreates the directory on a subsequent model load or sleep wake).
   3. Delete `<nvme-cache-root>/kv-cache/` — note the standing `DELETE=0` rule means deleting a cache directory requires its own explicit check/approval before execution — and **assert zero** `.slab`, `.catalog`, `.salt`, `.budget`, or `.tmp` files remain (never report rollback complete on error).

---

## 12. Follow-Ups (Non-Blocking)

1. **Generic public naming:** Private engine repository references have been removed from this note and replaced with generic "the inference engine" phrasing.
2. **Checkpoint persistence cap (`--ssd-kv-max-checkpoints`):** Add an explicit CLI cap (e.g., 1–2 strategic checkpoints) if keeping persisted 100K–200K entries at ~1.6–2.9 GiB (instead of +0.8–2.1 GiB for 32 checkpoints) is desired, and verify hybrid/recurrent rewind parity in A/B testing.
3. **Numeric-only `/metrics` & invariant alerts:** Export `ssd_kv_*` counters from engine `/metrics` (paired with PR #4424 `INFERENCE_GATE_LOG_CACHE_STATS`) and wire alerts for `ssd_kv_saves_ok > 0` while `INFERENCE_GATE_EMIT_NO_PERSIST=1`, purge failures, and circuit-breaker trips.
4. **Temp-file race hardening:** Replace unlink-then-`O_CREAT | O_EXCL` on fixed `.tmp` filenames (`kv_checkpoint_bridge.cpp`, `server-ssd-kv.h`) with `O_TMPFILE` or randomized per-call temp filenames.
5. **Multimodal OCR/caption taint inheritance:** Ensure text extracted from private images (OCR/captions) later sent as text-only turns (`has_mtmd == false`) inherits the image's taint status in `VerifiedClean` provenance checks.
6. **Round-2 review residuals (applied in this revision):** Gate #3 startup-refusal guard now explicitly lists `LLAMA_ARG_SLOT_SAVE_PATH` (`arg.cpp:4016`, `R2-N1`); Section 11 Step 4 requires restarting the engine without `--ssd-kv-dir` before deleting `<nvme-cache-root>/kv-cache/` and notes the standing `DELETE=0` check (`R2-N2`); cited `kv_checkpoint_bridge.cpp` spans updated to `:1277-1328` and `:1336-1337` against engine commit `ebf8478d0f8e6ea7b0069fbc7ecd35d81e42d3d9` (`R2-N3`).
