/** Scrolls an element to the top of the pane that scrolls it, and nothing else. `scrollIntoView` also moves every clipping box above that pane,
 *  which pushes the app's header off screen and lifts the bottom bar (`#/settings/appearance#layout`, `#/ai` on a phone held sideways). */
export function scrollPaneTo(el: Element, behavior: ScrollBehavior = 'auto'): void {
  let pane = el.parentElement;
  while (pane && !/(auto|scroll)/.test(getComputedStyle(pane).overflowY)) pane = pane.parentElement;
  if (!pane) { el.scrollIntoView?.({ block: 'start', behavior }); return; }
  // The page's own margin above a section (scroll-margin-top, for a sticky bar) still applies, and what a bar covers of the pane (scroll-padding-top).
  const off = el.getBoundingClientRect().top - pane.getBoundingClientRect().top - (parseFloat(getComputedStyle(el).scrollMarginTop) || 0) - (parseFloat(getComputedStyle(pane).scrollPaddingTop) || 0);
  if (Math.abs(off) < 1) return;
  if (behavior === 'smooth' && pane.scrollBy) pane.scrollBy({ top: off, behavior });
  else pane.scrollTop += off;
}
