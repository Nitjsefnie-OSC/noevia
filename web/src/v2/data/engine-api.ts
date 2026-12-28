import { apiFetch, fetchInstalledModels } from '../../shared/api';
import { invalidateModelReads } from '../../shared/model-reads';
import { isPending } from '../../shared/model-residency';
import {
  mayTune, sameModelSet,
  parseAutotune, parseAutotuneSnapshots, parseTuneJob, parseUntuned,
  type PreTuneSnapshot, type TuneJob, type TuneMode, type TuneStatus, type UntunedScan,
} from './autotune-parse';
import { parseModelEstimate, type EstimateInputs } from './model-estimate';
import { mm } from '../../shared/models/mm';
import { repoChoices, sectionFor, type RepoChoice } from './hf-paste';
import { t } from '../i18n';
import '../i18n/engine';

// Engine tabs on the existing routes: download jobs (/api/model-manager/downloads, administrators),
// auto-tune (/api/models/autotune*, administrators), model memory estimate (/api/models/estimate,
// administrators), and inference machines (/api/models/machines, administrators).

export class EngineAccessError extends Error {
  constructor(readonly status: number, readonly code?: string) {
    super(status === 403 || status === 401 ? t('engine.api.adminOnly') : t('engine.api.answered', { status: String(status) }));
  }
}

/** `absent`: statuses that mean "this server has no such route", thrown as EngineAccessError whatever the body says. */
async function readJson(path: string, init?: RequestInit, absent?: number | readonly number[]): Promise<Record<string, unknown>> {
  const r = await apiFetch(path, init);
  const v = (await r.json().catch(() => ({}))) as Record<string, unknown>;
  const absentList = absent == null ? [] : (Array.isArray(absent) ? absent : [absent]);
  if (!r.ok) {
    const code = typeof v.code === 'string' ? v.code : undefined;
    throw typeof v.error === 'string' && r.status !== 403 && r.status !== 401 && !absentList.includes(r.status)
      ? Object.assign(new Error(v.error), { status: r.status, code })
      : new EngineAccessError(r.status, code);
  }
  return v;
}

/** POST helper for autotune & estimate routes: always throws EngineAccessError (status + stable code, never raw server words). */
async function callEngineRoute(path: string, init?: RequestInit): Promise<Record<string, unknown>> {
  const r = await apiFetch(path, init);
  const v = (await r.json().catch(() => ({}))) as Record<string, unknown>;
  if (!r.ok) {
    const code = typeof v.code === 'string' ? v.code : undefined;
    throw new EngineAccessError(r.status, code);
  }
  return v;
}

/** `bytes` is the job's total size and `done` what is on disk so far, both as the model service counts them (null: it did not say). */
export interface DownloadJob {
  id: string; repo: string; filename: string; status: string; error: string | null;
  pct: number; speedH: string; etaH: string; bytes: number | null; done: number | null;
  startedAt?: number | null; completedAt?: number | null;
}
const byteCount = (v: unknown) => (typeof v === 'number' && Number.isFinite(v) && v >= 0 ? v : null);
const tsCount = (v: unknown) => (typeof v === 'number' && Number.isFinite(v) && v > 0 ? v : null);

export async function fetchDownloadJobs(): Promise<DownloadJob[]> {
  const v = await readJson('/api/model-manager/downloads');
  const jobs = Array.isArray(v.jobs) ? v.jobs : [];
  return jobs.filter((j): j is Record<string, unknown> => !!j && typeof j === 'object').map((j) => ({
    id: String(j.id ?? ''), repo: String(j.repo ?? ''), filename: String(j.filename ?? ''), status: String(j.status ?? ''),
    error: typeof j.error === 'string' ? j.error : null, pct: typeof j.pct === 'number' ? j.pct : 0,
    speedH: typeof j.speedH === 'string' ? j.speedH : '', etaH: typeof j.etaH === 'string' ? j.etaH : '',
    bytes: byteCount(j.bytes) || null, done: byteCount(j.downloaded),
    startedAt: tsCount(j.startedAt), completedAt: tsCount(j.completedAt),
  })).filter((j) => j.id);
}

export async function cancelDownloadJob(id: string): Promise<void> {
  // An empty JSON object as the body, as the classic Models page sent it (the server reads a body on every POST).
  await readJson(`/api/model-manager/downloads/${encodeURIComponent(id)}/cancel`, { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: '{}' });
}

export type { PreTuneSnapshot, TuneJob, TuneMode, TuneModes, TuneSettings, TuneStep, TuneStatus, UntunedScan } from './autotune-parse';
export type { EstimateInputs } from './model-estimate';

/** Null when the server has no auto-tune route (404): the page says it is not available yet. */
export async function fetchAutotuneStatus(model: string): Promise<TuneStatus | null> {
  try { return parseAutotune(await readJson(`/api/models/autotune?model=${encodeURIComponent(model)}`, undefined, 404)); }
  catch (e) { if (e instanceof EngineAccessError && e.status === 404) return null; throw e; }
}

/** Untuned chat models and skipped models (GET /api/models/autotune/untuned). Null on 404. */
export async function fetchUntunedModels(): Promise<UntunedScan | null> {
  try { return parseUntuned(await callEngineRoute('/api/models/autotune/untuned')); }
  catch (e) { if (e instanceof EngineAccessError && e.status === 404) return null; throw e; }
}

/** A tune that was not sent, because the server does not say that it leaves hand-made settings alone (tune-guard.ts). */
export class HandTunedError extends Error {}

/** A bulk untuned start that was not sent, because the server's untuned list changed since the question opened. */
export class UntunedListChangedError extends Error {}

/** Asked again in the moment of the press: what the page saw a minute ago may have changed. In doubt nothing starts. */
export async function assertMayTune(models: readonly string[]): Promise<void> {
  if (!mayTune(await fetchUntunedModels().catch(() => null), models)) throw new HandTunedError();
}

/** Start an auto-tune for one model or all untuned chat models (POST /api/models/autotune). */
export async function startAutotune(body: {
  model?: string;
  untuned?: boolean;
  expectedModels?: readonly string[];
  confirmPause: true;
  mode?: TuneMode;
  promptBudgetSeconds?: number;
}): Promise<TuneJob> {
  const { expectedModels, ...payload } = body;
  await assertMayTune(payload.model ? [payload.model] : []);
  if (payload.untuned && expectedModels !== undefined) {
    const fresh = await fetchUntunedModels().catch(() => null);
    if (!fresh || !mayTune(fresh, expectedModels) || !sameModelSet(fresh.models, expectedModels)) {
      throw new UntunedListChangedError();
    }
  }
  const v = await callEngineRoute('/api/models/autotune', {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify(payload),
  });
  const job = parseTuneJob(v);
  if (!job) throw new EngineAccessError(502);
  return job;
}

/** Save per-model auto-tune settings (POST /api/models/autotune/settings); returns server-confirmed TuneStatus. */
export async function saveAutotuneSettings(model: string, allowQ5Kv: boolean): Promise<TuneStatus> {
  const v = await callEngineRoute('/api/models/autotune/settings', {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ model, allowQ5Kv }),
  });
  return parseAutotune(v);
}

/** Cancel the running auto-tune (POST /api/models/autotune/cancel). */
export async function cancelAutotune(): Promise<TuneJob> {
  const v = await callEngineRoute('/api/models/autotune/cancel', {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: '{}',
  });
  const job = parseTuneJob(v);
  if (!job) throw new EngineAccessError(502);
  return job;
}

/** Resume an interrupted, cancelled, or failed auto-tune (POST /api/models/autotune/resume). */
export async function resumeAutotune(models: readonly string[]): Promise<TuneJob> {
  if (models.length === 0) throw new HandTunedError();
  await assertMayTune(models);
  const v = await callEngineRoute('/api/models/autotune/resume', {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ confirmPause: true }),
  });
  const job = parseTuneJob(v);
  if (!job) throw new EngineAccessError(502);
  return job;
}

/** List models that have a saved pre-tune snapshot (GET /api/models/autotune/snapshots). Null on 404. */
export async function fetchAutotuneSnapshots(): Promise<PreTuneSnapshot[] | null> {
  try { return parseAutotuneSnapshots(await callEngineRoute('/api/models/autotune/snapshots')); }
  catch (e) { if (e instanceof EngineAccessError && e.status === 404) return null; throw e; }
}

export interface RestoreTuneResult {
  restored: boolean;
  model: string;
  revision: string;
  savedAt: number | null;
}

/** Put back a model's pre-tune settings from its saved snapshot (POST /api/models/autotune/restore). */
export async function restoreTune(model: string): Promise<RestoreTuneResult> {
  const v = await callEngineRoute('/api/models/autotune/restore', {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ model }),
  });
  return {
    restored: v.restored === true,
    model: typeof v.model === 'string' ? v.model : model,
    revision: typeof v.revision === 'string' ? v.revision : '',
    savedAt: typeof v.savedAt === 'number' && Number.isFinite(v.savedAt) && v.savedAt > 0 ? v.savedAt : null,
  };
}

/** Dismiss a finished auto-tune result (POST /api/models/autotune/clear). */
export async function clearAutotune(): Promise<{ cleared: boolean }> {
  const v = await callEngineRoute('/api/models/autotune/clear', {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: '{}',
  });
  return { cleared: v.cleared === true };
}

/** Server-backed "Will it fit?" memory estimate inputs (GET /api/models/estimate?model=). Null on 404 or 501. */
export async function fetchModelEstimate(model: string): Promise<EstimateInputs | null> {
  try {
    const v = await callEngineRoute(`/api/models/estimate?model=${encodeURIComponent(model)}`);
    return parseModelEstimate(v);
  } catch (e) {
    if (e instanceof EngineAccessError && (e.status === 404 || e.status === 501)) return null;
    throw e;
  }
}

// ---------- Get a model: a pasted repository, its files, and starting the download ----------
// The model service's own routes (the classic Download tab used them): `search/repo?repo=` lists a repository's files with their size,
// quant and whether they fit this server; POST `downloads` queues one ({ repo, path } or { repo, shardBase } or { url, filename });
// a finished GGUF becomes a model once `sections/<name>/safe-defaults` writes its settings and the engine re-reads them.

export interface RepoPreview { repo: string; choices: RepoChoice[]; gated: boolean }

/** A refusal from the model service: its HTTP status and stable code, never its words. */
export class GetModelError extends Error {
  constructor(readonly status: number, readonly code?: string) { super(`HTTP ${status}`); }
}
const mmFailure = (e: unknown) => {
  const status = (e as { status?: number })?.status ?? 0;
  return new GetModelError(status, (e as { code?: string })?.code ?? (status === 429 ? 'rateLimited' : undefined));
};

export type HubRefusal = 'repoUnavailable' | 'rateLimited' | 'hubUnreachable';
/** What the hub's refusal (the service passes its words on) was: no such repository or a private one, too many requests, or no answer at
 *  all. The words are only read here, never shown. */
export function hubRefusal(error: string): HubRefusal {
  if (/\b429\b|rate.?limit|too many requests/i.test(error)) return 'rateLimited';
  if (/\b(401|403|404)\b|not.?found|private|gated|unauthori[sz]ed|forbidden|does not exist|no such/i.test(error)) return 'repoUnavailable';
  return 'hubUnreachable';
}

export async function fetchRepoPreview(repo: string): Promise<RepoPreview> {
  let v: { repo?: unknown; groups?: unknown; gated?: unknown; error?: unknown };
  try { v = await mm(`search/repo?repo=${encodeURIComponent(repo)}`); } catch (e) { throw mmFailure(e); }
  // The service answers 200 with `error` when the hub refused: that is not an empty repository. Which refusal it was decides the sentence.
  if (typeof v.error === 'string' && v.error) throw new GetModelError(404, hubRefusal(v.error));
  return { repo: typeof v.repo === 'string' && v.repo ? v.repo : repo, choices: repoChoices(v.groups), gated: typeof v.gated === 'string' ? !!v.gated : v.gated === true };
}

/** Queue a download. Resolves with what the service queued (a vision projector may come along). */
export async function startDownload(body: Record<string, unknown>): Promise<string[]> {
  try {
    const v = await mm<{ queued?: unknown }>('downloads', { body: { ...body, target: '' } });
    return Array.isArray(v.queued) ? v.queued.filter((q): q is string => typeof q === 'string') : [];
  } catch (e) { throw mmFailure(e); }
}

/** Where downloads go and how much room is left there (null: the service did not say). */
export async function fetchModelsDir(): Promise<{ path: string | null; free: number | null }> {
  try {
    const v = await mm<{ modelsDir?: { path?: unknown; disk?: { free?: unknown } | null } }>('overview');
    const free = v.modelsDir?.disk?.free;
    return { path: typeof v.modelsDir?.path === 'string' && v.modelsDir.path ? v.modelsDir.path : null, free: typeof free === 'number' && Number.isFinite(free) ? free : null };
  } catch { return { path: null, free: null }; }
}
export const fetchFreeSpace = async (): Promise<number | null> => (await fetchModelsDir()).free;

/** The model files in the models folder that have no settings yet (the model service's `sections` read, as classic's Configure tab uses it). */
export async function fetchUnregistered(): Promise<string[]> {
  const v = await mm<{ unregistered?: unknown }>('sections');
  return Array.isArray(v.unregistered) ? v.unregistered.filter((n): n is string => typeof n === 'string') : [];
}

export type SetUpResult = 'ready' | 'afterUnload' | 'savedNoReload' | 'existsReady' | 'exists' | 'removed' | 'busy' | 'failed';
const setupInFlight = new Map<string, Promise<SetUpResult>>();

/** Give a finished download safe starting settings once, then have the engine re-read its model list without unloading anything.
 *  On 409 "already exists", checks GET /api/models/installed before claiming ready: plain `'exists'` never means "ready to use". */
export function setUpDownloaded(filename: string): Promise<SetUpResult> {
  const section = sectionFor(filename);
  const existing = setupInFlight.get(section);
  if (existing) return existing;
  const run = (async (): Promise<SetUpResult> => {
    try { await mm(`sections/${encodeURIComponent(section)}/safe-defaults`, { body: {} }); }
    catch (e) {
      const err = e as { status?: number; code?: string };
      if (err?.status === 409) {
        if (err?.code === 'operator_removed') return 'removed';
        if (err?.code === 'modelsBusy') return 'busy';
        // 409 already exists in models.ini: only say ready if the model is actually present in /api/models/installed.
        try {
          invalidateModelReads();
          const installed = await fetchInstalledModels();
          return installed.some((m) => m.name === section && !m.missingFile && !isPending(m)) ? 'existsReady' : 'exists';
        } catch {
          return 'exists';
        }
      }
      return 'failed';
    }
    try {
      const r = await apiFetch('/api/models/presets/reload', { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify({ unload: false }) });
      if (r.status === 409) return 'afterUnload';
      return r.ok ? 'ready' : 'savedNoReload';
    } catch { return 'savedNoReload'; }
  })();
  setupInFlight.set(section, run);
  return run.finally(() => { if (setupInFlight.get(section) === run) setupInFlight.delete(section); });
}
