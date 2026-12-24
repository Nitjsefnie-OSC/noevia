import { useEffect, useLayoutEffect, useRef, type RefObject } from 'react';
import { prefersReducedMotion } from './motion';

// Fresh ink: the newest words of a reply start in the theme's light tone and cool to the text colour. The browser's own text highlights do it
// (`::highlight(nv-ink-n)` in tokens.css): the page keeps its plain text, so nothing is laid out again, and copying or reading aloud sees no difference.
// Without that support, with less motion or in forced colours the words simply appear. Nothing runs once the last word has cooled.

export const INK_MS = 700;
export const INK_STEPS = 10;
/** Words that arrive this close together cool together: fast text is lit by the handful, never letter by letter. */
export const INK_GROUP_MS = 90;
/** At most this much text is lit, however fast it comes. */
export const INK_MAX_CHARS = 220;
/** How far back the start of a word is looked for. Text without spaces (Chinese, a long address) has none: there only what is new is lit. */
export const INK_WORD_CHARS = 30;

/** Where a run of new text ended, counted from the start of the reply, and when it came. */
export interface Arrival { from: number; to: number; at: number }

/** The runs still cooling after new text came in: one that just started takes it along. */
export function arrive(runs: readonly Arrival[], from: number, to: number, now: number): Arrival[] {
  const live = runs.filter((r) => now - r.at < INK_MS && r.from < from);
  const last = live[live.length - 1];
  if (last && now - last.at < INK_GROUP_MS) return [...live.slice(0, -1), { ...last, to }];
  return [...live, { from, to, at: now }];
}
/** Which of the steps a run is at: 0 is just written, INK_STEPS is cooled. */
export const inkStep = (age: number): number => Math.min(INK_STEPS, Math.max(0, Math.floor((age / INK_MS) * INK_STEPS)));

const QUIET = 'a, pre, code, .katex'; // links, code and formulas have colours of their own

/** Ranges per step over the end of `root`. A run starts at the start of its word, so a word that came in two pieces is one word. */
export function inkRanges(root: Node, runs: readonly Arrival[], now: number): Map<number, Range[]> {
  const out = new Map<number, Range[]>();
  if (!runs.length) return out;
  const doc = root.ownerDocument!;
  const end = runs[runs.length - 1].to;
  const need = Math.min(INK_MAX_CHARS, end - runs[0].from);
  const walker = doc.createTreeWalker(root, NodeFilter.SHOW_TEXT);
  const nodes: { node: Text; start: number; quiet: boolean }[] = []; // from the end; `start` counts back from the end of the text
  let back = 0;
  let node = walker.lastChild() as Text | null;
  for (; node && back < need; node = walker.previousNode() as Text | null) {
    back += node.length;
    nodes.push({ node, start: back, quiet: !!node.parentElement?.closest(QUIET) });
  }
  let until = 0; // how far from the end the later run reached
  for (let i = runs.length - 1; i >= 0 && until < need; i -= 1) {
    let from = Math.min(need, end - runs[i].from);
    if (from <= until) continue;
    const home = nodes.find((n) => n.start >= from && n.start - n.node.length < from);
    if (home) { // back to the start of the word, inside its own piece of text; new text that begins with a space begins a word of its own
      const at = home.start - from;
      const most = Math.min(at, INK_WORD_CHARS, INK_MAX_CHARS - from);
      let n = 0;
      if (!/\s/.test(home.node.data[at])) while (n < most && !/\s/.test(home.node.data[at - n - 1])) n += 1;
      if (n === at || (n < most || /\s/.test(home.node.data[at - n - 1]))) from += n; // the start was found: a space, or the start of this text
    }
    const step = inkStep(now - runs[i].at);
    if (step < INK_STEPS) for (const n of nodes) {
      const a = Math.max(0, n.start - from);
      const b = Math.min(n.node.length, n.start - until);
      if (n.quiet || a >= b) continue;
      const range = doc.createRange();
      range.setStart(n.node, a); range.setEnd(n.node, b);
      out.set(step, [...(out.get(step) ?? []), range]);
    }
    until = from;
  }
  return out;
}

type Registry = Map<string, unknown>;
const registry = (): Registry | null => (typeof CSS !== 'undefined' && typeof Highlight !== 'undefined' && (CSS as unknown as { highlights?: Registry }).highlights) || null;
const plain = () => prefersReducedMotion() || (typeof window.matchMedia === 'function' && window.matchMedia('(forced-colors: active)').matches);

/** Lights what arrives in `ref` while `live`. `length` is the length of the reply so far; it is only a sign that text came, the text itself is read by nobody. */
export function useFreshInk(ref: RefObject<HTMLElement | null>, length: number, live: boolean): void {
  const state = useRef<{ seen: number; runs: Arrival[]; frame: number; paint: () => void; repaint: () => void } | null>(null);
  useLayoutEffect(() => {
    const el = ref.current;
    const marks = registry();
    if (!el || !marks) return;
    // Only a reply that is being written has any ink: a finished one that leaves the page must not take the ink of another with it.
    if (!live) { if (state.current) state.current.seen = -1; return; }
    const s = state.current ??= { seen: -1, runs: [], frame: 0, paint: () => undefined, repaint: () => undefined };
    const shown = el.textContent?.length ?? 0;
    // A reply that is already long when it comes on screen (another chat, another device) is not news.
    if (s.seen < 0) { s.seen = shown <= 80 ? 0 : shown; }
    if (shown <= s.seen) {
      // Markdown closing (`**`) makes the shown text shorter: what is lit moves along, or it would go plain until the next step.
      const less = shown - s.seen;
      s.seen = shown;
      if (less && s.runs.length) { s.runs = s.runs.map((r) => ({ ...r, from: Math.max(0, r.from + less), to: Math.max(0, r.to + less) })); s.repaint(); }
      return;
    }
    if (plain()) { s.seen = shown; return; }
    s.runs = arrive(s.runs, s.seen, shown, performance.now());
    s.seen = shown;
    let last = '';
    s.paint = () => {
      s.frame = 0;
      const now = performance.now();
      s.runs = s.runs.filter((r) => now - r.at < INK_MS);
      const key = s.runs.map((r) => `${r.to}:${inkStep(now - r.at)}`).join();
      if (key !== last) {
        last = key;
        const ranges = inkRanges(el, s.runs, now);
        for (let i = 0; i < INK_STEPS; i += 1) { const r = ranges.get(i); if (r) marks.set(`nv-ink-${i}`, new Highlight(...r)); else marks.delete(`nv-ink-${i}`); }
      }
      if (s.runs.length) s.frame = requestAnimationFrame(s.paint);
    };
    s.repaint = () => { last = ''; if (s.frame) cancelAnimationFrame(s.frame); s.paint(); };
    s.repaint();
  }, [ref, length, live]);
  useEffect(() => () => {
    const s = state.current;
    if (!s) return;
    if (s.frame) cancelAnimationFrame(s.frame);
    state.current = null;
    const marks = registry();
    for (let i = 0; i < INK_STEPS; i += 1) marks?.delete(`nv-ink-${i}`);
  }, []);
}
