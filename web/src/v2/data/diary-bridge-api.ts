import { apiFetch, readApiJson } from '../../shared/api';

// Owner-only client for the Hermes Diary bridge read-lock endpoints (/api/diary/hermes-bridge/*).
// Uses the shared apiFetch helper (session cookie + X-CSRF-Token header, same-origin only).
// Never requests, stores, or returns Diary content, bearer tokens, or raw session IDs.

export type DiaryTaintScopeMode = 'account' | 'token';

export interface TaintedTokenStatus {
  tokenId: string;
  label: string;
  tokenPresent: boolean;
  tainted: boolean;
  firstTaintedAtMs: number;
  lastReadAtMs: number;
  minClearAtMs: number;
  readCount: number;
  canClearNow: boolean;
  hasActiveGrant: boolean;
}

export interface DiaryBridgeStatus {
  enabled: boolean;
  surfaceBEnabled: boolean;
  diaryTainted: boolean;
  accountTainted: boolean;
  taintStoreCorrupt: boolean;
  taintScopeMode: DiaryTaintScopeMode;
  persistentGrantEnabled: boolean;
  taintMinClearHours: number;
  taintLastReadAtMs: number | null;
  taintMinClearAtMs: number | null;
  lastTokenId: string | null;
  activeGrantCount: number;
  taintedTokens: TaintedTokenStatus[];
  taintedLineageCount: number;
}

export type ClearTaintErrorCode =
  | 'taint_clear_too_early'
  | 'active_grants_present'
  | 'account_taint_active'
  | 'taint_store_corrupt'
  | 'unknown';

export interface ClearTaintResult {
  ok: boolean;
  clearedAtMs?: number;
  wasTainted?: boolean;
  errorCode?: ClearTaintErrorCode;
  minClearAtMs?: number;
  retryAfterMs?: number;
}

function asFiniteMs(value: unknown): number | null {
  return typeof value === 'number' && Number.isFinite(value) && value > 0 ? value : null;
}

function asNonNegInt(value: unknown): number {
  return typeof value === 'number' && Number.isFinite(value) && value >= 0 ? Math.floor(value) : 0;
}

function isLowerHex32(value: unknown): value is string {
  return typeof value === 'string' && /^[0-9a-f]{32}$/.test(value);
}

function sanitizeLabel(value: unknown): string {
  if (typeof value !== 'string') return 'unknown';
  const cleaned = value.trim().slice(0, 64);
  return cleaned.length > 0 ? cleaned : 'unknown';
}

function parseTaintedToken(raw: unknown): TaintedTokenStatus | null {
  if (!raw || typeof raw !== 'object') return null;
  const r = raw as Record<string, unknown>;
  if (!isLowerHex32(r.tokenId)) return null;
  if (r.tainted !== true) return null;
  const lastReadAtMs = asFiniteMs(r.lastReadAtMs);
  const minClearAtMs = asFiniteMs(r.minClearAtMs);
  if (lastReadAtMs === null || minClearAtMs === null) return null;
  return {
    tokenId: r.tokenId,
    label: sanitizeLabel(r.label),
    tokenPresent: r.tokenPresent === true,
    tainted: true,
    firstTaintedAtMs: asFiniteMs(r.firstTaintedAtMs) ?? lastReadAtMs,
    lastReadAtMs,
    minClearAtMs,
    readCount: Math.max(1, asNonNegInt(r.readCount)),
    canClearNow: r.canClearNow === true,
    hasActiveGrant: r.hasActiveGrant === true,
  };
}

export function parseDiaryBridgeStatus(raw: unknown): DiaryBridgeStatus | null {
  if (!raw || typeof raw !== 'object') return null;
  const r = raw as Record<string, unknown>;
  if (typeof r.enabled !== 'boolean') return null;
  const mode: DiaryTaintScopeMode = r.taintScopeMode === 'token' ? 'token' : 'account';
  const rawTokens = Array.isArray(r.taintedTokens) ? r.taintedTokens : [];
  const taintedTokens = rawTokens
    .map(parseTaintedToken)
    .filter((t): t is TaintedTokenStatus => t !== null);
  const activeGrantCount = Array.isArray(r.activeGrants) ? r.activeGrants.length : 0;
  const minClearHours =
    typeof r.taintMinClearHours === 'number' &&
    Number.isFinite(r.taintMinClearHours) &&
    r.taintMinClearHours >= 1 &&
    r.taintMinClearHours <= 168
      ? Math.floor(r.taintMinClearHours)
      : 24;
  return {
    enabled: r.enabled,
    surfaceBEnabled: r.surfaceBEnabled === true,
    diaryTainted: r.diaryTainted === true,
    accountTainted: r.accountTainted === true,
    taintStoreCorrupt: r.taintStoreCorrupt === true,
    taintScopeMode: mode,
    persistentGrantEnabled: r.persistentGrantEnabled === true,
    taintMinClearHours: minClearHours,
    taintLastReadAtMs: asFiniteMs(r.taintLastReadAtMs),
    taintMinClearAtMs: asFiniteMs(r.taintMinClearAtMs),
    lastTokenId: typeof r.lastTokenId === 'string' ? r.lastTokenId.slice(0, 64) : null,
    activeGrantCount,
    taintedTokens,
    taintedLineageCount: asNonNegInt(r.taintedLineageCount),
  };
}

/**
 * Fetches owner-only Diary read lock status.
 * Returns `null` when the bridge is disabled or unavailable for this account (403/404).
 */
export async function fetchDiaryBridgeStatus(): Promise<DiaryBridgeStatus | null> {
  const res = await apiFetch('/api/diary/hermes-bridge/status');
  if (res.status === 404 || res.status === 403) return null;
  if (!res.ok) throw new Error('diary_status_failed');
  const raw: unknown = await res.json();
  const parsed = parseDiaryBridgeStatus(raw);
  if (!parsed) throw new Error('diary_status_invalid');
  return parsed;
}

export async function clearDiaryTaint(tokenId?: string): Promise<ClearTaintResult> {
  const payload: { confirmed: true; tokenId?: string } = { confirmed: true };
  if (tokenId !== undefined) payload.tokenId = tokenId;
  const res = await apiFetch('/api/diary/hermes-bridge/taint/clear', {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify(payload),
  });
  if (res.ok) {
    const data = await readApiJson<{ clearedAtMs?: unknown; wasTainted?: unknown }>(res);
    return {
      ok: true,
      clearedAtMs: asFiniteMs(data?.clearedAtMs) ?? undefined,
      wasTainted: data?.wasTainted === true,
    };
  }
  let body: Record<string, unknown> = {};
  try {
    const parsed: unknown = await res.json();
    if (parsed && typeof parsed === 'object') body = parsed as Record<string, unknown>;
  } catch {
    body = {};
  }
  const errRaw = body.error;
  const errorCode: ClearTaintErrorCode =
    errRaw === 'taint_clear_too_early' ||
    errRaw === 'active_grants_present' ||
    errRaw === 'account_taint_active' ||
    errRaw === 'taint_store_corrupt'
      ? errRaw
      : 'unknown';
  return {
    ok: false,
    errorCode,
    minClearAtMs: asFiniteMs(body.minClearAtMs) ?? undefined,
    retryAfterMs:
      typeof body.retryAfterMs === 'number' && Number.isFinite(body.retryAfterMs) && body.retryAfterMs >= 0
        ? Math.floor(body.retryAfterMs)
        : undefined,
  };
}
