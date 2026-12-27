import { useCallback, useEffect, useRef, useState, useSyncExternalStore } from 'react';
import { useT } from '../i18n';
import '../i18n/chat';
import { safeSession } from '../../shared/safe-storage';
import { clearOwnStop, type SteerStop } from './chat-streams';
import { nextBusyDelayMs } from '../lib/signin-busy-retry';
import { QUEUE_STORE_PREFIX, registerQueueClearer } from './streaming-state';
import {
  clearSessionQueue,
  drainSessionQueue,
  editSessionQueueItem,
  enqueueSessionMessage,
  isValidSessionId,
  listSessionQueue,
  normalizeQueueItems,
  promoteSessionQueueItem,
  removeSessionQueueItem,
  reorderSessionQueue,
  steerSession,
  SteerQueueApiError,
  type SessionQueueItem,
} from './steer-queue-api';

const MAX_LOCAL_QUEUE_ITEMS = 32;
/** The most of one chat's queue (characters of its JSON) that is kept for a reload. */
const MAX_STORED_QUEUE_CHARS = 200_000;

export interface ChatQueueRecord {
  items: SessionQueueItem[];
  paused: boolean;
  busyWaiting: boolean;
  inFlightCount: number;
  draining: boolean;
  editing: boolean;
  armedForDrain: boolean;
  drainedForTurnKey: string | null;
  status: string | null;
  error: string | null;
}

const EMPTY_RECORD: ChatQueueRecord = Object.freeze({
  items: [],
  paused: false,
  busyWaiting: false,
  inFlightCount: 0,
  draining: false,
  editing: false,
  armedForDrain: false,
  drainedForTurnKey: null,
  status: null,
  error: null,
});

interface BusyWaitMeta {
  seq: number;
  startedAt: number;
  attempt: number;
  itemId: string | null;
  kind: 'steer' | 'promote' | 'drain';
  inFlight: boolean;
  abortAttempt: (() => Promise<'accepted' | 'not_accepted'>) | null;
}

// Per-chat store keyed by scope (`chat:<chatId>` for /api/chat or `hermes:<sessionId>` for Hermes sessions)
// so queue items, busy counters, paused state, and pending auto-drain never leak or stick across chat switches.
const records = new Map<string, ChatQueueRecord>();
const prevStreamingByScope = new Map<string, boolean>();
const scopeListeners = new Map<string, Set<() => void>>();
const busyWaitTimers = new Map<string, ReturnType<typeof setTimeout>>();
const busyWaitMeta = new Map<string, BusyWaitMeta>();
let busyWaitSeq = 0;
let localSeq = 0;

function clearTimerOnly(key: string): void {
  const timer = busyWaitTimers.get(key);
  if (timer !== undefined) {
    clearTimeout(timer);
    busyWaitTimers.delete(key);
  }
}

function cancelBusyWait(key: string): boolean {
  clearTimerOnly(key);
  return busyWaitMeta.delete(key);
}

const chatIdOfScope = (key: string): string | null => (key.startsWith('chat:') ? key.slice('chat:'.length) : null);

/** Aborts any in-flight hidden attempt and waits for it to settle before letting a queue action proceed. */
async function settleAndCancelBusyWait(key: string): Promise<{ outcome: 'none' | 'accepted' | 'not_accepted'; itemId: string | null }> {
  clearTimerOnly(key);
  const meta = busyWaitMeta.get(key);
  if (!meta) return { outcome: 'none', itemId: null };
  const { seq, itemId, inFlight, abortAttempt } = meta;
  if (!inFlight || !abortAttempt) {
    busyWaitMeta.delete(key);
    return { outcome: 'not_accepted', itemId };
  }
  const outcome = await abortAttempt();
  if (busyWaitMeta.get(key)?.seq === seq) busyWaitMeta.delete(key);
  return { outcome, itemId };
}

function pauseBusyWaitOnInterruption(key: string, pausedNotice: string): void {
  if (!busyWaitMeta.has(key) && !getRecord(key).busyWaiting) return;
  const meta = busyWaitMeta.get(key);
  clearTimerOnly(key);
  busyWaitMeta.delete(key);
  if (meta?.inFlight && meta.abortAttempt) void meta.abortAttempt();
  const cid = chatIdOfScope(key);
  if (cid) clearOwnStop(cid);
  patchRecord(key, (cur) => ({
    ...cur,
    busyWaiting: false,
    paused: cur.items.length > 0,
    armedForDrain: false,
    error: null,
    status: cur.items.length > 0 ? pausedNotice : null,
  }));
}

function emitScope(key: string): void {
  const subs = scopeListeners.get(key);
  if (!subs) return;
  for (const fn of subs) fn();
}

// The page-side queue is also kept in this tab's sessionStorage, so a reload (F5, a new build) does not lose typed messages.
// A Hermes session's queue lives on the server instead.
const storeKeyOf = (key: string): string | null => (key.startsWith('chat:') ? QUEUE_STORE_PREFIX + key.slice('chat:'.length) : null);

function storeItems(key: string, items: SessionQueueItem[]): void {
  const storeKey = storeKeyOf(key);
  if (!storeKey) return;
  const raw = items.length ? JSON.stringify(items) : '';
  // A queue that cannot be stored (too large, or the browser's quota is full) must not leave the older copy behind: a reload
  // would bring back messages that were already sent or removed.
  if (!raw || raw.length > MAX_STORED_QUEUE_CHARS || !safeSession.set(storeKey, raw)) safeSession.remove(storeKey);
}

/** What this tab stored for the chat before it was reloaded. Always paused: nothing sends on its own after a reload. */
function restoreRecord(key: string): ChatQueueRecord | null {
  const storeKey = storeKeyOf(key);
  const raw = storeKey ? safeSession.get(storeKey) : null;
  if (!raw) return null;
  let items: SessionQueueItem[];
  try { items = normalizeQueueItems(JSON.parse(raw)).slice(0, MAX_LOCAL_QUEUE_ITEMS); } catch { return null; }
  if (!items.length) return null;
  // New ids go on from the highest restored one, so two rows never share an id.
  for (const item of items) localSeq = Math.max(localSeq, Number.parseInt(item.id.slice(2), 16) || 0);
  return { ...EMPTY_RECORD, items: reindexItems(items), paused: true };
}

function getRecord(key: string): ChatQueueRecord {
  const cur = records.get(key);
  if (cur) return cur;
  const restored = restoreRecord(key);
  if (!restored) return EMPTY_RECORD;
  records.set(key, restored);
  return restored;
}

function patchRecord(key: string, fn: (cur: ChatQueueRecord) => ChatQueueRecord): ChatQueueRecord {
  const cur = getRecord(key);
  const next = fn(cur);
  if (next === cur) return cur;
  records.set(key, next);
  if (next.items !== cur.items) storeItems(key, next.items);
  emitScope(key);
  return next;
}

function beginWork(key: string, patch?: Partial<ChatQueueRecord>): void {
  patchRecord(key, (cur) => ({
    ...cur,
    ...(patch ?? {}),
    inFlightCount: cur.inFlightCount + 1,
  }));
}

function endWork(key: string, patch?: Partial<ChatQueueRecord>): void {
  patchRecord(key, (cur) => ({
    ...cur,
    ...(patch ?? {}),
    inFlightCount: Math.max(0, cur.inFlightCount - 1),
  }));
}

function subscribeScope(key: string, fn: () => void): () => void {
  if (!key) return () => undefined;
  let subs = scopeListeners.get(key);
  if (!subs) {
    subs = new Set();
    scopeListeners.set(key, subs);
  }
  subs.add(fn);
  return () => {
    const cur = scopeListeners.get(key);
    if (!cur) return;
    cur.delete(fn);
    if (cur.size === 0) scopeListeners.delete(key);
  };
}

/** A steer or Send now that did not happen: say why on that chat, and hold its queue so nothing fires on its own. */
function holdQueue(key: string, error: string): void {
  patchRecord(key, (cur) => ({ ...cur, paused: cur.paused || cur.items.length > 0, status: null, error }));
}

/** What the strip still says once an item is gone or the reply has ended: "Added to queue", "Sent next" and the like are over then. That the queue is held stays
 *  true for as long as it holds something. */
function noteAfter(cur: ChatQueueRecord, items: SessionQueueItem[] = cur.items): string | null {
  return (cur.paused || cur.busyWaiting) && items.length > 0 ? cur.status : null;
}

function nextLocalQueueId(): string {
  localSeq += 1;
  return `q_${localSeq.toString(16).padStart(32, '0')}`;
}

function reindexItems(list: SessionQueueItem[]): SessionQueueItem[] {
  return list.map((item, idx) => ({ ...item, position: idx }));
}

function forgetRecords(): Set<string> {
  const keys = new Set([...records.keys(), ...scopeListeners.keys(), ...busyWaitMeta.keys()]);
  for (const timer of busyWaitTimers.values()) clearTimeout(timer);
  busyWaitTimers.clear();
  for (const meta of busyWaitMeta.values()) {
    if (meta.inFlight && meta.abortAttempt) void meta.abortAttempt();
  }
  busyWaitMeta.clear();
  records.clear();
  prevStreamingByScope.clear();
  localSeq = 0;
  return keys;
}

/** Sign-out, 401 or account switch: the queued text goes, from memory and from this tab's storage. */
function clearAllQueueRecords(): void {
  const keys = forgetRecords();
  for (const stored of safeSession.keys()) if (stored.startsWith(QUEUE_STORE_PREFIX)) safeSession.remove(stored);
  for (const key of keys) emitScope(key);
}
registerQueueClearer(clearAllQueueRecords);

if (typeof window !== 'undefined') {
  window.addEventListener('noevia:unauthorized', clearAllQueueRecords);
}

/** For unit tests: clears all cached per-chat queue records and paused states. */
export function resetSteerQueueState(): void {
  clearAllQueueRecords();
}

/** For unit tests: what a page reload does, memory gone and this tab's storage kept. */
export function forgetSteerQueueMemory(): void {
  forgetRecords();
}

type ErrorContext = 'enqueue' | 'steer' | 'action';

function friendlyQueueError(t: ReturnType<typeof useT>, err: unknown, ctx: ErrorContext): string {
  if (err instanceof SteerQueueApiError) {
    if (err.code === 'queue_full') return t('chat.queue.fullError');
    if (err.code === 'session_busy') return t('chat.queue.busyError');
    if (err.code === 'queue_item_in_flight') return t('chat.queue.itemInFlightError');
    if (err.code === 'queue_order_mismatch') return t('chat.queue.orderMismatchError');
    if (err.code === 'run_not_accepting_steer') return t('chat.steer.notAcceptingError');
    if (err.code === 'no_active_run') return t('chat.steer.noActiveRunError');
  }
  if (ctx === 'steer') return t('chat.steer.failedError');
  if (ctx === 'enqueue') return t('chat.queue.failedError');
  return t('chat.queue.actionFailedError');
}

function isAbortError(err: unknown): boolean {
  return Boolean(err && typeof err === 'object' && 'name' in err && (err as { name?: unknown }).name === 'AbortError');
}

export interface QueueSendHooks {
  busyRetry?: boolean;
  busyAttempt?: number;
  onBusyDeferred?: () => void;
  onAttemptStart?: (abortAndWait: () => Promise<'accepted' | 'not_accepted'>) => void;
  onAccepted?: () => void;
  onBusyRetry?: (message: string) => void;
  onFailed?: () => void;
  onAborted?: () => void;
}

export interface SteerQueueController {
  active: boolean;
  items: SessionQueueItem[];
  paused: boolean;
  busyWaiting: boolean;
  busy: boolean;
  editing: boolean;
  status: string | null;
  error: string | null;
  pauseDrain: () => void;
  setEditing: (editing: boolean) => void;
  enqueue: (text: string) => Promise<boolean>;
  steer: (text: string) => Promise<boolean>;
  editItem: (itemId: string, text: string) => Promise<boolean>;
  moveItem: (itemId: string, delta: -1 | 1) => Promise<boolean>;
  promoteItem: (itemId: string) => Promise<boolean>;
  removeItem: (itemId: string) => Promise<boolean>;
  clearAll: () => Promise<boolean>;
  drainNext: () => Promise<boolean>;
}

export function useSteerQueue({
  chatId,
  enabled,
  streaming,
  loading = false,
  canAutoDrain,
  holdAutoDrain = false,
  turnKey = '',
  onSendPrompt,
  onStopForSteer,
  hermesSessionId = null,
  hermesSteerCapable = false,
}: {
  chatId: string;
  enabled: boolean;
  streaming: boolean;
  loading?: boolean;
  canAutoDrain: boolean;
  /** True when auto-drain waits only for an unanswered question card (nothing broke), so the queue is held without pausing. */
  holdAutoDrain?: boolean;
  turnKey?: string;
  onSendPrompt: (text: string, hooks?: QueueSendHooks) => boolean;
  onStopForSteer: () => Promise<SteerStop>;
  hermesSessionId?: string | null;
  hermesSteerCapable?: boolean;
}): SteerQueueController {
  const t = useT();
  const useHermes = Boolean(hermesSteerCapable && hermesSessionId && isValidSessionId(hermesSessionId));
  const active = Boolean(enabled && (useHermes ? hermesSessionId && isValidSessionId(hermesSessionId) : isValidSessionId(chatId)));
  const scopeKey = !active ? '' : useHermes ? `hermes:${hermesSessionId}` : `chat:${chatId}`;

  useEffect(() => {
    if (!active || !scopeKey || typeof window === 'undefined') return;
    const onInterrupt = () => pauseBusyWaitOnInterruption(scopeKey, t('chat.queue.pausedNotice'));
    window.addEventListener('pagehide', onInterrupt);
    window.addEventListener('offline', onInterrupt);
    return () => {
      window.removeEventListener('pagehide', onInterrupt);
      window.removeEventListener('offline', onInterrupt);
    };
  }, [active, scopeKey, t]);

  const subscribe = useCallback((fn: () => void) => subscribeScope(scopeKey, fn), [scopeKey]);
  const getSnapshot = useCallback(() => (scopeKey ? getRecord(scopeKey) : EMPTY_RECORD), [scopeKey]);
  const record = useSyncExternalStore(subscribe, getSnapshot, () => EMPTY_RECORD);
  const [settledKey, setSettledKey] = useState(scopeKey);
  useEffect(() => {
    setSettledKey(scopeKey);
  }, [scopeKey]);

  const latestRef = useRef({
    active,
    scopeKey,
    useHermes,
    hermesSessionId,
    streaming,
    canAutoDrain,
    holdAutoDrain,
    turnKey,
    onSendPrompt,
    onStopForSteer,
  });
  latestRef.current = {
    active,
    scopeKey,
    useHermes,
    hermesSessionId,
    streaming,
    canAutoDrain,
    holdAutoDrain,
    turnKey,
    onSendPrompt,
    onStopForSteer,
  };

  const refreshHermesQueue = useCallback(async (key: string, sid: string) => {
    try {
      const latest = await listSessionQueue(sid);
      patchRecord(key, (cur) => ({ ...cur, items: latest.items }));
    } catch {
      // Preserve whichever error or state triggered the reconciliation refresh.
    }
  }, []);

  // Load persisted Hermes session queue ONLY when the chat is actually backed by a Hermes session,
  // and abort any leftover list request when switching chats or disabling the feature.
  useEffect(() => {
    if (!active || !useHermes || !hermesSessionId) return;
    const key = scopeKey;
    const sid = hermesSessionId;
    const controller = new AbortController();
    void listSessionQueue(sid, { signal: controller.signal }).then(
      (res) => {
        if (controller.signal.aborted) return;
        patchRecord(key, (cur) => ({ ...cur, items: res.items, error: null }));
      },
      (err) => {
        if (controller.signal.aborted || isAbortError(err)) return;
        if (err instanceof SteerQueueApiError && err.status === 404) {
          patchRecord(key, (cur) => ({ ...cur, items: [] }));
          return;
        }
        patchRecord(key, (cur) => ({ ...cur, items: [], error: friendlyQueueError(t, err, 'action') }));
      },
    );
    return () => {
      controller.abort();
    };
  }, [active, hermesSessionId, scopeKey, t, useHermes]);

  // Track streaming edges per scope: a new reply starting arms post-reply auto-drain. It never un-pauses: after Stop, only
  // Send next or Send now start the queue again, so a normal Send does not set paused messages going.
  useEffect(() => {
    if (!active || !scopeKey || loading) return;
    const prev = prevStreamingByScope.get(scopeKey) === true;
    prevStreamingByScope.set(scopeKey, streaming);
    if (streaming && !prev) {
      patchRecord(scopeKey, (cur) => ({
        ...cur,
        armedForDrain: true,
        drainedForTurnKey: null,
        error: null,
      }));
    } else if (!streaming && prev) {
      // A post-stop busy retry toggling streaming true -> false handles its own retry/pause state.
      if (busyWaitMeta.get(scopeKey)?.inFlight) return;
      patchRecord(scopeKey, (cur) => {
        const shouldPause = !latestRef.current.canAutoDrain && !latestRef.current.holdAutoDrain && cur.items.length > 0 && !cur.paused && !cur.busyWaiting;
        const nextStatus = noteAfter(cur);
        if (!shouldPause && nextStatus === cur.status) return cur;
        return {
          ...cur,
          ...(shouldPause ? { paused: true, armedForDrain: false } : {}),
          status: nextStatus,
        };
      });
    } else if (streaming && !getRecord(scopeKey).armedForDrain) {
      patchRecord(scopeKey, (cur) => ({ ...cur, armedForDrain: true }));
    }
  }, [active, loading, scopeKey, streaming]);

  const pauseDrain = useCallback(() => {
    if (!active || !scopeKey) return;
    const key = scopeKey;
    if (busyWaitMeta.has(key)) {
      const pausedText = t('chat.queue.pausedNotice');
      patchRecord(key, (cur) => ({
        ...cur,
        busyWaiting: false,
        paused: cur.items.length > 0 || cur.inFlightCount > 0,
        armedForDrain: false,
        ...(cur.items.length > 0 ? { error: null, status: pausedText } : {}),
      }));
      void settleAndCancelBusyWait(key).then(({ outcome, itemId }) => {
        const cid = chatIdOfScope(key);
        if (cid) clearOwnStop(cid);
        if (outcome === 'accepted' && itemId) {
          patchRecord(key, (cur) => {
            const remaining = reindexItems(cur.items.filter((x) => x.id !== itemId));
            return { ...cur, items: remaining, busyWaiting: false, ...(remaining.length === 0 ? { paused: false, armedForDrain: false, status: null } : {}) };
          });
        }
      });
      return;
    }
    patchRecord(key, (cur) => ({
      ...cur,
      busyWaiting: false,
      // Nothing queued, nothing to hold: a pause left on an empty queue would silently hold the next one.
      paused: cur.items.length > 0 || cur.inFlightCount > 0,
      armedForDrain: false,
      ...(cur.items.length > 0 ? { error: null, status: t('chat.queue.pausedNotice') } : {}),
    }));
  }, [active, scopeKey, t]);

  const setEditing = useCallback((editing: boolean) => {
    if (!active || !scopeKey) return;
    const key = scopeKey;
    if (editing && busyWaitMeta.has(key)) {
      const pausedText = t('chat.queue.pausedNotice');
      patchRecord(key, (cur) => ({
        ...cur,
        editing,
        busyWaiting: false,
        paused: cur.items.length > 0,
        armedForDrain: false,
        ...(cur.items.length > 0 ? { status: pausedText } : {}),
      }));
      void settleAndCancelBusyWait(key).then(({ outcome, itemId }) => {
        if (outcome === 'accepted' && itemId) {
          patchRecord(key, (cur) => {
            const remaining = reindexItems(cur.items.filter((x) => x.id !== itemId));
            return { ...cur, items: remaining, ...(remaining.length === 0 ? { paused: false, armedForDrain: false, status: null } : {}) };
          });
        }
      });
      return;
    }
    patchRecord(key, (cur) => (cur.editing === editing ? cur : { ...cur, editing }));
  }, [active, scopeKey, t]);

  const sendWithBusyRetry = useCallback((
    key: string,
    kind: BusyWaitMeta['kind'],
    text: string,
    existingItemId: string | null,
    successStatus: string,
    turnKeyAtStart: string | null,
  ): { started: boolean; deferred: boolean } => {
    cancelBusyWait(key);
    const seq = ++busyWaitSeq;
    let deferred = false;
    let itemId = existingItemId;
    const meta: BusyWaitMeta = { seq, startedAt: 0, attempt: 0, itemId, kind, inFlight: true, abortAttempt: null };

    const pauseHere = (status: string | null) => {
      cancelBusyWait(key);
      const cid = chatIdOfScope(key);
      if (cid) clearOwnStop(cid);
      patchRecord(key, (cur) => ({
        ...cur,
        busyWaiting: false,
        paused: cur.items.length > 0,
        armedForDrain: false,
        error: null,
        status: cur.items.length > 0 ? status : null,
      }));
    };

    const ensureItemAtHead = (cur: ChatQueueRecord): { items: SessionQueueItem[]; id: string } => {
      if (itemId) {
        const existing = cur.items.find((x) => x.id === itemId);
        if (existing) {
          const rest = cur.items.filter((x) => x.id !== itemId);
          return { items: reindexItems([existing, ...rest]), id: itemId };
        }
      }
      const now = Date.now();
      const created: SessionQueueItem = {
        id: nextLocalQueueId(),
        text,
        position: 0,
        created_at_ms: now,
        updated_at_ms: now,
      };
      itemId = created.id;
      meta.itemId = created.id;
      return { items: reindexItems([created, ...cur.items]), id: created.id };
    };

    const makeHooks = (attempt: number): QueueSendHooks => ({
      busyRetry: true,
      busyAttempt: attempt,
      onBusyDeferred: () => {
        deferred = true;
        busyWaitMeta.set(key, meta);
        // Put his words into the queue strip and sessionStorage FIRST, before the request leaves.
        patchRecord(key, (cur) => {
          const ensured = ensureItemAtHead(cur);
          return {
            ...cur,
            items: ensured.items,
            busyWaiting: true,
            paused: false,
            armedForDrain: true,
            error: null,
            status: attempt > 0 ? cur.status : t('chat.queue.waitingBusy'),
          };
        });
      },
      onAttemptStart: (abortAndWait) => {
        if (busyWaitMeta.get(key)?.seq === seq) meta.abortAttempt = abortAndWait;
      },
      onAccepted: () => {
        if (busyWaitMeta.get(key)?.seq !== seq) {
          if (itemId) {
            patchRecord(key, (cur) => {
              if (!cur.items.some((x) => x.id === itemId)) return cur;
              const remaining = reindexItems(cur.items.filter((x) => x.id !== itemId));
              return { ...cur, items: remaining, busyWaiting: false, ...(remaining.length === 0 ? { paused: false, armedForDrain: false, status: null } : {}) };
            });
          }
          return;
        }
        cancelBusyWait(key);
        patchRecord(key, (cur) => {
          const remaining = itemId ? reindexItems(cur.items.filter((x) => x.id !== itemId)) : cur.items;
          return {
            ...cur,
            items: remaining,
            busyWaiting: false,
            paused: false,
            drainedForTurnKey: turnKeyAtStart,
            armedForDrain: kind === 'drain' ? remaining.length > 0 : true,
            error: null,
            status: successStatus,
          };
        });
      },
      onFailed: () => {
        if (busyWaitMeta.get(key)?.seq !== seq) return;
        cancelBusyWait(key);
        patchRecord(key, (cur) => {
          const remaining = itemId ? reindexItems(cur.items.filter((x) => x.id !== itemId)) : cur.items;
          return {
            ...cur,
            items: remaining,
            busyWaiting: false,
            paused: remaining.length > 0,
            armedForDrain: false,
            status: null,
          };
        });
      },
      onAborted: () => {
        if (busyWaitMeta.get(key)?.seq !== seq) return;
        pauseHere(t('chat.queue.pausedNotice'));
      },
      onBusyRetry: () => {
        if (busyWaitMeta.get(key)?.seq !== seq) return;
        const now = Date.now();
        if (!meta.startedAt) meta.startedAt = now;
        meta.inFlight = false;
        meta.abortAttempt = null;
        const delay = nextBusyDelayMs(attempt, now - meta.startedAt);
        // Never keep retrying silently if the user navigated away from this chat.
        if (latestRef.current.scopeKey !== key) {
          patchRecord(key, (cur) => {
            const ensured = ensureItemAtHead(cur);
            return {
              ...cur,
              items: ensured.items,
              busyWaiting: false,
              paused: true,
              armedForDrain: false,
              error: null,
              status: t('chat.queue.busyPaused'),
            };
          });
          cancelBusyWait(key);
          return;
        }
        if (delay === null) {
          patchRecord(key, (cur) => {
            const ensured = ensureItemAtHead(cur);
            return {
              ...cur,
              items: ensured.items,
              busyWaiting: false,
              paused: true,
              armedForDrain: false,
              error: null,
              status: t('chat.queue.busyPaused'),
            };
          });
          cancelBusyWait(key);
          const cid = chatIdOfScope(key);
          if (cid) clearOwnStop(cid);
          return;
        }
        meta.attempt = attempt + 1;
        patchRecord(key, (cur) => {
          const ensured = ensureItemAtHead(cur);
          return {
            ...cur,
            items: ensured.items,
            busyWaiting: true,
            paused: false,
            armedForDrain: true,
            error: null,
            status: t('chat.queue.waitingBusy'),
          };
        });
        const timer = setTimeout(() => {
          const curMeta = busyWaitMeta.get(key);
          if (!curMeta || curMeta.seq !== seq) return;
          busyWaitTimers.delete(key);
          const cur = getRecord(key);
          if (
            cur.paused
            || cur.editing
            || cur.items.length === 0
            || latestRef.current.scopeKey !== key
            || (curMeta.itemId && cur.items[0]?.id !== curMeta.itemId)
          ) {
            pauseHere(t('chat.queue.pausedNotice'));
            return;
          }
          const head = cur.items[0];
          curMeta.inFlight = true;
          const started = latestRef.current.onSendPrompt(head.text, makeHooks(curMeta.attempt));
          if (!started) {
            curMeta.inFlight = false;
            pauseHere(t('chat.queue.pausedNotice'));
          }
        }, delay);
        busyWaitTimers.set(key, timer);
      },
    });

    const started = latestRef.current.onSendPrompt(text, makeHooks(0));
    if (!started && deferred) cancelBusyWait(key);
    return { started, deferred };
  }, [t]);

  const enqueue = useCallback(async (raw: string): Promise<boolean> => {
    const text = raw.trim();
    if (!active || !scopeKey || !text) return false;
    const key = scopeKey;
    if (!latestRef.current.useHermes) {
      const cur = getRecord(key);
      if (cur.items.length >= MAX_LOCAL_QUEUE_ITEMS) {
        patchRecord(key, (r) => ({ ...r, status: null, error: t('chat.queue.fullError') }));
        return false;
      }
      const now = Date.now();
      const item: SessionQueueItem = {
        id: nextLocalQueueId(),
        text,
        position: cur.items.length,
        created_at_ms: now,
        updated_at_ms: now,
      };
      patchRecord(key, (r) => ({
        ...r,
        items: reindexItems([...r.items, item]),
        paused: r.items.length > 0 && r.paused,
        armedForDrain: true,
        error: null,
        status: t('chat.queue.queuedStatus'),
      }));
      return true;
    }

    const sid = latestRef.current.hermesSessionId!;
    beginWork(key, { error: null });
    try {
      const res = await enqueueSessionMessage(sid, text);
      patchRecord(key, (cur) => ({
        ...cur,
        items: normalizeQueueItems([...cur.items.filter((x) => x.id !== res.item.id), res.item]),
        armedForDrain: true,
        error: null,
        status: t('chat.queue.queuedStatus'),
      }));
      return true;
    } catch (err) {
      patchRecord(key, (cur) => ({ ...cur, status: null, error: friendlyQueueError(t, err, 'enqueue') }));
      return false;
    } finally {
      endWork(key);
    }
  }, [active, scopeKey, t]);

  const steer = useCallback(async (raw: string): Promise<boolean> => {
    const text = raw.trim();
    if (!active || !scopeKey || !text) return false;
    const key = scopeKey;
    const wasStreaming = latestRef.current.streaming;

    if (!latestRef.current.useHermes) {
      beginWork(key, { error: null });
      try {
        if (wasStreaming) {
          const stop = await latestRef.current.onStopForSteer();
          if (stop !== 'stopped') {
            holdQueue(key, t(stop === 'superseded' ? 'chat.steer.supersededError' : 'chat.steer.failedError'));
            return false;
          }
        }
        // Another chat was opened during the stop: nothing is sent, and this chat says so when it is opened again.
        if (latestRef.current.scopeKey !== key) {
          holdQueue(key, t('chat.steer.failedError'));
          return false;
        }
        const sent = sendWithBusyRetry(
          key,
          'steer',
          text,
          null,
          t(wasStreaming ? 'chat.steer.stoppedStatus' : 'chat.steer.startedStatus'),
          null,
        );
        if (!sent.started) {
          holdQueue(key, t('chat.steer.failedError'));
          return false;
        }
        if (sent.deferred) return true;
        patchRecord(key, (cur) => ({
          ...cur,
          drainedForTurnKey: null,
          armedForDrain: true,
          error: null,
          status: t(wasStreaming ? 'chat.steer.stoppedStatus' : 'chat.steer.startedStatus'),
        }));
        return true;
      } catch {
        holdQueue(key, t('chat.steer.failedError'));
        return false;
      } finally {
        endWork(key);
      }
    }

    const sid = latestRef.current.hermesSessionId!;
    beginWork(key, { error: null });
    try {
      const res = await steerSession(sid, text, { ifIdle: 'start' });
      patchRecord(key, (cur) => ({
        ...cur,
        error: null,
        status: t(res.mode === 'steered' ? 'chat.steer.steeredStatus' : 'chat.steer.startedStatus'),
      }));
      return true;
    } catch (err) {
      patchRecord(key, (cur) => ({ ...cur, status: null, error: friendlyQueueError(t, err, 'steer') }));
      return false;
    } finally {
      endWork(key);
    }
  }, [active, scopeKey, t]);

  const editItem = useCallback(async (itemId: string, raw: string): Promise<boolean> => {
    const text = raw.trim();
    if (!active || !scopeKey || !text) return false;
    const key = scopeKey;
    if (!latestRef.current.useHermes) {
      const cur = getRecord(key);
      if (!cur.items.some((x) => x.id === itemId)) return false;
      const now = Date.now();
      patchRecord(key, (r) => ({
        ...r,
        items: r.items.map((x) => (x.id === itemId ? { ...x, text, updated_at_ms: now } : x)),
        error: null,
      }));
      return true;
    }

    const sid = latestRef.current.hermesSessionId!;
    beginWork(key, { error: null });
    try {
      const updated = await editSessionQueueItem(sid, itemId, { text });
      if (updated) {
        patchRecord(key, (cur) => ({
          ...cur,
          items: normalizeQueueItems(cur.items.map((x) => (x.id === itemId ? updated : x))),
        }));
      } else {
        await refreshHermesQueue(key, sid);
      }
      return true;
    } catch (err) {
      patchRecord(key, (cur) => ({ ...cur, status: null, error: friendlyQueueError(t, err, 'action') }));
      if (err instanceof SteerQueueApiError && (err.status === 404 || err.code === 'queue_order_mismatch')) {
        void refreshHermesQueue(key, sid);
      }
      return false;
    } finally {
      endWork(key);
    }
  }, [active, refreshHermesQueue, scopeKey, t]);

  const moveItem = useCallback(async (itemId: string, delta: -1 | 1): Promise<boolean> => {
    if (!active || !scopeKey) return false;
    const key = scopeKey;
    const current = getRecord(key).items;
    const idx = current.findIndex((x) => x.id === itemId);
    const targetIdx = idx + delta;
    if (idx < 0 || targetIdx < 0 || targetIdx >= current.length) return false;

    if (!latestRef.current.useHermes) {
      let waitMovedHead = false;
      if ((idx === 0 || targetIdx === 0) && busyWaitMeta.has(key)) {
        const res = await settleAndCancelBusyWait(key);
        if (res.outcome === 'accepted' && res.itemId) {
          patchRecord(key, (cur) => {
            const remaining = reindexItems(cur.items.filter((x) => x.id !== res.itemId));
            return { ...cur, items: remaining, busyWaiting: false, ...(remaining.length === 0 ? { paused: false, armedForDrain: false, status: null } : {}) };
          });
          return true;
        }
        waitMovedHead = true;
      }
      patchRecord(key, (cur) => {
        const list = [...cur.items];
        const curIdx = list.findIndex((x) => x.id === itemId);
        const curTarget = curIdx + delta;
        if (curIdx < 0 || curTarget < 0 || curTarget >= list.length) return cur;
        [list[curIdx], list[curTarget]] = [list[curTarget], list[curIdx]];
        return {
          ...cur,
          items: reindexItems(list),
          ...(waitMovedHead ? { busyWaiting: false, paused: true, armedForDrain: false, status: t('chat.queue.pausedNotice') } : {}),
          error: null,
        };
      });
      return true;
    }

    const nextOrder = current.map((x) => x.id);
    [nextOrder[idx], nextOrder[targetIdx]] = [nextOrder[targetIdx], nextOrder[idx]];
    const sid = latestRef.current.hermesSessionId!;
    beginWork(key, { error: null });
    try {
      const res = await reorderSessionQueue(sid, nextOrder);
      patchRecord(key, (cur) => ({ ...cur, items: res.items }));
      return true;
    } catch (err) {
      patchRecord(key, (cur) => ({ ...cur, status: null, error: friendlyQueueError(t, err, 'action') }));
      if (err instanceof SteerQueueApiError && (err.status === 404 || err.code === 'queue_order_mismatch')) {
        void refreshHermesQueue(key, sid);
      }
      return false;
    } finally {
      endWork(key);
    }
  }, [active, refreshHermesQueue, scopeKey, t]);

  const promoteItem = useCallback(async (itemId: string): Promise<boolean> => {
    if (!active || !scopeKey) return false;
    const key = scopeKey;
    const wasStreaming = latestRef.current.streaming;

    if (!latestRef.current.useHermes) {
      const target = getRecord(key).items.find((x) => x.id === itemId);
      if (!target) return false;
      const priorMeta = busyWaitMeta.get(key);
      const wasItemInFlight = Boolean(priorMeta && priorMeta.itemId === itemId && priorMeta.inFlight);
      beginWork(key, { error: null });
      try {
        if (priorMeta) {
          const res = await settleAndCancelBusyWait(key);
          if (res.outcome === 'accepted' && res.itemId) {
            patchRecord(key, (cur) => {
              const remaining = reindexItems(cur.items.filter((x) => x.id !== res.itemId));
              return { ...cur, items: remaining, busyWaiting: false, ...(remaining.length === 0 ? { paused: false, armedForDrain: false, status: null } : {}) };
            });
            if (res.itemId === itemId) return true;
          }
          if (wasItemInFlight) {
            const cid = chatIdOfScope(key);
            if (cid) clearOwnStop(cid);
            patchRecord(key, (cur) => ({
              ...cur,
              busyWaiting: false,
              paused: cur.items.length > 0,
              armedForDrain: false,
              status: cur.items.length > 0 ? t('chat.queue.pausedNotice') : null,
              error: null,
            }));
            return false;
          }
        }
        const stopBeforeSend = priorMeta ? latestRef.current.streaming : wasStreaming;
        if (stopBeforeSend) {
          const stop = await latestRef.current.onStopForSteer();
          if (stop !== 'stopped') {
            holdQueue(key, t(stop === 'superseded' ? 'chat.steer.supersededError' : 'chat.queue.actionFailedError'));
            return false;
          }
        }
        const freshTarget = getRecord(key).items.find((x) => x.id === itemId);
        if (!freshTarget) return false;
        if (latestRef.current.scopeKey !== key) {
          holdQueue(key, t('chat.queue.actionFailedError'));
          return false;
        }
        const sent = sendWithBusyRetry(
          key,
          'promote',
          freshTarget.text,
          itemId,
          t(stopBeforeSend ? 'chat.steer.stoppedStatus' : 'chat.steer.startedStatus'),
          null,
        );
        if (!sent.started) {
          holdQueue(key, t('chat.queue.actionFailedError'));
          return false;
        }
        if (sent.deferred) return true;
        patchRecord(key, (cur) => {
          const remaining = reindexItems(cur.items.filter((x) => x.id !== itemId));
          return {
            ...cur,
            items: remaining,
            paused: false,
            drainedForTurnKey: null,
            armedForDrain: true,
            error: null,
            status: t(stopBeforeSend ? 'chat.steer.stoppedStatus' : 'chat.steer.startedStatus'),
          };
        });
        return true;
      } catch {
        holdQueue(key, t('chat.queue.actionFailedError'));
        return false;
      } finally {
        endWork(key);
      }
    }

    const sid = latestRef.current.hermesSessionId!;
    beginWork(key, { error: null });
    try {
      const res = await promoteSessionQueueItem(sid, itemId, 'start');
      patchRecord(key, (cur) => ({
        ...cur,
        items: reindexItems(cur.items.filter((x) => x.id !== itemId)),
        paused: false,
        error: null,
        status: t(res.mode === 'steered' ? 'chat.steer.steeredStatus' : 'chat.steer.startedStatus'),
      }));
      return true;
    } catch (err) {
      patchRecord(key, (cur) => ({ ...cur, status: null, error: friendlyQueueError(t, err, 'action') }));
      if (err instanceof SteerQueueApiError && (err.status === 404 || err.code === 'queue_order_mismatch')) {
        void refreshHermesQueue(key, sid);
      }
      return false;
    } finally {
      endWork(key);
    }
  }, [active, refreshHermesQueue, scopeKey, t]);

  const removeItem = useCallback(async (itemId: string): Promise<boolean> => {
    if (!active || !scopeKey) return false;
    const key = scopeKey;
    if (!latestRef.current.useHermes) {
      let removedWaitingHead = false;
      if (busyWaitMeta.get(key)?.itemId === itemId) {
        const res = await settleAndCancelBusyWait(key);
        const cid = chatIdOfScope(key);
        if (cid) clearOwnStop(cid);
        removedWaitingHead = true;
        if (res.outcome === 'accepted') {
          patchRecord(key, (cur) => {
            const remaining = reindexItems(cur.items.filter((x) => x.id !== itemId));
            return { ...cur, items: remaining, busyWaiting: false, ...(remaining.length === 0 ? { paused: false, armedForDrain: false, status: null } : {}) };
          });
          return true;
        }
      }
      patchRecord(key, (cur) => {
        const remaining = reindexItems(cur.items.filter((x) => x.id !== itemId));
        return {
          ...cur,
          items: remaining,
          ...(removedWaitingHead
            ? {
              busyWaiting: false,
              paused: remaining.length > 0,
              armedForDrain: false,
              status: remaining.length > 0 ? t('chat.queue.pausedNotice') : null,
            }
            : {
              status: noteAfter(cur, remaining),
              ...(remaining.length === 0 ? { paused: false, armedForDrain: false } : {}),
            }),
          error: null,
        };
      });
      return true;
    }

    const sid = latestRef.current.hermesSessionId!;
    beginWork(key, { error: null });
    try {
      await removeSessionQueueItem(sid, itemId);
      patchRecord(key, (cur) => {
        const remaining = reindexItems(cur.items.filter((x) => x.id !== itemId));
        return {
          ...cur,
          items: remaining,
          status: noteAfter(cur, remaining),
          ...(remaining.length === 0 ? { paused: false, armedForDrain: false } : {}),
        };
      });
      return true;
    } catch (err) {
      if (err instanceof SteerQueueApiError && err.status === 404) {
        patchRecord(key, (cur) => {
          const remaining = reindexItems(cur.items.filter((x) => x.id !== itemId));
          return {
            ...cur,
            items: remaining,
            status: noteAfter(cur, remaining),
            ...(remaining.length === 0 ? { paused: false, armedForDrain: false } : {}),
            error: null,
          };
        });
        return true;
      }
      patchRecord(key, (cur) => ({ ...cur, status: null, error: friendlyQueueError(t, err, 'action') }));
      return false;
    } finally {
      endWork(key);
    }
  }, [active, scopeKey, t]);

  const clearAll = useCallback(async (): Promise<boolean> => {
    if (!active || !scopeKey) return false;
    const key = scopeKey;
    if (!latestRef.current.useHermes) {
      if (busyWaitMeta.has(key)) {
        const res = await settleAndCancelBusyWait(key);
        const cid = chatIdOfScope(key);
        if (cid) clearOwnStop(cid);
        if (res.outcome === 'accepted' && res.itemId) {
          patchRecord(key, (cur) => ({
            ...cur,
            items: [],
            busyWaiting: false,
            paused: false,
            armedForDrain: false,
            status: null,
            error: null,
          }));
          return true;
        }
      }
      const cid = chatIdOfScope(key);
      if (cid) clearOwnStop(cid);
      patchRecord(key, (cur) => ({
        ...cur,
        items: [],
        busyWaiting: false,
        paused: false,
        armedForDrain: false,
        status: null,
        error: null,
      }));
      return true;
    }

    const sid = latestRef.current.hermesSessionId!;
    beginWork(key, { error: null });
    try {
      await clearSessionQueue(sid);
      patchRecord(key, (cur) => ({
        ...cur,
        items: [],
        paused: false,
        armedForDrain: false,
        status: null,
      }));
      return true;
    } catch (err) {
      patchRecord(key, (cur) => ({ ...cur, status: null, error: friendlyQueueError(t, err, 'action') }));
      return false;
    } finally {
      endWork(key);
    }
  }, [active, scopeKey, t]);

  const drainNext = useCallback(async (): Promise<boolean> => {
    if (!active || !scopeKey) return false;
    const key = scopeKey;
    const initial = getRecord(key);
    // An open editor holds the queue, whether the send would be automatic or a Send next click: sending would throw the edit away.
    if (initial.draining || initial.editing || initial.items.length === 0) return false;
    const turnKeyAtStart = latestRef.current.turnKey;

    if (!latestRef.current.useHermes) {
      beginWork(key, { draining: true, paused: false, error: null });
      try {
        const head = getRecord(key).items[0];
        if (!head) return false;
        const sent = sendWithBusyRetry(
          key,
          'drain',
          head.text,
          head.id,
          t('chat.queue.drainedStatus'),
          turnKeyAtStart,
        );
        if (!sent.started) {
          patchRecord(key, (cur) => ({
            ...cur,
            paused: true,
            armedForDrain: false,
            status: null,
            error: t('chat.queue.busyError'),
          }));
          return false;
        }
        if (sent.deferred) return true;
        patchRecord(key, (cur) => {
          const remaining = reindexItems(cur.items.filter((x) => x.id !== head.id));
          return {
            ...cur,
            items: remaining,
            paused: false,
            armedForDrain: remaining.length > 0,
            drainedForTurnKey: turnKeyAtStart,
            error: null,
            status: t('chat.queue.drainedStatus'),
          };
        });
        return true;
      } catch {
        patchRecord(key, (cur) => ({
          ...cur,
          paused: true,
          armedForDrain: false,
          status: null,
          error: t('chat.queue.actionFailedError'),
        }));
        return false;
      } finally {
        endWork(key, { draining: false });
      }
    }

    const sid = latestRef.current.hermesSessionId!;
    beginWork(key, { draining: true, paused: false, error: null });
    try {
      const res = await drainSessionQueue(sid);
      if (res.drained && res.item_id) {
        patchRecord(key, (cur) => {
          const remaining = reindexItems(cur.items.filter((x) => x.id !== res.item_id));
          return {
            ...cur,
            items: remaining,
            paused: false,
            armedForDrain: remaining.length > 0,
            drainedForTurnKey: turnKeyAtStart,
            error: null,
            status: t('chat.queue.drainedStatus'),
          };
        });
      } else {
        await refreshHermesQueue(key, sid);
      }
      return res.drained;
    } catch (err) {
      patchRecord(key, (cur) => ({
        ...cur,
        paused: true,
        armedForDrain: false,
        status: null,
        error: friendlyQueueError(t, err, 'action'),
      }));
      if (err instanceof SteerQueueApiError && (err.status === 404 || err.code === 'queue_order_mismatch')) {
        void refreshHermesQueue(key, sid);
      }
      return false;
    } finally {
      endWork(key, { draining: false });
    }
  }, [active, refreshHermesQueue, scopeKey, t]);

  // State-based auto-drain: sends the head item whenever the chat is settled & idle, auto-drain
  // is armed for this turn/enqueue, not paused, not currently editing an item, and not busy.
  useEffect(() => {
    if (!active || !scopeKey || settledKey !== scopeKey || loading || streaming || !canAutoDrain) return;
    if (
      record.paused
      || record.busyWaiting
      || record.editing
      || record.inFlightCount > 0
      || record.draining
      || !record.armedForDrain
      || record.items.length === 0
      || record.drainedForTurnKey === turnKey
    ) {
      return;
    }
    void drainNext();
  }, [
    active,
    canAutoDrain,
    drainNext,
    loading,
    record.armedForDrain,
    record.busyWaiting,
    record.drainedForTurnKey,
    record.draining,
    record.editing,
    record.inFlightCount,
    record.items.length,
    record.paused,
    scopeKey,
    settledKey,
    streaming,
    turnKey,
  ]);

  if (!active) {
    return {
      active: false,
      items: [],
      paused: false,
      busyWaiting: false,
      busy: false,
      editing: false,
      status: null,
      error: null,
      pauseDrain: () => undefined,
      setEditing: () => undefined,
      enqueue: async () => false,
      steer: async () => false,
      editItem: async () => false,
      moveItem: async () => false,
      promoteItem: async () => false,
      removeItem: async () => false,
      clearAll: async () => false,
      drainNext: async () => false,
    };
  }

  return {
    active: true,
    items: record.items,
    paused: record.paused,
    busyWaiting: record.busyWaiting,
    busy: record.inFlightCount > 0,
    editing: record.editing,
    status: record.status,
    error: record.error,
    pauseDrain,
    setEditing,
    enqueue,
    steer,
    editItem,
    moveItem,
    promoteItem,
    removeItem,
    clearAll,
    drainNext,
  };
}
