import { createContext, useCallback, useContext, useState, useSyncExternalStore } from 'react';
import { isHashCommand } from '../lib/entry-routes';
import { isWorkspaceHash, workspaceFromHash } from '../data/workspaces';
import { isPhoneNow } from '../lib/use-mobile';
import { cameFromApp } from './came-from-app';

// Five fixed surfaces (NEON plan §2). Hash routing keeps the Phase 1 shell independent of the
// legacy client router and of the server's SPA fallback.
export const SURFACES = ['chat', 'agents', 'projects', 'diary', 'engine', 'spaces', 'assistants', 'ai', 'make', 'settings', 'code', 'waiting'] as const;
export type Surface = (typeof SURFACES)[number];

/** Optional in-page section fragment after a second `#` (`#/settings/accounts-ai#engine` → `engine`). */
export function parseHashFragment(hash: string): string {
  const body = hash.replace(/^#\/?/, '');
  const idx = body.indexOf('#');
  return idx < 0 ? '' : body.slice(idx + 1).trim();
}

/** One reading of a hash, shared by the surface, the sub-route and the deeper parts so they always agree. When the first segment is not a surface (an old
 *  bookmark such as `#/vault/x`, or a command such as `#/archived`; `#/settings/<page>` is the Settings surface with the page as its sub-route), the address reads as chat home with nothing after it: the
 *  rest names no chat, so it must never be read as one (#332: `#/settings/members` once loaded `/api/chats/members/history`, before Settings was a surface of its own). */
export function parseHash(hash: string): { head: string; known: boolean; surface: Surface; rest: string[] } {
  const body = hash.replace(/^#\/?/, '');
  const pathPart = body.includes('#') ? body.slice(0, body.indexOf('#')) : body;
  const [head = '', ...rest] = pathPart.split('/');
  return (SURFACES as readonly string[]).includes(head) ? { head, known: true, surface: head as Surface, rest } : { head, known: false, surface: 'chat', rest: [] };
}

const read = (): Surface => parseHash(window.location.hash).surface;

/** True when the address names something that is not a surface (an old bookmark such as `#/vault`). */
export function hashIsUnknownSurface(): boolean {
  if (isWorkspaceHash(window.location.hash)) return workspaceFromHash(window.location.hash) === null; // `#/workspace/<app>` is a place (an app inside the shell); an unknown app name is not
  if (isHashCommand(window.location.hash)) return false; // `#/archived` is a command the shell handles, not a place
  const { head, known } = parseHash(window.location.hash);
  return head !== '' && !known;
}

/** A page kept under the Settings dialog goes on reading the address it was drawn for (null: the real one). */
export const HeldHash = createContext<string | null>(null);

// One listener for every reader of the address, so they all change in one render. With a listener each, a page about to be held under Settings was drawn once for
// the new address first: an open chat went away and was fetched again.
const hashReaders = new Set<() => void>();
const tellHashReaders = () => { for (const f of [...hashReaders]) f(); };
function subscribeHash(onChange: () => void): () => void {
  if (hashReaders.size === 0) window.addEventListener('hashchange', tellHashReaders);
  hashReaders.add(onChange);
  return () => {
    hashReaders.delete(onChange);
    if (hashReaders.size === 0) window.removeEventListener('hashchange', tellHashReaders);
  };
}

function useHashValue<T>(read: (hash: string) => T, server: T): T {
  const held = useContext(HeldHash);
  return useSyncExternalStore(subscribeHash, () => read(held ?? window.location.hash), () => server);
}

export function useSurface(): Surface {
  return useHashValue((h) => parseHash(h).surface, 'chat' as Surface);
}

/** The address as it stands. */
export function useHash(): string {
  return useHashValue((h) => h, '');
}

const outsideSettings = (hash: string): boolean => parseHash(hash).surface !== 'settings' && !isWorkspaceHash(hash);

/** The last address outside Settings: what the Settings dialog opens over. A first load straight into Settings has none, so it is chat. */
export function useBeneathHash(): string {
  const [last] = useState(() => ({ hash: typeof window !== 'undefined' && outsideSettings(window.location.hash) ? window.location.hash : '#/chat' }));
  const subscribe = useCallback((onChange: () => void) => {
    const note = () => { if (outsideSettings(window.location.hash)) last.hash = window.location.hash; };
    // The address may have changed between the first render and now.
    note();
    return subscribeHash(() => { note(); onChange(); });
  }, [last]);
  return useSyncExternalStore(subscribe, () => last.hash, () => '#/chat');
}

/** Second hash segment (`#/agents/tasks` → `tasks`), for a surface's own sub-tabs; empty when the first segment is not a surface. */
const readSub = (): string => parseHash(window.location.hash).rest[0] ?? '';

/** The surface and second segment as the address reads right now, for code that acts after an await (a hook's value may be stale by then). */
export const currentRoute = (): { surface: Surface; sub: string } => ({ surface: read(), sub: readSub() });

export function useSubroute(): string {
  return useHashValue((h) => parseHash(h).rest[0] ?? '', '');
}

export function useHashFragment(): string {
  return useHashValue(parseHashFragment, '');
}

/** The hash after the surface, split on `/` (`#/spaces/<space>/<page>` → `[<space>, <page>]`), for a surface with deeper addresses; empty when the first segment is not a surface. One array per address, so a re-render does not make a new one. */
const parts = new Map<string, string[]>();
function readParts(hash: string): string[] {
  let value = parts.get(hash);
  if (!value) {
    value = parseHash(hash).rest.filter(Boolean).map((p) => { try { return decodeURIComponent(p); } catch { return p; } });
    if (parts.size > 50) parts.clear();
    parts.set(hash, value);
  }
  return value;
}
const NO_PARTS: string[] = [];
export function useHashParts(): string[] {
  return useHashValue(readParts, NO_PARTS);
}

let freshChatNonce = 0;
const freshChatListeners = new Set<() => void>();

/** #4045: bumped whenever the user explicitly opens a fresh `#/chat`, even if already on `#/chat`. */
export function requestFreshChat() {
  freshChatNonce += 1;
  for (const fn of freshChatListeners) fn();
}

export function useFreshChatNonce(): number {
  return useSyncExternalStore(
    (onChange) => {
      freshChatListeners.add(onChange);
      return () => { freshChatListeners.delete(onChange); };
    },
    () => freshChatNonce,
    () => 0,
  );
}

/** The other way round, for a phone layout: the full page that holds the part a dialog address names (`#/settings/engine#ai-models` is `#/ai/models`). */
export function modelsPhoneHash(part: string): string | null {
  if (!part) return null;
  const ai = /^ai(?:-(models|who))?$/.exec(part);
  if (ai) return ai[1] ? `#/ai/${ai[1]}` : '#/ai';
  return `#/engine/${part}`;
}

/** `#/engine` and `#/ai` are not pages on a wide screen: the Settings dialog's Models page holds them. The part asked for becomes the fragment
 *  (`#/engine/get` → `#/settings/engine#get`, `#/ai/who` → `#/settings/engine#ai-who`). Null: not one of those addresses. */
export function modelsModalHash(hash: string): string | null {
  const { known, surface, rest } = parseHash(hash);
  if (!known || (surface !== 'engine' && surface !== 'ai')) return null;
  const sub = rest[0] ?? '';
  const part = surface === 'engine' ? sub : sub === 'models' || sub === 'who' ? `ai-${sub}` : 'ai';
  return part ? `#/settings/engine#${part}` : '#/settings/engine';
}

/** Pages that were taken out of Agents: an old bookmark of one opens the Agents tab (Novie, where it is hers) instead of an empty page. Null: not one of those addresses. */
export function goneHash(hash: string): string | null {
  const { head, surface, rest } = parseHash(hash);
  const gone = head === 'workflows' || (surface === 'agents' && (rest[0] === 'workflows' || rest[0] === 'missions'));
  return gone ? '#/agents' : null;
}

/** Links, bookmarks and typed addresses that name the old pages: rewritten in place, ahead of every hash subscriber (capture), so none reads them. */
export function redirectModelsHash(event?: HashChangeEvent): void {
  const gone = goneHash(window.location.hash);
  if (gone) {
    window.history.replaceState(window.history.state, '', gone);
    return;
  }
  if (isPhoneNow()) return;
  const modal = modelsModalHash(window.location.hash);
  if (!modal) return;
  if (event && parseHash(new URL(event.oldURL).hash).surface !== 'settings') cameFromApp.current = true;
  window.history.replaceState(window.history.state, '', modal);
}

export function go(surface: Surface, sub?: string) {
  if (surface === 'chat' && !sub) requestFreshChat();
  const hash = sub ? `/${surface}/${sub}` : `/${surface}`;
  // Inside the Settings dialog, the Models page's own links are a change of page: replaced, so one Back still leaves Settings. From anywhere
  // else the address is set as written and redirectModelsHash opens the dialog for it.
  const modal = read() === 'settings' && !isPhoneNow() ? modelsModalHash(`#${hash}`) : null;
  if (modal) window.location.replace(modal);
  else window.location.hash = hash;
}

/** Go to a deeper address: `goPath('spaces', space, page)` → `#/spaces/<space>/<page>`. Each part is encoded. */
export function goPath(surface: Surface, ...parts: string[]) {
  window.location.hash = ['', surface, ...parts.filter(Boolean).map(encodeURIComponent)].join('/');
}
