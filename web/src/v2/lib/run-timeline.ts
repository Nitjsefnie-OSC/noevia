// Pure rules for one agent run's timeline (redesign 1G slice 07). The steps come only from the server's audit records for that run
// (GET /api/agents/audit, the person's own); nothing is inferred, and no model text is ever part of a record (a model call names its model).
import type { ParsedAuditEntry } from '../data/agents-parse';

export type StepKind = 'start' | 'model' | 'done' | 'failed' | 'cancelled' | 'stopped' | 'held' | 'interrupted' | 'other';

export interface TimelineStep {
  id: number;
  at: number;
  kind: StepKind;
  /** Who acted, as the server recorded it: `user`, `agent` or `system`. */
  actor: string;
  /** The record's outcome word (for a model call: `started`, `ok`, `yielded` or `refused`). */
  outcome: string;
  /** A model call's model id; null otherwise. */
  target: string | null;
  code: string | null;
  action: string;
}

export function timelineStep(e: ParsedAuditEntry): TimelineStep {
  const kind: StepKind = e.action === 'run.start' ? 'start'
    : e.action === 'model.call' ? 'model'
    : e.action === 'run.end' ? (e.outcome === 'done' ? 'done' : 'failed')
    : e.action === 'run.cancel' ? (e.detailCode === 'stop' ? 'stopped' : 'cancelled')
    : e.action === 'reconcile' ? (e.detailCode === 'needs_reconcile' ? 'held' : 'interrupted')
    : 'other';
  return { id: e.id, at: e.at, kind, actor: e.actor, outcome: e.outcome, target: e.target, code: e.detailCode, action: e.action };
}

/** This run's records, oldest first (record ids grow with time). */
export function runTimeline(entries: ParsedAuditEntry[], runId: string): TimelineStep[] {
  const seen = new Set<number>();
  return entries
    .filter((e) => e.runId === runId && !seen.has(e.id) && seen.add(e.id))
    .sort((a, b) => a.id - b.id)
    .map(timelineStep);
}

/** True for a step that went wrong (shown in the danger colour). */
export const stepFailed = (s: TimelineStep): boolean => s.kind === 'failed' || s.kind === 'held' || (s.kind === 'model' && s.outcome === 'refused');
