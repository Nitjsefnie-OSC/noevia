import { getJson } from './api';

// What of a chat goes along with its next message to one of the person's own sign-ins, in the server's numbers (GET /api/cli-providers/earlier/<chat>, and with
// each answer). The page never works it out itself: only the server knows which answers it can prove came from a sign-in.

/** `ok`: `sent` of `total` earlier questions go along, with their answers. `alone`: only the new message. `diary`: this chat's messages never go.
 *  `unchecked`: the server could not look at the chat, so nothing of it goes; that says nothing about the Diary. */
export interface Earlier { state: 'ok' | 'alone' | 'diary' | 'unchecked'; sent: number; total: number; tooOld: number; unproven: number; from: string[] }

const NAMES: Record<string, string> = { claude: 'Claude', codex: 'ChatGPT', agy: 'Gemini' };
/** An account this page has no name for. It is never left out: whose answers go along must not look shorter than it is. */
export const OTHER_ACCOUNT = 'other';
const count = (v: unknown): v is number => typeof v === 'number' && Number.isSafeInteger(v) && v >= 0;

/** Untrusted; null when it cannot be read as a whole. Nothing is said then. */
export function parseEarlier(raw: unknown): Earlier | null {
  if (!raw || typeof raw !== 'object') return null;
  const { state, sent, total, tooOld, unproven, from } = raw as Record<string, unknown>;
  if (state !== 'ok' && state !== 'alone' && state !== 'diary' && state !== 'unchecked') return null;
  if (!count(sent) || !count(total) || !count(tooOld) || !count(unproven) || sent > total) return null;
  const named = (f: unknown): string => (typeof f !== 'string' ? OTHER_ACCOUNT : Object.hasOwn(NAMES, f) ? NAMES[f] : Object.values(NAMES).includes(f) ? f : OTHER_ACCOUNT);
  return { state, sent, total, tooOld, unproven, from: Array.isArray(from) ? [...new Set(from.map(named))] : [] };
}

export const fetchEarlier = (chatId: string): Promise<Earlier | null> => getJson<unknown>(`/api/cli-providers/earlier/${encodeURIComponent(chatId)}`).then(parseEarlier);
