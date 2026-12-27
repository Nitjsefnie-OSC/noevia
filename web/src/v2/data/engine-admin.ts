import { apiFetch, fetchAutoRoles } from '../../shared/api';
import { fetchAssignments } from '../../shared/models/assignments';
import { mm } from '../../shared/models/mm';
import { httpErrorMessage, readErrorBody, runDeleteModelFiles } from '../../shared/models/delete-model-sequence';
import type { InstalledModel } from '../../shared/types';
import { forgetDownloadSetup } from './download-setup';
import { t } from '../i18n';
import '../i18n/engine';

// F3 load/unload, F4 delete and clean up, F10 memory budget, idle unload and preset reload: the requests of classic's Models page
// (components/models/LibraryTab.tsx and ModelsSettings.tsx), on the same routes with the same bodies. Administrators only (the
// server answers 403 to anyone else). Delete follows classic's delete-model-sequence: the files go first; a failed clean-up of
// the model's settings afterwards never leaves the deleted model on screen.
// `deleteByName` and `pruneMissingPresets` are private to classic's LibraryTab, so their two small fetches are repeated here
// (they must outlive the classic page).

/** A refusal keeps the server's stable codes so the screen can word it; `message` is never shown as it is. */
export class ModelOpError extends Error {
  constructor(message: string, readonly status: number, readonly code?: string, readonly errorId?: string, readonly canForce?: boolean, readonly forced?: boolean) { super(message); }
}

const JSON_HEADERS = { 'Content-Type': 'application/json' };

async function send(path: string, method: 'GET' | 'POST' | 'PUT', body?: unknown): Promise<{ status: number; ok: boolean; body: Record<string, unknown> }> {
  const r = await apiFetch(path, { method, headers: body === undefined ? undefined : JSON_HEADERS, body: body === undefined ? undefined : JSON.stringify(body) });
  const parsed = (await r.json().catch(() => ({}))) as Record<string, unknown> | null;
  return { status: r.status, ok: r.ok, body: parsed && typeof parsed === 'object' ? parsed : {} };
}
const str = (v: unknown) => (typeof v === 'string' ? v : undefined);
function refusal(r: { status: number; body: Record<string, unknown> }): ModelOpError {
  return new ModelOpError(str(r.body.error) ?? `HTTP ${r.status}`, r.status, str(r.body.code), str(r.body.errorId), r.body.canForce === true);
}

// ---------- Load and unload ----------

export type VerbResult = { kind: 'done' } | { kind: 'in-use'; canForce: boolean };

/** Load or unload one model. A 409 `model_in_use` on a plain unload is not a failure: the model is answering a request, and an
 *  administrator whose server holds the gate's admin token may unload it anyway (`force`). */
export async function loadOrUnload(verb: 'load' | 'unload', name: string, force = false): Promise<VerbResult> {
  const r = await send(`/api/models/${verb}`, 'POST', force ? { name, force: true } : { name });
  if (verb === 'unload' && !force && r.status === 409 && str(r.body.code) === 'model_in_use') return { kind: 'in-use', canForce: r.body.canForce === true };
  if (!r.ok) { const e = refusal(r); throw verb === 'unload' && force ? new ModelOpError(e.message, e.status, e.code, e.errorId, e.canForce, true) : e; }
  return { kind: 'done' };
}

// ---------- Delete ----------

/** What the model manager's folder scan says about a model's file (administrators only). */
export interface ModelFile { key: string; name: string; bytes: number; sections: string[]; modelId: string; projector: { name: string; bytes: number } | null }

export async function fetchModelFiles(): Promise<ModelFile[]> {
  const scan = await mm<{ models?: ModelFile[] }>('models');
  return Array.isArray(scan.models) ? scan.models : [];
}
export const fileForModel = (files: ModelFile[], name: string): ModelFile | undefined => files.find((f) => f.sections?.includes(name) || f.modelId === name);

export type DeleteKind = 'normal' | 'missing' | 'system' | 'inuse';
/** Which confirm a model gets, as classic's card decides it. */
export function deleteKind(m: Pick<InstalledModel, 'missingFile' | 'sidecarProtected'>, system: boolean): DeleteKind {
  return m.missingFile === true ? 'missing' : system ? 'system' : m.sidecarProtected === true ? 'inuse' : 'normal';
}

export interface DeletedFile { path: string; bytes: number }
export type DeleteNotDeletedReason = 'fileNotFound' | 'outsideModelsFolder';
interface DeleteByNameResult {
  rolesCleared: string[];
  fileDeleted?: boolean;
  files?: DeletedFile[];
  freedBytes?: number;
  reason?: DeleteNotDeletedReason;
}

async function deleteByName(name: string, extra: Record<string, unknown> = {}): Promise<DeleteByNameResult> {
  const r = await apiFetch('/api/models/delete', { method: 'POST', headers: JSON_HEADERS, body: JSON.stringify({ name, ...extra }) });
  if (!r.ok) {
    const b = (await readErrorBody(r)) as { error?: string; errorId?: string; code?: string };
    throw new ModelOpError(httpErrorMessage(r.status, b.error), r.status, b.code, b.errorId);
  }
  const body = (await r.json().catch(() => ({}))) as {
    rolesCleared?: string[];
    fileDeleted?: boolean;
    files?: DeletedFile[];
    freedBytes?: number;
    reason?: DeleteNotDeletedReason;
  };
  return {
    rolesCleared: Array.isArray(body.rolesCleared) ? body.rolesCleared : [],
    fileDeleted: typeof body.fileDeleted === 'boolean' ? body.fileDeleted : undefined,
    files: Array.isArray(body.files)
      ? body.files.filter((f): f is DeletedFile => !!f && typeof f === 'object' && typeof f.path === 'string' && typeof f.bytes === 'number' && Number.isFinite(f.bytes))
      : undefined,
    freedBytes: typeof body.freedBytes === 'number' && Number.isFinite(body.freedBytes) ? body.freedBytes : undefined,
    reason: body.reason === 'fileNotFound' || body.reason === 'outsideModelsFolder' ? body.reason : undefined,
  };
}

export interface DeleteOutcome {
  rolesCleared?: string[];
  settingsCleanupFailed: boolean;
  fileDeleted?: boolean;
  files?: DeletedFile[];
  freedBytes?: number;
  reason?: DeleteNotDeletedReason;
}

/** Delete a model the way classic's DeleteModel does for the three confirms v2 offers (normal, missing, system). */
export async function deleteModel(m: InstalledModel, kind: Exclude<DeleteKind, 'inuse'>, file: ModelFile | undefined, removeSettings: boolean): Promise<DeleteOutcome> {
  const forgetRemoved = () => {
    forgetDownloadSetup(m.name);
    if (file?.modelId) forgetDownloadSetup(file.modelId);
    for (const s of file?.sections ?? []) forgetDownloadSetup(s);
  };
  if (kind === 'missing' || kind === 'system') {
    const res = await deleteByName(m.name, kind === 'system' ? { confirmSystem: true } : {});
    forgetRemoved();
    return { ...res, settingsCleanupFailed: false };
  }
  // Folder-configured models take the model manager's own delete: it also unloads the engine model(s) the file backed and clears
  // any auto-role that named them. Everything else (cache models, a preset the scan has no file for) goes through /api/models/delete.
  if (file && (m.canDelete === false || m.source === 'preset')) {
    const outcome = await runDeleteModelFiles(
      async () => {
        const v = await mm<{ results: { ok: boolean; message: string; code?: string }[]; rolesCleared?: string[] }>('models/delete', { body: { models: [file.key] } });
        if (!v.results?.[0]?.ok) throw new ModelOpError(v.results?.[0]?.message || 'HTTP 500', 500, v.results?.[0]?.code);
        return Array.isArray(v.rolesCleared) ? v.rolesCleared : [];
      },
      removeSettings && file.sections.length ? async () => {
        const { revision } = await mm<{ revision: string }>('sections');
        let rev = revision;
        for (const section of file.sections) rev = (await mm<{ revision: string }>(`sections/${encodeURIComponent(section)}?baseRevision=${rev}`, { method: 'DELETE' })).revision;
      } : undefined,
    );
    forgetRemoved();
    return { rolesCleared: outcome.rolesCleared, settingsCleanupFailed: !!outcome.error };
  }
  let detail: DeleteByNameResult | undefined;
  const outcome = await runDeleteModelFiles(async () => {
    detail = await deleteByName(m.name);
    return detail.rolesCleared;
  });
  forgetRemoved();
  return {
    rolesCleared: outcome.rolesCleared,
    settingsCleanupFailed: !!outcome.error,
    fileDeleted: detail?.fileDeleted,
    files: detail?.files,
    freedBytes: detail?.freedBytes,
    reason: detail?.reason,
  };
}

// ---------- Roles a model holds, and waiting for a service to let go ----------

const ROLE_ORDER = ['fast', 'smart', 'vision', 'code', 'creative'] as const;
export const roleLabel = (role: string): string => {
  switch (role.toLowerCase()) {
    case 'fast': return t('engine.role.fast');
    case 'smart': return t('engine.role.smart');
    case 'vision': return t('engine.role.vision');
    case 'code': return t('engine.role.code');
    case 'creative': return t('engine.role.creative');
    default: return role.charAt(0).toUpperCase() + role.slice(1);
  }
};

/** The chat and vision roles (Fast, Smart, Vision, Code, Creative) that name this model right now. The server clears them when the model is
 *  deleted and auto-routing then picks another model for them. Rejects when the roles cannot be read. */
export async function rolesHeldBy(name: string): Promise<string[]> {
  const { roles } = await fetchAutoRoles();
  if (!roles) return [];
  return ROLE_ORDER.filter((r) => roles[r] === name).map(roleLabel);
}

/** How long the delete waits for an embedding or reranking service to let go of a model it has just stopped using: classic's
 *  (`LibraryTab.tsx` `deleteAfterRelease`): up to 12 tries, 2.5 s apart. Mutable so tests can shorten it. */
export const RELEASE_RETRY = { attempts: 12, waitMs: 2500 };

/** True when no service names this model any more but the embedding service (one noevia runs itself) may still hold it for a few
 *  seconds while its router restarts, so the delete should wait and try again instead of refusing. False when a service really
 *  uses it, and when that cannot be read. */
export async function serviceIsReleasing(name: string): Promise<boolean> {
  try {
    const { services } = await fetchAssignments();
    const embed = services.find((s) => s.id === 'embedding');
    const reranks = services.some((s) => s.id === 'reranker' && s.model === name);
    return !reranks && embed?.managed === true && embed.model !== name && embed.next !== name;
  } catch { return false; }
}

/** Run `attempt` again while the server answers `modelInUse` (the service lets go slowly). `onWait` is told before each pause so the screen
 *  can say it is waiting; `stopped` ends the wait; `alreadyTried` counts tries made before (they use up the same allowance). Any other failure, or running out of tries, is thrown as it is. */
export async function whileServiceHolds<T>(attempt: () => Promise<T>, stopped: () => boolean, onWait: () => void, alreadyTried = 0): Promise<T> {
  for (let i = alreadyTried; ; i++) {
    try { return await attempt(); } catch (e) {
      if ((e as { errorId?: string })?.errorId !== 'modelInUse' || i >= RELEASE_RETRY.attempts - 1 || stopped()) throw e;
      onWait();
      await new Promise((r) => setTimeout(r, RELEASE_RETRY.waitMs));
      if (stopped()) throw e;
    }
  }
}

/** Ask the server to remove the entries of models whose file is gone (idempotent). `scanUntrusted` = the model folder looked
 *  unavailable, and the server changed nothing. */
export async function pruneMissing(): Promise<{ removed: string[]; kept: string[] }> {
  const r = await send('/api/models/prune-missing', 'POST', {});
  if (r.status === 409 && str(r.body.code) === 'scanUntrusted') throw new ModelOpError('scanUntrusted', 409, 'scanUntrusted');
  if (!r.ok) throw refusal(r);
  return { removed: Array.isArray(r.body.removed) ? (r.body.removed as string[]) : [], kept: Array.isArray(r.body.kept) ? (r.body.kept as string[]) : [] };
}

// ---------- Reload presets ----------

export type ReloadResult = { kind: 'done'; unloaded: string[] } | { kind: 'loaded'; loaded: string[] };
/** Make the engine read its model settings again. With `unload` false a model that is loaded keeps running (the server answers
 *  409 and lists them); with `unload` true they are unloaded first and start again on the next message. */
export async function reloadPresets(unload: boolean): Promise<ReloadResult> {
  const r = await send('/api/models/presets/reload', 'POST', { unload });
  if (r.status === 409 && Array.isArray(r.body.loaded)) return { kind: 'loaded', loaded: r.body.loaded as string[] };
  if (!r.ok) throw refusal(r);
  return { kind: 'done', unloaded: Array.isArray(r.body.unloaded) ? (r.body.unloaded as string[]) : [] };
}

// ---------- Memory budget and idle unload ----------

export interface BudgetInfo { budgetGib: number; source: 'admin' | 'deployment'; defaultGib: number; minGib: number; maxGib: number; limited?: boolean; /** S4 (Backend gap): the automatic figure, read by engine-health.ts autoBudget. */ auto?: unknown }
export interface IdleInfo {
  seconds: number; source: 'setting' | 'env' | 'default'; fallbackSeconds: number | null; defaultSeconds: number; minSeconds: number; maxSeconds: number; applied?: boolean;
}

/** `null` when this server has no such control (404) or the account is not an administrator (403): nothing to show. */
async function readOptional<T>(path: string, usable: (b: Record<string, unknown>) => boolean): Promise<T | null> {
  const r = await send(path, 'GET');
  if (r.status === 404 || r.status === 403) return null;
  if (!r.ok) throw refusal(r);
  // An answer without the numbers the control needs is a failed read, not an empty control.
  if (!usable(r.body)) throw new ModelOpError('HTTP 200 unreadable', r.status);
  return r.body as unknown as T;
}
const nums = (b: Record<string, unknown>, ...keys: string[]) => keys.every((k) => typeof b[k] === 'number' && Number.isFinite(b[k] as number));
export const fetchBudget = () => readOptional<BudgetInfo>('/api/models/inference-budget', (b) => nums(b, 'budgetGib', 'minGib', 'maxGib', 'defaultGib'));
export const fetchIdle = () => readOptional<IdleInfo>('/api/models/idle-unload', (b) => nums(b, 'seconds', 'defaultSeconds'));

export async function saveBudget(budgetGib: number): Promise<void> {
  const r = await send('/api/models/inference-budget', 'PUT', { budgetGib });
  if (!r.ok) throw Object.assign(refusal(r), { min: typeof r.body.minGib === 'number' ? r.body.minGib : undefined, max: typeof r.body.maxGib === 'number' ? r.body.maxGib : undefined });
}

/** `seconds` null puts the setting back to the server's default. Resolves with what the server says about applying it. */
export async function saveIdle(seconds: number | null): Promise<{ applied: boolean; applyFailed: boolean }> {
  const r = await send('/api/models/idle-unload', 'PUT', { seconds });
  if (!r.ok) throw refusal(r);
  const apply = r.body.apply as { state?: string } | undefined;
  return { applied: r.body.applied === true, applyFailed: apply?.state === 'failed' };
}
