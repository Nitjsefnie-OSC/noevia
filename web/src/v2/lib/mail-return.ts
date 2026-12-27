// The way back from Google. The server answers it with `/#/settings/accounts-ai?mail=<mailbox>&result=<word>`. Both are words of closed lists, taken out of the
// address before anything else reads it (a reload for a newer build, a page that remembers where it was). An unknown word counts as "failed" and is itself dropped.
import { MAIL_IDS, oneOf, type MailId } from '../../shared/mail-api';
import { MAIL_RETURN_KEY as KEY } from '../../shared/account-session';
import { safeSession, type SafeStorage } from '../../shared/safe-storage';

export const MAIL_RESULTS = ['connected', 'cancelled', 'other_account', 'rights', 'too_old', 'not_here', 'project', 'switched_off', 'service', 'failed'] as const;
export type MailResult = (typeof MAIL_RESULTS)[number];
/** `id` null: the server named no mailbox (or none this page knows). */
export interface MailReturn { id: MailId | null; result: MailResult }

/** As long as a connection may be on its way. Signing in can lie between coming back and seeing it. */
const KEEP_MS = 10 * 60 * 1000;
export const MAIL_PLACE = '#/settings/accounts-ai#mail';

export function parseMailReturn(hash: string): MailReturn | null {
  const m = /^#\/?settings\/accounts-ai\/?\?([^#]*)/.exec(hash);
  if (!m) return null;
  const q = new URLSearchParams(m[1]);
  if (!q.has('mail') && !q.has('result')) return null;
  return { id: oneOf(MAIL_IDS, q.get('mail')), result: oneOf(MAIL_RESULTS, q.get('result')) ?? 'failed' };
}

type Win = Pick<Window, 'location' | 'history'>;
type Store = Pick<SafeStorage, 'get' | 'set' | 'remove'>;

type Kept = { by?: unknown; id?: unknown; result?: unknown; at?: unknown };
const held = (store: Store): Kept | null => { try { const v = JSON.parse(store.get(KEY) ?? 'null') as unknown; return v && typeof v === 'object' ? v as Kept : null; } catch { return null; } };

/** This account goes to Google now, in this tab. What comes back is said to it and to nobody else (account-device-state.ts drops it at sign-out and for another account). */
export function leaveForGoogle(by: string, store: Store = safeSession): void { store.set(KEY, JSON.stringify({ by })); }

/** Said when a result came back while the page is already open. */
export const MAIL_RETURN_EVENT = 'noevia:mail-return';

/** Takes the result out of the address and keeps the two words, and who had left for them. */
export function takeMailReturn(win: Win, now = Date.now(), store: Store = safeSession): void {
  const back = parseMailReturn(win.location.hash);
  if (!back) return;
  try { win.history.replaceState(null, '', `${win.location.pathname}${win.location.search}${MAIL_PLACE}`); } catch { win.location.hash = MAIL_PLACE; }
  const by = held(store)?.by;
  store.set(KEY, JSON.stringify({ ...(typeof by === 'string' ? { by } : {}), ...back, at: now }));
}

/** What came back a moment ago for this account; checked again, since anything could stand in the storage. Without a name on it only "not signed in here" counts. */
export function keptMailReturn(by: string, now = Date.now(), store: Store = safeSession): MailReturn | null {
  const v = held(store);
  if (!v || typeof v.at !== 'number' || now - v.at > KEEP_MS || v.at > now + 1000) return null;
  const result = oneOf(MAIL_RESULTS, v.result);
  if (!result || !(v.by === by || (v.by === undefined && result === 'not_here'))) return null;
  return { id: oneOf(MAIL_IDS, v.id), result };
}

export function forgetMailReturn(store: Store = safeSession): void { store.remove(KEY); }
