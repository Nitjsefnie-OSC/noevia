import { useEffect, useState } from 'react';
import { flushSync } from 'react-dom';

// On mobile the tab bar hides while the on-screen keyboard is open, so only one fixed bottom element is visible at a time (spec §3.3).
// Two kinds of phone:
// - An iPhone lays the keyboard over the page: only the visual viewport shrinks. While it opens, `innerHeight` briefly shrinks with it, and no resize follows once it is
//   right again (measured on iOS 27.2: 369 of 369, later 369 of 699). The page's own height, `clientHeight`, stays 699 the whole time.
// - Android gives the page less room (`interactive-widget=resizes-content`), so both shrink together. There the page is compared with the tallest it has been at this
//   width, and only while he is in a text field: a window dragged smaller is no keyboard.
// Pinch-zoom shrinks the visual viewport too, so its height is scaled back to layout pixels first: only something covering the page counts.
const ENOUGH = 0.75;
const tallest = { width: 0, height: 0 };

const writes = (el: Element | null): boolean => !!el && (el.tagName === 'TEXTAREA' || (el as HTMLElement).isContentEditable
  || (el.tagName === 'INPUT' && !/^(button|checkbox|color|file|image|radio|range|reset|submit)$/.test((el as HTMLInputElement).type)));

export function keyboardIsOpen(): boolean {
  const vv = window.visualViewport;
  if (!vv) return false;
  const { clientWidth, clientHeight } = document.documentElement;
  if (tallest.width !== clientWidth) { tallest.width = clientWidth; tallest.height = 0; }
  tallest.height = Math.max(tallest.height, clientHeight);
  const seen = vv.height * (vv.scale || 1);
  return seen < clientHeight * ENOUGH || (seen < tallest.height * ENOUGH && writes(document.activeElement));
}

/** A small phone with its keyboard open: less than this is left for the page's bar, the talk and the box (287 on an iPhone SE, 369 on an iPhone 17e). */
const LITTLE = 320;
function littleRoom(): boolean {
  const vv = window.visualViewport;
  return !!vv && vv.height * (vv.scale || 1) < LITTLE && keyboardIsOpen();
}

export const useKeyboardOpen = (): boolean => useSeen(keyboardIsOpen);
export const useLittleRoom = (): boolean => useSeen(littleRoom);

/** `is` asked again whenever the visible part of the page may have changed. It is one of the two above, the same for as long as a component lives. */
function useSeen(is: () => boolean): boolean {
  const [open, setOpen] = useState(is);
  useEffect(() => {
    const vv = window.visualViewport;
    if (!vv) return;
    let frame = 0;
    // In the frame in which public/viewport.js gives the page its new height, and drawn with it: a bar that goes one frame earlier makes the page taller for that moment,
    // and a talk that stands at its end is moved by it.
    const look = () => { frame = 0; const now = is(); flushSync(() => setOpen(now)); };
    const soon = () => { if (!frame) frame = requestAnimationFrame(look); };
    soon();
    vv.addEventListener('resize', soon);
    // After the resize an iPhone moves the page back under the visible part, and says only that.
    vv.addEventListener('scroll', soon);
    // The phone was turned: the visible part may be told before the page has its new height.
    window.addEventListener('resize', soon);
    document.addEventListener('focusin', soon);
    document.addEventListener('focusout', soon);
    return () => {
      cancelAnimationFrame(frame);
      vv.removeEventListener('resize', soon); vv.removeEventListener('scroll', soon);
      window.removeEventListener('resize', soon);
      document.removeEventListener('focusin', soon); document.removeEventListener('focusout', soon);
    };
  }, [is]);
  return open;
}
