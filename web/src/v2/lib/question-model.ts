// The words and the rules of the question that takes the place of the message box in Code. Pure (no React): tests/client/v2-question.test.cjs.
// The rules are TaskApproval.tsx's: the same three answers, the same server checks; "Allow for this task" only where that card offers it.
import type { CodeApproval } from '../../shared/code/api';
import { showDirectionControls } from '../../shared/visible-controls';
import { acceptLabel, isPipelineCard, isPlan } from './pipeline-model';
import { hasStandingAnswer, isNoChange } from './task-model';
import { SERVER_TEXT, approvalRows, countRows, plainRows, type DiffRow } from './code-diff';
import '../i18n/projects';
import '../i18n/common';
import { t, tPlural } from '../i18n';

/** The parts of the action itself, whole: what stands above the question. */
export interface ActionParts {
  /** The command, every character. */
  command: string;
  /** Every file it touches, unless the change below names the only one. */
  paths: string[];
  /** The edit. `known`: with removed and added lines; otherwise the new text as it came. */
  change: { path: string; rows: DiffRow[]; known: boolean } | null;
  /** What the call carries beyond that, name by name. Only an exact repetition of the command, the path or the texts is left out. */
  rest: [string, string][];
}

const record = (v: unknown): Record<string, unknown> | null => (v && typeof v === 'object' && !Array.isArray(v) ? (v as Record<string, unknown>) : null);
const written = (v: unknown): string => (typeof v === 'string' ? v : JSON.stringify(v, null, 2) ?? String(v));
/** The server cuts either text of an edit at a fixed length and does not say so. */
const maybeCut = (d: NonNullable<CodeApproval['diff']>): boolean => [d.oldText, d.newText].some((x) => typeof x === 'string' && x.length >= SERVER_TEXT);

export function actionParts(a: CodeApproval): ActionParts {
  const diff = a.diff;
  const rows = approvalRows(diff);
  const paths = Array.isArray(a.paths) ? a.paths.filter((p) => typeof p === 'string' && p !== '') : [];
  const said = new Set([a.command, diff?.path, diff && !maybeCut(diff) ? diff.oldText : null, diff && !maybeCut(diff) ? diff.newText : null].filter((x): x is string => typeof x === 'string' && x !== ''));
  const args = record(a.arguments);
  const rest: [string, string][] = args ? Object.entries(args).filter(([, v]) => !(typeof v === 'string' && said.has(v))).map(([k, v]) => [k, written(v)])
    : a.arguments === null || a.arguments === undefined || a.arguments === '' ? [] : [[t('projects.approval.details'), written(a.arguments)]];
  return {
    command: a.command || '',
    paths: diff && paths.length === 1 && paths[0] === diff.path ? [] : paths,
    change: diff ? { path: diff.path, rows: rows ?? plainRows(diff.newText ?? ''), known: rows !== null } : null,
    rest,
  };
}

/** Every text anywhere in the call. */
const textsOf = (v: unknown): string[] => (typeof v === 'string' ? [v] : v && typeof v === 'object' ? Object.values(v).flatMap(textsOf) : []);

/** Whether everything the answer would allow is on the screen; if not, there is no Allow. The server hands over the call itself (`arguments`) uncut, but it cuts the
 *  two texts of an edit without saying so, and of several changes it names only the first. The rule is Security's (review of #4606). */
export function isWhole(a: CodeApproval): boolean {
  // Without a name for what it does, or one of its own to answer, it is no question this page knows.
  if (typeof a.action !== 'string' || !a.action || typeof a.id !== 'string' || !a.id) return false;
  if (a.action === 'review_change') return true; // the change is named by its commits, and shown beside it
  if (a.action === 'approve_plan') return isPlan(a.plan); // all of it is drawn (planParts); the call beside it names only a part
  const { diff } = a;
  const texts = textsOf(a.arguments);
  const paths = (Array.isArray(a.paths) ? a.paths : []).filter((p) => typeof p === 'string' && p !== '');
  // Each text that may be cut must stand in the call from its first character on, not just any long text. Old and new often begin alike: then each needs its own.
  const cut = [diff?.oldText, diff?.newText].filter((x): x is string => typeof x === 'string' && x.length >= SERVER_TEXT);
  if (!cut.every((x) => texts.filter((v) => v.startsWith(x)).length >= cut.filter((y) => y === x).length)) return false;
  // Another file than the first change's: the call must name it, and hold more than names and that first change.
  const others = diff ? paths.filter((p) => p !== diff.path) : [];
  if (others.length > 0 && !(others.every((p) => texts.some((v) => v.includes(p))) && texts.some((v) => v !== '' && !paths.includes(v) && v !== diff?.oldText && v !== diff?.newText))) return false;
  switch (a.action) {
    case 'edit_file': return typeof diff?.newText === 'string' || texts.some((v) => v !== '' && v !== diff?.path && !paths.includes(v));
    case 'execute_command': case 'install_dependency': return !!a.command;
    case 'delete': return !!(a.command || paths.length || diff);
    default: return !!(a.command || diff || paths.length || texts.length || a.title);
  }
}

/** How many lines the action has on the page. */
export function actionLines(a: CodeApproval): number {
  const p = actionParts(a);
  const lines = (text: string) => (text ? text.split('\n').length : 0);
  return lines(p.command) + (p.change?.rows.length ?? 0) + p.paths.length + p.rest.reduce((n, [, text]) => n + lines(text), 0);
}

export interface QuestionWords {
  title: string;
  detail: string;
  /** Null: there is nothing to allow (no change, or the action cannot be shown whole). */
  approve: string | null;
  decline: string;
  /** "Allow for this task", where the card offers it. */
  standing: string | null;
  whole: boolean;
}

function titleOf(a: CodeApproval): string {
  const paths = Array.isArray(a.paths) ? a.paths.filter(Boolean) : [];
  const one = a.diff && paths.every((p) => p === a.diff!.path) ? a.diff.path : paths.length === 1 && !a.diff ? paths[0] : '';
  const files = (single: 'projects.code.q.change' | 'projects.code.q.delete', many: 'projects.code.q.changeMany' | 'projects.code.q.deleteMany') =>
    (one ? t(single, { path: showDirectionControls(one) }) : paths.length > 1 ? t(many, { count: paths.length }) : '');
  switch (a.action) {
    case 'edit_file': return files('projects.code.q.change', 'projects.code.q.changeMany') || t('projects.code.q.edit');
    case 'delete': return files('projects.code.q.delete', 'projects.code.q.deleteMany') || t('projects.code.q.remove');
    case 'execute_command': return t('projects.code.q.run');
    case 'install_dependency': return t('projects.code.q.install');
    case 'network': return t('projects.code.q.network');
    case 'git_push': return t('projects.code.q.push');
    case 'read_repository': return t('projects.code.q.read');
    case 'open_browser': return t('projects.code.q.browser');
    case 'external_account': return t('projects.code.q.account');
    case 'review_change': return t('projects.code.q.accept');
    case 'approve_plan': return t('projects.code.q.plan');
    default: return t('projects.code.q.anything');
  }
}

export function questionWords(a: CodeApproval): QuestionWords {
  const review = a.action === 'review_change';
  const plan = a.action === 'approve_plan';
  if (review && isNoChange(a)) return { title: t('projects.code.noChange'), detail: '', approve: null, decline: t('common.close'), standing: null, whole: true };
  const whole = isWhole(a);
  const change = actionParts(a).change;
  const standing = !review && !plan && hasStandingAnswer(a);
  const lines = change?.known ? countRows(change.rows) : null;
  const detail = !whole ? t('projects.code.q.notWhole') : review ? t('projects.approval.advice')
    : [lines ? tPlural('projects.code.lineCount', lines.added, { removed: lines.removed }) : change ? t('projects.code.q.newText') : '', !plan && !standing ? t('projects.approval.everyTime') : ''].filter(Boolean).join(' · ');
  return {
    title: titleOf(a), detail, whole, decline: t('projects.approval.decline'),
    approve: !whole ? null : review ? (isPipelineCard(a) ? acceptLabel(a) : t('projects.code.q.acceptDo')) : plan ? t('projects.action.approve_plan') : t('projects.approval.allowOnce'),
    standing: whole && standing ? t('projects.approval.allowTask') : null,
  };
}
