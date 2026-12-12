# models.d: reviewed models.ini sections

**Current target = 256k** (`*.256k.ini`, owner decision 2026-12-09: the native context, no YaRN, switched on after a 128k
recall test passes). **524k is parked** (it OOMs with the MTP draft, see "Parked" below); its files stay in this
directory as the documented attempt.

The live router file (`models.ini`, not in git) is changed only by applying a section file from here, so every
setting that reaches production is a reviewed commit on the default branch.

- `Qwen3.8-Flash-Next-GSQ-RCO-IQ3_XXS.524k.ini`: ctx 524288 = YaRN 2x over the native 262144
  (`rope-scaling = yarn`, `rope-scale = 2`, `yarn-orig-ctx = 262144`: the fork's `common/arg.cpp` names, env
  `LLAMA_ARG_ROPE_SCALING_TYPE` / `LLAMA_ARG_ROPE_SCALE` / `LLAMA_ARG_YARN_ORIG_CTX`), KV f16, and
  `moe-cache-mib = 3500` (was 10600) split 3200,300 over the two cards (card 1 runs fuller than card 0 and
  must also hold the draft's 1 GiB KV at 524k; the first 524k run missed it by about 900 MiB). The MTP draft is
  not pinned to a device: pinning it to card 0 (`spec-draft-device = SYCL0`) failed on 2026-12-09 because its
  2305 MiB of weights did not fit there, while with the default split they loaded fine.
  The feasibility note's total is ~21.6 GiB with the 12 GiB KV already in it, but it is a total, not a per-card figure.
- `Qwen3.8-Flash-Next-GSQ-RCO-IQ3_XXS.256k.ini`: the native context (262144, no YaRN keys), KV f16, `moe-cache-mib = 11000` split 7800,3200, draft not pinned; for comparison with the 524k section.
- `Qwen3.8-Flash-Next-GSQ-RCO-IQ3_XXS.256k.ini`: the current target. ctx 262144 (native, no `rope-*` / `yarn-orig-ctx`
  keys), KV f16, `moe-cache-mib = 7600` split 4400,3200, MTP draft kept and not pinned to a card. Loaded 2026-12-09 on
  both cards (10065 / 15253 MiB), eval20 20/20; decode was 28% slower at 8k and 20% slower at 32k than the 131k section.
- `Qwen3.8-Flash-Next-GSQ-RCO-IQ3_XXS.131k.ini`: the rollback, the section as it was (ctx 131072).
- `Qwen4-35B-A3B-abliterated-UD-Q4_K_XL.131k.ini`: ctx 131072, `parallel = 1`, `f16` KV, DFlash2 draft, and `cache-ram = 8192` (raised from `0` after A/B/A proof: 70K owner follow-up after 3 interleaved 3.4K background prompts dropped from 78.0–79.9 s to 0.89 s with 99.94% KV reuse, short-chat median flat +3.5%, ~44 GiB host RAM remaining; `4096` evicted at ~4.4 GiB and `-np 2` was rejected for +43% short-chat TTFT regression / 109 graph reallocs). Rollback: set `cache-ram = 0` and recreate the inference container.

```
python3 deploy/tools/models-ini-apply.py --ini <live models.ini> --section deploy/models.d/<file> --check   # diff, writes nothing
python3 deploy/tools/models-ini-apply.py --ini <live models.ini> --section deploy/models.d/<file> --apply   # backup, then replace
```

Rollback: the same command with the `.131k.ini` file. `--apply` replaces only the named section and is
idempotent. Loading the model is a separate step (router unload/load, a claimed GPU slot): this tool never
touches the engine.

## Default model

`default-roles.flash-next.json` holds the roles Flash-Next can serve (fast, smart, code, creative). It has no
`vision`: the section has no `mmproj`, so image chats keep whatever vision model is set now.
`PUT /api/admin/default-roles` REPLACES the whole object (a role left out is cleared), so the new body is the
saved current one with those four roles overlaid. As an administrator:

```
curl -s -b <session> .../api/admin/default-roles > default-roles.$(date -u +%Y%m%d).saved.json   # keep it beside the models.ini backup
jq -s '.[0] * .[1]' default-roles.<date>.saved.json deploy/models.d/default-roles.flash-next.json > new.json   # vision etc. stay
curl -s -b <session> -X PUT -H 'content-type: application/json' --data @new.json .../api/admin/default-roles
```

Rollback: `PUT` the saved body back. `DELETE` only if the saved GET was empty or 404 (DELETE wipes whatever
server-wide defaults exist). An account's own roles (`GET /api/auto-roles`) always win over this default, so
check an account before expecting a change; nothing here edits an account. The model name is config, not code:
the test checks it equals the section header.

## Parked: 524k

Evidence: `runs-20261209T1518Z-flashnext_524k_retry` and `runs-20261209T1523Z-flashnext_524k_retry2` (kept on the build
host). With the MTP draft the 524k main context, the draft weights and the draft KV all fit, then the draft's compute
buffers (2027 MiB on card 1, 407 MiB usable) did not. Pinning the draft to card 0 failed earlier: its 2305 MiB of weights
did not fit there (15600 MiB allocated, 578 usable).

A no-draft 524k variant (`fix/flashnext-524k-nodraft`, not wanted now, branch deleted) was sized as follows, with
usable = 16303 - allocated - about 100 MiB reserve and a target of at least 1200 MiB usable per card:
card 0 main-only = 15600 - 3800 cache = 11800 + cache, so cache <= 3200; card 1 had 15816 allocated at cache 300 with the
draft (2305 weights + 1024 KV) = 12487 main-only, or about 12880 by the first run, so main-only = 12580 + cache at worst,
so cache <= 2423. Chosen: `moe-cache-mib = 5000` split 3000,2000, dropping `model-draft`, `spec-type`,
`spec-draft-n-max`, `mtp-draft-vocab` and both `*-draft` cache types. An estimate, never loaded.

## Guard: duplicate sections and keys

A models.ini with a duplicate `[section]`, a duplicate key (aliases count: `c`, `ctx-size` and `LLAMA_ARG_CTX_SIZE` are one key), a malformed line, a key outside a section, or an empty value is refused everywhere it could take effect, with a 422 that names the lines and never the values:

- every Rust write (`Store::commit_with`: web writer and Model Loader writer) and every reload (`reload_inner`);
- the Node writer (`llamacpp-presets.cjs commit`) and `reloadHeld`;
- `deploy/tools/models-ini-apply.py` (`--check` and `--apply`, exit 2, nothing written).

Check a file by hand: `python3 deploy/tools/check-models-ini.py /path/models.ini` (exit 0 clean, 1 problems, 2 unreadable). Unknown keys stay allowed (the router passes any llama.cpp flag through).

## Local-builder context sizing (measured 2026-12-12; proposal only — do not apply live without GO)

Measured across the 8-task local-builder trial suite (555 gateway calls):

- Full task packs span `5.2K` to `60.2K` estimated tokens (`13 KB`–`180 KB` across 1–3 files); observed prompt calls peaked at `21,032` tokens during file reads.
- Active presets `Qwen3.8-Flash-Next-GSQ-RCO-IQ3_XXS.256k.ini` (`ctx-size = 262144`) and `Qwen4-35B-A3B-abliterated-UD-Q4_K_XL.131k.ini` (`ctx-size = 131072`) already exceed the `>= 65536` minimum required by `tools/local-builder`.
- **Proposed `models.ini` rule (not applied live here):** any model section routed to a builder role (`smart` / `code`) must set `ctx-size >= 65536` (never `16384` or `8192`). Any live `models.ini` edit requires a separate Overseer GO and an idle GPU-slot window.
