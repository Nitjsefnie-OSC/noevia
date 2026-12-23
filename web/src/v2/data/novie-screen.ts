// The live picture of Novie's computer: opens the view, draws it into an element with noVNC, and comes back by itself after a break. Watching only. The server
// never passes on what a page sends (rs/crates/screen-view); this file has no way to send a key, a click or the clipboard either, and does nothing with a
// clipboard text that might arrive.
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

type Viewer = Pick<RFB, 'viewOnly' | 'scaleViewport' | 'focusOnClick' | 'background' | 'disconnect'>;
export interface ScreenTools {
  load: () => Promise<new (target: HTMLElement, channel: WebSocket, options: { shared: boolean }) => Viewer>;
  open: () => WebSocket;
}
const TOOLS: ScreenTools = {
  load: () => import('@novnc/novnc').then((m) => m.default),
  open: () => new WebSocket(new URL(SCREEN_PATH, window.location.href.replace(/^http/, 'ws'))),
};

/** Shows the screen in `target` until the returned function is called. A hidden tab watches nothing; coming back opens the view again. */
export function watchScreen(target: HTMLElement, tell: (state: ScreenState) => void, tools: ScreenTools = TOOLS): () => void {
  let over = false;
  let turn = 0; // the attempt that counts; an older one that answers late is ignored
  let end: (() => void) | null = null;
  let tries = 0;
  let since = 0;
  let timer: number | undefined;

  const leave = () => { turn += 1; window.clearTimeout(timer); end?.(); end = null; };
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
    if (over || document.visibilityState === 'hidden') return;
    const mine = turn;
    let Screen: Awaited<ReturnType<ScreenTools['load']>>;
    try { Screen = await tools.load(); } catch { if (mine === turn) failed('lost'); return; }
    if (mine !== turn) return;
    const line = tools.open();
    line.binaryType = 'arraybuffer';
    const viewer = new Screen(target, line, { shared: true });
    viewer.viewOnly = true;
    viewer.focusOnClick = false;
    viewer.scaleViewport = true;
    viewer.background = 'transparent';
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
  const seen = () => { if (document.visibilityState === 'hidden') leave(); else void connect(); };
  const online = () => { if (!end) void connect(); };

  tell({ at: 'connecting' });
  void connect();
  document.addEventListener('visibilitychange', seen);
  window.addEventListener('online', online);
  return () => {
    over = true;
    leave();
    document.removeEventListener('visibilitychange', seen);
    window.removeEventListener('online', online);
  };
}
