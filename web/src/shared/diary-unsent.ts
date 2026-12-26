// Words of the Diary's conversation that stand in this tab and nowhere else: sent and not known to be saved, typed and not sent, or a change half made.
import { DIARY_DRAFT_PREFIXES } from './diary-draft-keys';
import { safeSession } from './safe-storage';

export interface UnsentWords { day: string; kind: 'sent' | 'typed' | 'change'; words: string }
const KEY = /^(\d{4}-\d{2}-\d{2})(?::(.+))?$/;

/** Of one account, or of whoever this tab belongs to. */
export function unsentDiaryWords(userId?: string): UnsentWords[] {
  const out: UnsentWords[] = [];
  const rest = (key: string, prefix: string): string | null => {
    if (!key.startsWith(prefix)) return null;
    const k = key.slice(prefix.length);
    if (userId !== undefined) return k.startsWith(`${userId}:`) ? k.slice(userId.length + 1) : null;
    return k.slice(k.indexOf(':') + 1);
  };
  for (const key of safeSession.keys()) {
    const value = safeSession.get(key);
    if (!value) continue;
    const sent = rest(key, DIARY_DRAFT_PREFIXES.outbox), typed = rest(key, DIARY_DRAFT_PREFIXES.talk);
    const at = KEY.exec(sent ?? typed ?? '');
    if (!at) continue;
    if (sent !== null) {
      try {
        for (const k of JSON.parse(value) as { words?: unknown; state?: unknown }[]) if (typeof k?.words === 'string' && k.words.trim() && k.state !== 'saved' && k.state !== 'queued') out.push({ day: at[1]!, kind: 'sent', words: k.words });
      } catch { /* damaged: nothing to show */ }
    } else if (!at[2]) { if (value.trim()) out.push({ day: at[1]!, kind: 'typed', words: value }); }
    else if (!at[2].endsWith(':was')) out.push({ day: at[1]!, kind: 'change', words: value });
  }
  return out.sort((a, b) => a.day.localeCompare(b.day));
}
