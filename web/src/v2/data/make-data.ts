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
const MAKE_FRESH_MS = 15_000;

interface CachedSpaces {
  at: number;
  spaces: Space[];
}

interface CachedSpacePages {
  at: number;
  pages: MakePageEntry[];
  backlinksPartial: boolean;
}

let cachedSpaces: CachedSpaces | null = null;
const cachedSpacePages = new Map<string, CachedSpacePages>();

/** Clears module-level TTL caches (called in tests or on forced reload). */
export function clearMakeDataCache(): void {
  cachedSpaces = null;
  cachedSpacePages.clear();
}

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

function mergePagesPreservingNewer(
  prev: readonly MakePageEntry[],
  spaceId: string,
  incoming: readonly MakePageEntry[],
): MakePageEntry[] {
  const byKey = new Map<string, MakePageEntry>();
  for (const p of prev) {
    if (p.spaceId !== spaceId) byKey.set(pageKey(p.spaceId, p.id), p);
  }
  const prevInSpace = new Map<string, MakePageEntry>();
  for (const p of prev) {
    if (p.spaceId === spaceId) prevInSpace.set(p.id, p);
  }
  for (const p of incoming) {
    const old = prevInSpace.get(p.id);
    // Keep already-hydrated content if the incoming list row doesn't have content yet.
    const merged = p.content === undefined && old?.content !== undefined
      ? { ...p, content: old.content }
      : p;
    byKey.set(pageKey(p.spaceId, p.id), merged);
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
 * `readPage` hydration and a short TTL cache). Never probes `/api/spaces` when `enabled` is false.
 */
export function useMakeSpaces(enabled: boolean, activeSpaceId = ''): MakeSpacesState {
  const [spaces, setSpaces] = useState<Space[]>([]);
  const [pages, setPages] = useState<MakePageEntry[]>([]);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [backlinksPartial, setBacklinksPartial] = useState(false);

  const seqRef = useRef(0);
  const abortRef = useRef<AbortController | null>(null);
  const spaceLoadSeqRef = useRef(0);
  const spaceAbortRef = useRef<AbortController | null>(null);
  const inFlightSpaceIdRef = useRef<string | null>(null);
  const spacesRef = useRef<Space[]>([]);
  spacesRef.current = spaces;

  const loadSpacePages = useCallback(async (space: Space, force = false) => {
    const now = Date.now();
    const hit = !force ? cachedSpacePages.get(space.id) : undefined;
    if (hit && now - hit.at < MAKE_FRESH_MS) {
      setPages((prev) => mergePagesPreservingNewer(prev, space.id, hit.pages));
      setBacklinksPartial(hit.backlinksPartial);
      return;
    }
    if (!force && inFlightSpaceIdRef.current === space.id) {
      return;
    }

    const sSeq = ++spaceLoadSeqRef.current;
    spaceAbortRef.current?.abort();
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
      setPages((prev) => mergePagesPreservingNewer(prev, space.id, rows));
      setBacklinksPartial(partial);

      const toRead = rows.slice(0, MAX_HYDRATE_PER_SPACE);
      if (toRead.length === 0) {
        cachedSpacePages.set(space.id, { at: Date.now(), pages: rows, backlinksPartial: partial });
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
      cachedSpacePages.set(space.id, { at: Date.now(), pages: enriched, backlinksPartial: partial });
      setPages((prev) => mergePagesPreservingNewer(prev, space.id, enriched));
      setBacklinksPartial(partial);
    } finally {
      if (sSeq === spaceLoadSeqRef.current && inFlightSpaceIdRef.current === space.id) {
        inFlightSpaceIdRef.current = null;
      }
    }
  }, []);

  const reload = useCallback(async (force = true) => {
    abortRef.current?.abort();
    spaceAbortRef.current?.abort();
    if (!enabled) {
      seqRef.current += 1;
      spaceLoadSeqRef.current += 1;
      inFlightSpaceIdRef.current = null;
      setSpaces([]);
      setPages([]);
      setLoading(false);
      setError(null);
      setBacklinksPartial(false);
      return;
    }

    const seq = ++seqRef.current;
    const ac = new AbortController();
    abortRef.current = ac;
    setLoading(true);
    setError(null);
    try {
      const now = Date.now();
      let spaceList: Space[];
      if (!force && cachedSpaces && now - cachedSpaces.at < MAKE_FRESH_MS) {
        spaceList = cachedSpaces.spaces;
      } else {
        const res = await listSpaces(ac.signal);
        if (ac.signal.aborted || seq !== seqRef.current) return;
        spaceList = res.spaces;
        cachedSpaces = { at: Date.now(), spaces: spaceList };
      }
      if (ac.signal.aborted || seq !== seqRef.current) return;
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

  useEffect(() => {
    void reload(false);
    return () => {
      seqRef.current += 1;
      spaceLoadSeqRef.current += 1;
      inFlightSpaceIdRef.current = null;
      abortRef.current?.abort();
      spaceAbortRef.current?.abort();
    };
  }, [enabled]); // eslint-disable-line react-hooks/exhaustive-deps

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
    cachedSpaces = null;
    setSpaces((prev) => {
      const next = prev.some((s) => s.id === created.id) ? prev : [...prev, created];
      spacesRef.current = next;
      return next;
    });
    return created;
  }, []);

  const createNewPage = useCallback(async (spaceId: string, title: string, content: string): Promise<MakePageEntry> => {
    // Cancel any in-flight page list fetch for this Space so it cannot clobber the new page.
    spaceLoadSeqRef.current += 1;
    inFlightSpaceIdRef.current = null;
    spaceAbortRef.current?.abort();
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
    cachedSpacePages.delete(spaceId);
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
    const hit = cachedSpacePages.get(spaceId);
    if (hit) {
      cachedSpacePages.set(spaceId, {
        ...hit,
        pages: hit.pages.map((entry) =>
          entry.id === pageId
            ? { ...entry, title: full.title, bytes: full.bytes, updatedAt: full.updatedAt, content: full.content }
            : entry,
        ),
      });
    }
    return full;
  }, []);

  const forceReload = useCallback(() => reload(true), [reload]);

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
 * Sets `allowed: false` on 403/404 (cancelling the response body) and aborts in-flight calls on disable/unmount.
 */
export function useMakeOutputs(enabled: boolean): MakeOutputsState {
  const [outputs, setOutputs] = useState<MakeOutputItem[]>([]);
  const [allowed, setAllowed] = useState(enabled);
  const [loading, setLoading] = useState(false);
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
    void reload();
    return () => {
      seqRef.current += 1;
      abortRef.current?.abort();
    };
  }, [reload]);

  return { outputs, allowed, loading, error, reload };
}
