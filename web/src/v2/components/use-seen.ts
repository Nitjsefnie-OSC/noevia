import { useEffect, useLayoutEffect, useRef, useState, type RefObject } from 'react';

// One rule for "it was in view, from its beginning to its end", for every question that allows only after it was read. The browser says when the end comes near; what it can't say is looked at
// here, again and again for as long as the question waits, so that nothing measured before a turn of the phone, a bigger text or a growing box is ever used:
// - a phone's keyboard lies over the page, and the browser counts what is under it as in view;
// - something drawn over the text (a row that stays at the bottom, a floating button) hides it.

/** How long the beginning and the end must each stand still in view, and be drawn there: a page that is being rearranged (turned, following an answer, going back to its place) has it there for a
 *  moment, sometimes without ever showing it. Tests shorten it to nothing. */
export const HOLD = { ms: 150 };
const LOOK = 100;
/** Where the last line is touched to see what lies there: along its width, and up its height. */
const ACROSS = [0.05, 0.25, 0.5, 0.75, 0.95];
const UP = [2, 12, 22];

/** The part of the page he sees. His own zoom hides nothing for good: the height is taken back to the page's, so that only a keyboard counts. */
function band(): { top: number; bottom: number } {
  const vv = window.visualViewport;
  const zoomed = !!vv && vv.scale > 1.01;
  const top = vv && !zoomed ? vv.offsetTop : 0;
  return { top, bottom: top + (vv ? vv.height * (zoomed ? vv.scale : 1) : window.innerHeight) };
}
const after = (a: Node, b: Node): boolean => !!(a.compareDocumentPosition(b) & Node.DOCUMENT_POSITION_FOLLOWING);
function scrollerOf(el: HTMLElement): HTMLElement | null {
  for (let p = el.parentElement; p; p = p.parentElement) if (/(auto|scroll)/.test(getComputedStyle(p).overflowY)) return p;
  return null;
}

/** The two marks of a question: what is asked about stands between them. Without a beginning only the end counts. */
interface Marks { start: HTMLElement | null; end: HTMLElement }
/** What is drawn at this place and is no part of the question, if anything: it comes after the end or before the beginning, and still lies here. */
function overIt({ start, end }: Marks, x: number, y: number): Element | null {
  const hit = document.elementFromPoint?.(x, y);
  if (!hit || hit.contains(end) || (start && hit.contains(start))) return null;
  return after(end, hit) || (start && after(hit, start)) ? hit : null;
}
/** The places at which the last line is touched, or the first: only where the text is, and only inside what scrolls. */
function touched(marks: Marks, last: boolean): [number, number][] {
  const { start, end } = marks, r = (last ? end : start!).getBoundingClientRect(), see = band(), b = scrollerOf(end)?.getBoundingClientRect();
  const from = Math.max(see.top, b?.top ?? -Infinity, start?.getBoundingClientRect().bottom ?? -Infinity), to = Math.min(see.bottom, b?.bottom ?? Infinity, end.getBoundingClientRect().top);
  return ACROSS.flatMap((a) => UP.map((d): [number, number] => [r.left + r.width * a, last ? r.top - d : r.bottom + d])).filter(([, y]) => y > from && y <= to);
}
/** Whether one mark stands in the part of the page he sees, with most of the line next to it, and nothing is drawn over that. */
function isFree(marks: Marks, last: boolean): boolean {
  const { start, end } = marks, r = (last ? end : start!).getBoundingClientRect(), see = band();
  if (r.top < see.top - 1 || r.bottom > see.bottom + 1) return false;
  const b = scrollerOf(end)?.getBoundingClientRect();
  if (b && (last ? r.top - b.top : b.bottom - r.bottom) < UP[1]) return false;
  return !touched(marks, last).some(([x, y]) => overIt(marks, x, y));
}
export const endIsFree = (end: HTMLElement, start: HTMLElement | null = null): boolean => isFree({ start, end }, true);
export const startIsFree = (start: HTMLElement, end: HTMLElement): boolean => isFree({ start, end }, false);
/** What lies over the last line, or the first: where the whole of it begins and ends, not only the part that was touched. */
function lidOver(marks: Marks, last: boolean): { top: number; bottom: number; below: boolean } | null {
  for (const [x, y] of touched(marks, last)) {
    let lid = overIt(marks, x, y);
    while (lid?.parentElement && !lid.parentElement.contains(marks.end) && !(marks.start && lid.parentElement.contains(marks.start))) lid = lid.parentElement;
    if (lid) { const r = lid.getBoundingClientRect(); return { top: r.top, bottom: r.bottom, below: after(marks.end, lid) }; }
  }
  return null;
}

/** Where on the page a mark is tried, from the middle outwards. */
const PLACES = [0.5, 0.35, 0.65, 0.2, 0.8];
const roomGiven = new Set<HTMLElement>();

/** Brings one mark to where nothing lies over it. What lies there may be the answers themselves, in a row that stays at the bottom: then the end comes right above them (the
 *  beginning to the top of the page), and they stay where they are. If a notice covers it wherever the page can be scrolled to, the page gets room for as long as the question
 *  waits. That is an empty block (tokens.css) and no padding: a row that stays at the bottom stands above the padding, and would go out of sight with "Decline" in it.
 *  Where there is no place for the mark at all, nothing is moved for it: he can still decline, and allow once the keyboard is gone. */
function bring(marks: Marks, last: boolean): void {
  const mark = last ? marks.end : marks.start!;
  const box = scrollerOf(mark), stood = box?.scrollTop ?? 0;
  mark.scrollIntoView({ block: 'center' });
  const to = (y: number): boolean => {
    if (!box) return false;
    const was = mark.getBoundingClientRect();
    box.scrollTop += (last ? was.bottom : was.top) - y;
    const b = box.getBoundingClientRect(), r = mark.getBoundingClientRect();
    // The browser scrolls to whole pixels: up to one of them is no difference.
    return r.top >= b.top - 1 && r.bottom <= b.bottom + 1 && isFree(marks, last);
  };
  // Read from its beginning on: that stands at the top, away from "Jump to latest", which comes only now.
  if ((!last && box && to(box.getBoundingClientRect().top + 12)) || isFree(marks, last) || !box) return;
  const tried = () => PLACES.some((at) => { const b = box.getBoundingClientRect(); return to(b.top + b.height * at); });
  const lid = lidOver(marks, last);
  if (lid && to(last ? (lid.below ? lid.top : box.getBoundingClientRect().bottom) : (lid.below ? box.getBoundingClientRect().top : lid.bottom))) return;
  if (tried()) return;
  // More than is needed: the line that led here goes away afterwards, and the text must not slide back under the notice.
  box.style.setProperty('--question-room', `${Math.round(box.clientHeight * 1.2)}px`);
  box.dataset.questionRoom = last ? 'below' : 'above';
  roomGiven.add(box);
  if (tried()) return;
  takeRoomBack();
  // With the beginning in the middle, a row that stays at the bottom would go out of sight, and "Decline" with it.
  if (last) mark.scrollIntoView({ block: 'center' }); else box.scrollTop = stood;
}
/** "It goes on below". */
export function showEnd(end: HTMLElement | null, start: HTMLElement | null = null): void { if (end) bring({ start, end }, true); }
/** "It begins further up". */
export function showStart(start: HTMLElement | null, end: HTMLElement | null): void { if (start && end) bring({ start, end }, false); }
function takeRoomBack(): void {
  for (const box of roomGiven) {
    // What stood under the room above stays where he sees it.
    const above = box.dataset.questionRoom === 'above' ? parseInt(box.style.getPropertyValue('--question-room'), 10) || 0 : 0, at = box.scrollTop;
    box.style.removeProperty('--question-room'); delete box.dataset.questionRoom;
    if (above) box.scrollTop = at - above;
  }
  roomGiven.clear();
}

/** What the text, the page and its scroller measure. Scrolling changes nothing here. */
interface Shape { text: number; wide: number; page: [number, number, number]; box: number }
function shapeOf(end: HTMLElement, start: HTMLElement | null): Shape {
  const r = end.getBoundingClientRect();
  const around = (end.parentElement ?? end).getBoundingClientRect();
  const vv = window.visualViewport;
  return { text: r.top - (start?.getBoundingClientRect() ?? around).top, wide: around.width, page: [window.innerWidth, window.innerHeight, vv ? vv.height * vv.scale : 0], box: scrollerOf(end)?.clientHeight ?? 0 };
}
/** A rounded pixel, or what his zoom leaves over, is no change. */
const differs = (a: number, b: number): boolean => Math.abs(a - b) > Math.max(2, 0.01 * Math.abs(b));
/** Whether something came in between: the text grew or runs differently, the phone was turned, the keyboard came or went, or something took room from the talk. More room
 *  for the talk is no such thing: the line "It goes on below" goes away when the end was seen. */
const changed = (was: Shape, now: Shape): boolean => Math.abs(now.text - was.text) > 2 || differs(now.wide, was.wide) || now.page.some((x, i) => differs(x, was.page[i])) || was.box - now.box > 2;

const behind = (n: Node | null): Node | null => { while (n && !n.nextSibling) n = n.parentNode; return n?.nextSibling ?? null; };
/** Every word from the start of the text to its end. Read node by node: a range over hundreds of lines is slow. */
function wordsOf(end: HTMLElement, start: HTMLElement | null): string {
  let words = '';
  let n: Node | null = start ? behind(start) : end.parentNode?.firstChild ?? null;
  while (n && n !== end) {
    if (n.contains(end)) { n = n.firstChild; continue; }
    if (n.nodeType !== Node.COMMENT_NODE) words += n.textContent;
    n = behind(n);
  }
  return words;
}
/** What holds both marks. */
function holder(end: HTMLElement, start: HTMLElement | null): HTMLElement | null {
  let box = end.parentElement;
  while (box && start && !box.contains(start)) box = box.parentElement;
  return box;
}

export type Seen = 'unknown' | 'below' | 'above' | 'seen';
/** One of the two marks: whether he has had it before him, and while he hasn't, since when it stands still in view, where, and whether two frames were drawn with it. */
class Mark {
  readonly el: HTMLElement;
  private readonly free: () => boolean;
  had = false;
  near: boolean | null = null;
  private since: number | null = null;
  private where = 0;
  private drawn = false;
  private frame = 0;
  constructor(el: HTMLElement, free: () => boolean) { this.el = el; this.free = free; }

  /** Looked at from the beginning again. `all`: also what he has had. */
  anew(all: boolean): void { this.since = null; if (all) this.had = false; }
  stop(): void { cancelAnimationFrame(this.frame); }
  /** `out`: not before him; `wait`: nobody knows yet, or it hasn't stood there long enough. */
  look(): 'had' | 'out' | 'wait' {
    if (this.had) return 'had';
    if (this.near === null) return 'wait';
    if (!this.near || !this.free()) { this.since = null; return 'out'; }
    const top = this.el.getBoundingClientRect().top;
    if (this.since === null || Math.abs(top - this.where) > 1) {
      this.since = performance.now(); this.where = top; this.drawn = false;
      cancelAnimationFrame(this.frame);
      this.frame = requestAnimationFrame(() => { this.frame = requestAnimationFrame(() => { this.drawn = true; }); });
    }
    if (HOLD.ms === 0 || (this.drawn && performance.now() - this.since >= HOLD.ms)) this.had = true;
    return this.had ? 'had' : 'wait';
  }
}

/** Whether he has had the whole of the question `id` before him, its beginning and its end: not known in the first moment, then `below` (the end is still to come), `above`
 *  (only the beginning is) or `seen`. Without a way to tell it stays `below`. Without `start` only the end counts.
 *  Scrolling takes nothing back. But "seen" never sticks (Security, Dec 25, 2026): with another question, other words under the same `id`, a text that grew, or a page that
 *  changed its shape, both must be in view once more. What fits is seen by itself, without any scrolling. `moved`: the marks are other elements now. */
export function useSeen(id: string, end: RefObject<HTMLElement | null>, moved = false, start?: RefObject<HTMLElement | null>): Seen {
  const [says, setSays] = useState<{ id: string; at: Seen }>({ id: '', at: 'unknown' });
  const check = useRef(() => undefined as void);
  useLayoutEffect(() => {
    const el = end.current;
    const from = start?.current ?? null;
    let at: Seen = 'unknown';
    const say = (next: Seen) => { at = next; setSays((was) => (was.id === id && was.at === next ? was : { id, at: next })); };
    say('unknown');
    check.current = () => undefined;
    if (!id || !el) return undefined;
    // A beginning that was promised and isn't there is one he hasn't seen.
    if (typeof IntersectionObserver === 'undefined' || (start && !from)) { say('below'); return undefined; }
    const last = new Mark(el, () => endIsFree(el, from));
    const first = from ? new Mark(from, () => startIsFree(from, el)) : null;
    const marks = first ? [last, first] : [last];
    const anew = () => { for (const m of marks) m.anew(true); if (at === 'seen') say('unknown'); };
    let shape = shapeOf(el, from);
    const look = () => {
      const now = shapeOf(el, from);
      if (changed(shape, now)) { anew(); shape = now; } else if (now.box > shape.box) shape = { ...shape, box: now.box };
      if (at === 'seen') return;
      // A page that nobody sees shows nothing: back again, both must stand there for as long as ever. What he has had before him stays.
      if (document.visibilityState === 'hidden') { for (const m of marks) m.anew(false); return; }
      const down = last.look(), up = first?.look() ?? 'had';
      if (down === 'had' && up === 'had') say('seen');
      else if (down === 'out') say('below');
      // Not said while one of them is only waiting: what fits would flash "It goes on below".
      else if (down === 'had' && up === 'out') say('above');
    };
    const observers = marks.map((m) => { const o = new IntersectionObserver((found) => { m.near = !!found[found.length - 1]?.isIntersecting; look(); }); o.observe(m.el); return o; });
    // Also there and back again between two looks.
    const scrolled = (e: Event) => { if (e.target instanceof Node && e.target.contains(el)) for (const m of marks) m.anew(false); };
    document.addEventListener('scroll', scrolled, { capture: true, passive: true });
    // Other words under the same question (a card that is updated, a streamed text), however long they are: read by nobody yet.
    let words = wordsOf(el, from);
    const read = () => {
      const now = wordsOf(el, from);
      if (now !== words) { words = now; anew(); }
      look();
    };
    check.current = read;
    const written = typeof MutationObserver === 'undefined' ? null : new MutationObserver(read);
    const box = holder(el, from);
    if (box) written?.observe(box, { subtree: true, childList: true, characterData: true });
    const timer = window.setInterval(look, LOOK);
    window.addEventListener('resize', look);
    document.addEventListener('visibilitychange', look); // also gone and back between two looks
    window.visualViewport?.addEventListener('resize', look);
    return () => {
      for (const o of observers) o.disconnect();
      for (const m of marks) m.stop();
      written?.disconnect(); window.clearInterval(timer); document.removeEventListener('scroll', scrolled, true);
      window.removeEventListener('resize', look); document.removeEventListener('visibilitychange', look); window.visualViewport?.removeEventListener('resize', look);
    };
  }, [id, end, moved, start]);
  // Whatever is drawn anew may be longer: looked at before he sees it.
  useLayoutEffect(() => check.current());
  useEffect(() => takeRoomBack, [id]);
  return says.id === id && id ? says.at : 'unknown';
}
