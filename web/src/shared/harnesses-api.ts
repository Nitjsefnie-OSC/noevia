// Coding-agent harnesses and their permission policy (plan 2026-12-03-9slot-autorouter §3).
// §3.1 `GET /api/code/harnesses`: types mirror the contract exactly. Labels, versions and every other value come from the server;
// nothing here names a harness, a vendor or a model. §3.2: the web app never sees, names or asks for a CLI's token files.
import { apiFetch } from './api';
import { cached, invalidateCached } from './request-cache';

/** How a harness can be signed in (§3.1 "Auth modes"). `cli_login` is the CLI's own login, run by the user in a terminal. */
export type HarnessAuthMode = 'api_key' | 'cli_login' | 'local' | (string & {});

/** §3.1: one registry row. `reason` is a code (for example `cannot_pin`) only when `available` is false. */
export interface Harness {
  id: string;
  label: string;
  available: boolean;
  reason: string | null;
  authModes: HarnessAuthMode[];
  /** From the CLI's own status command inside the user's sandbox home; never from a file read. */
  signedIn: boolean;
  /** True when the harness can run against this server's own models. */
  localEndpoint: boolean;
  version: string;
}

export interface HarnessesView {
  harnesses: Harness[];
}

/** A refused harness or policy request, with the HTTP status. */
export class HarnessRequestError extends Error {
  readonly status: number;
  constructor(status: number, message?: string) {
    super(message || `Request failed (${status})`);
    this.name = 'HarnessRequestError';
    this.status = status;
  }
}

/** True when this server has no such route (`code` feature off, or an older server): 404 or 405. */
export function isHarnessesMissing(err: unknown): boolean {
  return err instanceof HarnessRequestError && (err.status === 404 || err.status === 405);
}

async function request<T>(url: string, init: RequestInit = {}): Promise<T> {
  const headers = init.body !== undefined ? { 'Content-Type': 'application/json' } : undefined;
  const res = await apiFetch(url, { ...init, headers });
  let body: unknown = null;
  try { body = await res.json(); } catch { /* empty body */ }
  if (!res.ok) throw new HarnessRequestError(res.status, (body as { error?: string } | null)?.error);
  return body as T;
}

const HARNESSES_KEY = 'code:harnesses';
/** Set once this server answered 404/405 for the registry: it has no such route, so the page asks no more (#4009). */
let harnessesRouteMissing = false;

/** Forget what was learned about the registry route (a test, or a user's "Check again"). */
export function resetHarnessesProbe(): void {
  harnessesRouteMissing = false;
  invalidateCached(HARNESSES_KEY);
}

/** GET /api/code/harnesses (§3.1). Readers that mount together share one request. A server with no such route (404 or 405) is
 *  asked once per page load: every later read fails the same way without a request, so the console shows one miss, not one per
 *  mount. `recheck` (the "Check again" button) asks the server again. */
export function fetchHarnesses(recheck = false): Promise<Harness[]> {
  if (recheck) resetHarnessesProbe();
  else if (harnessesRouteMissing) return Promise.reject(new HarnessRequestError(404));
  return cached(HARNESSES_KEY, async () => {
    try {
      const body = await request<HarnessesView>('/api/code/harnesses');
      return Array.isArray(body?.harnesses) ? body.harnesses : [];
    } catch (err) {
      if (isHarnessesMissing(err)) harnessesRouteMissing = true;
      throw err;
    }
  });
}

// §3.3 Always / Ask / Never. The categories and the write rule are the contract's; `always | ask | never` = policy-leaves `Allow | Ask | Block`.
export const POLICY_CATEGORIES = ['read_workspace', 'edit_workspace', 'shell', 'network', 'read_outside_workspace', 'mcp_tools', 'os_actions'] as const;
export type PolicyCategory = (typeof POLICY_CATEGORIES)[number];
export type PolicyMode = 'always' | 'ask' | 'never';
export type PolicyProfile = Record<PolicyCategory, PolicyMode>;

/** §3.3 invariant: these categories write (edits, process kill, package install, devices, commands), so they can never be `always`. */
export const WRITE_CATEGORIES: ReadonlySet<PolicyCategory> = new Set<PolicyCategory>(['edit_workspace', 'shell', 'os_actions']);

/** Network use and connected tools are held back from Always too until their calls can be told apart with certainty (review of #4185). */
export const HELD_CATEGORIES: ReadonlySet<PolicyCategory> = new Set<PolicyCategory>(['network', 'mcp_tools']);

/** Whether `mode` is allowed for `category`: only the two read categories may be `always` (the server refuses the rest with a 400). */
export function policyModeAllowed(category: PolicyCategory, mode: PolicyMode): boolean {
  return !(mode === 'always' && (WRITE_CATEGORIES.has(category) || HELD_CATEGORIES.has(category)));
}

/** Everything asks until the person chooses otherwise. */
export const DEFAULT_POLICY: PolicyProfile = Object.fromEntries(POLICY_CATEGORIES.map((c) => [c, 'ask'])) as PolicyProfile;

/** Reads a stored profile defensively: unknown or disallowed values fall back to `ask`. */
export function normalisePolicy(raw: unknown): PolicyProfile {
  const src = (raw && typeof raw === 'object' ? raw : {}) as Record<string, unknown>;
  const out = { ...DEFAULT_POLICY };
  for (const c of POLICY_CATEGORIES) {
    const v = src[c];
    if ((v === 'always' || v === 'ask' || v === 'never') && policyModeAllowed(c, v)) out[c] = v;
  }
  return out;
}

// The contract stores the profile in the existing tool-policy store (§3.3) but names no HTTP route for it yet. Until the Backend half of
// PR4 lands one, the web app reads and writes this route, which only the QA stub serves; a server without it answers 404 and the editor
// says the policy is not available here.
const POLICY_URL = '/api/code/policy';

/** GET the person's policy profile. */
export async function fetchPolicy(): Promise<PolicyProfile> {
  const body = await request<{ policy?: unknown }>(POLICY_URL);
  return normalisePolicy(body?.policy);
}

/** PUT the whole profile; answers the stored profile. */
export async function savePolicy(policy: PolicyProfile): Promise<PolicyProfile> {
  const body = await request<{ policy?: unknown }>(POLICY_URL, { method: 'PUT', body: JSON.stringify({ policy }) });
  return normalisePolicy(body?.policy);
}
