import { useId, useRef } from 'react';
import { ArrowDown, ShieldAlert } from 'lucide-react';
import type { AnswerKind } from '../lib/answer-guard';
import { useArmed } from './use-armed';
import './question.css';

// The one look for "the app asks before it acts" where a page has a message box: the question stands in the box's place, and nothing else on the page is a
// surface. Only the app draws it: a card written by the model (src/v2/genui) must never import this file or use `nv-question`, and its colours are fixed in
// tokens.css (tests/client/v2-question.test.cjs). What is asked about stands whole above it; that is the page's job. Code uses it first; chat can later.

export interface Answer { label: string; onAnswer: () => void }
/** One answer. A question can come up under a thumb that was about to send, or slide under it: a press counts only after the button stood still for a moment. */
function AnswerButton({ kind, name, question, answer, off, why }: { kind: AnswerKind; name: string; question: string; answer: Answer; off: boolean; why?: string }) {
  const armed = useArmed(kind, question, answer.onAnswer);
  return <button type="button" data-answer={name} disabled={off} aria-describedby={why} {...armed}>{answer.label}</button>;
}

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
        <AnswerButton kind="decline" name="deny" question={id} answer={decline} off={busy} />
        {again && <button type="button" data-question-again="" disabled={busy} onClick={() => { again.onAnswer(); box.current?.focus({ preventScroll: true }); }}>{again.label}</button>}
        {more && <AnswerButton kind="always" name="more" question={id} answer={more} off={busy || !!unread} why={unread ? goesOn : undefined} />}
        {approve && <AnswerButton kind="once" name="approve" question={id} answer={approve} off={busy || !!unread} why={unread ? goesOn : undefined} />}
      </div>
    </div>
  );
}
