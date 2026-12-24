// Draws the dust, and stops. A frame is asked for only while something still moves or something on the page has changed; once it has settled there is no frame and no
// timer until the next change. At most 30 pictures a second.
import type { Colors } from './dust-colors';
import { STEPS, TINTS } from './dust-colors';
import { chatPlace, claimed, clamp, grains, mix, riseOf, sky, type Page } from './dust-world';

const EVERY_MS = 30; // so every second frame of a 60 Hz screen, every fourth of a 120 Hz one
const GATHERED = 2.95; // seconds until the last grain has arrived (dust-world.ts: delay + time)
const LEAVING = 3.5; // times faster than it came

/** A value on its way: a spring that never swings past, and goes on smoothly when its goal changes meanwhile. */
interface Way { now: number; speed: number; goal: number; pull: number }
function walk(w: Way, dt: number) {
  const d = w.now - w.goal, c = w.speed + w.pull * d, e = Math.exp(-w.pull * dt);
  w.now = w.goal + (d + c * dt) * e;
  w.speed = (w.speed - w.pull * c * dt) * e;
}
const arrived = (w: Way, near: number) => Math.abs(w.now - w.goal) < near && Math.abs(w.speed) < near * 3;
const arrive = (w: Way) => { w.now = w.goal; w.speed = 0; };

export interface DustInput {
  /** Whether the page he sees is one with a background. */
  here: boolean;
  messages: number; waiting: number;
  page: Page; colors: Colors;
  /** One still picture instead of a moving one. */
  still: boolean;
}
export interface Dust { set: (next: DustInput) => void; stop: () => void }

/** `shown` hears whether there is anything on the canvas. */
export function createDust(canvas: HTMLCanvasElement, shown: (on: boolean) => void): Dust | null {
  const pen = canvas.getContext('2d');
  if (!pen) return null;
  let input: DustInput | null = null;
  let frame = 0;
  let last = 0;
  let gathered = 0;
  let on = false;
  let words: { page: Page; at: (x: number, y: number) => number } | null = null;
  const rise: Way = { now: 0, speed: 0, goal: 0, pull: 4 / 3 };
  const calm: Way = { now: 1, speed: 0, goal: 1, pull: 7 };
  const spot = new Float32Array(3);
  let xs = new Float32Array(0), ys = xs, order = new Uint16Array(0), bucket = new Uint8Array(0);
  const starts = new Uint16Array(STEPS * TINTS + 1);

  const settle = () => { arrive(rise); arrive(calm); gathered = input?.here ? GATHERED : 0; };
  const moving = () => !!input && (!arrived(rise, 0.001) || !arrived(calm, 0.004) || gathered !== (input.here ? GATHERED : 0));
  const gone = () => !!input && !input.here && gathered === 0;
  const step = (dt: number) => {
    walk(rise, dt);
    walk(calm, dt);
    gathered = clamp(gathered + (input!.here ? dt : -dt * LEAVING), 0, GATHERED);
    if (arrived(rise, 0.001)) arrive(rise);
    if (arrived(calm, 0.004)) arrive(calm);
    if (gone()) settle();
  };

  const draw = () => {
    const { page, colors, here } = input!, ratio = Math.min(2, window.devicePixelRatio || 1);
    const [w, h] = [Math.round(page.width * ratio), Math.round(page.height * ratio)];
    if (canvas.width !== w || canvas.height !== h) { canvas.width = w; canvas.height = h; }
    pen.setTransform(ratio, 0, 0, ratio, 0, 0);
    pen.clearRect(0, 0, page.width, page.height);
    if ((gathered > 0) !== on) { on = gathered > 0; shown(on); }
    if (!on) return;
    if (words?.page !== page) words = { page, at: claimed(page) };
    const g = grains(colors.day), s = sky(page, rise.now), under = (colors.underWords + 0.5) / STEPS;
    if (xs.length !== g.n) { xs = new Float32Array(g.n); ys = new Float32Array(g.n); order = new Uint16Array(g.n); bucket = new Uint8Array(g.n); }
    starts.fill(0);
    for (let i = 0; i < g.n; i += 1) {
      bucket[i] = 0;
      chatPlace(g, i, s, spot);
      let x = spot[0]!, y = spot[1]!, light = spot[2]!;
      if (light <= 0) continue;
      if (gathered < GATHERED) {
        const k = clamp((gathered - g.delay[i]!) / g.time[i]!), e = k < 0.5 ? 4 * k ** 3 : 1 - (2 - 2 * k) ** 3 / 2, off = (1 - e) * s.r * 4;
        x += g.dx[i]! * off - g.dy[i]! * off * 0.5 * Math.sin(Math.PI * e);
        y += g.dy[i]! * off + g.dx[i]! * off * 0.5 * Math.sin(Math.PI * e);
        light *= e;
      }
      if (x < 1 || x > page.width - 1 || y < page.top || y > page.floor) continue;
      light *= calm.now * clamp((Math.min(x, page.width - x) - 2) / 26) * clamp((y - page.top) / 20) * clamp((page.floor - y) / 24);
      // Where words stand it is dimmed, so text is read, not deciphered. While it leaves, another page's words may stand anywhere.
      if (!here) light = Math.min(light, under);
      else { const much = words.at(x, y); if (much > 0) light = Math.min(light, mix(1, under, much)); }
      const level = Math.min(STEPS - 1, Math.floor(light * STEPS));
      if (level < 1) continue;
      const b = level * TINTS + Math.min(TINTS - 1, Math.floor((g.warm[i]! / 0.35) * TINTS));
      xs[i] = x; ys[i] = y; bucket[i] = b; starts[b + 1]! += 1;
    }
    // Colour by colour: changing the pen is what costs.
    for (let b = 1; b < starts.length; b += 1) starts[b]! += starts[b - 1]!;
    const next = starts.slice();
    for (let i = 0; i < g.n; i += 1) if (bucket[i]) order[next[bucket[i]!]!++] = i;
    const least = ratio < 1.5 ? 0.8 : 0;
    for (let b = TINTS; b < starts.length - 1; b += 1) {
      if (starts[b] === starts[b + 1]) continue;
      pen.fillStyle = colors.paint[b]!;
      for (let k = starts[b]!; k < starts[b + 1]!; k += 1) { const i = order[k]!, z = Math.max(least, g.size[i]!); pen.fillRect(xs[i]!, ys[i]!, z, z); }
    }
  };

  const tick = (at: number) => {
    frame = 0;
    if (at - last < EVERY_MS) { ask(); return; }
    const dt = Math.min(0.05, (at - last) / 1000);
    last = at;
    if (input!.still) settle(); else if (moving()) step(dt);
    draw();
    if (moving()) ask();
  };
  const ask = () => { if (!frame && input) frame = window.requestAnimationFrame(tick); };
  // Out of sight it is where it was going, and nothing runs. Back again: one picture.
  const turn = () => {
    if (document.visibilityState !== 'hidden') { ask(); return; }
    if (frame) { window.cancelAnimationFrame(frame); frame = 0; }
    settle();
  };
  document.addEventListener('visibilitychange', turn);

  return {
    set: (next) => {
      const begin = !input;
      input = next;
      rise.goal = riseOf(next.messages);
      calm.goal = next.waiting ? 0.2 : 1;
      if (begin) settle();
      if (document.visibilityState === 'hidden') { settle(); return; }
      if (gone() && !on) { settle(); return; }
      ask();
    },
    stop: () => { document.removeEventListener('visibilitychange', turn); if (frame) window.cancelAnimationFrame(frame); frame = 0; input = null; },
  };
}
