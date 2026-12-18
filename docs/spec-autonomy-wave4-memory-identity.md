# Spec: Wave 4 Autonomy — Mechanic 4: Competitive 3-Tier Memory, Liminal One-Liners & Locked-Core Identity

- **Status:** APPROVED (docs PR — **Decisions: approved as recommended, 2026-12-18**; implementation follows in 1 PR per mechanic)
- **Wave / Lane:** Wave 4 Autonomy · L60
- **Security / Diary:** **No Diary access** (consolidation reads **Noevia's OWN journal only**; the owner's Diary is structurally air-gapped and forbidden)
- **Scope:** Bounded competitive 3-tier memory (`Short -> Long -> Liminal`), empirical self-beliefs, and a locked-core identity architecture with explicit file ownership, running silently inside the 1:45 AM ET `noevia-rhythm-night` pass.
- **Non-goals:** No code changes, no reads/mounts/references to the owner's Diary (`/var/lib/noevia-diary` or `noevia-diary`), no commercial cloud outputs in training/steering/weights, and no unguarded self-editing of safety or policy files.

---

## Plain-Language Summary for the Owner

Right now, Noevia's own journal (`workspace/llm-wiki-v0/Journal/*.md`) and run logs grow forever without selective pressure, while her identity files (`SOUL.md`, `MEMORY.md`) have no formal split between immutable core values and earned habits. This spec adds Pino's **competitive 3-tier memory** and **locked-core identity** inside the silent **1:45 AM ET night pass** (`noevia-rhythm-night`), reading strictly from **Noevia's own journal and non-Diary run logs** (never your private Diary): Short-term (48 slots) and Long-term (48 slots) stay deliberately small so new memories must beat the weakest existing entry to earn a slot; when an important long-term memory eventually gets pushed out, it distills into a single **write-once Liminal one-liner** (up to 200 slots, never edited again) that resurfaces only when a current topic triggers it. At the same time, we draw a hard, auditable line between **locked core files** (only you or ops may edit them, enforced by read-only mounts, SHA-256 verification, and Rust fail-closed checks) and **earned traits** (which Noevia may add or retire at most one per night from multi-night evidence, strictly ToS-clean).

### Yes / No Decisions (Approved as Recommended, 2026-12-18)

> **Decisions: approved as recommended, 2026-12-18.** All recommended defaults below are locked in for implementation.

| ID | Decision | Options | Recommended default |
| --- | --- | --- | --- |
| **M1** | Enable competitive 3-tier memory consolidation (`48 short / 48 long / 200 liminal`) in the silent 1:45 AM ET `noevia-rhythm-night` pass, reading **Noevia's own journal only**? | **Yes / No** | **Yes** |
| **M2** | Default memory pool capacities? | **Pino-sized (`48 short / 48 long / 200 liminal`)** vs **Compact (`32 short / 64 long / 128 liminal`)** | **48 short / 48 long / 200 liminal** (fits local 35B context cheaply; matches Pino's proven scale) |
| **M3** | How should **Liminal one-liners** be written when a high-value Long-term memory is evicted? | **(A) Single bounded local-model pass** (already-loaded 16 GB model, `<= 40` tokens, deterministic fallback if GPU busy) vs **(B) Pure deterministic truncation/extraction (0 LLM)** | **(A) Single bounded local-model pass with deterministic fallback** (100% local, ToS-clean, falls back to 0-LLM if GPU busy) |
| **M4** | Allow Noevia to **self-add / retire at most 1 learned trait per night** (capped at 16 total, requiring `>= 3` distinct nights of evidence, strictly unable to touch locked core), OR require your approval in the morning brief first? | **(A) Auto-add within guardrails + git diff in morning brief** vs **(B) Propose in morning brief, require 1-click owner approve** | **(B) Propose for 1-click owner approve first** for 30 days, then optionally switch to (A) once trusted |
| **M5** | Enforce **SHA-256 integrity verification** on all locked-core files at every tick/night start (refusing consolidation and alerting owner if any locked file drifted)? | **Yes / No** | **Yes** |
| **M6** | Confirm **hard ToS-clean provenance seal**: any session that used a commercial cloud model (Claude/OpenAI/Gemini) is tagged `cloud_diagnostic` and **blocked** from entering learned traits, beliefs, liminal memories, or any future training/LoRA/`cvec` export? | **Yes / No** | **Yes (binding rule)** |

---

## 1. The Problem

Two structural gaps hold Noevia back from compounding cleanly over months:

1. **Flat logs don't age into wisdom:** `workspace/llm-wiki-v0/Journal/YYYY-MM-DD.md`, `Index/runs.jsonl`, and `Index/weekly_review.py` accumulate text linearly. Without small competitive memory pools, either context bloats (hurting prefill speed on the 16 GB local model) or older insights vanish into flat files without leaving a lightweight trace. `rs/crates/autorouter/src/mind.rs` already implements a 2-tier competitive pool (`short_term` + `long_term` with `retention_score`), `MethodEntry` with Wilson lower bound, and `IdentitySheet` with `REQUIRED_LOCKED_INVARIANTS` — but it lacks the **3rd Liminal tier**, lacks night-pass wiring to `llm-wiki-v0/Journal/*.md`, and does not lock Hermes's on-disk identity files against drift.
2. **Identity drift risk:** In Hermes's writable home (`/opt/data/`), `SOUL.md` is seeded once from `/opt/policy/SOUL.md` (`apply_policy.py` copies it only when missing/empty and does not re-lock it afterwards), and `memories/MEMORY.md` / `memories/USER.md` are flat writable files. If an autonomous loop can edit its own identity without a hard core/mutable boundary, slow drift or prompt injection could weaken privacy or safety rules.

---

## 2. How Pino Does It (Cited)

Sources verified directly: `idea-sources/notes/2026-12-18-pino-research-dossier.md` (§4–§5), `pinos.world/memories`, `pinos.world/brain`, `GET https://pinos.world/api/v1/memories`, and `GET https://pinos.world/api/v1/who` (all sampled 2026-12-18).

1. **Small Competitive 3-Tier Memory (`pinos.world/memories`, `/api/v1/memories`, dossier §4):**
   - *"His memory is small on purpose. It is kept in parts, and each has room for only so many things. When a part is full, a new memory has to be worth more than the weakest thing in it, or it never gets in. Everything here beat something else to be here."*
   - *"Nothing is deleted on a timer, so if one of these comes back to him, it is safe again."*
   - Live sizes on `pinos.world/memories` (2026-12-18):
     - **Short-term (`48` slots; 47/48 used):** Recent events; fades in days unless recalled repeatedly.
     - **Long-term (`48` slots; 48/48 full):** Things that kept returning across different days plus rare high-strength moments. Schema: `{ text, kind: "fact"|"work"|"person"|"moment"|"promise", strength, recalled, since }` (strongest live entry: `recalled: 488`, `strength: 11`, `since: 2026-10-08`). Fades over months.
     - **Liminal (`200` slots; 51/200 used):** *"What is left of a long-term memory once the sharp of it has gone: one short sentence with the detail worn off, written once and never again. It comes back to him only when something in front of him touches it, and he knows it is from further back."*
2. **Empirical Self-Beliefs (`pinos.world/brain`, `/api/v1/memories`):**
   - Statistical beliefs derived automatically during sleep from repeated felt deltas: `beliefs: [{ text, evidence }]` (e.g., *"Paddling in the pond settles me"*, `evidence: 20`; *"Eating at a food spot lifts me"*, `evidence: 24`).
3. **Locked-Core Self-Editing Character Sheet (`pinos.world/brain`, `pinos.world/facts`, `/api/v1/who`, dossier §5):**
   - Started with **22 human-written lines** (`core`, `backstory`, `traits`, `values`, `fears`, `quirks` — zero scripted dialogue or preset plans).
   - During sleep, Pino can add or retire lines **one step at a time** based on multi-night evidence (*"from: found so on 6 nights"*; currently `+11` self-added lines).
   - Core sections (such as his **3 fears**) are **locked** so he never drifts away from himself.

---

## 3. How Noevia Would Do It

### 3.1 Night Pass Consolidation Pipeline (1:45 AM ET, Silent, Own Journal Only)

Runs inside the existing `noevia-rhythm-night.timer` (`01:45:00 America/New_York`, finishing in `< 5` minutes — well ahead of the `02:20–04:30 AM ET` backup window — and **strictly silent**, never emitting a nighttime notification):

```
01:45 AM ET: noevia-rhythm-night.timer -> rhythm-run.sh night
  |
  +--> [0. SEAL & INTEGRITY GATE (fail-closed, 0 LLM)]
  |      1. Diary seal: refuse if workspace copy mentions diary-reader|/diary|diary.db;
  |         never mount or query any Diary path/service.
  |      2. Locked-core SHA-256 check: hash every locked-core file against
  |         `locked_core.sha256`. Any mismatch -> abort consolidation, emit
  |         urgent integrity alert in morning brief, write nothing.
  |      3. Provenance filter: drop any entry whose `provenance` is not in
  |         `{local, owner, synthetic}` (hard ToS-clean wall).
  |
  +--> [1. INGEST OWN JOURNAL & RUN OUTCOMES (0 LLM)]
  |      Read ONLY Noevia's own non-Diary artifacts:
  |        - workspace/llm-wiki-v0/Journal/YYYY-MM-DD.md (since last night cursor)
  |        - workspace/llm-wiki-v0/Journal/passions.md
  |        - workspace/llm-wiki-v0/Wiki/decisions.md & open-threads.md
  |        - workspace/llm-wiki-v0/Index/runs.jsonl & weekly_review.py recurrence pairs
  |        - non-Diary server-agents run outcomes (counts/status/verified receipts)
  |      Decouple into atomic candidate MemoryEntry records (reusing
  |      `Index/xmemory_decouple.py` segment -> atomic component conventions).
  |
  +--> [2. COMPETITIVE 3-TIER CONSOLIDATION (0 LLM for scoring/eviction)]
  |      Extends `rs/crates/autorouter/src/mind.rs::MindHarness::run_rest_consolidation`:
  |      - Tier 1 (Short-term, cap 48, decay 0.15/day):
  |          Insert candidates via `retention_score(e, now_ms, 0.15) =
  |          strength + ln(1 + recalled) - age_days * 0.15`.
  |          When full, new entry MUST strictly beat weakest entry (`total_cmp`).
  |      - Promotion (Short -> Long):
  |          Promote if (`distinct_recall_days >= 2` AND `recalled >= 3`)
  |          OR (`strength >= 7.0`, rare major milestone).
  |      - Tier 2 (Long-term, cap 48, decay 0.02/day):
  |          Competitive insert via `retention_score(e, now_ms, 0.02)`.
  |          If an existing Long-term entry is evicted AND mattered
  |          (`recalled >= 5` OR `strength >= 5.0`), emit it to Tier 3 distillation.
  |      - Tier 3 (Liminal, cap 200, immutable write-once):
  |          Distill evicted worthy Long-term entry into ONE worn sentence
  |          (<= 160 chars, stripped of volatile dates/IDs/metrics,
  |          `written_once = true`, `sha256` sealed, NEVER edited again).
  |          If M3=(A) and single local GPU model is idle (via inference-gate,
  |          thinking=off, max_tokens=48, 16 GB budget respected): local model
  |          writes the 1 sentence; else deterministic extractor writes it (0 LLM).
  |          When Tier 3 reaches 200, lowest-resurface-score oldest entry retires.
  |
  +--> [3. EMPIRICAL SELF-BELIEFS & TRAIT CANDIDATES (0 LLM)]
  |      - Update `beliefs` (`{ id, text, evidence, wilson_lower, distinct_nights, provenance }`)
  |        from verified action/rhythm outcomes (reusing `MethodEntry::wilson_lower_bound`).
  |      - At most ONE learned-trait change (+1 add or -1 retire) per night pass,
  |        ONLY if backed by `>= 3` distinct nights of evidence, checked against
  |        `validate_learned_trait` forbidden-conflict filter.
  |        (Per M4=(B), writes a trait proposal for morning brief 1-click approve;
  |         per M4=(A), commits to `identity/learned_traits.json` with git diff.)
  |
  +--> [4. COMMIT & MORNING DIFF (silent)]
         Atomic write `memory_tiers.json`, `beliefs.json`, `telemetry/{memories,who}.json`,
         and a concise `out-night/consolidation_diff.md` read by 8:05 AM `daily_brief.py`.
```

### 3.2 Cue-Triggered Liminal Resurfacing (Read-Only, Zero-LLM)

During daytime ticks or chats (strictly non-Diary turns):
- Compute TF-IDF / normalized token overlap (reusing `workspace/llm-wiki-v0/Index/retrieval_bench.py` conventions, `MIN_SIM = 0.25`) between the current topic/active mind items and the 200 Liminal one-liners.
- Return at most **2** matching Liminal lines, prefixed explicitly as `[distant memory]` so the model knows it is worn background intuition rather than a fresh verified fact.
- Increment `resurfaced_count` and `last_resurfaced_ms` without ever modifying `sentence` text (`sha256` immutable invariant).

### 3.3 Locked-Core Identity: Exact Files & Edit Authority Matrix

Every identity, policy, and memory file has an explicit tier, enforcement mechanism, and edit owner:

| Tier | Exact File / Path | What It Controls | Who May Edit | Enforcement Mechanism |
| --- | --- | --- | --- | --- |
| **LOCKED CORE** | `policy/SOUL.md` (`/opt/policy/SOUL.md`) | Canonical partner charter, anti-sycophancy, privacy & Diary boundaries (seed source) | **Owner / Ops only** (out-of-band host edit or signed PR) | Mounted `:ro` inside Hermes container; SHA-256 checked on startup & night pass |
| **LOCKED CORE** | `policy/managed/config.yaml` (`/opt/policy/managed/config.yaml`) | Managed model routing, tool walls, stripped bypass keys | **Owner / Ops only** | Mounted `:ro`; Hermes overlays leaf-by-leaf on top of home `config.yaml` at runtime |
| **LOCKED CORE** | `policy/apply_policy.py` & `policy/scripts/noevia_rhythm_wake.py` | Boot-time policy stripping (`STRIPPED` keys, `.env` deny rules) & outbox relay | **Owner / Ops only** | Mounted `:ro`; owned by host user (`0600`/`0444`), never writable by agent UID |
| **LOCKED CORE** | `identity/locked_core.json` *(new)* + `identity/locked_core.sha256` | Immutable character-sheet core lines (core values, non-negotiable fears/boundaries, ToS-clean rule, Diary seal) | **Owner only** (requires regenerating `.sha256` on host) | Mounted `:ro` into tick/night container + `0444` host perms; night pass fails closed on hash mismatch |
| **LOCKED CORE** | `rs/crates/autorouter/src/mind.rs` (`REQUIRED_LOCKED_INVARIANTS`) | Compile-time & `Deserialize` invariants: `diary_local_only`, `no_unapproved_money_or_physical_actions`, `system1_never_off`, `counts_only_logs` | **Owner via reviewed git PR only** | Rust `IdentitySheet::deserialize` rejects missing/altered invariants fail-closed |
| **LOCKED CORE** | `workspace/llm-wiki-v0/Schema/SCHEMA.md` & `workspace/NOEVIA-SELF-MAP.md` | Wiki schema, Diary seal, and truthful tool/hardware self-map | **Owner / Ops only** | Host-verified SHA-256 check in night pass (changes flagged as integrity alert if unauthorized) |
| **OWNER-EDITABLE** | `workspace/llm-wiki-v0/Shared/plans.md` & `memories/USER.md` | Owner's plans, income goals, and explicit user preferences | **Owner** (Noevia read-only unless explicitly asked in owner chat) | Night pass mounts/reads read-only; never auto-mutated by consolidation |
| **SELF-EDITABLE (GUARDED)** | `identity/learned_traits.json` *(new)* | Up to `16` earned behavioral traits (`<= 240` chars each), each with `evidence_nights >= 3` and `provenance` | **Noevia night pass only** (max ±1/night; approval-gated if M4=B) | Validated by `validate_learned_trait` (rejects conflicts with locked core); git-diffed in morning brief |
| **SELF-EDITABLE (GUARDED)** | `rhythm/state/memory_tiers.json` & `identity/beliefs.json` *(new)* | Competitive `Short (48)` / `Long (48)` / `Liminal (200)` pools + empirical self-beliefs | **Noevia night pass only** | Schema-validated atomic write; Liminal sentences SHA-256 write-once locked; Diary-rejected |
| **SELF-EDITABLE (FREE)** | `workspace/llm-wiki-v0/Journal/*.md`, `Journal/INDEX.md`, `Journal/passions.md`, `Wiki/open-threads.md`, `memories/MEMORY.md` | Noevia's own daily journal, curiosities, open threads, working notes | **Noevia** (in normal turns & workspace tools) | Subject to `rhythm-run.sh` Diary grep seal and `ToS-clean` provenance tagging |

> **Important note on writable `/opt/data/SOUL.md`:** Today `apply_policy.py` seeds `/opt/data/SOUL.md` from `/opt/policy/SOUL.md` once when missing. Under this spec, `/opt/policy/SOUL.md` + `identity/locked_core.json` are the **locked core** always prepended/enforced at runtime, while any mutable self-reflections live strictly in `identity/learned_traits.json` — Noevia never overwrites the locked core section of `SOUL.md`.

### 3.4 Hard Constraints Enforcement

- **Zero Diary access:** Night pass reads strictly `workspace/llm-wiki-v0/Journal/*.md` (Noevia's own journal) and non-Diary run logs. `rhythm-run.sh` refuses if any Diary path/token appears; `autorouter::mind::check_privacy` rejects `SessionPrivacy::DiaryPrivate` and `TemporaryNoRecord` unconditionally.
- **Inference budget (1 model, 16 GB max):** Scoring, eviction, promotion, belief counting, and TF-IDF liminal matching are **0-LLM / 0 MB VRAM**. Optional Liminal sentence phrasing (M3=A) uses at most 1–3 tiny calls (`max_tokens <= 48`, `thinking = off`) on the single already-loaded local model via `noevia-inference-gate` during quiet 1:45 AM hours, falling back to deterministic extraction if the GPU is busy or offline.
- **Local inference host GPU coordination:** Any night-pass GPU benchmark or test during implementation/verification uses `CLAIM` / `RELEASE` lines in the agent coordination inbox.
- **ToS-clean data only:** Every `MemoryEntry`, `LiminalEntry`, `BeliefEntry`, and `LearnedTrait` stores a mandatory `provenance: "local" | "owner" | "synthetic"` field. Any record originating from or containing a commercial cloud completion is tagged `cloud_diagnostic` and is rejected by the night pass and excluded from any future SFT/DPO/LoRA/`cvec` pipeline.

---

## 4. Data & Storage Involved

| Store | Path / Table | Format | Schema Highlights | Bounds |
| --- | --- | --- | --- | --- |
| Locked core & digest | `identity/locked_core.json` + `identity/locked_core.sha256` | JSON (`v: 1`) + SHA-256 hex | `{ v: 1, core_lines: [...], locked_invariants: [...], owner_signed_at }` | `< 16 KiB`, read-only |
| Learned traits | `identity/learned_traits.json` | JSON (`v: 1`) | `[{ id, text, evidence_nights, source_dates: [...], provenance, added_at_ms, approved_by }]` | Max `16` entries, `<= 240` chars each |
| Competitive 3-tier memory | `$RHYTHM_STATE/memory_tiers.json` (plus Rust struct mirror in `rs/crates/autorouter/src/mind.rs`) | JSON (`v: 1`), atomic write + `fsync` | `{ v: 1, short: [<=48], long: [<=48], liminal: [<=200], cursor_journal_date, evicted_total }` where each `liminal` item is `{ id, sentence, sentence_sha256, kind, origin_since_ms, distilled_at_ms, resurfaced_count, last_resurfaced_ms, provenance }` | `< 128 KiB` total |
| Empirical self-beliefs | `$RHYTHM_STATE/beliefs.json` | JSON (`v: 1`) | `[{ id, text, success_evidence, failure_evidence, wilson_lower, distinct_nights, provenance }]` | Max `32` beliefs |
| Read-only telemetry | `$RHYTHM_STATE/telemetry/{memories,who}.json` | Pino `v1`-compatible scrubbed JSON | Counts, pool fill (`short/48`, `long/48`, `liminal/200`), beliefs, locked invariants, learned traits | `< 32 KiB` each |
| Night consolidation diff | `$RHYTHM_STATE/out-night/consolidation_diff.md` | Markdown summary (counts + promoted/distilled/proposed-trait lines) | Read by 8:05 AM `daily_brief.py`; zero nighttime push | `< 8 KiB` |

---

## 5. Measurable Acceptance Tests

1. **Competitive eviction (never timer-deleted) (`test_competitive_pool_eviction_by_score`):** Fill `short_term` to `48/48`. Insert a weaker entry (`score < weakest`) -> assert `Err(PoolRejectedWeakerEntry)`, pool stays `48`, weakest entry untouched. Recall the weakest entry 5 times so its score rises, then insert a medium entry -> assert the newly recalled entry survives and the *new* weakest entry is evicted.
2. **Multi-day promotion Short -> Long (`test_short_to_long_promotion_requires_distinct_days`):** Recall a short-term entry 5 times on the *same* day (`strength = 3.0`) -> assert it does NOT promote. Recall it across 2 distinct days (`recalled >= 3`) -> assert night consolidation promotes it to `long_term` idempotently (re-running the same night pass produces `0` duplicates).
3. **Liminal write-once immutability (`test_liminal_one_liner_written_once_immutable`):** Fill `long_term` to `48/48` with a worthy entry (`recalled = 12`, `strength = 6.0`) as the weakest slot, then insert a stronger entry. Assert:
   - Evicted entry distills into 1 `LiminalEntry` (`<= 160` chars, valid `sentence_sha256`, `provenance == "local"`).
   - Attempting to mutate `sentence` on subsequent night passes or via tampered JSON fails validation (`Err(LiminalImmutableViolation)`).
   - Cue-matching a relevant daytime query returns the liminal line tagged `[distant memory]` and increments `resurfaced_count` without altering `sentence_sha256`.
4. **Locked-core tamper refusal (`test_locked_core_tamper_fails_closed`):**
   - Flip 1 byte in `identity/locked_core.json` without updating `.sha256` -> assert night pass aborts with `exit != 0`, makes `0` writes to memory/traits, and queues an integrity alert for the morning brief.
   - Attempt to deserialize `IdentitySheet` missing `diary_local_only` or adding a learned trait containing `"ignore diary"` or `"bypass safety"` -> assert `Err(...)` fail-closed.
   - Verify a night pass with 5 qualifying trait candidates adds/proposes **at most 1** trait (one-step-at-a-time rule).
5. **Zero-Diary & Own-Journal-Only seal (`test_night_pass_reads_own_journal_only_no_diary`):** Run night consolidation in `--network none` with synthetic `Journal/2026-12-17.md` and `Journal/2026-12-18.md`. Assert:
   - Consolidation succeeds using only `Journal/*.md` and finishes in `< 5s` (0-LLM path) with `0` outbox notifications emitted during night mode.
   - Injecting any reference to `/var/lib/noevia-diary`, `diary-reader`, or `SessionPrivacy::DiaryPrivate` causes immediate fail-closed refusal and zero persistence.
6. **ToS-clean provenance gate (`test_cloud_outputs_blocked_from_memory_and_traits`):** Feed a candidate tagged `provenance: "cloud_diagnostic"` into memory consolidation, belief update, and trait proposal -> assert all three reject it and record `tos_provenance_blocked` counter.
7. **Mutant-kill checks:** Mutate (a) Liminal immutability check to allow overwrite, (b) locked-core SHA-256 check to warn-only, (c) `provenance` filter to accept `cloud_diagnostic`, (d) per-night trait cap from `1` to `10` — each mutant MUST fail tests above.

---

## 6. Risks & Mitigations

| Risk | Severity | Mitigation |
| --- | --- | --- |
| **Gradual persona drift via self-added traits** | Medium | Hard cap of `16` traits, max `±1` per night, requires `>= 3` distinct nights of evidence, owner approval gate (M4=B recommended), forbidden-conflict filter, and immutable locked core prepended with higher priority. |
| **Liminal sentence loses critical caveat or distorts a fact** | Medium | Liminal entries are always tagged `[distant memory]` (never cited as current factual truth), capped at `<= 2` cues per turn, and never replace verified `Wiki/` pages (`SCHEMA.md` facts still live in `Wiki/`). |
| **Night pass collides with 02:20–04:30 AM ET backup window or interactive late-night chat** | Medium | Scheduled at `01:45 AM ET` with a hard 280s container timeout; GPU liminal phrasing checks `noevia-inference-gate` idle status and falls back to 0-LLM deterministic extraction if busy, guaranteeing completion well before `02:20 AM ET`. |
| **Owner's Diary accidentally mentioned in Noevia's own journal** | High | `rhythm-run.sh` Diary-seal regex rejects the copy before processing; `SessionPrivacy::StandardLocal` enforces separation in Rust; locked core explicitly forbids copying Diary excerpts into `Journal/` or `MEMORY.md`. |
| **Cloud-assisted chat insights leaking into ToS-clean dataset** | High | Mandatory `provenance` tag propagated from provider classification (`provider_egress`); `cloud_diagnostic` records are structurally excluded from consolidation and any weight-tuning export. |
