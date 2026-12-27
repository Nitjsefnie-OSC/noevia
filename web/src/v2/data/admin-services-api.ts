// Admin-only API clients and pure validation helpers for Settings Piece C:
// (10) Embedding model (/api/embedding, /api/models/assignments)
// (11) Search reranker (/api/models/reranker)
// (12) Decision service (/api/admin/decision-settings, /api/admin/decision-settings/test)
// (15) Allowed routing modes (/api/routing-mode/allowed)
//
// Security and privacy boundaries:
// - Never touch Diary embedding state: this client never calls managed service actions,
//   only calls /api/embedding writes for an own external embedding address with scope: 'projects',
//   and discards the diary half of GET /api/embedding at parse time.
// - Never log or echo typed URLs (which may contain credentials) in error objects or messages.
// - Map every HTTP status and server error code to a stable i18n key; never pass raw server text to UI.

import { apiFetch, type RoutingModeId } from '../../shared/api';
import type { RerankerChoice, ServiceAssignment } from '../../shared/models/assignments';
import type { V2Key } from '../i18n';

export class AdminServiceError extends Error {
  readonly status: number;
  readonly code: string;

  constructor(status: number, code = '') {
    super(`admin-service:${status}:${code || 'error'}`);
    this.name = 'AdminServiceError';
    this.status = status;
    this.code = code;
  }
}

async function readJsonSafe(res: Response): Promise<Record<string, unknown>> {
  try {
    const parsed = await res.json();
    return parsed && typeof parsed === 'object' ? (parsed as Record<string, unknown>) : {};
  } catch {
    return {};
  }
}

function errorCodeOf(body: Record<string, unknown>): string {
  if (typeof body.errorId === 'string' && body.errorId) return body.errorId;
  if (typeof body.code === 'string' && body.code) return body.code;
  return '';
}

// ── (10) Embedding model ─────────────────────────────────────────────────────────────────────

export interface EmbeddingTarget {
  profile: string;
  model: string;
  baseUrl: string | null;
}

export interface EmbeddingCoverage {
  indexes: number;
  chunks: number;
  vectors: number;
  unavailable: number;
  complete: boolean;
  ready: boolean;
}

export type EmbeddingHeldCode = 'endpointUnverified' | 'modelNotServed' | 'other';

export interface EmbeddingLastPass {
  embedded: number;
  failed: number;
  refused: number;
  hasError: boolean;
  aborted: boolean;
}

export interface EmbeddingProjectsStatus {
  active: EmbeddingTarget | null;
  next: EmbeddingTarget | null;
  previous: EmbeddingTarget | null;
  source: 'saved' | 'environment' | 'locked';
  coverage: {
    active: EmbeddingCoverage | null;
    next: EmbeddingCoverage | null;
  };
  running: boolean;
  nextServed: boolean | null;
  nextHeldCode: EmbeddingHeldCode | null;
  lastPass: EmbeddingLastPass | null;
  stale: boolean;
  damaged: boolean;
}

export interface EmbeddingServiceStatus {
  managed: boolean;
  enabled: boolean;
  models: { model: string }[];
  stale: boolean;
}

export interface EmbeddingAdminStatus {
  projects: EmbeddingProjectsStatus;
  service: EmbeddingServiceStatus | null;
}

export interface EmbeddingOption {
  model: string;
  profile: string;
}

function parseTarget(raw: unknown): EmbeddingTarget | null {
  if (!raw || typeof raw !== 'object') return null;
  const o = raw as Record<string, unknown>;
  const model = typeof o.model === 'string' ? o.model : '';
  const profile = typeof o.profile === 'string' ? o.profile : '';
  if (!model) return null;
  const baseUrl = typeof o.baseUrl === 'string' && o.baseUrl.trim() ? o.baseUrl.trim() : null;
  return { profile, model, baseUrl };
}

function parseCoverage(raw: unknown): EmbeddingCoverage | null {
  if (!raw || typeof raw !== 'object') return null;
  const o = raw as Record<string, unknown>;
  const num = (v: unknown) => (typeof v === 'number' && Number.isFinite(v) && v >= 0 ? v : 0);
  return {
    indexes: num(o.indexes),
    chunks: num(o.chunks),
    vectors: num(o.vectors),
    unavailable: num(o.unavailable),
    complete: o.complete === true,
    ready: o.ready === true,
  };
}

function parseHeldCode(raw: unknown): EmbeddingHeldCode | null {
  if (!raw || typeof raw !== 'object') return null;
  const o = raw as Record<string, unknown>;
  if (o.code === 'endpointUnverified') return 'endpointUnverified';
  if (o.code === 'modelNotServed') return 'modelNotServed';
  return 'other';
}

function parseLastPass(raw: unknown): EmbeddingLastPass | null {
  if (!raw || typeof raw !== 'object') return null;
  const o = raw as Record<string, unknown>;
  const num = (v: unknown) => (typeof v === 'number' && Number.isFinite(v) && v >= 0 ? v : 0);
  const hasError = typeof o.error === 'string' && o.error.trim().length > 0;
  const aborted = o.aborted === true;
  const embedded = num(o.embedded);
  const failed = num(o.failed);
  const refused = num(o.refused);
  if (embedded === 0 && failed === 0 && refused === 0 && !hasError && !aborted && o.at === undefined) {
    return null;
  }
  return { embedded, failed, refused, hasError, aborted };
}

function parseProjectsStatus(raw: unknown): EmbeddingProjectsStatus {
  const o = raw && typeof raw === 'object' ? (raw as Record<string, unknown>) : {};
  const cov = o.coverage && typeof o.coverage === 'object' ? (o.coverage as Record<string, unknown>) : {};
  const src = o.source === 'saved' || o.source === 'locked' ? o.source : 'environment';
  return {
    active: parseTarget(o.active),
    next: parseTarget(o.next),
    previous: parseTarget(o.previous),
    source: src,
    coverage: {
      active: parseCoverage(cov.active),
      next: parseCoverage(cov.next),
    },
    running: o.running === true,
    nextServed: typeof o.nextServed === 'boolean' ? o.nextServed : null,
    nextHeldCode: parseHeldCode(o.nextHeld),
    lastPass: parseLastPass(o.lastPass),
    stale: o.stale === true,
    damaged: typeof o.damaged === 'string' && o.damaged.length > 0,
  };
}

function parseServiceStatus(raw: unknown): EmbeddingServiceStatus | null {
  if (!raw || typeof raw !== 'object') return null;
  const o = raw as Record<string, unknown>;
  if (o.managed !== true) return null;
  const models = Array.isArray(o.models)
    ? o.models
        .filter((e): e is Record<string, unknown> => !!e && typeof e === 'object' && typeof (e as Record<string, unknown>).model === 'string')
        .map((e) => ({ model: e.model as string }))
    : [];
  return {
    managed: true,
    enabled: o.enabled === true,
    models,
    stale: o.stale === true,
  };
}

/** Own external embedding address configured for projects (never the managed Diary-shared service). */
export function externalEmbeddingBaseUrl(
  status: EmbeddingAdminStatus,
  assignment: ServiceAssignment | undefined,
): string | null {
  if (status.service?.managed || assignment?.managed) return null;
  const raw = assignment?.baseUrl ?? status.projects.active?.baseUrl ?? status.projects.next?.baseUrl ?? '';
  const trimmed = typeof raw === 'string' ? raw.trim() : '';
  return trimmed ? trimmed : null;
}

/** Served embedding options excluding the currently active model so it is never offered as "next". */
export function embeddingServedOptions(
  assignment: ServiceAssignment | undefined,
  activeModel?: string | null,
): EmbeddingOption[] {
  const active = typeof activeModel === 'string' ? activeModel.trim() : '';
  return (assignment?.options ?? [])
    .filter(
      (o): o is { model: string; profile: string; served: true } =>
        typeof o === 'object' && !!o && typeof o.model === 'string' && typeof o.profile === 'string' && o.served === true,
    )
    .filter((o) => !active || o.model.trim() !== active)
    .map(({ model, profile }) => ({ model, profile }));
}

/** Whole-percent re-index progress; never reaches 100% until the server reports ready and all parts indexed. */
export function embeddingProgressPct(cov: EmbeddingCoverage | null): number {
  if (!cov || cov.chunks <= 0) return 0;
  if (cov.ready && cov.vectors >= cov.chunks) return 100;
  if (cov.vectors >= cov.chunks) return 99;
  return Math.min(99, Math.floor((cov.vectors / cov.chunks) * 100));
}

export async function fetchEmbeddingStatus(): Promise<EmbeddingAdminStatus> {
  const res = await apiFetch('/api/embedding');
  const body = await readJsonSafe(res);
  if (!res.ok) throw new AdminServiceError(res.status, errorCodeOf(body));
  // Discard body.diary intentionally: Diary has its own search and stays out of this UI.
  return {
    projects: parseProjectsStatus(body.projects),
    service: parseServiceStatus(body.service),
  };
}

async function postProjectsEmbedding(payload: Record<string, unknown>): Promise<Partial<EmbeddingAdminStatus>> {
  const res = await apiFetch('/api/embedding', {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ ...payload, scope: 'projects' }),
  });
  const body = await readJsonSafe(res);
  const projectsObj = body.projects && typeof body.projects === 'object' ? (body.projects as Record<string, unknown>) : null;
  const projectsHasError = !!projectsObj && typeof projectsObj.error === 'string' && projectsObj.error.length > 0;
  if (!res.ok || res.status === 207 || projectsHasError) {
    const code = projectsHasError ? errorCodeOf(projectsObj) : errorCodeOf(body);
    const status = projectsHasError && typeof projectsObj.status === 'number' ? projectsObj.status : res.status;
    throw new AdminServiceError(status, code);
  }
  const out: Partial<EmbeddingAdminStatus> = {};
  if (projectsObj) out.projects = parseProjectsStatus(projectsObj);
  if ('service' in body) out.service = parseServiceStatus(body.service);
  return out;
}

/** Starts re-indexing for projects only on an own external embedding address (never touches the Diary). */
export async function startEmbeddingNext(
  target: EmbeddingOption,
  baseUrl: string,
): Promise<Partial<EmbeddingAdminStatus>> {
  const trimmed = baseUrl.trim();
  if (!trimmed) throw new AdminServiceError(409, 'notExternal');
  return postProjectsEmbedding({
    action: 'set-next',
    target: { baseUrl: trimmed, model: target.model, profile: target.profile },
  });
}

export function cancelEmbeddingNext(): Promise<Partial<EmbeddingAdminStatus>> {
  return postProjectsEmbedding({ action: 'clear-next' });
}

export function switchEmbeddingToNext(): Promise<Partial<EmbeddingAdminStatus>> {
  return postProjectsEmbedding({ action: 'switch' });
}

export function rollbackEmbeddingSwitch(): Promise<Partial<EmbeddingAdminStatus>> {
  return postProjectsEmbedding({ action: 'rollback' });
}

export function finishEmbeddingMigration(): Promise<Partial<EmbeddingAdminStatus>> {
  return postProjectsEmbedding({ action: 'finish' });
}

export function embeddingErrorKey(err: unknown): V2Key {
  if (!(err instanceof AdminServiceError)) return 'settings.admin.errFailed';
  if (err.status === 401 || err.status === 403) return 'settings.admin.errForbidden';
  if (err.status === 503 || err.status === 429) return 'settings.admin.errBusy';
  if (err.status === 504 || err.code === 'serviceNotLoaded') return 'settings.embed.errLoadTimeout';
  switch (err.code) {
    case 'alreadyActive': return 'settings.embed.errAlreadyActive';
    case 'notReady': return 'settings.embed.errNotReady';
    case 'noNext': return 'settings.embed.errNoNext';
    case 'noPrevious': return 'settings.embed.errNoPrevious';
    case 'reindexUnderway': return 'settings.embed.errReindexUnderway';
    case 'finishFirst': return 'settings.embed.errFinishFirst';
    case 'notManaged':
    case 'notExternal': return 'settings.embed.errNotManaged';
    case 'tooManyModels': return 'settings.embed.errTooManyModels';
    case 'badState': return 'settings.embed.errDamaged';
    case 'locked': return 'settings.embed.errLocked';
    case 'notServed':
    case 'modelNotInstalled': return 'settings.embed.errNotServed';
    case 'parityFailed': return 'settings.embed.errParity';
    case 'publicEndpoint': return 'settings.embed.errPrivateOnly';
    case 'serviceRefused': return 'settings.admin.errBusy';
    default: return 'settings.admin.errFailed';
  }
}

// ── (11) Search reranker ─────────────────────────────────────────────────────────────────────

export interface RerankerConfig {
  enabled: boolean;
  choice: string | null;
  source: 'admin' | 'deployment';
  options: RerankerChoice[];
}

function parseRerankerConfig(raw: Record<string, unknown>): RerankerConfig {
  const options: RerankerChoice[] = Array.isArray(raw.options)
    ? raw.options
        .filter((o): o is Record<string, unknown> => !!o && typeof o === 'object')
        .filter((o) => typeof o.id === 'string' && (o.backend === 'tei' || o.backend === 'llamacpp') && typeof o.model === 'string')
        .map((o) => ({ id: o.id as string, backend: o.backend as 'tei' | 'llamacpp', model: o.model as string }))
    : [];
  return {
    enabled: raw.enabled === true,
    choice: typeof raw.choice === 'string' && raw.choice ? raw.choice : null,
    source: raw.source === 'admin' ? 'admin' : 'deployment',
    options,
  };
}

export async function fetchRerankerConfig(): Promise<RerankerConfig> {
  const res = await apiFetch('/api/models/reranker');
  const body = await readJsonSafe(res);
  if (!res.ok) throw new AdminServiceError(res.status, errorCodeOf(body));
  return parseRerankerConfig(body);
}

/** Omitting `choice` tells the server to keep the currently saved choice (even if no longer offered). */
export async function saveRerankerConfig(enabled: boolean, choice?: string | null): Promise<RerankerConfig> {
  const payload = choice === undefined ? { enabled } : { enabled, choice };
  const res = await apiFetch('/api/models/reranker', {
    method: 'PUT',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify(payload),
  });
  const body = await readJsonSafe(res);
  if (!res.ok) throw new AdminServiceError(res.status, errorCodeOf(body));
  return parseRerankerConfig(body);
}

export async function resetRerankerConfig(): Promise<RerankerConfig> {
  const res = await apiFetch('/api/models/reranker', { method: 'DELETE' });
  const body = await readJsonSafe(res);
  if (!res.ok) throw new AdminServiceError(res.status, errorCodeOf(body));
  return parseRerankerConfig(body);
}

export function rerankerErrorKey(err: unknown): V2Key {
  if (!(err instanceof AdminServiceError)) return 'settings.admin.errFailed';
  if (err.status === 401 || err.status === 403) return 'settings.admin.errForbidden';
  if (err.code === 'catalogueUnavailable' || err.status === 503 || err.status === 429) return 'settings.admin.errBusy';
  if (err.code === 'noReranker') return 'settings.reranker.errNoChoice';
  if (err.code === 'unknownReranker') return 'settings.reranker.errUnavailable';
  if (err.code === 'invalidInput' || err.status === 400) return 'settings.reranker.errInvalid';
  return 'settings.admin.errFailed';
}

// ── (12) Decision service ────────────────────────────────────────────────────────────────────

export const DECISION_TIMEOUT_MIN = 100;
export const DECISION_TIMEOUT_MAX = 2000;

export interface DecisionSettings {
  url: string;
  timeoutMs: number;
  model: string;
  source: 'machine' | 'admin' | 'deployment';
}

/** True when a URL string carries a username or password (never send, log, or echo). */
export function hasUrlCredentials(raw: string): boolean {
  const trimmed = raw.trim();
  if (!trimmed) return false;
  try {
    const parsed = new URL(trimmed);
    if (parsed.username !== '' || parsed.password !== '') return true;
  } catch {
    // Also catch partially formed scheme://user:pass@host strings.
  }
  const afterScheme = trimmed.replace(/^[a-zA-Z][a-zA-Z0-9+.-]*:\/\//, '');
  const authority = afterScheme.split(/[/?#]/, 1)[0] ?? '';
  return authority.includes('@');
}

/** Defensive display guard: never display credentials even if an unexpected string includes userinfo. */
export function stripUrlCredentials(raw: string): string {
  const trimmed = raw.trim();
  if (!trimmed || !hasUrlCredentials(trimmed)) return trimmed;
  try {
    const parsed = new URL(trimmed);
    parsed.username = '';
    parsed.password = '';
    return parsed.origin;
  } catch {
    return '';
  }
}

function normalizeOrigin(raw: string): string {
  const trimmed = raw.trim().replace(/\/+$/, '');
  if (!trimmed) return '';
  try {
    return new URL(trimmed).origin;
  } catch {
    return trimmed;
  }
}

/** True only when the server actually returned the exact values the admin submitted. */
export function decisionMatchesSubmitted(
  submitted: { url: string; timeoutMs: number; model: string },
  returned: DecisionSettings,
): boolean {
  return (
    normalizeOrigin(submitted.url) === normalizeOrigin(returned.url) &&
    submitted.timeoutMs === returned.timeoutMs &&
    submitted.model.trim() === returned.model.trim()
  );
}

function parseDecisionSettings(raw: Record<string, unknown>): DecisionSettings {
  const url = typeof raw.url === 'string' ? stripUrlCredentials(raw.url) : '';
  const timeout = typeof raw.timeoutMs === 'number' && Number.isFinite(raw.timeoutMs) ? Math.round(raw.timeoutMs) : 1500;
  const model = typeof raw.model === 'string' ? raw.model.trim() : '';
  const source = raw.source === 'machine' || raw.source === 'admin' ? raw.source : 'deployment';
  return { url, timeoutMs: timeout, model, source };
}

export async function fetchDecisionSettings(): Promise<DecisionSettings> {
  const res = await apiFetch('/api/admin/decision-settings');
  const body = await readJsonSafe(res);
  if (!res.ok) throw new AdminServiceError(res.status, errorCodeOf(body));
  return parseDecisionSettings(body);
}

export async function saveDecisionSettings(input: { url: string; timeoutMs: number; model: string }): Promise<DecisionSettings> {
  if (hasUrlCredentials(input.url)) throw new AdminServiceError(400, 'invalidUrl');
  const res = await apiFetch('/api/admin/decision-settings', {
    method: 'PUT',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({
      url: input.url.trim(),
      timeoutMs: input.timeoutMs,
      model: input.model.trim() ? input.model.trim() : null,
    }),
  });
  const body = await readJsonSafe(res);
  if (!res.ok) throw new AdminServiceError(res.status, errorCodeOf(body));
  return parseDecisionSettings(body);
}

export async function resetDecisionSettings(): Promise<DecisionSettings> {
  const res = await apiFetch('/api/admin/decision-settings', { method: 'DELETE' });
  const body = await readJsonSafe(res);
  if (!res.ok) throw new AdminServiceError(res.status, errorCodeOf(body));
  return parseDecisionSettings(body);
}

export async function testDecisionSettings(input: { url: string; timeoutMs: number; model: string }): Promise<{ ok: true }> {
  if (hasUrlCredentials(input.url)) throw new AdminServiceError(400, 'invalidUrl');
  const res = await apiFetch('/api/admin/decision-settings/test', {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({
      url: input.url.trim(),
      timeoutMs: input.timeoutMs,
      model: input.model.trim() ? input.model.trim() : null,
    }),
  });
  const body = await readJsonSafe(res);
  if (!res.ok) throw new AdminServiceError(res.status, errorCodeOf(body));
  return { ok: true };
}

export function decisionErrorKey(err: unknown): V2Key {
  if (!(err instanceof AdminServiceError)) return 'settings.admin.errFailed';
  if (err.status === 401 || err.status === 403) return 'settings.admin.errForbidden';
  if (err.status === 503 || err.status === 429) return 'settings.admin.errBusy';
  if (err.code === 'notReady' || err.status === 502) return 'settings.decision.errNotReady';
  if (err.code === 'invalidUrl') return 'settings.decision.errUrl';
  if (err.code === 'invalidModel') return 'settings.decision.errModel';
  if (err.code === 'invalidInput' || err.status === 400) return 'settings.decision.errInput';
  return 'settings.admin.errFailed';
}

// ── (15) Allowed routing modes ───────────────────────────────────────────────────────────────

export const ROUTING_MODES: readonly RoutingModeId[] = ['local', 'hybrid', 'cloud'];

export type RoutingPolicyImpact = 'none' | 'localOff' | 'cloudOn' | 'localOffAndCloudOn' | 'hybridOn';

/** Determines whether saving `next` changes where words are sent and requires confirmation. */
export function routingChangeImpact(prev: readonly RoutingModeId[], next: readonly RoutingModeId[]): RoutingPolicyImpact {
  const localOff = prev.includes('local') && !next.includes('local');
  const cloudOn = !prev.includes('cloud') && next.includes('cloud');
  const hybridOn = !prev.includes('hybrid') && next.includes('hybrid');
  if (localOff && cloudOn) return 'localOffAndCloudOn';
  if (localOff) return 'localOff';
  if (cloudOn) return 'cloudOn';
  if (hybridOn) return 'hybridOn';
  return 'none';
}

export async function saveAllowedRoutingModes(allowed: readonly RoutingModeId[]): Promise<RoutingModeId[]> {
  const canonical = ROUTING_MODES.filter((m) => allowed.includes(m));
  const res = await apiFetch('/api/routing-mode/allowed', {
    method: 'PUT',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ allowed: canonical }),
  });
  const body = await readJsonSafe(res);
  if (!res.ok) throw new AdminServiceError(res.status, errorCodeOf(body));
  const list = Array.isArray(body.allowed)
    ? body.allowed.filter((m): m is RoutingModeId => m === 'local' || m === 'hybrid' || m === 'cloud')
    : [];
  return ROUTING_MODES.filter((m) => list.includes(m));
}

export function routingAllowedErrorKey(err: unknown): V2Key {
  if (!(err instanceof AdminServiceError)) return 'settings.admin.errFailed';
  if (err.status === 401 || err.status === 403) return 'settings.admin.errForbidden';
  if (err.status === 409) return 'settings.routingAllowed.errOff';
  if (err.status === 503 || err.status === 429) return 'settings.admin.errBusy';
  if (err.status === 400) return 'settings.routingAllowed.errInvalid';
  return 'settings.admin.errFailed';
}
