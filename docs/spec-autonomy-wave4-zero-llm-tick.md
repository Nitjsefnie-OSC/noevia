# Spec: Wave 4 Autonomy — Mechanic 1: Zero-LLM Tick with Needs & Habituation

- **Status:** APPROVED (docs PR — **Decisions: approved as recommended, 2026-12-18**; implementation follows in 1 PR per mechanic)
- **Wave / Lane:** Wave 4 Autonomy · L60
- **Security / Diary:** **No Diary access** (structurally sealed; refuses any Diary reference or mount)
- **Scope:** Deterministic, zero-LLM cognitive heartbeat layered onto the existing `noevia-rhythm` `systemd --user` timers and sandboxed runner, dispatching approved actions strictly through the existing `#4245`/`#4268` Agents tool & approval layer.
- **Non-goals:** No code changes, no new model loads, no direct shell execution outside the existing sealed sandbox, no widening of the `#4245`/`#4268` read-only tool allowlist, and zero access to the owner's Diary.

---

## Plain-Language Summary for the Owner

Right now, Noevia's background rhythm timers (`noevia-rhythm-day` every 30 minutes and `noevia-rhythm-brief` at 8:05 AM) only run fixed check scripts and only speak when a script fails or the morning brief fires. This spec adds a lightweight, **zero-LLM internal heartbeat** inside that exact same sandboxed timer: on every tick, plain code updates five simple internal drives (maintenance, curiosity, creation, follow-through, and quiet), tracks mood/energy with natural caution after failures, applies diminishing returns ("habituation") so Noevia does not nag or repeat the same habit, and checks whether anything actually changed before ever waking a model. Most ticks cost **zero GPU tokens and zero model calls**; when a tick *does* find something worth acting on, it hands off a typed proposal through the exact same Agents allowlist, `find_tools` loader, and full-argument approval cards already built in `#4245` and `#4268`, while keeping the owner's Diary completely off-limits.

### Yes / No Decisions (Approved as Recommended, 2026-12-18)

> **Decisions: approved as recommended, 2026-12-18.** All recommended defaults below are locked in for implementation.

| ID | Decision | Options | Recommended default |
| --- | --- | --- | --- |
| **T1** | Build the zero-LLM tick engine on top of `noevia-rhythm-day` / `noevia-rhythm-brief`? | **Yes / No** | **Yes** |
| **T2** | Keep the default tick cadence at the existing **30-minute** day timer (08:00–22:30 ET), or allow a faster **15-minute** zero-LLM tick later? | **30 min (existing)** vs **15 min** | **30 min** (zero timer churn; zero GPU cost either way) |
| **T3** | When a tick wakes the Agents action layer for a **read-only** check (strictly within the `#4245`/`#4268` allowlist), may it run automatically without an approval card, or ask every time? | **Auto-run allowlisted read-only checks (matching chat policy)** vs **Ask every time** | **Auto-run allowlisted read-only checks** (any `ask`-tier or future write/network tool still pauses on a full-argument approval card) |
| **T4** | Enable **habituation lockouts** (diminishing drive relief + cooldown when the same task family runs repeatedly)? | **Yes / No** | **Yes** (prevents repetitive loops and nag spam) |
| **T5** | Expose read-only `now` / `needs` / `feeling` telemetry snapshots in the Agents Workshop UI (counts + feeling words only, zero raw prompts/secrets)? | **Yes / No** | **Yes** (makes autonomy inspectable) |

---

## 1. The Problem

Today Noevia has two disconnected pieces of autonomy infrastructure:

1. **Sandboxed background timers (`noevia-rhythm`):** On the local inference host, `noevia-rhythm-day.timer` (every 30 min, 08:00–22:30 ET), `noevia-rhythm-brief.timer` (08:05 ET), and `noevia-rhythm-night.timer` (01:45 ET) invoke `rhythm-run.sh`, which copies `workspace/llm-wiki-v0` into a disposable container (`python:3-alpine --network none --read-only --cap-drop ALL --security-opt no-new-privileges --memory 256m --cpus 1 --pids-limit 64`) and runs `Index/rhythm.py` (`run_all.py`, `weekly_review.py`, `daily_brief.py`). Outbox notes are printed by `noevia_rhythm_wake.py`.
2. **Governed Agents action layer (`#4245`, `#4268`):** `noevia-server` now has a fail-closed task tool bridge (`rs/bins/noevia-server/src/agents_tools.rs`, `agents_runner.rs`, `rs/crates/server-agents/src/lib.rs`) with `CORE_READ_TOOLS` (`get_current_time`, `read_project_file`), on-demand `find_tools` (`ToolSession`, `search_allowlisted_tools`), live `LivePolicy` re-checking, `taskToolsEnabled` admin switch, and single-use full-argument approval cards (`POST /api/agents/approvals/{id}`, `format_approval_card_args`).

What is missing between them is a **cheap, stateful, non-LLM heartbeat**:
- Without continuous drives and change detection, making Noevia "more automated" by naively calling the local 35B model on a cron schedule wastes the single-model 16 GB GPU budget, contends with interactive owner chats, and causes repetitive safe-choice loops.
- Without habituation and loss aversion, an autonomous loop either keeps poking the exact same topic every cycle or blindly retries broken actions without backing off.
- `rs/crates/autorouter/src/mind.rs` already implements a pure-Rust `MindHarness` with `WakeDecision::{InvokeLlm, SkipKeepGoing}` and `fatigue_factor`, and `noevia-autonomy-loop/autonomy/pino_brain.py` prototyped a deterministic feeling/needs engine — but neither is wired into `noevia-rhythm` or `server-agents`.

---

## 2. How Pino Does It (Cited)

Sources verified directly: `idea-sources/notes/2026-12-18-pino-research-dossier.md` (§1–§2, §7), `protocol.pinos.world` (`THINK()` pseudocode, `manifest.json`, `pino/2` wire protocol), `pinos.world/facts`, `pinos.world/developers`, and live `GET https://pinos.world/api/v1/now` & `/api/v1/feed` (sampled 2026-12-18).

1. **Strict Separation of World, Feelings, and Model (`protocol.pinos.world`, `pinos.world/facts`):**
   - *"Rules decide what it can do. Feelings decide what it wants to do."*
   - **Stage 1 (`Sense`, no LLM):** The world sends numeric `0..1` state (`SENSE`) and nearby/open actions (`OBSERVE`). The world never computes feelings.
   - **Stage 2 (`Feel`, no LLM, every second):** Deterministic code maintains `feeling.mood` (`-1..1`), `feeling.energy` (`-1..1`), somatic `feeling.words`, and 5 continuous `needs` (`0..1`: `rest`, `curiosity`, `social`, `expression`, `quiet`). Live `/api/v1/now` schema:
     ```json
     {"v":1,"at":"...","asleep":true,"doing":"...","thought":"...",
      "feeling":{"mood":0.15,"energy":-0.58,"words":"..."},
      "needs":{"rest":0,"curiosity":0.02,"social":0,"expression":1,"quiet":0}}
     ```
2. **Asymmetric Loss Aversion (`protocol.pinos.world`, dossier §2):**
   - *"A setback weighs 7.5 times a win. One bad thing sticks, which is where caution comes from."*
3. **Habituation & Delayed `after` Effects (`protocol.pinos.world` `manifest.json`, dossier §2):**
   - Repeating the same action yields diminishing emotional relief (*"Staying still did less for you than it used to. You've been doing it a lot."*).
   - Actions in `manifest.json` declare immediate need/energy deltas (`feels`, `by`) plus delayed felt after-effects:
     ```json
     "after": [{ "in": 240, "felt": "the tea wears off and the stool gets hard" }]
     ```
   - Ambient world `forces` push needs continuously (e.g., `noise -> needs.quiet += 0.3`).
4. **Zero-Cost Fallback When Nothing Changed (`pinos.world/facts`, `protocol.pinos.world`):**
   - `IF (SOMETHINGHAPPENED(NOW)) { SPEAK(DECIDE(NOW)); } ELSE { WAIT(); }`
   - Live stats on `pinos.world/facts` (2026-12-18): **28 of the last 60 moves** (dossier earlier snapshot: 26 of 60) were zero-LLM `"fallback"` ticks where nothing changed and no model was called; sleeping is completely free.

---

## 3. How Noevia Would Do It

### 3.1 Architecture: Zero-LLM Tick Pipeline

```
systemd --user timer (noevia-rhythm-day every 30m, 08:00-22:30 ET; brief 08:05 ET)
  |
  v
rhythm-run.sh (sealed throwaway container: --network none --read-only --cap-drop ALL,
               Diary grep seal, 256 MB RAM, 1 CPU, 64 PIDs, flock single-flight)
  |
  +--> [1. SENSE (0 LLM)]
  |      Read workspace copy (llm-wiki-v0): run_all.py status, Wiki/open-threads.md,
  |      Wiki/decisions.md, Journal/passions.md, Shared/plans.md, clock/time-of-day,
  |      and counts-only external signals (unread agent runs, schedule failures,
  |      waiting-room count, GPU idle flag from noevia-inference-gate).
  |
  +--> [2. FEEL + HABITUATION (0 LLM, deterministic)]
  |      Update mood [-1,1], energy [-1,1], 5 needs [0,1], apply 7.5x loss aversion
  |      on recent failures/rejections, apply habituation decay for repeated action
  |      families, fire due delayed `after` effects, synthesize somatic `feeling.words`.
  |
  +--> [3. WAKE GATE (0 LLM)]
         Call deterministic wake check (aligned with autorouter::mind::should_wake_llm):
           - Nothing changed & all needs below wake threshold?
               ==> WakeDecision::SkipKeepGoing (exit 0, 0 tokens, 0 outbox note)
           - World delta OR need >= threshold OR scheduled brief?
               ==> Emit typed TickProposal JSON to $RHYTHM_OUT/tick_proposal.json
                   (handed to Mechanic 2 Decide-Then-Speak + Mechanic 3 Attention/Waiting Room)
  |
  v  (ONLY if Mechanic 2 chooses `run_tool_proposal` AND Mechanic 3 admits it)
noevia-server Agents Action Layer (#4245 / #4268)
  - POST /api/agents/runs (kind: "task", trig: "rhythm_tick", harness: "auto")
  - Starts with ToolSession::new(&resolved): CORE_READ_TOOLS + find_tools only
  - LivePolicy re-check + taskToolsEnabled check before/after every round
  - Approval-tier actions pause on full-argument approval card (POST /api/agents/approvals/{id})
  - Outcome receipt fed back into next tick's Feel step (win vs 7.5x setback)
```

### 3.2 Concrete Mechanics Inside the Zero-LLM Tick

1. **Five Noevia Needs (`0.0..=1.0`, clamped fail-closed against `NaN`/`Inf`):**
   - `maintenance` (analog of `rest`/tidying): rises when `run_all.py` fails, ledger drift appears, or open threads age without review; relieved by running verification or wiki gardening.
   - `curiosity`: rises steadily during waking hours when no research/passions thread has been touched; relieved by reading `Journal/passions.md` or proposing a bounded read-only exploration.
   - `creation`: rises when an active project/plan has an actionable next step sitting idle; relieved by advancing a bounded task or drafting a proposal.
   - `follow_through`: rises when an open promise or unresolved decision marker in `Wiki/decisions.md` / `Wiki/open-threads.md` ages past threshold; relieved by closing or nudging (subject to Mechanic 3 caps).
   - `quiet`: rises after recent notifications, dense conversation bursts, or late evening hours; suppresses proactive nudges when high (`quiet >= 0.70` blocks non-urgent wakes).

2. **Asymmetric Loss Aversion (`7.5x` Setback Weight):**
   - Positive verified outcome (`ok == true`, not habituated): `mood += +0.04` (scaled by habituation factor `h in [0.15, 1.0]`).
   - Setback (`ok == false`, tool error, rejected approval card, or repeated failure signature): `mood -= 0.30` (`7.5 * 0.04`), `energy -= 0.10`, and increments the action family's failure backoff counter.
   - Result: one rejected proposal or broken check naturally creates caution without hard-coding brittle static blocks.

3. **Habituation Curve & Delayed `after` Effects:**
   - Each action family (`health_check`, `brief_nudge`, `passion_explore`, `thread_followup`, `wiki_garden`, `tool_task:<box>`) maintains a rolling 24-hour invocation count `n_recent`.
   - Effective relief multiplier: `h(n) = 0.5^n` floored at `0.15` (`1.0, 0.50, 0.25, 0.15...`). When `h(n) <= 0.25`, the tick records a felt habituation note (e.g., *"Checking open threads again did less than earlier; stepping back"*) and raises that family's wake threshold by `+0.25` until cooldown elapses.
   - Delayed `after` queue: `[{ "due_at_utc": "...", "family": "...", "mood_delta": -0.05, "need_deltas": {"quiet": 0.15}, "felt": "..." }]`. Evaluated purely by clock comparison on subsequent ticks (zero background threads, zero LLM). Example: sending a proactive morning brief schedules an `after` effect `+120 min` that raises `quiet` if the owner has not engaged, preventing follow-up nagging.

4. **Strict Reuse of `#4245` / `#4268` Agents Action Layer:**
   - The tick container itself **never** receives network access, API keys, or host execution.
   - When a tick emits a `TickProposal` that passes Mechanic 2 (Decide) and Mechanic 3 (Attention/Waiting Room), a tiny host-side dispatcher (replacing direct raw-text dumps) submits an authenticated internal run to `noevia-server` (`server-agents`), which executes under the exact `#4245`/`#4268` boundaries:
     - **Admin master switch:** `agent_admin.task_tools_enabled` (`GET/PUT /api/admin/agents`) and `agent_settings.paused` are checked live; if paused or disabled, zero tools run.
     - **Allowlist + `find_tools`:** Round 0 offers only `CORE_READ_TOOLS` (`get_current_time`, `read_project_file`) + `find_tools` (`MAX_FIND_TOOLS_RESULTS = 8`, plain-word matching, Diary-query rejection). Deferred boxes (`project-docs`, opt-in `storage-files`, pinned `web-search`) require explicit `find_tools` discovery and live `LivePolicy` pass.
     - **Approval cards:** Any action whose `decide_tool_call` outcome is `Ask` (including `web-search` network calls or any future write tool) pauses the run in `needs-input`, renders the unclamped printable-text approval card (`format_approval_card_args`), and waits for explicit owner `POST /api/agents/approvals/{id}` (`approve` / `reject`). A `reject` feeds back as a `7.5x` setback + family cooldown.
     - **Seam 3 prefix stability:** Tool schemas stay sorted and append-only in `ToolSession` so shared-prefix KV caching remains intact.

5. **Hard Constraints Enforcement:**
   - **No Diary access:** `rhythm-run.sh` keeps its fail-closed Diary-reference grep refusal (`diary-reader|/diary|diary\.db`); container never mounts any Diary path; `agents_tools.rs` enforces `is_diary_tool`, `is_diary_project`, `diary_arg_refusal`, and `is_diary_query`; `autorouter::mind` requires `SessionPrivacy::StandardLocal`.
   - **Inference budget (1 model, 16 GB max):** The tick itself makes **0** model calls (0 MB VRAM). Downstream runs triggered by a tick use `noevia-inference-gate` on the single already-loaded local model, with interactive owner chat preempting background runs.
   - **GPU coordination:** Any dev/benchmark run exercising the local inference host GPU during implementation/testing posts `CLAIM` / `RELEASE` lines in the agent coordination inbox first.
   - **ToS-clean data:** All tick state, proposals, and outcomes are tagged `provenance: "local"` (deterministic code) and never ingest commercial cloud completions.

---

## 4. Data & Storage Involved

| Store | Path / Table | Format | Owner / Mutability | Retention & Bounds |
| --- | --- | --- | --- | --- |
| Tick cognitive state | `$RHYTHM_STATE/tick_state.json` (in Hermes rhythm state dir, outside container root; mounted `:ro` in, updated atomically via `$RHYTHM_OUT`) | JSON (`v: 1`), atomic rename + `fsync` | Host rhythm runner only (validated against schema before commit) | Single file, `< 32 KiB`; rolling `after` queue capped at 32 items; recent-actions ring capped at 64 |
| Tick proposal handoff | `$RHYTHM_OUT/tick_proposal.json` -> `$RHYTHM_STATE/proposals/` | JSON (`v: 1`) | Produced by tick script, consumed by dispatcher | Max 1 proposal per tick; pruned after 7 days |
| Read-only telemetry | `$RHYTHM_STATE/telemetry/now.json` | Pino `v1`-compatible JSON (scrubbed, zero secrets/model IDs/Diary words) | Atomic write on each tick | Single file, `< 8 KiB` |
| Dispatched agent runs & approvals | `server-agents` SQLite (`runs`, `run_events`, `feed_items`, `audit`) | Existing `#4245`/`#4268` schema (no breaking changes; adds `trig = 'rhythm_tick'` value) | `noevia-server` | Bounded by existing `server-agents` retention & daily token caps (`agent_settings.daily_token_cap`, `agent_admin.global_token_cap`) |
| Execution log | `$RHYTHM_LOG/rhythm.log` | Counts/codes-only append lines (never prompt or file text) | `rhythm-run.sh` | Log-rotated, counts-only |

---

## 5. Measurable Acceptance Tests

Every test runs deterministically against synthetic fixtures with zero live Diary and zero GPU required for the tick suite:

1. **Zero-LLM invariant (`test_tick_zero_llm_and_zero_network`):** Run `rhythm-run.sh day` inside `--network none` with a mock workspace across 20 consecutive unchanged ticks. Assert: `0` HTTP/socket attempts, `0` model invocations, `wake_decision == "skip_keep_going"` on ticks 2–20, wall time `< 2.0s` per tick, RSS `< 64 MiB`.
2. **7.5x loss aversion & clamping (`test_loss_aversion_ratio_and_bounds`):** Feed 1 win (`+0.04`) vs 1 setback (`-0.30`) and assert exact `7.5:1` mood delta ratio; inject `NaN`, `+Inf`, `-999.0`, and `999.0` into serialized `tick_state.json` and assert fail-closed normalization clamps `mood`/`energy` to `[-1.0, 1.0]` and `needs` to `[0.0, 1.0]`.
3. **Habituation diminishing returns & cooldown (`test_habituation_decay_and_lockout`):** Trigger the same action family 4 times within 24 hours; assert relief scales `[1.0, 0.50, 0.25, 0.15]`, wake threshold rises by `+0.25` after repeat #3, and a 4th unchanged tick is suppressed (`skip_keep_going`).
4. **Delayed `after` effects (`test_delayed_after_effect_fires_once`):** Schedule an `after` effect at `T + 120m`; verify it does NOT fire at `T + 119m`, fires exactly once at `T + 120m`, updates `quiet`/`mood`, and is removed from the queue.
5. **Agents layer `#4245`/`#4268` enforcement (`test_tick_dispatch_respects_allowlist_and_approvals`):** Dispatch a `TickProposal` into `noevia-server`:
   - Assert Round 0 offers only `get_current_time`, `read_project_file`, and `find_tools`.
   - Assert calling an unloaded deferred tool is refused.
   - Assert an `Ask`-tier tool pauses on an approval card with unclamped printable args; rejecting it triggers a `7.5x` setback in the next tick state.
   - Assert flipping `taskToolsEnabled = false` or `agent_settings.paused = true` halts dispatch immediately with zero tool calls.
6. **Diary seal negative test (`test_diary_sealed_fail_closed`):** Place a synthetic string mentioning `diary.db` or `/diary` in a temp workspace copy -> assert `rhythm-run.sh` refuses the tick and logs `REFUSED`. Pass `SessionPrivacy::DiaryPrivate` to `MindHarness` -> assert `Err(MindError::DiaryForbiddenInBrain)`.
7. **Mutant-kill checks:** Mutate (a) wake-gate unchanged check to always wake, (b) habituation factor to constant `1.0`, (c) `taskToolsEnabled` check to bypassed — each mutant MUST fail at least one test above.

---

## 6. Risks & Mitigations

| Risk | Severity | Mitigation |
| --- | --- | --- |
| **Workspace script tampering inside container** | High | `rhythm-run.sh` runs on a disposable copy inside `--network none --read-only --cap-drop ALL`; host validates `tick_state.json` & `tick_proposal.json` against strict JSON schema/size caps before committing. |
| **Hidden token burn from over-eager wake thresholds** | Medium | Default wake thresholds require a real world delta or high need (`>= 0.75`); Mechanic 2 (Decide) and Mechanic 3 (Interruption Budget) add two additional caps; `agent_settings.daily_token_cap` hard-stops runaway runs. |
| **Approval-card fatigue from self-initiated ticks** | Medium | Rejected approval cards apply `7.5x` mood setback + family cooldown; self-initiated approval proposals wait in the Waiting Room (Mechanic 3) instead of pushing immediately. |
| **Clock skew / DST jumps (ET timers)** | Low | All internal `tick_state.json` timestamps and `after` deadlines use UTC epoch milliseconds (`saturating_sub`, matching `autorouter/src/mind.rs`); `systemd` handles ET wall-clock triggers only. |
| **Prompt-injection via workspace markdown files** | High | Tick script extracts only structural signals (exit codes, line counts, marker presence, timestamps) — never interpolates raw untrusted text into executable commands or unguarded prompts; downstream `#4245`/`#4268` approval cards enforce printable-text allowlist and full-argument display. |
