import { useRef } from 'react';

// The last element focused outside any dialog or menu: where focus goes back to when a dialog that code opened
// (no Radix trigger) closes, even if the dialog autofocused its own field or the opener was a menu item.
let lastOutsideFocus: HTMLElement | null = null;
if (typeof document !== 'undefined') {
  document.addEventListener('focusin', (e) => {
    const t = e.target;
    if (t instanceof HTMLElement && !t.closest('[role=dialog],[role=alertdialog],[role=menu]')) lastOutsideFocus = t;
  });
  // Radix menu triggers cancel the mouse focus on pointerdown, so a mouse-opened menu never produces a focusin on its
  // trigger: remember the pressed control itself, or a confirm opened from that menu has nowhere to hand focus back to.
  document.addEventListener('pointerdown', (e) => {
    const t = e.target instanceof Element ? e.target.closest<HTMLElement>('button,[role=button],a[href],[tabindex]') : null;
    if (t && !t.closest('[role=dialog],[role=alertdialog],[role=menu]') && !t.hasAttribute('disabled')) lastOutsideFocus = t;
  }, true);
}

/** The opener may have been re-created by a route change; find its twin by accessible name. */
function refocus(el: HTMLElement | null) {
  if (!el) return;
  let target: HTMLElement | null = el.isConnected ? el : null;
  const label = el.getAttribute('aria-label');
  if (!target && label) target = document.querySelector<HTMLElement>(`[aria-label="${CSS.escape(label)}"]`);
  target?.focus();
}

/**
 * What held the focus goes with what was removed (a project's card, once the project is deleted). When `removed` is off the page and no dialog is open any more, the
 * focus goes to `next`, unless he has already put it somewhere himself.
 */
export function focusAfterRemoval(removed: Element | null, next: () => HTMLElement | null | undefined): void {
  let frames = 90;
  const look = () => {
    if (removed?.isConnected || document.querySelector('[role=dialog],[role=alertdialog],[role=menu]')) { if (frames-- > 0) requestAnimationFrame(look); return; }
    if (!document.activeElement || document.activeElement === document.body) next()?.focus();
  };
  requestAnimationFrame(look);
}

type FocusEv = Event;
/** Radix Content props that hand focus back to the opener on close. Pass the caller's own handlers to chain them. */
export function useFocusReturn(onOpen?: (e: FocusEv) => void, onClose?: (e: FocusEv) => void) {
  const opener = useRef<HTMLElement | null>(null);
  return {
    onOpenAutoFocus: (e: FocusEv) => {
      const a = document.activeElement;
      opener.current = a instanceof HTMLElement && a !== document.body && !a.closest('[role=dialog],[role=alertdialog],[role=menu]') ? a : lastOutsideFocus;
      onOpen?.(e);
    },
    onCloseAutoFocus: (e: FocusEv) => {
      onClose?.(e);
      const back = opener.current ?? lastOutsideFocus;
      if (!e.defaultPrevented && back) { e.preventDefault(); requestAnimationFrame(() => refocus(back)); }
    },
  };
}
