import { safeSession } from '../../shared/safe-storage';

// Which chats are streaming a reply right now (one open chat at a time, but the answer outlives a screen change). Read, never subscribed to:
// the background source sync (use-source-sync.ts) asks before each tick and simply waits for the next one while a reply is coming in (review B3).
const streaming = new Set<string>();
let clearStreamsHook: (() => void) | null = null;
let clearQueuesHook: (() => void) | null = null;
let clearNovieHook: (() => void) | null = null;
/** web#369: this tab's sessionStorage copy of each chat's queued messages (use-steer-queue.ts). */
export const QUEUE_STORE_PREFIX = 'noevia:steer-queue:';

const streamingListeners = new Set<() => void>();
/** Told when a chat starts or stops streaming (the line-for-the-model pill looks at once when one starts). Returns the way to stop listening. */
export function subscribeStreaming(fn: () => void): () => void {
  streamingListeners.add(fn);
  return () => { streamingListeners.delete(fn); };
}

export function markChatStreaming(chatId: string, on: boolean): void {
  const before = streaming.size;
  if (on) streaming.add(chatId); else streaming.delete(chatId);
  if (streaming.size !== before) streamingListeners.forEach((fn) => fn());
}
export const anyChatStreaming = (): boolean => streaming.size > 0;
/** For tests. */
export const resetStreamingState = (): void => streaming.clear();

export function registerChatStreamClearer(fn: () => void): void {
  clearStreamsHook = fn;
}
export function registerQueueClearer(fn: () => void): void {
  clearQueuesHook = fn;
}
/** The chat in Novie's tab (novie-tab.ts), once that page has been opened. */
export function registerNovieClearer(fn: () => void): void {
  clearNovieHook = fn;
}
/** Clears all active background streams on sign-out, 401 or account switch without pulling chat i18n into the sign-in chunk. */
export function clearChatStreams(): void {
  clearStreamsHook?.();
  clearQueuesHook?.();
  clearNovieHook?.();
  // Queued messages are this account's typed text. Removed here too, for a page that never loaded the chat screen.
  for (const key of safeSession.keys()) if (key.startsWith(QUEUE_STORE_PREFIX)) safeSession.remove(key);
}
