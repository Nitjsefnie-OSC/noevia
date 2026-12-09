// The Coworkers feature is called Assistants now (owner order 2026-12-01: no "cowork" anywhere). The old word is
// kept only for addresses and searches people made before the rename; the client never writes it. This file is the
// one place it may appear (tests/client/no-old-names.test.cjs allows it here and nowhere else).
//
// Nothing on the wire carries the old name: the server's API is already `/api/specialists` (fields `specialist*`,
// `spaceIds`, `savedBy`), so the client needs no server rename for Assistants. The server's own SPA route table and
// its user-facing error text still say coworker; those are listed in the shared inventory
// (modelhost:~/noevia-work/agents/gate/rename-cowork/INVENTORY.md, "Web needs server rename (Assistants)").

/** The old address segment: `#/coworkers`, `#/coworkers/<id>` and classic's `/coworkers[/<id>]` path. Rewritten to `assistants`, replacing history. */
export const LEGACY_ASSISTANTS_ROUTE = 'coworkers';

/** The old name as a search word, so typing it in the rail search still finds Assistants. */
export const LEGACY_ASSISTANTS_SEARCH_WORD = 'coworkers';
