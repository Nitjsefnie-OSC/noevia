// The dust's colours in the theme that is on, and how bright a grain may be where words stand: never so bright that the quietest text on the page falls below 4.5:1.
import { contrast, luminance, normalizeColor, parseHex, toHex } from '../shell/theme';

/** Steps of brightness, and of tint. A grain is always drawn at the step below what it asked for. */
export const STEPS = 64;
export const TINTS = 3;
type Rgb = [number, number, number];
export interface Colors { day: boolean; /** `paint[step * TINTS + tint]` */ paint: string[]; /** The brightest step under words. */ underWords: number; key: string }

const PALE = 4.6; // a little over 4.5, for what the browser rounds
export function dustColors(bg: string, text: string, quiet: string, accent: string): Colors | null {
  const [b, t, a] = [parseHex(bg), parseHex(text), parseHex(accent)];
  if (!b || !t || !a || !parseHex(quiet)) return null;
  const day = luminance(bg) > 0.4;
  const top = Math.max(...a, 1);
  const paint: string[] = [];
  let underWords = 0, still = true;
  for (let step = 0; step < STEPS; step += 1) {
    const v = step / STEPS;
    let readable = true;
    for (let tint = 0; tint < TINTS; tint += 1) {
      const w = (tint / (TINTS - 1)) * 0.35;
      // By night light with a breath of the theme's colour, by day ink with the same.
      const full = [0, 1, 2].map((i) => (day ? t[i]! + (a[i]! - t[i]!) * w * 0.5 : 255 * (1 - w * (1 - a[i]! / top)))) as Rgb;
      const hex = toHex([0, 1, 2].map((i) => b[i]! + (full[i]! - b[i]!) * v) as Rgb)!;
      paint.push(hex);
      readable &&= contrast(quiet, hex) >= PALE;
    }
    still &&= readable && v <= 0.16;
    if (still) underWords = step;
  }
  return { day, paint, underWords, key: [bg, text, quiet, accent].join() };
}

/** The theme on the page now, mods and the person's own colours included. */
export function readDustColors(): Colors | null {
  const cs = getComputedStyle(document.documentElement);
  const read = (name: string) => normalizeColor(cs.getPropertyValue(name).trim(), (n) => cs.getPropertyValue(n)) ?? '';
  return dustColors(read('--bg'), read('--text'), read('--text-subtle'), read('--accent'));
}
