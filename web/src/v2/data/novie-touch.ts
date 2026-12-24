// Fingers on Novie's computer. noVNC never sees a touch: this file decides what a finger means, and only then says something. A tap clicks, one finger scrolls,
// holding is the right button, holding and moving drags. Two fingers zoom and move the picture on this phone alone. Until it is clear which one it is, nothing goes
// out, so the first finger of a pinch leaves no click behind. The mouse isn't touched by any of this.

export interface Spot { x: number; y: number }
export interface Finger extends Spot { id: number }
/** How many points here one of hers takes, and where the picture's top left corner stands in the room. */
export interface View extends Spot { scale: number }
/** The room the picture may take here, and how large her screen is. */
export interface Room { width: number; height: number; screenW: number; screenH: number }

const between = (n: number, low: number, high: number) => Math.min(high, Math.max(low, n));
const far = (a: Spot, b: Spot) => Math.hypot(a.x - b.x, a.y - b.y);
const mid = (a: Spot, b: Spot) => ({ x: (a.x + b.x) / 2, y: (a.y + b.y) / 2 });

/** All of her screen, as large as the room allows. */
export const whole = (r: Room) => Math.min(r.width / r.screenW, r.height / r.screenH);
/** Large enough that her smallest buttons are as wide as a finger. */
const furthest = (r: Room) => Math.max(2.5, whole(r));

/** The view, kept so that nothing of the room stays empty that the picture could fill; what is smaller than the room stands in its middle. */
export function within(v: View, r: Room): View {
  const scale = between(v.scale, whole(r), furthest(r));
  const kept = (at: number, room: number, long: number) => (long <= room ? (room - long) / 2 : between(at, room - long, 0));
  return { scale, x: kept(v.x, r.width, r.screenW * scale), y: kept(v.y, r.height, r.screenH * scale) };
}
/** What lay under `from` lies under `to` afterwards, `by` times larger. */
export function pinched(v: View, from: Spot, to: Spot, by: number, r: Room): View {
  const scale = between(v.scale * by, whole(r), furthest(r));
  const k = scale / v.scale;
  return within({ scale, x: to.x - (from.x - v.x) * k, y: to.y - (from.y - v.y) * k }, r);
}
/** The view in another room: the phone was turned, or its keyboard came or went. `keep` is the place on her screen he works at, while he types; it stays in sight. */
export function refit(v: View, old: Room, r: Room, typing: boolean, keep: Spot | null): View {
  if (!v.scale || (!typing && v.scale <= whole(old) * 1.001)) return within({ scale: whole(r), x: 0, y: 0 }, r);
  const scale = Math.max(whole(r), v.scale);
  const spot = typing ? keep : null;
  const put = (at: number, here: number, there: number, hers: number | undefined) => {
    if (hers === undefined) return there / 2 - ((here / 2 - at) / v.scale) * scale;
    const edge = Math.min(48, there / 3);
    return between(at + hers * v.scale, edge, there - edge) - hers * scale;
  };
  return within({ scale, x: put(v.x, old.width, r.width, spot?.x), y: put(v.y, old.height, r.height, spot?.y) }, r);
}
/** A place in the room as one on her screen. */
export const onHers = (p: Spot, v: View, r: Room): Spot => ({
  x: between(Math.floor((p.x - v.x) / v.scale), 0, r.screenW - 1), y: between(Math.floor((p.y - v.y) / v.scale), 0, r.screenH - 1),
});
const beside = (p: Spot, v: View, r: Room) => p.x < v.x || p.y < v.y || p.x >= v.x + r.screenW * v.scale || p.y >= v.y + r.screenH * v.scale;

const LEFT = 1, RIGHT = 4, UP = 8, DOWN = 16, TO_LEFT = 32, TO_RIGHT = 64;
/** The pointer as noVNC would say it to a screen. */
const pointer = (at: Spot, buttons: number) => new Uint8Array([5, buttons, at.x >> 8, at.x & 255, at.y >> 8, at.y & 255]);

const HOLD_MS = 450;
const AGAIN_MS = 400;
const SLOP = 10; // a finger is never quite still
const NEAR_FIRST = 28;
const NOTCH = 53; // about as many points of her screen as one turn of the wheel moves

export interface Said {
  room: () => Room;
  view: () => View;
  look: (v: View) => void;
  /** He has it and the picture is live. Asked before everything that goes out, never remembered. */
  may: () => boolean;
  send: (m: Uint8Array, hers: Spot) => void;
  /** A tap that sends nothing, because he only watches. */
  tapped: () => void;
  /** For the mark on the page: where a click landed, or what is being held. `null`: nothing is held any more. */
  mark: (at: Spot | null, what: 'click' | 'held') => void;
}
type Doing =
  | { at: 'rest' | 'spent' }
  | { at: 'unclear' | 'held' | 'watching'; start: Finger }
  | { at: 'scroll'; start: Finger; last: Spot }
  | { at: 'move' | 'drag'; last: Finger }
  | { at: 'pinch'; a: Finger; b: Finger };

/** Told of every change with the fingers that are down now. `drop`: whatever was going on is over, and what was held is let go. */
export interface Fingers { down: (all: Finger[]) => void; move: (all: Finger[]) => void; up: (all: Finger[]) => void; drop: () => void }

export function fingers(on: Said): Fingers {
  let doing: Doing = { at: 'rest' };
  let hold: ReturnType<typeof setTimeout> | undefined;
  let first: { at: Spot; when: number } | null = null;
  const say = (p: Spot, buttons: number) => { if (!on.may()) return; const hers = onHers(p, on.view(), on.room()); on.send(pointer(hers, buttons), hers); };
  const click = (p: Spot, button: number) => { if (!on.may()) return; say(p, 0); say(p, button); say(p, 0); on.mark(p, 'click'); };
  const letGo = () => {
    clearTimeout(hold);
    if (doing.at === 'drag') say(doing.last, 0);
    if (doing.at === 'drag' || doing.at === 'held') on.mark(null, 'held');
  };
  const wheel = (d: { start: Spot; last: Spot }, to: Spot) => {
    const step = Math.max(10, NOTCH * on.view().scale);
    const turn = (gone: number, back: number, forth: number) => {
      const n = Math.trunc(gone / step);
      for (let i = 0; i < Math.abs(n); i += 1) { say(d.start, n > 0 ? back : forth); say(d.start, 0); }
      return n * step;
    };
    d.last = { x: d.last.x + turn(to.x - d.last.x, TO_LEFT, TO_RIGHT), y: d.last.y + turn(to.y - d.last.y, UP, DOWN) };
  };

  return {
    down: (all) => {
      letGo();
      const start = all[0];
      if (all.length === 2) { first = null; doing = { at: 'pinch', a: all[0]!, b: all[1]! }; return; }
      if (all.length !== 1 || !start || beside(start, on.view(), on.room())) { first = null; doing = { at: 'spent' }; return; }
      if (!on.may()) { doing = { at: 'watching', start }; return; }
      doing = { at: 'unclear', start };
      hold = setTimeout(() => { if (doing.at === 'unclear' && on.may()) { doing = { at: 'held', start }; on.mark(start, 'held'); } }, HOLD_MS);
    },
    move: (all) => {
      if (doing.at === 'pinch') {
        const { a, b } = doing;
        const [c, d] = [all.find((f) => f.id === a.id), all.find((f) => f.id === b.id)];
        if (!c || !d) return;
        on.look(pinched(on.view(), mid(a, b), mid(c, d), far(c, d) / Math.max(1, far(a, b)), on.room()));
        doing = { at: 'pinch', a: c, b: d };
        return;
      }
      const now = all[0];
      if (!now || all.length !== 1) return;
      if (doing.at === 'unclear' || doing.at === 'held' || doing.at === 'watching') {
        const { at, start } = doing;
        if (far(now, start) < SLOP) return;
        clearTimeout(hold);
        first = null;
        if (at === 'watching') doing = { at: 'move', last: start };
        else if (at === 'unclear') { doing = { at: 'scroll', start, last: start }; say(start, 0); }
        else { doing = { at: 'drag', last: now }; say(start, 0); say(start, LEFT); }
      }
      if (doing.at === 'scroll') wheel(doing, now);
      else if (doing.at === 'drag') { doing.last = now; say(now, LEFT); on.mark(now, 'held'); }
      else if (doing.at === 'move') { on.look(pinched(on.view(), doing.last, now, 1, on.room())); doing.last = now; }
    },
    up: (all) => {
      const was = doing;
      letGo();
      doing = { at: all.length ? 'spent' : 'rest' };
      if (was.at === 'held') click(was.start, RIGHT);
      if (was.at === 'watching') on.tapped();
      if (was.at !== 'unclear') return;
      // The second tap of a double tap lands exactly where the first one did, or her computer wouldn't take it for one.
      const again = first && Date.now() - first.when < AGAIN_MS && far(first.at, was.start) < NEAR_FIRST ? first : null;
      const at = again ? again.at : was.start;
      first = again ? null : { at, when: Date.now() };
      click(at, LEFT);
    },
    drop: () => { letGo(); first = null; doing = { at: 'spent' }; },
  };
}
