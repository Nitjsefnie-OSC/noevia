// The Code tab and the header's active-tasks line. Pure wording and rules (no React), loaded directly by
// tests/client/v2-project-code.test.cjs and v2-code-pipeline.test.cjs.
import type { CodeAction, CodeChanges, CodeState, CodeTask, NetworkActivity, PreparationMode } from '../../shared/code/api';
import type { ActiveTask } from '../../shared/code/active-tasks';
import { plainError } from './errors';
import { actionName, engineWords, neverBegan, waitsForEngine } from './task-model';
export { actionName };
import { formatSpan } from './pipeline-model';
import '../i18n/projects';
import { t, tPlural } from '../i18n';
import { formatCount } from '../i18n/format';

export const ACTIVE_CODE = new Set<CodeTask['status']>(['queued', 'running', 'waiting_approval']);
export const isActiveCode = (task: { status: string }): boolean => ACTIVE_CODE.has(task.status as CodeTask['status']);


/** A pipeline task stopped by one of its own checks is "Blocked"; a finished task whose change nobody accepted must not read as plainly finished. */
export function taskBlocked(task: CodeTask): boolean { return task.status === 'failed' && task.lifecycle === 'blocked'; }
export function taskNotAccepted(task: CodeTask): boolean {
  return task.status === 'completed' && task.review?.code !== 'no_change' && (task.result?.review ? !task.result.review.accepted : task.result?.pipeline === true && task.result.accepted === false);
}

export function taskOutcome(task: CodeTask): string {
  const startedAgent = (task.stages || []).some((m) => m.to === 'implementing');
  if (task.status === 'waiting_approval') return task.approval ? t('projects.code.waitingFor', { action: actionName(task.approval.action) }) : t('projects.code.status.waiting_approval');
  if (taskNotAccepted(task)) return t('projects.code.finishedNotAccepted');
  if (task.status === 'completed' && neverBegan(task)) return t('projects.code.ended');
  if (task.status === 'completed') return task.result?.tools ? tPlural('projects.code.finishedAfter', task.result.tools) : t('projects.code.status.completed');
  if (taskBlocked(task)) return startedAgent ? t('projects.code.blockedFinish') : t('projects.code.blockedBefore');
  if (task.status === 'failed') return t('projects.code.status.failed');
  if (task.status === 'cancelled') return t('projects.code.status.cancelled');
  if (task.status === 'interrupted') return t('projects.code.interruptedBefore');
  return waitsForEngine(task) ? engineWords() : task.status === 'queued' ? t('projects.code.status.queued') : t('projects.code.working');
}
export function elapsedText(task: Pick<CodeTask, 'status' | 'createdAt' | 'updatedAt'>, now = Date.now()): string {
  const end = isActiveCode(task) ? now : task.updatedAt;
  return t('projects.code.elapsed', { span: formatSpan(Math.max(0, end - task.createdAt)) });
}
export const taskTitle = (task: CodeTask): string => task.task || task.branch || t('projects.code.task');
export const taskProblem = (task: CodeTask): string => {
  const fallback = task.needsReconcile
    ? t('projects.code.needsReconcile')
    : task.status === 'interrupted' ? t('projects.code.restarted') : t('projects.task.stopped');
  return task.error ? plainError(new Error(task.error), fallback) : (task.needsReconcile ? fallback : '');
};
export const capabilityLine = (task: CodeTask): string => [task.branch, (task.capabilities ?? []).map((a) => actionName(a)).join(' · ')].filter(Boolean).join(' · ') || t('projects.code.readOnly');

export function resultLine(task: CodeTask): string {
  const r = task.result;
  if (!r) return '';
  const tools = r.tools ?? 0;
  return t('projects.code.resultLine', { calls: tPlural('projects.code.toolCalls', tools), allowed: r.allowed ?? 0, refused: r.refused ?? 0, denied: r.denied ?? 0 });
}
export function networkLines(n: NetworkActivity | undefined): { none: boolean; reached: string; refused: string } | null {
  if (!n) return null;
  if (!n.hosts.length) return { none: true, reached: '', refused: '' };
  const fmt = (list: NetworkActivity['hosts'], key: 'allowed' | 'refused') => list.filter((h) => h[key]).map((h) => `${h.host} (${h[key]})`).join(' · ');
  return { none: false, reached: fmt(n.hosts, 'allowed'), refused: fmt(n.hosts, 'refused') };
}
/** What the harness reported, in one line; the limits it did not report are listed apart. */
export function metaLine(meta: NonNullable<CodeTask['meta']>): string {
  return [
    meta.usage?.total != null ? t('projects.code.tokens', { count: formatCount(meta.usage.total, undefined, 0) }) : '',
    meta.context ? t('projects.code.context', { percent: Math.round(meta.context.percent), size: formatCount(meta.context.size, undefined, 0) }) : '',
    meta.commands ? `${tPlural('projects.code.commands', meta.commands)}${meta.failedCommands ? t('projects.code.failedCommands', { count: meta.failedCommands }) : ''}` : '',
  ].filter(Boolean).join(' · ');
}
export function reviewDecision(task: CodeTask): string {
  const d = task.result?.review;
  if (!d || !task.review || neverBegan(task)) return '';
  return d.accepted ? t('projects.code.accepted') : task.review.code === 'no_change' ? t('projects.code.noChange') : d.decision === 'timeout' ? t('projects.code.timeout') : t('projects.code.notAcceptedSentence');
}

// ── Starting a task ──────────────────────────────────────────────────────────────────────────

export const needsNetwork = (a: CodeAction): boolean => a === 'network' || a === 'install_dependency';
export const needsDomains = (state: Pick<CodeState, 'network'>, capabilities: readonly CodeAction[]): boolean => state.network === true && capabilities.some(needsNetwork);

export function prepWords(mode: Pick<PreparationMode, 'id' | 'label' | 'reason'> | undefined): { label: string; reason: string } {
  if (!mode) return { label: '', reason: '' };
  if (mode.id === 'direct') return { label: t('projects.code.prepDirect'), reason: t('projects.code.prepDirectWhy') };
  if (mode.id === 'planner') return { label: t('projects.code.prepPlanner'), reason: t('projects.code.prepPlannerWhy') };
  return { label: plainError(new Error(mode.label), mode.id), reason: plainError(new Error(mode.reason), '') };
}
/** An assistant's own short name, so that two of them can be told apart. Anything that does not read as a name gets the general word. */
export const harnessLabel = (h: { id: string; label: string }): string => (h.id !== 'pi' && /^[\p{L}\p{N}][\p{L}\p{N} .+_-]{0,39}$/u.test(h.label.trim()) ? h.label.trim() : t('projects.code.assistant'));

export const startFailed = (): string => t('projects.code.startFailed');
export const readFailed = (): string => t('projects.code.readFailed');
export const staleDecision = (): string => t('projects.code.staleDecision');
export const decisionFailed = (): string => t('projects.code.decisionFailed');
export const cancelFailed = (): string => t('projects.code.cancelFailed');
/** The server's refusal while the Diary is locked for anything that leaves it (egress.rs): not a question of who you are. */
export const isPausedRefusal = (err: unknown): boolean => (err as { message?: unknown } | null)?.message === 'diary_tainted_external_refused';
export const codePaused = (): string => t('projects.code.paused');
export function startFailure(err: unknown): string {
  if (isPausedRefusal(err)) return codePaused();
  const status = (err as { status?: number } | null)?.status;
  if (status === 403) return t('projects.code.adminOnly');
  if (status === 409) return t('projects.code.alreadyRunning');
  if (status === 401) return t('projects.code.signedOut');
  return plainError(err, startFailed());
}
export function domainList(text: string): string[] { return [...new Set(text.split(/[\s,]+/).map((d) => d.trim()).filter(Boolean))]; }

// ── The active-tasks line in the header (classic's ActiveCodeTasks) ──────────────────────────

/** The line's summary: how many tasks are active and how many wait for the person. Null when there is nothing to say. */
export function activeSummary(tasks: readonly ActiveTask[]): string | null {
  if (!tasks.length) return null;
  const waiting = tasks.filter((t) => t.status === 'waiting_approval').length;
  if (waiting) return tPlural('projects.code.needDecision', waiting);
  return tPlural('projects.code.running', tasks.length);
}
export function activeRow(task: ActiveTask): string {
  if (task.status === 'waiting_approval') return task.approvalAction ? t('projects.code.waitingFor', { action: actionName(task.approvalAction) }) : t('projects.code.status.waiting_approval');
  return waitsForEngine(task) ? engineWords() : (task.status === 'queued' ? t('projects.code.status.queued') : t('projects.code.status.running'));
}

/** What a task that did not simply finish says on its row, in place of the project. */
export function rowEnd(status: CodeTask['status'], project: string): string {
  return status === 'failed' ? t('projects.code.rowFailed') : status === 'interrupted' ? t('projects.code.rowInterrupted') : status === 'cancelled' ? t('projects.code.rowStopped') : project;
}
/** The server keeps the first 120 characters of a message as the task's name, and nothing more of it. */
export const isMessageStart = (task: Pick<CodeTask, 'task'>): boolean => (task.task?.length ?? 0) >= 120;
/** That a task has a way out to the network, and where to. */
export const wayOut = (sites: readonly string[]): string => `${t('projects.code.may.network')}${sites.length === 0 ? '' : `: ${sites.length === 1 ? sites[0] : tPlural('projects.code.sitesCount', sites.length)}`}`;
/** Where the work of a stopped task lies. The next one starts from the folder as it is, and only a merge puts a finished task's work into it (hub lanes/ui/PLAN-code-import.md, 7).
 *  Nothing is said where nobody can tell whether there is work: the changes were not read, or there are none. */
export function whereWorkLies(task: CodeTask, changes: CodeChanges | null): string {
  if (isActiveCode(task) || !changes) return '';
  if (task.lifecycle === 'merged' || task.result?.merged === true) return t('projects.code.workTaken');
  return (changes.available ? changes.files.length > 0 : changes.code === 'too_large') ? t('projects.code.workStays') : '';
}
/** Why a stopped task shows no changes. */
export function changesMissing(code: string): string {
  if (code === 'no_change') return t('projects.code.changesNone');
  if (code === 'not_released') return t('projects.code.changesLater');
  if (code === 'too_large') return t('projects.code.changesTooLarge');
  return t('projects.code.changesGone');
}
