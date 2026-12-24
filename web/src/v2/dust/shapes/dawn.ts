// The shape on Novie's page: the edge of the planet from close by, and her light behind it. Pure: her state and the hour in, grains out. It shows only what the app
// knows. Awake, the light stands where she is in her day; asleep a trace is left where it went down; not known (or locked), the edge is grey and there is no light at all.
import { clamp, mix, type Grains, type Page } from '../dust-world';
import { handful, numbers } from './dots';

export type DawnState = 'awake' | 'answering' | 'asleep' | 'unknown';

const UP = 5, HOURS = 23; // from 5 in the morning to 4 at night, New York time
let clock: Intl.DateTimeFormat | null = null;
/** The hour where she lives, 0 to 24 with its minutes, summer time included. */
export function dawnHour(ms: number): number {
  clock ??= new Intl.DateTimeFormat('en-US', { timeZone: 'America/New_York', hourCycle: 'h23', hour: 'numeric', minute: 'numeric' });
  const part = Object.fromEntries(clock.formatToParts(ms).map((p) => [p.type, Number(p.value)]));
  return part.hour! + part.minute! / 60;
}

export interface Dawn {
  /** Where the light stands on the edge: -1 at its left end, 1 at its right. */
  at: number;
  /** How strong it is, 0 to 1. At 0 there is none, and `at` means nothing. */
  light: number;
  /** Whether it breathes. Only then does anything here move by itself. */
  breathes: boolean;
}
const NONE: Dawn = { at: 0, light: 0, breathes: false };
const FAR = 0.7;
export function dawnOf(state: DawnState, hour: number): Dawn {
  // Asleep the hour has no say: her light went down at the end of her day.
  if (state === 'asleep') return { at: FAR, light: 0.24, breathes: false };
  if ((state !== 'awake' && state !== 'answering') || !Number.isFinite(hour)) return NONE;
  // Up later than usual, it waits at the end.
  const gone = clamp(((((hour - UP) % 24) + 24) % 24) / HOURS);
  return { at: mix(-FAR, FAR, gone), light: state === 'answering' ? 0.86 : 0.84, breathes: state === 'answering' };
}
/** Slow, and never quite the same twice: -1 to 1 after so many seconds. 0 at the start, so it begins without a jump. */
export const breath = (seconds: number) => 0.6 * Math.sin(seconds * 1.3) + 0.4 * Math.sin(seconds * 2.17);

const EDGE = 0, RIM = 1, GLOW = 2;
const MOST = { edge: 1100, rim: 800, glow: 2100 };
let made: Grains | null = null;
/** The same dots by night and by day. The edge has no tint. Her light asks for more than Chat ever does (0.35), and gets the most the colours have. */
export function dawnGrains(): Grains {
  if (made) return made;
  const rnd = numbers(26), { g, add } = handful(MOST.edge + MOST.rim + MOST.glow, rnd);
  const high = () => -Math.log(1 - rnd.next());
  for (let k = 0; k < MOST.edge; k += 1) add(EDGE, rnd.next() * 2 - 1, high() * 0.7, 0.17 + 0.08 * rnd.next(), 0.6, 0);
  for (let k = 0; k < MOST.rim; k += 1) add(RIM, rnd.next() * 2 - 1, high() * 0.7, 0.8, 0.6, 0.9);
  for (let k = 0; k < MOST.glow; k += 1) add(GLOW, rnd.bell(), high(), 0.95, 0.5 + 0.5 * rnd.next(), 0.9);
  made = g;
  return g;
}

export interface DawnSky {
  page: Page; /** For the grains' way here, as in Chat. */ r: number;
  /** The top of the edge, half its width, and the radius of the planet it belongs to. */
  x: number; y: number; half: number; planet: number;
  /** Where the light is, how wide it spreads, how high it reaches, how strong it is. */
  sun: number; spread: number; high: number; light: number; share: number;
}
/** `at` and `light` as `dawnOf` gives them, or on their way there; `breathing` from `breath`, 0 while nothing breathes. */
export function dawnSky(page: Page, at: number, light: number, breathing = 0): DawnSky {
  const wide = clamp((page.width - 393) / 607), half = page.width / 2, drop = mix(21, 45, wide), spread = mix(74, 165, wide);
  return {
    page, r: mix(74, 131, wide), x: half, y: page.top + mix(31, 38, wide), half, planet: (half * half + drop * drop) / (2 * drop),
    sun: half + at * half, spread, high: mix(5.5, 7, wide) * (1 + 0.12 * breathing), light: clamp(light * (1 + 0.14 * breathing)), share: mix(0.62, 1, wide),
  };
}
/** Where grain `i` lies, and how bright: written to `out` as x, y, light. */
export function dawnPlace(g: Grains, i: number, s: DawnSky, out: Float32Array): void {
  const kind = g.kind[i]!, a = g.a[i]!, b = g.b[i]!, x = kind === GLOW ? s.sun + a * s.spread : s.x + a * s.half, off = x - s.x, up = kind === GLOW ? b * s.high : b;
  out[0] = x; out[2] = 0;
  if (Math.abs(off) > s.half) { out[1] = s.y; return; }
  out[1] = s.y + s.planet - Math.sqrt(s.planet * s.planet - off * off) - up;
  if (kind === EDGE) { out[2] = g.light[i]!; return; }
  // On a small page fewer grains of light, so it is a haze and not a crust.
  if (kind === GLOW) { if (i < MOST.edge + MOST.rim + MOST.glow * s.share) out[2] = g.light[i]! * s.light * Math.exp(-b / 2.9); return; }
  const from = (x - s.sun) / (s.spread * 1.1);
  out[2] = g.light[i]! * s.light * Math.exp(-from * from);
}
