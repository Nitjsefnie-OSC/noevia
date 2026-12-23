import { SERVICE_TOKEN_SCOPES, type ServiceToken, type ServiceTokenScope, type TokenDays } from '../data/service-tokens-api';

export const SERVICE_TOKEN_MAX = 6;
export const SERVICE_TOKEN_MIN_DAYS = 1;
export const SERVICE_TOKEN_MAX_DAYS = 90;
export const SERVICE_TOKEN_DEFAULT_DAYS = 90;
/** A Hermes app key with an end: shorter, as on the server. */
export const HERMES_TOKEN_MAX_DAYS = 30;
export const SERVICE_TOKEN_LABEL_MAX = 32;
export const SERVICE_TOKEN_DAY_MS = 24 * 60 * 60 * 1000;

const LABEL_RE = /^[a-z0-9-]{1,32}$/;

export function normalizeLabel(raw: string): string {
  return raw.trim();
}

export function isValidLabel(label: string): boolean {
  return LABEL_RE.test(label);
}

export function hasOwnerScope(scopes: readonly string[]): boolean {
  return scopes.includes('inference:owner');
}

/** Backend rule enforced client-side: inference:owner requires inference or inference:local. */
export function ownerScopeSatisfied(scopes: readonly string[]): boolean {
  if (!hasOwnerScope(scopes)) return true;
  return scopes.includes('inference') || scopes.includes('inference:local');
}

export function isOwnerToken(token: Pick<ServiceToken, 'scopes' | 'ownerClass'>): boolean {
  return token.ownerClass === true || hasOwnerScope(token.scopes);
}

export function isNeverExpiring(token: Pick<ServiceToken, 'never'>): boolean {
  return token.never === true;
}

/** The most days a key with these scopes may have, when it has an end. */
export function maxDaysFor(scopes: readonly string[]): number {
  return scopes.includes('workspace:hermes') ? HERMES_TOKEN_MAX_DAYS : SERVICE_TOKEN_MAX_DAYS;
}

export function parseDays(raw: string, max: number = SERVICE_TOKEN_MAX_DAYS): number | null {
  const trimmed = raw.trim();
  if (!/^[0-9]+$/.test(trimmed)) return null;
  const n = Number(trimmed);
  if (!Number.isInteger(n) || n < SERVICE_TOKEN_MIN_DAYS || n > max) return null;
  return n;
}

export function orderedScopes(selected: ReadonlySet<ServiceTokenScope>): ServiceTokenScope[] {
  return SERVICE_TOKEN_SCOPES.filter((s) => selected.has(s));
}

export type ServiceTokenValidationError =
  | 'limit'
  | 'label'
  | 'duplicate'
  | 'scopes'
  | 'ownerRequiresInference'
  | 'days';

export type ValidateCreateResult =
  | { ok: true; label: string; scopes: ServiceTokenScope[]; days: TokenDays }
  | { ok: false; code: ServiceTokenValidationError };

export function validateCreateToken(input: {
  rawLabel: string;
  selectedScopes: ReadonlySet<ServiceTokenScope>;
  rawDays: string;
  neverExpires?: boolean;
  existingLabels: readonly string[];
}): ValidateCreateResult {
  if (input.existingLabels.length >= SERVICE_TOKEN_MAX) return { ok: false, code: 'limit' };
  const label = normalizeLabel(input.rawLabel);
  if (!isValidLabel(label)) return { ok: false, code: 'label' };
  if (input.existingLabels.includes(label)) return { ok: false, code: 'duplicate' };
  const scopes = orderedScopes(input.selectedScopes);
  if (scopes.length === 0) return { ok: false, code: 'scopes' };
  if (!ownerScopeSatisfied(scopes)) return { ok: false, code: 'ownerRequiresInference' };
  if (input.neverExpires) {
    return { ok: true, label, scopes, days: 'never' };
  }
  const days = parseDays(input.rawDays);
  if (days === null) return { ok: false, code: 'days' };
  return { ok: true, label, scopes, days };
}
