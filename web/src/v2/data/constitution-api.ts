import { apiFetch } from '../../shared/api';

// Settings > Constitution API client over the PR #3864 routes plus the read-only version detail route.
// Never sends an Authorization header: admin mutations and history reads require a same-origin cookie session + CSRF.

export interface ConstitutionActive {
  seq: number;
  sha256: string;
  content: string;
  authorId: string;
  createdAt: number;
  summary: string;
}

export interface ConstitutionResponse {
  active: ConstitutionActive | null;
  readOnly: boolean;
}

export interface ConstitutionWriteResult {
  seq: number;
  sha256: string;
  createdAt: number;
  summary: string;
}

export interface ConstitutionVersionSummary {
  seq: number;
  sha256: string;
  authorId: string;
  createdAt: number;
  summary: string;
  active: boolean;
}

export interface ConstitutionVersionDetail extends ConstitutionVersionSummary {
  content: string;
}

export interface ConstitutionEvent {
  kind: string;
  seq: number;
  by: string;
  at: number;
}

export interface ConstitutionHistoryResponse {
  activeSeq: number | null;
  versions: ConstitutionVersionSummary[];
  events: ConstitutionEvent[];
}

export interface ConstitutionRollbackResult {
  seq: number;
  sha256: string;
  rolledBack: boolean;
}

export class ConstitutionApiError extends Error {
  status: number;
  code?: string;
  activeSeq?: number | null;

  constructor(message: string, status: number, code?: string, activeSeq?: number | null) {
    super(message);
    this.name = 'ConstitutionApiError';
    this.status = status;
    this.code = code;
    this.activeSeq = activeSeq;
  }
}

async function readJson<T>(url: string, init?: RequestInit): Promise<T> {
  const res = await apiFetch(url, init);
  const body = (await res.json().catch(() => ({}))) as Record<string, unknown>;
  if (!res.ok) {
    const message = typeof body.error === 'string' && body.error.trim() ? body.error : `HTTP ${res.status}`;
    const code = typeof body.code === 'string' ? body.code : undefined;
    const activeSeq =
      typeof body.activeSeq === 'number'
        ? body.activeSeq
        : body.activeSeq === null
          ? null
          : undefined;
    throw new ConstitutionApiError(message, res.status, code, activeSeq);
  }
  return body as T;
}

export function fetchConstitution(): Promise<ConstitutionResponse> {
  return readJson<ConstitutionResponse>('/api/constitution');
}

export function saveConstitution(
  content: string,
  summary: string,
  expectedActiveSeq?: number | null,
): Promise<ConstitutionWriteResult> {
  const payload: { content: string; summary: string; expectedActiveSeq?: number | null } = {
    content,
    summary,
  };
  if (expectedActiveSeq !== undefined) {
    payload.expectedActiveSeq = expectedActiveSeq;
  }
  return readJson<ConstitutionWriteResult>('/api/admin/constitution', {
    method: 'PUT',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify(payload),
  });
}

export function fetchConstitutionHistory(): Promise<ConstitutionHistoryResponse> {
  return readJson<ConstitutionHistoryResponse>('/api/admin/constitution/history');
}

export function fetchConstitutionVersion(seq: number): Promise<ConstitutionVersionDetail> {
  return readJson<ConstitutionVersionDetail>(`/api/admin/constitution/versions/${encodeURIComponent(String(seq))}`);
}

export function rollbackConstitution(seq: number): Promise<ConstitutionRollbackResult> {
  return readJson<ConstitutionRollbackResult>('/api/admin/constitution/rollback', {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ seq }),
  });
}
