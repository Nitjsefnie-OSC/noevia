// Words of the Diary that stand in this tab and nowhere else: sent and not known to be saved, typed and not sent, a change half made, a page not saved.
import { DIARY_DRAFT_PREFIXES } from './diary-draft-keys';
import { safeSession } from './safe-storage';

/** `page`: from the Diary's own pages and files; the other three belong to the conversation. */
export interface UnsentWords { day: string; kind: 'sent' | 'typed' | 'change' | 'page'; words: string }
const KEY = /^(\d{4}-\d{2}-\d{2})(?::(.+))?$/;
interface Sent { id?: unknown; words?: unknown; state?: unknown }

/** What stands behind the account in every key with this prefix; of one account, or of whoever the tab belongs to. */
function* kept(prefix: string, userId?: string): Generator<{ key: string; rest: string; value: string }> {
  for (const key of safeSession.keys()) {
    if (!key.startsWith(prefix)) continue;
    const k = key.slice(prefix.length), value = safeSession.get(key);
    if (!value || (userId !== undefined && !k.startsWith(`${userId}:`))) continue;
    yield { key, rest: userId !== undefined ? k.slice(userId.length + 1) : k.slice(k.indexOf(':') + 1), value };
  }
}
const parsed = (value: string): unknown => { try { return JSON.parse(value) as unknown; } catch { return null; } };
const sentIn = (value: string): Sent[] => { const v = parsed(value); return Array.isArray(v) ? (v as Sent[]).filter((k) => typeof k?.words === 'string' && k.words.trim()) : []; };
const safe = (k: Sent): boolean => k.state === 'saved' || k.state === 'queued';

/** The conversation's. */
export function unsentDiaryWords(userId?: string): UnsentWords[] {
  const out: UnsentWords[] = [];
  for (const { rest, value } of kept(DIARY_DRAFT_PREFIXES.outbox, userId)) for (const k of sentIn(value)) if (!safe(k)) out.push({ day: rest, kind: 'sent', words: k.words as string });
  for (const { rest, value } of kept(DIARY_DRAFT_PREFIXES.talk, userId)) {
    const at = KEY.exec(rest);
    if (at && value.trim() && !at[2]?.endsWith(':was')) out.push({ day: at[1]!, kind: at[2] ? 'change' : 'typed', words: value });
  }
  return out.sort((a, b) => a.day.localeCompare(b.day));
}

/** All of them, the Diary's pages, notes and files too. */
export function unsavedDiaryWords(userId?: string): UnsentWords[] {
  const out = unsentDiaryWords(userId);
  const add = (day: string, words: unknown) => { if (typeof words === 'string' && words.trim()) out.push({ day, kind: 'page', words }); };
  for (const prefix of [DIARY_DRAFT_PREFIXES.page, DIARY_DRAFT_PREFIXES.file]) for (const { rest, value } of kept(prefix, userId)) add(rest, (parsed(value) as { text?: unknown } | null)?.text);
  for (const { rest, value } of kept(DIARY_DRAFT_PREFIXES.compose, userId)) add(rest, value);
  for (const { rest, value } of kept(DIARY_DRAFT_PREFIXES.noteEdit, userId)) { const v = parsed(value) as { edit?: { text?: unknown } | null; aside?: unknown } | null; add(rest, v?.edit?.text); add(rest, v?.aside); }
  return out;
}

/** The days of messages the file doesn't have yet. `queued`: all of them are safe on the server and wait there for the storage. */
export function waitingDiaryDays(userId: string): Map<string, { queued: boolean }> {
  const days = new Map<string, { queued: boolean }>();
  for (const { rest, value } of kept(DIARY_DRAFT_PREFIXES.outbox, userId)) { const all = sentIn(value).filter((k) => k.state !== 'saved'); if (all.length) days.set(rest, { queued: all.every((k) => k.state === 'queued') }); }
  return days;
}

/** He puts them away himself: what the conversation of one day still held in this tab. What the server has stays as it is. */
export function forgetUnsentDiaryWords(userId: string, day: string): void {
  for (const { key, rest } of [...kept(DIARY_DRAFT_PREFIXES.talk, userId)]) if (KEY.exec(rest)?.[1] === day) safeSession.remove(key);
  for (const { key, rest, value } of [...kept(DIARY_DRAFT_PREFIXES.outbox, userId)]) if (rest === day) { const left = sentIn(value).filter(safe); if (left.length) safeSession.set(key, JSON.stringify(left)); else safeSession.remove(key); }
}
