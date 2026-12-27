import { useEffect, useState } from 'react';
import { FEATURES_CHANGED, fetchFeatureFlags } from './api';
import type { FeatureFlags } from './api';
import { accountChangedElsewhere } from '../account-session';
import { safeLocal } from '../safe-storage';

// Flags are presentation hints: the server enforces each feature on its own routes.
// The last flags this browser saw paint first so an enabled surface doesn't shift the layout
// on every load; the server's answer replaces them. A failed load turns everything off.
// The key is FEATURE_FLAGS_KEY of account-device-state.ts, which removes it at sign-out and when another account signs in.
const CACHE_KEY = 'noevia:feature-flags';
// A refused sign-in in another tab settles in seconds; give up after about the marker's own lifetime.
const RETRY_MS = 3000;
const RETRIES = 10;
// A read that failed is asked again, less and less often.
const AGAIN_MAX_MS = 60_000;
// #4585: for about 20 seconds after a start the server doesn't know its switches yet and says so with this code. That is not "off", so
// what this page knows stays until the fifth try, about 45 seconds after the first (0, 3, 9, 21, 45); from then on it counts as a read that
// got no answer.
const NOT_KNOWN_YET = 'FEATURE_RUNTIME_CONTEXT_UNAVAILABLE';
const NOT_KNOWN_TRIES = 4;

/** No answer at all, or one that says nothing about the flags (a 5xx, too many, a time-out). A 4xx is an answer: this account has none. */
const noAnswer = (error: unknown): boolean => { const status = (error as { status?: unknown } | null)?.status; return typeof status !== 'number' || status >= 500 || status === 429 || status === 408; };

function cached(): FeatureFlags {
  try {
    const value = JSON.parse(safeLocal.get(CACHE_KEY) || '{}');
    return value && typeof value === 'object' ? Object.fromEntries(Object.entries(value).filter(([, v]) => v === true)) : {};
  } catch { return {}; }
}

/** Reads the flags now, again whenever `FEATURES_CHANGED` fires, and after a failure; `failed` says that `{}` is not the server's word. Returns the cleanup. Exported for tests. */
export function startFlagReads(read: () => Promise<FeatureFlags>, apply: (flags: FeatureFlags, failed?: boolean) => void): () => void {
  let live = true;
  let retry: ReturnType<typeof setTimeout> | undefined;
  let attempts = 0;
  let failures = 0;
  const load = () => read().then((next) => { failures = 0; if (live) { clearTimeout(retry); apply(next); } }).catch((error: unknown) => {
    if (!live) return;
    // #1643: another tab is signing in and nothing was sent. That says nothing about the flags, so the
    // last ones stay (switching everything off until a remount is wrong if that sign-in is refused), and
    // the read is repeated until the sign-in has settled. A changed account reloads the page instead.
    const refused = error as { name?: string; reason?: string; code?: string } | null;
    if (refused?.name === 'AccountChangedError') {
      if (refused.reason === 'signing-in' && attempts++ < RETRIES) { clearTimeout(retry); retry = setTimeout(load, RETRY_MS); }
      return;
    }
    // An answer, good or not, ends the wait: a try still planned from before it would only ask again.
    if (!noAnswer(error)) { clearTimeout(retry); apply({}); return; }
    if (refused?.code !== NOT_KNOWN_YET || failures >= NOT_KNOWN_TRIES) apply({}, true);
    clearTimeout(retry);
    retry = setTimeout(load, Math.min(RETRY_MS * 2 ** failures++, AGAIN_MAX_MS));
    (retry as { unref?: () => void }).unref?.();
  });
  load();
  window.addEventListener(FEATURES_CHANGED, load);
  return () => { live = false; clearTimeout(retry); window.removeEventListener(FEATURES_CHANGED, load); };
}

/** The flags plus whether the server has answered yet (#1839): until then `flags` is only the cached paint. `failed`: the last read got no answer, so everything is
 *  off without the server having said so. */
export function useFeatureFlagState(): { flags: FeatureFlags; settled: boolean; failed: boolean } {
  const [flags, setFlags] = useState<FeatureFlags>(cached);
  const [settled, setSettled] = useState(false);
  const [failed, setFailed] = useState(false);
  useEffect(() => startFlagReads(fetchFeatureFlags, (next, noWord = false) => {
    setFlags(next);
    setSettled(true);
    setFailed(noWord);
    if (noWord) return;
    // #1643: not under a new account's name once another tab has replaced this tab's account.
    if (accountChangedElsewhere()) return;
    try { safeLocal.set(CACHE_KEY, JSON.stringify(next)); } catch { /* storage unavailable */ }
  }), []);
  return { flags, settled, failed };
}

export function useFeatureFlags(): FeatureFlags { return useFeatureFlagState().flags; }
