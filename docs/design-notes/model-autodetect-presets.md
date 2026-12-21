# Model Autodetect & Known-Good Preset Registry

Phase 1 design note for automatic detection and safe derivation of per-model engine
(`models.ini`) and Hermes (`config.yaml`) settings. **Production-affecting changes ship
default-OFF**: nothing in this change edits live configs, loads a model, touches a GPU, or
restarts any service.

## Goal

When switching between qualified models, operators should not have to hand-tune `ctx-size`,
KV format, `parallel`, `kv-unified`, `tensor-split`, draft settings, tiered-KV flags,
`slot_pin`, or Hermes `context_length` and `compression.model_thresholds`.

This slice delivers:

1. **One versioned registry file** — [model-presets.toml](../../deploy/presets/model-presets.toml)
   holding only measured or owner-specified values, each with provenance and engine image.
2. **A bounded Rust CLI tool** — `rs/bins/model-presets` (`model-presets`) that reads GGUF
   header metadata only (never weights), matches the registry, verifies safety invariants and
   the `>= 1,536 MiB` (`1.5 GiB`) per-GPU VRAM floor, and prints derived `models.ini` + Hermes
   values (dry-run by default; opt-in `--apply` writes atomically with backup and validation).
3. **Tests** covering schema validation, matching, unknown models, `pending_qualification`
   refusals, structural mismatch refusals, VRAM floor violations, tiered-KV architecture
   refusals (`qwen4exp`), KV math, dry-run, and idempotent `--apply` with backups.

## Registry Schema (`schema_version = 1`)

Source of truth: `deploy/presets/model-presets.toml` (strict TOML, `deny_unknown_fields`).

- **`[defaults]`**:
  - `vram_floor_mib`: must be finite and `>= 1536.0` (1.5 GiB per GPU floor).
  - `physical_vram_ceiling_mib`: positive per-GPU ceilings (currently `[16303.0, 16303.0]`).
  - `conservative_note`: message emitted when refusing an unknown model.
- **`[capabilities]`**:
  - `tiered_kv_validated_arches`: explicit allowlist (currently `["nemochonk"]`, matching
    `llama_kv_tiered_arch_supported()` in the engine's `llama-kv-paged.h`).
  - `tiered_kv_required_head_count_kv`: required single-head KV constraint (`1`, matching
    `llama_kv_paged_sparse_fa_kv_heads_ok()`).
- **`[[models]]`**:
  - `id`: unique preset / `models.ini` section identifier.
  - `status`: `active`, `pending_qualification`, or `retired`. Only `active` presets may be
    applied.
  - `aliases`: model names or filename stems that map to this preset (unique across `active`
    entries).
  - `[models.match]`: structural GGUF header fingerprint (`arch`, `block_count`,
    `context_length`, `embedding_length`, `head_count`, `head_count_kv`, `key_length`,
    `value_length`, optional `full_attention_interval`, `expert_count`, `expert_used_count`,
    `nextn_predict_layers`, `has_indexer`, `indexer_key_length`). Matching never trusts
    `general.name` (several models ship generic names like `Official` or `Bf16`) and never
    guesses from `general.architecture` alone (e.g. `Qwen4-35B-A3B` and `Qwen3.8-Flash-Next`
    both report `qwen4exp`).
  - `[models.engine]`: engine flags rendered to `models.ini`, plus proxy-side `slot_pin`
    (refused when `parallel == 1`) and optional `[models.engine.tiered_kv]` (allowed only
    when architecture and `head_count_kv` pass `[capabilities]`). Raw tiered-KV keys inside
    `[models.engine.env]` are rejected so they cannot bypass the capability gate.
  - `[models.hermes]`: `context_length` (must equal `engine.ctx_size`), `threshold_key`, and
    `compression_threshold` (strictly in `(0.0, 1.0)`).
  - `[models.measured_vram]` (optional): recorded `startup_free_mib`, `peak_vram_mib`, and
    `ubatch_size` from a real boot log.
  - `[models.provenance]`: non-empty `validated_image`, `evidence_ref`, and `notes`.

### Seeded Entries

| Preset ID | Status | Arch / Layers | `ctx-size` / KV | `parallel` / `slot_pin` | Hermes threshold | Tiered KV |
|---|---|---|---|---|---|---|
| `NemoChonk-Nano-95B-A7B-Preview-MXFP4_MOE` | `active` | `nemochonk` / 41 | `1048576` / `q8_0` | `1` / none | `NemoChonk: 0.38` | `hot_cells=[131072,524288]` |
| `Qwen4-35B-A3B-Unbound-v1.4-Q4_K_M` | `active` | `qwen4exp` / 41 | `131072` / `f16` | `2` (`kv-unified`) / `1` | `Qwen4-35B: 0.50` | off (refused) |
| `Qwen4-35B-A3B-Unbound-v1.4-Q4_K_M-262k-q8` | `pending_qualification` | `qwen4exp` / 41 | `262144` / `q8_0` | `2` (`kv-unified`) / `1` | `Qwen4-35B: 0.50` | off (refused) |
| `Qwen3.8-Flash-Next-GSQ-RCO-abliterated-IQ3_XXS` | `active` | `qwen4exp` / 48 | `262144` / `f16` | `1` / none | `Flash-Next: 0.57` | off (refused) |

NemoChonk's measured live headroom on `autoengine-llama:strata-75342c44-bcff1e6678e3` is
`1,783.5 MiB` (GPU 0) and `2,043.3 MiB` (GPU 1) free against startup-free VRAM
`[16179.0, 16224.0]` MiB at `ubatch=256`.

## Detection & Safety Flow

```mermaid
flowchart TD
  A["GGUF file path (+ optional --name)"] --> B["Read header metadata only\n(gguf crate, 64 MiB cap)"]
  B --> C{"Alias in registry?"}
  C -- "No" --> U["Refuse (exit 2):\nunknown model, no preset;\nretain models.ini defaults"]
  C -- "Yes" --> D{"Structural header\nmatches spec?"}
  D -- "No" --> M["Refuse (exit 2):\nstructural_mismatch"]
  D -- "Yes" --> E{"status == active?"}
  E -- "No" --> P["Refuse (exit 2):\npending_qualification / retired"]
  E -- "Yes" --> F{"tiered_kv allowed\nfor arch & head_count_kv?"}
  F -- "No" --> T["Refuse (exit 2):\ntiered_kv_refused"]
  F -- "Yes" --> G{"VRAM headroom\n>= 1,536 MiB / GPU?"}
  G -- "No / missing" --> V["Refuse (exit 2):\nvram_refused (fail-closed)"]
  G -- "Yes" --> H["Render models.ini section\n+ Hermes values + diff"]
  H --> I{"--apply passed?"}
  I -- "No (default)" --> J["Dry-run output (exit 0)\nno files modified"]
  I -- "Yes" --> K["Backup (.bak-<unix>), atomic write,\nre-read & validate (no restart)"]
```

## Safety Rules

1. **Unknown model = refuse, never guess.** Reports `"unknown model, no preset"` and directs
   operators to keep conservative defaults already in `models.ini`.
2. **VRAM floor = `>= 1,536 MiB` (`1.5 GiB`) per GPU.** Matches `vram_preflight.py --strict`:
   - `effective_limit[i] = min(startup_free_mib[i], physical_vram_ceiling_mib[i])` when
     startup-free VRAM is supplied, else `physical_vram_ceiling_mib[i]`.
   - Estimated peaks scale compute-buffer headroom above `ubatch=256` by `+1,024 MiB` on
     GPU 0 and `+512 MiB` on peer GPUs per 256-token step.
   - Missing or non-finite peak VRAM **fails closed** (`VRAM_HEADROOM_MISSING`).
3. **Tiered KV allowlist.** Only `nemochonk` with `head_count_kv == 1` may carry tiered-KV
   flags. `qwen4exp` (both `Qwen4-35B-A3B` and `Qwen3.8-Flash-Next`, `head_count_kv == 2`)
   is refused at schema load time, render time, and in the engine itself.
4. **KV quantization floor.** Automatic presets reject types below Q5 (`q4_0`, `q4_1`, etc.).
5. **No silent YaRN.** `engine.ctx_size` must not exceed `match.context_length`.
6. **Single-slot `slot_pin` guard.** `slot_pin` is refused when `parallel == 1` and must be
   `< parallel` otherwise.
7. **INI integrity.** `update_models_ini` rejects duplicate sections, duplicate keys within a
   section, keys outside sections, empty values, and CR bytes before and after writing.
8. **Hybrid KV estimator note.** During live inspection, `vram_preflight.py` treated scalar
   `qwen4exp.attention.head_count_kv = 2` as active on all 40 trunk layers instead of using
   `full_attention_interval = 4` (10 full-attention trunk layers + 1 MTP layer). The Rust
   estimator in `model-presets` honors `full_attention_interval` (giving `3,168.0 MiB` total
   KV at `131K f16` instead of `~7,040 MiB`, and matching NemoChonk's exact `[816.0, 2040.0]`
   MiB). Because Qwen4's static peak VRAM was not recorded in `vram_preflight_qwen4.json`
   (`NO_GPU_BUFFERS_PARSED`), Qwen4 stays fail-closed unless `--peak-vram-mib` is supplied.

## What Is NOT Automated Yet

- Live edits to the serving `models.ini`, Hermes `config.yaml`, or proxy `NV_LANE_SLOT_MAP`
  remain gated release steps.
- Router reload / container restart, GPU lock acquisition, and `eval20` / speed / recall
  qualification are **not** performed by `model-presets`.
- Automatic promotion of `pending_qualification` presets (such as `Qwen4 262K q8_0`) is
  intentionally blocked until live boot VRAM and speed checks pass.

## Next Phase (Phase 2)

1. Capture clean startup-free peak VRAM logs for `Qwen4-35B-A3B` (131K `f16` live) and
   update `vram_preflight.py` to honor `full_attention_interval` for hybrid architectures.
2. Qualify `Qwen4-35B-A3B` at `262K q8_0` (VRAM headroom `>= 1.5 GiB`/GPU, speed check,
   tune `compression.model_thresholds.Qwen4-35B` if needed) before flipping its status from
   `pending_qualification` to `active`.
3. Wire `model-presets inspect --json` (read-only first) into model-switch preflight and
   autotune calibration (`rs/bins/noevia-model-manager` / `deploy/tools/models-ini-apply.py`),
   keeping live apply and restart behind the existing gated release flow.
4. Derive proxy-side `NV_LANE_SLOT_MAP` entries directly from `hermes.slot_pin` when
   generating Hermes lane overrides.
