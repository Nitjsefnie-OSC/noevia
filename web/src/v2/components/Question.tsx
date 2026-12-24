import { useEffect, useId, useRef } from 'react';
import { ShieldAlert } from 'lucide-react';
import './question.css';

// The one look for "the app asks before it acts" where a page has a message box: the question stands in the box's place, and nothing else on the page is a
// surface. Only the app draws it: a card written by the model (src/v2/genui) must never import this file or use `nv-question`, and its colours are fixed in
// tokens.css (tests/client/v2-question.test.cjs). What is asked about stands whole above it; that is the page's job. Code uses it first; chat can later.

export interface Answer { label: string; onAnswer: () => void }
/** A question can come up under a thumb that was about to send. A press this soon after it appeared was not meant for it. Tests shorten it. */
export const ARM = { ms: 500 };

export function Question({ id, title, detail, approve, decline, more, busy, warn = false }: {
  /** Which question this is: an answer belongs to the one that was on screen. */
  id: string; title: string; detail?: string;
  /** Absent when nothing can be allowed. Decline is always there. */
  approve?: Answer; decline: Answer; more?: Answer; busy: boolean;
  /** The detail says why there is no Allow. */
  warn?: boolean;
}) {
  const name = useId();
  const since = useRef({ id: '', at: 0 });
  useEffect(() => { since.current = { id, at: performance.now() }; }, [id]);
  const press = (a: Answer) => () => { if (since.current.id === id && performance.now() - since.current.at >= ARM.ms) a.onAnswer(); };
  return (
    <div role="group" aria-labelledby={name} data-question={id} className="nv-question forced-outline">
      <ShieldAlert className="question-mark" strokeWidth={1.75} aria-hidden />
      <div className="question-words">
        <p id={name}>{title}</p>
        {detail && <p className={warn ? 'question-warn' : undefined}>{detail}</p>}
      </div>
      <div className="question-answers">
        <button type="button" data-answer="deny" disabled={busy} onClick={press(decline)}>{decline.label}</button>
        {more && <button type="button" data-answer="more" disabled={busy} onClick={press(more)}>{more.label}</button>}
        {approve && <button type="button" data-answer="approve" disabled={busy} onClick={press(approve)}>{approve.label}</button>}
      </div>
    </div>
  );
}
