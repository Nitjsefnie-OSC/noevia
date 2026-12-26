import { useCallback, useEffect, useLayoutEffect, useRef, useState, type RefObject } from 'react';
import { follow, readMove, restsOpen, speedAt, spring, SYSTEM_EDGE } from '../lib/phone-menu-model';
import { prefersReducedMotion } from '../lib/motion';

const EDITABLE = 'input, textarea, select, [contenteditable=""], [contenteditable="true"]';
/** Things that have their own use for a finger moving sideways. */
const OWN_SWIPE = 'input[type="range"], [role="slider"], [role="separator"], [role="scrollbar"], [draggable="true"], canvas, iframe, video, audio, [data-own-swipe]';

/** What Tab stops at inside the menu, in order. */
const stops = (el: Element): HTMLElement[] =>
  [...el.querySelectorAll<HTMLElement>('a[href], button, input, select, textarea, [tabindex]')].filter((s) => s.tabIndex >= 0 && !s.matches(':disabled') && s.getClientRects().length > 0);

/** Whether a touch on `from` belongs to something under the finger: a slider, a field being typed in, or anything that scrolls sideways (a wide table, code, a chart). */
export function ownsSideways(from: Element | null, until: Element): boolean {
  if (!from || from.closest(OWN_SWIPE)) return true;
  if (document.activeElement && document.activeElement !== document.body && document.activeElement.contains(from) && document.activeElement.matches(EDITABLE)) return true;
  for (let el: Element | null = from; el && el !== until; el = el.parentElement) {
    const style = getComputedStyle(el);
    if (/auto|scroll/.test(style.overflowX) && el.scrollWidth > el.clientWidth + 1) return true;
    if (style.touchAction && style.touchAction !== 'auto' && style.touchAction !== 'manipulation') return true;
  }
  return false;
}
const selecting = (): boolean => { const s = window.getSelection(); return !!s && !s.isCollapsed && !!s.toString(); };

export interface PhoneMenuState {
  open: boolean;
  /** From the first touch on: the menu's lists are not drawn before anyone can want them. */
  mounted: boolean;
  show: (open: boolean) => void;
  shell: RefObject<HTMLDivElement | null>;
  page: RefObject<HTMLDivElement | null>;
  panel: RefObject<HTMLDivElement | null>;
  shade: RefObject<HTMLDivElement | null>;
}

/**
 * The phone's menu under the page. The page (its bar and the tabs with it) follows the finger and springs to where it was going; a touch during that catches it.
 * Only transform and opacity change, written straight to the three elements, so the page is not drawn again for each step.
 */
export function usePhoneMenu(enabled: boolean): PhoneMenuState {
  const shell = useRef<HTMLDivElement>(null);
  const page = useRef<HTMLDivElement>(null);
  const panel = useRef<HTMLDivElement>(null);
  const shade = useRef<HTMLDivElement>(null);
  const [open, setOpen] = useState(false);
  const [mounted, setMounted] = useState(false);
  const at = useRef({ p: 0, v: 0, to: 0 as 0 | 1, frame: 0 });
  const back = useRef<HTMLElement | null>(null);

  const place = useCallback((p: number) => {
    at.current.p = p;
    const side = page.current && getComputedStyle(page.current).direction === 'rtl' ? -1 : 1;
    shell.current?.toggleAttribute('data-menu-out', p > 0);
    if (page.current) page.current.style.transform = p > 0 ? `translateX(${side * p * (panel.current?.offsetWidth ?? 0)}px)` : '';
    if (panel.current) {
      panel.current.style.transform = p > 0 && p < 1 ? `translateX(${side * (p - 1) * 56}px)` : '';
      panel.current.style.opacity = p > 0 && p < 1 ? String(0.25 + p * 0.75) : '';
    }
    if (shade.current) shade.current.style.opacity = p > 0 ? String(Math.min(1, p)) : '';
  }, []);

  const go = useCallback((to: 0 | 1, speed = 0) => {
    const now = at.current;
    cancelAnimationFrame(now.frame);
    now.to = to;
    now.v = speed;
    if (to) setMounted(true);
    // In view before the focus moves into it (the effect below): something hidden cannot take the focus.
    if (to) shell.current?.setAttribute('data-menu-out', '');
    setOpen(to === 1);
    if (prefersReducedMotion() || (to === now.p && !speed)) { place(to); return; }
    let last = 0;
    const step = (t: number) => {
      const next = spring(now.p, now.v, to, last ? (t - last) / 1000 : 1 / 60);
      last = t;
      now.v = next.v;
      place(next.p);
      if (!next.done) now.frame = requestAnimationFrame(step);
    };
    now.frame = requestAnimationFrame(step);
  }, [place]);
  const show = useCallback((next: boolean) => { if (!next || enabled) go(next ? 1 : 0); }, [enabled, go]);

  // A page without a menu (Settings) or a wider screen: nothing stays half way out.
  useLayoutEffect(() => {
    if (enabled) return;
    cancelAnimationFrame(at.current.frame);
    at.current.to = 0;
    place(0);
    setOpen(false);
  }, [enabled, place]);
  useEffect(() => { const now = at.current; return () => cancelAnimationFrame(now.frame); }, []);

  // The focus goes in with the menu, and back to where it was; after a choice, to the menu's button on the new page, or to its tab.
  const wasOpen = useRef(false);
  useLayoutEffect(() => {
    if (open === wasOpen.current) return;
    wasOpen.current = open;
    if (open) {
      back.current = document.activeElement instanceof HTMLElement && document.activeElement !== document.body ? document.activeElement : null;
      panel.current?.focus({ preventScroll: true });
      return;
    }
    const held = document.activeElement;
    if (held && held !== document.body && !panel.current?.contains(held)) return;
    // Not into a field: that would bring the keyboard up again.
    const before = back.current?.isConnected && !back.current.matches(EDITABLE) ? back.current : null;
    (before ?? shell.current?.querySelector<HTMLElement>('main [data-menu-button]') ?? shell.current?.querySelector<HTMLElement>('[data-phone-tabs] [aria-current]'))?.focus({ preventScroll: true });
  }, [open]);

  // Escape, from inside the menu itself: a list or a question opened from it closes first, and a field in it keeps the key.
  useEffect(() => {
    const el = panel.current;
    if (!open || !el) return undefined;
    const key = (e: KeyboardEvent) => {
      if (e.key !== 'Escape' || e.defaultPrevented || e.isComposing || (e.target instanceof Element && e.target.matches(EDITABLE))) return;
      e.preventDefault();
      go(0);
    };
    // Tab goes round inside the menu. Out of it, Escape would no longer reach the menu.
    const round = (e: KeyboardEvent) => {
      if (e.key !== 'Tab' || e.defaultPrevented || e.altKey || e.ctrlKey || e.metaKey) return;
      const all = stops(el);
      const first = all[0];
      const last = all.at(-1);
      const to = e.shiftKey ? (e.target === el || e.target === first ? last : null) : (e.target === last ? first : null);
      if (!to) return;
      e.preventDefault();
      to.focus();
    };
    el.addEventListener('keydown', key);
    el.addEventListener('keydown', round);
    return () => { el.removeEventListener('keydown', key); el.removeEventListener('keydown', round); };
  }, [open, go]);

  useEffect(() => {
    const root = shell.current;
    if (!enabled || !root) return undefined;
    let drag: { id: number; x: number; y: number; from: number; side: number; on: boolean; points: { t: number; x: number }[]; target: EventTarget | null } | null = null;

    const move = (e: TouchEvent) => {
      const t = drag && [...e.touches].find((q) => q.identifier === drag!.id);
      if (!drag || !t) return;
      if (e.touches.length > 1) { const on = drag.on; release(); if (on) go(at.current.to); return; }
      if (!drag.on) {
        const kind = readMove((t.clientX - drag.x) * drag.side, t.clientY - drag.y, at.current.p);
        if (kind === 'wait') return;
        // Already scrolling, already used by something under the finger, or text being selected.
        if (kind === 'other' || !e.cancelable || e.defaultPrevented || selecting()) { release(); return; }
        cancelAnimationFrame(at.current.frame);
        drag.on = true;
        drag.x = t.clientX;
        drag.from = at.current.p;
      }
      e.preventDefault();
      drag.points.push({ t: e.timeStamp, x: t.clientX * drag.side });
      if (drag.points.length > 30) drag.points.shift();
      place(follow(drag.from + ((t.clientX - drag.x) * drag.side) / Math.max(1, panel.current?.offsetWidth ?? 1)));
    };
    const end = (e: TouchEvent) => {
      const was = drag;
      release();
      if (!was?.on) return;
      const width = Math.max(1, panel.current?.offsetWidth ?? 1);
      const speed = e.type === 'touchcancel' ? 0 : speedAt(was.points, e.timeStamp);
      go(restsOpen(at.current.p, speed, width) ? 1 : 0, speed / width);
    };
    // A page that redraws (a reply being written) can drop the element under the finger; its touches then no longer pass through the shell.
    const lostMove = (e: Event) => { if (!(drag?.target as Node | null)?.isConnected) move(e as TouchEvent); };
    const lostEnd = (e: Event) => { if (!(drag?.target as Node | null)?.isConnected) end(e as TouchEvent); };
    const release = () => {
      drag?.target?.removeEventListener('touchmove', lostMove);
      drag?.target?.removeEventListener('touchend', lostEnd);
      drag?.target?.removeEventListener('touchcancel', lostEnd);
      drag = null;
    };
    const start = (e: TouchEvent) => {
      if (drag) return;
      const t = e.touches[0];
      if (e.touches.length !== 1 || !(e.target instanceof Element)) return;
      if (t.clientX < SYSTEM_EDGE || t.clientX > window.innerWidth - SYSTEM_EDGE) return;
      if (selecting() || ownsSideways(e.target, root)) return;
      setMounted(true);
      drag = { id: t.identifier, x: t.clientX, y: t.clientY, from: 0, side: getComputedStyle(root).direction === 'rtl' ? -1 : 1, on: false, points: [{ t: e.timeStamp, x: t.clientX }], target: e.target };
      drag.points[0].x *= drag.side;
      e.target.addEventListener('touchmove', lostMove, { passive: false });
      e.target.addEventListener('touchend', lostEnd);
      e.target.addEventListener('touchcancel', lostEnd);
    };
    root.addEventListener('touchstart', start, { passive: true });
    // Not passive: a swipe that is ours must not scroll the page as well.
    root.addEventListener('touchmove', move, { passive: false });
    root.addEventListener('touchend', end);
    root.addEventListener('touchcancel', end);
    return () => {
      release();
      root.removeEventListener('touchstart', start);
      root.removeEventListener('touchmove', move);
      root.removeEventListener('touchend', end);
      root.removeEventListener('touchcancel', end);
    };
  }, [enabled, go, place]);

  // A new width (the phone turned, larger text) moves a page that is resting beside the open menu.
  useEffect(() => {
    if (!open || !panel.current || typeof ResizeObserver === 'undefined') return undefined;
    const ro = new ResizeObserver(() => { if (at.current.p === 1) place(1); });
    ro.observe(panel.current);
    return () => ro.disconnect();
  }, [open, place]);

  return { open, mounted, show, shell, page, panel, shade };
}
