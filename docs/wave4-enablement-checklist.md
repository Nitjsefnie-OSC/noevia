# Wave 4 Autonomy — Owner Enablement Checklist

All four Wave 4 autonomy mechanics are merged in `main` and **default OFF**. Turning any switch off (`0` or unset) immediately returns that mechanic to zero-behavior, zero-DDL mode.

## 1. Switches & Prerequisites

| Switch | Default | Mechanic | Required Prerequisites |
| --- | --- | --- | --- |
| `NOEVIA_MEMORY_IDENTITY_V1` | `0` (OFF) | Competitive 3-Tier Memory, Liminal One-Liners & Locked-Core Identity | `NOEVIA_BRAIN_HANDOVER_V1=1`, `NOEVIA_AGENTS_FEED=1`, read-only `identity/locked_core.{json,sha256}` |
| `NOEVIA_ATTENTION_WAITING_ROOM_V1` | `0` (OFF) | Attention Budget (`3/day`, `120m` gap, `22:30–08:00` quiet hours) & Waiting Room (`72h` auto-fade) | `NOEVIA_BRAIN_HANDOVER_V1=1`, `NOEVIA_AGENTS_FEED=1`, `NOEVIA_RHYTHM_TICK_TZ` |
| `NOEVIA_DECIDE_SPEAK_V1` | `0` (OFF) | Decide -> Execute -> Speak gate, `0` unchanged-state repeats, 3-strike rationale guard | `NOEVIA_BRAIN_HANDOVER_V1=1`, `NOEVIA_AGENTS_FEED=1` |
| `NOEVIA_RHYTHM_TICK_V1` | `0` (OFF) | Zero-LLM Rhythm Tick scheduler (sealed zero-mount container) | `NOEVIA_BRAIN_HANDOVER_V1=1`, `NOEVIA_AGENTS_FEED=1`, `NOEVIA_RHYTHM_TICK_WORKSPACE_ROOT`, digest-pinned `NOEVIA_RHYTHM_TICK_IMAGE` (`@sha256:...`), `NOEVIA_RHYTHM_TICK_USER`, `NOEVIA_RHYTHM_TICK_TZ` |
| `NOEVIA_NPU_ATTENTION_HOOK_V1` | `0` (OFF) | Optional resident NPU advisor hook (leave OFF until NPU classifier is qualified) | `NOEVIA_ATTENTION_WAITING_ROOM_V1=1` |

## 2. Pre-Flip Verification (Synthetic Staging First)

- [ ] Run the full 4-flag multi-day synthetic staging integration test:
  ```bash
  cargo test --locked -p noevia-server --test wave4_integration
  ```
- [ ] Run the egress chokepoint guard and workspace lint check:
  ```bash
  cargo test --locked -p noevia-server --test egress_chokepoint
  cargo clippy --locked --workspace --all-targets -- -D warnings
  ```
- [ ] Confirm `identity/locked_core.json` and `identity/locked_core.sha256` exist in a **read-only** policy root (directory `0555`, files `0444`, or `:ro` container mount), contain all 4 required invariants (`diary_local_only`, `no_unapproved_money_or_physical_actions`, `system1_never_off`, `counts_only_logs`), and match `sha256sum`.
- [ ] Confirm `NOEVIA_RHYTHM_TICK_WORKSPACE_ROOT` points strictly to Noevia's own non-Diary workspace (never `/var/lib/noevia-diary`, no symlinks, no host mounts into the tick container).
- [ ] Confirm `NOEVIA_RHYTHM_TICK_IMAGE` is pinned by exact `@sha256:` digest.
- [ ] Confirm `NOEVIA_RHYTHM_TICK_TZ` is set to your local timezone (e.g. `America/New_York`) and admin settings have `enabled=true`, `task_tools_enabled=true`, and only intended `allowed_users`.

## 3. Recommended Staged Flip Order

Enable one flag at a time, observing 24 hours between stages:

1. **Stage 1 — `NOEVIA_MEMORY_IDENTITY_V1=1`**
   - Verify `GET /api/agents/memory` and `GET /api/agents/identity` return `200`, `integrityAlert` is `null`, and `lastLockedCoreSha256` matches your read-only core.
   - After the first `01:45` night pass, confirm zero nighttime notifications, zero secrets in `GET /api/agents/memory`, and any learned-trait proposal sits in `pendingTraitProposals` awaiting your interactive 1-click approval (`POST /api/agents/identity/traits/{id}/approve` rejects service/device tokens with `403`).
2. **Stage 2 — `NOEVIA_ATTENTION_WAITING_ROOM_V1=1`**
   - Verify `GET /api/agents/waiting-room` returns `200`, quiet hours (`22:30–08:00`) park non-urgent notices, and 1-click promote/dismiss/defer work cleanly.
3. **Stage 3 — `NOEVIA_DECIDE_SPEAK_V1=1`**
   - Confirm unchanged states produce zero duplicate notifications, routine alerts use 0-LLM deterministic templates, and non-routine notifications stay receipt-grounded (zero ungrounded free model prose).
4. **Stage 4 — `NOEVIA_RHYTHM_TICK_V1=1`**
   - Confirm the 30-minute tick container runs with `--network=none --read-only` and zero leaked containers (`docker ps -a --filter label=noevia.tick=1` returns empty).
   - Confirm the `08:05` morning brief includes concise Waiting Room + night memory summary lines.

## 4. Instant Rollback & Emergency Kill Switches

- **Zero-restart pause (per user):** Pause autonomy in Agents settings (`paused=true`) to immediately block daytime ticks, resurfacing, and night consolidation.
- **Zero-restart global halt (admin):** Set `admin.task_tools_enabled=false` (or `admin.enabled=false`) to immediately halt all autonomous ticks, Decide/Speak execution, resurfacing, and night consolidation.
- **Full rollback:** Set any `NOEVIA_*_V1=0` (or unset) and restart `noevia-server`. Every route immediately returns `404` and zero new Wave 4 work executes; existing SQLite rows remain harmlessly dormant.
