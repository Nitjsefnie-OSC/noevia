// Whether the Diary is a conversation on this server: its own word, asked when the Diary opens and again when the page comes back into view.
// Only a clear yes or no changes anything. The last one is remembered in the browser (a word, nothing of the Diary), so that a server in trouble doesn't change the page.
import { useEffect, useSyncExternalStore } from 'react';
import { safeLocal } from '../../shared/safe-storage';
import { talkApi, type TalkApi } from './diary-talk-api';

export const TALK_SWITCH_KEY = 'noevia.v2.diary-talk';
/** `old`: switched on, but the Diary service is too old for it. */
type Says = 'on' | 'off' | 'old';
export interface TalkSwitch { says: Says | null; /** The server was asked once, with or without an answer. */ asked: boolean; /** It takes his words in a request of their own. */ alone: boolean }

const remembered = (): Says | null => { const v = safeLocal.get(TALK_SWITCH_KEY); return v === 'on' || v === 'off' || v === 'old' ? v : null; };
let state: TalkSwitch | null = null;
let asking: Promise<void> | null = null;
const listeners = new Set<() => void>();
const get = (): TalkSwitch => (state ??= { says: remembered(), asked: false, alone: false });
const set = (next: TalkSwitch) => { state = next; if (next.says) safeLocal.set(TALK_SWITCH_KEY, next.says); for (const run of [...listeners]) run(); };

export function askTalkSwitch(api: Pick<TalkApi, 'able'> = talkApi): Promise<void> {
  asking ??= api.able().then((a) => { set(a ? { says: a.first ? 'on' : a.off ? 'off' : 'old', asked: true, alone: a.alone } : { ...get(), asked: true }); }).finally(() => { asking = null; });
  return asking;
}
export const talkSwitch = get;
/** A refusal said it. */
export const tellTalkSwitch = (says: Says): void => set({ ...get(), says, asked: true });
/** For tests: as after a reload. */
export function forgetTalkSwitch(): void { state = null; asking = null; }

export function useTalkSwitch(): TalkSwitch {
  const now = useSyncExternalStore((run) => { listeners.add(run); return () => { listeners.delete(run); }; }, get, get);
  useEffect(() => {
    const ask = () => { if (document.visibilityState !== 'hidden') void askTalkSwitch(); };
    ask();
    window.addEventListener('focus', ask); window.addEventListener('online', ask);
    return () => { window.removeEventListener('focus', ask); window.removeEventListener('online', ask); };
  }, []);
  return now;
}
