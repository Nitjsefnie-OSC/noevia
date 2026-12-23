import { useCallback, useEffect, useRef, useState } from 'react';
import { Ban, RefreshCw } from 'lucide-react';
import { PLANNER_PREPARATION, cancelTask, decideTask, fetchCode, isUnreadableTask, startTask, type CodeAction, type CodeState, type CodeTask, type UnreadableTask } from '../../shared/code/api';
import { isDecisionStale } from '../../shared/code/decision-guard';
import { effectivePreparationId, offeredPreparations } from '../../shared/code-panel-copy';
import type { Project } from '../../shared/types';
import { Badge } from '../components/ui/badge';
import { Button } from '../components/ui/button';
import { Card, CardHeader, CardTitle } from '../components/ui/card';
import { Input } from '../components/ui/input';
import { Textarea } from '../components/ui/textarea';
import {
  AlertDialog, AlertDialogAction, AlertDialogCancel, AlertDialogContent, AlertDialogDescription, AlertDialogFooter, AlertDialogHeader, AlertDialogTitle,
} from '../components/ui/alert-dialog';
import { PipelineDetails, PipelineStrip, ReviewVerdict } from '../components/PipelineCards';
import { TaskApproval } from '../components/TaskApproval';
import { useActivePoll } from '../lib/poll';
import { KNOWN_ACTIONS, actionLabel } from '../lib/task-model';
import {
  cancelFailed, decisionFailed, readFailed, staleDecision, actionName, capabilityLine, domainList, elapsedText, harnessLabel, isActiveCode, metaLine, needsDomains, needsNetwork, networkLines, prepWords,
  resultLine, reviewDecision, startFailure, taskBadge, taskBlocked, taskNotAccepted, taskOutcome, taskProblem, taskTitle,
} from '../lib/code-tab-model';
import { plainError } from '../lib/errors';
import { shortAge } from '../data/workspace';
import '../i18n/common';
import '../i18n/projects';
import { useT } from '../i18n';
import { openSettingsPage } from '../shell/settings-nav';
import { CodeFeatureRows } from '../shell/FeatureRows';

const BOX = 'min-h-20 max-h-60 overflow-y-auto rounded-md px-3 py-2 text-sm focus-visible:ring-2 focus-visible:ring-brand bg-field';
const SELECT = 'h-control w-full min-w-0 rounded-md bg-field px-2 text-sm text-fg focus-visible:ring-2 focus-visible:ring-ring disabled:opacity-50';

/** One task as a card: what it is doing, who must answer, the pipeline's evidence, and what it did. The same card the chat shows, in full. */
/** `onDecide` and `onStop` are absent for an account that may only read: the answer buttons and Stop are then not rendered at all. */
function CodeTaskCard({ task, busy, onDecide, onStop }: { task: CodeTask | UnreadableTask; busy: string; onDecide?: (task: CodeTask, d: 'approve' | 'approve_all' | 'deny', approvalId: string) => void; onStop?: (task: CodeTask) => void }) {
  const t = useT();
  if (isUnreadableTask(task)) {
    return <Card data-task-id={task.id}><CardHeader><CardTitle>{t('projects.code.task')}</CardTitle><Badge variant="outline">{t('projects.code.unreadableBadge')}</Badge></CardHeader><p className="text-sm text-fg-muted">{t('projects.code.unreadable')}</p></Card>;
  }
  const active = isActiveCode(task);
  const problem = taskProblem(task);
  const net = !active && task.result?.network ? networkLines(task.result.network) : null;
  const output = task.assistantOutput?.text?.trim();
  const steps = (task.steps ?? []).slice(-6);
  return (
    <Card aria-busy={active && !task.approval} data-status={task.status} data-task-id={task.id}>
      <CardHeader>
        <CardTitle className="min-w-0 break-words">{taskTitle(task)}</CardTitle>
        <Badge variant={task.status === 'completed' && !taskNotAccepted(task) ? 'success' : task.status === 'failed' || taskBlocked(task) ? 'destructive' : 'outline'}>{taskBadge(task)}</Badge>
      </CardHeader>
      <p className="break-words text-xs text-fg-subtle">{capabilityLine(task)}</p>
      <p className="text-xs text-fg-muted"><span role={task.status === 'waiting_approval' ? 'status' : undefined}>{taskOutcome(task)}</span> · {elapsedText(task)} · {t('projects.code.updated', { when: shortAge(task.updatedAt) })}</p>
      <PipelineStrip task={task} />
      {problem && <p role="alert" className="text-sm text-danger">{problem}</p>}
      {task.approval && task.status === 'waiting_approval' && <TaskApproval approval={task.approval} busy={busy.startsWith('decide:')} onDecide={onDecide ? (d, id) => onDecide(task, d, id) : undefined} />}
      <PipelineDetails task={task} />
      {steps.length > 0 && active && <ol aria-label={t('projects.task.latestSteps')} className="flex flex-col gap-0.5 text-xs text-fg-muted">{steps.map((s) => <li key={s.id} data-status={s.status} className="min-w-0 truncate">{s.title}</li>)}</ol>}
      {task.plan && task.plan.status !== 'skipped' && task.plan.subQuestions.length > 0 && (
        <details className="text-xs"><summary className="cursor-pointer text-fg-muted">{t('projects.code.planReported')}</summary>
          <ul className="flex list-disc flex-col gap-0.5 pt-1 pl-4">{task.plan.subQuestions.map((p, i) => <li key={i} className="break-words">{p}</li>)}</ul>
          {task.plan.truncated && <p className="pt-1 text-fg-subtle">{t('projects.code.planShortened')}</p>}
        </details>
      )}
      {output && (active
        ? <pre aria-label={t('projects.code.assistantSaid')} tabIndex={0} className="max-h-56 overflow-auto whitespace-pre-wrap break-words rounded-sm bg-bg p-2 font-mono text-xs">{output.length > 2000 ? `…${output.slice(-2000)}` : output}</pre>
        : <details className="text-xs"><summary className="cursor-pointer text-fg-muted">{task.assistantOutput?.truncated ? t('projects.code.assistantSaidShort') : t('projects.code.assistantSaid')}</summary>
            <pre aria-label={t('projects.code.assistantSaid')} tabIndex={0} className="mt-1 max-h-56 overflow-auto whitespace-pre-wrap break-words rounded-sm bg-bg p-2 font-mono text-xs">{output}</pre></details>)}
      {!active && task.result && <p className="text-xs text-fg-muted">{resultLine(task)}</p>}
      {net && (net.none ? <p className="text-xs text-fg-muted">{t('projects.code.netNone')}</p> : <>
        {net.reached && <p className="break-words text-xs text-fg-muted">{t('projects.code.netReached', { hosts: net.reached })}</p>}
        {net.refused && <p className="break-words text-xs text-danger">{t('projects.code.netRefused', { hosts: net.refused })}</p>}
      </>)}
      {!active && task.review && <section aria-label={t('projects.pipe.reviewerFound')} className="flex flex-col gap-1"><ReviewVerdict review={task.review} />{reviewDecision(task) && <p className="text-xs text-fg-muted">{reviewDecision(task)}</p>}</section>}
      {!active && task.meta && (
        <>
          {metaLine(task.meta) && <p className="text-xs text-fg-subtle">{metaLine(task.meta)}</p>}
          {task.meta.limitations.length > 0 && <details className="text-xs"><summary className="cursor-pointer text-fg-subtle">{t('projects.code.notReported', { count: task.meta.limitations.length })}</summary><ul className="flex list-disc flex-col gap-0.5 pt-1 pl-4">{task.meta.limitations.map((l) => <li key={l} className="break-words">{l}</li>)}</ul></details>}
        </>
      )}
      {active && onStop && <div className="flex"><Button size="sm" variant="secondary" disabled={!!busy} onClick={() => onStop(task)}><Ban /> {t('projects.code.stopThis')}</Button></div>}
    </Card>
  );
}

/** D9 / H3: the project's Code tab: start a coding task in a registered repository, follow it, answer its permission questions, read the plan, the audit,
 *  the evidence and the reviewer's findings, and accept or decline the finished change. Shown only to an administrator with the server's codeHarness
 *  switch on (ProjectTabs asks `useProjectGate`). A member sees the same tab for their own project read-only: the repository, the tasks, their status, result,
 *  diff and review verdict, and one line saying who can act. One task runs per project at a time. */
export function CodeTab({ project, initial, canAct }: { project: Project; initial: CodeState; /** The account is an administrator (from the profile, never from the server answering). Anyone else reads only. */ canAct: boolean }) {
  const t = useT();
  const [state, setState] = useState<CodeState>(initial);
  const [readError, setReadError] = useState('');
  const [actionError, setActionError] = useState('');
  const [busy, setBusy] = useState('');
  const [prompt, setPrompt] = useState('');
  const [repository, setRepository] = useState(initial.repositories[0]?.id ?? '');
  const [capabilities, setCapabilities] = useState<CodeAction[]>(initial.defaultCapabilities ?? []);
  const [domains, setDomains] = useState('');
  const [harness, setHarness] = useState(initial.harnesses[0]?.id ?? '');
  const [preparation, setPreparation] = useState('direct');
  const [reviewPlan, setReviewPlan] = useState(true);
  const [stopping, setStopping] = useState<CodeTask | null>(null);
  const live = useRef(true);
  const latest = useRef(state);
  latest.current = state;
  useEffect(() => { live.current = true; return () => { live.current = false; }; }, []);

  const load = useCallback(async () => {
    try { const next = await fetchCode(project.id); if (live.current) { setState(next); setReadError(''); } }
    catch (e) { if (live.current && (canAct || (e as { status?: number }).status !== 404)) setReadError(readFailed()); } // a member's 404 is a project that is not theirs: no banner, as for a missing project
  }, [project.id, canAct]);
  const running = state.tasks.some(isActiveCode);
  const waiting = state.tasks.some((x) => x.status === 'waiting_approval');
  useActivePoll(running, load, waiting);

  const act = async (label: string, work: () => Promise<unknown>, fallback: (e: unknown) => string, after?: () => void) => {
    if (busy || !canAct) return;
    setBusy(label); setActionError('');
    try { await work(); if (live.current) { after?.(); await load(); } }
    catch (e) { if (live.current) { if ((e as { status?: number }).status === 409) await load(); setActionError(fallback(e)); } }
    finally { if (live.current) setBusy(''); }
  };
  const online = state.network === true;
  const offered = offeredPreparations(state.promptPreparation);
  const prep = effectivePreparationId(offered, preparation);
  const noRepositories = state.repositories.length === 0;
  const noHarnesses = state.harnesses.length === 0;
  const activeHarness = state.harnesses.some((h) => h.id === harness) ? harness : (state.harnesses[0]?.id ?? '');
  const toggle = (a: CodeAction) => setCapabilities((list) => (list.includes(a) ? list.filter((x) => x !== a) : [...list, a]));
  const decide = (task: CodeTask, decision: 'approve' | 'approve_all' | 'deny', approvalId: string) => {
    // The click carries the card that was on screen; if the task has moved on to another question, refresh instead of answering the wrong one.
    if (!canAct) return;
    const current = latest.current.tasks.find((x) => x.id === task.id)?.approval?.id;
    if (isDecisionStale(current, approvalId)) { setActionError(staleDecision()); void load(); return; }
    void act(`decide:${task.id}`, () => decideTask(project.id, task.id, approvalId, decision), () => decisionFailed());
  };
  const start = () => (!canAct || noHarnesses) ? Promise.resolve() : act('start', () => startTask(project.id, {
    repository, prompt, capabilities: capabilities.filter((a) => online || !needsNetwork(a)), harness: activeHarness, promptPreparation: prep,
    ...(prep === PLANNER_PREPARATION && reviewPlan ? { approvePlan: true } : {}), domains: domainList(domains),
  }), startFailure, () => setPrompt(''));
  const stop = (task: CodeTask) => { setStopping(null); void act(`cancel:${task.id}`, () => cancelTask(project.id, task.id), (e) => plainError(e, cancelFailed())); };
  const error = actionError || readError;
  const waitingCount = state.tasks.filter((x) => x.status === 'waiting_approval').length;
  const activeCount = state.tasks.filter(isActiveCode).length;

  return (
    <div className="flex min-w-0 flex-col gap-6">
      <Card>
        <CardHeader><CardTitle>{t('projects.code.title')}</CardTitle></CardHeader>
        {canAct && <p className="text-sm text-fg-muted">{t('projects.code.intro')}</p>}
        {noRepositories && <p role="status" className="text-sm text-fg-muted">{t('projects.code.noRepos')} <span className="text-xs text-fg-subtle">{t('projects.code.technical')} <code>CODE_REPOS</code></span></p>}
        {error && <p role="alert" className="text-sm text-danger">{error}</p>}
        {!canAct && !noRepositories && <p className="text-sm"><span className="text-fg-muted">{t('projects.code.repository')}</span> {state.repositories.map((r) => r.id).join(', ')}</p>}
        {!canAct && <p className="text-sm text-fg-muted">{t('projects.code.onlyAdminActs')}</p>}
        {canAct && <>
        <label className="flex min-w-0 flex-col gap-1 text-sm">{t('projects.code.repository')}
          <select value={repository} disabled={noRepositories || running || !!busy} onChange={(e) => setRepository(e.target.value)} aria-label={t('projects.code.repository')} className={SELECT}>
            {state.repositories.map((r) => <option key={r.id} value={r.id}>{r.id}</option>)}
          </select>
        </label>
        <div className="grid min-w-0 gap-3 sm:grid-cols-2">
          {!noHarnesses
            ? <label className="flex min-w-0 flex-col gap-1 text-sm">{t('projects.code.assistant')}
                <select value={activeHarness} disabled={running || !!busy} onChange={(e) => setHarness(e.target.value)} aria-label={t('projects.code.assistant')} className={SELECT}>{state.harnesses.map((h) => <option key={h.id} value={h.id}>{harnessLabel(h)}</option>)}</select>
              </label>
            : <div className="flex min-w-0 flex-col gap-1 text-sm" data-code-no-harness="">
                <span className="text-fg">{t('projects.code.assistant')}</span>
                <p id="code-no-harness-note" role="status" className="flex min-h-control flex-wrap items-center gap-x-1.5 gap-y-0.5 rounded-md bg-field px-3 py-1.5 text-xs text-fg-muted">
                  <span>{t('projects.code.noHarness')}.</span>
                  <a href="#/settings/agent-providers" onClick={(e) => { e.preventDefault(); openSettingsPage('agent-providers'); }} className="rounded-sm underline underline-offset-2 text-fg hover:text-brand focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring">{t('projects.code.noHarnessSetup')}</a>
                </p>
              </div>}
          {offered.length > 0 && (
            <div className="flex min-w-0 flex-col gap-1 text-sm">
              <label className="flex min-w-0 flex-col gap-1">{t('projects.code.prepares')}
                <select value={prep} disabled={running || !!busy} onChange={(e) => setPreparation(e.target.value)} aria-label={t('projects.code.prepares')} className={SELECT}>{offered.map((m) => <option key={m.id} value={m.id}>{prepWords(m).label}</option>)}</select>
              </label>
              <p className="text-xs text-fg-subtle">{prepWords(state.promptPreparation.find((m) => m.id === prep)).reason}</p>
              {prep === PLANNER_PREPARATION && (
                <label className="flex items-center gap-2 text-sm"><input type="checkbox" checked={reviewPlan} disabled={running || !!busy} onChange={(e) => setReviewPlan(e.target.checked)} className="size-4 accent-brand" /> {t('projects.code.readPlan')}</label>
              )}
            </div>
          )}
        </div>
        <p className={state.sandboxed ? 'text-xs text-fg-subtle' : 'text-xs text-danger'}>
          {state.sandboxed ? (online && needsDomains(state, capabilities) && domainList(domains).length > 0 ? t('projects.code.sandboxNet') : t('projects.code.sandboxNone')) : t('projects.code.noSandbox')}
          {!state.sandboxed && <> <span className="text-fg-subtle">{t('projects.code.technical')} <code>CODE_HARNESS_ENDPOINT</code></span></>}
        </p>
        <label className="flex flex-col gap-1 text-sm">{t('projects.code.whatShould')}
          <Textarea value={prompt} maxLength={8000} rows={3} disabled={noRepositories || running || !!busy} onChange={(e) => setPrompt(e.target.value)} aria-label={t('projects.code.whatAria')} className={BOX} placeholder={t('projects.code.whatPlaceholder')} />
        </label>
        <fieldset className="flex flex-col gap-1.5 rounded-md p-3 bg-field">
          <legend className="px-1 text-sm font-medium">{t('projects.code.mayDo')}</legend>
          <p className="text-xs text-fg-muted">{t('projects.code.mayDoHint')}</p>
          <div className="grid gap-1 sm:grid-cols-2">
            {state.capabilities.map((a) => {
              const unavailable = !online && needsNetwork(a);
              return (
                <label key={a} className={`flex min-w-0 items-center gap-2 text-sm ${unavailable ? 'text-fg-subtle' : ''}`}>
                  <input type="checkbox" className="size-4 accent-brand" checked={!unavailable && capabilities.includes(a)} disabled={unavailable || running || !!busy} onChange={() => toggle(a)} />
                  <span className="min-w-0 break-words">{KNOWN_ACTIONS.has(a) ? actionLabel(a) : actionName(a)}</span>
                </label>
              );
            })}
          </div>
          {!online && <p className="text-xs text-fg-subtle">{state.networkState === 'unavailable' ? t('projects.code.proxyDown') : t('projects.code.noProxy')}</p>}
        </fieldset>
        {needsDomains(state, capabilities) && (
          <label className="flex flex-col gap-1 text-sm">{t('projects.code.sites')}
            <Input value={domains} disabled={running || !!busy} onChange={(e) => setDomains(e.target.value)} placeholder="registry.npmjs.org, pypi.org" aria-label={t('projects.code.sites')} />
            <span className="text-xs text-fg-subtle">{t('projects.code.sitesHint')}</span>
          </label>
        )}
        <div className="flex flex-wrap items-center gap-2">
          <Button variant="brand" aria-describedby={noHarnesses ? 'code-no-harness-note' : undefined} disabled={!prompt.trim() || !repository || noHarnesses || running || !!busy} onClick={() => void start()}>{busy === 'start' ? t('projects.code.starting') : t('projects.code.startTask')}</Button>
          {noHarnesses && <span className="text-xs text-fg-subtle">{t('projects.code.noHarness')}</span>}
        </div>
        {running && <p role="status" className="text-xs text-fg-subtle">{t('projects.code.onePerProject')}</p>}
        </>}
      </Card>

      <section aria-label={t('projects.code.tasksAria')} className="flex flex-col gap-3">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <div className="min-w-0">
            <h2 className="text-sm font-medium">{t('projects.code.tasks')}</h2>
            <p role="status" className="text-xs text-fg-subtle">{waitingCount > 0 ? t.plural('projects.code.countWaiting', waitingCount) : activeCount > 0 ? t.plural('projects.code.countActive', activeCount) : t.plural('projects.code.countSaved', state.tasks.length)}{state.tasks.some((x) => x.status === 'failed' || x.status === 'interrupted') ? ` · ${t('projects.code.needLook')}` : ''}</p>
          </div>
          <Button size="sm" variant="ghost" disabled={!!busy} onClick={() => void load()}><RefreshCw /> {t('projects.code.refresh')}</Button>
        </div>
        {/* R4-4: a member has no prompt above, so the empty list does not point at one. */}
        {state.tasks.length === 0 && <p data-code-empty className="py-4 text-center text-sm text-fg-subtle">{t(canAct ? 'projects.code.noTasks' : 'projects.code.noTasksMember')}</p>}
        {state.tasks.map((task) => <CodeTaskCard key={task.id} task={task} busy={busy} onDecide={canAct ? decide : undefined} onStop={canAct ? setStopping : undefined} />)}
      </section>

      {canAct && <CodeFeatureRows />}

      {canAct && <AlertDialog open={!!stopping} onOpenChange={(o) => { if (!o) setStopping(null); }}>
        <AlertDialogContent>
          <AlertDialogHeader>
            <AlertDialogTitle>{t('projects.code.stopTitle')}</AlertDialogTitle>
            <AlertDialogDescription>{t('projects.code.stopBody')}</AlertDialogDescription>
          </AlertDialogHeader>
          <AlertDialogFooter>
            <AlertDialogCancel>{t('projects.code.keepRunning')}</AlertDialogCancel>
            <AlertDialogAction onClick={() => stopping && stop(stopping)}>{t('projects.code.stopTask')}</AlertDialogAction>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>}
    </div>
  );
}
