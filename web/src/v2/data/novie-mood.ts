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
const NOBODY: Her = { at: 'checking', mood: null, working: false, stop: null };
let her = NOBODY;
const readers = new Set<() => void>();

export function tellHer(next: Her | null): void {
  const to = next ?? NOBODY;
  if (to.at === her.at && to.mood === her.mood && to.working === her.working && to.stop === her.stop) return;
  her = to;
  for (const fn of [...readers]) fn();
}
export function useHer(): Her {
  return useSyncExternalStore((fn) => { readers.add(fn); return () => { readers.delete(fn); }; }, () => her, () => NOBODY);
}
