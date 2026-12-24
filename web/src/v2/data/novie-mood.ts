// What the menus may know of her: written by the object that holds the talk, read by the shell. It asks nothing and holds none of the talk, so the shell needs none of her
// page's code for it.
import { useSyncExternalStore } from 'react';

export interface Her {
  /** The page of the talk: its menu is there only when this is `open` or `unreachable`. */
  at: 'checking' | 'locked' | 'open' | 'unreachable';
  /** Null: locked, not reachable, or not asked yet. */
  mood: 'awake' | 'asleep' | null;
  working: boolean;
  /** Stops what she is doing. */
  stop: (() => Promise<void>) | null;
}
/** Older than this, nobody knows any more how she is: the page asks every two minutes. */
const STALE_MS = 180_000;
let stale: ReturnType<typeof setTimeout> | undefined;
const NOBODY: Her = { at: 'checking', mood: null, working: false, stop: null };
let her = NOBODY;
const readers = new Set<() => void>();

export function tellHer(next: Her | null): void {
  clearTimeout(stale);
  if (next?.mood) {
    stale = setTimeout(() => { put({ ...her, mood: null, working: false }); }, STALE_MS);
    (stale as { unref?: () => void }).unref?.();
  }
  put(next ?? NOBODY);
}
function put(to: Her): void {
  if (to.at === her.at && to.mood === her.mood && to.working === her.working && to.stop === her.stop) return;
  her = to;
  for (const fn of [...readers]) fn();
}
export function useHer(): Her {
  return useSyncExternalStore((fn) => { readers.add(fn); return () => { readers.delete(fn); }; }, () => her, () => NOBODY);
}
