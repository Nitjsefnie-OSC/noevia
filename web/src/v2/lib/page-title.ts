const APP = 'Noevia';
/** What the tab, the history and a shared link call a page: its own name and the app's, or the app's alone for a page that has no name of its own or whose heading is no plain text. */
export function pageTitle(title?: unknown): string {
  const name = typeof title === 'string' ? title.trim() : '';
  return name && name !== APP ? `${name} · ${APP}` : APP;
}
