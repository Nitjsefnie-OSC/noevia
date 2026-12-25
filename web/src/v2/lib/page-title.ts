/** What the tab, the history and a shared link call a page: its own name and the app's, or the app's alone for a page whose heading is no plain text. */
export const pageTitle = (title?: unknown): string => (typeof title === 'string' && title.trim() ? `${title.trim()} · Noevia` : 'Noevia');
