import { useEffect, useMemo, useState } from 'react';
import { fetchEarlier, type Earlier } from '../../shared/cli-earlier';
import type { Message } from '../../shared/types';
import { useFeature } from './features';

/** The page saves the chat a moment after it changed; the look waits for that, and a second one counts a save that came late. */
const SAVED_MS = 500;
const AGAIN_MS = 2500;

/** What the chat shows, as a short key: another answer or version stepped to, an edit or a new message each give another one, also with as many messages as before. */
export function shownKey(messages: readonly Pick<Message, 'id' | 'content'>[]): string {
  let h = 5381;
  for (const m of messages) for (const part of [m.id, m.content]) { for (let i = 0; i < part.length; i++) h = ((h * 33) ^ part.charCodeAt(i)) | 0; h = ((h * 33) ^ 0x1f) | 0; }
  return `${messages.length}:${h}`;
}

/** What would go along with the next message of this chat to a sign-in, or null: not on, not asked, or not known. The numbers belong to what the chat
 *  shows: another answer, version or text in it and they are gone until the server was asked again. When messages were only added, and while an answer is being written,
 *  the last ones stand until the new ones are here, so the line does not blink after each answer. */
export function useEarlier(chatId: string, active: boolean, messages: readonly Message[], streaming: boolean): Earlier | null {
  const on = useFeature('signInHistory').on && active && messages.length > 0;
  const shown = useMemo(() => (on && !streaming ? shownKey(messages) : ''), [on, streaming, messages]);
  const [known, setKnown] = useState<{ chatId: string; shown: string; count: number; earlier: Earlier | null } | null>(null);
  const count = messages.length;
  // Numbers from before a time without a sign-in are not kept: what was added since came from somewhere else.
  useEffect(() => { if (!on) setKnown(null); }, [on, chatId]);
  useEffect(() => {
    if (!on || streaming) return;
    let live = true;
    const look = () => { fetchEarlier(chatId).catch(() => null).then((earlier) => { if (live) setKnown({ chatId, shown, count, earlier }); }); };
    const timers = [setTimeout(look, SAVED_MS), setTimeout(look, AGAIN_MS)];
    return () => { live = false; timers.forEach(clearTimeout); };
  }, [on, chatId, shown, count, streaming]);
  const holds = useMemo(() => known !== null && known.chatId === chatId && (streaming || shownKey(messages.slice(0, known.count)) === known.shown), [known, chatId, streaming, messages]);
  return on && holds && known ? known.earlier : null;
}
