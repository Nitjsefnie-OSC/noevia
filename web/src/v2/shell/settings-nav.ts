import { cameFromApp } from './came-from-app';
import { currentRoute, go } from './routes';

// Settings has an address: `#/settings` (a phone shows the list of groups) and `#/settings/<page>`. Opening it from anywhere remembers that the person came in
// from the app, so Back and Escape return to the page they were on. Switching pages inside Settings replaces the address, so one Back leaves Settings.

/** The address slug of a Settings page: "Your data" is `your-data`. */
export const settingsSlug = (category: string): string => category.toLowerCase().replace(/ /g, '-');

/** Open Settings, on a page when one is named. From inside Settings it only switches the page. */
export function openSettingsPage(category?: string): void {
  const hash = category ? `/settings/${settingsSlug(category)}` : '/settings';
  if (currentRoute().surface === 'settings') { window.location.replace(`#${hash}`); return; }
  cameFromApp.current = true;
  go('settings', category ? settingsSlug(category) : undefined);
}

/** Show another page (or, with nothing named, the phone's list of pages) without adding a history entry. */
export function selectSettingsPage(category: string | undefined): void {
  window.location.replace(category ? `#/settings/${settingsSlug(category)}` : '#/settings');
}

/** Leave Settings for the page the person came from; an address typed or bookmarked goes to chat. */
export function closeSettingsPage(): void {
  if (cameFromApp.current && window.history.length > 1) { cameFromApp.current = false; window.history.back(); return; }
  cameFromApp.current = false;
  window.location.replace('#/chat');
}
