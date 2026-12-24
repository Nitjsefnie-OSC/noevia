import { useEffect, useRef } from 'react';

/** How often an open, running job is re-read. It starts quick and slows down while nothing changes; it never runs while the page is hidden. Tests shorten it. */
export const POLL = { baseMs: 2000, fastMs: 1000, maxMs: 10000 };

/** How often something that is shut or gave no answer is asked again, so that a page never goes on saying what has stopped being true. Tests shorten it. */
export const AGAIN = { ms: 10_000 };

/** The wait before the next read: a little longer each time, never past the ceiling. */
export function nextDelay(previous: number, ceiling = POLL.maxMs): number {
  return Math.min(ceiling, Math.round(previous * 1.5));
}

/** Calls `load` on a back-off timer while `active` is true and the page is visible. Coming back to the tab reads once straight away.
 *  `fast` (someone is being asked a question) starts the timer from the quick interval. Nothing runs when `active` is false. */
export function useActivePoll(active: boolean, load: () => unknown, fast = false): void {
  const loadRef = useRef(load);
  loadRef.current = load;
  useEffect(() => {
    if (!active) return;
    let stopped = false;
    let timer = 0;
    let delay = fast ? POLL.fastMs : POLL.baseMs;
    const arm = () => {
      timer = window.setTimeout(async () => {
        if (stopped) return;
        if (document.visibilityState === 'visible') {
          try { await loadRef.current(); } catch { /* the caller words its own failures */ }
          delay = nextDelay(delay);
        }
        if (!stopped) arm();
      }, delay);
    };
    const visible = () => {
      if (document.visibilityState !== 'visible' || stopped) return;
      window.clearTimeout(timer);
      delay = fast ? POLL.fastMs : POLL.baseMs;
      void Promise.resolve(loadRef.current()).catch(() => undefined).finally(() => { if (!stopped) arm(); });
    };
    document.addEventListener('visibilitychange', visible);
    arm();
    return () => { stopped = true; window.clearTimeout(timer); document.removeEventListener('visibilitychange', visible); };
  }, [active, fast]);
}

/** Calls `load` every `ms` while `active` is true and the page is visible, and once straight away when the person comes back to the tab.
 *  A hidden tab asks nothing, and nothing runs after the screen is closed (`active` false or unmounted). For a fixed interval; `useActivePoll` backs off. */
export function useVisibleInterval(active: boolean, load: () => unknown, ms: number): void {
  const loadRef = useRef(load);
  loadRef.current = load;
  useEffect(() => {
    if (!active) return;
    const read = () => { void Promise.resolve(loadRef.current()).catch(() => undefined); };
    const timer = window.setInterval(() => { if (document.visibilityState === 'visible') read(); }, ms);
    const onShow = () => { if (document.visibilityState === 'visible') read(); };
    document.addEventListener('visibilitychange', onShow);
    return () => { window.clearInterval(timer); document.removeEventListener('visibilitychange', onShow); };
  }, [active, ms]);
}
