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
   values (dry-run by default; opt-in `--apply` writes atomically with non-clobbering backups,
   mode preservation, symlink refusal, directory `fsync`, post-write validation, and rollback).
3. **Tests** covering schema validation, matching, unknown models, `pending_qualification`
   refusals, structural mismatch refusals, VRAM floor enforcement and bypass regressions,
   tiered-KV architecture refusals (`qwen4exp`), newline/control-character injection, KV math,
   hostile GGUF headers, dry-run, and atomic `--apply` with backups, mode preservation, symlink
   refusal, multi-file rollback, and post-write re-validation rollback.

## Registry Schema (`schema_version = 1`)

Source of truth: `deploy/presets/model-presets.toml` (strict TOML, `deny_unknown_fields`).

- **`[defaults]`**:
  - `vram_floor_mib`: must be finite and in `[1536.0, 65536.0]` (1.5 GiB per GPU hard minimum).
  - `physical_vram_ceiling_mib`: finite per-GPU ceilings in `(0, 65536.0]` (currently `[16303.0, 16303.0]`).
  - `conservative_note`: non-empty message (no control chars/BOM) emitted when refusing an unknown model.
- **`[capabilities]`**:
  - `tiered_kv_validated_arches`: explicit allowlist (currently `["nemochonk"]`, matching
    `llama_kv_tiered_arch_supported()` in the engine's `llama-kv-paged.h`).
  - `tiered_kv_required_head_count_kv`: required single-head KV constraint (`1`, matching
    `llama_kv_paged_sparse_fa_kv_heads_ok()`).
- **`[[models]]`**:
  - `id`: unique preset / `models.ini` section identifier matching `^[A-Za-z0-9_./:*-]{1,200}$`.
  - `status`: `active`, `pending_qualification`, or `retired`. Only `active` presets may be
    applied.
  - `aliases`: model names or filename stems that map to this preset (unique across **all**
    entries regardless of status).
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
    `[models.engine.env]` are rejected **case-insensitively on the parsed struct** at both
    schema load time and render time. Env keys must match `^[A-Za-z_][A-Za-z0-9_]{0,119}$`;
    all string fields and env values reject control characters (`\n`, `\r`, `\0`, etc.) and BOM.
  - `[models.hermes]`: `context_length` (must equal `engine.ctx_size`), `threshold_key`
    (`^[A-Za-z0-9_.-]{1,120}$`), and `compression_threshold` (strictly in `(0.0, 1.0)`).
  - `[models.measured_vram]` (optional): recorded `startup_free_mib`, `peak_vram_mib` (finite,
    in `(0, 65536.0]`, length matching `defaults.physical_vram_ceiling_mib`), and `ubatch_size`.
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

Note: `Qwen3.8-Flash-Next-GSQ-RCO-abliterated-IQ3_XXS` mirrors all 32 `env.*` keys and 5
sampling keys from `deploy/models.d/Qwen3.8-Flash-Next-GSQ-RCO-abliterated-IQ3_XXS.256k.ini`.
`deploy/models.d/Qwen4-35B-A3B-abliterated-UD-Q4_K_XL.131k.ini` is a different quant/layout
(`parallel=1`) and intentionally not equated with the `Unbound-v1.4-Q4_K_M` (`parallel=2`) entry.

## Detection & Safety Flow

```mermaid
flowchart TD
  A["GGUF file path (+ optional --name)"] --> B["Read header metadata only\n(regular file, v2/v3, 64 MiB cap)"]
  B --> C{"Alias in registry?"}
  C -- "No" --> U["Refuse (exit 2):\nunknown model, no preset;\nretain models.ini defaults"]
  C -- "Yes" --> D{"Structural header\nmatches spec?"}
  D -- "No" --> M["Refuse (exit 2):\nstructural_mismatch"]
  D -- "Yes" --> E{"status == active?"}
  E -- "No" --> P["Refuse (exit 2):\npending_qualification / retired"]
  E -- "Yes" --> F{"Parsed struct passes\ntiered-KV + charset checks?"}
  F -- "No" --> T["Refuse (exit 2):\ntiered_kv_refused"]
  F -- "Yes" --> G{"Per-GPU VRAM headroom\n>= floor (>= 1,536 MiB)?"}
  G -- "No / missing / NaN" --> V["Refuse (exit 2):\nvram_refused (fail-closed)"]
  G -- "Yes" --> H["Render models.ini section\n+ Hermes values + diff"]
  H --> I{"--apply passed?"}
  I -- "No (default)" --> J["Dry-run output (exit 0)\nno files modified"]
  I -- "Yes" --> K["Refuse symlinks, preserve mode,\nunique O_EXCL backups, atomic write,\nfsync file+dir, re-read & validate\n(rollback all on failure; no restart)"]
```

## Safety Rules

1. **Unknown model = refuse, never guess.** Reports `"unknown model, no preset"` and directs
   operators to keep conservative defaults already in `models.ini`.
2. **VRAM floor = hard minimum `1,536 MiB` (`1.5 GiB`) per GPU.**
   - `--min-headroom-mib` may only raise the floor (values `< 1536`, `0`, negative, `NaN`, or
     `inf` are rejected with exit code 2); library calls clamp up to `1,536.0 MiB`.
   - `--physical-ceiling-mib` and all registry VRAM floats must be finite and in `(0, 65536.0]`.
   - `startup_free_mib` and `peak_vram_mib` lengths must both equal `physical_ceiling_mib.len()`.
   - When `--peak-vram-mib` is passed without `--startup-free-mib`, `preset.measured_vram.startup_free_mib`
     is retained; when both are absent, the check **fails closed** (`VRAM_STARTUP_FREE_MISSING`)
     instead of falling back to `physical_ceiling_mib`.
   - `checked_min` rejects `NaN` explicitly rather than relying on `f64::min`.
   - Headroom comparisons use **unrounded** `f64` values (`1535.96 MiB < 1536.00 MiB` fails).
   - Measured peak VRAM scales upward conservatively when `preset.engine.ubatch_size > measured_vram.ubatch_size`
     (`+1,024 MiB` GPU 0, `+512 MiB` peer GPUs per 256-token step).
3. **Tiered KV allowlist & injection prevention.** Only `nemochonk` with `head_count_kv == 1`
   may carry tiered-KV flags. Allow/deny checks run case-insensitively on the parsed struct
   (`engine.env` map and `engine.tiered_kv`), never on rendered text. Control characters
   (`\n`, `\r`, `\0`, etc.) and BOM are rejected across all registry string fields, env keys,
   env values, INI lines, and YAML lines; env values containing whitespace or comment/quote
   characters are double-quoted with backslash escaping.
4. **KV quantization floor.** Automatic presets reject types below Q5 (`q4_0`, `q4_1`, etc.).
5. **No silent YaRN.** `engine.ctx_size` must not exceed `match.context_length`.
6. **Single-slot `slot_pin` guard.** `slot_pin` is refused when `parallel == 1` and must be
   `< parallel` otherwise.
7. **Safe atomic `--apply` (symlink policy: refuse).**
   - Symlinks and non-regular files are **refused** via `fs::symlink_metadata` (chosen over
     following symlinks so `--apply` cannot be redirected to unintended files).
   - Target file mode is preserved on both the temp file and backup via `OpenOptionsExt::mode`
     (fallback `0o600` on non-Unix) and never widened.
   - Backups use unique nanosecond + sequence names (`<file>.bak-<secs>-<nanos>-<seq>`) opened
     with `O_CREAT | O_EXCL` (`create_new(true)`), so same-second runs never clobber.
   - Temp files use an RAII guard that removes them on every failure path.
   - Backups, temp files, and parent directories (after rename) are all `fsync`ed.
   - Multi-file `--apply` validates, checks symlinks, backs up, and stages all targets before
     committing any rename; if any write, commit, or post-write re-validation fails, all
     committed targets are rolled back atomically from their backups and a clear error with
     rollback status is returned.
8. **INI & Hermes YAML integrity.** `update_models_ini` and `validate_models_ini` both trim
   section headers consistently, enforce case-insensitive section/key uniqueness, reject
   control chars/BOM, and check key/section charsets. `update_hermes_yaml` strips inline `#`
   comments, matches exact keys, and preserves >2-decimal threshold precision.
   `validate_hermes_yaml` checks exact section membership (`model.context_length` and
   `compression.model_thresholds.<key>`) and rejects duplicate top-level blocks.
9. **GGUF header safety & known limitations.** `read_gguf_profile` requires a regular file,
   GGUF version 2 or 3, and rejects `_tensor_params_error` (e.g. implausible `tensor_count`).
   Note: `crates/gguf`'s single-pass `per_layer_len` requires `block_count` before a
   `head_count_kv` array (fails closed otherwise). Header-only structural matching cannot
   prevent a crafted file from forging all 13 metadata fields identically without a content
   digest.
10. **Hybrid KV estimator note.** `estimate_kv_mib_per_gpu` is informational only: it honors
    `full_attention_interval = 4` (`10` trunk + `1` MTP = `11` layers, `3,168.0 MiB` at
    `131K f16`) and `split_mode` (`layer`, `tensor`, `none`), and matches NemoChonk's exact
    `[816.0, 2040.0]` MiB, but does not yet model external draft model KV/weights
    (`draft-dflash2`, external `draft-mtp`) or `mmproj` offload.

## Review Round 1 Remediation (Finding ID → Fix → Test)

| ID | Summary | Fix | Regression Test(s) |
|---|---|---|---|
| H1 | VRAM floor bypasses (`--min-headroom-mib`, single-GPU `--peak-vram-mib`, dropped `startup_free_mib`, unbounded ceiling, `NaN` in `f64::min`) | Hard minimum `1536.0` MiB (CLI rejects `< 1536`/NaN/inf/<=0; lib clamps up); require `peaks.len() == sf.len() == ceiling.len()`; retain `measured_vram.startup_free_mib` or fail closed (`VRAM_STARTUP_FREE_MISSING`); bound ceiling to `(0, 65536.0]`; reject NaN/inf/negative/zero in all registry & CLI floats; `checked_min` | `vram_floor_cannot_be_lowered_or_bypassed_via_cli`, `vram_retains_measured_startup_free_and_fails_closed_when_missing`, `vram_rejects_nan_inf_negative_in_registry_and_library` |
| H2 | Newline/control-char injection in registry `env` and rendered strings | Reject control chars & BOM across all registry strings, env keys/values, INI, and YAML; strict charsets for `id`, env keys, `threshold_key`; case-insensitive `TIERED_KV_ENV_KEYS` check on parsed struct in both `validate_registry` and `render_models_ini_section`; safe quoting helper `format_ini_env_value` | `rejects_newline_control_and_charset_injection_in_registry_and_render` |
| H3 | `--apply` mode widening, backup collision, symlink handling, temp leak, missing dir `fsync`, non-atomic multi-file apply | Refuse symlinks & non-regular targets; preserve exact source mode on temp & backup (`OpenOptionsExt::mode`); unique nanosecond+seq `O_EXCL` backups & temp files; RAII `TempFileGuard`; `sync_all` on backup, temp, and parent dir; 3-phase `apply_files_with_backup` with rollback of committed files and post-write re-validation rollback | `apply_preserves_mode_avoids_backup_collision_refuses_symlink_and_cleans_tmp`, `apply_multifile_rolls_back_on_second_file_failure`, `apply_post_write_revalidation_failure_rolls_back_from_backup` |
| M4 | VRAM rounding off-by-0.05 MiB, `measured_vram` ubatch mismatch, `split_mode` estimator gaps | Unrounded `raw_free >= req` check; `scale_measured_peaks` upward when `engine.ubatch_size > mv.ubatch_size`; support `split_mode = "none"` and `"tensor"`; document informational-only draft/`mmproj` scope | `vram_unrounded_floor_boundary_and_ubatch_scaling_and_split_mode` |
| M5 | Flash-Next registry drift vs `models.d/...256k.ini` | Synced all 32 `env.*` keys and 5 sampling keys from `.256k.ini`; clarified Qwen4 `UD-Q4_K_XL.131k.ini` provenance note | `flash_next_preset_synced_with_models_d_ini` |
| M6 | Hermes YAML inline comment duplicate, weak substring validator, `{:.2}` truncation | `strip_yaml_inline_comment` + exact key match; `format_threshold` preserves precision; structural `validate_hermes_yaml` | `hermes_yaml_inline_comment_precision_and_structural_validator` |
| M7 | Alias collision across `active` and `pending_qualification`/`retired` | Enforce alias uniqueness across all preset statuses | `registry_rejects_alias_collision_across_all_statuses` |
| M8 | Test coverage gaps & surviving mutant `M3a` | Added 13 regression tests; `Cell`-counted validator test proves post-write call runs and rolls back on failure (kills `M3a`) | `apply_post_write_revalidation_failure_rolls_back_from_backup` (+ all new tests) |
| L9 | GGUF `version = 999`, `tensor_count = u64::MAX`, directory check | Require `meta.is_file()`, GGUF version `2 | 3`, reject `_tensor_params_error`; documented ordering & header-only forgery notes | `gguf_header_rejects_hostile_and_malformed_inputs` |
| L10 | INI bracket whitespace & case-sensitivity mismatch | Shared `parse_ini_section_header` (trimmed, optional inline comment) and case-insensitive `seen_sections` / matching | `ini_bracket_whitespace_case_insensitive_and_json_errors` |
| L11 | Case-sensitive `TIERED_KV_ENV_KEYS` & plain-text `fail()` under `--json` | `is_tiered_kv_env_key` uses `eq_ignore_ascii_case`; early `--json` scan emits JSON error reports on stdout | `rejects_newline_control_and_charset_injection_in_registry_and_render`, `ini_bracket_whitespace_case_insensitive_and_json_errors` |
| L12 | Design note rollback wording & test temp-dir cleanup | Updated rollback wording & symlink policy; RAII `TempDir` with `Drop` cleanup and unique nanos+seq | All temp-using tests |

## What Is NOT Automated Yet

- Live edits to the serving `models.ini`, Hermes `config.yaml`, or proxy `NV_LANE_SLOT_MAP`
  remain gated release steps.
- Router reload / container restart, GPU lock acquisition, and `eval20` / speed / recall
  qualification are **not** performed by `model-presets`.
- Automatic promotion of `pending_qualification` presets (such as `Qwen4 262K q8_0`) is
  intentionally blocked until live boot VRAM and speed checks pass.

## Next Phase (Phase 2) & Open-Question Addendum

Answers to Round 1 author-phase open questions:

- **(a) Qwen4 peak VRAM:** Capture `Qwen4-35B-A3B` live static peak VRAM and startup-free VRAM
  from the 262K qualification lane boot log (separate from this PR; no live boot or GPU touch
  here). Until recorded in `measured_vram`, `model-presets` fails closed unless both
  `--peak-vram-mib` and `--startup-free-mib` are supplied.
- **(b) `vram_preflight.py` hybrid-KV alignment:** Align `vram_preflight.py`'s hybrid-KV
  estimate with the Rust estimator (`full_attention_interval = 4`, yielding 10 trunk + 1 MTP
  layers rather than 40) in a **separate follow-up PR**, not this one.

Additional Phase 2 steps:

1. Qualify `Qwen4-35B-A3B` at `262K q8_0` (VRAM headroom `>= 1.5 GiB`/GPU, speed check,
   tune `compression.model_thresholds.Qwen4-35B` if needed) before flipping its status from
   `pending_qualification` to `active`.
2. Wire `model-presets inspect --json` (read-only first) into model-switch preflight and
   autotune calibration (`rs/bins/noevia-model-manager` / `deploy/tools/models-ini-apply.py`),
   keeping live apply and restart behind the existing gated release flow.
3. Derive proxy-side `NV_LANE_SLOT_MAP` entries directly from `hermes.slot_pin` when
   generating Hermes lane overrides.
