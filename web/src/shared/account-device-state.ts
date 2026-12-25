// What this browser keeps per account in localStorage that another account must never see
// (#791): unsent chat drafts (chat-drafts.ts), a project's unsaved words (project-drafts.ts) and the place to reopen on load (last-view.ts),
// which names the previous account's chat, and the cached account preferences (#905:
// user-preferences.ts), which are the account's language, Enter behaviour and notification choices. Appearance and the other `noevia:` preferences are
// per device on purpose and are not touched here.
import { accountChangedElsewhere, bindTabAccount, releaseTabAccount } from './account-session';
import { safeLocal, safeSession } from './safe-storage';
import { claimDrafts, clearAllDrafts, guardDraftWrites } from './chat-drafts';
import { clearLastPlace, guardLastPlaceWrites, readLastPlace } from './last-view';
import { claimPreferences, clearPreferences } from './user-preferences';
import { clearAllPageDrafts, guardPageDraftWrites } from './page-drafts';
import { claimNovieHints, clearNovieHints, guardNovieHintWrites } from './novie-hints';
import { claimProjectDrafts, clearProjectDrafts, guardProjectDraftWrites } from './project-drafts';
export { dropProjectDrafts } from './project-drafts';
import { claimFavoriteModels, clearFavoriteModels, guardFavoriteWrites } from './favorite-models';

// #1643: a tab whose account another tab replaced must not write that account's drafts or place
// into storage every tab shares.
guardDraftWrites(accountChangedElsewhere);
guardLastPlaceWrites(accountChangedElsewhere);
guardPageDraftWrites(accountChangedElsewhere);
guardFavoriteWrites(accountChangedElsewhere);
guardNovieHintWrites(accountChangedElsewhere);
guardProjectDraftWrites(accountChangedElsewhere);

// The v2 Diary keeps unsent text per account in this tab's sessionStorage (v2/lib/diary-model.ts draftKey, diary-files-model.ts fileDraftKey).
const V2_DIARY_DRAFT_PREFIXES = ['noevia.v2.diary.draft:', 'noevia.v2.diary.filedraft:'];
// web#369: queued chat messages are typed text too (v2/data/streaming-state.ts QUEUE_STORE_PREFIX).
const V2_QUEUE_PREFIX = 'noevia:steer-queue:';
/** Whose queued messages this tab's sessionStorage holds. */
const V2_QUEUE_OWNER_KEY = 'noevia:steer-queue-owner';
function claimQueuedMessages(userId: string): void {
  if (safeSession.get(V2_QUEUE_OWNER_KEY) === userId) return;
  for (const key of safeSession.keys()) if (key.startsWith(V2_QUEUE_PREFIX)) safeSession.remove(key);
  safeSession.set(V2_QUEUE_OWNER_KEY, userId);
}
function clearDiaryDrafts(): void {
  try { for (const key of safeSession.keys()) if (V2_DIARY_DRAFT_PREFIXES.some((p) => key.startsWith(p)) || key.startsWith(V2_QUEUE_PREFIX)) safeSession.remove(key); } catch { /* nothing to clear */ }
}

/** The ticks on checklist cards (v2/genui/ticks.ts): card ids and digits, no words. */
export const CARD_TICKS_KEY = 'noevia.v2.card-ticks';
/** Whose ticks they are, written at every sign-in: an expired session leaves no sign-out behind. */
const CARD_TICKS_OWNER_KEY = 'noevia.v2.card-ticks-owner';
function claimCardTicks(userId: string): void {
  if (safeLocal.get(CARD_TICKS_OWNER_KEY) === userId) return;
  safeLocal.remove(CARD_TICKS_KEY);
  safeLocal.set(CARD_TICKS_OWNER_KEY, userId);
}

/** Sign-in: called by AuthGate with the session's account before the app renders, so a different
 *  account's draft or last chat never shows, not even until the profile loads. */
export function claimDeviceState(userId: string): void {
  if (!userId) return;
  // #1643: this tab now shows `userId`'s data; a tab showing anyone else's finds out through this.
  bindTabAccount(userId);
  const place = readLastPlace();
  claimDrafts(userId, place?.user ?? null);
  claimFavoriteModels(userId, place?.user ?? null);
  if (place && place.user !== userId) clearLastPlace();
  claimCardTicks(userId);
  claimPreferences(userId);
  claimQueuedMessages(userId);
  claimNovieHints(userId);
  claimProjectDrafts(userId);
}

/** Sign-out: nothing typed or opened by this account stays behind on the device. */
export function clearDeviceState(): void {
  releaseTabAccount();
  clearAllDrafts();
  clearAllPageDrafts();
  clearDiaryDrafts();
  clearLastPlace();
  clearPreferences();
  clearFavoriteModels();
  clearNovieHints();
  clearProjectDrafts();
  safeLocal.remove(CARD_TICKS_KEY);
  safeLocal.remove(CARD_TICKS_OWNER_KEY);
}
