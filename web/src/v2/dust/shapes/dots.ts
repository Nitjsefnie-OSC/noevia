// What the shapes in this folder share: the same "random" numbers every time, and dots spread as evenly as an engraver would. Pure.
import type { Grains } from '../dust-world';

export const TAU = Math.PI * 2;

export function numbers(seed: number) {
  let s = seed | 0;
  const next = () => { s = (s + 0x6d2b79f5) | 0; let t = Math.imul(s ^ (s >>> 15), 1 | s); t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t; return ((t ^ (t >>> 14)) >>> 0) / 4294967296; };
  return { next, bell: () => Math.sqrt(-2 * Math.log(1 - next())) * Math.cos(TAU * next()) };
}
type Numbers = ReturnType<typeof numbers>;

/** An empty handful, and the way to fill it: the fields Chat's grains have, each grain with its own time and detour for the way here. */
export function handful(n: number, rnd: Numbers) {
  const f = () => new Float32Array(n);
  const g: Grains = { n, kind: new Uint8Array(n), a: f(), b: f(), light: f(), size: f(), warm: f(), delay: f(), time: f(), dx: f(), dy: f() };
  let i = 0;
  const add = (kind: number, a: number, b: number, light: number, size: number, warm: number) => {
    g.kind[i] = kind; g.a[i] = a; g.b[i] = b; g.light[i] = light; g.size[i] = size; g.warm[i] = warm;
    g.delay[i] = rnd.next() * 0.75; g.time[i] = 0.95 + rnd.next() * 1.25; g.dx[i] = rnd.next() - 0.5; g.dy[i] = rnd.next() - 0.5;
    i += 1;
  };
  return { g, add };
}

/** Dots all over a disc of radius 1: of seven tries the one farthest from its neighbours. The first few hundred are as even as all of them, so a smaller disc takes fewer. */
export function disc(n: number, rnd: Numbers): [x: number, y: number][] {
  const CELLS = 17, cell = 2 / CELLS, near: [number, number][][] = Array.from({ length: CELLS * CELLS }, () => []);
  const at = (v: number) => Math.min(CELLS - 1, Math.floor((v + 1) / cell));
  const out: [number, number][] = [];
  while (out.length < n) {
    let best: [number, number] = [0, 0], far = -1;
    for (let k = 0; k < 7; k += 1) {
      const r = Math.sqrt(rnd.next()), turn = rnd.next() * TAU, p: [number, number] = [r * Math.cos(turn), r * Math.sin(turn)], cx = at(p[0]), cy = at(p[1]);
      let d = cell * cell;
      for (let y = Math.max(0, cy - 1); y <= Math.min(CELLS - 1, cy + 1); y += 1) for (let x = Math.max(0, cx - 1); x <= Math.min(CELLS - 1, cx + 1); x += 1) for (const q of near[y * CELLS + x]!) d = Math.min(d, (p[0] - q[0]) ** 2 + (p[1] - q[1]) ** 2);
      if (d > far) { far = d; best = p; }
    }
    out.push(best);
    near[at(best[1]) * CELLS + at(best[0])]!.push(best);
  }
  return out;
}
