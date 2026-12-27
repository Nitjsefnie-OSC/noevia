// The words and the rules of the question that takes the place of the message box in Code. Pure (no React): tests/client/v2-question.test.cjs.
// The rules are TaskApproval.tsx's: the same three answers, the same server checks; "Allow for this task" only where that card offers it.
import type { CodeApproval } from '../../shared/code/api';
import { showDirectionControls } from '../../shared/visible-controls';
import { acceptLabel, isPlan, planParts } from './pipeline-model';
import { pathsIn, shownPath } from './question-path';
import { hasStandingAnswer, isNoChange } from './task-model';
import { SERVER_TEXT, approvalRows, countRows, lineDiff, plainRows, type DiffRow } from './code-diff';
import '../i18n/projects';
import '../i18n/common';
import { t, tPlural } from '../i18n';

/** One change of the call. `known`: with removed and added lines; otherwise the new text as it came, and what was there before isn't known. `cut`: part of it is missing, and the page says so. */
export interface ShownChange { path: string | null; rows: DiffRow[]; known: boolean; cut: boolean; /** The whole new text is empty, and what was there before isn't known: no line to show, so it is said. */ empty?: boolean }

/** The parts of the action itself, whole: what stands above the question. */
export interface ActionParts {
  /** The command, every character. */
  command: string;
  /** What the assistant wrote beside the command: its words, not part of the command. */
  notes: { text: string; cut: boolean }[];
  /** Every file it touches, unless the changes below name them all. */
  paths: string[];
  /** Every change of the call, in its order. */
  changes: ShownChange[];
  /** How many more changes the call holds than are listed. */
  unlisted: number;
  /** What the call carries beyond that, name by name. Only an exact repetition of the command, the path or the texts is left out. */
  rest: [string, string][];
}

const record = (v: unknown): Record<string, unknown> | null => (v && typeof v === 'object' && !Array.isArray(v) ? (v as Record<string, unknown>) : null);
const written = (v: unknown): string => (typeof v === 'string' ? v : JSON.stringify(v, null, 2) ?? String(v));
/** The server cuts either text of an edit at a fixed length and does not say so. */
const maybeCut = (d: NonNullable<CodeApproval['diff']>): boolean => [d.oldText, d.newText].some((x) => typeof x === 'string' && x.length >= SERVER_TEXT);

/** A server that lists every change and says what is cut (noevia#4626). One of its fields is enough to be judged by its rule. */
const saysAll = (a: CodeApproval): boolean => a.changes !== undefined || a.changesTotal !== undefined;
const listOf = (a: CodeApproval): unknown[] => (Array.isArray(a.changes) ? a.changes : []);
/** All that the agent gave of one change is there: its file, its new text, and its old text. `oldText` null says only that it gave none: a new file, or one that exists and
 *  is written anew (Claude Code sends null for every Write). It is whole, and nobody may call the file new. */
function wholeChange(v: unknown): { path: string; oldText: string | null; newText: string } | null {
  const c = record(v);
  return c && typeof c.path === 'string' && c.path !== '' && typeof c.newText === 'string' && (typeof c.oldText === 'string' || c.oldText === null) && c.oldCut === false && c.newCut === false
    ? { path: c.path, oldText: c.oldText, newText: c.newText } : null;
}
const notesOf = (a: CodeApproval): { text: string; cut: boolean }[] => {
  if (a.notes === undefined || a.notes === null) return [];
  // Something that is no note as agreed is shown as it came, and counts as cut.
  return (Array.isArray(a.notes) ? a.notes as unknown[] : [a.notes]).map((v) => { const n = record(v); return typeof n?.text === 'string' ? { text: n.text, cut: n.cut !== false } : { text: written(v), cut: true }; });
};

/** An edit that stands only in the call itself, as pi 0.87 sends every one (core/code-sandbox/pi-acp-bridge.cjs `toolCallFor`: no change is described, the texts are in
 *  `arguments`): `{path, edits: [{oldText, newText}]}`, or `{path, content}` for a whole file. `keys`: what of the call is drawn as lines. Another shape is shown as it came. */
interface CallEdit { path: string; keys: string[]; edits: { oldText: string; newText: string }[] | null; content: string }
function editInCall(a: CodeApproval): CallEdit | null {
  const described = saysAll(a) ? listOf(a).length > 0 || a.changesTotal !== 0 || !Array.isArray(a.changes) : !!a.diff;
  const args = record(a.arguments);
  if (a.action !== 'edit_file' || described || !args) return null;
  const paths = (Array.isArray(a.paths) ? a.paths : []).filter((p) => typeof p === 'string' && p !== '');
  const path = paths.length === 1 ? paths[0] : paths.length === 0 && typeof args.path === 'string' ? args.path : '';
  if (!path) return null;
  const pair = (v: unknown) => { const e = record(v); return e && typeof e.oldText === 'string' && typeof e.newText === 'string' && Object.keys(e).length === 2 ? { oldText: e.oldText, newText: e.newText } : null; };
  if (Array.isArray(args.edits) && !('content' in args)) {
    const edits = args.edits.map(pair);
    return edits.length > 0 && edits.every((e) => e !== null) ? { path, keys: ['edits'], edits, content: '' } : null;
  }
  return typeof args.content === 'string' && !('edits' in args) ? { path, keys: ['content'], edits: null, content: args.content } : null;
}
/** A list of edits in the call of which one lacks a text: nobody can say what it would do. Another assistant's names for the two texts are not judged, only that there is text. */
const editsLackText = (a: CodeApproval): boolean => {
  const edits = record(a.arguments)?.edits;
  return a.action === 'edit_file' && Array.isArray(edits) && (edits.length === 0 || edits.some((v) => {
    const e = record(v);
    return !e || (('oldText' in e || 'newText' in e) && (typeof e.oldText !== 'string' || typeof e.newText !== 'string')) || !textsOf(e).some((x) => x !== '');
  }));
};
/** Only the name of the assistant's own tool for an edit ("edit", "write"): no word for a person, and what it does is said anyway. Of another action it may be all there is. */
export const isToolName = (a: CodeApproval): boolean => { const title = (a.title ?? '').trim(); return a.action === 'edit_file' && title !== '' && (title === a.kind || /^(edit|write)$/.test(title)); };

/** The same question is read several times for one drawing; comparing long texts once is enough. */
const seen = new WeakMap<CodeApproval, ShownChange[]>();
function shownChanges(a: CodeApproval): ShownChange[] {
  const before = seen.get(a);
  if (before) return before;
  const now = compare(a);
  seen.set(a, now);
  return now;
}
/** The new text of a file, whole, with nothing to compare it with. */
const newFile = (path: string, text: string): ShownChange => (text === '' ? { path, rows: [], known: false, cut: false, empty: true } : { path, rows: plainRows(text), known: false, cut: false });
function compare(a: CodeApproval): ShownChange[] {
  const own = editInCall(a);
  if (own) {
    if (!own.edits) return [newFile(own.path, own.content)];
    // Pieces of a file: where in it they stand is not known, so they have no line numbers.
    return own.edits.map((e) => ({ path: own.path, rows: lineDiff(e.oldText, e.newText).map((r) => ({ ...r, before: null, after: null })), known: true, cut: false }));
  }
  if (!saysAll(a)) {
    if (!a.diff) return [];
    const rows = approvalRows(a.diff);
    return [{ path: a.diff.path, rows: rows ?? plainRows(a.diff.newText ?? ''), known: rows !== null, cut: false }];
  }
  return listOf(a).map((v) => {
    const all = wholeChange(v);
    if (all) return all.oldText === null ? newFile(all.path, all.newText) : { path: all.path, rows: lineDiff(all.oldText, all.newText), known: true, cut: false };
    const c = record(v);
    return { path: typeof c?.path === 'string' && c.path !== '' ? c.path : null, rows: typeof c?.newText === 'string' ? plainRows(c.newText) : [], known: false, cut: true };
  });
}

export function actionParts(a: CodeApproval): ActionParts {
  const changes = shownChanges(a);
  const paths = Array.isArray(a.paths) ? a.paths.filter((p) => typeof p === 'string' && p !== '') : [];
  // Only a text that is shown whole counts as said.
  const texts = saysAll(a) ? listOf(a).map(wholeChange).flatMap((c) => (c ? [c.path, c.oldText, c.newText] : []))
    : a.diff ? [a.diff.path, ...(maybeCut(a.diff) ? [] : [a.diff.oldText, a.diff.newText])] : [];
  const said = new Set([a.command, ...texts].filter((x): x is string => typeof x === 'string' && x !== ''));
  const args = record(a.arguments);
  const own = editInCall(a);
  if (own) said.add(own.path);
  const rest: [string, string][] = args ? Object.entries(args).filter(([k, v]) => !own?.keys.includes(k) && !(typeof v === 'string' && said.has(v))).map(([k, v]) => [k, written(v)])
    : a.arguments === null || a.arguments === undefined || a.arguments === '' ? [] : [[t('projects.approval.details'), written(a.arguments)]];
  return {
    command: a.command || '', notes: notesOf(a),
    paths: paths.every((p) => changes.some((c) => c.path === p)) ? [] : paths,
    changes, unlisted: saysAll(a) ? Math.max(0, (typeof a.changesTotal === 'number' ? a.changesTotal : 0) - changes.length) : 0,
    rest,
  };
}

/** Every text anywhere in the call. */
const textsOf = (v: unknown): string[] => (typeof v === 'string' ? [v] : v && typeof v === 'object' ? Object.values(v).flatMap(textsOf) : []);

/** Whether everything the answer would allow is on the screen; if not, there is no Allow. A server that lists every change says what is missing (noevia#4626): then nothing
 *  is guessed. An older one hands over the call itself (`arguments`) uncut, but it cuts the two texts of an edit without saying so, and of several changes it names only
 *  the first. The rule for that one is Security's (review of #4606). */
export function isWhole(a: CodeApproval): boolean {
  // Without a name for what it does, or one of its own to answer, it is no question this page knows.
  if (typeof a.action !== 'string' || !a.action || typeof a.id !== 'string' || !a.id) return false;
  if (a.action === 'review_change') return true; // the change is named by its commits, and shown beside it
  if (a.action === 'approve_plan') return isPlan(a.plan); // all of it is drawn (planParts); the call beside it names only a part
  if (notesOf(a).some((n) => n.cut)) return false;
  if (editsLackText(a)) return false;
  const texts = textsOf(a.arguments);
  const paths = (Array.isArray(a.paths) ? a.paths : []).filter((p) => typeof p === 'string' && p !== '');
  if (saysAll(a)) {
    const all = listOf(a).map(wholeChange);
    if (!Array.isArray(a.changes) || a.changesTotal !== all.length || all.some((c) => c === null)) return false;
    // A file that no change names, beside changes: the call must name it, and hold more than names and those changes.
    const said = new Set([...paths, ...all.flatMap((c) => [c!.path, c!.oldText, c!.newText])]);
    const others = all.length > 0 ? paths.filter((p) => !all.some((c) => c!.path === p)) : [];
    if (others.length > 0 && !(others.every((p) => texts.some((v) => v.includes(p))) && texts.some((v) => v !== '' && !said.has(v)))) return false;
    // No change listed says only that the call described none: an edit must then stand in the call itself, with a text. The server's rule is the same one (code-harness
    // whole.rs), so a file written empty that way can't be allowed: it would answer `not_whole`.
    return enough(a, all.length > 0, all.length > 0 || texts.some((v) => v !== '' && !paths.includes(v)), paths, texts);
  }
  const { diff } = a;
  // Each text that may be cut must stand in the call from its first character on, not just any long text. Old and new often begin alike: then each needs its own.
  const cut = [diff?.oldText, diff?.newText].filter((x): x is string => typeof x === 'string' && x.length >= SERVER_TEXT);
  if (!cut.every((x) => texts.filter((v) => v.startsWith(x)).length >= cut.filter((y) => y === x).length)) return false;
  // Another file than the first change's: the call must name it, and hold more than names and that first change.
  const others = diff ? paths.filter((p) => p !== diff.path) : [];
  if (others.length > 0 && !(others.every((p) => texts.some((v) => v.includes(p))) && texts.some((v) => v !== '' && !paths.includes(v) && v !== diff?.oldText && v !== diff?.newText))) return false;
  return enough(a, !!diff, typeof diff?.newText === 'string' || texts.some((v) => v !== '' && v !== diff?.path && !paths.includes(v)), paths, texts);
}
/** Why there is no Allow: something is missing here; or all is here, and what it would do is to leave a file empty, which the server takes no yes for yet. */
export const whyNotAllowed = (a: CodeApproval): string => {
  const { changes } = actionParts(a);
  return t(changes.length > 0 && changes.every((c) => c.empty) && !notesOf(a).some((n) => n.cut) ? 'projects.code.q.emptyNot' : 'projects.code.q.notWhole');
};
/** What must be there at least, by what is asked. */
function enough(a: CodeApproval, change: boolean, edit: boolean, paths: string[], texts: string[]): boolean {
  switch (a.action) {
    case 'edit_file': return edit;
    case 'execute_command': case 'install_dependency': return !!a.command;
    case 'delete': return !!(a.command || paths.length || change);
    default: return !!(a.command || change || paths.length || texts.length || a.title);
  }
}

/** How many lines the action has on the page. */
export function actionLines(a: CodeApproval): number {
  const lines = (text: string) => (text ? text.split('\n').length : 0);
  // A plan is read field by field: a list has its name on a line of its own, and what makes a step done stands under it.
  if (a.action === 'approve_plan') return planParts(isPlan(a.plan) ? a.plan : a.arguments).reduce((n, p) => n + (p.list ? 1 : 0) + p.items.reduce((m, x) => m + lines(x.text) + lines(x.doneWhen), 0), 0);
  const p = actionParts(a);
  return lines(p.command) + p.notes.reduce((n, x) => n + lines(x.text), 0) + p.changes.reduce((n, c) => n + (c.empty ? 1 : c.rows.length), 0) + p.paths.length + p.rest.reduce((n, [, text]) => n + lines(text), 0);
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
  const { changes, unlisted } = actionParts(a);
  // Every file by name, once; a change without a name leaves the number open.
  const named = unlisted === 0 && changes.every((c) => c.path !== null);
  const paths = named ? [...new Set([...changes.map((c) => c.path as string), ...(Array.isArray(a.paths) ? a.paths.filter(Boolean) : [])])] : [];
  const one = paths.length === 1 ? paths[0] : '';
  const files = (single: 'projects.code.q.change' | 'projects.code.q.delete', many: 'projects.code.q.changeMany' | 'projects.code.q.deleteMany') =>
    (one ? t(single, { path: showDirectionControls(shownPath(a, one).text) }) : paths.length > 1 ? t(many, { count: paths.length }) : '');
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

/** `empty`: the task that asks did nothing at all, so it is not said to have made no change. */
export function questionWords(a: CodeApproval, empty = false): QuestionWords {
  const review = a.action === 'review_change';
  const plan = a.action === 'approve_plan';
  if (review && isNoChange(a)) return { title: t(empty ? 'projects.code.neverBegan' : 'projects.code.noChange'), detail: '', approve: null, decline: t('common.close'), standing: null, whole: true };
  const whole = isWhole(a);
  const { changes } = actionParts(a);
  const standing = !review && !plan && hasStandingAnswer(a);
  const lines = changes.length > 0 && changes.every((c) => c.known) ? countRows(changes.flatMap((c) => c.rows)) : null;
  const detail = !whole ? whyNotAllowed(a) : review ? t(a.merge ? 'projects.approval.advice' : 'projects.code.q.noted')
    : [lines ? tPlural('projects.code.lineCount', lines.added, { removed: lines.removed }) : changes.length > 0 ? t(changes.filter((c) => !c.known).every((c) => c.empty) ? 'projects.code.q.empty' : 'projects.code.q.newText') : '', !review && !plan && pathsIn(a).some((p) => shownPath(a, p).unplaced) ? t('projects.code.q.unplacedNote') : '', !plan && !standing ? t('projects.approval.everyTime') : ''].filter(Boolean).join(' · ');
  return {
    title: titleOf(a), detail, whole, decline: t('projects.approval.decline'),
    approve: !whole ? null : review ? acceptLabel(a) : plan ? t('projects.action.approve_plan') : t('projects.approval.allowOnce'),
    standing: whole && standing ? t('projects.approval.allowTask') : null,
  };
}
