// "Connect Gmail" (Settings, Accounts & AI): what the server says about a mailbox. Every value is checked against its closed list and anything else is dropped:
// apart from the mailboxes' own addresses, no text of the server is ever shown. Nothing here is logged, kept or put into an address.
import { apiFetch } from './api';

export const MAIL_IDS = ['his', 'novie'] as const;
export type MailId = (typeof MAIL_IDS)[number];
export const MAIL_STATES = ['none', 'waiting', 'connected', 'ended', 'unknown'] as const;
/** `other_rights` is this page's own: connected, but with rights it did not plan for. The server never says it. */
export type MailState = (typeof MAIL_STATES)[number] | 'other_rights';
export const MAIL_REASONS = ['refused', 'project', 'rights', 'switched_off', 'us'] as const;
export type MailReason = (typeof MAIL_REASONS)[number];
const MAIL_RIGHTS = ['read', 'modify'] as const;
type MailRight = (typeof MAIL_RIGHTS)[number];
/** What each mailbox may have been given. With anything more or less nothing of what the page promises about it holds, and it says that instead. */
const EXPECTED: Record<MailId, (rights: readonly MailRight[]) => boolean> = {
  his: (r) => r.length === 1 && r[0] === 'read',
  novie: (r) => r.includes('modify'),
};

export interface MailAccount {
  id: MailId;
  state: MailState;
  address: string | null;
  since: number | null;
  lastRead: number | null;
  endedAt: number | null;
  /** Only with `ended`; null: ended for a reason this page has no words for. */
  reason: MailReason | null;
  /** Only with `unknown`: the state it had at `checkedAt`. */
  last: MailState | null;
  checkedAt: number | null;
  /** Another Google account than expected came back a moment ago. */
  lastTry: string | null;
}

export const oneOf = <T extends string>(list: readonly T[], v: unknown): T | null => (typeof v === 'string' && (list as readonly string[]).includes(v) ? v as T : null);

const ADDRESS = /^[a-z0-9.!#$%&*+/=?^_{|}~-]{1,64}@(?:[a-z0-9](?:[a-z0-9-]{0,62}[a-z0-9])?\.){1,8}[a-z]{2,24}$/i;
/** A mail address in plain letters, or null: the only text of the server the page shows. */
export const mailAddress = (v: unknown): string | null => (typeof v === 'string' && v.length <= 254 && ADDRESS.test(v) ? v : null);

const FIRST = Date.UTC(2004, 3, 1); // Gmail's first day
const time = (v: unknown, now: number): number | null => {
  const at = typeof v === 'string' && /^\d{4}-\d\d-\d\dT/.test(v) ? Date.parse(v) : NaN;
  return at >= FIRST && at <= now + 86_400_000 ? at : null;
};

/** One mailbox as the page uses it, or null for one it does not know. */
export function parseMailAccount(v: unknown, now = Date.now()): MailAccount | null {
  if (!v || typeof v !== 'object') return null;
  const o = v as Record<string, unknown>;
  const id = oneOf(MAIL_IDS, o.id);
  if (!id) return null;
  const said = oneOf(MAIL_STATES, o.state) ?? 'unknown';
  const given = Array.isArray(o.rights) ? o.rights.map((r) => oneOf(MAIL_RIGHTS, r)) : [];
  const rightsKnown = !given.includes(null) && EXPECTED[id](given as MailRight[]);
  const state: MailState = said === 'connected' && !rightsKnown ? 'other_rights' : said;
  const last = state === 'unknown' ? oneOf(MAIL_STATES, o.last) : null;
  const tried = o.lastTry && typeof o.lastTry === 'object' ? mailAddress((o.lastTry as Record<string, unknown>).address) : null;
  return {
    id, state,
    address: mailAddress(o.address),
    since: time(o.since, now), lastRead: time(o.lastRead, now), endedAt: time(o.endedAt, now),
    reason: state === 'ended' ? oneOf(MAIL_REASONS, o.reason) : null,
    last: last === 'unknown' ? null : last,
    checkedAt: time(o.checkedAt, now),
    lastTry: tried,
  };
}

/** 'hidden': the server has no mail for this account. */
export type MailRead = { kind: 'accounts'; accounts: MailAccount[] } | { kind: 'hidden' } | { kind: 'failed' };

export async function fetchMailAccounts(signal?: AbortSignal): Promise<MailRead> {
  try {
    const r = await apiFetch('/api/mail/accounts', { signal, cache: 'no-store' });
    if (r.status === 404) return { kind: 'hidden' };
    if (!r.ok) return { kind: 'failed' };
    const body = (await r.json()) as { accounts?: unknown };
    if (!Array.isArray(body?.accounts)) return { kind: 'failed' };
    const list = body.accounts.map((a) => parseMailAccount(a)).filter((a): a is MailAccount => a !== null);
    // His first, and each once.
    return { kind: 'accounts', accounts: MAIL_IDS.flatMap((id) => list.find((a) => a.id === id) ?? []) };
  } catch { return { kind: 'failed' }; }
}

const codeOf = async (r: Response): Promise<unknown> => { try { return ((await r.json()) as { code?: unknown } | null)?.code; } catch { return undefined; } };

/** Google's own page and no other: https, this very host, no login and no port in the address. */
export function googleAddress(v: unknown): string | null {
  if (typeof v !== 'string' || v.length > 4096) return null;
  try {
    const u = new URL(v);
    return u.protocol === 'https:' && u.hostname === 'accounts.google.com' && !u.port && !u.username && !u.password ? u.href : null;
  } catch { return null; }
}

export type MailStart = { kind: 'go'; url: string } | { kind: 'already' } | { kind: 'service' } | { kind: 'failed' };
export async function startMailConnect(id: MailId): Promise<MailStart> {
  try {
    const r = await apiFetch(`/api/mail/accounts/${id}/connect`, { method: 'POST' });
    if (!r.ok) {
      const code = await codeOf(r);
      return { kind: r.status === 409 && code === 'connected' ? 'already' : r.status === 503 && code === 'service' ? 'service' : 'failed' };
    }
    const url = googleAddress(((await r.json()) as { url?: unknown } | null)?.url);
    return url ? { kind: 'go', url } : { kind: 'failed' };
  } catch { return { kind: 'failed' }; }
}

/** 'both': gone here and at Google. 'here': gone here only. 'service': the server says that nothing changed. 'unsure': no answer that says either. */
export type MailEnd = 'both' | 'here' | 'service' | 'unsure';
export async function disconnectMail(id: MailId): Promise<MailEnd> {
  try {
    const r = await apiFetch(`/api/mail/accounts/${id}`, { method: 'DELETE' });
    if (!r.ok) return r.status === 503 && (await codeOf(r)) === 'service' ? 'service' : 'unsure';
    const body = (await r.json()) as { disconnected?: unknown; revokedAtGoogle?: unknown } | null;
    if (body?.disconnected !== true) return 'unsure';
    return body.revokedAtGoogle === true ? 'both' : 'here';
  } catch { return 'unsure'; }
}
