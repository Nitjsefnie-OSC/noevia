import { createContext, useContext, useEffect, useState, type ReactNode } from 'react';
import { fetchAgentsSummary } from './agents-api';
import { FEATURES_CHANGED } from '../../shared/features/api';
import { useFeature } from './features';

// Does the Agents backend answer? The server says first (#210: `agents` in /api/features); only when it
// is on does one light probe (GET /api/agents/summary) check this account, so the rail, the mobile tabs
// and the deep-link fallback can hide Agents. With the flag off or absent nothing is probed (no 404 in
// the console on every page). The Agents page itself keeps its own polling (useAgentsBackend).

/** `settled` is false until the first probe answered, so a deep link is not rewritten before we know. */
const Ctx = createContext<AgentsAvailabilityValue & { retry?: () => void }>({ available: false, settled: false });

/** true only after the backend answered; false while unknown, on a 404 and on an error. */
export function useAgentsAvailable(): boolean {
  return useContext(Ctx).available;
}

export function useAgentsProbeSettled(): boolean {
  return useContext(Ctx).settled;
}

/** The probe, or the read of the switches before it, failed (a 5xx, a gateway error, no answer): Agents may well be on, so this is told apart from "off" (a 404 or the flag off). `retry` asks again. */
export function useAgentsProbeError(): { failed: boolean; retry: () => void; checking: boolean; failures: number; failedAt: number | null } {
  const c = useContext(Ctx);
  return { failed: c.error === true && !c.available, retry: c.retry ?? (() => undefined), checking: c.checking === true, failures: c.failures ?? 0, failedAt: c.failedAt ?? null };
}

export function AgentsAvailabilityProvider({ children }: { children: ReactNode }) {
  const [state, setState] = useState<AgentsAvailabilityValue>({ available: false, settled: false });
  const [attempt, setAttempt] = useState(0);
  const flag = useFeature('agents');
  useEffect(() => {
    if (!flag.known) return;
    // Without the switches nobody knows whether Agents is on. That is an error like a probe without an answer, until the probe after the recovery has one.
    if (flag.failed) { setState((cur) => ({ available: false, settled: true, error: true, failures: (cur.failures ?? 0) + 1, failedAt: Date.now() })); return; }
    if (!flag.on) { setState({ available: false, settled: true }); return; }
    let live = true;
    const probe = () => {
      if (document.visibilityState !== 'visible') { setState((cur) => (cur.checking ? { ...cur, checking: false } : cur)); return; }
      fetchAgentsSummary()
        .then((s) => { if (live) setState({ available: s !== null, settled: true, error: false }); })
        .catch(() => { if (live) setState((cur) => ({ ...cur, settled: true, error: true, checking: false, failures: (cur.failures ?? 0) + 1, failedAt: Date.now() })); });
    };
    probe();
    document.addEventListener('visibilitychange', probe);
    return () => { live = false; document.removeEventListener('visibilitychange', probe); };
  }, [flag.known, flag.on, flag.failed, attempt]);
  return <Ctx.Provider value={{ ...state, retry: () => {
    if (flag.failed) { window.dispatchEvent(new Event(FEATURES_CHANGED)); setAttempt((n) => n + 1); return; }
    setState((cur) => ({ ...cur, checking: true })); setAttempt((n) => n + 1);
  } }}>{children}</Ctx.Provider>;
}

/** For tests and previews: pin the answer without a network. */
export const AgentsAvailabilityOverride = Ctx.Provider;
export type AgentsAvailabilityValue = { available: boolean; settled: boolean; /** The last probe failed (not a 404). */ error?: boolean; /** A Retry is in flight. */ checking?: boolean; /** Failed probes in a row, and when the last one failed (ms). */ failures?: number; failedAt?: number };
