import { useContext, useState } from 'react';
import { claimDrafts, clearDraft, readDraft, writeDraft } from '../../shared/chat-drafts';
import { readLastPlace } from '../../shared/last-view';
import { SessionContext } from './session';

// C23: a half-typed message is kept per chat (classic's chat-drafts.ts: localStorage, capped, cleared on sign-out) and comes
// back when the chat is reopened or the page reloaded. v2 does not go through classic's sign-in gate, so the account claim
// classic makes there is made here, once per account: a second account on the same browser never sees the first one's text.
let claimedFor: string | null = null;
function claimOnce(userId: string | undefined): void {
  if (!userId || claimedFor === userId) return;
  claimedFor = userId;
  claimDrafts(userId, readLastPlace()?.user ?? null);
}
/** For tests: forget which account was claimed. */
export function resetDraftClaim(): void { claimedFor = null; }

/** The composer text for `key` (a chat's id). Changing `key` swaps in that chat's own saved draft in the same render, so one
 *  chat's text is never shown, or saved, under another chat. No `key` (project page, Agents) keeps nothing.
 *  `before` runs once, when the account is claimed and before the first read. */
export function useDraft(key: string | undefined, before?: () => void): { text: string; setText: (text: string) => void; clear: () => void } {
  const session = useContext(SessionContext);
  claimOnce(session?.user.id);
  const [state, setState] = useState(() => { before?.(); return { key, text: key ? readDraft(key) : '' }; });
  let current = state;
  if (state.key !== key) { current = { key, text: key ? readDraft(key) : '' }; setState(current); }
  return {
    text: current.text,
    // Written under the key captured by this render, so a fast chat switch cannot save a keystroke under the next chat.
    setText: (text) => { setState({ key, text }); if (key) writeDraft(key, text); },
    clear: () => { setState({ key, text: '' }); if (key) clearDraft(key); },
  };
}
