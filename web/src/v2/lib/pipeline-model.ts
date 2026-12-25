// C27 / D9: the pieces of a planned, audited coding task in plain words: the stage strip, the evidence for a revision, the auditor's checks, the
// reviewer's findings and what accepting a change will do. Pure (no React), loaded directly by tests/client/v2-code-pipeline.test.cjs.
// The server's own text (a gap, a note, the reason a merge is withheld) is shown only where plainError says it reads like a sentence.
import type { CodeApproval, CodeTask, PipelineCheckStatus, PipelineLifecycle, PipelineTests } from '../../shared/code/api';
import { plainError } from './errors';
import '../i18n/projects';
import { t, type V2Key } from '../i18n';

export const MAIN_STAGES: PipelineLifecycle[] = ['planned', 'implementing', 'verifying', 'reviewing', 'changes_requested', 'merged'];
export const stageName = (s: PipelineLifecycle): string => t(`projects.stage.${s}` as const);
export const stageState = (s: 'done' | 'current' | 'pending'): string => t(`projects.stage.state.${s}` as const);

export const shortSha = (sha: string | null | undefined): string => (sha ? sha.slice(0, 7) : '—');
export const shortHash = (hash: string | null | undefined): string => (hash ? hash.slice(0, 12) : '—');

/** A span in words: at most two units ("3 min 4 s", "2 h 5 min"). */
export function formatSpan(ms: number): string {
  const s = Math.round(ms / 1000);
  if (s < 1) return t('projects.span.under');
  if (s < 60) return t('projects.span.s', { s });
  if (s < 3600) return s % 60 ? t('projects.span.minS', { min: Math.floor(s / 60), s: s % 60 }) : t('projects.span.min', { min: Math.floor(s / 60) });
  if (s < 86400) return Math.floor((s % 3600) / 60) ? t('projects.span.hMin', { h: Math.floor(s / 3600), min: Math.floor((s % 3600) / 60) }) : t('projects.span.h', { h: Math.floor(s / 3600) });
  return Math.floor((s % 86400) / 3600) ? t('projects.span.dH', { d: Math.floor(s / 86400), h: Math.floor((s % 86400) / 3600) }) : t('projects.span.d', { d: Math.floor(s / 86400) });
}

/** Time spent in each stage, from the authoritative moves: a stage lasts until the next move; the last one until `updatedAt`. */
export function stageDurations(task: Pick<CodeTask, 'stages' | 'createdAt' | 'updatedAt'>): { spent: Partial<Record<PipelineLifecycle, number>>; visited: Set<PipelineLifecycle> } {
  const moves = task.stages || [];
  const spent: Partial<Record<PipelineLifecycle, number>> = {};
  const visited = new Set<PipelineLifecycle>();
  const add = (stage: PipelineLifecycle, ms: number) => { spent[stage] = (spent[stage] || 0) + Math.max(0, ms); };
  moves.forEach((move, index) => {
    if (index === 0 && move.from) { visited.add(move.from); add(move.from, move.at - task.createdAt); }
    visited.add(move.to);
    add(move.to, (moves[index + 1]?.at ?? task.updatedAt) - move.at);
  });
  return { spent, visited };
}

export interface StripStage { stage: PipelineLifecycle; name: string; state: 'done' | 'current' | 'pending'; time: string }
/** The stage strip of a pipeline task, or null for any other task. `blocked` is added only when the task is or was blocked. */
export function stageStrip(task: CodeTask): StripStage[] | null {
  if (!task.pipeline) return null;
  const moves = task.stages || [];
  const current = task.lifecycle ?? moves[moves.length - 1]?.to ?? 'planned';
  const { spent, visited } = stageDurations(task);
  const stages: PipelineLifecycle[] = current === 'blocked' || visited.has('blocked') ? [...MAIN_STAGES, 'blocked'] : MAIN_STAGES;
  return stages.map((stage) => {
    const state = stage === current ? 'current' : visited.has(stage) ? 'done' : 'pending';
    const ms = spent[stage];
    return { stage, name: stageName(stage), state, time: state !== 'pending' && stage !== 'blocked' && ms !== undefined ? formatSpan(ms) : '' };
  });
}

const CHECK_KEYS: Record<string, V2Key> = {
  'revision-bound': 'projects.check.revisionBound', 'plan-recorded': 'projects.check.planRecorded', 'tests-measured': 'projects.check.testsMeasured', 'completeness-gate': 'projects.check.completenessGate',
  'review-bound': 'projects.check.reviewBound', 'head-unchanged': 'projects.check.headUnchanged', 'nothing-unresolved': 'projects.check.nothingUnresolved',
};
export const checkStatus = (s: PipelineCheckStatus): string => t(`projects.check.status.${s}` as const);
export const checkName = (name: string): string => (CHECK_KEYS[name] ? t(CHECK_KEYS[name]) : name.replace(/[-_]/g, ' '));

export function testsLine(tests: PipelineTests | null | undefined): { verdict: string; passed: boolean | null; detail: string } {
  if (!tests) return { verdict: t('projects.tests.notRun'), passed: null, detail: '' };
  const verdict = tests.passed ? t('projects.tests.passed') : tests.timedOut ? t('projects.tests.timedOut') : t('projects.tests.failed');
  const bits = [typeof tests.exitCode === 'number' ? t('projects.tests.exitCode', { code: tests.exitCode }) : '', typeof tests.durationMs === 'number' ? formatSpan(tests.durationMs) : ''].filter(Boolean);
  return { verdict, passed: tests.passed, detail: bits.join(' · ') };
}

export const severityWord = (s: string): string => (['blocker', 'major', 'minor', 'note'].includes(s) ? t(`projects.severity.${s}` as 'projects.severity.note') : s);

export const verdictLine = (verdict: 'approve' | 'request_changes' | undefined, summary?: string): string =>
  summary ? t(verdict === 'approve' ? 'projects.verdict.approveWith' : 'projects.verdict.changesWith', { summary }) : t(verdict === 'approve' ? 'projects.verdict.approve' : 'projects.verdict.changes');

export const isPipelineCard = (a: Pick<CodeApproval, 'audit' | 'evidence' | 'verdict'>): boolean => !!(a.audit || a.evidence || a.verdict);

/** The button's words: merging into the base branch, or a yes that the server only notes down. Only a merge brings the work into the folder, so only there it is "accept". */
export function acceptLabel(a: CodeApproval): string {
  return a.merge ? t('projects.accept.merge', { into: a.merge.into }) : t('projects.accept.noMerge');
}

/** Why an offered merge is not on this card, in a sentence the person can act on. */
export function withheldText(withheld: NonNullable<CodeApproval['mergeWithheld']>): string {
  if (withheld.code === 'audit_incomplete') return t('projects.withheld.audit');
  if (withheld.code === 'checked_out') return t('projects.withheld.checkedOut');
  if (withheld.code === 'base_moved') return t('projects.withheld.baseMoved');
  return plainError(new Error(withheld.reason), t('projects.withheld.fallback'));
}

/** What accepting will do, in one sentence. */
export function acceptSentence(a: CodeApproval): string {
  const args = (a.arguments && typeof a.arguments === 'object' ? a.arguments : {}) as { branch?: string; headSha?: string };
  const branch = args.branch || t('projects.accept.theBranch');
  return a.merge
    ? t('projects.accept.sentenceMerge', { into: a.merge.into, sha: shortSha(args.headSha), branch })
    : t('projects.accept.sentenceNoMerge', { sha: shortSha(args.headSha), branch });
}
export const changedFileCount = (a: CodeApproval): number => {
  const args = (a.arguments && typeof a.arguments === 'object' ? a.arguments : {}) as { files?: unknown[] };
  return Array.isArray(args.files) ? args.files.length : 0;
};

/** The fields the server asks of every plan (code-pipeline planner.rs `ARTIFACT_KEYS`), in the order they are read. */
export const PLAN_FIELDS = ['goal', 'context', 'constraints', 'investigation', 'steps', 'capabilities', 'approval_boundaries', 'verification', 'completion', 'non_goals'] as const;
export type PlanField = (typeof PLAN_FIELDS)[number];
/** One field of a plan as it is drawn. `field` is null for one this page does not know: it stands under its own `name`. */
export interface PlanPart { field: PlanField | null; name: string; items: { text: string; doneWhen: string }[]; list: boolean }
const isObject = (v: unknown): v is Record<string, unknown> => !!v && typeof v === 'object' && !Array.isArray(v);
const isEmpty = (v: unknown): boolean => v === null || v === undefined || v === '' || (Array.isArray(v) && v.length === 0) || (isObject(v) && Object.keys(v).length === 0);
const asText = (v: unknown): string => (typeof v === 'string' ? v : JSON.stringify(v, null, 2) ?? String(v));
/** A step in the plan's shape and in its place. Anything else about it is not left out: then all of it is shown as it came. */
const stepOf = (v: unknown, i: number): { text: string; doneWhen: string } => (isObject(v) && typeof v.do === 'string' && (v.done_when === undefined || typeof v.done_when === 'string') && (v.n === undefined || v.n === i + 1) && Object.keys(v).every((k) => ['n', 'do', 'done_when'].includes(k))
  ? { text: v.do, doneWhen: v.done_when ?? '' } : { text: asText(v), doneWhen: '' });

/** A plan, field by field. Every field that is not empty is here, also an unknown one or one of another shape: he approves nothing that he cannot read. */
export function planParts(plan: unknown): PlanPart[] {
  if (!isObject(plan)) return [];
  // A record around the plan (`{ plan, planHash }`): the plan's own fields first, then what else it says.
  const { plan: inner, ...around } = plan;
  const fields: [string, unknown][] = isObject(inner) ? [...Object.entries(inner), ...Object.entries(around)] : Object.entries(plan);
  const known = (k: string) => { const at = (PLAN_FIELDS as readonly string[]).indexOf(k); return at < 0 ? PLAN_FIELDS.length : at; };
  return fields.filter(([, v]) => !isEmpty(v)).sort(([a], [b]) => known(a) - known(b)).map(([k, v]) => ({
    field: known(k) < PLAN_FIELDS.length ? (k as PlanField) : null, name: k, list: Array.isArray(v),
    items: Array.isArray(v) ? v.map((x, i) => (k === 'steps' ? stepOf(x, i) : { text: asText(x), doneWhen: '' })) : [{ text: asText(v), doneWhen: '' }],
  }));
}
/** What makes it a plan at all: something it is for, or something to do. */
export const isPlan = (plan: unknown): boolean => planParts(plan).some((p) => p.field === 'goal' || p.field === 'steps');
