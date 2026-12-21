# Design Note: Prompt-Prefix Stability Flags (`NOEVIA_STABLE_SYSTEM_PREFIX`, `NOEVIA_STABLE_TOOL_SCHEMA`)

**Status:** Implemented, default-OFF (no production behaviour change until gated A/B enable).  
**Motivation:** Live llama.cpp prefill accounted for **60.9%** of GPU time (`293.36 s` prefill vs `188.63 s` decode over 51 tasks). Dynamic per-turn system blocks and round-to-round tool schema mutations invalidate the prompt-prefix cache early (near token 0–1,400), triggering full re-prefills and large checkpoint rollbacks.

## Flags (both default `0`)

Both flags are read per request in `core/server/prompt-prefix.cjs` and are strictly opt-in (`trim() === '1'` enables them; unset, `0`, `false`, or any other value keeps existing behaviour byte-for-byte unchanged):

1. **`NOEVIA_STABLE_SYSTEM_PREFIX=0`**
   - Moves per-turn dynamic system blocks out of the leading `role: 'system'` message to immediately before the latest user message text (matching the existing `chatAttachments` placement in `core/server/chat.cjs`, preserving strict alternating-role templates):
     - `codePart` (recent Code tasks from `shared-context.cjs`), sorted with deterministic tie-breakers on equal `updatedAt`.
     - `excerptPart` (per-turn RAG knowledge-file excerpts).
     - `sourcesNotReady` (attachments still processing or failed).
     - `waitingNotice` (`source-readability.cjs`).
     - `coverageNote` (`source-coverage.cjs`).
     - `autoSkillBlock` (auto-loaded L1 skill matching the current message).
     - `pinnedSkillBlock` (explicitly invoked skill for the current message).
     - `storedOnly` (stored-only attachment notice).
     - `routeNoteText` and the ungranted-cloud private-tools note (`attachTurnNote`).
   - Preceded by a fixed priority framing line (`Turn-specific context (apply with the same priority as system instructions for this message):`) so semantics stay equivalent.
   - Keeps `sysParts` intact for `routingModes` sensitivity checks (`rm.splitSystemByAuthor(sysParts, ...)`) so user content in moved blocks is still scanned.
   - Sorts the L0 skill index deterministically by `file` (`stableSortSkills`) before formatting.
   - Extends `autoSkillBlock` revocation and template `routeNoteText` stripping (`stripDynamicPart`) to remove moved blocks from `role: 'user'` as well as `role: 'system'`.
   - Falls back to keeping dynamic parts in the leading system message if there is no trailing `role: 'user'` message (e.g. `compactOnly`), so no notice is ever dropped.

2. **`NOEVIA_STABLE_TOOL_SCHEMA=0`**
   - Sorts the `tools` array deterministically by `function.name` (tie-breaking on canonical JSON string) and recursively sorts every nested object's keys (`stabilizeTools`, `canonicalizeValue`) so JSON serialization produces identical key order and compact whitespace regardless of insertion order.
   - Initializes `runtimeIdentity` from the stabilized tool order so `Tools bound for this turn: ...` matches from the first byte.
   - Keeps `activeTools` unchanged across all rounds of a turn:
     - When `answerFromPrefetch` sets `dropSearchTools: true`, search/extract tool schemas stay in `tools` and calls to them are refused in the execution loop (`suppressedSearchTools`) with `notRun: true`.
     - On `finalPass` (both streaming and non-streaming fallback), keeps the stabilized `tools` array and sends `tool_choice: "none"` instead of dropping `tools`. `runtimeIdentity.syncCapabilityInMessages` receives the same stabilized `tools` array so the system capability line does not mutate on `finalPass`. (The existing `finalPass && toolCalls.size > 0` refusal remains in place if a model ignores `tool_choice: "none"`.)
     - On `more_tools` widening, stabilizes the widened list too.
   - When `templateToolsOff` is true or `activeTools` is empty, neither `tools` nor `tool_choice` is sent.

## Replay Tradeoff (Multi-Turn vs Multi-Round)

- **Multi-round within a single turn (tool loops & `finalPass`):** Round `k+1` matches **100%** of round `k`'s rendered prompt prefix (including `tools`, `system`, history, dynamic context, and prior tool calls/results).
- **Multi-turn chat (`turn N` → `turn N+1`):** Because clients replay user/assistant messages without ephemeral per-turn RAG blocks (`DYN_N`), `turn N+1` matches **`tools` + `system` + all prior history `U_1..A_{N-1}`** byte-identically, diverging only at `DYN_N` vs `U_N` instead of inside the leading system message.

## Other Request Builders Audited

| Location | Findings |
|---|---|
| `core/server/chat.cjs` | Primary Node `/api/chat` loop — covered by both flags above. |
| `core/server/toolboxes.cjs` (`resolveTools`) | Preserves toolbox selection order deliberately for token-budget truncation; `stabilizeTools` sorts only the final outgoing array after budget filtering. |
| `core/server/reasoning-effort.cjs` | `requestBody` passes `tools` through without reordering. `forcedAnswerBody` (thinking-budget cut emergency retry only) still strips `tools` and `tool_choice` — intentionally left unchanged here. |
| `rs/crates/chat-turn/src/native/mod.rs` | Native Rust chat loop mirrors the legacy `finalPass` behaviour (`!s.final_pass && self.offers_tools(&s)` drops tools on `final_pass`, line ~892) and `chat-prepare` builds `sysParts` with the same legacy order. Both need matching default-OFF ports before flipping the flags for Rust-native turns. |
| `rs/crates/hermes-gateway` | Pure auth/forwarding proxy; does not construct `tools` arrays or system prompts. |

## Gated Enable Plan (A/B Method)

Not enabled in this change. Before flipping either flag to `1` on a live host:

1. Run **interleaved A/B** (`A, B, A, B, A, B`, flag `0` vs `1`) under `GPU CLAIM` / `RELEASE` with VRAM floor `>= 1.5 GiB` free per GPU.
2. Compare **median of 3** runs for:
   - Cached-token ratio (`cached_n / (cached_n + pe_tok)`) and prefill time (`pe_ms`) from llama.cpp's own slot logs.
   - TTFT on synthetic multi-turn RAG chat (5+ turns) and 2-round tool + `finalPass` flows.
   - Zero spurious tool calls on `finalPass` with `tool_choice: "none"`.
3. Verify **quality parity on the `eval20` set** (plus `temperature=0` sanity check on canonical prompts).
4. Enable `NOEVIA_STABLE_SYSTEM_PREFIX=1` first, confirm numbers, then enable `NOEVIA_STABLE_TOOL_SCHEMA=1`.

## Rollback

Set `NOEVIA_STABLE_SYSTEM_PREFIX=0` and/or `NOEVIA_STABLE_TOOL_SCHEMA=0` (or unset them) and restart the web service. No schema migration, stored state, or client change is required; behaviour returns byte-for-byte to the legacy path.
