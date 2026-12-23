// The workspace switcher's facts as plain functions (owner order 2026-12-09, spec §8): Noevia itself, and the embedded apps the gateway serves on same-origin
// subpaths behind the person's own Noevia sign-in. A tab for an app shows only while its subpath answers a health check through this session: an app that is
// not installed, not running or not reachable is simply not offered. No sample data, and never a link to a raw port.
//
// Slot 3 (`Alt+3`) precedence: `novies-place` replaces `n8n` (n8n is retired by PB135 cutover). Both must never appear in the same slot: when
// `workspaceNoviesPlace` is on (or `novies-place` is up), `n8n` is neither offered nor shown. If `novies-place` is off/down, `n8n` retains fallback visibility.

export type WorkspaceId = 'noevia' | 'hermes' | 'novies-place' | 'novie-computer' | 'n8n';

export interface Workspace {
  id: WorkspaceId;
  /** Product name, shown as it is in every language. */
  name: string;
  /** Same-origin path the gateway serves it on (absolute, with a trailing slash). */
  path: string;
  /** Alt + this digit opens it. */
  key: string;
  /** When true, render inside an opaque empty-sandbox iframe (`sandbox=""`) with a plain-text caption strip and no same-origin key hook. */
  sandboxed?: boolean;
  /** Noevia's own page (surfaces/NovieComputer.tsx), not an app on a subpath: there is no address to check and nothing to frame. */
  own?: boolean;
}

export const WORKSPACES: readonly Workspace[] = [
  { id: 'noevia', name: 'Noevia', path: '/', key: '1' },
  { id: 'hermes', name: 'Hermes', path: '/app/hermes/', key: '2' },
  { id: 'novies-place', name: "Novie's Place", path: '/app/novies-place/', key: '3', sandboxed: true },
  { id: 'novie-computer', name: "Novie's computer", path: '', key: '4', own: true },
  { id: 'n8n', name: 'n8n', path: '/app/n8n/', key: '3' },
];

/** The apps that need a health check (everything but Noevia). */
export const EMBEDDED: readonly Workspace[] = WORKSPACES.filter((w) => w.id !== 'noevia');

export type Health = Record<'noevia' | 'hermes' | 'n8n', boolean> & { 'novies-place'?: boolean; 'novie-computer'?: boolean };
/** Nothing but Noevia is up until a check says so. */
export const NO_APPS_UP: Health = { noevia: true, hermes: false, 'novies-place': false, n8n: false };

/** The address of the page that shows a workspace inside Noevia (`#/workspace/novies-place`); Noevia itself has none. */
export const workspaceHash = (id: WorkspaceId): string => `#/workspace/${id}`;

/** The workspace an address names, or null when it names none (every ordinary Noevia address, and a name that is not an app). */
export function workspaceFromHash(hash: string): Exclude<WorkspaceId, 'noevia'> | null {
  const [head = '', name = ''] = hash.replace(/^#\/?/, '').split('/');
  if (head !== 'workspace') return null;
  const found = EMBEDDED.find((w) => w.id === name);
  return found ? (found.id as Exclude<WorkspaceId, 'noevia'>) : null;
}

/** True for `#/workspace/...`, a place the shell handles itself (an unknown name there reads as chat home). */
export const isWorkspaceHash = (hash: string): boolean => /^#\/?workspace(\/|$)/.test(hash);

/** The answer a health check reads: headers, and the start of the page when the app is not named by a header. */
interface Answer { ok: boolean; status: number; redirected?: boolean; url?: string; headers?: { get(name: string): string | null }; text?: () => Promise<string> }
type Fetcher = (input: string, init: { credentials: 'same-origin'; cache: 'no-store'; headers: Record<string, string>; signal: AbortSignal }) => Promise<Answer>;

/** The marker Noevia's own page carries (ui-v2.html). A gateway that answers an app's subpath with Noevia's page itself is not serving the app. */
export const SHELL_MARKER = 'name="noevia-shell"';
/** The header a gateway may send to name the app that answered; when it names this app the check needs nothing more. */
export const WORKSPACE_HEADER = 'x-noevia-workspace';

/**
 * One health check: GET the app's own subpath with the person's session. Up means a 2xx answer that is still on that subpath of this origin, and is the
 * app: either the gateway names it in `X-Noevia-Workspace`, or the page is not Noevia's own page. An answer redirected out of the subpath (or off this origin)
 * says the gateway does not serve the app for this person. Never throws: any failure, a timeout included, is "down".
 */
export async function probeWorkspace(w: Workspace, fetcher: Fetcher = fetch as unknown as Fetcher, timeoutMs = 4000, origin = typeof window === 'undefined' ? 'http://localhost' : window.location.origin): Promise<boolean> {
  if (w.own) return true; // offered means there; the page itself says when the computer doesn't answer
  const ctl = new AbortController();
  const timer = setTimeout(() => ctl.abort(), timeoutMs);
  try {
    const res = await fetcher(w.path, { credentials: 'same-origin', cache: 'no-store', headers: { Accept: 'text/html,application/json' }, signal: ctl.signal });
    if (!res.ok) return false;
    if (res.redirected && res.url) {
      let final: URL;
      try { final = new URL(res.url, origin); } catch { return false; }
      if (final.origin !== new URL(origin).origin || !final.pathname.startsWith(w.path)) return false;
    }
    const named = res.headers?.get(WORKSPACE_HEADER);
    if (named) return named === w.id;
    const page = res.text ? (await res.text()).slice(0, 4096) : '';
    return !page.includes(SHELL_MARKER);
  } catch {
    return false;
  } finally {
    clearTimeout(timer);
    ctl.abort();
  }
}

/** The server flag (GET /api/features) that says an app is configured and this person may open it. No flag, no request to the app's address (noevia#3777). */
export const WORKSPACE_FLAG = { hermes: 'workspaceHermes', 'novies-place': 'workspaceNoviesPlace', 'novie-computer': 'workspaceNovieComputer', n8n: 'workspaceN8n' } as const;

/** The apps the server offers this person: the ones whose flag is on. When two apps share an Alt+digit slot, the earlier entry wins (`novies-place` over `n8n`). */
export function offeredWorkspaces(flags: Partial<Record<string, boolean>>): WorkspaceId[] {
  const out: WorkspaceId[] = [];
  const usedKeys = new Set<string>();
  for (const w of EMBEDDED) {
    if (flags[WORKSPACE_FLAG[w.id as Exclude<WorkspaceId, 'noevia'>]] !== true) continue;
    if (usedKeys.has(w.key)) continue;
    usedKeys.add(w.key);
    out.push(w.id);
  }
  return out;
}

/** Every offered app's check (all of them when `offered` is not given), as a health map (Noevia is always up). An app that is not offered is never asked about. */
export async function probeAll(fetcher?: Fetcher, timeoutMs?: number, offered?: readonly WorkspaceId[]): Promise<Health> {
  const asked = offered ? EMBEDDED.filter((w) => offered.includes(w.id)) : EMBEDDED.filter((w) => !w.own);
  const results = await Promise.all(asked.map((w) => probeWorkspace(w, fetcher, timeoutMs)));
  const health: Health = { ...NO_APPS_UP };
  asked.forEach((w, i) => { health[w.id] = results[i]; });
  return health;
}

/** The tabs to show: Noevia always, an app only while it is up, at most one winner per Alt+digit slot (`novies-place` precedes `n8n`). With no app up the switcher has nothing to switch between, so there are none to show. */
export function visibleWorkspaces(health: Health): Workspace[] {
  const tabs: Workspace[] = [];
  const usedKeys = new Set<string>();
  for (const w of WORKSPACES) {
    if (!health[w.id]) continue;
    if (usedKeys.has(w.key)) continue;
    usedKeys.add(w.key);
    tabs.push(w);
  }
  return tabs.length > 1 ? tabs : [];
}

/** The shortcut Alt + 1/2/3/4 as a workspace id, or null for any other key press. (Ctrl/Cmd + digit belongs to the browser's own tabs.) When `health` is passed, matches the visible winner for that slot. */
export function workspaceForKey(
  e: { altKey: boolean; ctrlKey: boolean; metaKey: boolean; shiftKey: boolean; code?: string; key?: string; getModifierState?: (k: string) => boolean },
  health?: Health,
): WorkspaceId | null {
  if (!e.altKey || e.ctrlKey || e.metaKey || e.shiftKey || e.getModifierState?.('AltGraph')) return null;
  const digit = e.code?.startsWith('Digit') ? e.code.slice(5) : e.key;
  const candidates = health ? visibleWorkspaces(health) : WORKSPACES;
  return candidates.find((w) => w.key === digit)?.id ?? null;
}
