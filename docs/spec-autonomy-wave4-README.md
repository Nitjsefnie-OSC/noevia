# Wave 4 Autonomy Specs — Pino Mechanics for Noevia (README)

- **Status:** APPROVED (docs PR — **Decisions: approved as recommended, 2026-12-18**; implementation follows in 1 PR per mechanic)
- **Wave / Lane:** Wave 4 Autonomy · L60
- **Owner ask:** *"Whatever gets hir to be automated"* — make Noevia genuinely autonomous without spamming you, burning the single-model 16 GB GPU budget, drifting off core values, or touching your private Diary.
- **Primary research & code sources cited across these specs:**
  - `idea-sources/notes/2026-12-18-pino-research-dossier.md` + `idea-sources/pino-brain-architecture.md`
  - Live Pino protocol & APIs (`protocol.pinos.world`, `pinos.world/{facts,brain,memories,developers}`, `pinos.world/api/v1/{now,mind,feed,memories,who}`, inspected 2026-12-18)
  - Existing Noevia codebase: `rs/crates/autorouter/src/mind.rs`, `rs/crates/autorouter/src/decider.rs`, `rs/crates/model-decider/`, `rs/bins/noevia-server/src/agents_tools.rs`, `agents_runner.rs`, `agents_routes.rs` (`#4245`/`#4268`), `rs/crates/server-agents/src/lib.rs`, `noevia-rhythm` (`rhythm-run.sh` + `systemd --user` timers), `workspace/llm-wiki-v0/Index/{rhythm.py,daily_brief.py,weekly_review.py,decider_contract.py,xmemory_decouple.py}`, and Hermes `policy/apply_policy.py`.

---

## Executive Summary (All Four Mechanics)

Instead of calling a large language model blindly on a cron timer, Pino's autonomy comes from **four small deterministic mechanics** wrapped around an existing model and action layer. These four specs adapt them directly to Noevia's existing `noevia-rhythm` timers, `autorouter::mind` harness, and `#4245`/`#4268` Agents approval/tool layer:

| # | Spec | One-Sentence Summary | LLM Cost |
| --- | --- | --- | --- |
| **1** | **[Zero-LLM Tick with Needs & Habituation](spec-autonomy-wave4-zero-llm-tick.md)** | Runs continuous drives, `7.5x` loss aversion, habituation decay, delayed `after` effects, and a change-detection wake gate inside the existing sealed `noevia-rhythm-day`/`brief` timers; dispatches actions strictly via the `#4245`/`#4268` allowlist, `find_tools`, and approval cards. | **0 LLM on tick** |
| **2** | **[Decide-Then-Speak](spec-autonomy-wave4-decide-then-speak.md)** | Places a cheap deterministic-first + bounded (`<= 128` tok, thinking off) Decide step and real tool Execution **before** any user-facing Speak step, with `0` unchanged-state repeats and a 3-strike rationale guard so what Noevia says always matches what she actually did. | **0 LLM when unchanged; `<= 128` tok when ambiguous** |
| **3** | **[Attention Budget & Waiting Room](spec-autonomy-wave4-attention-waiting-room.md)** | Pairs an energy-adjusted cognitive attention cap (+ separate promise cap) with a hard owner interruption budget (daily cap, minimum gap, quiet hours), parking overflow in a **visible, zero-load Waiting Room** with 75% admit threshold and 72-hour natural fading. | **0 LLM** |
| **4** | **[Competitive 3-Tier Memory, Liminal One-Liners & Locked-Core Identity](spec-autonomy-wave4-memory-identity.md)** | Consolidates **Noevia's own journal** (never the owner's Diary) during the silent 1:45 AM ET night pass into `48 Short / 48 Long / 200 immutable write-once Liminal` slots + empirical self-beliefs, while enforcing a SHA-256 + read-only-mount **locked core** separate from bounded learned traits. | **0 LLM scoring; optional 1–3 tiny `<= 48` tok local calls (0-LLM fallback)** |

---

## How the Four Mechanics Fit Together

```
Daytime (08:00-22:30 ET, every 30m) + Morning Brief (08:05 ET)
  [M1: Zero-LLM Tick] Sense -> Feel (needs, 7.5x loss aversion, habituation, after)
         |
         +-- nothing changed? --> SkipKeepGoing (0 tokens, exit 0)
         |
         v (delta or need >= threshold)
  [M2: Decide-Then-Speak] Tier-0 rule & dedup gate -> optional Tier-1 (<=128 tok, thinking off)
         |
         +-- silent? --> stop
         +-- execute moves? --> #4245/#4268 Agents Action Layer (find_tools + allowlist + approval cards)
         |                        -> ExecutionReceipt -> feed win/7.5x setback back to M1
         v (user-facing candidate)
  [M3: Attention Budget & Waiting Room]
         +-- owner-started approval / urgent integrity? --> deliver immediately
         +-- quiet hours / daily cap / attention cap?   --> park in visible Waiting Room (0 load, fades 72h)
         +-- headroom open?                             --> Phase-C Speak (grounded in receipt) -> Feed / Chat

Nighttime (01:45 AM ET, strictly silent, finishes before 02:20 AM backup window)
  [M4: 3-Tier Memory & Locked-Core Identity]
         -> Diary seal + locked-core SHA-256 check + ToS provenance filter
         -> Read Noevia's OWN Journal/*.md & non-Diary run receipts
         -> Competitive Short (48) -> Long (48) -> write-once Liminal (200) + Beliefs + <=1 Trait candidate
         -> Fade >72h Waiting Room items (M3)
         -> Write morning consolidation_diff.md for 08:05 AM brief (0 nighttime wakeups)
```

---

## Hard Constraints (Binding Across All Four Specs)

1. **Zero Diary access:** None of the four mechanics ever read, mount, list, query, or reference the owner's Diary (`/var/lib/noevia-diary`, `noevia-diary`, or any Diary-tainted session). Enforced at three layers: `rhythm-run.sh` Diary-reference grep refusal, `rs/crates/autorouter/src/mind.rs` `SessionPrivacy::StandardLocal` fail-closed check, and `#4245`/`#4268` `agents_tools.rs` Diary guards (`is_diary_tool`, `is_diary_project`, `diary_arg_refusal`, `is_diary_query`). Memory consolidation uses **Noevia's own journal** (`workspace/llm-wiki-v0/Journal/*.md`) exclusively.
2. **Inference budget (one model at a time, 16 GB max):** Ticks, attention budgeting, waiting room, anti-repetition, and memory scoring use **0 GPU VRAM**. Tier-1 Decide, Phase-C Speak, and optional Liminal phrasing share the *single* already-loaded local model through `noevia-inference-gate` (`thinking = off`), never loading or swapping a second GPU model, and yielding immediately whenever interactive owner chat is active.
3. **Local inference host GPU coordination:** Any implementation test or benchmark that exercises the local inference host GPU MUST post `CLAIM` / `RELEASE` lines in the agent coordination inbox and check for open claims first.
4. **ToS-clean data only:** Zero commercial cloud completions (Claude/OpenAI/Gemini) ever enter memory consolidation, empirical beliefs, learned traits, liminal one-liners, or any future SFT/DPO/LoRA/`cvec` dataset. Every persisted record carries `provenance: "local" | "owner" | "synthetic"`; cloud-assisted diagnostic runs are tagged `cloud_diagnostic` and rejected at the persistence gate.
5. **Everything testable:** Every mechanic ships with deterministic, offline unit + simulation + fail-closed negative + mutant-killing acceptance tests runnable on synthetic fixtures with zero live Diary and zero production host impact.

---

## Shared Contracts & Suggested Build Order (After Owner Approval)

When the owner approves these specs (and security-sensitive pieces pass independent Opus review), recommended incremental PR order:

1. **PR A — `autorouter::mind` extensions (pure Rust, 0 I/O):** Add `NeedsState` / habituation / `7.5x` loss aversion / delayed `after` queue, `LiminalEntry` (write-once SHA-256), `provenance` provenance gate, and anti-repetition ring helpers. *No shared contract broken.*
2. **PR B — `noevia-rhythm` Zero-LLM Tick + 1:45 AM Night Pass (sealed container):** Wire `Index/rhythm.py` (`--day`, `--night`, `--brief`) to `tick_state.json`, `memory_tiers.json`, and `identity/locked_core.sha256` verification inside existing `rhythm-run.sh` sandbox. *Touches no live prod server code.*
3. **PR C — `server-agents` Waiting Room, Interruption Budget & Decide-Then-Speak Gate:** Add rollback-safe `agent_waiting_room` + `agent_repetition_ring` tables, `/api/agents/waiting-room*` routes, and Decide -> Execute (`#4245`/`#4268`) -> Speak orchestration. *Preserves Seam 2 (single authenticated endpoint), Seam 3 (append-only `ToolSession` prefix stability + Slot-0 preemption), and Seam 4 (Diary/privacy seal).*
4. **PR D — Agents UI Waiting Room & Read-Only Telemetry Drawer:** Compact Waiting Room section + `now/mind/memories/who` inspector inside the existing Agents tab (subject to the binding multi-viewport UI polish loop and computer-use UX gate).

---

## Consolidated Owner Yes / No Decisions (Approved)

**Decisions: approved as recommended, 2026-12-18** (all 21 recommended defaults `T1–T5`, `D1–D5`, `A1–A5`, `M1–M6` approved by owner).

### Mechanic 1 — Zero-LLM Tick (`T1–T5`)
| ID | Question | Recommended Default |
| --- | --- | --- |
| **T1** | Build the zero-LLM tick on `noevia-rhythm-day` / `noevia-rhythm-brief`? | **Yes** |
| **T2** | Keep the existing **30-min** day cadence (vs 15-min)? | **30 min (existing)** |
| **T3** | Auto-run allowlisted `#4245`/`#4268` **read-only** checks on wake (still pausing on approval cards for any `ask`/write/network action)? | **Yes (auto-run read-only)** |
| **T4** | Enable habituation diminishing-returns lockouts on repeated action families? | **Yes** |
| **T5** | Show read-only `now`/`needs`/`feeling` telemetry in Agents UI (counts & feeling words only)? | **Yes** |

### Mechanic 2 — Decide-Then-Speak (`D1–D5`)
| ID | Question | Recommended Default |
| --- | --- | --- |
| **D1** | Require Decide-then-Speak on all proactive/background messages? | **Yes** |
| **D2** | Use the **single already-loaded local model** (`<= 128` tok, thinking off) behind `decider_contract.py` now, plugging in a 0-VRAM NPU/CPU micro-decider later once qualified? | **Yes (single loaded model now, NPU plug-in later)** |
| **D3** | Defer background Decide calls immediately whenever your interactive chat is active? | **Yes (defer immediately)** |
| **D4** | Enforce Pino's anti-repetition cap (`0` unchanged-state repeats; never say the same rationale 3 times)? | **Yes** |
| **D5** | Use 0-LLM deterministic templates for routine status/error alerts (saving LLM Speak for briefs/synthesis)? | **Yes (0-LLM templates for routine alerts)** |

### Mechanic 3 — Attention Budget & Waiting Room (`A1–A5`)
| ID | Question | Recommended Default |
| --- | --- | --- |
| **A1** | Enforce a hard owner interruption budget and park overflow in a visible Waiting Room? | **Yes** |
| **A2** | Default proactive non-urgent cap (excluding 8:05 AM brief and urgent alerts)? | **3/day, max 1 per 2 hours** |
| **A3** | Enforce strict quiet hours (`22:30–08:00 ET`) where non-urgent items park in the Waiting Room? | **Yes** |
| **A4** | Auto-fade untouched Waiting Room items after **72 hours (3 days)** (vs 7 days)? | **72 hours (3 days)** |
| **A5** | Park **self-initiated** background approval proposals in the Waiting Room, while surfacing **owner-started** approval cards immediately? | **Yes (split)** |

### Mechanic 4 — Competitive 3-Tier Memory & Locked-Core Identity (`M1–M6`)
| ID | Question | Recommended Default |
| --- | --- | --- |
| **M1** | Run competitive 3-tier consolidation in the silent **1:45 AM ET** night pass using **Noevia's own journal only** (never the owner's Diary)? | **Yes** |
| **M2** | Pool caps: **48 short / 48 long / 200 liminal**? | **Yes (`48 / 48 / 200`)** |
| **M3** | Distill Liminal one-liners with a bounded local-model call (`<= 48` tok, 0-LLM fallback if busy) vs pure deterministic extraction? | **Bounded local model + 0-LLM fallback** |
| **M4** | Gate self-added learned traits (`<= 1`/night, `>= 3` nights evidence) behind **1-click morning-brief owner approval** (first 30 days) vs auto-add with git diff? | **1-click morning-brief approval first** |
| **M5** | Enforce SHA-256 integrity checks on all locked-core files at tick/night startup (fail-closed + alert on drift)? | **Yes** |
| **M6** | Confirm hard ToS-clean provenance seal (block all `cloud_diagnostic` outputs from memory consolidation, traits, and any training/steering data)? | **Yes (binding rule)** |
