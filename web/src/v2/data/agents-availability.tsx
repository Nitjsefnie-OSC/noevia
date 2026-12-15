import { createContext, useContext, useEffect, useState, type ReactNode } from 'react';
import { fetchAgentsSummary } from './agents-api';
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

/** The probe failed (a 5xx, a gateway error, no answer): Agents may well be on, so this is told apart from "off" (a 404 or the flag off). `retry` asks again. */
export function useAgentsProbeError(): { failed: boolean; retry: () => void } {
  const c = useContext(Ctx);
  return { failed: c.error === true && !c.available, retry: c.retry ?? (() => undefined) };
}

export function AgentsAvailabilityProvider({ children }: { children: ReactNode }) {
  const [state, setState] = useState<AgentsAvailabilityValue>({ available: false, settled: false });
  const [attempt, setAttempt] = useState(0);
  const flag = useFeature('agents');
  useEffect(() => {
    if (!flag.known) return;
    if (!flag.on) { setState({ available: false, settled: true }); return; }
    let live = true;
    const probe = () => {
      if (document.visibilityState !== 'visible') return;
      fetchAgentsSummary()
        .then((s) => { if (live) setState({ available: s !== null, settled: true, error: false }); })
        .catch(() => { if (live) setState((cur) => ({ ...cur, settled: true, error: true })); });
    };
    probe();
    document.addEventListener('visibilitychange', probe);
    return () => { live = false; document.removeEventListener('visibilitychange', probe); };
  }, [flag.known, flag.on, attempt]);
  return <Ctx.Provider value={{ ...state, retry: () => setAttempt((n) => n + 1) }}>{children}</Ctx.Provider>;
}

/** For tests and previews: pin the answer without a network. */
export const AgentsAvailabilityOverride = Ctx.Provider;
export type AgentsAvailabilityValue = { available: boolean; settled: boolean; /** The last probe failed (not a 404). */ error?: boolean };
