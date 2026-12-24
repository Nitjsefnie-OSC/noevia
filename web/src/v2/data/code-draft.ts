import { heldDrafts, readDraft, writeDraft } from '../../shared/chat-drafts';
import { readPref, writePref } from '../lib/persist';

/** The one draft of Code: the next task, wherever he writes it. */
export const CODE_DRAFT = 'code-new';

/** Until 24 Dec 2026 each project had a draft of its own (`code-<project>`). While the one draft is empty, the text of the project used last is taken over, else the newest
 *  other one: once for the account, so what he has sent never comes back. The old ones stay stored. */
export function takeOldDraft(user: string): void {
  const done = `codeDraftTaken.${user}`;
  if (readDraft(CODE_DRAFT).trim() || readPref(done, false)) return;
  const old = heldDrafts().filter((d) => d.id.startsWith('code-') && d.id !== CODE_DRAFT && d.text.trim());
  const last = `code-${readPref<unknown>('codeProject', '')}`;
  const text = (old.find((d) => d.id === last) ?? old[0])?.text;
  if (!text) return;
  writeDraft(CODE_DRAFT, text);
  if (readDraft(CODE_DRAFT) === text) writePref(done, true); // a tab that may not write leaves it for the next time
}
