import { useCallback, useRef, type RefCallback } from 'react';

/** For what stands at the foot of a page that runs on beneath it (`.run-foot` in tokens.css: a message box): its height, as `--foot-h` on the box around it and the
 *  scroller, so the scroller keeps that much free inside itself. `changed` is told after each new height, for a page that stays at its end. */
export function useRunFoot(changed?: () => void): RefCallback<HTMLElement> {
  const tell = useRef(changed);
  tell.current = changed;
  return useCallback((foot: HTMLElement | null) => {
    const around = foot?.parentElement;
    if (!foot || !around || typeof ResizeObserver === 'undefined') return undefined;
    const watch = new ResizeObserver(() => { around.style.setProperty('--foot-h', `${foot.offsetHeight}px`); tell.current?.(); });
    around.dataset.foot = '';
    watch.observe(foot);
    return () => { watch.disconnect(); around.style.removeProperty('--foot-h'); delete around.dataset.foot; };
  }, []);
}
