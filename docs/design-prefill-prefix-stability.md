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
| `rs/crates/chat-turn/src/native/mod.rs` + `rs/crates/chat-prepare` + `rs/bins/noevia-server` | Ported default-OFF behind the same two env flags (strict `== "1"` match, no `.trim()`). See **Rust-Native Path** below. |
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

## Rust-Native Path

Both flags are ported default-OFF to the Rust-native chat path (`NOEVIA_FRONT=rust`, `NOEVIA_CHAT_EXECUTOR=native`, `NOEVIA_RUST_CHAT_PREPARE=1`).

- **Single shared implementation:** `rs/crates/chat-turn/src/prompt_prefix.rs`, re-exported as `chat_prepare::prompt_prefix`.
- **Where the flags are read (process environment only, never request headers or body):**
  - `rs/bins/noevia-server/src/chat_native.rs` (`stable_system_prefix_cached`, `stable_tool_schema_cached`, cached once via `OnceLock`; process restart required after env changes).
  - `rs/bins/noevia-server/src/chat_prepare_native.rs` (shares `chat_native::stable_system_prefix_cached()` and `chat_native::stable_tool_schema_cached()` so prepare and execution never split-brain).
  - `rs/crates/chat-turn/src/host.rs` defines defaulted `Host::stable_system_prefix()` and `Host::stable_tool_schema()` returning `false`.
- **Strict parsing (closes #4425 Low a):** enabled only on exact `"1"` (`raw == Some("1")`, no whitespace trimming). Unset, `""`, `"0"`, `" 1"`, `"1 "`, and `"true"` are all OFF.
- **Additional #4425 fixes included in the Rust port:**
  - **Single fail-closed depth/size gate (`request_within_bounds` / `check_value_bounds`):** every flag-ON entry point (`chat_prepare::prepare_with_options`, `chat_prepare::project::parts_with_options`, `chat_prepare::skills::parts_with_options`, `chat_prepare_native`, the native turn loop `Rounds` entry, per-round `enforce_prefix_bounds`, `more_tools` widening, L3 HTTP-400 retry guard, plus `stabilize_tools`, `round_tool_fields`, `attach_dynamic_context`, `strip_dynamic_part`, `stable_sort_skills`, and `sort_tasks_deterministic`) runs an iterative, short-circuiting, zero-recursion check over all request values (`messages`, `tools`, `tool_choice`/sampling params, `widen.tools`, `instructions`, `memory`, `history`, `project`, `code_tasks`) before doing any flag-ON work. Only container children are pushed onto the explicit heap stack, so wide scalar arrays use O(1) auxiliary stack space. Bounds are **`MAX_CANONICAL_DEPTH = 128`** (matching `try_canonicalize_value`) and **`MAX_REQUEST_NODES = 1_000_000`** (shared across all checked values in a request; `check_values_bounds` reports the original `max_nodes` on `NodesExceeded`).
  - **Safety invariant, latching, & exact flags-OFF fallback:** if *any* checked value exceeds `MAX_CANONICAL_DEPTH` or the shared `MAX_REQUEST_NODES` budget, the entire request fails closed to the **flags-OFF path** (byte-identical to default-OFF behaviour; no recursive clone, drop, sort, `stringify`, or formatting of the deep value). In the native turn loop, `enforce_prefix_bounds` checks the combined `(messages, tools, sampling)` budget at round entry, after `prefetch`, before `strip_dynamic_part` / `fallback`, on `more_tools` widening, and on L3 HTTP-400 retry, latching **both** `stable_system_prefix = false` and `stable_tool_schema = false` for the rest of the turn on any trip so a later round can never re-enable stabilization on a smaller slice alone. `chat_prepare_native` gates `body`, `offered.resolved.tools`, stored `project_for_prep`, and `code_tasks` jointly in one shared-budget check and emits `stablePrefixGatedOff: true` on the handoff frame when tripped (absent otherwise, keeping flags-OFF frames byte-identical) so `chat_turn::native::run` keeps both flags latched OFF and never splits `runtimeIdentity` from `tools`. `stable_sort_skills` and `sort_tasks_deterministic` return `Cow<'_, [JValue]>` and return `Cow::Borrowed(slice)` on gate trip (zero cloning, zero allocation, safe drop by construction even without `drop_jvalue`). Once the gate returns `true`, every `JValue` cloned, mutated, sorted, stringified, or dropped on the flag-ON path is provably shallow (`<= 128` containers) and bounded (`<= 1_000_000` nodes), so derived recursive `Drop`/`Clone` is stack-safe. `attach_dynamic_context` and `strip_dynamic_part` also use `clone_obj_with_field` and iterative `clone_jvalue` (with no redundant double clone when `!changed`), and `js_json::stringify` / `prompt_prefix::drop_jvalue` remain iterative. Direct programmatic callers of `stabilize_tools`, `round_tool_fields`, `attach_dynamic_context`, and `strip_dynamic_part` that may hold untrusted `JValue`s constructed outside `serde_json`/`wtf16::parse` should gate with `request_within_bounds`, prefer `try_stabilize_tools` (which never clones on overflow), or release returned values with `drop_jvalue`.
  - **Pub-fn inventory & crash enumerator:** `rs/crates/chat-prepare/tests/suite/jvalue_pub_fn_inventory.rs` fails if any `pub fn` touching `JValue` / turn / project / skill structs in `chat-turn` or `chat-prepare` is added, removed, or renamed without classification, and exercises all flag-ON entry points on both 64 KiB and 256 KiB stack threads across 16 shapes at depths `128`, `129`, `1_000`, `10_000`, and `200_000`.
  - Bounded iterative canonicalization (`MAX_CANONICAL_DEPTH = 128`, explicit heap stack — no recursion/stack overflow on depth bombs; `"__proto__"`, `"constructor"`, and `"prototype"` are ordinary data entries; ECMA-262 `OrdinaryOwnPropertyKeys` key ordering and WTF-16 code-unit comparison, matching JS `String(v)` and `Number(v) || 0` coercion).
  - `strip_dynamic_part` handles `attach_dynamic_context`'s trimmed-`user_message` fallback without leaving `DYNAMIC_CONTEXT_LEAD` dangling, keeps the lead line when another dynamic block remains, and drops only emptied multimodal text parts.
  - `rs/crates/chat-prepare/src/offbox.rs` preserves moved dynamic blocks inside the trailing user message across both `BRAIN_PART` removal and off-box replay rebuilds (never dropping them or reverting them to `role: "system"`), and `drop_reader_in_message` rewrites `SKILL_INDEX_LEAD`, `RAG_READ_FILE_HINT`, and `READ_FILE_HINT` inside multimodal array `{ type: "text", text }` parts as well as string content.
- **When `NOEVIA_STABLE_SYSTEM_PREFIX=1`:**
  - `chat_prepare::prepare_with_options(..., true)` moves dynamic parts (`SharedCode`, `Knowledge`, `NotReady`, `Waiting`, `Coverage`, `StoredOnly`, `skill block`, `pinned skill block`) to immediately before the latest user message, while keeping `Prepared::parts` and `Prepared::system` intact for sensitivity checks. Falls back to keeping them in the leading system message when there is no trailing `role: "user"` message (e.g. compaction-only turns).
  - Code tasks are sorted deterministically by `(updatedAt desc, id, branch, task, status)` and L0 skill index entries by `(file, name)` in UTF-16 code-unit order.
  - `chat_turn::native` moves the ungranted-cloud private-tools note and `route_note` together in one `attach_dynamic_context` call (falling back to system on `compact_only` or missing trailing user message), and strips moved `route_note` with `strip_dynamic_part` on template rejection.
- **When `NOEVIA_STABLE_TOOL_SCHEMA=1`:**
  - `chat_prepare_native.rs` stabilizes `tools` before `bound_tools_from_schemas` (for `runtimeIdentity`) and in the prepared frame.
  - `chat_turn::native` stabilizes initial tools, keeps search/extract tool schemas in the prefix after prefetch (suppressing calls via `suppressed_search_tools` with unique IDs across suppressed + allowed calls, malformed JSON arguments sanitized to `"{}"`, monotonic `tool_offset`, solo-suppressed continuation to the next round, and one bounded `final_pass` with `tool_choice: "none"`), inherits `suppressed_search_tools` on `more_tools` widening, keeps stabilized `tools` with `tool_choice: "none"` on `final_pass` for both streaming and non-streaming fallback (retrying once without `tools`/`tool_choice` if an upstream provider rejects `tool_choice: "none"` with HTTP 400), and keeps the tool-call markup guard armed on `final_pass`.
- **Enabling (later release, after A/B and #4425 gates):**
  1. Ship a new web release containing this `rs/` change (the two env keys are already declared in `deploy/preflight/web-env-keys.txt` and `compose.yaml`).
  2. Set `NOEVIA_STABLE_SYSTEM_PREFIX=1` in the web service environment and restart; confirm cache metrics and zero regressions.
  3. Set `NOEVIA_STABLE_TOOL_SCHEMA=1` and restart; confirm `final_pass` `tool_choice: "none"` adherence and cache metrics.
- **Rollback:** unset `NOEVIA_STABLE_SYSTEM_PREFIX` and/or `NOEVIA_STABLE_TOOL_SCHEMA` (or set to `0`) and restart the web service.

## Rollback

Set `NOEVIA_STABLE_SYSTEM_PREFIX=0` and/or `NOEVIA_STABLE_TOOL_SCHEMA=0` (or unset them) and restart the web service. No schema migration, stored state, or client change is required; behaviour returns byte-for-byte to the legacy path.
