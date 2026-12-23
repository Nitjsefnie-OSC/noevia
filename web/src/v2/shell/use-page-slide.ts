import { useLayoutEffect, useRef, type RefObject } from 'react';
import { MOTION_EASE_MENU, MOTION_MENU_MS } from '../lib/motion';

const still = (): boolean => {
  const choice = document.documentElement.dataset.motion;
  return choice === 'reduce' || (choice !== 'full' && !!window.matchMedia?.('(prefers-reduced-motion: reduce)').matches);
};

/**
 * The page beside the second menu takes its new width at once (one layout), then glides from where it stood: what is centred in it moves by half the menu's width.
 * Turning round half way starts from where it is at that moment.
 */
export function usePageSlide(page: RefObject<HTMLElement | null>, menu: RefObject<HTMLElement | null>, open: boolean): void {
  const was = useRef(open);
  const running = useRef<Animation | null>(null);
  useLayoutEffect(() => {
    if (was.current === open) return;
    was.current = open;
    const el = page.current;
    if (!el || typeof el.animate !== 'function') return;
    const now = running.current?.playState === 'running' ? new DOMMatrix(getComputedStyle(el).transform).m41 : 0;
    running.current?.cancel();
    running.current = null;
    if (still()) return;
    const half = (menu.current?.offsetWidth ?? 0) / 2 * (getComputedStyle(el).direction === 'rtl' ? -1 : 1);
    running.current = el.animate([{ transform: `translateX(${now + (open ? -half : half)}px)` }, { transform: 'none' }], { duration: MOTION_MENU_MS, easing: MOTION_EASE_MENU });
  }, [open, page, menu]);
}
