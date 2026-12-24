import { useEffect, useId, useRef } from 'react';
import { ArrowDown, ShieldAlert } from 'lucide-react';
import './question.css';

// The one look for "the app asks before it acts" where a page has a message box: the question stands in the box's place, and nothing else on the page is a
// surface. Only the app draws it: a card written by the model (src/v2/genui) must never import this file or use `nv-question`, and its colours are fixed in
// tokens.css (tests/client/v2-question.test.cjs). What is asked about stands whole above it; that is the page's job. Code uses it first; chat can later.

export interface Answer { label: string; onAnswer: () => void }
/** A question can come up under a thumb that was about to send. A press this soon after it appeared was not meant for it. Tests shorten it. */
export const ARM = { ms: 500 };

export function Question({ id, title, detail, approve, decline, more, again, busy, warn = false, unread }: {
  /** Which question this is: an answer belongs to the one that was on screen. */
  id: string; title: string; detail?: string;
  /** Absent when nothing can be allowed. Decline is always there. */
  approve?: Answer; decline: Answer; more?: Answer; busy: boolean;
  /** What is asked about could not be read: reads it once more. No answer. */
  again?: Answer;
  /** The detail says why there is no Allow. */
  warn?: boolean;
  /** Set until the end of what is asked about has been in view: only Decline works then, and `label` says that it goes on and leads there (empty for the moment in which nobody knows yet). */
  unread?: { label: string; onRead: () => void };
}) {
  const name = useId();
  const goesOn = useId();
  const box = useRef<HTMLDivElement>(null);
  const since = useRef({ id: '', at: 0 });
  useEffect(() => { since.current = { id, at: performance.now() }; }, [id]);
  const press = (a: Answer) => () => { if (since.current.id === id && performance.now() - since.current.at >= ARM.ms) a.onAnswer(); };
  return (
    <div ref={box} tabIndex={-1} role="group" aria-labelledby={name} data-question={id} className="nv-question forced-outline">
      <ShieldAlert className="question-mark" strokeWidth={1.75} aria-hidden />
      <div className="question-words">
        <p id={name}>{title}</p>
        {detail && <p className={warn ? 'question-warn' : undefined}>{detail}</p>}
      </div>
      {approve && unread?.label && (
        // It goes away once the end was in view: the focus stays with the question, and not on an answer.
        <button type="button" id={goesOn} data-question-more="" className="question-more" onClick={() => { unread.onRead(); box.current?.focus({ preventScroll: true }); }}><ArrowDown aria-hidden strokeWidth={1.75} />{unread.label}</button>
      )}
      <div className="question-answers">
        <button type="button" data-answer="deny" disabled={busy} onClick={press(decline)}>{decline.label}</button>
        {again && <button type="button" data-question-again="" disabled={busy} onClick={() => { again.onAnswer(); box.current?.focus({ preventScroll: true }); }}>{again.label}</button>}
        {more && <button type="button" data-answer="more" disabled={busy || !!unread} aria-describedby={unread ? goesOn : undefined} onClick={press(more)}>{more.label}</button>}
        {approve && <button type="button" data-answer="approve" disabled={busy || !!unread} aria-describedby={unread ? goesOn : undefined} onClick={press(approve)}>{approve.label}</button>}
      </div>
    </div>
  );
}
