// The live picture of Novie's computer: opens the view, draws it into an element with noVNC, and comes back by itself after a break. This line is for watching only:
// the server never passes on what a page sends here (rs/crates/screen-view). While he has taken over, noVNC also turns touches and keys into messages; they are taken
// off this line and handed to the other one (novie-hand.ts). Nothing is done with a clipboard text that might arrive.
import type RFB from '@novnc/novnc';

export const SCREEN_PATH = '/api/novie-screen/live';

/** Why there is no picture: her computer is silent, it did not accept Noevia, three views are open already, or this device lost Noevia itself. */
export type NoPicture = 'silent' | 'refused' | 'busy' | 'lost';
export type ScreenState = { at: 'connecting' } | { at: 'live'; width: number; height: number } | { at: 'off'; why: NoPicture; since: number };

/** The reason in a close code (screen-view's `Why::code`). `null`: the hour is over or the session changed, so ask again at once. */
export function reasonOf(code: number): NoPicture | null {
  if (code === 4001 || code === 4003) return 'silent';
  if (code === 4002) return 'refused';
  if (code === 4004) return 'busy';
  return code === 4005 ? null : 'lost';
}

/** Wait before try number `n` (from 0): one second, then longer, half a minute at most. */
export const waitBefore = (n: number): number => [1, 2, 4, 8, 15][n] * 1000 || 30_000;

/** The server hears from her computer every ten to twenty seconds even when nothing moves. Silence longer than this means the line is dead. */
const SILENCE_MS = 35_000;

type Viewer = Pick<RFB, 'viewOnly' | 'scaleViewport' | 'clipViewport' | 'dragViewport' | 'focusOnClick' | 'background' | 'disconnect' | 'focus'>;
export interface ScreenTools {
  load: () => Promise<new (target: HTMLElement, channel: WebSocket, options: { shared: boolean }) => Viewer>;
  open: () => WebSocket;
}
const TOOLS: ScreenTools = {
  load: () => import('@novnc/novnc').then((m) => m.default),
  open: () => new WebSocket(new URL(SCREEN_PATH, window.location.href.replace(/^http/, 'ws'))),
};

/** What he does on the picture while he has it. */
export interface Grip {
  /** noVNC's key and pointer messages. */
  touch: (message: Uint8Array) => void;
  /** Real size, moved about by dragging, instead of all of it. */
  near: boolean;
  /** Fingers instead of a mouse: tapping the picture must not close the phone's keyboard. */
  fingers: boolean;
}
export interface Watching {
  stop: () => void;
  /** Lets him use the picture, or only watch again (`null`). Holds for later views too. */
  grip: (grip: Grip | null) => void;
  /** Sends the keyboard to the picture. */
  focus: () => void;
}

/** Shows the screen in `target` until it is stopped. A hidden tab watches nothing, unless he has her computer; coming back opens the view again. */
export function watchScreen(target: HTMLElement, tell: (state: ScreenState) => void, tools: ScreenTools = TOOLS): Watching {
  let over = false;
  let grip: Grip | null = null;
  let shown: Viewer | null = null;
  let turn = 0; // the attempt that counts; an older one that answers late is ignored
  let end: (() => void) | null = null;
  let tries = 0;
  let since = 0;
  let timer: number | undefined;

  const leave = () => { turn += 1; window.clearTimeout(timer); end?.(); end = null; shown = null; };
  const fit = (viewer: Viewer) => {
    const near = !!grip?.near;
    viewer.viewOnly = !grip;
    viewer.focusOnClick = !!grip && !grip.fingers;
    viewer.scaleViewport = !near;
    viewer.clipViewport = near;
    viewer.dragViewport = near;
  };
  const failed = (why: NoPicture | null) => {
    leave();
    if (why === null && tries === 0) { tries = 1; tell({ at: 'connecting' }); void connect(); return; }
    since ||= Date.now();
    tell({ at: 'off', why: why ?? 'lost', since });
    timer = window.setTimeout(connect, waitBefore(tries));
    tries += 1;
  };
  const connect = async () => {
    leave();
    if (over || (document.visibilityState === 'hidden' && !grip)) return;
    const mine = turn;
    let Screen: Awaited<ReturnType<ScreenTools['load']>>;
    try { Screen = await tools.load(); } catch { if (mine === turn) failed('lost'); return; }
    if (mine !== turn) return;
    const line = tools.open();
    line.binaryType = 'arraybuffer';
    // Keys (4) and the pointer (5) never go out on this line, whoever asks for it.
    const watch = line.send.bind(line);
    line.send = (data) => {
      const m = data instanceof Uint8Array ? data : null;
      if (m?.[0] === 4 || m?.[0] === 5) grip?.touch(m); else watch(data);
    };
    const viewer = new Screen(target, line, { shared: true });
    fit(viewer);
    viewer.background = 'transparent';
    shown = viewer;
    let quiet: number | undefined;
    let shut = false; // the viewer cleans up after itself when the line closes, and complains when asked again
    end = () => { window.clearTimeout(quiet); if (!shut) viewer.disconnect(); };
    const heard = () => { window.clearTimeout(quiet); quiet = window.setTimeout(() => { if (mine === turn) failed('lost'); }, SILENCE_MS); };
    let messages = 0;
    heard();
    line.addEventListener('message', () => {
      if (mine !== turn) return;
      heard();
      messages += 1;
      // The first message only says how big the screen is; with the second one there is a picture.
      if (messages !== 2) return;
      tries = 0;
      since = 0;
      const canvas = target.querySelector('canvas');
      tell({ at: 'live', width: canvas?.width || 16, height: canvas?.height || 10 });
    });
    line.addEventListener('close', (e) => { shut = true; if (mine === turn) failed(reasonOf(e.code)); });
  };
  const seen = () => { if (document.visibilityState === 'hidden') { if (!grip) leave(); } else if (!end) void connect(); };
  const online = () => { if (!end) void connect(); };

  tell({ at: 'connecting' });
  void connect();
  document.addEventListener('visibilitychange', seen);
  window.addEventListener('online', online);
  return {
    stop: () => {
      over = true;
      leave();
      document.removeEventListener('visibilitychange', seen);
      window.removeEventListener('online', online);
    },
    grip: (next) => { grip = next; if (shown) fit(shown); },
    focus: () => shown?.focus(),
  };
}
