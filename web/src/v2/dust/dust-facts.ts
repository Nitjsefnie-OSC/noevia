// What the background may know: numbers, and nothing else. Never a word of what is said, not even its length. A page tells it here; the drawing reads it from here
// and has no other way to a chat (tests/client/v2-dust.test.cjs holds both).
import { useSyncExternalStore } from 'react';

export interface DustFacts {
  /** How many messages the open chat has. */
  readonly messages: number;
  /** 1 while something waits for an answer from him, so the background steps back. */
  readonly waiting: number;
}
type NumbersOnly<T> = { readonly [K in keyof T]: T[K] extends number ? (number extends T[K] ? number : never) : never };

let facts: DustFacts = { messages: 0, waiting: 0 };
const heard = new Set<() => void>();
/** Whatever arrives is a number afterwards, also when a caller without types sends something else. */
const number = (v: unknown) => (typeof v === 'number' && Number.isFinite(v) ? Math.max(0, Math.trunc(v)) : 0);

export function tellDust(next: NumbersOnly<DustFacts>): void {
  // Told even when nothing changed: the page that tells it has just been drawn, and the layer looks where things stand now.
  facts = { messages: number(next.messages), waiting: Math.min(1, number(next.waiting)) };
  for (const f of [...heard]) f();
}
export const dustFacts = (): DustFacts => facts;
const listen = (f: () => void) => { heard.add(f); return () => { heard.delete(f); }; };
/** A new object each time a page tells something. */
export const useDustFacts = (): DustFacts => useSyncExternalStore(listen, dustFacts, dustFacts);
