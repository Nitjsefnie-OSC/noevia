# Brain inventory (buildout 1E, phase 1)

Measured on `main` at a1b33cf39 (rs/ and web/). Design context, not re-derived here: `brain-v2-plan.md`,
`noevia-brain-architecture-2026-12-09.md` and `2026-12-11-brain-handover-mode-switch-design.md` in the goal sources.
Synthetic data only. Paths are relative to `rs/` unless they start with `web/`.

## 1. Stores

| # | Store | Where | Format / index | Writers | Readers | Flag |
|---|---|---|---|---|---|---|
| S1 | Brain graph, v1 flat | `<data>/users/<user>/Noevia Brain/{pages,journals}/*.md` | Logseq markdown; page properties (`title::`, `type::`, `noevia-chat::`, `noevia-project::`, `tags::`, `created::`, `updated::`); blocks owned by Noevia carry `noevia-owned:: <key>`. No embedding; links/backlinks/tags found by file scan | `chat_graph::after_turn` -> `GraphWriter::write_chat/write_project/add_to_journal` (`crates/chat-graph-writer/src/lib.rs`), user edits in Logseq | `chat_graph::add_context` -> `GraphReader::read_context` (current page, links, backlinks, today's journal); `brain_routes.rs` pages/status/activity | `brainContext` feature (`NOEVIA_FEATURE_BRAIN_CONTEXT`), default off |
| S2 | Brain graph, v2 scopes | `Noevia Brain/global/` and `Noevia Brain/projects/<slug>--<hash>/` (+ `.noevia-project-id` marker) | Same markdown, one pinned root per scope (`root.rs`: `Brain`, `Place::{Legacy,Global,Project}`) | same writer, through `Brain::writer` | same reader, through `Brain::reader` | `NOEVIA_MEMORY_V2`, default off |
| S3 | Policy gate | `crates/chat-graph-writer/src/scope.rs` | pure code, no store: `Caller` x `Settings` x `Action` x `Target` -> `Decision` | n/a | `chat_graph::permit` before every read and write | with S2 |
| S4 | Gate audit ring | in memory, per account (`audit.rs`, `chat_graph::AUDIT`) | names and kinds only, 200 events | `AuditLog::check` | none yet (no route) | with S2 |
| S5 | Memory settings | `<data>/users/<user>/memory-settings.json` (`server-account/src/memory_settings.rs`) | JSON: master, paused, chats, projects, agents, cloudOk (locked false), diary (locked false), `brainContextChars` (default 12000, 0..200000), `projectSettings.<id>.{memoryOn,includeGlobal,learningLogs}`. Unreadable => deny | `PUT /api/memory/settings` | `gate_settings`, `brain_context_chars`; web `memory-settings.ts` | `memoryV2` |
| S6 | Legacy account memory | `<user dir>/account-memory.json` (`chat-prepare/src/memory.rs`, `server-account/src/files.rs`) | JSON `memories[]` (<=50 x 300 chars), `useProjectMemories`, `updatedAt` | Settings > Personalization/Memory routes | `chat-prepare` system-message memory block (unfenced), Node shadow compare | always on |
| S7 | Legacy project memories | `projects.json` `project.memories[]` (<=20 x 500 chars; `server-projects/src/config.rs`) | JSON strings inside the project record | project edit routes | same `memory::part` block | always on |
| S8 | Chat transcripts | `history-<id>.json`, `deleted-chats.json` tombstones, `chat-changes.jsonl` journal (`server-projects/src/{transcript,journal}.rs`) | JSON; the journal is a bounded append log | chat turns, history save, import | `chat_graph` (`messages_of`, taint check `history_tainted`), Diary mirror schedule | always on |
| S9 | Free-chat list / project chat list | `FREE_CHATS_FILE`, `projects.json` | JSON | chat create/move/delete | `chat_graph::list_entry` (chat eligibility, titles) | always on |
| S10 | Brain handover + mind harness | `FileHandoverStore` `<id>.json` (0600, atomic), `MindHarness` in memory (`brain_harness.rs`, `autorouter/{handover,mind}.rs`) | JSON checkpoint with SHA-256 digest; mind pools bounded (short 32, long 128, methods 64) | autorouter on mode switch | admin `GET /api/brain/harness/{now,feed,mind,memories,who}` | `NOEVIA_BRAIN_HANDOVER_V1`, default off, 404 when off |
| S11 | Project RAG index (embeddings) | `<user dir>/rag/<project>.db`, `index-outbox.db`, `embedding-config.json` (`embedding-worker/src/sqlite.rs`) | SQLite with `vec0` slot per embedding model + content-hash map; active/next/previous targets (`embedding-migration`) | `embedding-worker` outbox | `project-retrieval` (cosine search, optional rerank), `native_retrieval.rs` (research jobs) | `NOEVIA_RUST_RETRIEVAL` off/shadow/on |
| S12 | Diary stores (sealed) | `managed-diary.db`, `managed-index.db` behind the Diary sidecar; `diary-retrieval` chunk index with per-model vec slots | SQLite | Diary only | Diary only. Never read by Brain code; `brain_path_deny.rs` refuses tool args naming the Brain or Diary folders on non-local turns | sealed |
| S13 | Service-token scope `brain_read` | `server-auth/src/service.rs`, `server-account/src/service_tokens.rs` | token scope | admin | `GET /api/brain/pages/<name>` for n8n and others | n/a |

## 2. APIs

| Route | Auth | Handler | Notes |
|---|---|---|---|
| `GET /api/brain/status` | signed-in, own graph | `brain_routes.rs` | feature on/off, folder name, page and journal counts, last change; no path, bounded scan |
| `GET /api/brain/activity?since=` | signed-in | `brain_routes.rs` | in-memory feed (last events per account), page names only |
| `GET /api/brain/pages/<name>` | signed-in or `brain_read` token | `brain_routes.rs` | one page, markdown cut at 64 KiB, links/backlinks (200 max) |
| `GET /api/brain/views` | admin only, own graph; 404 while `NOEVIA_BRAIN_VIEWS_V1` is off | `brain_routes.rs` (phase 2) | the account's graph as the seven kinds with provenance; `scope`, `project`, `kind`, `limit` |
| `GET/PUT /api/memory/settings` | signed-in, own | `memory_settings.rs` | see S5 |
| `GET /api/brain/harness/{now,feed,mind,memories,who}` | admin | `brain_harness.rs` | read-only, counts only |
| `GET/POST /api/embedding` | admin | `embedding-admin`, `embedding-migration` | project and Diary embedding target switch |
| Chat path (no route of its own) | turn | `chat_native.rs` -> `chat_graph::add_context_guarded` / `after_turn` | read before inference, write after a 3 s settle; cloud fence: no Brain text in a request that leaves the box |

Web: `web/src/v2/data/brain-activity.ts` (status + activity poll), `data/memory-settings.ts`, `shell/BrainMemorySection.tsx` (switches), `shell/MemoryPane.tsx` (legacy account memory, hosts the Brain section). No web file reads Brain page text except through `/api/brain/pages`.

## 3. Findings that shape phase 1

1. The Brain graph (S1/S2) has no embeddings and no provenance beyond `created::`/`updated::`, `noevia-owned::`, the chat hash and the scope folder. The only embeddings near it are the project RAG (S11) and the sealed Diary (S12), which Brain must not read.
2. There is no per-item correction, expiry or deletion today: a Noevia block is replaced on the next write; a user block is permanent; forgetting means editing the markdown. `status::` / `superseded-by::` appear in the design (PR 6a) but are not implemented.
3. Account isolation today is structural: the graph root is per user dir and per scope folder. No code ranks or searches across accounts.
4. S6/S7 are separate, unfenced, flat lists with no timestamps per item (only the file's `updatedAt`).
5. S10 is the only store with decay and retention scoring, and it is local and flagged off.

Conclusion: no schema change is needed. Every kind can be a view (section 4), and the missing semantics can be block properties on the existing markdown plus an index kept beside the view, so no migration is required.

## 4. The seven kinds as views over these stores

| Kind | View over | Selection rule |
|---|---|---|
| working | S10 `MindItem` active/waiting; the current chat's page (S1/S2 `type:: chat`) | current chat or active run only |
| episodic | S1/S2 chat pages and journals; S8 transcripts by reference | page `type:: chat`, journal files |
| semantic | S1/S2 topic pages and `[[linked]]` pages; S10 long-term `Fact` | non-chat, non-project pages |
| procedural | S2 project `logs/tools.md`, `logs/errors.md`; S10 methods | `log-kind:: tools|errors`, `MethodEntry` |
| personal | S6 account memory; S2 `global/pages/Profile.md` | account scope only |
| project | S7 project memories; S2 project pages, `_index.md`, `logs/decisions.md|outcomes.md` | project scope |
| reflective | S2 `logs/corrections.md`; S10 `Lesson`; rest-window consolidation output | `log-kind:: corrections`, `MemoryKind::Lesson` |

One item can appear in one kind only; the mapping function (`memory::kind_of`) is a total, tested table.

## 5. Phase 1 implementation (this change)

`rs/crates/chat-graph-writer/src/memory/` (`pub mod memory`), unused by the server until a later change wires it in; no flag needed, no migration.

- `model.rs`: `Kind` (the seven), `Source` (a row of section 1), `kind_of` (the table of section 4), `Provenance` (source, time, scope, owner account), `Status` (active / superseded / deleted), `Item`.
- `block.rs`: read and write an item as a block of the existing format. The only additions are optional block properties (`subject::`, `at::`, `expires::`, `status::`, `superseded-by::`, `deleted-at::`, `pinned::`); older code ignores them.
- `view.rs`: `MemoryView` with insert (a forgotten or replaced item cannot be revived by a stale source), correct, forget (tombstone, text dropped, vector removed from the active and the previous slot), expiry and sweep, `reindex` (the replaced slot is kept as the previous index), `rollback` (reversible), and `resolve` (conflict rule: same account, scope, kind and subject; newest record, then source rank, then smaller id; independent of input order).
- `retrieve.rs`: `search` takes the viewer account and the existing `PolicyGate` inputs; candidates are the viewer's own live items that win their conflict and whose scope the gate allows. Relevance is lexical, or the mean of lexical and semantic when an index slot exists; score adds a pin and recency factor; ties break by id.
- `answer.rs`: extractive grounded answer with citations, or `Abstain::{NoEvidence, LowConfidence}`.
- The embedder is injected (`Embedder` trait). The slot is fed only from Brain graph or project data. The Diary is sealed: nothing here reads, indexes or names it (owner instruction from the Overseer, 2026-12-14).

Tests (synthetic fixtures only, `tests/memory_support/`): `memory_semantics` (kind table, block round trip, correction, expiry, deletion with embedding, conflicts, cross-account isolation, policy scopes, index rollback), and one file each for `memory_retrieval`, `memory_ranking`, `memory_grounded` and `memory_abstain`.

Not in this phase: reading the real pages into the view (a loader over `GraphReader`), server wiring, a web surface, and a real embedding model.

## 6. Phase 2 implementation

- Loader: `GraphReader::enumerate` (new, same file rules as `read_context`: symlinks, hard links, oversized and non-UTF-8 files are skipped and counted; at most 500 pages and 500 journals) returns each page's `type::`, `log-kind::`, `pinned::`, `created::`/`updated::` and blocks. `memory::load_graph` maps a page to a store (`Source`) by those properties and builds items with the account, scope, time and store as provenance. View ids are namespaced by account, so two accounts that use the same `noevia-owned::` key never collide. Nested child blocks are not loaded (they stay in the page; a later change can add them).
- Server: `GET /api/brain/views` in `brain_routes.rs`, behind `NOEVIA_BRAIN_VIEWS_V1` (strict boolean, default off, 404 while off). Order: sign-in (401), flag (404), method (405), administrator (403 for members). The account comes from the session only; no parameter names another account. `project=cowork-diary-extras` is 404. Text in the answer is marked `"textIs": "untrusted"`.
- Not added: any embedding model. The index slot stays the injected `Embedder` trait; the endpoint builds no index. The Diary is not read, indexed or named.

## 7. Phase 3 implementation: correction and deletion through the view

- Write-back: a change is one Noevia-owned block on the overlay page `pages/Memory changes.md` of the scope's own root (`log-kind:: changes`), written with the existing writer (`GraphWriter::record_memory_change`, `undo_memory_change`; under the graph lock). It records the target item, the action (`superseded` or `deleted`), the reason, the author, the time and an optional replacement. The writer never rewrites a block it did not write, so the source page is never edited: the overlay hides the item from the view, `MemoryView` retrieval and both index slots, and from the context the chat model is shown (see Chat below). The words stay on the source page until the user removes them.
- Overlay size: the overlay page as a whole (the user's own text on it included) is held to `MAX_PAGE_BYTES` (256 KiB; the writer's own bound counts only Noevia's lines of a block, so `record_memory_change` checks the whole page). A change that does not fit is refused (`GraphError::ChangeLogFull`, HTTP 507), never recorded and then lost. The loader reads the overlay page whole with `GraphReader::read_whole_page` (up to `MAX_EXISTING_BYTES`), outside the per-page cut and the 500-page cap of `enumerate`, which skips it. If it cannot be read whole (symlink, hard link, not UTF-8, too large) `Loaded::overlay_unreadable` is set and `items` is empty: `GET /api/brain/views` and `POST .../change` answer 503, and chat gets no graph context for that scope. It never shows an item as active that may have been deleted. Chat logs one line a minute per account (`chat graph: the memory changes page of account ... cannot be read`, no text) while that holds. This runs whether or not `NOEVIA_BRAIN_VIEWS_V1` is on, because chat reads the graph on its own switch. Recovery: the page is only ever written by `record_memory_change`, so an unreadable one is a file someone else changed, or a crash. A page that is not UTF-8, is a symlink or is over `MAX_EXISTING_BYTES` is fixed or removed by hand (`pages/Memory changes.md`; deletions recorded in it are then lost). A crash in the very first publish can leave the page under two names (a hard link): remove the extra name and nothing else is needed.
- Loader: `load_graph` reads the overlay and applies it (supersedes first, then deletes, so a delete always wins). A deleted item keeps only a tombstone; every item carries a `note` (action, reason, by, at). A hand-written or forged overlay block can only hide an existing item of the same account; it cannot add or reveal one.
- Chat: `chat_graph::read_block_pages_with` reads the overlay (`memory::Hidden`) and calls `GraphReader::read_context_hiding`. It leaves out exactly what a view item stands for: the block's own lines (text and Noevia part), on the one page the view shows the item from (the view keeps the first block with a given id, so the same hand-written text on two pages is one item and only the first page loses it). Blocks nested under a hidden block stay: they are other blocks, which the view does not list yet. The overlay page itself is never a context page, with or without changes in it. Without an overlay page it is the unchanged `read_context`; the raw Brain page reader (`GET /api/brain/pages/...`) is the unfiltered graph view and is not filtered. The words of a deleted item remain on the source page and in any file the user keeps. One definition of the overlay: only `pages/Memory changes.md` changes items, in the view and in chat; another page with `log-kind:: changes` is a log, neither memory nor an overlay.
- Undo removes the block; the item is live again at the next load. Undo only removes what the writer owns: a hand-written overlay block (no `noevia-owned::` key) stays and the undo answers 409. Undo order: a supersede followed by a delete of the same item must be undone newest first (the delete, then the supersede), because the item's note is the delete. `changes::apply_change` and `undo_change` keep a `MemoryView` in step (vectors purged from the active and previous slots; `reinstate` restores one item).
- Server: `POST /api/brain/views/change` behind `NOEVIA_BRAIN_VIEWS_V1` (404 off, 401, 405 for other methods, 403 for members, 413 over 8 KiB, 403 without the CSRF proof). The answer comes from a fresh read of the graph: a change the next load does not show is a 500 (the answer does not claim it was not written; a supersede also counts as done when a delete is in force), an undo that leaves the item changed is a 409, a full page is a 507. Two tabs of one account that change the same item at once can each see the other's result; the graph is consistent either way. Body `{id, action: supersede|delete|undo, reason, of?, replacedBy?, scope?, project?}`. The author recorded is the session's account; a `by` in the body is ignored. Nothing is created for a graph or item that does not exist. `GET /api/brain/views` items now carry `change`.
- No schema change, no embedding model, the Diary is not read.
