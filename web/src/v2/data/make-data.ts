import { useCallback, useEffect, useRef, useState } from 'react';
import { apiFetch } from '../../shared/api';
import {
  createPage,
  createSpace,
  listPages,
  listSpaces,
  readPage,
  type Page,
  type Space,
} from '../../shared/spaces-api';
import {
  pageKey,
  parseMakeOutputs,
  type MakeOutputItem,
  type MakePageEntry,
} from '../lib/make-model';

const MAX_PAGES_PER_SPACE = 100;
const MAX_HYDRATE_PER_SPACE = 24;
const READ_CONCURRENCY = 4;

async function runPool<T, R>(
  items: readonly T[],
  limit: number,
  worker: (item: T) => Promise<R>,
): Promise<R[]> {
  const out = new Array<R>(items.length);
  let cursor = 0;
  const count = Math.min(limit, items.length);
  const runners = Array.from({ length: count }, async () => {
    while (cursor < items.length) {
      const idx = cursor++;
      out[idx] = await worker(items[idx]!);
    }
  });
  await Promise.all(runners);
  return out;
}

/**
 * Merges incoming rows for one Space into the accumulated page list:
 * - Preserves already-hydrated content ONLY when `updatedAt` and `bytes` still match (never masks edits made in `#/spaces`).
 * - Preserves any newly created pages in that Space if an older in-flight `listPages` resolves right after `createPage`.
 */
export function mergePagesPreservingNewer(
  prev: readonly MakePageEntry[],
  spaceId: string,
  incoming: readonly MakePageEntry[],
  createdInSpace: readonly MakePageEntry[] = [],
): MakePageEntry[] {
  const byKey = new Map<string, MakePageEntry>();
  const prevInSpace = new Map<string, MakePageEntry>();
  for (const p of prev) {
    if (p.spaceId === spaceId) prevInSpace.set(p.id, p);
    else byKey.set(pageKey(p.spaceId, p.id), p);
  }
  for (const p of incoming) {
    const old = prevInSpace.get(p.id);
    const sameVersion = old !== undefined && old.updatedAt === p.updatedAt && old.bytes === p.bytes;
    const merged = p.content === undefined && sameVersion && old.content !== undefined
      ? { ...p, content: old.content }
      : p;
    byKey.set(pageKey(p.spaceId, p.id), merged);
  }
  for (const created of createdInSpace) {
    const k = pageKey(created.spaceId, created.id);
    const existing = byKey.get(k);
    if (!existing) {
      byKey.set(k, created);
    } else if (
      existing.content === undefined
      && created.content !== undefined
      && existing.updatedAt <= created.updatedAt
    ) {
      byKey.set(k, { ...existing, content: created.content });
    }
  }
  return Array.from(byKey.values()).sort((a, b) => b.updatedAt - a.updatedAt);
}

export interface MakeSpacesState {
  spaces: Space[];
  pages: MakePageEntry[];
  loading: boolean;
  error: string | null;
  backlinksPartial: boolean;
  reload: () => Promise<void>;
  createNewSpace: (name: string) => Promise<Space>;
  createNewPage: (spaceId: string, title: string, content: string) => Promise<MakePageEntry>;
  loadPageContent: (spaceId: string, pageId: string, signal?: AbortSignal) => Promise<Page>;
}

/**
 * Loads real Spaces from `/api/spaces` and pages on demand for the selected Space (with concurrency-capped
 * `readPage` hydration). Holds zero module-level cache so logout/account switch can never leak another user's
 * pages and edits made in `#/spaces` are always reflected on mount/reload. Never probes `/api/spaces` when
 * `enabled` is false.
 */
export function useMakeSpaces(enabled: boolean, activeSpaceId = '', userId = ''): MakeSpacesState {
  const [spaces, setSpaces] = useState<Space[]>([]);
  const [pages, setPages] = useState<MakePageEntry[]>([]);
  const [loading, setLoading] = useState(enabled);
  const [error, setError] = useState<string | null>(null);
  const [truncatedSpaces, setTruncatedSpaces] = useState<Set<string>>(() => new Set());

  const seqRef = useRef(0);
  const abortRef = useRef<AbortController | null>(null);
  const spaceLoadSeqRef = useRef(0);
  const spaceAbortRef = useRef<AbortController | null>(null);
  const inFlightSpaceIdRef = useRef<string | null>(null);
  const loadedSpacesRef = useRef<Set<string>>(new Set());
  const createdBySpaceRef = useRef<Map<string, MakePageEntry[]>>(new Map());
  const spacesRef = useRef<Space[]>([]);
  spacesRef.current = spaces;

  const markSpaceTruncated = useCallback((spaceId: string, isPartial: boolean) => {
    setTruncatedSpaces((prev) => {
      const has = prev.has(spaceId);
      if (has === isPartial) return prev;
      const next = new Set(prev);
      if (isPartial) next.add(spaceId);
      else next.delete(spaceId);
      return next;
    });
  }, []);

  const loadSpacePages = useCallback(async (space: Space, force = false) => {
    if (!force && inFlightSpaceIdRef.current === space.id) {
      return;
    }

    // Always bump sequence and abort any previous Space load BEFORE skipping already-loaded Spaces
    // so switching A -> slow B -> A cancels B cleanly and never lets B overwrite state.
    const sSeq = ++spaceLoadSeqRef.current;
    spaceAbortRef.current?.abort();
    spaceAbortRef.current = null;
    inFlightSpaceIdRef.current = null;

    if (!force && loadedSpacesRef.current.has(space.id)) {
      return;
    }

    const ac = new AbortController();
    spaceAbortRef.current = ac;
    inFlightSpaceIdRef.current = space.id;

    try {
      const listRes = await listPages(space.id, { limit: MAX_PAGES_PER_SPACE, signal: ac.signal });
      if (ac.signal.aborted || sSeq !== spaceLoadSeqRef.current) return;

      const rows: MakePageEntry[] = listRes.pages
        .map((pg) => ({
          spaceId: space.id,
          spaceName: space.name,
          id: pg.id,
          title: pg.title,
          bytes: pg.bytes,
          updatedAt: pg.updatedAt,
        }))
        .sort((a, b) => b.updatedAt - a.updatedAt);

      let partial = listRes.truncated || rows.length > MAX_HYDRATE_PER_SPACE;
      const createdList = createdBySpaceRef.current.get(space.id) ?? [];
      setPages((prev) => mergePagesPreservingNewer(prev, space.id, rows, createdList));
      markSpaceTruncated(space.id, partial);

      const toRead = rows.slice(0, MAX_HYDRATE_PER_SPACE);
      if (toRead.length === 0) {
        loadedSpacesRef.current.add(space.id);
        return;
      }

      const hydrated = await runPool(toRead, READ_CONCURRENCY, async (entry) => {
        if (ac.signal.aborted) return null;
        try {
          const full = await readPage(entry.spaceId, entry.id, ac.signal);
          return { id: entry.id, content: full.content };
        } catch {
          return null;
        }
      });
      if (ac.signal.aborted || sSeq !== spaceLoadSeqRef.current) return;

      const contentById = new Map<string, string>();
      for (const item of hydrated) {
        if (item) contentById.set(item.id, item.content);
        else partial = true;
      }
      const enriched = rows.map((entry) => {
        const content = contentById.get(entry.id);
        return content !== undefined ? { ...entry, content } : entry;
      });
      loadedSpacesRef.current.add(space.id);
      const latestCreated = createdBySpaceRef.current.get(space.id) ?? [];
      setPages((prev) => mergePagesPreservingNewer(prev, space.id, enriched, latestCreated));
      markSpaceTruncated(space.id, partial);
    } catch (err) {
      // Swallow aborts and stale loads so rapid Space switching never trips an error banner.
      if (ac.signal.aborted || sSeq !== spaceLoadSeqRef.current) return;
      throw err;
    } finally {
      if (sSeq === spaceLoadSeqRef.current && inFlightSpaceIdRef.current === space.id) {
        inFlightSpaceIdRef.current = null;
      }
    }
  }, [markSpaceTruncated]);

  const reload = useCallback(async (force = true) => {
    abortRef.current?.abort();
    spaceAbortRef.current?.abort();
    inFlightSpaceIdRef.current = null;
    if (force) {
      loadedSpacesRef.current.clear();
      createdBySpaceRef.current.clear();
      setTruncatedSpaces(new Set());
    }
    if (!enabled) {
      seqRef.current += 1;
      spaceLoadSeqRef.current += 1;
      loadedSpacesRef.current.clear();
      createdBySpaceRef.current.clear();
      setSpaces([]);
      setPages([]);
      setLoading(false);
      setError(null);
      setTruncatedSpaces(new Set());
      return;
    }

    const seq = ++seqRef.current;
    const ac = new AbortController();
    abortRef.current = ac;
    setLoading(true);
    setError(null);
    try {
      const res = await listSpaces(ac.signal);
      if (ac.signal.aborted || seq !== seqRef.current) return;
      const spaceList = res.spaces;
      setSpaces(spaceList);
      setLoading(false);

      const target = spaceList.find((s) => s.id === activeSpaceId) ?? spaceList[0];
      if (target) {
        await loadSpacePages(target, force);
      }
    } catch (err) {
      if (ac.signal.aborted || seq !== seqRef.current) return;
      setError(err instanceof Error && err.message ? err.message : 'spaces_load_failed');
      setLoading(false);
    }
  }, [enabled, activeSpaceId, loadSpacePages]);

  // Reload whenever availability or signed-in user changes, resetting all per-user state immediately.
  useEffect(() => {
    loadedSpacesRef.current.clear();
    createdBySpaceRef.current.clear();
    setSpaces([]);
    setPages([]);
    setTruncatedSpaces(new Set());
    void reload(true);
    return () => {
      seqRef.current += 1;
      spaceLoadSeqRef.current += 1;
      inFlightSpaceIdRef.current = null;
      abortRef.current?.abort();
      spaceAbortRef.current?.abort();
    };
  }, [enabled, userId]); // eslint-disable-line react-hooks/exhaustive-deps

  // Load pages on demand whenever the user switches Spaces (including Space #9+).
  useEffect(() => {
    if (!enabled || !activeSpaceId) return;
    const target = spacesRef.current.find((s) => s.id === activeSpaceId);
    if (!target) return;
    void loadSpacePages(target, false).catch(() => {
      /* individual Space load errors do not wipe already loaded Spaces */
    });
  }, [enabled, activeSpaceId, spaces, loadSpacePages]);

  const createNewSpace = useCallback(async (name: string): Promise<Space> => {
    // Cancel any in-flight mount reload so it cannot clobber the newly created Space.
    seqRef.current += 1;
    abortRef.current?.abort();
    const created = await createSpace(name.trim());
    setSpaces((prev) => {
      const next = prev.some((s) => s.id === created.id) ? prev : [...prev, created];
      spacesRef.current = next;
      return next;
    });
    return created;
  }, []);

  const createNewPage = useCallback(async (spaceId: string, title: string, content: string): Promise<MakePageEntry> => {
    // Do NOT abort an in-flight listPages for this Space: record the created entry and merge it cleanly so
    // existing pages still finish loading and the newly created page is preserved across both states.
    const created = await createPage(spaceId, title.trim(), content);
    const spaceName = spacesRef.current.find((s) => s.id === spaceId)?.name ?? spaceId;
    const entry: MakePageEntry = {
      spaceId,
      spaceName,
      id: created.id,
      title: created.title,
      bytes: created.bytes,
      updatedAt: created.updatedAt,
      content,
    };
    const prevCreated = createdBySpaceRef.current.get(spaceId) ?? [];
    createdBySpaceRef.current.set(spaceId, [entry, ...prevCreated.filter((p) => p.id !== entry.id)]);
    setPages((prev) => [entry, ...prev.filter((p) => !(p.spaceId === spaceId && p.id === created.id))]);
    return entry;
  }, []);

  const loadPageContent = useCallback(async (spaceId: string, pageId: string, signal?: AbortSignal): Promise<Page> => {
    const full = await readPage(spaceId, pageId, signal);
    setPages((prev) =>
      prev.map((entry) =>
        entry.spaceId === spaceId && entry.id === pageId
          ? { ...entry, title: full.title, bytes: full.bytes, updatedAt: full.updatedAt, content: full.content }
          : entry,
      ),
    );
    return full;
  }, []);

  const forceReload = useCallback(() => reload(true), [reload]);
  // Honest partial-backlinks signal: true if any loaded Space was truncated OR any visible page lacks content.
  const backlinksPartial = truncatedSpaces.size > 0 || pages.some((p) => p.content === undefined);

  return {
    spaces,
    pages,
    loading,
    error,
    backlinksPartial,
    reload: forceReload,
    createNewSpace,
    createNewPage,
    loadPageContent,
  };
}

export interface MakeOutputsState {
  outputs: MakeOutputItem[];
  allowed: boolean;
  loading: boolean;
  error: string | null;
  reload: () => Promise<void>;
}

/**
 * Loads real agent outputs from `GET /api/agents/outputs` strictly when `enabled` (`useAgentsAvailable()`).
 * Sets `allowed: true` whenever `enabled` turns true (flipping `false` only on `!enabled` or `403`/`404` while
 * cancelling `res.body`), and initializes `loading = enabled` so frame 1 never flashes an empty state.
 */
export function useMakeOutputs(enabled: boolean, userId = ''): MakeOutputsState {
  const [outputs, setOutputs] = useState<MakeOutputItem[]>([]);
  const [allowed, setAllowed] = useState(enabled);
  const [loading, setLoading] = useState(enabled);
  const [error, setError] = useState<string | null>(null);
  const seqRef = useRef(0);
  const abortRef = useRef<AbortController | null>(null);

  const reload = useCallback(async () => {
    abortRef.current?.abort();
    if (!enabled) {
      seqRef.current += 1;
      setOutputs([]);
      setAllowed(false);
      setLoading(false);
      setError(null);
      return;
    }
    const seq = ++seqRef.current;
    const ac = new AbortController();
    abortRef.current = ac;
    setAllowed(true);
    setLoading(true);
    setError(null);
    try {
      const res = await apiFetch('/api/agents/outputs?limit=24', { signal: ac.signal });
      if (ac.signal.aborted || seq !== seqRef.current) return;
      if (res.status === 403 || res.status === 404) {
        await res.body?.cancel?.().catch(() => undefined);
        setOutputs([]);
        setAllowed(false);
        setLoading(false);
        return;
      }
      if (!res.ok) {
        await res.body?.cancel?.().catch(() => undefined);
        throw new Error(`HTTP ${res.status}`);
      }
      const parsed = parseMakeOutputs(await res.json());
      if (ac.signal.aborted || seq !== seqRef.current) return;
      setAllowed(true);
      setOutputs(parsed);
    } catch (err) {
      if (ac.signal.aborted || seq !== seqRef.current) return;
      setError(err instanceof Error && err.message ? err.message : 'outputs_load_failed');
    } finally {
      if (!ac.signal.aborted && seq === seqRef.current) setLoading(false);
    }
  }, [enabled]);

  useEffect(() => {
    setOutputs([]);
    void reload();
    return () => {
      seqRef.current += 1;
      abortRef.current?.abort();
    };
  }, [reload, userId]);

  return { outputs, allowed, loading, error, reload };
}
