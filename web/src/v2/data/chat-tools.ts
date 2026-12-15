import { useCallback, useEffect, useState, useSyncExternalStore } from 'react';
import { fetchPermittedTools } from '../../shared/api';
import type { PermittedBox } from '../../shared/tool-catalogue';
import { savePreferences, useAccountPreferences, type ToolsPreferences } from '../../shared/user-preferences';

// The composer's Tools sheet (L38 PR 7b, backend noevia-rs L38 PR 8). Nothing here is a switch the server needs to hear on every turn:
//  - Web search is decided by the server for each message (the decision model). A chat may pin it: `webMode` 'on' or 'off' for this chat only;
//    'auto' is the default and is what every turn sends when nothing was pinned. Web search appears once in the sheet, as this choice: there is no separate switch.
//    An older saved opt-out (`web-search` in `tools.off`) is honoured as Off for chats with no choice made; choosing On pins this chat only, and choosing Auto clears the opt-out.
//  - Standard tools are on unless the person switched one off. That is saved with the account (`tools.off`), so it holds in every chat.
//  - Personal tools (Diary, files and storage, Drive, mail) are off outside the Diary. The person can keep one on for every chat (`tools.personal`).
// The sheet never builds a per-turn tool list: /api/chat carries `webMode` and nothing else about tools. The server decides, from the saved preferences.

export const WEB_BOX = 'web-search';
export type WebMode = 'auto' | 'on' | 'off';

const webModes = new Map<string, WebMode>();
const listeners = new Set<() => void>();
const subscribe = (fn: () => void) => { listeners.add(fn); return () => { listeners.delete(fn); }; };
const emit = () => { for (const fn of listeners) fn(); };

/** What the chat sends as `webMode`: the person's pin for this chat, else 'auto'. */
export const webModeFor = (chatId: string): WebMode => webModes.get(chatId) ?? 'auto';

export function chooseWebMode(chatId: string, mode: WebMode): void {
  if (mode === 'auto') webModes.delete(chatId); else webModes.set(chatId, mode);
  emit();
}
/** Tests: forget every chat's choices. */
export function resetChatTools(): void { webModes.clear(); emit(); }

/** The boxes the sheet lists, from the server's own permitted list: standard ones (not `core`, not web search, which is the choice above them, not code, not personal) and personal ones. Unavailable boxes stay out of the sheet. */
export function sheetBoxes(boxes: readonly PermittedBox[] | undefined): { standard: PermittedBox[]; personal: PermittedBox[] } {
  const usable = (Array.isArray(boxes) ? boxes : []).filter((b) => b && b.state === 'available' && b.id !== 'core' && b.id !== WEB_BOX && b.source !== 'code');
  return { standard: usable.filter((b) => b.personal !== true), personal: usable.filter((b) => b.personal === true) };
}

/** The state of the sheet for one chat (its id, and its project or null for home). */
export function useChatTools(chatId: string, home: string | null) {
  const { tools } = useAccountPreferences();
  const pinned = useSyncExternalStore(subscribe, () => webModes.get(chatId) ?? null, () => null as WebMode | null);
  const savedOff = tools.off.includes(WEB_BOX);
  /** What the person sees: this chat's choice, else Off when web search was switched off for good earlier, else Auto. */
  const mode: WebMode = pinned ?? (savedOff ? 'off' : 'auto');
  const [boxes, setBoxes] = useState<{ scope: string | null; list: PermittedBox[] } | 'failed' | null>(null);
  useEffect(() => {
    let live = true;
    setBoxes(null);
    fetchPermittedTools(home, 'chat')
      .then((r) => { if (live) setBoxes({ scope: home, list: Array.isArray(r?.boxes) ? r.boxes : [] }); })
      .catch(() => { if (live) setBoxes('failed'); });
    return () => { live = false; };
  }, [home]);
  const listed = boxes && boxes !== 'failed' && boxes.scope === home ? sheetBoxes(boxes.list) : { standard: [], personal: [] };
  const [saveError, setSaveError] = useState(false);
  const save = useCallback((patch: Partial<ToolsPreferences>) => {
    setSaveError(false);
    savePreferences({ tools: patch }).catch(() => setSaveError(true));
  }, []);
  const setStandard = useCallback((id: string, on: boolean) => save({ off: on ? tools.off.filter((x) => x !== id) : [...tools.off.filter((x) => x !== id), id] }), [save, tools.off]);
  // Auto means no choice at all, so an old saved opt-out is cleared; On and Off are choices for this chat only.
  const setWebMode = useCallback((m: WebMode) => {
    chooseWebMode(chatId, m);
    if (m === 'auto' && tools.off.includes(WEB_BOX)) save({ off: tools.off.filter((x) => x !== WEB_BOX) });
  }, [chatId, save, tools.off]);
  const setPersonal = useCallback((id: string, on: boolean) => save({ personal: on ? [...tools.personal.filter((x) => x !== id), id] : tools.personal.filter((x) => x !== id) }), [save, tools.personal]);
  return {
    loading: boxes === null, failed: boxes === 'failed', standard: listed.standard, personal: listed.personal, prefs: tools, saveError,
    webMode: mode, savedWebOff: savedOff && pinned === null, setWebMode, setStandard, setPersonal,
    /** True when something differs from the defaults (a pin for this chat, a standard tool off, a personal tool on): the button then shows as on. */
    customised: pinned !== null || tools.off.length > 0 || tools.personal.length > 0,
  };
}
