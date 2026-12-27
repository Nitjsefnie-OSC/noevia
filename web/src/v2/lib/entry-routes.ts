import { LEGACY_ASSISTANTS_ROUTE } from '../../shared/legacy-assistant-names';
import { codeFromSearch, isDevicePath } from './device-route';

// Old addresses (docs/qa/v2-classic-removal-plan-2026-11-29.md, "Old addresses and bookmarks"). The server answers every address classic used with this
// page, so a saved or shared link (a chat, a project, a Settings page, an invitation) must land on the matching v2 screen. This is the whole mapping, as
// one pure function: no React, no browser globals. src/v2/main.tsx runs it once before anything renders and rewrites the address with
// history.replaceState (so a signed-out visitor signs in and then lands where the link pointed, and Back does not step through the old address).
// Only ?invite= and ?recovery= survive the rewrite: they are the one-time links the sign-in screens read. It never throws.
//
//   Old address                                   v2 address
//   /  /index.html                                /  (preferred mode)
//   /chat                                         #/chat
//   /c/<chat>                                     #/chat/<chat>
//   /p/<project>  /chats  /new  /sources          #/projects/<project>   (its page: the chat box starts a chat there, and the Context card holds the sources)
//   /p/<project>/research  /browser               #/projects/<project>/research  /browser
//   /p/<project>/code  and  /code                 #/code/<project>  #/code
//   #/projects/<project>/code                     #/code/<project>       (also while the app is open: AppShell)
//   /projects                                     #/projects
//   /diary                                        #/diary
//   /archived                                     #/archived             (chat home with the archived list open)
//   /models  /models/<model>                      #/engine               (the per-model address is not kept)
//   /settings/<section>                           #/settings/<page>      (opens that Settings page; see SETTINGS below; usage, models, machines and status go to Engine)
//   /customise/<tab>  /customize  /plugins        #/settings/integrations
//   /spaces  /spaces/<space>  /spaces/<space>/<page>   #/spaces  #/spaces/<space>  #/spaces/<space>/<page>   (a server without Spaces lands on chat home with a notice)
//   /assistants  /assistants/<id>                 #/assistants  #/assistants/<id>   (same)
//   the Assistants feature's old name, as a path or a hash (legacy-assistant-names.ts)   #/assistants  #/assistants/<id>   (also while the app is open: AppShell)
//   /device?code=...                              the approval page itself (shell/DeviceApprovalPage.tsx), never rewritten
//   /ui-v2.html[#...]                             kept as it is now; rewritten to /[#...] once the server serves this page at / (`servedAtRoot`)
//   anything else under a path                    /  (classic reads any junk path as a new chat)

export type EntryAction =
  | { kind: 'keep' }
  | { kind: 'device'; code: string }
  | { kind: 'replace'; url: string; notice?: string };

export interface EntryLocation { pathname: string; search?: string; hash?: string }

// Chat and project ids are stored sanitised to this alphabet, so anything else cannot name one (same rule as classic's routes.ts).
const ID = /^[A-Za-z0-9_-]{1,120}$/;
const SECTION = /^[a-z][a-z0-9-]{0,39}$/;
const PROJECT_TABS = ['chats', 'sources', 'research', 'code', 'browser'];
/** Old Settings section ids that moved; classic applies these first, so do we. */
const SECTION_ALIASES: Record<string, string> = { general: 'appearance', archived: 'data', language: 'appearance', shortcuts: 'keyboard', instructions: 'personalization', account: 'profile' };

/** Where each classic Settings section opens in v2: a Settings page, or an Engine page (hash). */
export const SETTINGS: Record<string, { page: string } | { hash: string }> = {
  appearance: { page: 'appearance' }, keyboard: { page: 'keybindings' }, personalization: { page: 'assistant' }, memory: { page: 'memory' },
  notifications: { page: 'account' }, data: { page: 'your-data' }, profile: { page: 'account' }, security: { page: 'account' },
  diary: { page: 'integrations' }, connectors: { page: 'integrations' }, providers: { page: 'integrations' },
  users: { page: 'members' }, address: { page: 'web-address' }, features: { page: 'assistant' }, experimental: { page: 'assistant' }, backups: { page: 'backups' },
  usage: { hash: '#/engine/usage' }, models: { hash: '#/engine' }, machines: { hash: '#/engine/machines' }, status: { hash: '#/engine' }, capabilities: { hash: '#/engine' },
};

/** The v2 category a `#/settings/<page>` hash names (a page slug such as `your-data`), or null for no page. */
export const SETTINGS_PAGES: Record<string, string> = {
  appearance: 'Appearance', layout: 'Layout', mods: 'Mods', keybindings: 'Keybindings', account: 'Account', devices: 'Devices', assistant: 'Assistant', memory: 'Memory', integrations: 'Integrations',
  privacy: 'Privacy', constitution: 'Constitution', 'your-data': 'Your data', engine: 'Engine', members: 'Members', 'service-tokens': 'Service tokens', backups: 'Backups', 'web-address': 'Web address', mail: 'Mail',
};

function segments(pathname: string): string[] | null {
  if (typeof pathname !== 'string' || !pathname.startsWith('/') || pathname.startsWith('//') || pathname.length > 512 || pathname.includes('\\')) return null;
  const raw = pathname.slice(1).replace(/\/+$/, '');
  if (!raw) return [];
  const out: string[] = [];
  for (const part of raw.split('/')) {
    if (!part) return null;
    try { out.push(decodeURIComponent(part)); } catch { return null; }
  }
  return out;
}

/** Only the one-time links the sign-in screens read survive the rewrite. */
function keptQuery(search: string | undefined): string {
  try {
    const params = new URLSearchParams(search ?? '');
    const kept = new URLSearchParams();
    for (const key of ['invite', 'recovery']) { const v = params.get(key); if (v) kept.set(key, v); }
    const text = kept.toString();
    return text ? `?${text}` : '';
  } catch { return ''; }
}

const isSettingsHash = (hash: string) => /^#\/settings(\/|$)/.test(hash);

/** Review B6: classic's `/models?section=<name>` (#1013) opens a section of Models & routing. v2 has no such page: measuring and fitting (`performance`, and the old
 *  overview / hardware / benchmarks tabs) is the Engine page's Auto-tune tab; every other section, and any value this does not know, is the Engine page itself.
 *  A member who is sent to a tab that is for administrators lands on Models (the Engine page decides that). The per-model address (`/models/<model>`) never carries one. */
const PERFORMANCE_SECTIONS = ['performance', 'overview', 'hardware', 'benchmarks'];
function modelsSectionHash(search: string, bare: boolean): string {
  if (!bare) return '#/engine';
  try { return PERFORMANCE_SECTIONS.includes(new URLSearchParams(search).get('section') ?? '') ? '#/engine/autotune' : '#/engine'; } catch { return '#/engine'; }
}

/** An address under the Assistants feature's old name (LEGACY_ASSISTANTS_ROUTE: `#/<old>`, `#/<old>/<id>`) → the same address under `#/assistants`; anything else → null.
 *  main.tsx applies it before the first render and AppShell when such a hash is pasted into an open tab, both replacing the history entry so Back skips it. */
export function renamedHash(hash: string): string | null {
  // Code was a tab of each project until 23 Dec 2026.
  const code = /^#\/?projects\/([^/?#]+)\/code\/?$/.exec(hash ?? '');
  if (code) return `#/code/${code[1]}`;
  const m = /^#\/?([^/?]*)(.*)$/.exec(hash ?? '');
  return m && m[1] === LEGACY_ASSISTANTS_ROUTE ? `#/assistants${m[2]}` : null;
}

/** What to do about the address this page was opened with. */
export function entryAction(loc: EntryLocation, opts: { servedAtRoot?: boolean } = {}): EntryAction {
  const search = loc.search ?? '';
  const typed = typeof loc.hash === 'string' && loc.hash !== '#' ? loc.hash : '';
  if (isDevicePath(loc.pathname)) return { kind: 'device', code: codeFromSearch(search) };
  const to = (h: string, notice?: string): EntryAction => ({ kind: 'replace', url: `/${keptQuery(search)}${h}`, ...(notice ? { notice } : {}) });
  // A hash saved under the Assistants feature's old name reads as the new one, wherever the page was opened.
  const renamed = renamedHash(typed);
  const hash = renamed ?? typed;

  // This page's own addresses. They are kept as they are, unless the hash used the old name: then only the hash changes.
  if (loc.pathname === '/' || loc.pathname === '' || (loc.pathname === '/ui-v2.html' && !opts.servedAtRoot)) {
    return renamed === null ? { kind: 'keep' } : { kind: 'replace', url: `${loc.pathname || '/'}${search}${renamed}` };
  }
  if (loc.pathname === '/ui-v2.html') return to(hash);
  if (loc.pathname === '/chat') return to(hash || '#/chat');
  if (loc.pathname === '/index.html') return to(hash);

  const s = segments(loc.pathname);
  if (!s) return to('');
  const [head, a, b] = s;
  // An address that already names a v2 place keeps it: a hash typed after an old path wins over the path.
  const withHash = (h: string, notice?: string) => (hash && !isSettingsHash(hash) ? to(hash) : to(h, notice));
  switch (head) {
    case 'c': return s.length === 2 && ID.test(a) ? withHash(`#/chat/${encodeURIComponent(a)}`) : to('');
    case 'p': {
      if (!a || !ID.test(a) || s.length > 3) return to('');
      if (s.length === 2) return withHash(`#/projects/${encodeURIComponent(a)}`);
      if (!PROJECT_TABS.includes(b) && b !== 'new') return to('');
      return withHash(b === 'code' ? `#/code/${encodeURIComponent(a)}` : (b === 'research' || b === 'browser') ? `#/projects/${encodeURIComponent(a)}/${b}` : `#/projects/${encodeURIComponent(a)}`);
    }
    case 'projects': return s.length === 1 ? withHash('#/projects') : to('');
    case 'diary': return s.length === 1 ? withHash('#/diary') : to('');
    case 'archived': return s.length === 1 ? withHash('#/archived') : to('');
    case 'code': return s.length === 1 ? withHash('#/code') : to('');
    case 'models': return s.length <= 2 && !(a && /[\u0000-\u001f\u007f]/.test(a)) ? withHash(modelsSectionHash(search, s.length === 1)) : to('');
    case 'settings': {
      if (s.length > 2 || (a && !SECTION.test(a))) return to('');
      const section = SECTION_ALIASES[a ?? 'appearance'] ?? a ?? 'appearance';
      const target = SETTINGS[section] ?? SETTINGS.appearance;
      return withHash('hash' in target ? target.hash : `#/settings/${target.page}`);
    }
    case 'customise': case 'customize': case 'plugins': return s.length === 1 || (s.length === 2 && ['skills', 'connectors', 'plugins', 'mcp', 'connected'].includes(a)) ? withHash('#/settings/integrations') : to('');
    case 'spaces': return s.length <= 3 && (a === undefined || ID.test(a)) && (b === undefined || ID.test(b)) ? withHash(`#/spaces${a ? `/${encodeURIComponent(a)}` : ''}${b ? `/${encodeURIComponent(b)}` : ''}`) : to('');
    case 'assistants': case LEGACY_ASSISTANTS_ROUTE: return s.length <= 2 && (a === undefined || ID.test(a)) ? withHash(`#/assistants${a ? `/${encodeURIComponent(a)}` : ''}`) : to('');
    default: return to('');
  }
}

// ── v2's own one-shot hashes ────────────────────────────────────────────────────────────────

export type HashCommand = { kind: 'archived' };

/** `#/archived` opens chat home with the archived list. It is a command, not a place: the shell does the thing and puts the address back to chat home,
 *  so Back and reload do not repeat it. (`#/settings/<page>` is a real page now: see shell/SettingsPage.tsx.) */
export function hashCommand(hash: string): HashCommand | null {
  return /^#\/archived\/?$/.test(hash) ? { kind: 'archived' } : null;
}

/** Hash commands are not unknown surfaces: the shell handles them before the unknown-address fix would rewrite them. */
export const isHashCommand = (hash: string) => hashCommand(hash) !== null;

/** Set by the shell when `#/archived` is opened; read once by the chat list when it appears (it may not be mounted yet on a phone). */
let wantArchived = false;
export const ARCHIVED_EVENT = 'noevia:v2-show-archived';
export function requestArchivedList(): void { wantArchived = true; if (typeof window !== 'undefined') window.dispatchEvent(new Event(ARCHIVED_EVENT)); }
export function takeArchivedRequest(): boolean { const v = wantArchived; wantArchived = false; return v; }

// ── A line that says why the address changed ────────────────────────────────────────────────

let notice = '';
const listeners = new Set<() => void>();
export const entryNotice = () => notice;
export function setEntryNotice(text: string): void { notice = text; listeners.forEach((l) => l()); }
export function subscribeEntryNotice(l: () => void): () => void { listeners.add(l); return () => { listeners.delete(l); }; }
