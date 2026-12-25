// What he reads stays where it is. Whatever comes above it (earlier messages, a picture or a long text that is ready late, a line that got another number)
// moves the page by just as much. The browsers that do this by themselves (`overflow-anchor`) don't do it at the very top, and Safari doesn't do it at all, so
// the page does it for all of them, and the style of the scroller switches theirs off: twice would be wrong again.
import { useCallback, useRef, type RefObject } from 'react';

/** One line of the talk carries this, with its id. */
const LINE = 'data-line';
/** How many lines from the first one in view are remembered: some can have another id, or be gone, the next time. */
const FEW = 6;
const BLOCKS = new Set(['DIV', 'P', 'UL', 'OL', 'LI', 'PRE', 'BLOCKQUOTE', 'TABLE', 'TBODY', 'TR', 'FIGURE', 'IMG', 'H1', 'H2', 'H3', 'H4', 'H5', 'H6']);

interface Mark { node: Element; id: string | null; text: string; at: number }

/** Where something stands in the page itself, however far it is scrolled. */
const placeIn = (el: HTMLElement, node: Element): number => node.getBoundingClientRect().top - el.getBoundingClientRect().top + el.scrollTop;

/** The first of these, which stand one below the other, that is not above the view yet. */
function firstInView(nodes: readonly Element[], view: number): number {
  let from = 0, to = nodes.length;
  while (from < to) { const mid = (from + to) >> 1; if (nodes[mid]!.getBoundingClientRect().bottom > view) to = mid; else from = mid + 1; }
  return from;
}

export interface HeldPlace {
  /** Takes down what stands at the top of the view now. */
  remember: () => void;
  /** Puts it back where it stood in the view, if something above it has grown or gone. Where he has scrolled meanwhile, he stays. */
  keep: () => void;
}

export function useHeldPlace(scroll: RefObject<HTMLElement | null>): HeldPlace {
  const marks = useRef<Mark[]>([]);
  const remember = useCallback(() => {
    const el = scroll.current;
    if (!el) return;
    const view = el.getBoundingClientRect().top, lines = [...el.querySelectorAll(`[${LINE}]`)], first = firstInView(lines, view);
    const found: Mark[] = lines.slice(first, first + FEW).map((node) => ({ node, id: node.getAttribute(LINE), text: node.textContent ?? '', at: placeIn(el, node) }));
    // A long answer can grow in its middle, above what he reads of it: then its paragraph counts, not its beginning.
    let node: Element | undefined = lines[first];
    for (let inner: Element | undefined = node; inner; inner = [...inner.children].find((c) => BLOCKS.has(c.tagName) && c.getBoundingClientRect().height > 0 && c.getBoundingClientRect().bottom > view)) node = inner;
    if (node && node !== lines[first]) found.unshift({ node, id: null, text: '', at: placeIn(el, node) });
    // A last hold, when all of it is drawn anew: the line before.
    if (first > 0 && first < lines.length) found.push({ node: lines[first - 1]!, id: null, text: '', at: placeIn(el, lines[first - 1]!) });
    marks.current = found;
  }, [scroll]);
  const keep = useCallback(() => {
    const el = scroll.current;
    if (!el) return;
    const all = marks.current, there = all.find((m) => el.contains(m.node));
    let node = there?.node, was = there?.at;
    if (!there) {
      // Every one of them was drawn anew: the same id, or the same words.
      const lines = [...el.querySelectorAll(`[${LINE}]`)].reverse();
      for (const m of all) {
        node = lines.find((l) => m.id !== null && l.getAttribute(LINE) === m.id) ?? lines.find((l) => !!m.text && l.textContent === m.text);
        if (node) { was = m.at; break; }
      }
    }
    if (node && was !== undefined) { const moved = placeIn(el, node) - was; if (Math.abs(moved) > 0.5) el.scrollTop += moved; }
    remember();
  }, [scroll, remember]);
  return { remember, keep };
}
