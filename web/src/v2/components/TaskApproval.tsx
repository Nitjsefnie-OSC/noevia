import { ShieldQuestion } from 'lucide-react';
import { Button } from './ui/button';
import type { CodeApproval } from '../../shared/code/api';
import { KNOWN_ACTIONS, actionLabel, hasStandingAnswer, isNoChange } from '../lib/task-model';
import '../i18n/common';
import '../i18n/projects';
import { useT } from '../i18n';
import { acceptLabel, isPipelineCard, planView } from '../lib/pipeline-model';
import { AcceptSummary, AcceptWhat, ReviewVerdict } from './PipelineCards';

const PRE = 'max-h-48 overflow-auto whitespace-pre-wrap break-words rounded-sm bg-bg p-2 font-mono text-xs';
const hasDetails = (a: unknown) => a !== null && a !== undefined && !(typeof a === 'object' && Object.keys(a as object).length === 0);
export type Decide = (decision: 'approve' | 'approve_all' | 'deny', approvalId: string) => void;
const SHOWN_PATHS = 5;

/** The files the action would touch, as the server classified them (`paths`). Long lists show the first few and a count. */
function TargetFiles({ paths }: { paths: string[] }) {
  const t = useT();
  return (
    <div role="group" aria-label={t('projects.approval.files')} data-approval-files className="flex min-w-0 flex-col gap-1">
      <p className="text-xs font-medium text-fg-muted">{t('projects.approval.files')}</p>
      <ul className="flex min-w-0 flex-col gap-0.5">{paths.slice(0, SHOWN_PATHS).map((p, i) => <li key={`${i}:${p}`} className="break-all font-mono text-xs">{p}</li>)}</ul>
      {paths.length > SHOWN_PATHS && <p className="text-xs text-fg-subtle">{t('projects.approval.morePaths', { n: paths.length - SHOWN_PATHS })}</p>}
    </div>
  );
}

/** What each answer does, in the code harness's own terms: Allow once runs this action; Allow for this task (not offered for a delete or a
 *  push) lets later actions of the same kind run until the task ends; Decline does not run it; no answer in time does not run it either.
 *  The request carries no expiry time, so none is shown. */
function AnswerScope({ standing }: { standing: boolean }) {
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
      <p className="mt-1.5 text-fg-subtle">{t('projects.approval.scopeTimeout')}</p>
    </details>
  );
}

/** The plan a planner proposes, to read before anything runs. */
function PlanApproval({ approval }: { approval: CodeApproval }) {
  const t = useT();
  const plan = planView(approval.plan) ?? planView(approval.arguments);
  if (!plan) return null;
  return (
    <div aria-label={t('projects.approval.plan')} role="group" className="flex flex-col gap-1.5 text-sm">
      {plan.goal && <p><strong className="font-medium">{t('projects.pipe.goal')}</strong> {plan.goal}</p>}
      {plan.steps.length > 0 && <ol className="flex list-decimal flex-col gap-1 pl-5">{plan.steps.map((s, i) => <li key={i} className="break-words">{s.text}{s.doneWhen && <span className="block text-xs text-fg-subtle">{t('projects.pipe.doneWhen', { text: s.doneWhen })}</span>}</li>)}</ol>}
      {plan.constraints.length > 0 && <><p className="font-medium">{t('projects.pipe.rules')}</p><ul className="flex list-disc flex-col gap-0.5 pl-5">{plan.constraints.map((c, i) => <li key={i} className="break-words">{c}</li>)}</ul></>}
    </div>
  );
}

/** What the task asks permission for, with the answers classic offers: Allow once, Decline and (where it applies) Allow for this task. A finished,
 *  reviewed change and a proposed plan have their own cards. The click answers the card that is on screen, by its id. */
/** Without `onDecide` the card is read-only (a member reading their project's task): the same words and verdict, no answer buttons, no hint about answering. */
export function TaskApproval({ approval, busy, onDecide }: { approval: CodeApproval; busy: boolean; onDecide?: Decide }) {
  const t = useT();
  const id = approval.id; // bound to the card on screen, so a click answers this card and no later one
  const label = KNOWN_ACTIONS.has(approval.action) ? actionLabel(approval.action) : t('projects.approval.permission');
  const review = approval.action === 'review_change';
  const plan = approval.action === 'approve_plan';
  const noChange = review && isNoChange(approval);
  const pipeline = review && isPipelineCard(approval);
  const permission = !review && !plan;
  const paths = Array.isArray(approval.paths) ? approval.paths.filter((p) => typeof p === 'string' && p !== '') : [];
  return (
    <div role="group" aria-label={review ? t('projects.action.review_change') : plan ? t('projects.action.approve_plan') : t('projects.approval.asking')} className="flex min-w-0 flex-col gap-2 rounded-md bg-surface p-3 text-sm">
      <p className="flex min-w-0 items-center gap-2 font-medium"><ShieldQuestion className="size-4 shrink-0" strokeWidth={1.75} aria-hidden /><span className="min-w-0 break-words">{label}{approval.title && approval.title !== label && (!approval.command || approval.title.trim() !== approval.command.trim()) && !review && !plan ? ` — ${approval.title}` : ''}</span></p>
      {review && !noChange && approval.review && <ReviewVerdict review={approval.review} />}
      {review && !noChange && !approval.review && !pipeline && <p className="text-fg-muted">{t('projects.pipe.notReviewed')}</p>}
      {review && !noChange && <AcceptWhat approval={approval} />}
      {review && <AcceptSummary approval={approval} />}
      {plan && <PlanApproval approval={approval} />}
      {approval.reason && !noChange && <p className="break-words text-fg-muted">{approval.reason}</p>}
      {approval.command && <pre aria-label={t('projects.approval.command')} className={PRE}>{approval.command}</pre>}
      {permission && paths.length > 0 && <TargetFiles paths={paths} />}
      {approval.diff && <pre aria-label={t('projects.approval.changesTo', { path: approval.diff.path })} className={PRE}>{approval.diff.newText ?? ''}</pre>}
      {hasDetails(approval.arguments) && !noChange && (pipeline || plan || Boolean(approval.command)
        ? <details className="text-xs"><summary className="cursor-pointer text-fg-muted">{t('projects.approval.details')}</summary><pre tabIndex={0} aria-label={t('projects.approval.details')} className={PRE}>{JSON.stringify(approval.arguments, null, 2)}</pre></details>
        : <pre aria-label={t('projects.approval.details')} className={PRE}>{JSON.stringify(approval.arguments, null, 2)}</pre>)}
      {noChange ? (
        <>
          <p className="text-fg-muted">{t('projects.approval.noChange')}</p>
          {onDecide && <div className="flex flex-wrap gap-2"><Button size="sm" variant="brand" disabled={busy} onClick={() => onDecide('deny', id)}>{t('common.close')}</Button></div>}
        </>
      ) : !onDecide ? null : (
        <div className="flex flex-wrap items-center gap-2">
          <Button size="sm" variant="brand" disabled={busy} onClick={() => onDecide('approve', id)}>{review ? acceptLabel(approval) : plan ? t('projects.action.approve_plan') : t('projects.approval.allowOnce')}</Button>
          <Button size="sm" variant="secondary" disabled={busy} onClick={() => onDecide('deny', id)}>{t('projects.approval.decline')}</Button>
          {hasStandingAnswer(approval) && <Button size="sm" variant="ghost" disabled={busy} onClick={() => onDecide('approve_all', id)}>{t('projects.approval.allowTask')}</Button>}
        </div>
      )}
      {onDecide && review && !noChange && <p className="text-xs text-fg-subtle">{t('projects.approval.advice')}</p>}
      {onDecide && !hasStandingAnswer(approval) && !review && !plan && <p className="text-xs text-fg-subtle">{t('projects.approval.everyTime')}</p>}
      {onDecide && permission && !noChange && <AnswerScope standing={hasStandingAnswer(approval)} />}
    </div>
  );
}
