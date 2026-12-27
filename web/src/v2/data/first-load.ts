// What the app needs before it can be used, asked for together. One after the other (the session, the app's code, the settings, the switches) each waits a
// whole trip to the server; on a phone's network that was most of the time until the first page could be used.
// Nothing here decides or shows anything: the app asks again in the same words and gets the answer that is already on its way.
import { PREFERENCES_OWNER_KEY, loadPreferences } from '../../shared/user-preferences';
import { fetchFeatureFlags } from '../../shared/features/api';
import { safeLocal } from '../../shared/safe-storage';
import { readPref } from '../lib/persist';

/** Where the last start page of an account is kept (shell/novie-home.ts). */
export const HOME_KEY = 'startsWith.';

// What does not come is asked for again by the screen that needs it, which also says so.
const quiet = (p: Promise<unknown>): void => { p.catch(() => undefined); };

/** Somebody was signed in here when the page was last open: the app's code comes along with the session check. For anybody else the sign-in page fetches nothing of it. */
export function fetchAppAhead(): void {
  const last = safeLocal.get(PREFERENCES_OWNER_KEY);
  if (!last) return;
  quiet(import('../shell/SignedIn'));
  fetchPageAhead(pageAhead(window.location.hash, last));
}

/** Which page's own code the address will need. Only files that anybody can fetch: whether the page opens is the server's word, later. */
export function pageAhead(hash: string, userId: string): 'novie' | 'code' | null {
  const at = hash.replace(/^#\/?/, '').replace(/\/$/, '');
  if (/^code(\/|$)/.test(at)) return 'code';
  return (at === '' || at === 'agents') && readPref<string>(HOME_KEY + userId, '') === 'novie' ? 'novie' : null;
}

/** Its files are listed in the page (scripts/page-code.ts). They are only fetched and kept; nothing runs until the page is opened. */
export function fetchPageAhead(page: 'novie' | 'code' | null): void {
  if (!page) return;
  for (const link of document.querySelectorAll<HTMLLinkElement>(`link[rel="code-of-page"][data-page="${page}"]`)) {
    const sheet = link.getAttribute('href')!.endsWith('.css');
    link.crossOrigin = '';
    if (sheet) link.setAttribute('as', 'style');
    link.rel = sheet ? 'preload' : 'modulepreload';
  }
}

/** The session is this account's. Called after the device's own copies were claimed for it, so nothing is kept under another name. */
export function fetchForAccount(): void {
  quiet(loadPreferences());
  quiet(fetchFeatureFlags());
}
