import type { CodeAction, CodeApproval, CodeReview, CodeTask, PipelineCheckStatus, PipelineEvidence, PipelineTests } from '../../shared/code/api';
import { cn } from '../lib/utils';
import {
  checkStatus, stageState, acceptSentence, changedFileCount, checkName, severityWord, shortHash, shortSha, stageStrip, testsLine, verdictLine, withheldText, isPipelineCard, planParts, type PlanField, type PlanPart,
} from '../lib/pipeline-model';
import { plainError } from '../lib/errors';
import { KNOWN_ACTIONS, actionLabel } from '../lib/task-model';
import { showDirectionControls } from '../../shared/visible-controls';
import '../i18n/projects';
import { useT } from '../i18n';

// Pipeline tasks (C27, D9): the stage strip, the evidence for a revision and the sections behind it, the reviewer's findings and what accepting will do.
// Everything the server sends is put in as text. The test output especially is what a command printed, so it only ever goes into a text node.

const PRE = 'max-h-48 overflow-auto whitespace-pre-wrap break-words rounded-sm bg-bg p-2 font-mono text-xs';
const Fact = ({ label, children }: { label: string; children: React.ReactNode }) => <div className="flex min-w-0 flex-col sm:flex-row sm:gap-2"><dt className="shrink-0 text-fg-muted sm:w-28">{label}</dt><dd className="min-w-0 break-words">{children}</dd></div>;
const Sha = ({ value }: { value: string | null | undefined }) => <code title={value || undefined}>{shortSha(value)}</code>;
const Pass = ({ ok, children }: { ok: boolean | null; children: React.ReactNode }) => <strong className={cn('font-medium', ok === true && 'text-success', ok === false && 'text-danger')}>{children}</strong>;

/** The stages of a planned and audited task, in order, with how long each took. Nothing for any other task. */
export function PipelineStrip({ task }: { task: CodeTask }) {
  const t = useT();
  const stages = stageStrip(task);
  if (!stages) return null;
  return (
    <div className="flex min-w-0 flex-col gap-1">
      <ol aria-label={t('projects.pipe.stages')} className="flex flex-wrap gap-1.5 text-xs">
        {stages.map((s) => (
          <li key={s.stage} aria-current={s.state === 'current' ? 'step' : undefined} data-state={s.state}
            className={cn('flex items-center gap-1 rounded-full px-2 py-0.5 bg-field', s.state === 'current' ? 'text-fg ring-2 ring-brand' : s.state === 'done' ? 'text-fg' : 'text-fg-muted', s.stage === 'blocked' && 'text-danger bg-danger/10')}>
            <span>{s.name}</span><span className="sr-only">, {stageState(s.state)}</span>
            {s.time && <span className="text-fg-muted">{s.time}</span>}
          </li>
        ))}
      </ol>
      {task.revision && <p className="text-xs text-fg-muted"><span aria-hidden>r{task.revision.n}</span><span className="sr-only">{t('projects.pipe.revisionSr', { n: task.revision.n })}</span></p>}
    </div>
  );
}

function TestsFact({ tests }: { tests: PipelineTests | null | undefined }) {
  const line = testsLine(tests);
  return <><Pass ok={line.passed}>{line.verdict}</Pass>{line.detail ? ` · ${line.detail}` : ''}</>;
}

function TestOutput({ tests }: { tests: PipelineTests }) {
  const t = useT();
  return (
    <details className="text-xs">
      <summary className="cursor-pointer text-fg-muted">{t('projects.pipe.testOutput')}</summary>
      {tests.truncated && <p className="py-1 text-fg-muted">{t('projects.pipe.outputKept')}</p>}
      {tests.tail ? <pre tabIndex={0} aria-label={t('projects.pipe.testOutput')} className={PRE}>{tests.tail}</pre> : <p className="py-1 text-fg-muted">{t('projects.pipe.noOutput')}</p>}
    </details>
  );
}

function Checks({ checks }: { checks: { name: string; status: PipelineCheckStatus; detail?: string }[] }) {
  const t = useT();
  return (
    <ul aria-label={t('projects.pipe.completeness')} className="flex flex-col gap-0.5 text-xs">
      {checks.map((c) => (
        <li key={c.name} className="min-w-0 break-words"><Pass ok={c.status === 'pass' ? true : c.status === 'fail' ? false : null}>{checkStatus(c.status)}</Pass> {checkName(c.name)}{c.detail ? <span className="text-fg-muted"> — {plainError(new Error(c.detail), '')}</span> : null}</li>
      ))}
    </ul>
  );
}

function EvidenceFacts({ evidence }: { evidence: PipelineEvidence }) {
  const t = useT();
  const r = evidence.review;
  return (
    <dl className="flex flex-col gap-1 text-xs">
      <Fact label={t('projects.pipe.latestCommit')}><Sha value={evidence.headSha} /></Fact>
      <Fact label={t('projects.pipe.startedFrom')}><Sha value={evidence.baseSha} /></Fact>
      <Fact label={t('projects.pipe.plan')}><code title={evidence.planHash || undefined}>{shortHash(evidence.planHash)}</code></Fact>
      <Fact label={t('projects.pipe.tests')}><TestsFact tests={evidence.tests} /></Fact>
      <Fact label={t('projects.pipe.review')}>{r ? verdictLine(r.verdict, r.summary) : t('projects.pipe.notReviewedYet')}</Fact>
    </dl>
  );
}

const PLAN_NAME = {
  goal: 'projects.pipe.goal', context: 'projects.plan.context', constraints: 'projects.pipe.rules', investigation: 'projects.plan.investigation', steps: 'projects.plan.steps', capabilities: 'projects.plan.capabilities',
  approval_boundaries: 'projects.plan.boundaries', verification: 'projects.plan.verification', completion: 'projects.plan.completion', non_goals: 'projects.plan.nonGoals',
} as const satisfies Record<PlanField, string>;
/** A plan, every field of it, in full and as plain text. */
export function PlanBody({ parts }: { parts: readonly PlanPart[] }) {
  const t = useT();
  const shown = (part: PlanPart, text: string) => showDirectionControls(part.field === 'capabilities' && KNOWN_ACTIONS.has(text as CodeAction) ? actionLabel(text as CodeAction) : text);
  return (
    <>
      {parts.map((p) => {
        const name = p.field ? t(PLAN_NAME[p.field]) : showDirectionControls(p.name);
        const items = p.items.map((x, i) => <li key={i} className="whitespace-pre-wrap break-words">{shown(p, x.text)}{x.doneWhen && <span className="block text-xs text-fg-muted">{t('projects.pipe.doneWhen', { text: showDirectionControls(x.doneWhen) })}</span>}</li>);
        return (
          <div key={p.name} data-plan-field={p.name} className="flex min-w-0 flex-col gap-0.5">
            {p.list ? <><p className="font-medium">{name}</p>{p.field === 'steps' ? <ol className="flex list-decimal flex-col gap-1 pl-5">{items}</ol> : <ul className="flex list-disc flex-col gap-0.5 pl-5">{items}</ul>}</>
              : <p className="whitespace-pre-wrap break-words"><strong className="font-medium">{name}</strong> {p.items.map((x) => shown(p, x.text)).join('')}</p>}
          </div>
        );
      })}
    </>
  );
}

/** The evidence for the current revision and the sections behind it: the planner's plan, the auditor's report and earlier revisions. */
export function PipelineDetails({ task }: { task: CodeTask }) {
  const t = useT();
  const pipeline = task.pipeline;
  if (!pipeline) return null;
  const n = task.revision?.n ?? (pipeline.evidence.length ? Math.max(...pipeline.evidence.map((e) => e.revision)) : 1);
  const evidence = pipeline.evidence.find((e) => e.revision === n);
  const earlier = pipeline.evidence.filter((e) => e.revision < n).sort((a, b) => b.revision - a.revision);
  const audit = pipeline.audit;
  const plan = planParts(pipeline.plan?.plan);
  return (
    <div className="flex min-w-0 flex-col gap-2 text-sm">
      <section aria-label={t('projects.pipe.evidenceFor', { n })} className="flex flex-col gap-1.5 rounded-md p-2.5 bg-field">
        <h4 className="text-xs font-medium">{t('projects.pipe.evidenceForR', { n })}</h4>
        {evidence ? <>
          <EvidenceFacts evidence={evidence} />
          {evidence.tests && <TestOutput tests={evidence.tests} />}
          {audit && audit.revision === n && <><h5 className="pt-1 text-xs font-medium">{t('projects.pipe.completeness')}</h5><Checks checks={audit.checks} /></>}
        </> : <p className="text-xs text-fg-muted">{t('projects.pipe.noEvidence')}</p>}
      </section>
      {plan.length > 0 && (
        <details className="rounded-md p-2.5 text-xs bg-field">
          <summary className="cursor-pointer font-medium">{t('projects.pipe.thePlan')}</summary>
          <div className="flex flex-col gap-1.5 pt-1.5">
            <PlanBody parts={plan} />
          </div>
        </details>
      )}
      <details className="rounded-md p-2.5 text-xs bg-field">
        <summary className="cursor-pointer font-medium">{t('projects.pipe.theAudit')}</summary>
        <div className="flex flex-col gap-1.5 pt-1.5">
          {audit ? <>
            <p><Pass ok={audit.overall === 'complete'}>{audit.overall === 'complete' ? t('projects.pipe.complete') : t('projects.pipe.incomplete')}</Pass> · {t('projects.pipe.revisionLine', { n: audit.revision })} · <Sha value={audit.headSha} /></p>
            {audit.writeUp?.summary && <p className="break-words">{audit.writeUp.summary}</p>}
            <Checks checks={audit.checks} />
            {!!audit.writeUp?.gaps?.length && <><h5 className="font-medium">{t('projects.pipe.missing')}</h5><ul className="flex list-disc flex-col gap-0.5 pl-4">{audit.writeUp.gaps.map((g, i) => <li key={i}>{g}</li>)}</ul></>}
            {!!audit.writeUp?.evidence?.length && <><h5 className="font-medium">{t('projects.pipe.lookedAt')}</h5><ul className="flex list-disc flex-col gap-0.5 pl-4">{audit.writeUp.evidence.map((e, i) => <li key={i} className="break-words"><code>{e.source}</code>: {e.note}</li>)}</ul></>}
          </> : <p className="text-fg-muted">{t('projects.pipe.noAudit')}</p>}
        </div>
      </details>
      {earlier.length > 0 && (
        <details className="rounded-md p-2.5 text-xs bg-field">
          <summary className="cursor-pointer font-medium">{t('projects.pipe.earlier', { count: earlier.length })}</summary>
          <div className="flex flex-col gap-2 pt-1.5">
            {earlier.map((e) => <section key={e.revision} aria-label={t('projects.pipe.revisionSr', { n: e.revision })} className="flex flex-col gap-1"><h5 className="font-medium">{t('projects.pipe.revisionR', { n: e.revision })}</h5><EvidenceFacts evidence={e} />{e.tests && <TestOutput tests={e.tests} />}</section>)}
          </div>
        </details>
      )}
    </div>
  );
}

/** The reviewer's verdict with each finding, or why there is none. It is advice: only the person's answer accepts a change. */
export function ReviewVerdict({ review }: { review: CodeReview }) {
  const t = useT();
  if (review.status !== 'completed') {
    return <p className="text-sm text-fg-muted">{review.reason ? t('projects.pipe.notReviewedWhy', { reason: plainError(new Error(review.reason), t('projects.pipe.reviewDidNotRun')) }) : t('projects.pipe.notReviewed')}</p>;
  }
  const findings = review.findings || [];
  return (
    <>
      <p className={cn('text-sm', review.verdict === 'approve' ? 'text-success' : 'text-warning')}>{verdictLine(review.verdict, review.summary)}</p>
      {findings.length > 0 && (
        <ul aria-label={t('projects.pipe.reviewerFound')} className="flex flex-col gap-1 text-xs">
          {findings.map((f, i) => <li key={i} className="min-w-0 break-words"><strong className="font-medium">{severityWord(f.severity)}</strong>{f.file ? <> · <code>{f.file}</code></> : null}: {f.message}</li>)}
        </ul>
      )}
    </>
  );
}

/** What a planned and audited task's accept card adds: the verdict, the audit and the evidence. Nothing for any other card. */
export function AcceptSummary({ approval }: { approval: CodeApproval }) {
  const t = useT();
  const { verdict, audit, evidence } = approval;
  if (!verdict && !audit && !evidence) return null;
  return (
    <dl className="flex flex-col gap-1.5 text-xs">
      {verdict && !approval.review && <Fact label={t('projects.pipe.review')}>{verdictLine(verdict.verdict, verdict.summary)}{typeof verdict.findings === 'number' && verdict.findings > 0 ? ` · ${t.plural('projects.pipe.findings', verdict.findings)}` : ''}</Fact>}
      {audit && <Fact label={t('projects.pipe.audit')}><Pass ok={audit.overall === 'complete'}>{audit.overall === 'complete' ? t('projects.pipe.complete') : t('projects.pipe.incomplete')}</Pass>{audit.writeUp?.summary ? ` — ${audit.writeUp.summary}` : ''}<Checks checks={audit.checks} /></Fact>}
      {evidence && <Fact label={t('projects.pipe.evidence')}>r{evidence.revision} · <Sha value={evidence.headSha} /> · <TestsFact tests={evidence.tests} /></Fact>}
    </dl>
  );
}

/** What accepting will do, in words, with the branch, the reviewed commit and (when there is one) why merging is not offered. */
export function AcceptWhat({ approval }: { approval: CodeApproval }) {
  const t = useT();
  if (!isPipelineCard(approval)) return null;
  const args = (approval.arguments && typeof approval.arguments === 'object' ? approval.arguments : {}) as { branch?: string; baseSha?: string; headSha?: string };
  const files = changedFileCount(approval);
  const failing = (approval.audit?.checks || []).filter((c) => c.status !== 'pass');
  const withheld = approval.mergeWithheld;
  return (
    <>
      <p className="text-sm">{acceptSentence(approval)}</p>
      <dl className="flex flex-col gap-1 text-xs">
        <Fact label={t('projects.pipe.branch')}><code>{args.branch || '—'}</code>{approval.merge ? <> → <code>{approval.merge.into}</code></> : null}</Fact>
        <Fact label={t('projects.pipe.reviewedCommit')}><Sha value={args.headSha} /></Fact>
        <Fact label={t('projects.pipe.startedFrom')}><Sha value={args.baseSha} /></Fact>
        {files > 0 && <Fact label={t('projects.pipe.changedFiles')}>{files}</Fact>}
      </dl>
      {withheld && (
        <div role="group" aria-label={t('projects.pipe.whyNoMerge')} className="flex flex-col gap-1 rounded-sm p-2 text-xs bg-field">
          <p className="font-medium">{t('projects.pipe.whyNoMerge')}</p>
          {withheld.code === 'audit_incomplete' && failing.length > 0
            ? <ul className="flex flex-col gap-0.5">{failing.map((c) => <li key={c.name}>{checkName(c.name)}: {checkStatus(c.status).toLowerCase()}</li>)}</ul>
            : <p>{withheldText(withheld)}</p>}
        </div>
      )}
    </>
  );
}

