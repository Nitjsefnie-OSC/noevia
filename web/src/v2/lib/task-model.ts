import type { CodeApproval, CodeAction, CodeTask } from '../../shared/code/api';
import '../i18n/projects';
import { t } from '../i18n';

// C27: a coding task started from a chat ("Task" mode). Plain wording for the card; pure so it is tested without a page.

export const taskStatus = (s: CodeTask['status'] | 'unreadable'): string => t(`projects.task.status.${s}` as const);

/** What each kind of permission the task asks for means, in the words classic's approval card uses. */
export const KNOWN_ACTIONS: ReadonlySet<string> = new Set(['read_repository', 'edit_file', 'execute_command', 'install_dependency', 'network', 'delete', 'git_push', 'open_browser', 'external_account', 'none', 'review_change', 'approve_plan']);
export const actionLabel = (a: CodeAction): string => t(`projects.action.${a}` as const);
/** What the server notes for itself at the start of every task, under fixed ids (code-harness executor.rs, tool_schemas.rs), and each time his answer wakes one: `harness.config.2`,
 *  `.3`. It is nothing the assistant did, and nothing he can act on. */
const SERVER_STEP = /^(harness\.config(\.\d+)?|executor\.guard)$/;
export const ownSteps = (task: Pick<CodeTask, 'steps'>): CodeTask['steps'] => (task.steps ?? []).filter((s) => !SERVER_STEP.test(s.id));

/** A task that did nothing at all: no step, no word of the assistant, no tool, no command. If it has ended, it did not "make no changes": it never began (noevia#4659). */
export const neverBegan = (task: CodeTask): boolean => ownSteps(task).length === 0 && !task.assistantOutput?.text?.trim() && !task.result?.tools && !task.meta?.messageChunks && !task.meta?.commands
  && !(task.stages ?? []).some((m) => m.to !== 'planned' && m.to !== 'blocked');

/** The task stands in the engine's queue, as the server's gate says it (noevia#4659). Any other `stage` is the server's own word: it is never printed. */
export const waitsForEngine = (task: { status: string; stage?: string | null }): boolean => (task.status === 'running' || task.status === 'queued') && task.stage === 'waiting_engine';
export const engineWords = (): string => t('projects.code.engine.waits');

/** An action by its id, also one a newer server has: never the raw word. */
export const actionName = (id: string): string => (KNOWN_ACTIONS.has(id) ? actionLabel(id as CodeAction) : id.replace(/_/g, ' '));

/** Classic's rule: a delete, a push and a plan are asked every time, so there is no "allow for this task". */
export const hasStandingAnswer = (a: Pick<CodeApproval, 'action'>): boolean => a.action !== 'delete' && a.action !== 'git_push' && a.action !== 'approve_plan' && a.action !== 'review_change';

/** The server's own word that the task made no commits (so there is nothing to accept). */
export function isNoChange(approval: CodeApproval): boolean {
  if (approval.review?.code) return approval.review.code === 'no_change';
  const args = (approval.arguments && typeof approval.arguments === 'object' ? approval.arguments : {}) as { baseSha?: unknown; headSha?: unknown };
  return typeof args.baseSha === 'string' && args.baseSha !== '' && args.baseSha === args.headSha;
}

export { startFailureText } from './task-start-failure';

export const readFailed = (): string => t('projects.task.readFailed');
export const decisionFailed = (): string => t('projects.code.decisionFailed');
export const cancelFailed = (): string => t('projects.task.cancelFailed');
/** Why the server did not take his answer (code-harness service.rs `decide_with`). Only `answered` and `ended` mean that the question is gone; with all the others it goes on
 *  waiting. A code nobody knows here gets the general sentence, never itself. */
const NOT_TAKEN = { answered: 'projects.code.answer.answered', ended: 'projects.code.answer.ended', busy: 'projects.code.answer.busy', work_missing: 'projects.code.answer.workMissing', not_whole: 'projects.code.answer.notWhole' } as const;
export function answerRefused(err: unknown): string {
  const { status, code = '', message } = (err ?? {}) as { status?: number; code?: string; message?: string };
  if (message === 'diary_tainted_external_refused') return t('projects.code.paused');
  if (Object.hasOwn(NOT_TAKEN, code)) return t(NOT_TAKEN[code as keyof typeof NOT_TAKEN]);
  return status === 503 ? t('projects.code.answer.later') : decisionFailed();
}
