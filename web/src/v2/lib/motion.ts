import { useEffect, useState, type CSSProperties } from 'react';

/**
 * Noevia Web v2 motion tokens (mirroring src/v2/tokens.css).
 *
 * Rules:
 * - Animate only transform/translate/scale and opacity (compositor-only).
 * - Entry durations stay <= 240ms; exits are strictly faster than entries.
 * - No overshoot on cubic-bezier Y control points (kept within [0, 1]).
 * - Honour both prefers-reduced-motion and Settings -> Appearance -> Reduce motion.
 */
export const MOTION_DURATION = {
  xs: 120,
  sm: 180,
  md: 240,
  lg: 320,
} as const;

/** The second menu sliding out beside the slim one (owner's sketch, 22 Dec 2026): longer than the rest, as it moves the whole page. Same values as --dur-menu and --ease-menu. */
export const MOTION_MENU_MS = 420;
export const MOTION_EASE_MENU = 'cubic-bezier(0.32, 0.72, 0, 1)';

export const MOTION_EXIT_DURATION = {
  xs: 80,
  sm: 110,
  md: 140,
  lg: 180,
} as const;

export const MOTION_EASE = {
  standard: 'cubic-bezier(0.2, 0, 0, 1)',
  emphasized: 'cubic-bezier(0.05, 0.7, 0.1, 1)',
  exit: 'cubic-bezier(0.3, 0, 1, 1)',
  spring: 'cubic-bezier(0.22, 1, 0.36, 1)',
} as const;

/** Reference damped spring parameters for drag/sheet physics. */
export const MOTION_SPRING = {
  stiffness: 420,
  damping: 34,
  mass: 0.9,
} as const;

/** Shared CSS primitive class names defined in src/v2/tokens.css. */
export const MOTION_CLASSES = {
  overlay: 'nv-overlay',
  dialog: 'nv-dialog',
  popover: 'nv-popover',
  dropdown: 'nv-dropdown',
  select: 'nv-select',
  tooltip: 'nv-tooltip',
  sheetLeft: 'nv-sheet-left',
  sheetRight: 'nv-sheet-right',
  drawer: 'nv-drawer',
  toast: 'nv-toast',
  messageIn: 'nv-msg-in',
  routeIn: 'nv-route-in',
  tabIn: 'nv-tab-in',
  press: 'nv-press',
  caret: 'nv-caret',
  streamingProse: 'nv-streaming-prose',
  collapsible: 'nv-collapsible-content',
  listItem: 'nv-list-item',
  shimmer: 'nv-shimmer',
  shimmerBar: 'nv-shimmer-bar',
  markPulse: 'nv-mark-pulse',
  railSettle: 'nv-rail-settle',
} as const;

/** Bounded CSS stagger delay variable for list item arrivals (capped so long lists settle fast). */
export function staggerStyle(index: number, maxSteps = 4): CSSProperties | undefined {
  const step = Math.max(0, Math.min(maxSteps, Math.trunc(index)));
  return step > 0 ? ({ '--nv-stagger': step } as CSSProperties) : undefined;
}

const REDUCE_QUERY = '(prefers-reduced-motion: reduce)';

/** True when system prefers-reduced-motion OR Settings -> Appearance -> Reduce motion is on. */
export function prefersReducedMotion(): boolean {
  if (typeof document !== 'undefined' && document.documentElement?.dataset?.motion === 'reduce') {
    return true;
  }
  if (typeof window !== 'undefined' && typeof window.matchMedia === 'function') {
    return window.matchMedia(REDUCE_QUERY).matches === true;
  }
  return false;
}

/** Reactive reduced-motion hook watching both OS preference and root[data-motion]. */
export function usePrefersReducedMotion(): boolean {
  const [reduced, setReduced] = useState<boolean>(prefersReducedMotion);

  useEffect(() => {
    const update = () => setReduced(prefersReducedMotion());
    update();

    const mq = typeof window !== 'undefined' && typeof window.matchMedia === 'function'
      ? window.matchMedia(REDUCE_QUERY)
      : null;
    if (mq) {
      if (typeof mq.addEventListener === 'function') mq.addEventListener('change', update);
      else if (typeof mq.addListener === 'function') mq.addListener(update);
    }

    const observer = typeof MutationObserver === 'function' && typeof document !== 'undefined' && document.documentElement
      ? new MutationObserver(update)
      : null;
    observer?.observe(document.documentElement, { attributes: true, attributeFilter: ['data-motion'] });

    return () => {
      if (mq) {
        if (typeof mq.removeEventListener === 'function') mq.removeEventListener('change', update);
        else if (typeof mq.removeListener === 'function') mq.removeListener(update);
      }
      observer?.disconnect();
    };
  }, []);

  return reduced;
}

/** Returns the enter/exit class when motion is enabled, or an empty string under reduced motion. */
export function motionClass(kind: keyof typeof MOTION_CLASSES, reduced = prefersReducedMotion()): string {
  return reduced ? '' : MOTION_CLASSES[kind];
}
