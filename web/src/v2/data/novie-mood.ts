// What the menus may know of her: written by the object that holds the talk, read by the shell. It asks nothing and holds none of the talk, so the shell needs none of her
// page's code for it.
import { useSyncExternalStore } from 'react';

export interface Her {
  /** The page of the talk: its menu is there only when this is `open` or `unreachable`. */
  at: 'checking' | 'locked' | 'open' | 'unreachable';
  /** Null: locked, not reachable, or not asked yet. */
  mood: 'awake' | 'asleep' | null;
  /** She is at it, not asleep and not waiting for his answer. */
  working: boolean;
  /** An answer of hers runs, whatever its state: `stop` ends it. */
  running: boolean;
  /** ... but she sleeps, over the answer or before it. */
  asleepOver: boolean;
  /** She has written to him first, and he hasn't seen it yet. */
  wrote: boolean;
  /** How many passkeys open her, and whether he still has to read that one was added. Null: locked, or an older door that doesn't say. */
  keys?: { count: number; news: boolean } | null;
  /** Opens the list of them on her page. */
  showKeys?: () => void;
  /** Stops what she is doing, and says whether that worked. */
  stop: (() => Promise<boolean>) | null;
}
/** Older than this, nobody knows any more how she is: the page asks every minute or two. */
const STALE_MS = 180_000;
let stale: ReturnType<typeof setTimeout> | undefined;
const NOBODY: Her = { at: 'checking', mood: null, working: false, running: false, asleepOver: false, wrote: false, stop: null };
let her = NOBODY;
const readers = new Set<() => void>();

export function tellHer(next: Her | null): void {
  clearTimeout(stale);
  if (next?.mood) {
    stale = setTimeout(() => { put({ ...her, mood: null, working: false, running: false, asleepOver: false, wrote: false }); }, STALE_MS);
    (stale as { unref?: () => void }).unref?.();
  }
  put(next ?? NOBODY);
}
function put(to: Her): void {
  if (to.at === her.at && to.mood === her.mood && to.working === her.working && to.running === her.running && to.asleepOver === her.asleepOver && to.wrote === her.wrote && to.keys?.count === her.keys?.count && to.keys?.news === her.keys?.news && to.showKeys === her.showKeys && to.stop === her.stop) return;
  her = to;
  for (const fn of [...readers]) fn();
}
export function useHer(): Her {
  return useSyncExternalStore((fn) => { readers.add(fn); return () => { readers.delete(fn); }; }, () => her, () => NOBODY);
}
