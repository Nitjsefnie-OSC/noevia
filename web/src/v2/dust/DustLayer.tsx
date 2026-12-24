// The drawing layer behind the page: one canvas, last in the page's column and under everything in it. It takes no touch and says nothing to a screen reader. It reads
// where things stand on the page (a few rectangles), never what stands in them.
import { useEffect, useRef, useState } from 'react';
import { usePrefersReducedMotion } from '../lib/motion';
import { readDustColors, type Colors } from './dust-colors';
import { createDust, type Dust, type DustInput } from './dust-engine';
import { useDustFacts } from './dust-facts';
import type { Box, Page } from './dust-world';
import './dust.css';

const LOW = 0.2;
interface Battery extends EventTarget { charging: boolean; level: number }
/** A battery that runs low, where the browser tells (an iPhone's doesn't, and neither says so when it saves power). */
function useLowBattery(): boolean {
  const [low, setLow] = useState(false);
  useEffect(() => {
    let battery: Battery | null = null, over = false;
    const read = () => { if (battery) setLow(!battery.charging && battery.level <= LOW); };
    const ask = (navigator as { getBattery?: () => Promise<Battery> }).getBattery;
    void ask?.call(navigator).then((b) => { if (over) return; battery = b; for (const e of ['chargingchange', 'levelchange']) b.addEventListener(e, read); read(); }, () => {});
    return () => { over = true; for (const e of ['chargingchange', 'levelchange']) battery?.removeEventListener(e, read); };
  }, []);
  return low;
}

/** Where the lines of what stands in `root` are, and its small signs: rectangles only. That there is a text is asked of the page, never what it says. */
function linesIn(root: Element, add: (r: DOMRect) => void) {
  const range = document.createRange();
  for (const el of [root, ...root.querySelectorAll(':not(svg *)')]) {
    if (el.matches('svg, img, video, input, textarea')) { add(el.getBoundingClientRect()); continue; }
    for (const node of el.childNodes) {
      if (node.nodeType !== Node.TEXT_NODE) continue;
      range.selectNode(node);
      for (const r of range.getClientRects()) add(r);
    }
  }
}

const WORDS = '.thread, .dock, .chat-home .suggest, .chat-home .greet';
const BOX = ':is(.dock, .home-box) .composer';

export function DustLayer({ here, moving }: { here: boolean; moving: boolean }) {
  const canvas = useRef<HTMLCanvasElement>(null);
  const facts = useDustFacts();
  const reduced = usePrefersReducedMotion();
  const low = useLowBattery();
  const [on, setOn] = useState(false);
  const still = !moving || reduced || low;
  const known = useRef({ here, ...facts, still });
  const look = useRef<(() => void) | null>(null);

  useEffect(() => {
    const el = canvas.current, main = el?.parentElement;
    if (!el || !main) return undefined;
    const dust: Dust | null = createDust(el, setOn);
    if (!dust) return undefined;
    let colors: Colors | null = readDustColors();
    let told = '';
    let foot = 0, size = '';
    let watched: Element[] = [];
    let left: Page | null = null;
    const again = () => look.current?.();
    const sizes = typeof ResizeObserver === 'undefined' ? null : new ResizeObserver(again);
    const page = (): Page => {
      const all = main.getBoundingClientRect(), k = known.current;
      const bar = main.querySelector('.top')?.getBoundingClientRect(), box = main.querySelector(BOX), words = k.here ? [...main.querySelectorAll(WORDS)] : [];
      const next = [main, box, ...words].filter((e): e is Element => !!e);
      if (next.length !== watched.length || next.some((e, i) => e !== watched[i])) { sizes?.disconnect(); for (const e of next) sizes?.observe(e); watched = next; }
      // The box grows with a long draft; the planet stays where it was.
      const now = `${all.width}x${all.height}`;
      const at = box?.getBoundingClientRect(), top = at ? at.top - all.top : all.height;
      foot = now === size ? Math.max(foot, top) : top;
      size = now;
      const lines: Box[] = [];
      const add = (r: DOMRect) => { if (r.width > 1 && r.height > 1 && r.bottom > all.top && r.top < all.bottom) lines.push([Math.round(r.left - all.left), Math.round(r.top - all.top), Math.round(r.right - all.left), Math.round(r.bottom - all.top)]); };
      // Of a long chat only the messages in sight, from the newest up.
      for (const e of words) for (let i = e.children.length - 1; i >= 0; i -= 1) {
        const part = e.children[i]!, r = part.getBoundingClientRect();
        if (r.bottom < all.top) break;
        if (r.top < all.bottom) linesIn(part, add);
      }
      const whole = (v: number) => Math.round(Math.min(all.height, Math.max(0, v)));
      return {
        width: Math.round(all.width), height: Math.round(all.height), top: whole(bar ? bar.bottom - all.top : 0), foot: whole(foot), floor: whole(at ? at.bottom - all.top : all.height),
        words: lines,
      };
    };
    look.current = () => {
      if (!colors) return;
      const k = known.current, now = page();
      if (!now.width || !now.height) return;
      // While it leaves it stays where it was: the next page's bar and box have nothing to do with it.
      const seen = k.here || !left ? now : { ...left, width: now.width, height: now.height };
      if (k.here) left = now;
      const next: DustInput = { ...k, page: seen, colors };
      const said = JSON.stringify([k, seen, colors.key]);
      if (said === told) return;
      told = said;
      dust.set(next);
    };
    look.current();
    // Scrolling moves the words. It doesn't bubble, so it is heard on the way down.
    main.addEventListener('scroll', again, { capture: true, passive: true });
    const theme = new MutationObserver(() => { const next = readDustColors(); if (next?.key === colors?.key) return; colors = next; again(); });
    theme.observe(document.documentElement, { attributes: true, attributeFilter: ['data-theme', 'data-preset', 'data-custom', 'data-oled', 'style'] });
    return () => { look.current = null; dust.stop(); sizes?.disconnect(); theme.disconnect(); main.removeEventListener('scroll', again, { capture: true }); };
  }, []);
  useEffect(() => { known.current = { here, ...facts, still }; look.current?.(); }, [here, facts, still]);

  return <canvas ref={canvas} className="dust print:hidden" data-on={on ? '' : undefined} aria-hidden="true" />;
}
