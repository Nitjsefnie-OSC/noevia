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
| `Qwen4-35B-A3B-Unbound-v1.4-Q4_K_M` | `superseded` (by `...-262k-q8`) | `qwen4exp` / 41 | `131072` / `f16` | `2` (`kv-unified`) / `1` | `Qwen4-35B: 0.50` | off (refused) |
| `Qwen4-35B-A3B-Unbound-v1.4-Q4_K_M-262k-q8` | `active` | `qwen4exp` / 41 | `262144` / `q8_0` | `2` (`kv-unified`) / `1` | `Qwen4-35B: 0.50` | off (refused) |
| `Qwen3.8-Flash-Next-GSQ-RCO-abliterated-IQ3_XXS` | `active` | `qwen4exp` / 48 | `262144` / `f16` | `1` / none | `Flash-Next: 0.57` | off (refused) |

NemoChonk's measured live headroom on `autoengine-llama:strata-75342c44-bcff1e6678e3` is
`1,783.5 MiB` (GPU 0) and `2,043.3 MiB` (GPU 1) free against startup-free VRAM
`[16179.0, 16224.0]` MiB at `ubatch=256`.

Qwen4-35B-A3B `262k-q8` is **LIVE and `active`** on `autoengine-llama:strata-75342c44-bcff1e6678e3`
(`ctx-size = 262144`, `cache-type-k/v = q8_0`, `cache-type-k/v-draft = f16`, `parallel = 2`,
`kv-unified = true`, `tensor-split = 46,54`, `ubatch-size = 512`, `no-mmproj-offload = true`,
`slot_pin = 1`, no tiered KV). Measured headroom:

- Live boot (`live_vram_preflight.json`): startup-free `[16179.0, 16224.0]` MiB, peak
  `[14129.52, 14022.38]` MiB, free **`[2049.5, 2201.6]` MiB**.
- Saturated qualification run (`sat245k_summary.json`, `251,601` tokens): DRM free before
  `[2035.9, 1975.4]` MiB, after saturation **`[1946.7, 1824.5]` MiB** (min `1824.5 >= 1536.0`);
  `vram_preflight --strict` **`[2091.5, 2220.6]` MiB** (`graph_reallocs = 0`).
- When no CLI VRAM override is passed, `model-presets inspect` enforces the `>= 1,536 MiB` floor
  on both `startup_free_mib - peak_vram_mib` and `measured_vram.saturated_free_drm_mib`.

The previous `131K f16` Qwen4 entry (`Qwen4-35B-A3B-Unbound-v1.4-Q4_K_M`) is marked
`status = "superseded"` with `superseded_by = "Qwen4-35B-A3B-Unbound-v1.4-Q4_K_M-262k-q8"`.
It is retained for rollback reference only and refused by default unless `--allow-superseded`
is passed explicitly (`pending_qualification` and `retired` remain unconditionally refused).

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
10. **Hybrid KV estimator note (corrected in Phase 2a r2).** `estimate_kv_mib_per_gpu` is
    **informational only** — measured figures in `[models.measured_vram]` remain the gating
    numbers. In Phase 2a r1, the earlier claim that the estimator was "conservative +214.75 MiB"
    was **incorrect**: the indexer term omitted `head_count_kv` (under-counting indexer KV by
    2× on `hkv=2` models, giving −476.0 MiB on GPU 0 for 262K `q8_0` and −53.25 MiB total for
    131K `f16`), and it modeled a phantom full-size built-in MTP layer under `draft-dflash2`.
    In r2, `estimate_kv_mib_per_gpu` multiplies indexer KV by `head_count_kv`, skips the built-in
    MTP layer under `draft-dflash2` while adding the observed external DFlash2 draft KV
    (`5` layers, `hkv=2`, `key/value=128`, `2176` cells/seq = `21.25 MiB` at `parallel=2`,
    floored at `f16` bytes/elem), splits layers over `total_layers + 1` matching `llama.cpp`,
    and rounds UP to 2 decimals (`round2_ceil`). Exact agreement against all three live boot logs:
    - `live_boot_262k.log` (`262K q8_0`, `46/54` → 5/5 split): `[1700.0, 1721.25]` (total `3,421.25 MiB`, Δ `0.00`).
    - `parity_131k_f16.log` (`131K f16`, `45/55` → 4/6 split): `[1280.0, 1941.25]` (total `3,221.25 MiB`, Δ `0.00`).
    - `parity_131k_q8.log` (`131K q8_0`, `46/54` → 5/5 split): `[850.0, 871.25]` (total `1,721.25 MiB`, Δ `0.00`).
    - NemoChonk (`1M q8_0`, `hkv=1`, `46/54` → 4/5 split): `[816.0, 2040.0]` (unchanged).
    - Flash-Next (`262K f16`, `hkv=2`, 12 trunk, no `nextn`, `50/50` → 6/6 split): `[3840.0, 3840.0]`.
    Does not model model weights, compute scratch buffers, or `mmproj` offload; always gate on
    `[models.measured_vram]`.
    **Known `vram_preflight.py` gap (follow-up `sbstndalton/noevia#4420`):**
    `tools/auto-optimize/vram_preflight.py` lives **outside this repository** (in the separate
    tooling repo) and is intentionally unchanged by this PR.
11. **Hermes `< 512K` compression-floor caveat.** Unpatched Hermes applies a raise-only `0.75`
    floor to models with `context_length < 524,288` (`~196,608` tokens for `262K` models), so
    the owner's `Qwen4-35B: 0.50` (`~131,072` tokens) and `Flash-Next: 0.57` (`~149,422` tokens)
    are **not yet honoured** at runtime. Until the per-model `model_threshold_tokens` patch
    exists, `model-presets` emits `hermes_threshold_honoured: false` warnings in both dry-run
    text and JSON output for any model below `512K` whose configured threshold is below `0.75`.
12. **Render-only `NV_LANE_SLOT_MAP` & read-only Hermes check mode.**
    - `derive_nv_lane_slot_map` emits `<preset_id>=<slot_pin>` (default-OFF, render only) for
      multi-slot presets with `slot_pin` set (e.g. `Qwen4-35B-A3B-Unbound-v1.4-Q4_K_M-262k-q8=1`).
    - `model-presets check-hermes --registry <path> --hermes-config <path> [--model <id>] [--json]`
      performs a read-only comparison of a Hermes `config.yaml` against active registry entries
      to flag stale mirrors (e.g. Flash-Next `context_length: 131072` vs registry `262144` or
      missing/drifted `compression.model_thresholds.*` keys) without writing anything.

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

## Review Round 2 Remediation (r3: Finding ID → Fix → Test)

| ID | Summary | Fix | Regression Test(s) |
|---|---|---|---|
| **R2-H1** | `U+2028`/`U+2029`/bidi/format chars bypassed `has_control_or_bom`; unvalidated string fields & missing `LLAMA_KV_TIERED_*` prefix guard | Expanded `is_forbidden_format_or_control` to cover `U+2028`/`U+2029`/`U+0085`, bidi controls (`U+061C`, `U+200E..=200F`, `U+202A..=202E`, `U+2066..=2069`), zero-width/format/tag chars, and BOM across all registry strings, keys, aliases, and section IDs; added strict `SplitMode` enum (`none` / `layer` / `tensor`) with no unknown fallback; validated token fields (`is_safe_ini_token`) and value/path fields (`is_safe_ini_value_field`); added case-insensitive trimmed `LLAMA_KV_TIERED_*` prefix check to `is_tiered_kv_env_key` | `r3_unicode_format_bidi_split_mode_prefix_and_case_dup_env_rejected` |
| **R2-H2** | Pre-apply `read_to_string` hung on FIFOs & followed symlinks; parent-dir symlinks & TOCTOU remained in `--apply` | Added `read_regular_file_utf8` using Unix `rustix` `openat` component walk (`O_DIRECTORY`, `O_NOFOLLOW`, `O_CLOEXEC`, refusing `..` and handling `ELOOP` / `ENOTDIR`+`statat` for symlinked parent dirs) and leaf open with `O_NOFOLLOW`, `O_NONBLOCK`, `O_CLOEXEC`, `fstat` regular + `nlink == 1` + size cap (`16 MiB`), and bounded fd read (used in both dry-run and `--apply`); `apply_files_with_backup_pinned` verifies `(dev, ino)` across Phase 1 → 2 → 3, stages backups/temps in the verified `dir_fd` with `fchmod`/`fsync`, re-verifies identity before `renameat`, reopens on `dir_fd` post-write checking `(tmp_dev, tmp_ino)` & mode, and uses RAII `OwnedDirFileGuard` (`unlinkat`) to eliminate Phase 2 backup/temp leaks | `r3_fifo_symlink_parent_hardlink_and_swap_race_refused`, `apply_preserves_mode_avoids_backup_collision_refuses_symlink_and_cleans_tmp` |
| **R2-M3** | Hermes YAML updater clobbered nested `context_length`, duplicated quoted keys, and misparsed tabs | Tracked direct child indent (`model_child_indent`, `comp_child_indent`, `mt_child_indent`) in both `update_hermes_yaml` and `validate_hermes_yaml`; added `split_yaml_key_val` and `unquote_yaml_key` so quoted keys (`"NemoChonk"` / `'NemoChonk'`) update in place without duplication; added `has_yaml_tab_indent` so tab-indented lines are never treated as indent 0 and fail validation | `r3_hermes_yaml_nested_ctx_quoted_key_and_tabs` |
| **R2-M4** | `validate_models_ini` rejected `\t` and empty `key =` values allowed by `deploy/tools/check-models-ini.py` | Added `has_ini_control_or_bom` (allows `\t`, still rejects `\r`, `\n`, `\0`, `U+0085`, `U+2028`/`U+2029`, bidi, zero-width, format, BOM); allowed empty values (`key =`); enforced single numeric `version = <1..=6 digits>` before first section; added `fold_ini_key` matching `check-models-ini.py` aliases case-insensitively | `r3_models_ini_accepts_tabs_and_empty_values_and_folds_aliases` |
| **R2-M5** | Multi-file rollback test covered Phase 2 only; Flash-Next test spot-checked 10 substrings | Added deterministic Phase 3 multi-file rollback test (item 1 commits, item 2 fails post-write validation, both restored to original bytes and `0o600` mode, zero leftover temp files) plus Phase 2 cleanup assertion (unused backup/temp removed on abort); updated `flash_next_preset_synced_with_models_d_ini` to parse and compare all 69 keys against `deploy/models.d/...256k.ini` | `r3_multifile_rollback_both_phases_and_checked_min_and_cli_flags`, `flash_next_preset_synced_with_models_d_ini` |
| **R2-L6** | Repeated `--min-headroom-mib` used last-wins; tiny/subnormal `peak_vram_mib` accepted | Added `set_once` rejecting repeated CLI value flags (including `--min-headroom-mib` and `--peak-vram-mib`) with exit code 2; added `is_valid_peak_vram_mib` requiring `is_normal()` and `[1.0, 65536.0]` in both CLI and `validate_registry` | `r3_multifile_rollback_both_phases_and_checked_min_and_cli_flags` |
| **R2-L7** | Hardlinks silently broken; `SIGXFSZ` bypassed `Drop`; Phase 2 `fs::read` error leaked earlier backup | Refused hardlinked targets (`st_nlink != 1`); read original bytes once from the verified Phase 1 fd (no Phase 2 `fs::read`) and wrapped earlier backups in `OwnedDirFileGuard` (`unlinkat`); documented `SIGXFSZ` residual (under `#![forbid(unsafe_code)]`, callers setting tight `RLIMIT_FSIZE` should ignore `SIGXFSZ` so writes fail with `EFBIG` and trigger RAII cleanup; original target remains intact because `renameat` has not run) | `r3_fifo_symlink_parent_hardlink_and_swap_race_refused`, `r3_multifile_rollback_both_phases_and_checked_min_and_cli_flags` |
| **R2-L8** | Duplicate-case `env` keys passed `check`; `indexer_chunk_q = 0` accepted; unknown `split_mode` / mismatched `tensor_split` fell back silently; unescaped control chars in GGUF arch | Rejected duplicate-case `env` keys in `validate_registry` and `render_models_ini_section`; rejected `tiered_kv.indexer_chunk_q == Some(0)`; made `estimate_kv_mib_per_gpu` return `None` on unknown `split_mode` or mismatched `tensor_split.len()`; rejected control/format chars in GGUF `general.architecture` and escaped all `HeaderError::Display` messages via `escape_control_chars` | `r3_unicode_format_bidi_split_mode_prefix_and_case_dup_env_rejected` |
| **R2-M1/M2** | Equivalent mutants `R2_M1` (`checked_min` NaN guard) and `R2_M2` (`is_symlink()` branch) survived in r2 | Exported `checked_min` and added a direct unit test on `NaN`/`inf` operands; tightened symlink tests to assert `"refusing symlink target"` specifically (distinguishing the `Errno::LOOP` branch from the non-regular `fstat` branch). Note: `verify_regular_stat`'s inner `FileType::Symlink` branch is unreachable defense-in-depth after `O_NOFOLLOW` open | `r3_multifile_rollback_both_phases_and_checked_min_and_cli_flags`, `apply_preserves_mode_avoids_backup_collision_refuses_symlink_and_cleans_tmp` |


### Phase 2a r2 Review Fixes (PR #4421)

| Finding | Fix | Test(s) |
|---|---|---|
| **H1** (`check-hermes` false OKs on 8 drifted/hostile YAML configs) | Replaced the lenient line scan in `compare_hermes_config` with a strict fail-closed YAML subset parser: rejects control/format/BOM/tabs, multi-doc markers/directives, nesting > `MAX_HERMES_YAML_DEPTH` (`32`), duplicate keys at ANY level, anchors/aliases/merge keys/tags/complex keys, flow-style/block-scalar/sequence values on checked keys, escape sequences in keys or matched values (no `.unwrap_or(val)` fallback), non-string keys and non-string `model.default`, and missing required sections/keys (`model`, `compression`, `compression.model_thresholds`, `model.default`, `model.context_length`). Evaluates Hermes' longest-match substring rule across every active preset's id and aliases (`threshold_override_mismatch`). Exit codes: `0` positively verified, `1` mismatch, `2` unparseable/unsafe input. | `r2_h1_check_hermes_rejects_all_8_repros_and_hostile_inputs`, `check_hermes_mode_flags_stale_mirror_without_writing` |
| **M1** (hybrid `qwen4exp` KV estimator 2× under-counts indexer KV & models phantom MTP layer under `draft-dflash2`) | Multiplied indexer term by `head_count_kv`; skipped built-in MTP layer for `draft-dflash2` and added observed external DFlash2 KV (`21.25 MiB` at `parallel=2`, floored at `f16`) on `spec_draft_device`; matched `llama.cpp`'s `(total_layers + 1)` layer-split boundary (5/5 for `46/54`, 4/6 for `45/55`, 4/5 for NemoChonk `46/54`); rounded UP (`round2_ceil`). Corrected design note ("+214.75 MiB conservative" removed; estimator is informational only, `[models.measured_vram]` gates). | `r2_m1_hybrid_qwen4exp_kv_estimator_matches_all_3_live_boot_logs`, `matches_all_active_models_and_derives_settings`, `vram_unrounded_floor_boundary_and_ubatch_scaling_and_split_mode` |
| **M2** (`saturated_free_drm_mib` skipped when `--startup-free-mib` passed; stale `min_free_vram_mib`) | Always enforces the floor across every available measurement (`startup_free_minus_peak`, `preflight_sat_free_mib`, `startup_free_drm_mib`, `saturated_free_drm_mib`) even when CLI flags are supplied; added `VramVerdict.min_free_source` and reports the true minimum across all checks (without masking non-finite values). | `r2_m2_vram_checks_never_skipped_and_report_true_minimum`, `qwen4_262k_q8_active_measured_vram_floor_and_hybrid_kv_fixture` |
| **L1** (`log-verbosity = 4` omitted; `min-p`/`presence-penalty` `0` vs `0.0`) | Added optional `EngineConfig.log_verbosity: Option<u32>` (default absent), rendered `log-verbosity = 4` on `Qwen4-35B-A3B-Unbound-v1.4-Q4_K_M-262k-q8`, and verified `min-p = 0` / `presence-penalty = 0` render identically to live `models.ini` (and tests compare numerically). | `r2_lows_log_verbosity_512k_boundary_slot_map_and_unicode_cf`, `qwen4_262k_q8_active_measured_vram_floor_and_hybrid_kv_fixture` |
| **L2** (`HERMES_SMALL_CTX_THRESHOLD_LIMIT` was `524,288` vs Hermes `512_000`) | Updated `HERMES_SMALL_CTX_THRESHOLD_LIMIT` to `512_000` (matching Hermes `agent/context_compressor.py`, constant `_SMALL_CTX_WINDOW_LIMIT = 512_000`); warning derives solely from this constant. | `r2_lows_log_verbosity_512k_boundary_slot_map_and_unicode_cf` |
| **L3** (`derive_nv_lane_slot_map` skipped `is_valid_section_id` on library path) | Added `is_valid_section_id(&preset.id)` and `has_control_or_bom(&preset.id)` guard inside `derive_nv_lane_slot_map` (rejects control chars, `=`, separators, Unicode). | `r2_lows_log_verbosity_512k_boundary_slot_map_and_unicode_cf` |
| **L4** (`vram_preflight.py` path points outside repo) | Clarified in section 10 and Phase 2a status that `tools/auto-optimize/vram_preflight.py` lives outside `sbstndalton/noevia` in the separate tooling repo. | Design note update |
| **L5** (remaining `#4420` follow-ups & unenumerated Unicode `Cf`/VS/Hangul-filler/NBSP/PUA) | Extended `is_forbidden_format_or_control` to reject NBSP (`U+00A0`), Hangul fillers (`U+115F..U+1160`, `U+3164`, `U+FFA0`), variation selectors (`U+FE00..U+FE0F`, `U+E0100..U+E01EF`), BMP/supp PUA (`U+E000..U+F8FF`, `U+F0000..U+FFFFD`, `U+100000..U+10FFFD`), and additional `Cf` format chars (`U+0600..U+0605`, `U+06DD`, `U+070F`, `U+0890..U+0891`, `U+08E2`, `U+17B4..U+17B5`, `U+110BD`, `U+110CD`, `U+13430..U+1343F`, `U+1BCA0..U+1BCA3`, `U+1D173..U+1D17A`). Remaining `#4420` items (rollback `bak_id` pinning, escaped key on `update_hermes_yaml` write path, `review-r3` Low 4 defense-in-depth notes, Phase 2b/2d/2e, and Hermes `model_threshold_tokens` patch) remain listed below. | `r2_lows_log_verbosity_512k_boundary_slot_map_and_unicode_cf` |

### Phase 2a r3 Review Fixes (PR #4421)

| Finding | Fix | Test(s) |
|---|---|---|
| **H1** (residual `check-hermes` false OKs: provider-scoped keys, unspaced `#`, YAML 1.1 octal leading zero) | Replaced deny-list checks in `compare_hermes_config` with **positive whitelisting of canonical line shapes**: `model.default`/`model.provider` match `^[A-Za-z0-9][A-Za-z0-9._:/+-]*$` (or simple `"..."`/`'...'` with no escapes/`#`), `model.context_length` and `compression.model_threshold_tokens.*` match `^[1-9][0-9]*$`, `compression.threshold` and `compression.model_thresholds.*` match `^(0|[1-9][0-9]*)\.[0-9]+$|^[01]$`, inline `#` comments strip only at column 0 or after an ASCII space (YAML §6.6), and quoted/unquoted `:` mapping splitting allows `local:Qwen4-35B: 0.90` without splitting inside the key. Implemented exact Hermes `agent/context_compressor.py` `_model_threshold_key_rank` / `resolve_model_threshold` ranking (case-sensitive substring match, trimmed lowercased scope, Unicode char count, lexicographic tie-breaking) and reject degenerate empty-scope/empty-substr keys (`"Qwen4-35B:"`, `":Qwen4-35B"`, `":"`) with exit code `2`. Also reject sexagesimal scalars (`1:30`), `=`, leading zeros, `.inf`/`.nan`, block scalars, and flow mappings (including on unrelated keys) with exit code `2`. | `r3_h1_provider_scoped_override_ranking_and_positive_whitelist` + 300+ variant PyYAML/`ruamel.yaml` differential corpus |
| **M1** (`check-hermes` returned `rc=1` on I/O, missing files, invalid UTF-8, UTF-16/32) | Mapped `ReadTargetError::Io` to exit code `2` in `run_check_hermes` (matching `ReadTargetError::Refused`) and updated the `main.rs` exit-code doc comment. | `r3_m1_check_hermes_io_and_encoding_errors_return_rc2` |
| **L1** (contradictory `VRAM: PASS ... 1824.5 >= 2100.0` text with `--min-headroom-mib` + `--peak-vram-mib`) | Recorded `VramVerdict.min_free_required_mib` for the exact floor applied to `min_free_source`; `emit_report` prints the applied floor and explicitly notes `startup_free floor=...` when they differ, refusing to print `PASS` if the applied floor is unmet. | `r3_l1_l2_l4_vram_text_gpu_mismatch_and_q4_0_error` |
| **L2** (wrong-length CLI overrides overwrote `min_free_vram_mib`/`min_free_source` from `None`) | Preserved `VRAM_GPU_COUNT_MISMATCH` failure state untouched (`min_free_vram_mib = None`, `min_free_source = None`) and gated extra-check updates on `verdict.min_free_vram_mib.is_some() || extra_failed`. | `r3_l1_l2_l4_vram_text_gpu_mismatch_and_q4_0_error` |
| **L3** (`k.len()` byte count vs Unicode code-point count) | Switched override ranking length to `.chars().count()` (matching Python `len()`) inside `model_threshold_key_rank` and audited all remaining `.len()` calls in `render.rs`. | `r3_h1_provider_scoped_override_ranking_and_positive_whitelist` |
| **L4** (hardcoded `draft-dflash2` geometry & silent `None` for `q4_0`) | Extracted named constants (`DFLASH2_DRAFT_LAYERS`, `DFLASH2_DRAFT_HEAD_COUNT_KV`, `DFLASH2_DRAFT_HEAD_DIM`, `DFLASH2_DRAFT_CELLS_PER_SEQ`), documented unmodeled RS/rotation buffers, labeled `EST_KV_MIB` output as informational only, and added `kv_bytes_per_elem_checked` / `estimate_kv_mib_per_gpu_checked` so `q4_0` fails loudly with an explicit unsupported-KV-type error. | `r3_l1_l2_l4_vram_text_gpu_mismatch_and_q4_0_error` |
| **L5** (surviving mutant `R2_M7_accept_dot_inf`, stale line ref, fail-closed doc note) | Added explicit `.inf`, `+.inf`, `-.inf`, `.nan`, `inf`, `nan` tests on `compression.model_thresholds` (kills `R2_M7_accept_dot_inf`), replaced the brittle `:1078` line ref with the constant name `_SMALL_CTX_WINDOW_LIMIT = 512_000`, and explicitly documented that unrelated block scalars (`|`, `>`) and flow mappings (`{...}`) return exit code `2`. | `r3_h1_provider_scoped_override_ranking_and_positive_whitelist` |

### Phase 2a r4 Review Fixes (PR #4421)

| Finding | Fix | Test(s) |
|---|---|---|
| **H1** (false OK on case-mismatched `model.default` across all 3 active presets & aliases) | Added `strip_gguf_ext` and `find_preset_by_name` helpers; in `compare_hermes_config`, `names_to_check` includes any case-insensitively matched `model.default` (including `.gguf`-suffixed aliases), and whenever `model_threshold_key_rank(&h.threshold_key, target_name, prov)` returns `None`, emits `threshold_key_unmatched` (`ok: false`, CLI `rc=1`) so Hermes' case-sensitive substring lookup falling back to `compression.threshold` is never reported OK. | `r4_h1_m1_m2_case_mismatch_model_override_and_auto_provider` |
| **M1** (`--model <active>` masked a superseded or different `model.default` as `rc=0`) | Chosen rule (documented on `compare_hermes_config`): when `--model` is passed, `config.yaml`'s `model.default` is still verified against the requested model. If `model.default` resolves to a superseded preset (without `--allow-superseded`) emits `superseded_model`; if `model.default` resolves to a different preset (or non-matching unknown name) than `--model` emits `model_default_mismatch` (`rc=1`, not `rc=2`, because the YAML is valid and readable). | `r4_h1_m1_m2_case_mismatch_model_override_and_auto_provider` |
| **M2** (`model.provider: auto` treated as a literal provider slug, downgrading scoped overrides to warnings) | Mirrored Hermes (`hermes_cli/runtime_provider.py`, `hermes_cli/main.py`): `"auto"` is the unresolved sentinel, so `found_provider == "auto"` (any case, quoted or unquoted) is handled identically to absent/empty (`""` plus every scope appearing in `compression.model_thresholds`). | `r4_h1_m1_m2_case_mismatch_model_override_and_auto_provider` |
| **L3 / layered-defense survivors** (`P2A_M7`, `R2_NEW_M1`, `R2_M2`, `R3_REV_M10`) | Added direct isolated `#[cfg(test)]` unit tests inside `render.rs` for `parse_canonical_threshold_key` (`P2A_M7`), `is_non_string_yaml_scalar` (`R2_NEW_M1`), and `parse_simple_quoted_scalar` (`R2_M2`) plus `strip_gguf_ext`; documented `if mt_sections > 1` (`R3_REV_M10`) as deliberate defense-in-depth behind the `YamlFrame` duplicate-key stack check. | `render::tests::*` |
| **L1 / L2 / L4** (tracked in `#4420`) | Cosmetic `temp = 1` vs `1.0` left unchanged (56/56 keys match numerically); `compression.model_threshold_tokens` remains syntax-only pending Hermes' patch; `compression.model_thresholds` comparison uses `<= 1e-12` tolerance. | — |

### Phase 2a r5 Review Fixes (PR #4421)

| Finding | Fix | Test(s) |
|---|---|---|
| **H1** (literal `model.provider` matching missed Hermes provider aliases, `custom:*`, and unconfigured fallback — 28 false OKs) | Removed the literal-provider suppression branch in `compare_hermes_config`: `check-hermes` now fails closed by construction, always evaluating `""` (bare keys only) plus every scope present in `compression.model_thresholds` regardless of `model.provider` (explicit, alias, `custom:*`, unknown, `"auto"`, empty, or absent). Emits an informational warning (not a verdict input) when `model.provider` is non-empty, without duplicating Hermes' provider-alias/fallback table. | `r5_h1_fail_closed_all_scopes_regardless_of_provider`, updated `r3_h1_provider_scoped_override_ranking_and_positive_whitelist`, `r4_h1_m1_m2_case_mismatch_model_override_and_auto_provider` |

## What Is NOT Automated Yet

- Live edits to the serving `models.ini`, Hermes `config.yaml`, or proxy `NV_LANE_SLOT_MAP`
  remain gated release steps.
- Router reload / container restart, GPU lock acquisition, and `eval20` / speed / recall
  qualification are **not** performed by `model-presets`.
- Automatic promotion of `pending_qualification` presets (such as `Qwen4 262K q8_0`) is
  intentionally blocked until live boot VRAM and speed checks pass.

## Phase 2a Status & Remaining Follow-ups (`sbstndalton/noevia#4420`)

Completed in Phase 2a (this PR):

- **(a) Qwen4 `262K q8_0` promoted to `active`:** live parameters, `measured_vram`
  (startup-free + saturated 251,601-token DRM free `[1946.7, 1824.5]` MiB and
  `vram_preflight --strict` `[2091.5, 2220.6]` MiB), and `superseded` rollback entry with
  `--allow-superseded` refusal guard.
- **(b) Hybrid `qwen4exp` KV fixture (Rust side):** corrected in r2 to include `head_count_kv`
  in indexer KV, model external `draft-dflash2` (`21.25 MiB` on `SYCL1`) instead of a phantom
  MTP layer, and match `llama.cpp`'s `(total_layers + 1)` split boundary — exact match across
  all three live boot logs (`[1700.0, 1721.25]` 262K `q8_0`, `[1280.0, 1941.25]` 131K `f16`,
  `[850.0, 871.25]` 131K `q8_0`). Informational only; `[models.measured_vram]` gates VRAM.
  `tools/auto-optimize/vram_preflight.py` lives outside this repository (separate tooling repo).
- **(c) Render-only `NV_LANE_SLOT_MAP` derivation:** emitted from `slot_pin` for multi-slot
  presets (default-OFF).
- **Hermes threshold warning & stale-mirror check mode:** `hermes_threshold_honoured: false`
  warning below `512K` until the per-model `model_threshold_tokens` patch lands, plus read-only
  `model-presets check-hermes`.

Remaining Phase 2 steps:

1. Align `tools/auto-optimize/vram_preflight.py` (in the separate tooling repo, outside
   `sbstndalton/noevia`) hybrid-KV estimate with `full_attention_interval = 4` and per-head
   indexer KV (`#4420`).
2. Add the per-model `model_threshold_tokens` patch in Hermes so `< 512K` thresholds (`0.50`
   Qwen4, `0.57` Flash-Next) are honoured instead of raised to `0.75`.
3. Wire `model-presets inspect --json` (read-only first) into model-switch preflight and
   autotune calibration (`rs/bins/noevia-model-manager` / `deploy/tools/models-ini-apply.py`),
   keeping live apply and restart behind the existing gated release flow.
4. Expose `/brain` front end and wire `NV_LANE_SLOT_MAP` once lane identifiers are finalized.
5. Remaining `#4420` items from `review-r3`: rollback `bak_id` pinning, escaped double-quoted
   YAML key handling on the `update_hermes_yaml` write path, and `review-r3` Low 4
   defense-in-depth notes.
