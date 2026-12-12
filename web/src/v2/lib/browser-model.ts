// D10: browser tasks for one project. Pure wording and rules (no React), loaded directly by tests/client/v2-project-browser.test.cjs.
import type { BrowserState, BrowserTask } from '../../shared/browser-api';
import { plainError } from './errors';
import '../i18n/projects';
import { t } from '../i18n';

export const ACTIVE_TASK = new Set<BrowserTask['status']>(['queued', 'running', 'waiting_approval']);
export const isActiveTask = (task: { status: string }): boolean => ACTIVE_TASK.has(task.status as BrowserTask['status']);

export const browserStatus = (s: BrowserTask['status']): string => t(`projects.browser.status.${s}` as const);

/** The domains typed into the box: separated by commas, spaces or new lines; empties and repeats dropped. */
export function parseDomains(text: string): string[] {
  return [...new Set(text.split(/[\s,]+/).map((d) => d.trim()).filter(Boolean))];
}

/** Whether the network proxy that every browser task goes through is ready, and if not, what the person should know. */
export type Egress = { ready: true } | { ready: false; kind: 'unconfigured' | 'unavailable'; text: string; technical: string | null; advice: string | null };
export function egressOf(state: Pick<BrowserState, 'network' | 'networkState'>): Egress {
  if (state.network === true) return { ready: true };
  if (state.networkState === 'unavailable') {
    return { ready: false, kind: 'unavailable', text: t('projects.browser.proxyDown'), technical: null, advice: t('projects.browser.proxyAdvice') };
  }
  return { ready: false, kind: 'unconfigured', text: t('projects.browser.proxyUnavailable'), technical: 'CODE_EGRESS_PORT', advice: null };
}

export const taskTitle = (task: BrowserTask): string => (task.domains ?? []).join(', ') || t('projects.browser.task');
export const taskProblem = (task: BrowserTask): string => {
  const fallback = task.needsReconcile
    ? t('projects.code.needsReconcile')
    : task.status === 'interrupted' ? t('projects.code.restarted') : t('projects.browser.stopped');
  return task.error ? plainError(new Error(task.error), fallback) : (task.needsReconcile ? fallback : '');
};

export const readFailed = (): string => t('projects.browser.readFailed');
export const decisionFailed = (): string => t('projects.code.decisionFailed');
export const staleDecision = (): string => t('projects.code.staleDecision');
export const cancelFailed = (): string => t('projects.browser.cancelFailed');
export const unreadable = (): string => t('projects.code.unreadable');

export function startFailure(err: unknown): string {
  const status = (err as { status?: number } | null)?.status;
  if (status === 403) return t('projects.browser.adminOnly');
  if (status === 409) return t('projects.browser.alreadyOpen');
  if (status === 401) return t('projects.browser.signedOut');
  return plainError(err, t('projects.browser.openFailed'));
}

/** What the browser is asking permission for, in a short phrase. Anything unknown is shown as the action's own name. */
const ACTION_WORDS = new Set(['navigate', 'click', 'type', 'select', 'press', 'upload', 'submit', 'extract', 'screenshot', 'scroll', 'hover', 'wait']);
export const actionWords = (action: string): string => (ACTION_WORDS.has(action) ? t(`projects.browser.action.${action}` as 'projects.browser.action.click') : action);
