import { useCallback, useEffect, useState, useSyncExternalStore } from 'react';
import { fetchPermittedTools } from '../../shared/api';
import type { PermittedBox } from '../../shared/tool-catalogue';
import { applyPreferencesLocally, currentPreferences, savePreferences, useAccountPreferences, type ToolsPreferences } from '../../shared/user-preferences';
import { safeSession } from '../../shared/safe-storage';

// The composer's Tools sheet (L38 PR 7b, backend noevia-rs L38 PR 8). Nothing here is a switch the server needs to hear on every turn:
//  - Web search is decided by the server for each message (the decision model). A chat may pin it: `webMode` 'on' or 'off' for this chat only;
//    'auto' is the default and is what every turn sends when nothing was pinned. Web search appears once in the sheet, as this choice: there is no separate switch.
//    An older saved opt-out (`web-search` in `tools.off`) is honoured as Off for chats with no choice made. On pins this chat only; the opt-out goes only with the
//    "Turn web search back on for all chats" button.
//  - Standard tools are on unless the person switched one off. That is saved with the account (`tools.off`), so it holds in every chat.
//  - Personal tools (Diary, files and storage, Drive, mail) are off outside the Diary. The person can keep one on for every chat (`tools.personal`).
//  - Web search is the only setting that belongs to one chat. It is kept in this tab's sessionStorage per chat, so a reload keeps it (Off stays Off).
//    A server field on the chat record would also carry it to other devices; that is a follow-up.
// The sheet never builds a per-turn tool list: /api/chat carries `webMode` and nothing else about tools. The server decides, from the saved preferences.

export const WEB_BOX = 'web-search';
export const PROJECT_DOCS_BOX = 'project-docs';
export type WebMode = 'auto' | 'on' | 'off';

const WEB_MODES_KEY = 'noevia:chat-web-modes';
const WEB_MODES_MAX = 200;
const isMode = (v: unknown): v is WebMode => v === 'on' || v === 'off';
function readStored(): Map<string, WebMode> {
  const out = new Map<string, WebMode>();
  try {
    const raw = JSON.parse(safeSession.get(WEB_MODES_KEY) || 'null');
    if (raw && typeof raw === 'object' && !Array.isArray(raw)) for (const [id, m] of Object.entries(raw)) if (isMode(m)) out.set(id, m);
  } catch { /* nothing stored */ }
  return out;
}
let webModes = readStored();
const listeners = new Set<() => void>();
const subscribe = (fn: () => void) => { listeners.add(fn); return () => { listeners.delete(fn); }; };
const emit = () => { for (const fn of listeners) fn(); };
function store(): void {
  while (webModes.size > WEB_MODES_MAX) webModes.delete(webModes.keys().next().value as string);
  try { if (webModes.size) safeSession.set(WEB_MODES_KEY, JSON.stringify(Object.fromEntries(webModes))); else safeSession.remove(WEB_MODES_KEY); } catch { /* this page only */ }
}

/** What the chat sends as `webMode`: the person's pin for this chat, else 'auto'. */
export const webModeFor = (chatId: string): WebMode => webModes.get(chatId) ?? 'auto';

/** Request fields for a chat turn's web search setting (#3992).
 *  Always sends `webMode`; also mirrors explicit pins onto the legacy `webChip` boolean
 *  (`on` -> true, `off` -> false, `auto` -> omitted) so servers whose relay path does not read
 *  `webMode` yet honour On/Off while native and newer servers read `webMode`. */
export function webModeRequest(chatId: string): { webMode: WebMode; webChip?: boolean } {
  const webMode = webModeFor(chatId);
  if (webMode === 'on') return { webMode, webChip: true };
  if (webMode === 'off') return { webMode, webChip: false };
  return { webMode };
}

export function chooseWebMode(chatId: string, mode: WebMode): void {
  if (mode === 'auto') webModes.delete(chatId); else { webModes.delete(chatId); webModes.set(chatId, mode); }
  store();
  emit();
}
/** Tests: forget every chat's choices, in memory and in storage. */
export function resetChatTools(): void { webModes = new Map(); store(); resetToolSaves(); emit(); }
/** Tests: a page reload. Memory is lost; what was stored is read back. */
export function reloadChatTools(): void { webModes = readStored(); resetToolSaves(); emit(); }

// ── Saving the switches ──
// A switch moves at once (the saved preferences are updated locally) and is then saved. Saves go one after another, each built from the latest local
// lists, so two quick taps keep both; the server replaces a list it is sent. When a save fails, the lists go back to what the server last confirmed.
let wanted: ToolsPreferences | null = null;
let confirmed: ToolsPreferences | null = null;
let touched = new Set<keyof ToolsPreferences>();
let draining = false;
let failure: (() => void) | null = null;
const latestTools = (): ToolsPreferences => wanted ?? currentPreferences().tools;
function resetToolSaves(): void { wanted = null; confirmed = null; touched = new Set(); draining = false; failure = null; }

function saveTools(patch: Partial<ToolsPreferences>, onFail: () => void): void {
  if (!draining) confirmed = currentPreferences().tools;
  wanted = { ...latestTools(), ...patch };
  for (const key of Object.keys(patch) as (keyof ToolsPreferences)[]) touched.add(key);
  failure = onFail;
  applyPreferencesLocally({ tools: wanted });
  void drain();
}
async function drain(): Promise<void> {
  if (draining) return;
  draining = true;
  try {
    while (wanted) {
      const sent = wanted;
      const body: Partial<ToolsPreferences> = {};
      for (const key of touched) body[key] = sent[key];
      touched = new Set();
      try { confirmed = (await savePreferences({ tools: body })).tools; }
      catch {
        const back = confirmed;
        wanted = null; touched = new Set();
        if (back) applyPreferencesLocally({ tools: back });
        failure?.();
        return;
      }
      if (wanted === sent) wanted = null; else applyPreferencesLocally({ tools: wanted });
    }
  } finally { draining = false; }
}

/** The boxes the sheet lists, from the server's own permitted list: standard ones (not `core`, not web search, which is the choice above them, not code, not personal; `project-docs` only inside a project) and personal ones. Unavailable boxes stay out of the sheet. */
export function sheetBoxes(boxes: readonly PermittedBox[] | undefined, inProject = true): { standard: PermittedBox[]; personal: PermittedBox[] } {
  const usable = (Array.isArray(boxes) ? boxes : []).filter(
    (b) => b && b.state === 'available' && b.id !== 'core' && b.id !== WEB_BOX && b.source !== 'code' && (inProject || b.id !== PROJECT_DOCS_BOX),
  );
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
  const inProject = home !== null;
  const loadedBoxes = boxes && boxes !== 'failed' && boxes.scope === home ? boxes.list : null;
  const listed = loadedBoxes ? sheetBoxes(loadedBoxes, inProject) : { standard: [], personal: [] };
  const webBox = loadedBoxes ? loadedBoxes.find((b) => b && b.id === WEB_BOX) : null;
  const webUnavailable: 'blocked' | 'unavailable' | null = webBox && webBox.state === 'unavailable'
    ? (webBox.reasonCode === 'blocked' ? 'blocked' : 'unavailable')
    : null;
  const effectiveMode: WebMode = webUnavailable ? 'off' : mode;
  const [saveError, setSaveError] = useState(false);
  const save = useCallback((patch: Partial<ToolsPreferences>) => { setSaveError(false); saveTools(patch, () => setSaveError(true)); }, []);
  const setStandard = useCallback((id: string, on: boolean) => { const off = latestTools().off.filter((x) => x !== id); save({ off: on ? off : [...off, id] }); }, [save]);
  const setPersonal = useCallback((id: string, on: boolean) => { const personal = latestTools().personal.filter((x) => x !== id); save({ personal: on ? [...personal, id] : personal }); }, [save]);
  // Choosing On, Off or Auto only touches this chat. An older saved opt-out (web-search in tools.off) is cleared only by its own button.
  const setWebMode = useCallback((m: WebMode) => { if (!webUnavailable) chooseWebMode(chatId, m); }, [chatId, webUnavailable]);
  const webBackOn = useCallback(() => save({ off: latestTools().off.filter((x) => x !== WEB_BOX) }), [save]);
  return {
    loading: boxes === null, failed: boxes === 'failed', standard: listed.standard, personal: listed.personal, prefs: tools, saveError,
    webMode: effectiveMode, webUnavailable, setWebMode, savedWebOff: savedOff && !webUnavailable, webBackOn, setStandard, setPersonal,
    /** True when something differs from the defaults (a pin for this chat, a standard tool off, a personal tool on): the button then shows as on. An old saved web opt-out is shown as the Off choice, so it does not count twice. */
    customised: pinned !== null || tools.off.some((id) => id !== WEB_BOX && (inProject || id !== PROJECT_DOCS_BOX)) || tools.personal.length > 0,
  };
}
