// The shapes the dust settles into (drawings: hub design/glow-2026-12-24, round 3). Pure: numbers in, grains out. The same grains always, so nothing flickers between
// two pictures. In Chat they are a small planet lit from one side, its moon, a piece of the moon's path and a little loose dust; each message lets it rise a little.

const TAU = Math.PI * 2;
export const mix = (a: number, b: number, t: number) => a + (b - a) * t;
export const clamp = (x: number, low = 0, high = 1) => Math.min(high, Math.max(low, x));

/** The page the dust lies behind, in points from the top left corner of the canvas. */
export interface Page {
  width: number; height: number;
  /** Where the bar at the top ends, and where the box for the next message begins and ends. */
  top: number; foot: number; floor: number;
  /** Where lines of words and small signs stand: left, top, right, bottom. */
  words: readonly Box[];
}
export type Box = readonly [left: number, top: number, right: number, bottom: number];

const CELL = 6, PAD = 9, SOFT = 26;
/** How much words claim each place on the page: 1 on and close around them, falling to 0 a little further off. */
export function claimed(page: Page): (x: number, y: number) => number {
  const across = Math.ceil(page.width / CELL) + 1, down = Math.ceil(page.height / CELL) + 1, much = new Float32Array(across * down);
  for (const [l, t, r, b] of page.words) {
    const x0 = Math.max(0, Math.floor((l - PAD - SOFT) / CELL)), x1 = Math.min(across - 1, Math.ceil((r + PAD + SOFT) / CELL));
    const y0 = Math.max(0, Math.floor((t - PAD - SOFT) / CELL)), y1 = Math.min(down - 1, Math.ceil((b + PAD + SOFT) / CELL));
    for (let j = y0; j <= y1; j += 1) for (let i = x0; i <= x1; i += 1) {
      const x = (i + 0.5) * CELL, y = (j + 0.5) * CELL;
      const off = Math.hypot(Math.max(l - PAD - x, 0, x - r - PAD), Math.max(t - PAD - y, 0, y - b - PAD));
      const v = 1 - off / SOFT;
      if (v > much[j * across + i]!) much[j * across + i] = v;
    }
  }
  return (x, y) => much[Math.floor(y / CELL) * across + Math.floor(x / CELL)] ?? 0;
}

const PLANET = 0, MOON = 1, PATH = 2, LOOSE = 3;
const MOST = { planet: 3300, moon: 260, path: 280, loose: 190 };
const COUNT = MOST.planet + MOST.moon + MOST.path + MOST.loose;
export interface Grains {
  n: number; kind: Uint8Array;
  /** Where in its shape, how bright, how large, how tinted; when it sets out, how long it travels, and the two halves of its detour. */
  a: Float32Array; b: Float32Array; light: Float32Array; size: Float32Array; warm: Float32Array; delay: Float32Array; time: Float32Array; dx: Float32Array; dy: Float32Array;
}

function random(seed: number) {
  let s = seed | 0;
  return () => { s = (s + 0x6d2b79f5) | 0; let t = Math.imul(s ^ (s >>> 15), 1 | s); t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t; return ((t ^ (t >>> 14)) >>> 0) / 4294967296; };
}
type Dot = [x: number, y: number, light: number];

/** Dots on a ball lit from one side, spaced as an engraver would: of a few tries the one farthest from its neighbours, closer together where it is lighter. The first
 *  few hundred are spaced as evenly as all of them, so a smaller ball simply takes fewer. */
function ball(n: number, rnd: () => number, lx: number, ly: number, lz: number, power: number): Dot[] {
  const CELLS = 17, cell = 2 / CELLS, most = cell * cell;
  const near: Dot[][] = Array.from({ length: CELLS * CELLS }, () => []);
  const at = (v: number) => Math.min(CELLS - 1, Math.floor((v + 1) / cell));
  const one = (): Dot => {
    for (;;) {
      const x = rnd() * 2 - 1, y = rnd() * 2 - 1, r = x * x + y * y;
      if (r > 1) continue;
      const l = x * lx + y * ly + Math.sqrt(1 - r) * lz;
      if (l > 0 && rnd() < l ** power) return [x, y, l];
    }
  };
  const out: Dot[] = [];
  for (let i = 0; i < n; i += 1) {
    let best: Dot = [0, 0, 0], most0 = -1;
    for (let k = 0; k < 7; k += 1) {
      const p = one(), cx = at(p[0]), cy = at(p[1]);
      let d = most;
      for (let y = Math.max(0, cy - 1); y <= Math.min(CELLS - 1, cy + 1); y += 1) for (let x = Math.max(0, cx - 1); x <= Math.min(CELLS - 1, cx + 1); x += 1) for (const q of near[y * CELLS + x]!) d = Math.min(d, (p[0] - q[0]) ** 2 + (p[1] - q[1]) ** 2);
      d *= 0.12 + p[2];
      if (d > most0) { most0 = d; best = p; }
    }
    out.push(best);
    near[at(best[1]) * CELLS + at(best[0])]!.push(best);
  }
  return out;
}

const made: { night?: Grains; day?: Grains } = {};
/** By day the dust is ink: the shaded side is drawn, not the lit one. */
export function grains(day: boolean): Grains {
  const known = day ? made.day : made.night;
  if (known) return known;
  const rnd = random(24), f = () => new Float32Array(COUNT);
  const g: Grains = { n: COUNT, kind: new Uint8Array(COUNT), a: f(), b: f(), light: f(), size: f(), warm: f(), delay: f(), time: f(), dx: f(), dy: f() };
  const normal = () => Math.sqrt(-2 * Math.log(1 - rnd())) * Math.cos(TAU * rnd());
  const planet = day ? ball(MOST.planet, rnd, 0.8, 0.52, 0.1, 1.2) : ball(MOST.planet, rnd, -0.8, -0.52, -0.18, 1.1);
  const moon = day ? ball(MOST.moon, rnd, 0.8, 0.52, 0.3, 0.6) : ball(MOST.moon, rnd, -0.8, -0.52, 0.3, 0.6);
  let i = 0;
  const add = (kind: number, a: number, b: number, light: number, size: number, warm: number) => {
    g.kind[i] = kind; g.a[i] = a; g.b[i] = b; g.light[i] = light; g.size[i] = size; g.warm[i] = warm;
    g.delay[i] = rnd() * 0.75; g.time[i] = 0.95 + rnd() * 1.25; g.dx[i] = rnd() - 0.5; g.dy[i] = rnd() - 0.5;
    i += 1;
  };
  for (const p of planet) add(PLANET, p[0], p[1], day ? 0.55 + 0.3 * p[2] : 0.34 + 0.5 * p[2], 0.5 + 0.5 * rnd(), rnd() * 0.35);
  for (const p of moon) add(MOON, p[0], p[1], day ? 0.6 + 0.2 * p[2] : 0.42 + 0.2 * p[2], 0.6, rnd() * 0.35);
  for (let k = 0; k < MOST.path; k += 1) add(PATH, rnd() * TAU, 1 + normal() * 0.012, 0.12 + 0.2 * rnd(), 0.7, 0.1);
  for (let k = 0; k < MOST.loose; k += 1) add(LOOSE, rnd(), rnd(), 0.1 + 0.14 * rnd(), 0.7, 0.1);
  made[day ? 'day' : 'night'] = g;
  return g;
}

/** How far the planet has risen, 0 to 1: a good step with the first messages, hardly any after a dozen. */
export const riseOf = (messages: number) => 1 - Math.exp(-0.35 * messages);

export interface Sky { page: Page; rise: number; r: number; x: number; y: number; dots: number }
export function sky(page: Page, rise: number): Sky {
  const wide = clamp((page.width - 393) / 607);
  const r = Math.min(mix(74, 131, wide), Math.max(0, page.foot - page.top) * 0.21);
  // On a phone it stands under the talk and moves to the middle; on a computer it stays at the right of it.
  return { page, rise, r, x: page.width * mix(mix(0.763, 0.545, rise), 0.73, wide), y: page.foot + r * (0.14 - 1.99 * rise), dots: Math.min(MOST.planet, Math.round(1440 * (r / 74) ** 1.7)) };
}

const COS = Math.cos(-0.34), SIN = Math.sin(-0.34);
/** Where the moon is on its way. Always beside the planet, never before it: a small ball in a large one is an eye. */
const moonAt = (rise: number) => 5.45 + rise * 0.8;
/** Where grain `i` lies in Chat, and how bright: written to `out` as x, y, light. */
export function chatPlace(g: Grains, i: number, s: Sky, out: Float32Array): void {
  const { r, x: cx, y: cy, page } = s, a = g.a[i]!, b = g.b[i]!, light = g.light[i]!, kind = g.kind[i]!;
  if (kind === PLANET) { out[0] = cx + a * r; out[1] = cy + b * r; out[2] = i < s.dots ? light : 0; return; }
  if (kind === LOOSE) {
    const w = page.width, h = page.foot - page.top, x = (a * w + s.rise * 150 * (0.05 + 0.12 * b)) % w, y = (((b * h - s.rise * 150 * (0.04 + 0.1 * a)) % h) + h) % h;
    out[0] = x; out[1] = page.top + y; out[2] = light; return;
  }
  const near = moonAt(s.rise), turn = kind === PATH ? a : near, k = kind === PATH ? b : 1;
  const ex = Math.cos(turn) * r * 1.784 * k, ey = Math.sin(turn) * r * 0.405 * k;
  const x = ex * COS - ey * SIN, y = ex * SIN + ey * COS, behind = Math.sin(turn) < 0 && Math.hypot(x, y) < r;
  if (kind === MOON) { out[0] = cx + x + a * r * 0.101; out[1] = cy + y + b * r * 0.101; out[2] = light; return; }
  out[0] = cx + x; out[1] = cy + y; out[2] = behind ? 0 : light * (0.35 + 0.65 * Math.max(0, Math.cos(turn - near)));
}
