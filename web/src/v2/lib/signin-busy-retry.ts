// Helpers for retrying a sign-in chat turn (Claude, ChatGPT, Gemini) after this tab stopped the previous turn
// and the runner answered 429 busy while still clearing the stopped turn.

/** Wait steps between retries after an own stop hits 429 busy: 0.3, 0.6, 1, 2, 3 s..., totalling 15 s. */
export const SIGN_IN_BUSY_DELAYS_MS = [300, 600, 1000, 2000, 3000, 3000, 3000, 2100] as const;

/** Hard wall-clock limit for waiting out a post-stop 429 busy refusal before pausing the queue. */
export const SIGN_IN_BUSY_BUDGET_MS = 15_000;

/** How long after this tab's own stop a busy refusal is treated as that stopped turn still clearing away. */
export const OWN_STOP_WINDOW_MS = 10_000;

/** Exact refusal lines written by core/server/cli-turn-client.cjs (429) and rs/bins/noevia-server/src/cli_provider_routes.rs (Refusal::Busy). */
const CLI_BUSY_SENTENCE = /^(Claude|ChatGPT|Gemini) is busy with another turn\. Try again in a moment\.$/;
const SERVER_BUSY_SENTENCE = /^(Busy, try again in a moment\.|The server is busy\. Try again in a moment\.)$/;

/** Words that mark a provider rate limit, account problem, or another tab/account refusal (never auto-retried). */
const NOT_RETRYABLE_TEXT = /rate.?limit|usage.?limit|quota|too many requests|plan'?s limit|signed out|other account|another account|other tab|another tab|other device|another device/i;

/** Whether a chat source id points at one of the account's CLI sign-in subscriptions. */
export function isSignInSource(source: string | null | undefined): boolean {
  return typeof source === 'string' && source.startsWith('cli:');
}

/** Whether a send error is strictly a runner "busy" refusal (429 not accepted), never a provider limit, 5xx, or broken connection. */
export function isSignInBusyError(err: unknown): boolean {
  if (!err || typeof err !== 'object') return false;
  if ('name' in err && (err as { name?: unknown }).name === 'AbortError') return false;
  const code = 'code' in err && typeof (err as { code?: unknown }).code === 'string'
    ? (err as { code: string }).code
    : undefined;
  const message = 'message' in err && typeof (err as { message?: unknown }).message === 'string'
    ? (err as { message: string }).message.trim()
    : '';
  if (message && NOT_RETRYABLE_TEXT.test(message)) return false;
  if (code === 'busy') return true;
  if (code !== undefined) return false;
  return CLI_BUSY_SENTENCE.test(message) || SERVER_BUSY_SENTENCE.test(message);
}

/** Whether a post-stop busy retry is allowed right now for this chat's source. */
export function canRetryBusyAfterStop(stoppedAtMs: number | undefined, nowMs: number, source?: string | null): boolean {
  if (stoppedAtMs === undefined || !Number.isFinite(stoppedAtMs)) return false;
  const sinceStop = nowMs - stoppedAtMs;
  if (sinceStop < 0 || sinceStop > OWN_STOP_WINDOW_MS) return false;
  if (typeof source === 'string' && source.trim().length > 0 && !isSignInSource(source)) return false;
  return true;
}

/** Delay in ms before retry `attempt` (0-based), or `null` once the retry steps or 15 s budget are spent. */
export function nextBusyDelayMs(attempt: number, elapsedMs: number): number | null {
  if (!Number.isInteger(attempt) || attempt < 0 || attempt >= SIGN_IN_BUSY_DELAYS_MS.length) return null;
  if (!Number.isFinite(elapsedMs) || elapsedMs < 0) return null;
  const remaining = SIGN_IN_BUSY_BUDGET_MS - elapsedMs;
  if (remaining <= 0) return null;
  return Math.min(SIGN_IN_BUSY_DELAYS_MS[attempt], remaining);
}
