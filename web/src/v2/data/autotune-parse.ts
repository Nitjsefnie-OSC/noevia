// Plain parsing of GET/POST /api/models/autotune* (no imports, so it can be tested alone).
export interface TuneStep { id: string; label: string; status: string }
export type TuneMode = 'fast' | 'long';
export type TuneModes = Record<TuneMode, { defaultSeconds: number; maxSeconds: number }>;
export interface TuneSettings { allowQ5Kv: boolean }
export interface TuneModelRow { model: string; base: string; status: string; mode: string; error: string }
export interface TuneHistoryEntry { at: number; specLabel: string; generation: number | null; kv: string | null; context: number | null }
export interface TuneJob {
  id: string;
  model: string;
  bulk: boolean;
  mode: string;
  status: string;
  phase: string;
  error: string;
  steps: TuneStep[];
  models: { model: string; base: string }[];
  modelDetails: TuneModelRow[];
  queueProgress: { done: number; total: number } | null;
}
export interface TuneStatus {
  job: TuneJob | null;
  history: TuneHistoryEntry[];
  longId: string;
  longHistory: TuneHistoryEntry[];
  settings: TuneSettings | null;
  kvCandidates: string[];
  modes: TuneModes | null;
  /** True only when the server explicitly reports a saved pre-tune snapshot for this model. */
  hasPreTuneSnapshot: boolean;
  /** Millisecond timestamp of the saved pre-tune snapshot, or null when absent/unreported. */
  preTuneSnapshotSavedAt: number | null;
  /** True only when the server explicitly reports the snapshot metadata could not be read. */
  preTuneSnapshotError: boolean;
}
export interface PreTuneSnapshot {
  model: string;
  savedAt: number;
  iniRevision: string;
}
export interface UntunedScan {
  models: string[];
  skipped: { model: string; reason: string }[];
  /** The server leaves models set up by hand and helper files out of every tune. Only its own word counts: without it nothing is started. */
  skipsHandTuned: boolean;
}

const objs = (x: unknown): Record<string, unknown>[] =>
  (Array.isArray(x) ? x : []).filter((i): i is Record<string, unknown> => !!i && typeof i === 'object');

function parseModes(raw: unknown): TuneModes | null {
  if (!raw || typeof raw !== 'object') return null;
  const r = raw as Record<string, unknown>;
  const ok = (m: unknown): m is { defaultSeconds: number; maxSeconds: number } =>
    !!m && typeof m === 'object'
    && Number.isInteger((m as { defaultSeconds?: unknown }).defaultSeconds)
    && Number.isInteger((m as { maxSeconds?: unknown }).maxSeconds);
  return ok(r.fast) && ok(r.long) ? { fast: r.fast, long: r.long } : null;
}

function parseHistory(raw: unknown): TuneHistoryEntry[] {
  return objs(raw).map((h) => ({
    at: typeof h.at === 'number' ? h.at : 0,
    specLabel: String(h.specLabel ?? ''),
    generation: typeof h.generation === 'number' ? h.generation : null,
    kv: typeof h.kv === 'string' && h.kv ? h.kv : null,
    context: typeof h.context === 'number' && Number.isFinite(h.context) ? h.context : null,
  }));
}

export function parseTuneJob(raw: unknown): TuneJob | null {
  if (!raw || typeof raw !== 'object') return null;
  const j = raw as Record<string, unknown>;
  const models = objs(j.models);
  // The current job shape keeps its steps under models[].phases[]; the old top-level `steps` is the fallback.
  const phaseSteps = models.flatMap((m) => objs(m.phases).flatMap((ph) => objs(ph.steps)));
  const steps = phaseSteps.length > 0 ? phaseSteps : objs(j.steps);
  const qp = j.queueProgress && typeof j.queueProgress === 'object' ? (j.queueProgress as Record<string, unknown>) : null;
  const queueProgress = qp && typeof qp.done === 'number' && typeof qp.total === 'number'
    ? { done: qp.done, total: qp.total }
    : null;
  return {
    id: String(j.id ?? ''),
    model: String(j.model ?? ''),
    bulk: j.bulk === true,
    mode: typeof j.mode === 'string' ? j.mode : '',
    status: String(j.status ?? ''),
    phase: String(j.phase ?? ''),
    error: typeof j.error === 'string' ? j.error : '',
    models: models.map((m) => ({
      model: String(m.model ?? ''),
      base: String(m.base ?? ''),
    })),
    modelDetails: models.map((m) => ({
      model: String(m.model ?? ''),
      base: String(m.base ?? ''),
      status: String(m.status ?? ''),
      mode: typeof m.mode === 'string' ? m.mode : '',
      error: typeof m.error === 'string' ? m.error : '',
    })),
    steps: steps
      .map((s) => ({ id: String(s.id ?? s.label ?? ''), label: String(s.label ?? ''), status: String(s.status ?? '') }))
      .filter((s) => s.label),
    queueProgress,
  };
}

export function parseAutotune(v: Record<string, unknown>): TuneStatus {
  const settingsRaw = v.settings && typeof v.settings === 'object' ? (v.settings as Record<string, unknown>) : null;
  const settings = settingsRaw && typeof settingsRaw.allowQ5Kv === 'boolean'
    ? { allowQ5Kv: settingsRaw.allowQ5Kv }
    : null;
  const kvCandidates = Array.isArray(v.kvCandidates)
    ? v.kvCandidates.filter((k): k is string => typeof k === 'string' && k.length > 0)
    : [];
  const hasPreTuneSnapshot = v.hasPreTuneSnapshot === true;
  const preTuneSnapshotSavedAt = typeof v.preTuneSnapshotSavedAt === 'number'
    && Number.isFinite(v.preTuneSnapshotSavedAt)
    && v.preTuneSnapshotSavedAt > 0
    ? v.preTuneSnapshotSavedAt
    : null;
  const preTuneSnapshotError = v.preTuneSnapshotError === true;
  return {
    job: parseTuneJob(v.job),
    history: parseHistory(v.history),
    longId: typeof v.longId === 'string' ? v.longId : '',
    longHistory: parseHistory(v.longHistory),
    settings,
    kvCandidates,
    modes: parseModes(v.modes),
    hasPreTuneSnapshot,
    preTuneSnapshotSavedAt,
    preTuneSnapshotError,
  };
}

export function parseAutotuneSnapshots(v: Record<string, unknown>): PreTuneSnapshot[] {
  return objs(v.snapshots)
    .map((s) => ({
      model: String(s.model ?? ''),
      savedAt: typeof s.savedAt === 'number' && Number.isFinite(s.savedAt) ? s.savedAt : 0,
      iniRevision: typeof s.iniRevision === 'string' ? s.iniRevision : '',
    }))
    .filter((s) => s.model.length > 0);
}

/** Whether these models may be tuned (none named: all the server offers). Its own word is needed, and none of them may be one it skips. */
export const mayTune = (scan: UntunedScan | null, models: readonly string[]): boolean => scan?.skipsHandTuned === true
  && models.every((m) => !!m && !scan.skipped.some((s) => s.model === m && s.reason.trim().toLowerCase() !== 'current tune already applied'));

/** Whether two non-empty model lists name the exact same set of models (order-independent). */
export function sameModelSet(a: readonly string[], b: readonly string[]): boolean {
  const sa = new Set(a.filter((m) => m.length > 0));
  const sb = new Set(b.filter((m) => m.length > 0));
  if (sa.size === 0 || sa.size !== sb.size) return false;
  for (const m of sa) if (!sb.has(m)) return false;
  return true;
}

export function parseUntuned(v: Record<string, unknown>): UntunedScan {
  const models = Array.isArray(v.models)
    ? v.models.filter((m): m is string => typeof m === 'string' && m.length > 0)
    : [];
  const skipped = objs(v.skipped)
    .map((s) => ({ model: String(s.model ?? ''), reason: String(s.reason ?? '') }))
    .filter((s) => s.model.length > 0);
  return { models, skipped, skipsHandTuned: v.skipsHandTuned === true };
}
