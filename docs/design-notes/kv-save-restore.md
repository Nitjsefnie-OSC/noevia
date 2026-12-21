# Design Note: Persistent NVMe KV Cache Save / Restore

**Status:** Design only (no live config or engine changes).  
**Scope:** Evaluating persistent NVMe KV/state save and restore across model swaps and `sleep-idle-seconds` unloads on the inference host, without risking private or Diary-derived context.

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

The inference engine binary already compiles an opt-in NVMe cold-spill tier (`MFlashKV`, `--ssd-kv-dir`) alongside `--cache-disk` and `--slot-save-path`, and supports `X-Noevia-No-Persist: 1|true|yes` opt-out. This note specifies the contract, key format, safety gates, swap flow, and security posture required before enabling persistent KV storage on the inference host.

---

## 2. Format & Cache Key

We recommend building on the engine's existing `MFlashKV` format (versioned slab + catalog inside a per-model subdirectory, 4 KiB-aligned entries, optional `direct_io`) rather than maintaining ad-hoc `--slot-save-path` files, because `MFlashKV` already enforces atomic `O_NOFOLLOW | O_EXCL` writes, per-model directory locking (`flock`), write-budget caps, and `no_persist` cancellation.

### Required Compatibility Signature (Key)

Every persisted entry MUST be bound to the SHA-256 digest of a canonical compatibility signature covering **all** fields that affect numerical equivalence:

| Field | Purpose | Already in `MFlashKV` `CacheSignature`? |
|---|---|---|
| Full SHA-256 of every model GGUF shard | Prevents cross-model or re-quantized restore | Yes |
| Draft model SHA-256 (or none) | Ensures speculative draft state matches | Yes |
| LoRA adapters & control vectors (paths/hashes + scales) | Ensures adapted weights match | Yes |
| `engine_build_id` | Invalidates entries on engine upgrade/kernel change | Yes |
| `n_layer`, `n_embd`, `n_head`, `n_head_kv`, `n_swa` | Rejects geometry mismatch | Yes |
| `n_ctx`, `n_seq_max` | Rejects context-window mismatch | Yes |
| `kv_type_k`, `kv_type_v` | Rejects KV quantization mismatch (e.g., `q8_0` vs `f16`) | Yes |
| RoPE / YaRN scaling parameters (`freq_base`, `freq_scale`, `yarn_*`) | Rejects positional-encoding mismatch | Yes |
| `kv_unified`, `swa_full`, `flash_attn`, `has_draft` flags | Rejects memory-layout mismatch | Yes |
| **`split_mode` & `tensor_split`** | Prevents restoring state produced under a different GPU split | **Gap — add before enabling** |
| **Multimodal projector (`mmproj`) SHA-256** | If multimodal caching is ever allowed | N/A (currently skipped) |

### Entry Key

Each entry within a model's signature directory is keyed by:

```text
entry_key = HMAC-SHA256(per_slab_256bit_salt, canonical_token_ids[0..L])
```

- Using a **per-slab random 256-bit salt** (`0600`, generated on slab init) prevents offline dictionary probing of whether a known prompt prefix is present in the catalog.
- **Checkpoints policy:** Persist at most 1–2 strategic checkpoints per entry (e.g., end-of-system-prefix and near-end-of-prompt) rather than up to 32 mid-prompt checkpoints, saving ~40–45% disk space and write wear while avoiding `FULL_REPROC` on hybrid/recurrent architectures.

---

## 3. Storage Location, Permissions & Eviction

- **Location:** Dedicated NVMe directory outside all Diary paths, model stores, and backup roots — conceptually `<nvme-cache-root>/kv-cache/<sig-prefix>/`.
  - Never placed inside any mounted Diary data directory.
  - Never placed inside model weights directories or backup/sync targets.
  - Excluded from Nextcloud / automated backup jobs.
- **Permissions:**
  - Base and per-signature directories: **`0700`**, owned by the inference service account only; refuse startup if permissions are looser or path contains a symlink (`O_NOFOLLOW`).
  - All slab, catalog, salt, lock, and budget files: **`0600`**, opened with `O_NOFOLLOW | O_CLOEXEC` (temp files created with `O_CREAT | O_EXCL`).
- **Size Cap & LRU:**
  - Hard cap per deployment (initial proposal: **16 GiB** total slab via `--ssd-kv-max-mib`, `--ssd-kv-max-entry-mib 4096` to accommodate one 200K entry).
  - Hourly/daily write budgets enforced globally across models (e.g., `--ssd-kv-budget-gib-hour`, `--ssd-kv-budget-gib-day`) to protect NVMe endurance.
  - TTL expiry (e.g., `--ssd-kv-ttl-sec 86400` = 24 h).
  - **Strict ownership:** LRU eviction operates **exclusively** on catalog-tracked entries inside `<nvme-cache-root>/kv-cache/<sig-prefix>/`. The engine never deletes, scans, or modifies model stores, backups, or sibling directories.

---

## 4. What Is NEVER Saved (Taint & Opt-Out Contract)

A KV cache encodes the exact hidden representation of prior prompt tokens. Therefore, **anything derived from sealed or Diary-sourced context MUST NEVER hit NVMe**.

### Never-Persist Categories

1. **Diary-tainted sessions:** Any conversation/turn that called a Diary tool, received Diary-bridged content, or lives in the Diary space.
2. **Explicit opt-out / sealed sessions:** Any request marked ephemeral/private/no-persist by the user or client policy.
3. **Multimodal (`has_mtmd`) prompts:** Currently skipped by `MFlashKV` until `mmproj` signature folding and image-token scrubbing are separately reviewed.
4. **Short prompts** (`< --ssd-kv-min-tokens`, e.g., `< 2048` tokens): Not worth disk I/O or privacy exposure; cold prefill takes <2 s.

### How the Engine Knows (Fail-Closed Taint Flag)

The existing engine contract already recognizes:

```http
X-Noevia-No-Persist: 1
```

On receipt, `llama-server`:
1. Marks `slot.prompt.allow_ssd_spill = false` (prevents both current save and future idle/shutdown spill).
2. Cancels any queued spill whose token sequence contains the tainted prompt prefix.
3. Erases any already-saved NVMe entry whose prefix matches the tainted request.

**Required gate & proxy changes (before enabling NVMe KV):**
- `noevia-inference-gate` currently strips all caller `x-noevia-*` headers before forwarding upstream. It must be updated (behind a default-OFF flag) to:
  1. Never trust a client to *clear* taint.
  2. Emit `X-Noevia-No-Persist: 1` whenever the session carries a server-side `tainted` bit (set on the first Diary tool result or sealed-space turn and sticky for the entire session lifetime, including retries and compaction).
- The Hermes lane proxy must similarly emit `X-Noevia-No-Persist: 1` unconditionally on any lane session that has accessed the Diary bridge (and keep caller `x-noevia-*` stripped).
- **Default-safe rule:** If taint state is unknown or unavailable due to an error, emit `X-Noevia-No-Persist: 1` (fail closed).

---

## 5. Restore Validation

On every candidate restore, the engine MUST validate and **refuse (fall back to clean prefill)** on any mismatch:

1. **Signature match:** Exact equality of the full compatibility signature (including `model_sha256`, `engine_build_id`, `n_ctx`, `kv_type_k`, `kv_type_v`, `split_mode`/`tensor_split`, RoPE/YaRN parameters, and flags).
2. **Integrity check:** Per-entry checksum (CRC32C or SHA-256) verified over the header, token array, KV/RS payload, and checkpoint payload before copying into live memory.
3. **Token-prefix equality:** Exact `memcmp` of cached `int32_t` token IDs against the incoming prompt prefix (never trusting hash-only equality).
4. **Bounds check:** `n_tokens <= n_ctx`, valid `pos_min`/`pos_max`, checkpoint count `<= n_ctx_checkpoints`, payload sizes matching expected geometry.
5. **Taint check:** Re-check the in-memory opt-out filter before promoting an entry into a slot; never restore into a slot tagged `no_persist` if policy forbids cross-contamination.
6. **Clean fallback:** Any validation failure logs a content-free reason code, deletes/quarantines the bad entry, increments a failure counter, and proceeds with normal cold prefill — never crashing or returning garbage logits.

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
    Engine->>Engine: Check allow_ssd_spill (skip tainted/mtmd/short)
    Engine->>NVMe: Spill eligible resident prompts (within budget)
    NVMe-->>Engine: Atomic commit + catalog update
    Engine->>Engine: Unload old model, load <new-model>
    Gate->>Engine: Next request for <new-model>
    Engine->>NVMe: Lookup salted token-prefix key under <new-model> sig
    alt Valid hit & not tainted
        NVMe-->>Engine: Stream KV + RS + checkpoints (validated)
        Engine-->>User: Resume generation (skip cold prefill)
    else Miss / mismatch / corrupt / tainted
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

*Note:* Host-to-GPU upload adds ~0.1–0.5 s over PCIe depending on copy path; total restore remains **two orders of magnitude faster** than cold prefill. Saving full 32-checkpoint sets instead of 2 strategic checkpoints adds ~0.8–2.1 GiB per 100K–200K entry.

---

## 8. Failure Modes & Mitigations

| Failure Mode | Impact | Mitigation |
|---|---|---|
| **Corrupt or truncated file** (power loss, bit rot) | Garbage outputs or crash if unchecked | Atomic write + `fsync` + checksum + bounds check; refuse entry, delete bad entry, fall back to cold prefill |
| **Full disk / quota reached** | Failed writes or impacting host `/` | Dedicated cap (`--ssd-kv-max-mib`), pre-check free space floor (e.g., ≥ 20 GiB free), fail soft by skipping spill (never abort inference) |
| **Version skew** (new engine build, different `tensor_split`, updated model shard) | Numerical drift or segfault | Full `CacheSignature` mismatch refuses restore cleanly; old signature subdirs pruned by TTL/LRU or `--ssd-kv-purge-on-start` |
| **Concurrent writer / stale lock** | Torn catalog or double spill | Exclusive `flock` per model signature subdir; fail-closed disable tier if lock cannot be acquired |
| **Taint propagation bug** | Diary context spilled to NVMe | Fail-closed default (`X-Noevia-No-Persist: 1` when taint state unknown), sticky session taint, unit/sandbox verification before live enable |
| **Excessive NVMe wear** | Premature SSD degradation | Minimum token threshold (`>= 2048`), hourly/daily write budgets, spill only on eviction/shutdown (not every turn) |

---

## 9. Security Review Points

### Threat Model

A saved KV cache + token ID array is a **high-sensitivity copy of private conversation context**. Although raw KV tensors are not human-readable plaintext, they are stored alongside the exact prompt `int32_t` token IDs (which trivially detokenize back into the full conversation with the model's tokenizer). Treat NVMe KV files as **equivalent in sensitivity to plaintext chat history**.

Relevant threats:
1. **Other local users / compromised sibling containers:** Mitigated by `0700` dirs, `0600` files, `O_NOFOLLOW`, and mounting the cache dir **only** into `llama-server` (never into web, Hermes, or backup containers).
2. **Diary data exfiltration across the sealed boundary:** Mitigated by sticky session taint + gate-emitted `X-Noevia-No-Persist: 1` + immediate prefix-matched erase of any prior matching entry + never caching `has_mtmd` or short prompts.
3. **Physical disk theft / decommissioned NVMe:** **Unmitigated by app-layer permissions alone** while the inference host disk/backup storage remains unencrypted.
4. **Prompt-existence oracle:** Mitigated by per-slab random 256-bit HMAC salt on token-prefix keys.
5. **Cross-user prefix leakage:** Single-owner local deployment today; for multi-user setups, the HMAC key must incorporate a per-tenant ID so User B cannot probe or hit User A's cached prefix.

### Encryption-at-Rest Stance (Pre-v1.0)

Consistent with the project's pre-v1.0 stance that backups are unencrypted until v1.0:
- Persistent NVMe KV caching MUST remain **default-OFF** until explicitly opted in by the owner.
- Before v1.0 disk encryption lands, **only non-Diary, non-sealed sessions** may spill, and the cache directory MUST be excluded from backups/snapshots/sync.
- For v1.0, either host-level LUKS full-disk encryption OR per-entry AEAD (e.g., AES-256-GCM / XChaCha20-Poly1305 with a key held outside the NVMe slab, wiped on purge) should wrap every persisted entry.

### Deletion on Request

Users must be able to purge cached KV state cleanly:
1. **Per-session purge:** Deleting a chat or marking it private sends an admin/internal erase request (or synthetic `X-Noevia-No-Persist: 1` header with the prefix) to drop matching entries from RAM and NVMe and tombstone the key.
2. **Global purge:** Admin endpoint / restart with `--ssd-kv-purge-on-start` wipes all slabs and catalogs under `<nvme-cache-root>/kv-cache/`, regenerates per-slab 256-bit salts, and verifies zero remaining `.slab` / `.catalog` files (never reporting success on error).
3. **Zero-copy erase caveat:** On SSDs with wear leveling, `unlink` does not guarantee immediate physical block erasure; pre-v1.0 documentation must state this clearly (crypto-shredding via AEAD key destruction solves this in v1.0).

---

## 10. Rollout & Verification Checklist (Future Authorized Work)

1. Land gate/proxy taint-aware `X-Noevia-No-Persist: 1` emission (default-OFF flag, unit + sandbox tests).
2. Add `split_mode` / `tensor_split` to `MFlashKV` `CacheSignature` in `llama-strata-sycl` (plus verify `has_mtmd` stays skipped and checkpoint cap option works).
3. Run interleaved A/B on the inference host (median of 3, synthetic data only, `GPU CLAIM`/`RELEASE`, strict VRAM floor `>= 1.5 GiB` per GPU): warm 96K → sleep/restart → restore, verifying bit-exact `temperature=0` parity and actual NVMe restore latency.
4. Keep `--ssd-kv-dir` opt-in with rollback = unset `--ssd-kv-dir` + `--ssd-kv-purge-on-start` + delete `<nvme-cache-root>/kv-cache/`.
