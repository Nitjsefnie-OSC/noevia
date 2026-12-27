// Admin-only API clients and pure validation helpers for Settings Piece C:
// (10) Embedding model (read-only GET /api/embedding, GET /api/models/assignments)
// (11) Search reranker (/api/models/reranker)
// (12) Decision service (/api/admin/decision-settings, /api/admin/decision-settings/test)
// (15) Allowed routing modes (/api/routing-mode/allowed)
//
// Security and privacy boundaries:
// - Embedding is strictly read-only here: this client never sends POST /api/embedding.
//   Only compares normalized active addresses to tell whether the server confirmed the Diary
//   uses the same address, and discards all Diary text/notes/errors at parse time.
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

// ── (10) Embedding model (read-only) ─────────────────────────────────────────────────────────

export interface EmbeddingTarget {
  profile: string;
  model: string;
  baseUrl: string | null;
}

export interface EmbeddingProjectsStatus {
  active: EmbeddingTarget | null;
  damaged: boolean;
}

export interface EmbeddingServiceStatus {
  managed: boolean;
  enabled: boolean;
  stale: boolean;
}

export interface EmbeddingAdminStatus {
  projects: EmbeddingProjectsStatus;
  service: EmbeddingServiceStatus | null;
  /** Normalized explicit Diary active address only when the server returned a reachable Diary half with an address. */
  diaryActiveAddress: string | null;
}

/** Matches Rust embedding-worker `same_address`: strips credentials, trailing slashes, and trailing `/v1`. */
export function normalizeEmbeddingAddress(raw: unknown): string | null {
  if (typeof raw !== 'string') return null;
  let s = raw.trim().replace(/\/+$/, '');
  if (!s) return null;
  try {
    const parsed = new URL(s);
    parsed.username = '';
    parsed.password = '';
    s = `${parsed.origin}${parsed.pathname}`.replace(/\/+$/, '');
  } catch {
    // Keep trimmed text for non-URL comparisons.
  }
  s = s.replace(/\/v1$/i, '').replace(/\/+$/, '');
  return s || null;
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

function parseProjectsStatus(raw: unknown): EmbeddingProjectsStatus {
  const o = raw && typeof raw === 'object' ? (raw as Record<string, unknown>) : {};
  return {
    active: parseTarget(o.active),
    damaged: typeof o.damaged === 'string' && o.damaged.length > 0,
  };
}

function parseServiceStatus(raw: unknown): EmbeddingServiceStatus | null {
  if (!raw || typeof raw !== 'object') return null;
  const o = raw as Record<string, unknown>;
  if (o.managed !== true) return null;
  return {
    managed: true,
    enabled: o.enabled === true,
    stale: o.stale === true,
  };
}

/** Extracts only a normalized explicit address when the Diary half answered without error; discards all Diary text/errors. */
function parseDiaryActiveAddress(raw: unknown): string | null {
  if (!raw || typeof raw !== 'object') return null;
  const o = raw as Record<string, unknown>;
  if (o.error) return null;
  if (!o.active || typeof o.active !== 'object') return null;
  const active = o.active as Record<string, unknown>;
  return normalizeEmbeddingAddress(active.baseUrl ?? active.base_url);
}

/** True only when the server explicitly returned matching non-empty addresses for both projects and the Diary. */
export function diarySharesEmbeddingAddress(
  status: EmbeddingAdminStatus,
  assignment?: ServiceAssignment,
): boolean {
  const diaryAddr = status.diaryActiveAddress;
  if (!diaryAddr) return false;
  const projectsAddr = normalizeEmbeddingAddress(status.projects.active?.baseUrl ?? assignment?.baseUrl);
  if (!projectsAddr) return false;
  return projectsAddr === diaryAddr;
}

export async function fetchEmbeddingStatus(): Promise<EmbeddingAdminStatus> {
  const res = await apiFetch('/api/embedding');
  const body = await readJsonSafe(res);
  if (!res.ok) throw new AdminServiceError(res.status, errorCodeOf(body));
  return {
    projects: parseProjectsStatus(body.projects),
    service: parseServiceStatus(body.service),
    diaryActiveAddress: parseDiaryActiveAddress(body.diary),
  };
}

export function embeddingErrorKey(err: unknown): V2Key {
  if (!(err instanceof AdminServiceError)) return 'settings.admin.errFailed';
  if (err.status === 401 || err.status === 403) return 'settings.admin.errForbidden';
  if (err.status === 503 || err.status === 429) return 'settings.admin.errBusy';
  if (err.code === 'badState') return 'settings.embed.errDamaged';
  return 'settings.admin.errFailed';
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
