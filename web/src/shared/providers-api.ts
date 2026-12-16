import { createProvider, deleteProvider, fetchProviders, getJson, postJson, putJson, testProvider } from './api';
import { cached, invalidateCached } from './request-cache';
import type { Provider } from './types';

export { createProvider, deleteProvider, fetchProviders, testProvider };

const DRIVERS_CACHE_KEY = 'noevia:provider-drivers';
const STATUS_CACHE_KEY = 'noevia:provider-status';

export interface ProviderDriverField {
  key: string;
  label: string;
  kind: 'text' | 'secret' | 'url' | 'int';
  required: boolean;
}

export interface ProviderDriver {
  id: string;
  label: string;
  icon: string;
  featured: boolean;
  defaultBaseUrl: string | null;
  defaultPort: number | null;
  fields: ProviderDriverField[];
  keyRequired: boolean;
}

export interface ProviderDriversResponse {
  drivers: ProviderDriver[];
}

export type ProviderHealthStatus = 'ready' | 'warning' | 'error' | 'disabled';

export type ProviderStatusReason =
  | 'not_found'
  | 'unauthenticated'
  | 'unavailable'
  | 'not_approved'
  | 'invalid_url'
  | 'disabled';

export interface ProviderStatusModel {
  id: string;
  kind: string;
  /** Backend gap (S3c): the engine could not load this model; `failedReason` says why. Absent on today's server. */
  failed?: boolean;
  failedReason?: string;
  /** #4074: true when a chat may pick this model directly. */
  pickable?: boolean;
  /** Legacy #4074 compatibility flag. */
  plainChat?: boolean;
}

export interface ProviderStatusEntry {
  id: string;
  status: ProviderHealthStatus;
  reason?: ProviderStatusReason;
  checkedAt: number;
  version?: string;
  /** Backend gap (S3c): a short note when this version has a known problem or an update (T3 version advisory). */
  versionAdvisory?: string;
  /** #4074: non-local chat source id ("cli:<rowId>" or "provider:<rowId>") when a chat may pick this provider directly. */
  chatSource?: string;
  models: ProviderStatusModel[];
  error?: string;
}

export interface ProviderStatusResponse {
  providers: ProviderStatusEntry[];
}

export interface DiscoveredProvider {
  machineId: string;
  address: string;
  port: number;
  driverGuess: string;
  models: ProviderStatusModel[];
}

/** True when the server returned 404 (e.g. `aiProviders` flag is off on the server). */
export function isNotFoundError(err: unknown): boolean {
  return typeof err === 'object' && err !== null && (err as { status?: unknown }).status === 404;
}

/** True when the server returned 404 or 405 (endpoint missing or disabled). */
export function isEndpointMissingError(err: unknown): boolean {
  const status = typeof err === 'object' && err !== null ? (err as { status?: unknown }).status : undefined;
  return status === 404 || status === 405;
}

/** True when the server returned 403 or 404 (admin-only or disabled endpoint). */
export function isForbiddenOrNotFoundError(err: unknown): boolean {
  const status = typeof err === 'object' && err !== null ? (err as { status?: unknown }).status : undefined;
  return status === 403 || status === 404;
}

/** GET /api/providers/drivers (S2a contract). */
export function fetchProviderDrivers(): Promise<ProviderDriversResponse> {
  return cached(DRIVERS_CACHE_KEY, () => getJson<ProviderDriversResponse>('/api/providers/drivers'));
}

/** GET /api/providers/status (S2a contract). */
export function fetchProviderStatus(opts?: { refresh?: boolean }): Promise<ProviderStatusResponse> {
  if (opts?.refresh) invalidateCached(STATUS_CACHE_KEY);
  return cached(STATUS_CACHE_KEY, () => getJson<ProviderStatusResponse>('/api/providers/status'));
}

/** PUT /api/providers/{id} { enabled } (S2b contract). */
export function setProviderEnabled(id: string, enabled: boolean): Promise<Provider> {
  return putJson<Provider>(`/api/providers/${encodeURIComponent(id)}`, { enabled });
}

/** POST /api/providers/discover (S2b contract, admin only). */
export function discoverProviders(): Promise<DiscoveredProvider[]> {
  return postJson<DiscoveredProvider[]>('/api/providers/discover', {});
}

/** The detail pane's auto-saved fields. PUT /api/providers/{id} keeps every field left out. `accentColor` is sent only when
 *  the server's row carries it (the server lists the field once it stores it). */
export interface ProviderPatch {
  label?: string;
  baseUrl?: string;
  apiKey?: string;
  accentColor?: string | null;
}

/** PUT /api/providers/{id} with only the changed fields. */
export function patchProvider(id: string, patch: ProviderPatch): Promise<Provider> {
  return putJson<Provider>(`/api/providers/${encodeURIComponent(id)}`, patch);
}
