// What this browser writes down of the talk with Novie: his own words that she doesn't have, and nothing else. First, something he has told her in the middle of an answer and she hasn't read yet
// (`told` on her page). Her door holds it in its memory only, so after a restart of the door nobody else has his words. From the press until she has read
// it, it has become a message of its own, or it is back in his box; for his account only, and gone with a sign-out.
// Second, his draft: what stands in her box, and a message of which nobody knows yet whether it has arrived. What he typed is never lost with a reload. It goes
// once it is sent, a day after he last wrote, with a sign-out and with another account. A locked page says nothing about it.
// Third, the files that stand in his box: what they are called, how large they are and the ids her door has given them, so that they are still there after a
// reload. Never what is in them. They go once they are sent or taken out, after a day, and with a sign-out.
import { safeLocal, safeSession } from './safe-storage';

const KEY = 'noevia.v2.novieTab.hints';
/** Her door takes five for one answer; a few more in case two answers are under way. */
const MOST = 12;
/** Older than this, no answer runs any more that it could belong to (the door ends one after three hours). */
const OLDEST_MS = 24 * 3_600_000;
export interface KeptHint { id: string; text: string; since: number; run: string }

let blocked: () => boolean = () => false;
/** A tab whose account was replaced by another tab's sign-in writes nothing (account-device-state.ts). */
export function guardNovieHintWrites(fn: () => boolean): void { blocked = fn; }

/** When the browser has no room for it, what stood there before must not come back in its place after a reload. Without the old one there may be room. */
function store(key: string, value: string): void {
  if (safeLocal.set(key, value)) return;
  safeLocal.remove(key);
  safeLocal.set(key, value);
}
function read(): { user: string; hints: KeptHint[] } | null {
  try {
    const kept = JSON.parse(safeLocal.get(KEY) ?? 'null') as { user?: unknown; hints?: unknown } | null;
    if (typeof kept?.user !== 'string' || !Array.isArray(kept.hints)) return null;
    const good = (h: KeptHint | null) => typeof h?.id === 'string' && typeof h.text === 'string' && typeof h.since === 'number' && typeof h.run === 'string';
    return { user: kept.user, hints: (kept.hints as KeptHint[]).filter(good) };
  } catch { return null; }
}
function write(user: string, hints: KeptHint[]): void {
  if (blocked()) return;
  if (hints.length) store(KEY, JSON.stringify({ user, hints: hints.slice(-MOST) })); else safeLocal.remove(KEY);
}
const of = (user: string): KeptHint[] => { const kept = read(); return kept?.user === user ? kept.hints : []; };

export const keptHints = (user: string, now: number): KeptHint[] => of(user).filter((h) => Math.abs(now - h.since) < OLDEST_MS);
/** One at a time, so two tabs of his don't take each other's away. */
export const keepHint = (user: string, { id, text, since, run }: KeptHint): void => write(user, [...of(user).filter((h) => h.id !== id), { id, text, since, run }]);
export function dropHint(user: string, id: string): void { const all = of(user); if (all.some((h) => h.id === id)) write(user, all.filter((h) => h.id !== id)); }
/** Somebody else signed in: nothing of the one before stays. */
export function claimNovieHints(user: string): void {
  const kept = safeLocal.get(KEY);
  if (kept !== null && read()?.user !== user) safeLocal.remove(KEY);
  for (const key of drafts()) if (readDraft(key)?.user !== user) safeLocal.remove(key);
  for (const key of fileKeys()) if (readFiles(key)?.user !== user) safeLocal.remove(key);
  if (safeLocal.get(LEGACY_FILES) !== null) safeLocal.remove(LEGACY_FILES);
}
export function clearNovieHints(): void {
  safeLocal.remove(KEY);
  for (const key of drafts()) safeLocal.remove(key);
  for (const key of fileKeys()) safeLocal.remove(key);
  safeLocal.remove(LEGACY_FILES);
}

/** One list per tab, under the tab's name, matching drafts: no open tab ever drops or sends another's files. */
const FILES = 'noevia.v2.novieTab.files:';
const LEGACY_FILES = 'noevia.v2.novieTab.files';
const fileKeys = (): string[] => safeLocal.keys().filter((k) => k.startsWith(FILES));
export interface KeptFile { id: string; name: string; size: number; at: number }
function readFiles(key: string): { user: string; files: KeptFile[] } | null {
  try {
    const kept = JSON.parse(safeLocal.get(key) ?? 'null') as { user?: unknown; files?: unknown } | null;
    if (typeof kept?.user !== 'string' || !Array.isArray(kept.files)) return null;
    const good = (f: KeptFile | null) => typeof f?.id === 'string' && typeof f.name === 'string' && typeof f.size === 'number' && typeof f.at === 'number';
    return { user: kept.user, files: (kept.files as KeptFile[]).filter(good) };
  } catch { return null; }
}
/** This tab's uploaded files, after a reload. Her door keeps them for a day. */
export function keptFiles(user: string, tab: string, now: number): KeptFile[] {
  const kept = readFiles(FILES + tab);
  if (kept?.user !== user) return [];
  const fresh = kept.files.filter((f) => Math.abs(now - f.at) < OLDEST_MS);
  if (!fresh.length) safeLocal.remove(FILES + tab);
  return fresh;
}
/** What has come into this tab's box and what has left it; other tabs have keys of their own. */
export function keepFiles(user: string, tab: string, come: readonly KeptFile[], gone: readonly string[]): void {
  if (blocked() || (!come.length && !gone.length)) return;
  const names = new Set([...gone, ...come.map((f) => f.id)]), files = [...keptFiles(user, tab, Date.now()).filter((f) => !names.has(f.id)), ...come].slice(-MOST);
  if (files.length) store(FILES + tab, JSON.stringify({ user, files })); else safeLocal.remove(FILES + tab);
}
/** The newest file list of a tab that is gone becomes this tab's, if its box is still `free`. Never takes files from an open tab, and requires Web Locks so open tabs can be distinguished. */
export async function leftFiles(user: string, tab: string, now: number, free: () => boolean): Promise<KeptFile[]> {
  if (!fileKeys().length || !globalThis.navigator.locks?.query) return [];
  let open: (string | undefined)[] = [];
  try { open = (await globalThis.navigator.locks.query())?.held?.map((l) => l.name) ?? []; } catch { return []; }
  if (blocked() || !free()) return [];
  const mine = FILES + tab;
  const [left] = fileKeys()
    .filter((k) => k !== mine && !open.includes(DRAFT + k.slice(FILES.length)))
    .map((k) => ({ k, kept: readFiles(k) }))
    .map(({ k, kept }) => ({ k, user: kept?.user, files: (kept?.files ?? []).filter((f) => Math.abs(now - f.at) < OLDEST_MS) }))
    .map((x) => ({ ...x, newest: x.files.reduce((m, f) => Math.max(m, f.at), -Infinity) }))
    .filter((x) => { const good = x.user === user && x.files.length > 0; if (!good) safeLocal.remove(x.k); return good; })
    .sort((a, b) => b.newest - a.newest);
  if (!left) return [];
  safeLocal.remove(left.k);
  store(mine, JSON.stringify({ user, files: left.files }));
  return left.files;
}

/** One for each of his tabs, under the tab's name: none ever writes into another's box or takes anything away there. */
const DRAFT = 'noevia.v2.novieTab.draft:';
const TAB = 'noevia.v2.novieTab.tab';
const drafts = (): string[] => safeLocal.keys().filter((k) => k.startsWith(DRAFT));
/** Five messages that wait and what he types behind them (64 KB is the most she takes of one). Longer than that is not written down: the browser gives all of Noevia about 5 MB. */
export const MOST_DRAFT = 400_000;
/** `sent`: the message at its beginning that may have arrived. Its number goes along, so that it can't be said twice. `since` is on the server's clock. */
export interface KeptDraft { text: string; at: number; sent?: { id: string; text: string; since: number } }

let name: string | null = null;
/** This tab's name. It stays over a reload: the tab's own storage has it while no page is open here, and only then, so that a tab he duplicates gets one of its own. For as long as the
 *  page is open a lock of that name says so to the others. */
export function thisTab(): string {
  if (name) return name;
  const was = safeSession.get(TAB), mine = name = was && /^[a-z0-9]{8,40}$/.test(was) ? was : `${Math.random().toString(36).slice(2)}${Date.now().toString(36)}`;
  safeSession.remove(TAB);
  window.addEventListener('pagehide', () => { safeSession.set(TAB, mine); });
  window.addEventListener('pageshow', () => { safeSession.remove(TAB); });
  try { void globalThis.navigator.locks?.request(DRAFT + mine, () => new Promise(() => undefined)).catch(() => undefined); } catch { /* without locks there is only this tab to think of */ }
  return mine;
}

function readDraft(key: string): (KeptDraft & { user: string }) | null {
  try {
    const kept = JSON.parse(safeLocal.get(key) ?? 'null') as (KeptDraft & { user?: unknown }) | null;
    if (typeof kept?.user !== 'string' || typeof kept.text !== 'string' || typeof kept.at !== 'number') return null;
    const { user, text, at, sent } = kept;
    const good = typeof sent?.id === 'string' && typeof sent.text === 'string' && typeof sent.since === 'number';
    return { user, text, at, ...(good ? { sent } : {}) };
  } catch { return null; }
}
/** This tab's draft, after a reload. */
export function keptDraft(user: string, tab: string, now: number): KeptDraft | null {
  const kept = readDraft(DRAFT + tab);
  if (kept?.user !== user) return null;
  if (Math.abs(now - kept.at) < OLDEST_MS) return kept;
  safeLocal.remove(DRAFT + tab);
  return null;
}
/** The newest draft of a tab that is gone (closed, or ended by the phone) becomes this one's, if its box is still `free` by then. One of a tab that is open is left alone. */
export async function leftDraft(user: string, tab: string, now: number, free: () => boolean): Promise<KeptDraft | null> {
  if (!drafts().length) return null;
  let open: (string | undefined)[] = [];
  try { open = (await globalThis.navigator.locks?.query())?.held?.map((l) => l.name) ?? []; } catch { /* as without locks */ }
  if (blocked() || !free()) return null;
  const [left] = drafts().filter((k) => k !== DRAFT + tab && !open.includes(k)).map((k) => ({ k, kept: readDraft(k) }))
    .filter(({ k, kept }) => { const good = kept?.user === user && Math.abs(now - kept.at) < OLDEST_MS; if (!good) safeLocal.remove(k); return good; }).sort((a, b) => b.kept!.at - a.kept!.at);
  if (!left) return null;
  safeLocal.remove(left.k);
  store(DRAFT + tab, JSON.stringify(left.kept));
  return left.kept;
}
/** null: there is nothing any more. */
export function keepDraft(user: string, tab: string, draft: KeptDraft | null): void {
  if (blocked()) return;
  if (draft && draft.text.length <= MOST_DRAFT) store(DRAFT + tab, JSON.stringify({ user, ...draft })); else if (readDraft(DRAFT + tab)?.user === user) safeLocal.remove(DRAFT + tab);
}
