// The model library tree (GET /api/model-library, administrators only): every model in the models folder, grouped by type and then specialty, with its state
// (loaded / ready / archived) and where it lives. The server derives the tree from the folders; this file only reads it, narrows it for the search and filters, and
// keeps it fresh (a read on open, on coming back to the tab, after a models change, and on request). No names are written here: types, specialties and models
// all come from the answer.
import { useCallback, useEffect, useRef, useState } from 'react';
import { apiFetch } from '../../shared/api';
import { useModelsChanged } from '../../shared/models-changed';

export type LibraryState = 'loaded' | 'ready' | 'archived' | 'unknown';
export type LibraryWhere = 'local' | 'archive';

export interface LibraryModel {
  name: string;
  path: string;
  folder: string;
  sizeBytes: number | null;
  quant: string | null;
  location: LibraryWhere;
  state: LibraryState;
  held: boolean;
  onArchive: boolean;
  iniSection: string | null;
  files: number | null;
  modifiedAt: number | null;
}
export interface LibrarySpecialty { id: string; label: string; models: LibraryModel[] }
export interface LibraryType { id: string; label: string; specialties: LibrarySpecialty[] }
export interface LibrarySource { id: string; ok: boolean; error: string | null; models: number | null }
export interface Library { generatedAt: number | null; stale: boolean; sources: LibrarySource[]; types: LibraryType[] }

/** The answer was not the tree: `status` is the HTTP status (0 when it never arrived or could not be read). */
export class LibraryError extends Error {
  status: number;
  constructor(status: number, message = 'model-library: read failed') { super(message); this.status = status; this.name = 'LibraryError'; }
}

const isObject = (v: unknown): v is Record<string, unknown> => !!v && typeof v === 'object' && !Array.isArray(v);
const str = (v: unknown): string | null => (typeof v === 'string' && v.trim() ? v : null);
const num = (v: unknown): number | null => (typeof v === 'number' && Number.isFinite(v) && v >= 0 ? v : null);
const slug = (s: string) => s.toLowerCase().replace(/[^a-z0-9]+/g, '-').replace(/^-+|-+$/g, '') || 'other';

function readModel(v: unknown): LibraryModel | null {
  if (!isObject(v)) return null;
  const name = str(v.name);
  if (!name) return null;
  const state: LibraryState = v.state === 'loaded' || v.state === 'ready' || v.state === 'archived' ? v.state : 'unknown';
  const path = str(v.path) ?? name;
  return {
    name,
    path,
    folder: str(v.folder) ?? (path.includes('/') ? path.slice(0, path.lastIndexOf('/')) : ''),
    sizeBytes: num(v.sizeBytes),
    quant: str(v.quant),
    // An answer that does not say where a model lives is treated as local only when it is not archived: an archived one is read as the archive's.
    location: v.location === 'archive' || (v.location !== 'local' && state === 'archived') ? 'archive' : 'local',
    state,
    held: v.held === true,
    onArchive: v.onArchive === true,
    iniSection: str(v.iniSection),
    files: num(v.files),
    modifiedAt: num(v.modifiedAt),
  };
}

/** Reads the server's answer. A model without a name is skipped, never invented; a state it does not know reads as "unknown", never as ready. Throws when it is not a tree at all. */
export function parseLibrary(v: unknown): Library {
  if (!isObject(v) || !Array.isArray(v.types)) throw new LibraryError(200, 'model-library: answer is not a tree');
  const types: LibraryType[] = [];
  for (const rawType of v.types) {
    if (!isObject(rawType)) continue;
    const label = str(rawType.type) ?? str(rawType.typeId);
    if (!label) continue;
    const specialties: LibrarySpecialty[] = [];
    for (const rawSpecialty of Array.isArray(rawType.specialties) ? rawType.specialties : []) {
      if (!isObject(rawSpecialty)) continue;
      const specialtyLabel = str(rawSpecialty.specialty) ?? str(rawSpecialty.specialtyId);
      if (!specialtyLabel) continue;
      const models = (Array.isArray(rawSpecialty.models) ? rawSpecialty.models : []).map(readModel).filter((m): m is LibraryModel => m !== null);
      specialties.push({ id: str(rawSpecialty.specialtyId) ?? slug(specialtyLabel), label: specialtyLabel, models });
    }
    types.push({ id: str(rawType.typeId) ?? slug(label), label, specialties });
  }
  const sources: LibrarySource[] = (Array.isArray(v.sources) ? v.sources : []).filter(isObject).map((s) => ({
    id: str(s.id) ?? 'unknown', ok: s.ok !== false, error: str(s.error), models: num(s.models),
  }));
  return { generatedAt: num(v.generatedAt), stale: v.stale === true, sources, types };
}

/** GET /api/model-library. 404 means this server has no such route yet (`LibraryError.status === 404`); anything else that fails is a real error. */
export async function fetchLibrary(signal?: AbortSignal): Promise<Library> {
  let r: Response;
  try { r = await apiFetch('/api/model-library', { signal, cache: 'no-store' }); } catch (e) {
    if (signal?.aborted) throw e;
    throw new LibraryError(0);
  }
  if (!r.ok) { await r.body?.cancel?.().catch(() => undefined); throw new LibraryError(r.status); }
  let body: unknown;
  try { body = await r.json(); } catch { throw new LibraryError(r.status, 'model-library: answer is not json'); }
  return parseLibrary(body);
}

export const countSpecialty = (s: LibrarySpecialty): number => s.models.length;
export const countType = (t: LibraryType): number => t.specialties.reduce((n, s) => n + s.models.length, 0);
export const countLibrary = (l: Library): number => l.types.reduce((n, t) => n + countType(t), 0);

export interface LibraryFilter { q: string; state: 'all' | LibraryState; where: 'all' | LibraryWhere }
export const NO_FILTER: LibraryFilter = { q: '', state: 'all', where: 'all' };
export const isFiltering = (f: LibraryFilter): boolean => f.q.trim() !== '' || f.state !== 'all' || f.where !== 'all';

/** The tree narrowed to the models that match every word of the search (in the name, folder, quant, type or specialty) and the filters; empty groups go. */
export function filterLibrary(lib: Library, f: LibraryFilter): Library {
  const words = f.q.toLowerCase().split(/\s+/).filter(Boolean);
  if (!words.length && f.state === 'all' && f.where === 'all') return lib;
  const types: LibraryType[] = [];
  for (const type of lib.types) {
    const specialties: LibrarySpecialty[] = [];
    for (const sp of type.specialties) {
      const models = sp.models.filter((m) => {
        if (f.state !== 'all' && m.state !== f.state) return false;
        if (f.where !== 'all' && m.location !== f.where) return false;
        const hay = `${m.name} ${m.folder} ${m.quant ?? ''} ${type.label} ${sp.label}`.toLowerCase();
        return words.every((w) => hay.includes(w));
      });
      if (models.length) specialties.push({ ...sp, models });
    }
    if (specialties.length) types.push({ ...type, specialties });
  }
  return { ...lib, types };
}

export type LibraryStatus = 'loading' | 'ready' | 'missing' | 'error';
export interface LibraryView {
  status: LibraryStatus;
  library: Library | null;
  /** A read is in flight now. */
  refreshing: boolean;
  /** The last read failed but an earlier list is still shown (its time is `library.generatedAt` or `lastOk`). */
  refreshFailed: boolean;
  /** When the list on screen was read, in ms. */
  lastOk: number | null;
  refresh: () => void;
}

const FOCUS_GAP_MS = 5000;

/** Reads the library when it opens, whenever the page gets focus or comes back (at most every few seconds), after a models change, and on `refresh()`.
 *  One read at a time; a stale read is dropped. `enabled` false asks nothing (a member never reads it). */
export function useModelLibrary(enabled: boolean): LibraryView {
  const [library, setLibrary] = useState<Library | null>(null);
  const [status, setStatus] = useState<LibraryStatus>('loading');
  const [refreshing, setRefreshing] = useState(false);
  const [refreshFailed, setRefreshFailed] = useState(false);
  const [lastOk, setLastOk] = useState<number | null>(null);
  const inFlight = useRef<AbortController | null>(null);
  const lastRead = useRef(0);
  const have = useRef(false);

  const read = useCallback(() => {
    if (!enabled || inFlight.current) return;
    const ctl = new AbortController();
    inFlight.current = ctl;
    lastRead.current = Date.now();
    setRefreshing(true);
    fetchLibrary(ctl.signal).then((lib) => {
      if (inFlight.current !== ctl) return;
      have.current = true;
      setLibrary(lib); setStatus('ready'); setRefreshFailed(false); setLastOk(Date.now());
    }).catch((e: unknown) => {
      if (inFlight.current !== ctl || ctl.signal.aborted) return;
      if (e instanceof LibraryError && e.status === 404 && !have.current) { setStatus('missing'); return; }
      if (have.current) setRefreshFailed(true); else setStatus('error');
    }).finally(() => {
      if (inFlight.current === ctl) { inFlight.current = null; setRefreshing(false); }
    });
  }, [enabled]);

  useEffect(() => {
    if (!enabled) return undefined;
    read();
    const again = () => { if (Date.now() - lastRead.current >= FOCUS_GAP_MS) read(); };
    const onShow = () => { if (document.visibilityState === 'visible') again(); };
    window.addEventListener('focus', again);
    document.addEventListener('visibilitychange', onShow);
    return () => {
      window.removeEventListener('focus', again);
      document.removeEventListener('visibilitychange', onShow);
      inFlight.current?.abort();
      inFlight.current = null;
    };
  }, [enabled, read]);

  useModelsChanged(read);
  return { status, library, refreshing, refreshFailed, lastOk, refresh: read };
}
