import { apiFetch, readApiJson } from '../../shared/api';

// Administrator service tokens (/api/admin/service-tokens): dedicated, revocable credentials
// for external integrations and the inbound gateway. Calls use the shared apiFetch helper so
// the signed-in browser session cookie and X-CSRF-Token header are sent automatically.

export const SERVICE_TOKEN_SCOPES = [
  'chat',
  'agent',
  'brain_read',
  'inference',
  'inference:local',
  'inference:owner',
  'inference:swap',
] as const;

export type ServiceTokenScope = (typeof SERVICE_TOKEN_SCOPES)[number];

export interface ServiceToken {
  id: string;
  label: string;
  scopes: string[];
  ownerClass: boolean;
  createdAt: number;
  lastUsedAt: number;
  expiresAt: number | null;
  never: boolean;
}

export interface CreatedServiceToken {
  id: string;
  label: string;
  token: string;
  expiresAt: number | null;
  never: boolean;
  scopes: string[];
  ownerClass: boolean;
}

export interface CreateServiceTokenInput {
  label: string;
  /** `workspace:hermes` is minted alone, by the Hermes phone app card; the generic form does not offer it. */
  scopes: ServiceTokenScope[] | ['workspace:hermes'];
  days: number | 'never';
}

interface RawServiceToken {
  id?: unknown;
  label?: unknown;
  scopes?: unknown;
  ownerClass?: unknown;
  createdAt?: unknown;
  lastUsedAt?: unknown;
  expiresAt?: unknown;
  never?: unknown;
}

function asScopes(value: unknown): string[] {
  return Array.isArray(value) ? value.filter((x): x is string => typeof x === 'string') : [];
}

function asTimestamp(value: unknown): number {
  return typeof value === 'number' && Number.isFinite(value) ? value : 0;
}

function asOptionalTimestamp(value: unknown): number | null {
  return typeof value === 'number' && Number.isFinite(value) && value > 0 ? value : null;
}

function parseToken(raw: RawServiceToken): ServiceToken | null {
  if (typeof raw?.id !== 'string' || typeof raw?.label !== 'string') return null;
  const scopes = asScopes(raw.scopes);
  const ownerClass = typeof raw.ownerClass === 'boolean' ? raw.ownerClass : scopes.includes('inference:owner');
  const never = raw.never === true || raw.expiresAt === null;
  return {
    id: raw.id,
    label: raw.label,
    scopes,
    ownerClass,
    createdAt: asTimestamp(raw.createdAt),
    lastUsedAt: asTimestamp(raw.lastUsedAt),
    expiresAt: never ? null : asOptionalTimestamp(raw.expiresAt),
    never,
  };
}

export async function listServiceTokens(): Promise<ServiceToken[]> {
  const data = await readApiJson<{ tokens?: RawServiceToken[] }>(await apiFetch('/api/admin/service-tokens'));
  const rows = Array.isArray(data?.tokens) ? data.tokens : [];
  return rows.map(parseToken).filter((t): t is ServiceToken => t !== null);
}

export async function createServiceToken(input: CreateServiceTokenInput): Promise<CreatedServiceToken> {
  const data = await readApiJson<{
    id: string;
    label: string;
    token: string;
    expiresAt: number | null;
    never?: unknown;
    scopes?: unknown;
    ownerClass?: unknown;
  }>(
    await apiFetch('/api/admin/service-tokens', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({
        label: input.label,
        scopes: input.scopes,
        days: input.days,
      }),
    }),
  );
  const scopes = asScopes(data.scopes);
  const ownerClass = typeof data.ownerClass === 'boolean' ? data.ownerClass : scopes.includes('inference:owner');
  const never = data.never === true || data.expiresAt === null;
  return {
    id: data.id,
    label: data.label,
    token: data.token,
    expiresAt: never ? null : asOptionalTimestamp(data.expiresAt),
    never,
    scopes,
    ownerClass,
  };
}

export async function revokeServiceToken(id: string): Promise<void> {
  await readApiJson<{ ok?: boolean }>(
    await apiFetch(`/api/admin/service-tokens/${encodeURIComponent(id)}`, { method: 'DELETE' }),
  );
}
