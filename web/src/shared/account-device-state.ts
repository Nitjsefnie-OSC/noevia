// What this browser keeps per account in localStorage that another account must never see
// (#791): unsent chat drafts (chat-drafts.ts) and the place to reopen on load (last-view.ts),
// which names the previous account's chat, and the cached account preferences (#905:
// user-preferences.ts), which are the account's language, Enter behaviour and notification choices. Appearance and the other `noevia:` preferences are
// per device on purpose and are not touched here.
import { MAIL_RETURN_KEY, accountChangedElsewhere, beginSignIn, bindTabAccount, releaseTabAccount } from './account-session';
import { safeLocal, safeSession } from './safe-storage';
import { claimDrafts, clearAllDrafts, guardDraftWrites } from './chat-drafts';
import { claimNewChatFiles, clearNewChatFiles, guardNewChatFiles } from './new-chat-files';
import { clearLastPlace, guardLastPlaceWrites, readLastPlace } from './last-view';
import { claimPreferences, clearPreferences } from './user-preferences';
import { clearAllPageDrafts, guardPageDraftWrites } from './page-drafts';
import { claimNovieHints, clearNovieHints, guardNovieHintWrites } from './novie-hints';
import { DIARY_DRAFT_PREFIXES } from './diary-draft-keys';
import { claimFavoriteModels, clearFavoriteModels, guardFavoriteWrites } from './favorite-models';

// #1643: a tab whose account another tab replaced must not write that account's drafts or place
// into storage every tab shares.
guardDraftWrites(accountChangedElsewhere);
guardNewChatFiles(accountChangedElsewhere);
guardLastPlaceWrites(accountChangedElsewhere);
guardPageDraftWrites(accountChangedElsewhere);
guardFavoriteWrites(accountChangedElsewhere);
guardNovieHintWrites(accountChangedElsewhere);

// The v2 Diary keeps unsent text per account in this tab's sessionStorage; every kind of it stands in diary-draft-keys.ts.
const V2_DIARY_DRAFT_PREFIXES: readonly string[] = Object.values(DIARY_DRAFT_PREFIXES);
// web#369: queued chat messages are typed text too (v2/data/streaming-state.ts QUEUE_STORE_PREFIX).
const V2_QUEUE_PREFIX = 'noevia:steer-queue:';
/** Whose queued messages this tab's sessionStorage holds. */
const V2_QUEUE_OWNER_KEY = 'noevia:steer-queue-owner';
function claimQueuedMessages(userId: string): void {
  if (safeSession.get(V2_QUEUE_OWNER_KEY) === userId) return;
  for (const key of safeSession.keys()) if (key.startsWith(V2_QUEUE_PREFIX)) safeSession.remove(key);
  safeSession.set(V2_QUEUE_OWNER_KEY, userId);
}
function clearDiaryDrafts(keepDiary: boolean): void {
  const gone = keepDiary ? [V2_QUEUE_PREFIX] : [...V2_DIARY_DRAFT_PREFIXES, V2_QUEUE_PREFIX];
  try { for (const key of safeSession.keys()) if (gone.some((p) => key.startsWith(p))) safeSession.remove(key); } catch { /* nothing to clear */ }
}
// #1643, for the Diary: at sign-in only the account's own drafts are kept, as with chat drafts.
function claimDiaryDrafts(userId: string): void {
  const mine = V2_DIARY_DRAFT_PREFIXES.map((p) => `${p}${userId}:`);
  try { for (const key of safeSession.keys()) if (V2_DIARY_DRAFT_PREFIXES.some((p) => key.startsWith(p)) && !mine.some((m) => key.startsWith(m))) safeSession.remove(key); } catch { /* nothing to clear */ }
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

/** The feature switches as this account last had them (features/useFeatureFlags.ts). Until the server answers they are on screen, and while
 *  it is still starting (#4585) for up to 45 seconds, so they never pass on to another account. */
export const FEATURE_FLAGS_KEY = 'noevia:feature-flags';
/** Whose switches they are, written at every sign-in like the ticks' owner. */
const FEATURE_FLAGS_OWNER_KEY = 'noevia:feature-flags-owner';
function claimFeatureFlags(userId: string): void {
  if (safeLocal.get(FEATURE_FLAGS_OWNER_KEY) === userId) return;
  safeLocal.remove(FEATURE_FLAGS_KEY);
  safeLocal.remove(FEATURE_FLAGS_OWNER_KEY); // first: when the storage is full, no owner may stay rather than the one before
  safeLocal.set(FEATURE_FLAGS_OWNER_KEY, userId);
}

/** The way back from Google (v2/lib/mail-return.ts). `by` is the account that pressed Connect in this tab: only that account keeps it. A window that never saw the
 *  press (a phone's browser beside the installed app) can only bring back "not signed in here", which says nothing about a mailbox: it goes to the one who signs
 *  in next, and is theirs from then on. Everything else without a name on it goes. */
function claimMailReturn(userId: string): void {
  const raw = safeSession.get(MAIL_RETURN_KEY);
  if (raw === null) return;
  const v = (() => { try { return JSON.parse(raw) as { by?: unknown; result?: unknown } | null; } catch { return null; } })(); // damaged: goes
  if (v?.by === userId) return;
  if (v && v.by === undefined && v.result === 'not_here') safeSession.set(MAIL_RETURN_KEY, JSON.stringify({ ...v, by: userId }));
  else safeSession.remove(MAIL_RETURN_KEY);
}

/** The mark every tab of the browser reads (account-session.ts, MARKER_KEY). */
const ACCOUNT_MARK = 'noevia:session-account';
/** Who signed in last in this browser, an id and nothing else. It outlives a sign-out: a tab that slept while somebody else came and went still learns of it. */
const LAST_ACCOUNT = 'noevia:last-account';
export const ACCOUNT_KEYS: readonly string[] = [ACCOUNT_MARK, LAST_ACCOUNT];

/** Diary words that wait in this tab for one account go as soon as another one has signed in anywhere in this browser (Security, Dec 26, 2026), without this tab having
 *  to be used for it. A sign-out by hand elsewhere is no other account: then they go on waiting. True: something went. */
export function dropDiaryOfOthers(): boolean {
  const mark = safeLocal.get(ACCOUNT_MARK), who = mark && !mark.startsWith('signing-in:') ? mark : safeLocal.get(LAST_ACCOUNT);
  if (!who) return false;
  const count = () => safeSession.keys().filter((key) => V2_DIARY_DRAFT_PREFIXES.some((p) => key.startsWith(p))).length;
  const before = count();
  claimDiaryDrafts(who);
  if (count() === before) return false;
  for (const run of whenCleared) run();
  return true;
}

/** `beginSignIn`, also when the browser's storage is full: the other tabs must hear of it before this one has another account's cookie. First a cache makes room;
 *  if that isn't enough, the old name goes, and every other tab asks the server who is signed in. */
export function announceSignIn(): () => void {
  const told = () => !!safeLocal.get(ACCOUNT_MARK)?.startsWith('signing-in:');
  const restore = beginSignIn();
  if (told() || !safeLocal.usable()) return restore;
  safeLocal.remove(FEATURE_FLAGS_KEY);
  const again = beginSignIn();
  if (told()) return again;
  safeLocal.remove(ACCOUNT_MARK);
  return () => undefined;
}

/** Sign-in: called by AuthGate with the session's account before the app renders, so a different
 *  account's draft or last chat never shows, not even until the profile loads. */
export function claimDeviceState(userId: string): void {
  if (!userId) return;
  // #1643: this tab now shows `userId`'s data; a tab showing anyone else's finds out through this.
  bindTabAccount(userId);
  if (safeLocal.usable() && safeLocal.get(ACCOUNT_MARK) !== userId) {
    // The storage is full and still names whoever was there before: their tabs would go on sending, with this account's cookie. The old name makes room for the new one.
    safeLocal.remove(ACCOUNT_MARK);
    bindTabAccount(userId);
  }
  if (safeLocal.get(LAST_ACCOUNT) !== userId) { safeLocal.remove(LAST_ACCOUNT); safeLocal.set(LAST_ACCOUNT, userId); }
  const place = readLastPlace();
  claimDrafts(userId, place?.user ?? null);
  claimFavoriteModels(userId, place?.user ?? null);
  if (place && place.user !== userId) clearLastPlace();
  claimCardTicks(userId);
  claimFeatureFlags(userId);
  claimPreferences(userId);
  claimQueuedMessages(userId);
  claimDiaryDrafts(userId);
  claimNovieHints(userId);
  claimNewChatFiles(userId);
  claimMailReturn(userId);
}

/** The page wants a new sign-in although the session has not ended (its token is no longer taken): the sign-in page says it that way. */
export const SIGN_IN_AGAIN_EVENT = 'noevia:sign-in-again';

const whenCleared = new Set<() => void>();
/** What a module keeps of an account in the page's own memory goes with it: `run` is called at every sign-out and at the end of a session. */
export function onDeviceCleared(run: () => void): void { whenCleared.add(run); }

/** Sign-out: nothing typed or opened by this account stays behind on the device.
 *  `keepDiary`: the session ended by itself. Diary words that aren't saved wait in this tab (its session storage, or the page's memory without one), under his account's name, until somebody
 *  signs in: the same account finds it again, for any other `claimDeviceState` takes it away before anything is drawn (Security, Dec 26, 2026). */
export function clearDeviceState({ keepDiary = false }: { keepDiary?: boolean } = {}): void {
  for (const run of whenCleared) run();
  releaseTabAccount();
  clearAllDrafts();
  clearNewChatFiles();
  clearAllPageDrafts();
  clearDiaryDrafts(keepDiary);
  clearLastPlace();
  clearPreferences();
  clearFavoriteModels();
  clearNovieHints();
  safeSession.remove(MAIL_RETURN_KEY);
  safeLocal.remove(CARD_TICKS_KEY);
  safeLocal.remove(CARD_TICKS_OWNER_KEY);
  safeLocal.remove(FEATURE_FLAGS_KEY);
  safeLocal.remove(FEATURE_FLAGS_OWNER_KEY);
}
