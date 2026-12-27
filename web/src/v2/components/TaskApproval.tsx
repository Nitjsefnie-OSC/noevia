import { useId, useRef, useState } from 'react';
import { Button } from './ui/button';
import { AllowMoreButton, ApprovalCard, ApproveButton, DenyButton, WholeText, firstPart } from './ApprovalCard';
import { showDirectionControls } from '../../shared/visible-controls';
import type { CodeApproval } from '../../shared/code/api';
import { KNOWN_ACTIONS, actionLabel, hasStandingAnswer, isNoChange } from '../lib/task-model';
import '../i18n/common';
import '../i18n/projects';
import { useT } from '../i18n';
import { isPipelineCard, isPlan, planParts } from '../lib/pipeline-model';
import { actionLines, isToolName, isWhole, whyNotAllowed } from '../lib/question-model';
import { titleIsPath } from '../lib/question-path';
import { ActionCode } from './ActionCode';
import { AcceptSummary, AcceptWhat, PlanBody, ReviewVerdict } from './PipelineCards';
import { showEnd, showStart, useSeen } from './use-seen';

const hasDetails = (a: unknown) => a !== null && a !== undefined && !(typeof a === 'object' && Object.keys(a as object).length === 0);
export type Decide = (decision: 'approve' | 'approve_all' | 'deny', approvalId: string) => void;
/** What each answer does, in the code harness's own terms: Allow once runs this action; Allow for this task (not offered for a delete or a
 *  push) lets later actions of the same kind run until the task ends; Decline does not run it; no answer in time does not run it either.
 *  The request carries no expiry time, so none is shown. */
export function AnswerScope({ standing }: { standing: boolean }) {
  const t = useT();
  const row = (term: string, text: string) => (
    <div className="flex flex-col"><dt className="font-medium text-fg">{term}</dt><dd className="text-fg-muted">{text}</dd></div>
  );
  return (
    <details data-approval-scope className="text-xs">
      <summary className="cursor-pointer py-1 text-fg-muted">{t('projects.approval.scopeTitle')}</summary>
      <dl className="mt-1 flex flex-col gap-1.5">
        {row(t('projects.approval.allowOnce'), t('projects.approval.scopeOnce'))}
        {standing && row(t('projects.approval.allowTask'), t('projects.approval.scopeTask'))}
        {row(t('projects.approval.decline'), t('projects.approval.scopeDecline'))}
      </dl>
      <p className="mt-1.5 text-fg-muted">{t('projects.approval.scopeTimeout')}</p>
    </details>
  );
}

/** The plan a planner proposes, to read before anything runs. */
export function PlanApproval({ approval }: { approval: CodeApproval }) {
  const t = useT();
  // Without the plan itself the call names a part of it: shown, but not to be approved (`isWhole`).
  const parts = isPlan(approval.plan) ? planParts(approval.plan) : planParts(approval.arguments);
  if (!parts.length) return null;
  return <div aria-label={t('projects.approval.plan')} role="group" className="flex flex-col gap-2 text-sm"><PlanBody parts={parts} /></div>;
}

/** What the task asks permission for, with the answers classic offers: Allow once, Decline and (where it applies) Allow for this task. A finished,
 *  reviewed change and a proposed plan have their own cards. The click answers the card that is on screen, by its id.
 *  The rule is the Code tab's, from the same function: an answer that allows is there only when the whole action is on the card, and works once its end was in view.
 *  Otherwise it can be declined here, and `onOpen` leads to the task in Code.
 *  Without `onDecide` the card is read-only (a member reading their project's task): the same words and verdict, no answer buttons, no hint about answering. */
export function TaskApproval({ approval, empty = false, busy, onDecide, onOpen }: { approval: CodeApproval; /** The task that asks did nothing at all (`neverBegan`). */ empty?: boolean; busy: boolean; onDecide?: Decide; onOpen?: () => void }) {
  const t = useT();
  const id = approval.id; // bound to the card on screen, so a click answers this card and no later one
  const label = KNOWN_ACTIONS.has(approval.action) ? actionLabel(approval.action) : t('projects.approval.permission');
  const review = approval.action === 'review_change';
  const plan = approval.action === 'approve_plan';
  const noChange = review && isNoChange(approval);
  const pipeline = review && isPipelineCard(approval);
  const permission = !review && !plan;
  // A finished change is named here by its commits; its lines stand only in Code, so only there it is accepted (Security, #4628). A plan stands here whole.
  const allow = isWhole(approval) && !review;
  const end = useRef<HTMLSpanElement>(null);
  const start = useRef<HTMLSpanElement>(null);
  const goesOn = useId();
  // Every folded part he opens makes the card longer: what was its end isn't any more.
  const [opened, setOpened] = useState(0);
  const seen = useSeen(noChange ? '' : `${id} ${opened}`, end, false, start);
  const leads = seen === 'below' || seen === 'above';
  const shut = busy || seen !== 'seen';
  const more = approval.title && !isToolName(approval) && !titleIsPath(approval) && approval.title !== label && (!approval.command || approval.title.trim() !== approval.command.trim()) && !review && !plan;
  const standing = hasStandingAnswer(approval);
  const note = !onDecide || noChange ? null : review ? t('projects.approval.acceptInCode') : !allow ? whyNotAllowed(approval) : !plan && !standing ? t('projects.approval.everyTime') : null;
  return (
    <ApprovalCard role="group" tabIndex={-1} which={id} start={noChange ? undefined : start} aria-label={review ? t('projects.action.review_change') : plan ? t('projects.action.approve_plan') : t('projects.approval.asking')}
      open={!noChange} onOpened={() => setOpened((n) => n + 1)} title={<>{label}{more ? ` — ${showDirectionControls(approval.title)}` : ''}</>} note={note}
      actions={!onDecide ? null : noChange
        ? <Button size="sm" variant="brand" disabled={busy} onClick={() => onDecide('deny', id)}>{t('common.close')}</Button>
        : <>
            {allow && <ApproveButton disabled={shut} aria-describedby={leads ? goesOn : undefined} onClick={() => onDecide('approve', id)}>{plan ? t('projects.action.approve_plan') : t('projects.approval.allowOnce')}</ApproveButton>}
            <DenyButton disabled={busy} onClick={() => onDecide('deny', id)}>{t('projects.approval.decline')}</DenyButton>
            {allow && standing && <AllowMoreButton disabled={shut} aria-describedby={leads ? goesOn : undefined} onClick={() => onDecide('approve_all', id)}>{t('projects.approval.allowTask')}</AllowMoreButton>}
            {onOpen && !allow && <Button type="button" size="sm" variant="ghost" className="pointer-coarse:min-h-touch" onClick={onOpen}>{t('projects.code.openInCode')}</Button>}
          </>}>
      {review && !noChange && approval.review && <ReviewVerdict review={approval.review} />}
      {review && !noChange && !approval.review && !pipeline && <p className="text-fg-muted">{t('projects.pipe.notReviewed')}</p>}
      {review && !noChange && <AcceptWhat approval={approval} />}
      {review && <AcceptSummary approval={approval} />}
      {plan && <PlanApproval approval={approval} />}
      {approval.asleep && onDecide && !noChange && <p data-asleep="" className="text-fg-muted">{t('projects.code.asleep')}</p>}
      {approval.reason && !noChange && <p className="break-words text-fg-muted">{approval.reason}</p>}
      {/* The way to the end goes away once it was seen: the focus stays with the card, not nowhere. */}
      {/* Text too long to be shown at once keeps the answer off: then the details are open, so the way to the rest can be seen. */}
      {permission ? <ActionCode approval={approval} explain /> : <>
        {approval.command && <WholeText label={t('projects.approval.command')} text={approval.command} />}
        {approval.diff && <WholeText label={t('projects.approval.changesTo', { path: approval.diff.path })} text={approval.diff.newText ?? ''} />}
        {hasDetails(approval.arguments) && !noChange && (pipeline || plan || Boolean(approval.command)
          ? <details className="text-xs" open={firstPart(JSON.stringify(approval.arguments, null, 2)) !== null || undefined}><summary className="cursor-pointer text-fg-muted">{t('projects.approval.details')}</summary><WholeText label={t('projects.approval.details')} text={JSON.stringify(approval.arguments, null, 2)} /></details>
          : <WholeText label={t('projects.approval.details')} text={JSON.stringify(approval.arguments, null, 2)} />)}
      </>}
      {noChange && <p className="text-fg-muted">{t(empty ? 'projects.code.neverBegan' : 'projects.approval.noChange')}</p>}
      {!noChange && <span ref={end} data-action-end="" aria-hidden="true" className="code-end-mark" />}
      {onDecide && permission && allow && <AnswerScope standing={standing} />}
      {onDecide && allow && leads && <Button type="button" size="sm" variant="ghost" data-question-more="" className="h-auto min-h-8 phone:min-h-touch max-w-full shrink self-start whitespace-normal py-1.5 text-start pointer-coarse:min-h-touch" id={goesOn} onClick={(e) => { e.currentTarget.closest<HTMLElement>('[role="group"]')?.focus({ preventScroll: true }); if (seen === 'above') showStart(start.current, end.current); else showEnd(end.current, start.current); }}>{seen === 'above' ? t('common.beginsAbove') : t.plural('projects.code.q.goesOn', actionLines(approval))}</Button>}
    </ApprovalCard>
  );
}
