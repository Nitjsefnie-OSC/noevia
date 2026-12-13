import { useCallback, useEffect, useState } from 'react';
import { AGENTS_CHANGED, fetchAgentsRuns, type ApiAgentRun } from '../data/agents-api';

export const RECENT_RUNS = 5;
/** Sent on window with a run id when a Recent row is picked, so the Agents page focuses it even when the address already names it. */
export const FOCUS_RUN_EVENT = 'noevia:focus-run';

/**
 * The person's latest agent runs for the Agent rail's Recent list (the Standard layout in the redesign prototype): GET /api/agents/runs,
 * not archived, newest first, at most five. Read on mount, on window focus and when agents are stopped or resumed; no polling.
 * null while unread or when the agents API answers 404 (then the list is not shown).
 */
export function useRecentRuns(): ApiAgentRun[] | null {
  const [runs, setRuns] = useState<ApiAgentRun[] | null>(null);
  const load = useCallback(async () => {
    try { setRuns((await fetchAgentsRuns({ archived: '0', limit: RECENT_RUNS }))?.runs.slice(0, RECENT_RUNS) ?? null); } catch { /* keep the last list */ }
  }, []);
  useEffect(() => {
    void load();
    const on = () => void load();
    window.addEventListener('focus', on);
    window.addEventListener(AGENTS_CHANGED, on);
    return () => { window.removeEventListener('focus', on); window.removeEventListener(AGENTS_CHANGED, on); };
  }, [load]);
  return runs;
}
