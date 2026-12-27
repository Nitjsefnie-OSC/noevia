// What a person reads when a request fails (#1472, #1547). The raw exception ("TypeError: Failed to
// fetch", a stream error) stays in the console; the screen gets a plain sentence.
import type { MessageKey } from './i18n';
import type { Message } from './types';

type Say = (key: MessageKey, vars?: Record<string, string>) => string;

/** The server's stream-failure copy claims that partial output was kept. The claim is true only when the
 *  reply's partial text is on screen (#1547), so it is kept then. Without shown text the server is not
 *  trusted to have meant it, and this app words the failure instead. The server itself now leaves the
 *  claim out when it sent no text (core #1547), so the two sides agree. */
const PARTIAL_CLAIM = /Partial output was preserved/i;

/** A request that never reached the server: fetch rejected before any response. Browsers word it
 *  differently ("Failed to fetch", "NetworkError when attempting to fetch resource", "Load failed"). */
export function isNetworkFailure(err: unknown): boolean {
  return err instanceof TypeError && /fetch|network|load failed/i.test(err.message);
}

/** noevia#2115: the local model's queue (the inference gate) refused or ended the wait. Each of these may
 *  succeed if the person tries again, so the sentence says so, in the interface language. */
const GATE_FAILURES: Record<string, MessageKey> = {
  inference_queue_timeout: 'chat.failure.inferenceQueueTimeout',
  inference_queue_full: 'chat.failure.inferenceQueueFull',
  engine_switch_stuck: 'chat.failure.engineSwitchStuck',
  engine_unavailable: 'chat.failure.engineUnavailable',
  engine_busy: 'chat.failure.engineBusy',
  gate_busy: 'chat.failure.engineBusy',
  automated_load_denied: 'chat.failure.engineBusy',
  // #223: the chat's own model choice was refused (noevia-rs chat_model.rs / chat_prepare_native.rs): worded here in the interface language.
  chat_model_deferred: 'chat.failure.modelDeferred',
  chat_model_invalid: 'chat.failure.modelInvalid',
  chat_model_refused: 'chat.failure.modelRefused',
  // The Node side's two refusals (noevia#3548): the model is not served here / it is an embedding or reranker model.
  chat_model_unavailable: 'chat.failure.modelUnavailable',
  chat_model_not_chat: 'chat.failure.modelNotChat',
};

/** A turn on one of the person's own sign-ins that its provider did not take (core cli-turn-client.cjs PAGE_CODES). "Limit" is said as a fact only where the program itself said so. */
const ACCOUNT_FAILURES: Record<string, MessageKey> = { sign_in_limit: 'chat.failure.signInLimit', sign_in_turned_down: 'chat.failure.signInTurnedDown' };
const ACCOUNT_NAMES = ['Claude', 'ChatGPT', 'Gemini'];

/** Whether a failed request was the server refusing this chat's own model choice: the card then offers to go back to Auto / the project default. */
export const isChatModelRefusal = (err: unknown): boolean => {
  const code = (err as { code?: unknown } | null)?.code;
  return code === 'chat_model_deferred' || code === 'chat_model_invalid' || code === 'chat_model_refused' || code === 'chat_model_unavailable' || code === 'chat_model_not_chat';
};

/** The sentence to show for a failed request. `say` is the interface translator. `partialShown` is true
 *  when the reply already shows partial text, the only case in which "output was preserved" is true. */
export function failureCopy(err: unknown, say: Say, partialShown = false): string {
  if (isNetworkFailure(err)) return say('chat.failure.unreachable');
  const code = (err as { code?: unknown } | null)?.code;
  if (typeof code === 'string' && Object.prototype.hasOwnProperty.call(GATE_FAILURES, code)) return say(GATE_FAILURES[code]);
  const account = (err as { account?: unknown } | null)?.account;
  if (typeof code === 'string' && Object.prototype.hasOwnProperty.call(ACCOUNT_FAILURES, code) && typeof account === 'string' && ACCOUNT_NAMES.includes(account)) return say(ACCOUNT_FAILURES[code], { name: account });
  const message = err instanceof Error ? err.message.trim() : '';
  if (!message) return say('chat.failure.unknown');
  if (PARTIAL_CLAIM.test(message) && !partialShown) return say('chat.failure.stopped');
  return message;
}

/** A reply that failed. Text that had already streamed in is kept as the reply (shown as incomplete),
 *  and the failure is set beside it, so the screen never claims output that is not there (#1547). */
export function failedReply(message: Message, failure: string, action?: Message['failureAction']): Message {
  const partial = message.content.trim() ? message.content : '';
  return { ...message, error: true, failure, content: partial, ...(action ? { failureAction: action } : {}) };
}

/** #1593: the patch for a Task start that failed. The sentence is the failure and nothing had
 *  streamed, so `content` stays empty: the failure card is the only place it appears, never also as an
 *  "Incomplete" partial reply. */
export function codeTaskStartFailure(failure: string, repository: string): Partial<Message> {
  return { content: '', failure, error: true, coworkRepository: repository, processingStatus: undefined };
}
