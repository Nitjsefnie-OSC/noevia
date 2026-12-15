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
  parseMakeOutputs,
  type MakeOutputItem,
  type MakePageEntry,
} from '../lib/make-model';

const MAX_SPACES_PREFETCH = 8;
const MAX_PAGES_PER_SPACE = 16;
const MAX_BACKLINK_READS = 16;

export interface MakeSpacesState {
  spaces: Space[];
  pages: MakePageEntry[];
  loading: boolean;
  error: string | null;
  reload: () => Promise<void>;
  createNewSpace: (name: string) => Promise<Space>;
  createNewPage: (spaceId: string, title: string, content: string) => Promise<MakePageEntry>;
  loadPageContent: (spaceId: string, pageId: string) => Promise<Page>;
}

/**
 * Loads real Spaces and Pages from `/api/spaces` strictly when `enabled` (from `useAreas().spaces`).
 * Never probes `/api/spaces` when the server has Spaces turned off.
 */
export function useMakeSpaces(enabled: boolean): MakeSpacesState {
  const [spaces, setSpaces] = useState<Space[]>([]);
  const [pages, setPages] = useState<MakePageEntry[]>([]);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const seqRef = useRef(0);

  const reload = useCallback(async () => {
    if (!enabled) {
      setSpaces([]);
      setPages([]);
      setLoading(false);
      setError(null);
      return;
    }
    const seq = ++seqRef.current;
    setLoading(true);
    setError(null);
    try {
      const { spaces: spaceList } = await listSpaces();
      if (seq !== seqRef.current) return;
      setSpaces(spaceList);

      const slice = spaceList.slice(0, MAX_SPACES_PREFETCH);
      const pageLists = await Promise.all(
        slice.map((sp) =>
          listPages(sp.id, { limit: MAX_PAGES_PER_SPACE })
            .then((res) => res.pages.map((pg): MakePageEntry => ({
              spaceId: sp.id,
              spaceName: sp.name,
              id: pg.id,
              title: pg.title,
              bytes: pg.bytes,
              updatedAt: pg.updatedAt,
            })))
            .catch(() => [] as MakePageEntry[]),
        ),
      );
      if (seq !== seqRef.current) return;
      const flat = pageLists.flat().sort((a, b) => b.updatedAt - a.updatedAt);
      setPages(flat);
      setLoading(false);

      // Hydrate Markdown content for the most recent pages so real [[wikilinks]] & backlinks resolve immediately.
      const toRead = flat.slice(0, MAX_BACKLINK_READS);
      if (toRead.length === 0) return;
      const hydrated = await Promise.all(
        toRead.map((entry) =>
          readPage(entry.spaceId, entry.id)
            .then((full) => ({ key: `${entry.spaceId}:${entry.id}`, content: full.content }))
            .catch(() => null),
        ),
      );
      if (seq !== seqRef.current) return;
      const contentMap = new Map<string, string>();
      for (const item of hydrated) {
        if (item) contentMap.set(item.key, item.content);
      }
      if (contentMap.size > 0) {
        setPages((prev) =>
          prev.map((entry) => {
            const content = contentMap.get(`${entry.spaceId}:${entry.id}`);
            return content !== undefined ? { ...entry, content } : entry;
          }),
        );
      }
    } catch (err) {
      if (seq !== seqRef.current) return;
      setError(err instanceof Error && err.message ? err.message : 'spaces_load_failed');
      setLoading(false);
    }
  }, [enabled]);

  useEffect(() => {
    void reload();
  }, [reload]);

  const createNewSpace = useCallback(async (name: string): Promise<Space> => {
    const created = await createSpace(name.trim());
    setSpaces((prev) => [...prev, created]);
    return created;
  }, []);

  const createNewPage = useCallback(async (spaceId: string, title: string, content: string): Promise<MakePageEntry> => {
    const created = await createPage(spaceId, title.trim(), content);
    const spaceName = spaces.find((s) => s.id === spaceId)?.name ?? spaceId;
    const entry: MakePageEntry = {
      spaceId,
      spaceName,
      id: created.id,
      title: created.title,
      bytes: created.bytes,
      updatedAt: created.updatedAt,
      content,
    };
    setPages((prev) => [entry, ...prev.filter((p) => !(p.spaceId === spaceId && p.id === created.id))]);
    return entry;
  }, [spaces]);

  const loadPageContent = useCallback(async (spaceId: string, pageId: string): Promise<Page> => {
    const full = await readPage(spaceId, pageId);
    setPages((prev) =>
      prev.map((entry) =>
        entry.spaceId === spaceId && entry.id === pageId
          ? { ...entry, title: full.title, bytes: full.bytes, updatedAt: full.updatedAt, content: full.content }
          : entry,
      ),
    );
    return full;
  }, []);

  return { spaces, pages, loading, error, reload, createNewSpace, createNewPage, loadPageContent };
}

export interface MakeOutputsState {
  outputs: MakeOutputItem[];
  loading: boolean;
  error: string | null;
  reload: () => Promise<void>;
}

/**
 * Loads real agent outputs from `GET /api/agents/outputs` strictly when `enabled` (`useAgentsAvailable()`).
 */
export function useMakeOutputs(enabled: boolean): MakeOutputsState {
  const [outputs, setOutputs] = useState<MakeOutputItem[]>([]);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const seqRef = useRef(0);

  const reload = useCallback(async () => {
    if (!enabled) {
      setOutputs([]);
      setLoading(false);
      setError(null);
      return;
    }
    const seq = ++seqRef.current;
    setLoading(true);
    setError(null);
    try {
      const res = await apiFetch('/api/agents/outputs?limit=24');
      if (seq !== seqRef.current) return;
      if (res.status === 403 || res.status === 404) {
        setOutputs([]);
        setLoading(false);
        return;
      }
      if (!res.ok) throw new Error(`HTTP ${res.status}`);
      const parsed = parseMakeOutputs(await res.json());
      if (seq !== seqRef.current) return;
      setOutputs(parsed);
    } catch (err) {
      if (seq !== seqRef.current) return;
      setError(err instanceof Error && err.message ? err.message : 'outputs_load_failed');
    } finally {
      if (seq === seqRef.current) setLoading(false);
    }
  }, [enabled]);

  useEffect(() => {
    void reload();
  }, [reload]);

  return { outputs, loading, error, reload };
}
