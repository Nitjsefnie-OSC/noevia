import { apiFetch } from '../../shared/api';
import { parseAutotune, type TuneStatus } from './autotune-parse';
import { mm } from '../../shared/models/mm';
import { repoChoices, sectionFor, type RepoChoice } from './hf-paste';
import { t } from '../i18n';
import '../i18n/engine';

// Engine tabs on the existing routes (the classic Models page proves them): download jobs
// (/api/model-manager/downloads, administrators), auto-tune status (/api/models/autotune) and the
// inference machines (/api/models/machines, administrators). Reads only here; changes stay in the
// classic Models page until v2 gets its own confirm flows.

export class EngineAccessError extends Error {
  constructor(readonly status: number) { super(status === 403 || status === 401 ? t('engine.api.adminOnly') : t('engine.api.answered', { status: String(status) })); }
}

/** `absent`: a status that means "this server has no such route", thrown as an EngineAccessError whatever the body says. */
async function readJson(path: string, init?: RequestInit, absent?: number): Promise<Record<string, unknown>> {
  const r = await apiFetch(path, init);
  const v = (await r.json().catch(() => ({}))) as Record<string, unknown>;
  if (!r.ok) throw typeof v.error === 'string' && r.status !== 403 && r.status !== 401 && r.status !== absent ? new Error(v.error) : new EngineAccessError(r.status);
  return v;
}

/** `bytes` is the job's total size and `done` what is on disk so far, both as the model service counts them (null: it did not say). */
export interface DownloadJob { id: string; repo: string; filename: string; status: string; error: string | null; pct: number; speedH: string; etaH: string; bytes: number | null; done: number | null }
const byteCount = (v: unknown) => (typeof v === 'number' && Number.isFinite(v) && v >= 0 ? v : null);

export async function fetchDownloadJobs(): Promise<DownloadJob[]> {
  const v = await readJson('/api/model-manager/downloads');
  const jobs = Array.isArray(v.jobs) ? v.jobs : [];
  return jobs.filter((j): j is Record<string, unknown> => !!j && typeof j === 'object').map((j) => ({
    id: String(j.id ?? ''), repo: String(j.repo ?? ''), filename: String(j.filename ?? ''), status: String(j.status ?? ''),
    error: typeof j.error === 'string' ? j.error : null, pct: typeof j.pct === 'number' ? j.pct : 0,
    speedH: typeof j.speedH === 'string' ? j.speedH : '', etaH: typeof j.etaH === 'string' ? j.etaH : '',
    bytes: byteCount(j.bytes) || null, done: byteCount(j.downloaded),
  })).filter((j) => j.id);
}

export async function cancelDownloadJob(id: string): Promise<void> {
  // An empty JSON object as the body, as the classic Models page sent it (the server reads a body on every POST).
  await readJson(`/api/model-manager/downloads/${encodeURIComponent(id)}/cancel`, { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: '{}' });
}

export type { TuneStep, TuneStatus } from './autotune-parse';

/** Null when the server has no auto-tune route (404): the page says it is not available yet. */
export async function fetchAutotuneStatus(model: string): Promise<TuneStatus | null> {
  try { return parseAutotune(await readJson(`/api/models/autotune?model=${encodeURIComponent(model)}`, undefined, 404)); }
  catch (e) { if (e instanceof EngineAccessError && e.status === 404) return null; throw e; }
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

export type SetUpResult = 'ready' | 'afterUnload' | 'savedNoReload' | 'exists' | 'removed' | 'failed';
/** Give a finished download safe starting settings once, then have the engine re-read its model list without unloading anything. */
export async function setUpDownloaded(filename: string): Promise<SetUpResult> {
  try { await mm(`sections/${encodeURIComponent(sectionFor(filename))}/safe-defaults`, { body: {} }); }
  catch (e) {
    const err = e as { status?: number; code?: string };
    if (err?.status === 409) return err?.code === 'operator_removed' ? 'removed' : 'exists';
    return 'failed';
  }
  try {
    const r = await apiFetch('/api/models/presets/reload', { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify({ unload: false }) });
    if (r.status === 409) return 'afterUnload';
    return r.ok ? 'ready' : 'savedNoReload';
  } catch { return 'savedNoReload'; }
}
