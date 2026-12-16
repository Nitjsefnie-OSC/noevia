import { useSyncExternalStore } from 'react';
import { isHashCommand } from '../lib/entry-routes';
import { isWorkspaceHash, workspaceFromHash } from '../data/workspaces';

// Five fixed surfaces (NEON plan §2). Hash routing keeps the Phase 1 shell independent of the
// legacy client router and of the server's SPA fallback.
export const SURFACES = ['chat', 'agents', 'projects', 'diary', 'engine', 'spaces', 'assistants', 'ai', 'make', 'settings', 'code', 'workflows'] as const;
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

export function useSurface(): Surface {
  return useSyncExternalStore(
    (onChange) => {
      window.addEventListener('hashchange', onChange);
      return () => window.removeEventListener('hashchange', onChange);
    },
    read,
    () => 'chat' as Surface,
  );
}

/** Second hash segment (`#/agents/tasks` → `tasks`), for a surface's own sub-tabs; empty when the first segment is not a surface. */
const readSub = (): string => parseHash(window.location.hash).rest[0] ?? '';

/** The surface and second segment as the address reads right now, for code that acts after an await (a hook's value may be stale by then). */
export const currentRoute = (): { surface: Surface; sub: string } => ({ surface: read(), sub: readSub() });

export function useSubroute(): string {
  return useSyncExternalStore(
    (onChange) => {
      window.addEventListener('hashchange', onChange);
      return () => window.removeEventListener('hashchange', onChange);
    },
    readSub,
    () => '',
  );
}

const readFragment = (): string => parseHashFragment(window.location.hash);

export function useHashFragment(): string {
  return useSyncExternalStore(
    (onChange) => {
      window.addEventListener('hashchange', onChange);
      return () => window.removeEventListener('hashchange', onChange);
    },
    readFragment,
    () => '',
  );
}

/** The hash after the surface, split on `/` (`#/spaces/<space>/<page>` → `[<space>, <page>]`), for a surface with deeper addresses; empty when the first segment is not a surface. Read each time the address changes, so a re-render does not make a new array. */
let partsKey = '';
let partsValue: string[] = [];
function readParts(): string[] {
  const key = window.location.hash;
  if (key !== partsKey) { partsKey = key; partsValue = parseHash(key).rest.filter(Boolean).map((p) => { try { return decodeURIComponent(p); } catch { return p; } }); }
  return partsValue;
}
export function useHashParts(): string[] {
  return useSyncExternalStore(
    (onChange) => {
      window.addEventListener('hashchange', onChange);
      return () => window.removeEventListener('hashchange', onChange);
    },
    readParts,
    () => [],
  );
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

export function go(surface: Surface, sub?: string) {
  if (surface === 'chat' && !sub) requestFreshChat();
  window.location.hash = sub ? `/${surface}/${sub}` : `/${surface}`;
}

/** Go to a deeper address: `goPath('spaces', space, page)` → `#/spaces/<space>/<page>`. Each part is encoded. */
export function goPath(surface: Surface, ...parts: string[]) {
  window.location.hash = ['', surface, ...parts.filter(Boolean).map(encodeURIComponent)].join('/');
}
