import { heldDrafts, readDraft, writeDraft } from '../../shared/chat-drafts';
import { readPref, writePref } from '../lib/persist';
import { lastProject } from './code-last-project';

/** The one draft of Code: the next task, wherever he writes it. */
export const CODE_DRAFT = 'code-new';

// Until 24 Dec 2026 each project had a draft of its own (`code-<project>`). None of them is lost: the first is taken over by itself, the others are offered one after the
// other while the box is empty. Each is taken once, so what he has sent never comes back; the old ones stay stored.
const keyOf = (user: string) => `codeDraftTaken.${user}`;
const taken = (user: string): string[] => { const v = readPref<unknown>(keyOf(user), []); return Array.isArray(v) ? v.filter((x): x is string => typeof x === 'string') : []; };
export interface OldDraft { id: string; text: string }

/** The next one that was not taken yet: that of the project used last, else the newest. */
export function nextOldDraft(user: string): OldDraft | null {
  const gone = taken(user);
  const old = heldDrafts().filter((d) => d.id.startsWith('code-') && d.id !== CODE_DRAFT && d.text.trim() && !gone.includes(d.id));
  return old.find((d) => d.id === `code-${lastProject()}`) ?? old[0] ?? null;
}
/** Into the box, which is empty. A tab that may not write leaves it for the next time. */
export function takeDraft(user: string, draft: OldDraft): void {
  if (readDraft(CODE_DRAFT).trim()) return;
  writeDraft(CODE_DRAFT, draft.text);
  if (readDraft(CODE_DRAFT) === draft.text) writePref(keyOf(user), [...taken(user), draft.id]);
}
/** The first time after the update. */
export function takeOldDraft(user: string): void {
  if (readDraft(CODE_DRAFT).trim() || taken(user).length > 0) return;
  const old = nextOldDraft(user);
  if (old) takeDraft(user, old);
}
