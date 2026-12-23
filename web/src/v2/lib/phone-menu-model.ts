// The phone's swipe menu as plain arithmetic: how far it follows the finger, where it comes to rest, and the spring that takes it there. `p` is how far out the menu
// is, 0 (away) to 1 (out); speeds are in menu widths per second. No DOM here, so every rule can be tested by itself.

/** The finger has to travel this far (px) before a touch is read as a swipe or a scroll. */
export const SLOP = 8;
/** Touches that begin this close (px) to either side of the screen belong to the system: that is where its own back swipe starts. */
export const SYSTEM_EDGE = 24;
/** A let-go at this speed (px a second) is a flick: its direction decides, however far the menu is. */
export const FLICK = 400;
/** A finger that has rested this long (ms) before it lets go is not moving any more. */
export const REST = 100;

/** What the first real movement of a touch is. `along` is towards the open menu (right, or left in a right-to-left language), `down` is vertical. */
export function readMove(along: number, down: number, p: number): 'wait' | 'menu' | 'other' {
  if (Math.max(Math.abs(along), Math.abs(down)) < SLOP) return 'wait';
  if (Math.abs(along) <= Math.abs(down) * 1.2) return 'other';
  // Away, it can only come in; out, it can only go; on its way, it can be turned round.
  if (p <= 0) return along > 0 ? 'menu' : 'other';
  if (p >= 1) return along < 0 ? 'menu' : 'other';
  return 'menu';
}

/** Under the finger one to one; past fully out it gives a little, and it never goes further away than away. */
export function follow(p: number): number {
  if (p <= 0) return 0;
  return p > 1 ? Math.min(1.08, 1 + (p - 1) * 0.2) : p;
}

/** The speed (px a second, towards open) at the moment of letting go, from the last tenth of a second. */
export function speedAt(points: readonly { t: number; x: number }[], end: number): number {
  const last = points[points.length - 1];
  if (!last || end - last.t > REST) return 0;
  const first = points.find((q) => last.t - q.t <= REST) ?? last;
  return last.t > first.t ? ((last.x - first.x) / (last.t - first.t)) * 1000 : 0;
}

/** Where it comes to rest: a flick by its direction, anything slower by where it would drift to. */
export function restsOpen(p: number, speed: number, width: number): boolean {
  if (Math.abs(speed) >= FLICK) return speed > 0;
  return p + (speed / Math.max(1, width)) * 0.15 > 0.5;
}

const STIFFNESS = 320;
const DAMPING = 31;
/** One frame of the spring (the approved sketch's numbers), in small steps so a slow frame cannot throw it. */
export function spring(p: number, v: number, to: 0 | 1, seconds: number): { p: number; v: number; done: boolean } {
  const h = Math.min(0.032, Math.max(0, seconds)) / 4;
  for (let i = 0; i < 4; i++) {
    v += (-STIFFNESS * (p - to) - DAMPING * v) * h;
    p += v * h;
  }
  if (p < 0) return { p: 0, v: 0, done: to === 0 };
  return Math.abs(p - to) < 0.001 && Math.abs(v) < 0.01 ? { p: to, v: 0, done: true } : { p, v, done: false };
}
