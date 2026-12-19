import { scrollPaneTo } from './scroll-pane';

// A deep link scrolls to its section before the page above it has finished loading, which then pushes the section out of view. Keep it in
// place while the page fills in; the person's own scroll, tap or key ends the hold at once, and it never lasts more than a few seconds.
const ENDS = ['wheel', 'touchstart', 'pointerdown', 'keydown'] as const;

export function holdInView(selector: string, page: string, ms = 4000): () => void {
  const scroll = () => { const el = document.querySelector(selector); if (el) scrollPaneTo(el); };
  scroll();
  const root = document.querySelector(page);
  if (!root || typeof ResizeObserver === 'undefined') return () => undefined;
  const observer = new ResizeObserver(scroll);
  observer.observe(root);
  const stop = () => {
    observer.disconnect();
    window.clearTimeout(timer);
    for (const e of ENDS) window.removeEventListener(e, stop, true);
  };
  for (const e of ENDS) window.addEventListener(e, stop, { capture: true, passive: true });
  const timer = window.setTimeout(stop, ms);
  return stop;
}
