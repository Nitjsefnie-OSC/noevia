// Subscription sign-in (contract 2026-12-04-cli-runner-contract.md, slices 1 and 2): the caller's own sign-in to a command-line
// program the server runs for them. Every route acts on the caller's own account; nothing here names another account.
// The terminal is an event stream down (GET …/events) and ordinary gated POSTs up (input, resize, cancel); there is no WebSocket.
// Terminal bytes, in either direction, are handed to the terminal and to the input POST only: never logged, stored or echoed.
import { apiFetch } from './api';
import { streamSseFrames } from './agui-sse';

export const CLI_NAMES = ['claude', 'agy', 'freebuff', 'codex'] as const;
export type CliName = (typeof CLI_NAMES)[number];

export type CliState = 'checking' | 'not_installed' | 'signed_out' | 'signed_in' | 'needs_attention' | 'unavailable' | 'unknown';
const CLI_STATES: readonly CliState[] = ['checking', 'not_installed', 'signed_out', 'signed_in', 'needs_attention', 'unavailable', 'unknown'];

/** The server's own word on one place a sign-in could be used in. `reason` is a code, only when `ok` is false. */
export interface CliUse { ok: boolean; reason: string | null }

export interface CliProvider {
  cli: CliName;
  /** The server's English wording; the page words a row from its own catalogue by `cli` and uses this only for an unknown one. */
  title: string;
  via: string;
  installed: boolean;
  version: string | null;
  state: CliState;
  plan: string | null;
  /** Masked by the server (`s…@gmail.com`). Shown as given. */
  email: string | null;
  checkedAt: number | null;
  canSignIn: boolean;
  /** S4a: the account's own switch. Off keeps the sign-in but takes no turns; a server without the switch (or an unswitchable row) reads as on. */
  enabled: boolean;
  /** Set while a sign-in is running, so a reload can reattach to it. */
  loginId: string | null;
  /** #4110: set on logout responses; false when the CLI's remote revoke failed, timed out, or could not run. */
  revokeConfirmed?: boolean;
  /** #4110: structured reason when revokeConfirmed is false. Never carries raw CLI output or tokens. */
  revokeFailure?: 'failed' | 'timed_out' | 'unavailable';
  /** Where the account can be used, by the server's answer. Left out by a server that does not say. */
  uses?: { chat?: CliUse; code?: CliUse; novie?: CliUse };
  /** The account's models: ids a chat may send. null or left out: the server does not know them, so no number is shown. */
  models?: { id: string; name: string }[] | null;
}

export interface CliLogin {
  loginId: string;
  expiresAt: number | null;
}

export type CliExitReason = 'done' | 'cancelled' | 'timeout' | 'error';

export type CliLoginEvent =
  | { t: 'out'; d: string; replay: boolean }
  | { t: 'url'; href: string }
  | { t: 'exit'; code: number; reason: CliExitReason }
  | { t: 'status'; provider: CliProvider };

/** An error from a CLI route: the HTTP status, the contract's `code`, a `Retry-After` in seconds, and for a 409 `login_in_progress` the running login. */
export type CliApiError = Error & { status: number; code?: string; retryAfter?: number; loginId?: string };

/** The largest input body the server takes (§5.2). */
export const CLI_INPUT_MAX_BYTES = 4096;

/** The hosts a sign-in page may be on (§6). The server filters too; the page checks again before it makes a link. */
export const SIGN_IN_HOSTS: readonly string[] = ['claude.ai', 'platform.claude.com', 'console.anthropic.com', 'accounts.google.com', 'auth.openai.com'];

/** The address to open for a `url` event, or null when it is not https on an allowed host (or carries a login or a port). */
export function signInHref(href: unknown): string | null {
  if (typeof href !== 'string') return null;
  let url: URL;
  try { url = new URL(href); } catch { return null; }
  if (url.protocol !== 'https:' || url.username || url.password || url.port) return null;
  return SIGN_IN_HOSTS.includes(url.hostname) ? url.href : null;
}

const isCli = (v: unknown): v is CliName => typeof v === 'string' && (CLI_NAMES as readonly string[]).includes(v);
const str = (v: unknown): string | null => (typeof v === 'string' && v ? v : null);

function parseUse(v: unknown): CliUse | undefined {
  const o = v as { ok?: unknown; reason?: unknown } | null | undefined;
  return typeof o?.ok === 'boolean' ? { ok: o.ok, reason: o.ok ? null : str(o.reason) } : undefined;
}

function parseUses(v: unknown): CliProvider['uses'] {
  if (typeof v !== 'object' || v === null) return undefined;
  const o = v as Record<string, unknown>;
  const [chat, code, novie] = [parseUse(o.chat), parseUse(o.code), parseUse(o.novie)];
  return chat || code || novie ? { ...(chat ? { chat } : {}), ...(code ? { code } : {}), ...(novie ? { novie } : {}) } : undefined;
}

function parseModels(v: unknown): { id: string; name: string }[] | undefined {
  if (!Array.isArray(v)) return undefined;
  const seen = new Set<string>();
  return v.flatMap((m) => {
    const id = str((m as { id?: unknown } | null)?.id);
    if (!id || seen.has(id)) return [];
    seen.add(id);
    return [{ id, name: str((m as { name?: unknown }).name) ?? id }];
  });
}

/** One provider object as the page uses it, or null for a shape it cannot read (an unknown `cli` is dropped). */
export function parseCliProvider(v: unknown): CliProvider | null {
  if (typeof v !== 'object' || v === null) return null;
  const o = v as Record<string, unknown>;
  if (!isCli(o.cli)) return null;
  const state = CLI_STATES.includes(o.state as CliState) ? (o.state as CliState) : 'unavailable';
  const uses = parseUses(o.uses);
  const models = parseModels(o.models);
  return {
    cli: o.cli,
    title: str(o.title) ?? o.cli,
    via: str(o.via) ?? '',
    installed: o.installed === true,
    version: str(o.version),
    state,
    plan: str(o.plan),
    email: str(o.email),
    checkedAt: typeof o.checkedAt === 'number' ? o.checkedAt : null,
    canSignIn: o.canSignIn === true,
    enabled: o.enabled !== false,
    loginId: str(o.loginId),
    ...(typeof o.revokeConfirmed === 'boolean' ? { revokeConfirmed: o.revokeConfirmed } : {}),
    ...(o.revokeFailure === 'failed' || o.revokeFailure === 'timed_out' || o.revokeFailure === 'unavailable'
      ? { revokeFailure: o.revokeFailure }
      : {}),
    ...(uses ? { uses } : {}),
    ...(models ? { models } : {}),
  };
}

async function call<T>(url: string, init: RequestInit = {}): Promise<T> {
  const res = await apiFetch(url, init);
  if (res.status === 204) {
    await res.arrayBuffer().catch(() => undefined);
    return undefined as T;
  }
  let body: Record<string, unknown> | null = null;
  try { body = (await res.json()) as Record<string, unknown>; } catch { /* empty or not JSON */ }
  if (!res.ok) {
    const err = new Error(str(body?.error) ?? `Request failed (${res.status})`) as CliApiError;
    err.status = res.status;
    const code = str(body?.code);
    if (code) err.code = code;
    const loginId = str(body?.loginId);
    if (loginId) err.loginId = loginId;
    const wait = Number(res.headers.get('Retry-After'));
    if (Number.isFinite(wait) && wait > 0) err.retryAfter = Math.min(wait, 300);
    throw err;
  }
  return body as T;
}

const post = <T>(url: string, body: unknown = {}) =>
  call<T>(url, { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(body) });

const base = (cli: CliName) => `/api/cli-providers/${cli}`;
const loginBase = (cli: CliName, loginId: string) => `${base(cli)}/login/${encodeURIComponent(loginId)}`;

export async function fetchCliProviders(): Promise<CliProvider[]> {
  const body = await call<{ providers?: unknown }>('/api/cli-providers');
  const list = Array.isArray(body?.providers) ? body.providers : [];
  return list.map(parseCliProvider).filter((p): p is CliProvider => p !== null);
}

async function providerFrom(p: Promise<unknown>): Promise<CliProvider> {
  const parsed = parseCliProvider(await p);
  if (!parsed) throw Object.assign(new Error('Unexpected answer'), { status: 500 }) as CliApiError;
  return parsed;
}

/** PUT /api/cli-providers/<cli>/enabled: turns the account on or off for chats. Never signs out or removes a credential. */
export async function setCliProviderEnabled(cli: CliName, enabled: boolean): Promise<boolean> {
  const res = await call<{ enabled?: unknown }>(`${base(cli)}/enabled`, { method: 'PUT', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify({ enabled }) });
  return res?.enabled !== false;
}

export const refreshCliProvider = (cli: CliName) => providerFrom(post(`${base(cli)}/refresh`));
export const logoutCli = (cli: CliName) => providerFrom(post(`${base(cli)}/logout`));

export async function startCliLogin(cli: CliName): Promise<CliLogin> {
  const body = await post<{ loginId?: unknown; expiresAt?: unknown }>(`${base(cli)}/login`);
  const loginId = str(body?.loginId);
  if (!loginId) throw Object.assign(new Error('Unexpected answer'), { status: 500 }) as CliApiError;
  return { loginId, expiresAt: typeof body.expiresAt === 'number' ? body.expiresAt : null };
}

export const sendCliInput = (cli: CliName, loginId: string, d: string) => post<void>(`${loginBase(cli, loginId)}/input`, { d });
export const resizeCliLogin = (cli: CliName, loginId: string, cols: number, rows: number) =>
  post<void>(`${loginBase(cli, loginId)}/resize`, { cols: Math.min(400, Math.max(20, cols)), rows: Math.min(200, Math.max(5, rows)) });
export const cancelCliLogin = (cli: CliName, loginId: string) => post<void>(`${loginBase(cli, loginId)}/cancel`);

const bytes = new TextEncoder();
/** Splits typed or pasted text into pieces whose input body (`{"d":…}` as JSON) is at most 4 KiB, never inside a character. */
export function chunkCliInput(text: string, maxBody = CLI_INPUT_MAX_BYTES): string[] {
  const budget = maxBody - JSON.stringify({ d: '' }).length;
  const out: string[] = [];
  let cur = '';
  let used = 0;
  for (const ch of text) {
    const cost = bytes.encode(JSON.stringify(ch)).length - 2;
    if (used + cost > budget && cur) { out.push(cur); cur = ''; used = 0; }
    cur += ch;
    used += cost;
  }
  if (cur) out.push(cur);
  return out;
}

function parseEvent(data: string): CliLoginEvent | null {
  let o: Record<string, unknown>;
  try {
    const v: unknown = JSON.parse(data);
    if (typeof v !== 'object' || v === null) return null;
    o = v as Record<string, unknown>;
  } catch { return null; }
  switch (o.t) {
    case 'out': return typeof o.d === 'string' ? { t: 'out', d: o.d, replay: o.replay === true } : null;
    case 'url': return typeof o.href === 'string' ? { t: 'url', href: o.href } : null;
    case 'exit': {
      const reason = (['done', 'cancelled', 'timeout', 'error'] as const).find((r) => r === o.reason) ?? 'error';
      return { t: 'exit', code: typeof o.code === 'number' ? o.code : -1, reason };
    }
    case 'status': {
      // Only `{ t: 'status', provider: {…§2 object…} }` (§14.3).
      const provider = parseCliProvider(o.provider);
      return provider ? { t: 'status', provider } : null;
    }
    default: return null;
  }
}

/** An event id: the login's event sequence number (§5.1, §14.2), from 1 up by 1 for every event of any kind; null when absent or not one. */
function eventSeq(id: string | undefined): number | null {
  if (id === undefined || !/^\d+$/.test(id)) return null;
  const n = Number(id);
  return Number.isSafeInteger(n) && n > 0 ? n : null;
}

/** Reads a login's event stream from just after event `after` (null: a first attach, which replays the buffer) until the server ends it
 *  or `signal` aborts. `onEvent` gets each event with its sequence number. Throws a CliApiError when the stream cannot be opened (404: no
 *  such login). */
export async function streamCliLoginEvents(
  cli: CliName,
  loginId: string,
  after: number | null,
  onEvent: (event: CliLoginEvent, seq: number | null) => void,
  signal: AbortSignal,
): Promise<void> {
  const headers = new Headers({ Accept: 'text/event-stream' });
  if (after !== null) headers.set('Last-Event-ID', String(after));
  const url = `${loginBase(cli, loginId)}/events${after !== null ? `?after=${after}` : ''}`;
  const res = await apiFetch(url, { headers, signal });
  if (!res.ok || !res.body) {
    await res.arrayBuffer().catch(() => undefined);
    const err = new Error(`Request failed (${res.status})`) as CliApiError;
    err.status = res.status;
    throw err;
  }
  await streamSseFrames(res.body, (frame) => {
    const event = parseEvent(frame.data);
    if (event) onEvent(event, eventSeq(frame.id));
  }, signal);
}
