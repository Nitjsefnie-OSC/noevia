import { useEffect, useLayoutEffect, useRef, type KeyboardEvent, type MouseEvent } from 'react';
import { AnswerGuard, type AnswerKind } from '../lib/answer-guard';

/** What a button that answers a permission question needs, so that only a press meant for it counts (lib/answer-guard.ts). `question`: which one it answers; another
 *  one in the same place makes it a new button. A key held down allows nothing. */
export function useArmed(kind: AnswerKind, question: string, onAnswer: ((e: MouseEvent<HTMLButtonElement>) => void) | undefined) {
  const button = useRef<HTMLButtonElement>(null);
  const guard = useRef<AnswerGuard | null>(null);
  guard.current ??= new AnswerGuard(kind);
  /** Whether the finger that is down came down on a button that counted. */
  const began = useRef<boolean | null>(null);
  const look = () => {
    const b = button.current;
    const r = b?.getBoundingClientRect();
    guard.current!.see(r ? { x: r.x, y: r.y, w: r.width, h: r.height } : null, !!b && !b.disabled);
  };
  useLayoutEffect(() => { guard.current!.reset(); began.current = null; }, [question]);
  useLayoutEffect(look);
  useEffect(() => {
    const timer = window.setInterval(look, 100);
    return () => window.clearInterval(timer);
  }, []);
  return {
    ref: button,
    onPointerDown: () => { look(); began.current = guard.current!.counts(); },
    onKeyDown: (e: KeyboardEvent) => { if (e.repeat && kind !== 'decline' && (e.key === 'Enter' || e.key === ' ')) e.preventDefault(); },
    onClick: (e: MouseEvent<HTMLButtonElement>) => {
      look();
      const down = began.current;
      began.current = null;
      // A finger that came down too early doesn't count, however late it is lifted. A key has no such beginning (detail 0).
      if (guard.current!.counts() && !(e.detail > 0 && down === false)) onAnswer?.(e);
    },
  };
}
