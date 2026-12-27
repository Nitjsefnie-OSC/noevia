import { useCallback, useEffect, useRef, useState } from 'react';

export interface ServerJobOptions<T> {
  /** Read current state from the server. Return `null` when the route is unavailable (e.g. 404). */
  read: () => Promise<T | null>;
  /** Whether a loaded state represents a job currently running on the server. */
  isRunning: (state: T | null) => boolean;
  /** Whether polling/initial read is enabled (e.g. false when no remote tunable role exists). */
  enabled?: boolean;
  /** Delay after a poll settles before starting the next poll while visible. */
  pollMs?: number;
  /** Slower delay when the browser tab is hidden. */
  hiddenPollMs?: number;
  /** Called when a running job transitions to a non-running state. */
  onFinished?: (state: T | null) => void;
  /** Changing this key resets state and runs a fresh read. */
  resetKey?: string;
}

export interface ServerJobState<T> {
  data: T | null;
  unavailable: boolean;
  loading: boolean;
  /** Only set when the very first read failed before any state arrived. */
  initialError: unknown | null;
  /** True when a poll failed while a state was already shown (e.g. running job lost connection). */
  connectionLost: boolean;
  /** True from when Stop is pressed until the server reports the job is no longer running. */
  stopping: boolean;
  /** True while a start/stop/action POST is in flight. */
  mutating: boolean;
  /** Trigger a manual read (respecting one-in-flight and generation ordering). */
  refresh: (options?: { showLoading?: boolean }) => Promise<void>;
  /** Run a start/resume mutation: cancels pending poll, bumps generation, refreshes on 409. */
  runStart: (fn: () => Promise<T>) => Promise<T>;
  /** Run a stop/cancel mutation: holds `stopping` until server reports `!isRunning(state)`. */
  runStop: (fn: () => Promise<T | null>) => Promise<T | null>;
  /** Run a non-start/non-stop mutation (settings, dismiss): bumps generation, refreshes on 409. */
  runAction: <R>(fn: () => Promise<{ result: R; next?: T | null; keepState?: boolean }>) => Promise<R>;
}

const isConflict = (e: unknown): boolean => (e as { status?: number } | null)?.status === 409;

/** Shared state machine for a job that runs on the server (used by Auto-Tune and remote machine tuning).
 *  Guarantees:
 *  - One read in flight at a time per generation; next poll is scheduled with setTimeout only after the last answer settles.
 *  - Slows down when the tab is hidden and cleans up timers on unmount.
 *  - Every read carries the action generation it started under; answers from before a start/stop/action are dropped.
 *  - On lost connection while running: keeps the last state, flags `connectionLost`, keeps Stop available, and keeps polling.
 *  - On HTTP 409 during start/action: immediately refreshes server state so another tab's running job appears.
 *  - After Stop: holds `stopping: true` until the server actually reports `!isRunning(state)`. */
export function useServerJob<T>({
  read,
  isRunning,
  enabled = true,
  pollMs = 3000,
  hiddenPollMs = 12000,
  onFinished,
  resetKey = '',
}: ServerJobOptions<T>): ServerJobState<T> {
  const [data, setData] = useState<T | null>(null);
  const [unavailable, setUnavailable] = useState(false);
  const [loading, setLoading] = useState(enabled);
  const [initialError, setInitialError] = useState<unknown | null>(null);
  const [connectionLost, setConnectionLost] = useState(false);
  const [stopping, setStopping] = useState(false);
  const [mutating, setMutating] = useState(false);

  const readRef = useRef(read);
  readRef.current = read;
  const isRunningRef = useRef(isRunning);
  isRunningRef.current = isRunning;
  const onFinishedRef = useRef(onFinished);
  onFinishedRef.current = onFinished;
  const enabledRef = useRef(enabled);
  enabledRef.current = enabled;

  const mountedRef = useRef(true);
  const actionGenRef = useRef(0);
  const readSeqRef = useRef(0);
  const activeReadRef = useRef<number | null>(null);
  const queuedRefreshRef = useRef(false);
  const timerRef = useRef<ReturnType<typeof setTimeout> | null>(null);
  const busyRef = useRef(false);
  const dataRef = useRef<T | null>(null);
  const hadDataRef = useRef(false);
  const wasRunningRef = useRef(false);
  const stoppingRef = useRef(false);

  const clearTimer = useCallback(() => {
    if (timerRef.current !== null) {
      clearTimeout(timerRef.current);
      timerRef.current = null;
    }
  }, []);

  const scheduleNextRef = useRef<(delayOverride?: number) => void>(() => {});

  const doRead = useCallback(async (showLoading = false): Promise<void> => {
    if (!enabledRef.current || !mountedRef.current) return;
    if (activeReadRef.current !== null) {
      queuedRefreshRef.current = true;
      return;
    }
    clearTimer();
    const myRead = ++readSeqRef.current;
    activeReadRef.current = myRead;
    queuedRefreshRef.current = false;
    const myAction = actionGenRef.current;
    if (showLoading && !hadDataRef.current) {
      setLoading(true);
      setInitialError(null);
    }
    try {
      const next = await readRef.current();
      if (!mountedRef.current || myAction !== actionGenRef.current) return;
      if (next === null) {
        dataRef.current = null;
        hadDataRef.current = false;
        wasRunningRef.current = false;
        stoppingRef.current = false;
        setData(null);
        setUnavailable(true);
        setInitialError(null);
        setConnectionLost(false);
        setStopping(false);
        return;
      }
      const nowRunning = isRunningRef.current(next);
      const prevRunning = wasRunningRef.current;
      dataRef.current = next;
      hadDataRef.current = true;
      wasRunningRef.current = nowRunning;
      setData(next);
      setUnavailable(false);
      setInitialError(null);
      setConnectionLost(false);
      if (!nowRunning && stoppingRef.current) {
        stoppingRef.current = false;
        setStopping(false);
      }
      if (prevRunning && !nowRunning) {
        onFinishedRef.current?.(next);
      }
    } catch (e) {
      if (!mountedRef.current || myAction !== actionGenRef.current) return;
      if (hadDataRef.current) {
        setConnectionLost(true);
      } else {
        setInitialError(e);
      }
    } finally {
      if (activeReadRef.current === myRead) {
        activeReadRef.current = null;
        if (mountedRef.current && enabledRef.current && myAction === actionGenRef.current) {
          setLoading(false);
          if (queuedRefreshRef.current) {
            queuedRefreshRef.current = false;
            scheduleNextRef.current(0);
          } else if (wasRunningRef.current || stoppingRef.current) {
            scheduleNextRef.current();
          }
        }
      }
    }
  }, [clearTimer]);

  const scheduleNext = useCallback((delayOverride?: number) => {
    clearTimer();
    if (!mountedRef.current || !enabledRef.current) return;
    const hidden = typeof document !== 'undefined' && document.hidden === true;
    const delay = delayOverride === 0 ? 0 : (hidden ? hiddenPollMs : (delayOverride ?? pollMs));
    timerRef.current = setTimeout(() => {
      timerRef.current = null;
      void doRead(false);
    }, delay);
  }, [clearTimer, doRead, hiddenPollMs, pollMs]);

  scheduleNextRef.current = scheduleNext;

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
      clearTimer();
    };
  }, [clearTimer]);

  useEffect(() => {
    if (typeof document === 'undefined') return undefined;
    const onVis = () => {
      if (!mountedRef.current || !enabledRef.current) return;
      if (!document.hidden && (wasRunningRef.current || stoppingRef.current) && activeReadRef.current === null) {
        scheduleNext(0);
      }
    };
    document.addEventListener('visibilitychange', onVis);
    return () => document.removeEventListener('visibilitychange', onVis);
  }, [scheduleNext]);

  useEffect(() => {
    clearTimer();
    actionGenRef.current += 1;
    activeReadRef.current = null;
    queuedRefreshRef.current = false;
    dataRef.current = null;
    hadDataRef.current = false;
    wasRunningRef.current = false;
    stoppingRef.current = false;
    setData(null);
    setUnavailable(false);
    setInitialError(null);
    setConnectionLost(false);
    setStopping(false);
    setLoading(enabled);
    if (enabled) {
      void doRead(true);
    }
  }, [enabled, resetKey, clearTimer, doRead]);

  const refresh = useCallback(async (opts?: { showLoading?: boolean }) => {
    await doRead(opts?.showLoading === true);
  }, [doRead]);

  const runStart = useCallback(async (fn: () => Promise<T>): Promise<T> => {
    if (busyRef.current) throw new Error('busy');
    busyRef.current = true;
    setMutating(true);
    clearTimer();
    const myAction = ++actionGenRef.current;
    activeReadRef.current = null;
    queuedRefreshRef.current = false;
    try {
      const next = await fn();
      if (!mountedRef.current || myAction !== actionGenRef.current) return next;
      const nowRunning = isRunningRef.current(next);
      dataRef.current = next;
      hadDataRef.current = true;
      wasRunningRef.current = nowRunning;
      stoppingRef.current = false;
      setData(next);
      setUnavailable(false);
      setInitialError(null);
      setConnectionLost(false);
      setStopping(false);
      if (nowRunning) scheduleNext();
      return next;
    } catch (e) {
      if (mountedRef.current && myAction === actionGenRef.current && isConflict(e)) {
        // Another tab may have started a job: fetch live state immediately so its Stop button appears.
        void doRead(false);
      }
      throw e;
    } finally {
      busyRef.current = false;
      if (mountedRef.current) setMutating(false);
    }
  }, [clearTimer, doRead, scheduleNext]);

  const runStop = useCallback(async (fn: () => Promise<T | null>): Promise<T | null> => {
    if (busyRef.current) throw new Error('busy');
    busyRef.current = true;
    setMutating(true);
    stoppingRef.current = true;
    setStopping(true);
    clearTimer();
    const myAction = ++actionGenRef.current;
    activeReadRef.current = null;
    queuedRefreshRef.current = false;
    try {
      const next = await fn();
      if (!mountedRef.current || myAction !== actionGenRef.current) return next;
      const prevRunning = wasRunningRef.current;
      const nowRunning = isRunningRef.current(next);
      dataRef.current = next;
      hadDataRef.current = next !== null;
      wasRunningRef.current = nowRunning;
      setData(next);
      setConnectionLost(false);
      if (nowRunning) {
        // Server accepted stop (202) while restoring settings: stay in "Stopping..." until server reports ended.
        stoppingRef.current = true;
        setStopping(true);
        scheduleNext(Math.min(pollMs, 1000));
      } else {
        stoppingRef.current = false;
        setStopping(false);
        if (prevRunning) onFinishedRef.current?.(next);
      }
      return next;
    } catch (e) {
      if (mountedRef.current && myAction === actionGenRef.current) {
        stoppingRef.current = false;
        setStopping(false);
        if (isConflict(e)) {
          void doRead(false);
        } else if (wasRunningRef.current) {
          scheduleNext();
        }
      }
      throw e;
    } finally {
      busyRef.current = false;
      if (mountedRef.current) setMutating(false);
    }
  }, [clearTimer, doRead, pollMs, scheduleNext]);

  const runAction = useCallback(async <R,>(
    fn: () => Promise<{ result: R; next?: T | null; keepState?: boolean }>,
  ): Promise<R> => {
    if (busyRef.current) throw new Error('busy');
    busyRef.current = true;
    setMutating(true);
    clearTimer();
    const myAction = ++actionGenRef.current;
    activeReadRef.current = null;
    queuedRefreshRef.current = false;
    try {
      const out = await fn();
      if (mountedRef.current && myAction === actionGenRef.current) {
        if (!out.keepState && out.next !== undefined) {
          const next = out.next;
          const nowRunning = isRunningRef.current(next);
          dataRef.current = next;
          hadDataRef.current = next !== null;
          wasRunningRef.current = nowRunning;
          setData(next);
          setConnectionLost(false);
          if (!nowRunning && stoppingRef.current) {
            stoppingRef.current = false;
            setStopping(false);
          }
          if (nowRunning) scheduleNext();
        } else if (wasRunningRef.current || stoppingRef.current) {
          scheduleNext();
        }
      }
      return out.result;
    } catch (e) {
      if (mountedRef.current && myAction === actionGenRef.current) {
        if (isConflict(e)) {
          void doRead(false);
        } else if (wasRunningRef.current || stoppingRef.current) {
          scheduleNext();
        }
      }
      throw e;
    } finally {
      busyRef.current = false;
      if (mountedRef.current) setMutating(false);
    }
  }, [clearTimer, doRead, scheduleNext]);

  return {
    data,
    unavailable,
    loading,
    initialError,
    connectionLost,
    stopping,
    mutating,
    refresh,
    runStart,
    runStop,
    runAction,
  };
}
