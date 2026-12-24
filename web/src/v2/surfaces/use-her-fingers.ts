// Fingers on the picture of Novie's computer, on a phone or a tablet: listens in the room around the picture, before noVNC does, and keeps which part of her screen
// is seen, and how large. What a finger means is decided in data/novie-touch.ts.
import { useCallback, useEffect, useLayoutEffect, useRef, useState, type CSSProperties, type RefObject } from 'react';
import { fingers, refit, type Finger, type Fingers, type Room, type Spot, type View } from '../data/novie-touch';

const MARK_MS = 500;
const NOWHERE: Room = { width: 0, height: 0, screenW: 16, screenH: 10 };
const SIDES = ['width', 'height', 'screenW', 'screenH'] as const;

interface Mark extends Spot { what: 'click' | 'held'; n: number }

export function useHerFingers({ on, room, size, typing, may, send, tapped }: {
  on: boolean; room: RefObject<HTMLElement | null>; size: { width: number; height: number }; typing: boolean;
  may: () => boolean; send: (m: Uint8Array) => void; tapped: () => void;
}) {
  const [seen, setSeen] = useState<{ room: Room; view: View }>({ room: NOWHERE, view: { scale: 0, x: 0, y: 0 } });
  const [mark, setMark] = useState<Mark | null>(null);
  const now = useRef(seen);
  const touched = useRef<Spot | null>(null); // the last place on her screen he touched
  const does = useRef<Fingers | null>(null);
  const said = useRef({ may, send, tapped, typing });
  useLayoutEffect(() => { said.current = { may, send, tapped, typing }; });

  useLayoutEffect(() => {
    const el = room.current;
    if (!on || !el) return undefined;
    const show = (next: { room: Room; view: View }) => { now.current = next; setSeen(next); };
    const mine = fingers({
      room: () => now.current.room,
      view: () => now.current.view,
      look: (view) => { setMark(null); show({ room: now.current.room, view }); },
      may: () => said.current.may(),
      send: (m, hers) => { touched.current = hers; said.current.send(m); },
      tapped: () => said.current.tapped(),
      mark: (at, what) => setMark((was) => (at ? { ...at, what, n: (was?.n ?? 0) + (was?.what === 'held' && what === 'held' ? 0 : 1) } : null)),
    });
    does.current = mine;
    const measure = () => {
      const { room: old, view } = now.current;
      const next = { width: el.clientWidth, height: el.clientHeight, screenW: size.width, screenH: size.height };
      if (!next.width || !next.height || SIDES.every((k) => next[k] === old[k])) return;
      // The picture moves under a finger that is down: what it meant is no longer there. A drag is let go where it was, before the new view counts.
      mine.drop();
      show({ room: next, view: refit(view, old, next, said.current.typing, touched.current) });
    };
    measure();
    const watch = typeof ResizeObserver === 'undefined' ? null : new ResizeObserver(measure);
    watch?.observe(el);
    // Here, on the way down, and no further: noVNC would make clicks of its own out of it, and the phone a mouse, a zoom or a menu.
    const hear = (what: 'down' | 'move' | 'up') => (e: TouchEvent) => {
      e.preventDefault();
      e.stopPropagation();
      const box = el.getBoundingClientRect();
      const all: Finger[] = [...e.touches].filter((f) => el.contains(f.target as Node)).map((f) => ({ id: f.identifier, x: f.clientX - box.left, y: f.clientY - box.top }));
      mine[what](all);
    };
    const [down, move, up] = [hear('down'), hear('move'), hear('up')];
    const drop = () => mine.drop();
    const hidden = () => { if (document.visibilityState === 'hidden') drop(); };
    const how = { capture: true, passive: false };
    el.addEventListener('touchstart', down, how);
    el.addEventListener('touchmove', move, how);
    el.addEventListener('touchend', up, how);
    el.addEventListener('touchcancel', drop, how);
    window.addEventListener('blur', drop);
    window.addEventListener('pagehide', drop);
    document.addEventListener('visibilitychange', hidden);
    return () => {
      drop();
      does.current = null;
      watch?.disconnect();
      el.removeEventListener('touchstart', down, how);
      el.removeEventListener('touchmove', move, how);
      el.removeEventListener('touchend', up, how);
      el.removeEventListener('touchcancel', drop, how);
      window.removeEventListener('blur', drop);
      window.removeEventListener('pagehide', drop);
      document.removeEventListener('visibilitychange', hidden);
    };
  }, [on, room, size]);
  useEffect(() => {
    if (mark?.what !== 'click') return undefined;
    const timer = window.setTimeout(() => setMark(null), MARK_MS);
    return () => window.clearTimeout(timer);
  }, [mark]);

  const { view, room: r } = seen;
  const [w, h] = [r.screenW * view.scale, r.screenH * view.scale];
  const [left, top] = [Math.max(0, view.x), Math.max(0, view.y)];
  const px = (x: number, y: number, width?: number, height?: number): CSSProperties => ({ left: x, top: y, width, height });
  return {
    /** The frame is as large as the picture, until it fills the room. */
    frame: on && view.scale ? px(left, top, Math.min(w, r.width), Math.min(h, r.height)) : undefined,
    picture: on && view.scale ? px(view.x - left, view.y - top, w, h) : undefined,
    mark: mark && { key: mark.n, what: mark.what, style: px(mark.x - left, mark.y - top) },
    /** Ends whatever his fingers are doing and lets go of what is held. Call it while the line still takes the message. */
    drop: useCallback(() => does.current?.drop(), []),
  };
}
