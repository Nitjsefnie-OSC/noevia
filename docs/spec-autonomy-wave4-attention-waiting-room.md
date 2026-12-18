# Spec: Wave 4 Autonomy — Mechanic 3: Attention Budget & Waiting Room

- **Status:** APPROVED (docs PR — **Decisions: approved as recommended, 2026-12-18**; implementation follows in 1 PR per mechanic)
- **Wave / Lane:** Wave 4 Autonomy · L60
- **Security / Diary:** **No Diary access** (structurally sealed; Diary items never enter the shared mind or Waiting Room)
- **Scope:** Coupled cognitive attention cap + owner interruption budget with a transparent, zero-load **Waiting Room** where overflow and deferred items are visibly queued, inspectable, promotable, and fade naturally over time.
- **Non-goals:** No code changes, no silent dropping of owner-initiated approval cards, no new LLM calls to manage the queue, and zero access to the owner's Diary.

---

## Plain-Language Summary for the Owner

Giving an agent background autonomy without an attention limit quickly turns into notification spam — or worse, a bloated prompt full of half-finished threads that slows down the local 35B model. This spec pairs **two simple hard caps** with a **visible Waiting Room**: (1) an internal attention cap (which shrinks when Noevia is busy or low on energy, plus a separate cap on open promises so she does not over-commit) and (2) an owner interruption budget (a strict cap on proactive pings per day, per window, and during quiet hours). Whenever a new thought, follow-up, or background proposal would exceed either cap, it is **not** pushed to you and **not** stuffed into the prompt — it goes into the **Waiting Room** at zero cognitive cost. You can always see every queued item in a clean Waiting Room panel in the Agents tab (and as a one-line summary in your 8:05 AM brief), pull one forward, dismiss it, or simply let untouched items fade away after a few days.

### Yes / No Decisions (Approved as Recommended, 2026-12-18)

> **Decisions: approved as recommended, 2026-12-18.** All recommended defaults below are locked in for implementation.

| ID | Decision | Options | Recommended default |
| --- | --- | --- | --- |
| **A1** | Enforce a hard **owner interruption budget** on proactive background messages, parking overflow in a visible Waiting Room? | **Yes / No** | **Yes** |
| **A2** | Default daily cap on proactive non-urgent interruptions (excluding your scheduled 8:05 AM brief and urgent broken-system alerts)? | **3/day (max 1 per 2 hours)** vs **5/day (max 1 per hour)** vs **1/day** | **3/day, max 1 per 2 hours** (editable in Agents Settings) |
| **A3** | Enforce strict **quiet hours** (22:30–08:00 ET, matching `noevia-rhythm-day` off-hours + `noevia-rhythm-night` silence) where all non-urgent items go straight to the Waiting Room? | **Yes / No** | **Yes** (never wake you overnight) |
| **A4** | How long should untouched Waiting Room items stay before fading automatically? | **72 hours (3 days)** vs **7 days** | **72 hours (3 days)** (matches `autorouter/src/mind.rs` `waiting_fade_ms`) |
| **A5** | Should a **self-initiated background approval card** (from a tick, not started by you) wait in the Waiting Room until you have room, while **owner-started task approval cards** always surface immediately? | **Yes (split background vs owner-started)** vs **Surface all approval cards immediately** | **Yes (split)** — owner-started tasks never stall; background ideas never nag |

---

## 1. The Problem

Without an explicit budget and waiting room, autonomous systems fail in two opposite ways:

1. **Spam & alert fatigue:** Multiple 30-minute ticks, aging `open-threads.md` items, passion ideas, and scheduled routines can each fire independently and flood the owner's chat/feed.
2. **Silent drops or prompt bloat:** If you cap notifications by silently discarding overflow, the owner loses visibility and trust (*"did Noevia forget about that?"*). Conversely, if you keep every open thread active in the model's prompt, prefill cost grows unbounded on the single 16 GB local model and degrades focus.

Noevia already has the core deterministic math in `rs/crates/autorouter/src/mind.rs` (`AttentionConfig`, `effective_max_load`, `max_promises`, `admit_ratio = 0.75`, `waiting_fade_ms = 72h`, `MindPlacement::{Active, WaitingRoom}`, `admit_from_waiting_room`), but it is not yet connected to `server-agents` feed delivery, `noevia-rhythm`, or any user-facing Waiting Room view.

---

## 2. How Pino Does It (Cited)

Sources verified directly: `idea-sources/notes/2026-12-18-pino-research-dossier.md` (§3), `pinos.world/brain` (live snapshot 2026-12-18), `GET https://pinos.world/api/v1/mind` (2026-12-18), and Noevia's prior code in `rs/crates/autorouter/src/mind.rs` and `noevia-autonomy-loop/autonomy/pino_brain.py`.

1. **Dynamic Energy-Adjusted Attention Cap (`pinos.world/brain`, dossier §3):**
   - Tracks numeric load against a cap that **falls as Pino gets tired** (dossier example: `4.74 / 6.38 = 74%`; live `pinos.world/brain` 2026-12-18: *"He was using 75% of his attention. He gets a choice once that falls below 75%."*).
2. **Typed Load Weights + Separate Promise Cap (`pinos.world/brain`, `/api/v1/mind`):**
   - Open items are categorized into `want`, `promise`, `question`, `piece` (work in progress), `person`, `worry` (live `/api/v1/mind`: `"open":{"piece":0,"person":0,"question":1,"want":6,"worry":0,"promise":4}`).
   - **Promises have their own separate cap** so Pino can decline a new commitment even when he still has attention room for a lightweight thought or question.
3. **Zero-Load Waiting Room + 75% Admit Threshold + Natural Fading (`pinos.world/brain`):**
   - Live `pinos.world/brain` (2026-12-18): *"20 waiting — Pino can choose a thought to take back when he has room. Waiting thoughts carry no attention load."* (Breakdown shown publicly: `Wants: 10`, `Questions: 7`, `Works in progress: 3`, plus counts of how many were offered, taken on, left, and faded, and oldest wait timestamp).
   - Overflow thoughts sit in the Waiting Room at **0 attention load**. Only when active load drops **below 75%** is Pino offered a choice to pull one back in, leave it, or let untouched items fade naturally over days.

---

## 3. How Noevia Would Do It

### 3.1 Two Coupled Deterministic Budgets (0 LLM)

Noevia runs **both** budgets in pure deterministic code (zero model calls, zero GPU VRAM):

1. **Internal Cognitive Attention Cap (Reusing `rs/crates/autorouter/src/mind.rs`):**
   - `base_max_load = 6.0`, scaled down by `fatigue_factor` (derived from Mechanic 1 `energy` and recent run density): `effective_max_load = max(1.5, base_max_load * (1.0 - 0.35 * fatigue))`.
   - Item weights (from `MindItemKind`): `Goal = 1.0`, `WorkInProgress = 0.6`, `Question = 0.5`, `Want = 0.4`, `Promise = 0.35`.
   - Separate `max_promises = 4` (configurable `1..=10`). Attempting to open a new promise past cap returns `MindError::PromiseCapReached` -> item enters Waiting Room with reason `promise_cap` (or polite decline in chat).
   - **Admit threshold:** Active mind only pulls a candidate from the Waiting Room when `active_load / effective_max_load < 0.75` (`admit_ratio = 0.75`).
   - **Why this protects the 16 GB local model:** Active mind items are the *only* mind items injected into autonomous prompt context; Waiting Room items carry **0 prompt tokens**.

2. **Owner Interruption Budget (New Layer in `server-agents`):**
   - Governs every proactive user-facing notification (`rhythm` wake, scheduled nudge, background proposal):
     - `max_proactive_per_day`: default `3` (rolling 24h window, owner-configurable in `agent_settings`).
     - `min_gap_between_proactive_secs`: default `7200` (2 hours).
     - `quiet_hours`: default `22:30–08:00 America/New_York` (strictly silent for non-urgent items; `noevia-rhythm-night` is *always* silent regardless of settings).
     - `brief_exempt`: the single daily 8:05 AM `noevia-rhythm-brief` does NOT consume one of the 3 daytime nudge slots.
     - `urgent_escalation`: strictly reserved for (a) owner-started task approval cards (`#4245`/`#4268`) and (b) security/integrity failures (e.g., locked-core hash mismatch or repeated sandbox failure). Urgent items still respect a safety circuit-breaker (max 1 alert per unique failure signature, never an infinite storm).

### 3.2 Waiting Room Lifecycle & User Visibility

```
New proactive candidate (passed Mechanic 2 Decide)
  |
  +--> Check 1: Is it an owner-started approval card or urgent integrity alert?
  |      YES -> Deliver immediately (bypass interruption cap, never hidden)
  |
  +--> Check 2: Quiet hours OR daily/window interruption cap reached
  |             OR internal attention load >= effective_max_load
  |             OR promise cap reached?
  |      YES -> Park in Waiting Room (0 prompt load, 0 push notification)
  |             Record `deferred_reason`:
  |               `quiet_hours` | `interruption_budget` | `attention_cap` | `promise_cap`
  |      NO  -> Deliver to Feed / Chat + increment interruption counter
  |             + schedule Mechanic 1 `after` effect (`quiet += 0.15` in 2h)
  |
  v
Waiting Room (visible at all times, zero cognitive load)
  - Shown in Agents UI "Waiting Room" drawer (GET /api/agents/waiting-room)
    showing: kind badge, title, age, deferred_reason, fades_in_hours,
    and 3 one-click owner actions: [Bring In] [Dismiss] [Keep Waiting]
  - Summarized as 1 compact line in 8:05 AM daily_brief.py:
      "Waiting room: 4 queued (oldest: 'Check retrieval bench drift', 18h)."
  - Automatic offer when active_load / cap < 0.75 AND interruption budget has headroom:
      Highest-priority (then oldest) eligible item is offered once (not auto-spammed).
  - Natural fading: Untouched items older than `waiting_fade_hours` (default 72h)
      transition to `status = 'faded'` during the 1:45 AM night pass (logged in
      counts-only audit, removed from active queue).
```

### 3.3 API & UI Surface (Minimal, Reusing `server-agents`)

- **Endpoints (owner/allowed-agent user only, matching `agents_routes.rs` auth gate):**
  - `GET /api/agents/waiting-room` — returns `{ attention: { load, cap, pct_used, promises_open, max_promises, admit_threshold: 0.75 }, interruption_budget: { used_today, daily_cap, next_slot_at_utc, quiet_hours_active }, items: [...] }`.
  - `POST /api/agents/waiting-room/{id}/promote` — owner explicitly pulls an item into Active / opens its task run immediately (bypasses interruption cap since owner asked).
  - `POST /api/agents/waiting-room/{id}/dismiss` — closes item cleanly (`status = 'dismissed'`), feeding a mild habituation signal to Mechanic 1 so the same idea is not immediately re-proposed.
  - `POST /api/agents/waiting-room/{id}/defer` — resets or extends wait without promoting.
- **UI integration (when built later, subject to binding UI polish & computer-use gates):** One compact collapsible **Waiting Room** section inside the existing Agents tab (≤ 2 clicks from anywhere, no new top-level tab, no new submenu).
- **Hard constraints:** Zero Diary items ever admitted (`SessionPrivacy::StandardLocal` enforced fail-closed); zero LLM calls for budgeting, queuing, offering, or fading; 0 MB VRAM; ToS-clean local-only metadata.

---

## 4. Data & Storage Involved

| Store | Path / Table | Format | Purpose | Retention & Bounds |
| --- | --- | --- | --- | --- |
| Waiting Room & active mind | `server-agents` SQLite: new `agent_waiting_room` table (and `agent_mind_items` mirror of `autorouter::mind`) | Columns: `id`, `user_id`, `kind`, `title`, `summary`, `load_weight`, `priority`, `status` (`active\|waiting\|promoted\|dismissed\|faded`), `deferred_reason`, `source_run_id`, `approval_id`, `created_at`, `last_touched_at`, `expires_at` | Persistent, inspectable queue across restarts | Active bounded by `effective_max_load`; Waiting capped at `64` items (lowest-priority oldest dropped if exceeded); faded/dismissed pruned after 30 days |
| Interruption budget settings | Existing `agent_settings` table in `rs/crates/server-agents/src/lib.rs` (additive rollback-safe columns) | `max_proactive_per_day INTEGER DEFAULT 3`, `min_proactive_gap_secs INTEGER DEFAULT 7200`, `quiet_start_min INTEGER DEFAULT 1350` (22:30), `quiet_end_min INTEGER DEFAULT 480` (08:00), `waiting_fade_hours INTEGER DEFAULT 72` | Per-user budget configuration | Single row per user |
| Read-only mind telemetry | `$RHYTHM_STATE/telemetry/mind.json` | Pino `v1`-compatible scrubbed JSON (`loudest`, `open`, `attention`, `waiting_room_count`, `interruption_budget`) | Local inspector & morning brief input | Single file, `< 16 KiB` |
| Counts-only audit | Existing `server-agents` `audit` table | Events `waiting.parked`, `waiting.promoted`, `waiting.dismissed`, `waiting.faded`, `budget.throttled` (counts/IDs/reason codes only) | Auditability without text leakage | Existing retention |

---

## 5. Measurable Acceptance Tests

1. **Daily & gap interruption cap (`test_interruption_budget_enforces_daily_and_gap_caps`):** Configure `max_proactive_per_day = 3`, `min_proactive_gap_secs = 7200`. Submit 6 distinct non-urgent candidates across 10 hours. Assert:
   - Candidate 1 at `T+0h` -> delivered.
   - Candidate 2 at `T+0h30m` -> parked in Waiting Room (`deferred_reason == "interruption_budget"`).
   - Candidate 3 at `T+2h05m` -> delivered.
   - Candidate 4 at `T+4h10m` -> delivered.
   - Candidates 5 and 6 at `T+6h20m` and `T+8h30m` -> both parked in Waiting Room (`used_today == 3`).
2. **Quiet-hours enforcement (`test_quiet_hours_parks_all_non_urgent`):** Submit non-urgent candidates at `22:31 ET`, `01:45 ET`, and `07:59 ET`. Assert `0` pushes sent, all parked with `deferred_reason == "quiet_hours"`, and `noevia-rhythm-night` emits `0` notifications even if `quiet_hours` is manually shortened.
3. **Owner-started approval bypass (`test_owner_approval_card_never_hidden_in_waiting_room`):** Exhaust the daily interruption budget (`3/3`) AND enter quiet hours. Trigger an owner-started `#4245` task run requiring an `Ask`-tier tool approval. Assert the approval card delivers immediately to the owner feed (NOT parked in Waiting Room), while a background self-initiated approval proposal IS parked in Waiting Room (per A5).
4. **Attention cap, fatigue shrink, promise cap, and 75% admit (`test_mind_caps_and_75pct_admit`):** Reuse and extend `autorouter::mind` unit tests:
   - Raise `fatigue_factor` from `0.0` to `1.0`; assert `effective_max_load` shrinks monotonically from `6.0` to `3.9`.
   - Open `max_promises` promises while load is `< 50%`; assert the next promise is blocked (`promise_cap`) while a `Question` item still fits.
   - Fill active load to `80%` and overflow 2 items to Waiting Room (assert Waiting Room contributes `0.0` to `active_load`); close items until load drops to `74%`; assert `admit_from_waiting_room` offers/admits highest-priority waiting item.
5. **72-hour natural fading (`test_waiting_room_fades_after_72h`):** Place an untouched item at `T = 0`. Run consolidation at `T = 71h59m` -> still `waiting`. Run consolidation at `T = 72h01m` -> transitions to `faded`, `faded_total += 1`, zero notifications emitted.
6. **Waiting Room visibility & owner actions (`test_waiting_room_api_promote_and_dismiss`):** Verify `GET /api/agents/waiting-room` returns all queued items with exact `deferred_reason` and `fades_in_hours`; verify `POST .../promote` moves item out of Waiting Room and starts its action even when daily cap is full; verify `POST .../dismiss` removes it cleanly; verify another user receives `404`.
7. **Diary isolation negative test (`test_waiting_room_rejects_diary_items`):** Attempt to enqueue an item with `SessionPrivacy::DiaryPrivate` or a Diary-project reference -> assert fail-closed refusal and zero rows written to `agent_waiting_room`.
8. **Mutant-kill checks:** Mutate (a) `admit_ratio` `< 0.75` to `<= 1.0`, (b) daily cap check to `<=` instead of `<`, (c) owner-approval bypass to parked — each mutant MUST fail tests above.

---

## 6. Risks & Mitigations

| Risk | Severity | Mitigation |
| --- | --- | --- |
| **Waiting Room becomes a graveyard nobody checks** | Medium | Surface a 1-line count + oldest item in the existing 8:05 AM `daily_brief.py` morning brief AND auto-fade untouched items after 72h so the queue stays fresh and small. |
| **Critical failure hidden behind interruption cap** | High | Split `urgency`: owner-started approval cards and integrity/security failures bypass the non-urgent daily cap (while still deduplicated per unique signature so they cannot storm). |
| **Waiting Room unbounded table growth** | Low | Hard cap of `64` waiting items per user (lowest-priority oldest evicted on overflow) + 72h automatic fade + 30-day archive prune. |
| **Timezone / DST bugs in quiet hours** | Low | Evaluate quiet hours via IANA timezone (`America/New_York`, using the same `agent-schedule` TZ handling already in `rs/crates/agent-schedule`), storing all timestamps in UTC epoch ms. |
| **Double-delivery race between rhythm wake and web feed** | Medium | Single authoritative `agent_waiting_room` state machine in `server-agents` with atomic claim/transition; `noevia_rhythm_wake.py` only posts items already cleared by the budget gate. |
