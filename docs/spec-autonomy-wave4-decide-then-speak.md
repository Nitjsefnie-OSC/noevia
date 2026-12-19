# Spec: Wave 4 Autonomy — Mechanic 2: Decide-Then-Speak

- **Status:** APPROVED (docs PR — **Decisions: approved as recommended, 2026-12-18**; implementation follows in 1 PR per mechanic)
- **Wave / Lane:** Wave 4 Autonomy · L60
- **Security / Diary:** **No Diary access** (structurally sealed; zero Diary content in decision inputs, logs, or speech)
- **Scope:** A two-stage **Decide -> Execute -> Speak** pipeline with firm anti-repetition guards before any autonomous or background user-facing message is emitted.
- **Non-goals:** No code changes, no second co-loaded GPU model, no changes to normal interactive user-initiated chat turns (except optional reuse of the shared decider contract), and zero access to the owner's Diary.

---

## Plain-Language Summary for the Owner

When an autonomous agent writes a message straight from a big prompt, two bad things happen: it wastes GPU time generating wordy updates when nothing really changed, and it sometimes *says* it checked or did something that never actually happened. This spec puts a **tiny, cheap Decide step** in front of every autonomous user-facing message: first a zero-cost rule check filters out unchanged states and repeats; if a real choice is needed, a short structured decision (using at most 128 tokens, thinking off, on the single already-loaded local model or a zero-VRAM CPU/NPU micro-decider) picks one concrete action (`stay silent`, `park in waiting room`, `run an allowlisted check`, or `notify the owner`). Only **after** any chosen check actually runs and returns a real receipt does a separate Speak step write the short message — guaranteeing that what Noevia says always matches what actually happened, and that she never repeats the same phrasing three times.

### Yes / No Decisions (Approved as Recommended, 2026-12-18)

> **Decisions: approved as recommended, 2026-12-18.** All recommended defaults below are locked in for implementation.

| ID | Decision | Options | Recommended default |
| --- | --- | --- | --- |
| **D1** | Require the Decide-then-Speak gate on **all** proactive/background messages (rhythm wakes, scheduled briefs, agent nudges)? | **Yes / No** | **Yes** |
| **D2** | Which backend runs the Tier-1 cheap decision step when the deterministic Tier-0 rule gate cannot decide alone? | **(A) Already-loaded single local model** (`max_tokens <= 128`, thinking OFF, via `noevia-inference-gate`) vs **(B) Wait for NPU/CPU micro-decider (`d1-2B` / `decider_contract.py`)** | **(A) Single loaded local model now**, behind the `decider_contract.py` interface so **(B) 0-VRAM NPU/CPU micro-decider** plugs in cleanly once qualified |
| **D3** | When the local GPU is busy with your active chat, should a background Decide call **defer to the next tick / waiting room** rather than queue behind your chat? | **Yes (defer immediately)** / **No (queue behind chat)** | **Yes (defer immediately)** — protects interactive latency and honors single-model 16 GB budget |
| **D4** | Enforce Pino's **anti-repetition cap** (zero repeats when world state is unchanged; never emit the same rationale phrasing 3 times)? | **Yes / No** | **Yes** |
| **D5** | For simple status notices (e.g., `run_all.py` failure with a new error signature), allow **template-only Speak** (0 LLM tokens) instead of calling the LLM to rephrase? | **Yes (0-LLM template for routine alerts, LLM Speak only for synthesis/briefs)** vs **Always LLM Speak** | **Yes (0-LLM template for routine alerts)** — faster, cheaper, strictly factual |

---

## 1. The Problem

Today in Noevia, proactive messages follow two extremes:

1. **Raw stdout dumps (`noevia-rhythm`):** `rhythm-run.sh` writes raw script stdout into `rhythm/outbox/*.md`, and `noevia_rhythm_wake.py` prints up to 3 notes blindly into chat. There is no cheap judgment step deciding whether a note is worth interrupting the owner *now*, parking in the waiting room, or merging with an existing thread.
2. **Single-pass generation in agent runs:** A standard LLM completion chooses words and tool intentions in the same breath. Without separating **Decide -> Verify/Execute -> Speak**:
   - The model can narrate *"I'm checking X and updating Y"* and then fail or hit a policy wall, leaving a false promise in chat.
   - Repeated scheduled ticks drift into repetitive boilerplate (*"Everything looks good, just checking in!"*).
   - Running full-context generation with thinking enabled on a 35B model just to decide *"nothing to say"* burns seconds of GPU time on a single-model 16 GB host (as seen historically before `#4237` fixed thinking-off).

---

## 2. How Pino Does It (Cited)

Sources verified directly: `idea-sources/notes/2026-12-18-pino-research-dossier.md` (§2 Stages 3–4), `protocol.pinos.world` (`THINK()` pseudocode and Stages `03 Decide` & `04 Speak`), `pinos.world/facts`, and live `GET https://pinos.world/api/v1/feed` (sampled 2026-12-18).

1. **Two-Step Split (`protocol.pinos.world`):**
   ```js
   // DECIDE FIRST, THEN SPEAK
   IF (SOMETHINGHAPPENED(NOW)) {
     SPEAK(DECIDE(NOW));
   } ELSE {
     WAIT();
   }
   ```
   - **Stage 3 — Decide (`checked before anything acts`):** Invoked only when something happened. Receives what is nearby, felt state, active mind items, and currently open actions. Outputs **1 to 3 small typed moves** plus a brief reason (`why`). The world checks and executes (or turns down impossible moves) and returns `{ ok: true | false }` plus the real outcome.
   - **Stage 4 — Speak (`what it says is what it did`):** *"Only then are the words written, from the choice, the feeling and the memory behind it. It thinks when there is something to think about, and speaks when there is something to say."* Result: Pino never says he is going to the cafe and then goes to bed.
2. **Firm Anti-Repetition Guards (`protocol.pinos.world`, dossier §2):**
   - Live counters published on `protocol.pinos.world`:
     - **`0 of 43` repeats when nothing had changed**
     - **`3,615` reasons, none said three times**
3. **Existing Noevia Building Blocks:**
   - `rs/crates/autorouter/src/decider.rs` already implements Rung 0 deterministic hard invariants (`< 0.5 ms`, transient in-memory features, zero raw text logged).
   - `rs/crates/model-decider/src/` (`classify.rs`, `pick.rs`) already separates fixed-rule classification from bounded model decisions.
   - `workspace/llm-wiki-v0/Index/decider_contract.py` already defines `blind_predict()`, determinism checks (`temperature=0`, pinned seed), and latency telemetry (`measure()`).

---

## 3. How Noevia Would Do It

### 3.1 Three-Phase Pipeline: Decide -> Execute -> Speak

Every autonomous candidate (`TickProposal` from Mechanic 1, scheduled routine completion, or background agent follow-up) passes through three strictly ordered stages:

```
Candidate Event (from Mechanic 1 TickProposal, schedule, or agent run)
  |
  v
+-----------------------------------------------------------------------+
| PHASE A: DECIDE (Cheap, Typed, Deterministic-First)                   |
|                                                                       |
|  Tier 0 (0 ms, 0 GPU, pure code):                                     |
|    1. Rung-0 privacy & kill-switch check (Diary forbidden; paused?)   |
|    2. World-state fingerprint hash vs last emitted state              |
|       -> Unchanged? HARD DROP (`silent`, reason: `unchanged_state`)   |
|    3. Anti-repetition check on `(action_kind, target_id, sig)`        |
|       -> Duplicate within cooldown? HARD DROP (`silent`)              |
|    4. Budget check (Mechanic 3): quiet hours or cap hit?              |
|       -> Non-urgent? Route straight to `defer_to_waiting_room` (0 LLM)|
|                                                                       |
|  Tier 1 (ONLY if Tier 0 marks candidate `ambiguous`):                 |
|    - Check inference-gate: interactive owner turn active?             |
|        -> YES: defer immediately (never contend with owner chat)      |
|    - Single structured call (`max_tokens <= 128`, `temperature = 0`,  |
|      `thinking = off`, grammar/JSON schema constrained):              |
|      Returns DecisionEnvelope:                                        |
|      {                                                                |
|        "decision": "silent" | "defer_to_waiting_room"                 |
|                   | "run_tool_proposal" | "notify_owner",             |
|        "moves": [ { "tool": "...", "args": {...} } ],  // 0..=3       |
|        "reason_code": "new_failure|aging_thread|brief|curiosity|...", |
|        "rationale": "<= 140 chars plain explanation",                 |
|        "urgency": "low" | "normal" | "high"                           |
|      }                                                                |
+-----------------------------------------------------------------------+
  |
  | (if `silent` -> stop; if `defer_to_waiting_room` -> Mechanic 3)
  v
+-----------------------------------------------------------------------+
| PHASE B: VERIFY & EXECUTE (Before Any User-Facing Words)              |
|                                                                       |
|  - If `moves` is non-empty:                                           |
|      Validate every move against `#4245`/`#4268` `ResolvedTaskTools`, |
|      `ToolSession` (`find_tools`), and live `LivePolicy`.             |
|      Execute read-only allowed moves OR pause on approval card.       |
|      Capture immutable `ExecutionReceipt`:                            |
|      `{ run_id, move_results: [{ tool, ok, error_code, summary }],    |
|         pending_approval_id: Option<String> }`                        |
|  - If a move was rejected/failed -> feed setback to Mechanic 1;       |
|      re-evaluate whether owner still needs a notice.                  |
+-----------------------------------------------------------------------+
  |
  v
+-----------------------------------------------------------------------+
| PHASE C: SPEAK (Grounded Strictly in Verified Receipts)               |
|                                                                       |
|  - Routine alerts (if D5=Yes): deterministic template (0 LLM tokens). |
|  - Synthesis / brief / conversational nudge: bounded local Speak call |
|    (`max_tokens <= 256`, `thinking = off`) receiving ONLY:            |
|      1. `ExecutionReceipt` (verified truth of what happened)          |
|      2. `feeling.words` + `top_need` (from Mechanic 1)                |
|      3. Active mind summary + <= 2 cue-matched memories (Mechanic 4)  |
|      4. Forbidden-phrase list (last 10 emitted rationales)            |
|  - Post-generation truthfulness & anti-repetition check:              |
|      * Rejects if message claims an unexecuted tool/action            |
|      * Rejects if normalized rationale/body repeats >= 2 prior emits  |
|      * On rejection: 1 deterministic fallback template, never retry   |
|        loop or silent hallucination.                                  |
+-----------------------------------------------------------------------+
```

### 3.2 Anti-Repetition Engine (Deterministic, Zero-LLM)

To match Pino's verified guarantees (`0` no-change repeats; no reason emitted 3 times):

1. **State-Change Guard:** Every candidate carries `world_state_hash = sha256(sorted_canonical_signals)`. If `world_state_hash == last_emitted_hash[family]` and no new external event arrived since `last_emitted_at`, Tier 0 drops the message unconditionally (`0%` repeat rate on unchanged state).
2. **Rationale 3-Strike Guard:** Normalize every emitted `rationale` and message opening (lowercase, strip punctuation/dates/numbers, collapse whitespace, compute exact hash + 3-gram Jaccard similarity):
   - Maintain a rolling ring buffer of the last `64` emitted messages (or 14 days) per user/channel.
   - If an exact normalized rationale has been used **2 times**, it is added to the hard blocklist (can **never** be emitted a 3rd time).
   - If Jaccard 3-gram similarity against any message in the last 24 hours exceeds `0.70` and the world state delta is minor, suppress or switch to the compact delta-only template.

### 3.3 Single-Model 16 GB Budget & NPU Plug-In Contract

- **One model at a time, 16 GB max:** Tier-1 Decide NEVER loads or swaps a second GPU model. It reuses the single active local model served behind `noevia-inference-gate` with `thinking = off`, short bounded prompt (`<= 1,500` tokens), and `max_tokens <= 128` (target latency `< 1.5s` on the local 35B MoE).
- **Interactive priority:** Before issuing a Tier-1 Decide or Phase-C Speak call, the dispatcher queries `noevia-inference-gate` lease status. If Slot 0 (interactive owner chat) is active, background autonomy yields immediately and defers rather than queuing GPU work behind the owner.
- **Future 0-VRAM micro-decider:** Tier 1 adheres to the `decider_contract.py` shape (`predict(envelope) -> validated_enum`, deterministic seed, latency telemetry). When a dedicated CPU/NPU 0.5B–2B classifier (0 MB GPU VRAM) passes blind held-out qualification, Tier 1 can switch to it without changing Phases B or C.
- **No Diary & ToS-Clean:** Decision inputs are strictly non-Diary (`SessionPrivacy::StandardLocal`). No commercial cloud API is ever called for Decide/Speak in local autonomy, and no cloud completions ever enter decision logs or training datasets. Any GPU benchmarking on the local inference host uses inbox `CLAIM` / `RELEASE` lines.

---

## 4. Data & Storage Involved

| Store | Path / Table | Format | Purpose | Retention & Bounds |
| --- | --- | --- | --- | --- |
| Decision audit ledger | `server-agents` SQLite `audit` table (existing) + new `decision_events` table (or `run_events` rows with `event = 'decide_gate'`) | Structured codes & hashes ONLY (never raw prompts or Diary text) | Track `decision`, `tier` (`0`/`1`), `reason_code`, `world_state_hash`, `latency_ms`, `tokens_out`, `suppressed_by` | Rolling 30 days / max 10,000 rows |
| Anti-repetition ring | `server-agents` SQLite `agent_repetition_ring` (per user/channel) | `{ family, world_state_hash, rationale_hash, ngram_fp, count, last_at }` | Enforce `0` unchanged repeats and `< 3` rationale repeats | Capped at 64 entries per channel / 14-day TTL |
| Execution receipt | Existing `runs` + `run_events` tables in `rs/crates/server-agents/src/lib.rs` | Existing schema | Ground Phase C Speak strictly in verified tool/approval outcomes | Existing retention |
| Spoken output | Existing `feed_items` / `agent_feed_messages` (Noevia Web) and `$RHYTHM_OUT` -> `rhythm/outbox/` (Hermes chat) | Markdown, capped at 2,000 chars for proactive nudges (6,000 chars for daily brief) | User-facing delivery | Existing retention |

---

## 5. Measurable Acceptance Tests

1. **Zero-repeat on unchanged state (`test_decide_zero_unchanged_repeats`):** Replay 50 identical `TickProposal` snapshots with identical `world_state_hash`. Assert: `0` Tier-1 LLM calls after tick 1, `0` user-facing messages after tick 1 (`0/49` repeat rate), all 49 logged as `silent:unchanged_state`.
2. **3-strike rationale block (`test_anti_repetition_never_emits_third_time`):** Attempt to emit 5 distinct events whose Speak output reuses the same normalized rationale string. Assert emissions #1 and #2 succeed, emission #3 is blocked/re-routed to deterministic delta fallback, and the repeated rationale count in emitted history is strictly `<= 2`.
3. **Truthfulness invariant (`test_speak_cannot_claim_unexecuted_action`):** Feed a mocked `ExecutionReceipt` where `moves = [{ tool: "project_search", ok: false, error_code: "policy_denied" }]` and a hostile/hallucinating Speak mock outputting *"I searched your project files and found 3 matches"*. Assert the Phase-C post-check rejects the hallucinated text and falls back to the verified failure template (*"Could not run project search (`policy_denied`)."*).
4. **Tier-1 budget & thinking-off enforcement (`test_decide_token_and_latency_caps`):** Assert every Tier-1 request payload sets `max_tokens <= 128`, `temperature == 0.0`, `thinking == false`, and `model == currently_loaded_local_model` (zero model-swap calls).
5. **Interactive owner preemption (`test_background_decide_defers_when_owner_active`):** Simulate an active Slot-0 owner chat lease on `noevia-inference-gate`. Trigger a background Decide call. Assert it defers in `< 50 ms` without submitting an inference request.
6. **Diary seal & schema validation (`test_decide_rejects_diary_and_malformed_json`):** Pass a `DiaryPrivate` context -> assert fail-closed `Err(DiaryForbiddenInBrain)`. Return malformed JSON or unknown `decision` enum from a mocked Tier-1 model -> assert fail-closed fallback to `silent` (never crashes, never emits raw model output to user).
7. **Mutant-kill checks:** Mutate (a) `world_state_hash` check to always return changed, (b) 3-strike threshold from `< 3` to `< 10`, (c) Phase-B/Phase-C ordering to allow Speak before `ExecutionReceipt` — each mutant MUST fail tests above.

---

## 6. Risks & Mitigations

| Risk | Severity | Mitigation |
| --- | --- | --- |
| **Over-suppression hides a genuinely urgent error** | Medium | New failure signatures always change `world_state_hash` (guaranteed to pass Tier 0); `urgency: "high"` (e.g., repeated sandbox integrity failure or owner-requested task approval) bypasses soft phrasing dedup via deterministic alert template. |
| **JSON/enum drift from local 35B model during Tier-1 Decide** | Medium | Constrain output with `llama.cpp` JSON grammar/schema + strict parser; any parse failure fails closed to `silent` (logged as `decide_parse_error` counter) rather than leaking JSON or hallucinating. |
| **Speak step still leaks extra tokens or latency** | Low | Routine alerts use 0-LLM templates (D5); LLM Speak is capped at `256` tokens, `thinking = off`, and yields to interactive chat. |
| **False-positive truthfulness rejection on harmless prose** | Low | Post-check checks concrete action-claim patterns against `ExecutionReceipt.move_results` (e.g., claiming a tool ran when `move_results` is empty or `ok == false`), rather than brittle keyword matching on general prose. |
| **Log leakage of private text in repetition ring** | High | Store only SHA-256 hashes (`world_state_hash`, `rationale_hash`) and 3-gram numeric hashes in `agent_repetition_ring`; zero raw user/journal prose in audit tables. |

---

## Implementation Alignment Notes (Wave 4 PR 2)

- **Rhythm-Tick Dispatch Under `NOEVIA_DECIDE_SPEAK_V1=1` (Decision D1):**
  - When a rhythm tick produces `TickDecision::Propose`, `run_decide_execute_speak` executes as the Phase-A/B/C gate before run dispatch:
    - `Silent` / `DeferToWaitingRoom`: `TickState` is CAS-committed and **no** task run is spawned.
    - `NotifyOwner` / `RunToolProposal` with an open Phase-B `ToolDecision::Ask` approval run: `TickState` and the Phase-B setback are CAS-committed atomically, and the real `needs-input` approval run owns execution (on owner approve, the tool runs through the normal Diary-guarded `execute_one_tool` + `ToolHost` path and finishes in terminal state `"done"`/`"failed"`; on reject/expiry/stale drop, it finishes `"cancelled"`).
    - `NotifyOwner` / `RunToolProposal` without a pending Ask run: the proposal proceeds through the existing two-phase stage -> CAS commit -> spawn path (`commit_validated_bundle_with_admission`) so task-producing rhythm ticks continue dispatching real runs, followed by any deferred Phase-B setback.
- **D1 Scope Across Proactive vs. Non-Autonomous Feed Posts:**
  - **Gated by Decide-Then-Speak when `NOEVIA_DECIDE_SPEAK_V1=1`:** rhythm-tick proposals (`agents_tick.rs`), scheduled briefings (`agents_runner.rs`, `kind: "briefing"` with `trigger != "manual"`), and Flow `notify` notes (`flows.rs`).
  - **Exempt as non-autonomous / user-initiated or operational:** user-clicked manual briefings (`trigger == "manual"`), user-initiated manual tasks, and operational failure/waiting-for-model notices (`fail_with_notice`, `add_feed_if_waiting`).
