// The one thing of the talk with Novie that this browser writes down: something he has told her in the middle of an answer and she hasn't read yet
// (v2/data/novie-tab.ts `told`). Her door holds it in its memory only, so after a restart of the door nobody else has his words. From the press until she has read
// it, it has become a message of its own, or it is back in his box; for his account only, and gone with a sign-out.
import { safeLocal } from './safe-storage';

const KEY = 'noevia.v2.novieTab.hints';
/** Her door takes five for one answer; a few more in case two answers are under way. */
const MOST = 12;
/** Older than this, no answer runs any more that it could belong to (the door ends one after three hours). */
const OLDEST_MS = 24 * 3_600_000;
export interface KeptHint { id: string; text: string; since: number; run: string }

let blocked: () => boolean = () => false;
/** A tab whose account was replaced by another tab's sign-in writes nothing (account-device-state.ts). */
export function guardNovieHintWrites(fn: () => boolean): void { blocked = fn; }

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
  if (hints.length) safeLocal.set(KEY, JSON.stringify({ user, hints: hints.slice(-MOST) })); else safeLocal.remove(KEY);
}
const of = (user: string): KeptHint[] => { const kept = read(); return kept?.user === user ? kept.hints : []; };

export const keptHints = (user: string, now: number): KeptHint[] => of(user).filter((h) => Math.abs(now - h.since) < OLDEST_MS);
/** One at a time, so two tabs of his don't take each other's away. */
export const keepHint = (user: string, { id, text, since, run }: KeptHint): void => write(user, [...of(user).filter((h) => h.id !== id), { id, text, since, run }]);
export function dropHint(user: string, id: string): void { const all = of(user); if (all.some((h) => h.id === id)) write(user, all.filter((h) => h.id !== id)); }
/** Somebody else signed in: nothing of the one before stays. */
export function claimNovieHints(user: string): void { const kept = safeLocal.get(KEY); if (kept !== null && read()?.user !== user) safeLocal.remove(KEY); }
export function clearNovieHints(): void { safeLocal.remove(KEY); }
