import { useCallback, useEffect, useState, useSyncExternalStore } from 'react';
import { fetchPermittedTools } from '../../shared/api';
import type { PermittedBox } from '../../shared/tool-catalogue';
import { savePreferences, useAccountPreferences, type ToolsPreferences } from '../../shared/user-preferences';

// The composer's Tools sheet (L38 PR 7b, backend noevia-rs L38 PR 8). Nothing here is a switch the server needs to hear on every turn:
//  - Web search is decided by the server for each message (the decision model). A chat may pin it: `webMode` 'on' or 'off' for this chat only;
//    'auto' is the default and is what every turn sends when nothing was pinned. Turning web search off for good is the saved opt-out below.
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

/** The boxes the sheet lists, from the server's own permitted list: standard ones (not `core`, not code, not personal) and personal ones. Unavailable boxes stay out of the sheet. */
export function sheetBoxes(boxes: readonly PermittedBox[] | undefined): { standard: PermittedBox[]; personal: PermittedBox[] } {
  const usable = (Array.isArray(boxes) ? boxes : []).filter((b) => b && b.state === 'available' && b.id !== 'core' && b.source !== 'code');
  return { standard: usable.filter((b) => b.personal !== true), personal: usable.filter((b) => b.personal === true) };
}

/** The state of the sheet for one chat (its id, and its project or null for home). */
export function useChatTools(chatId: string, home: string | null) {
  const { tools } = useAccountPreferences();
  const mode = useSyncExternalStore(subscribe, () => webModes.get(chatId) ?? 'auto', () => 'auto' as WebMode);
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
  const setPersonal = useCallback((id: string, on: boolean) => save({ personal: on ? [...tools.personal.filter((x) => x !== id), id] : tools.personal.filter((x) => x !== id) }), [save, tools.personal]);
  return {
    loading: boxes === null, failed: boxes === 'failed', standard: listed.standard, personal: listed.personal, prefs: tools, saveError,
    webMode: mode, setWebMode: (m: WebMode) => chooseWebMode(chatId, m), setStandard, setPersonal,
    /** True when something differs from the defaults (a pin for this chat, a standard tool off, a personal tool on): the button then shows as on. */
    customised: mode !== 'auto' || tools.off.length > 0 || tools.personal.length > 0,
  };
}
