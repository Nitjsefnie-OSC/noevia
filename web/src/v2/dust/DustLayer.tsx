// The drawing layer behind the page: one canvas, last in the page's column and under everything in it. It takes no touch and says nothing to a screen reader. It reads
// where things stand on the page (a few rectangles), never what stands in them.
import { useEffect, useRef, useState } from 'react';
import { usePrefersReducedMotion } from '../lib/motion';
import { readDustColors, type Colors } from './dust-colors';
import { createDust, type Dust, type DustInput } from './dust-engine';
import { useDustFacts } from './dust-facts';
import type { Page } from './dust-world';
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

const WORDS = '.thread, .chat-home .suggest, .chat-home .greet';
const BOX = '.dock, .home-box';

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
      const top = box ? box.getBoundingClientRect().top - all.top : all.height;
      foot = now === size ? Math.max(foot, top) : top;
      size = now;
      const at = words.map((e) => e.getBoundingClientRect());
      const whole = (v: number) => Math.round(Math.min(all.height, Math.max(0, v)));
      return {
        width: Math.round(all.width), height: Math.round(all.height), top: whole(bar ? bar.bottom - all.top : 0), foot: whole(foot),
        left: Math.round(Math.min(all.width, ...at.map((r) => r.left - all.left))) - 8, right: Math.round(Math.max(0, ...at.map((r) => r.right - all.left))) + 8,
        end: whole(Math.max(0, ...at.map((r) => r.bottom - all.top))),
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
    // Scrolling moves the end of the words. It doesn't bubble, so it is heard on the way down.
    main.addEventListener('scroll', again, { capture: true, passive: true });
    const theme = new MutationObserver(() => { const next = readDustColors(); if (next?.key === colors?.key) return; colors = next; again(); });
    theme.observe(document.documentElement, { attributes: true, attributeFilter: ['data-theme', 'data-preset', 'data-custom', 'data-oled', 'style'] });
    return () => { look.current = null; dust.stop(); sizes?.disconnect(); theme.disconnect(); main.removeEventListener('scroll', again, { capture: true }); };
  }, []);
  useEffect(() => { known.current = { here, ...facts, still }; look.current?.(); }, [here, facts, still]);

  return <canvas ref={canvas} className="dust print:hidden" data-on={on ? '' : undefined} aria-hidden="true" />;
}
