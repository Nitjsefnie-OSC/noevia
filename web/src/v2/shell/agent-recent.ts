import { useCallback, useEffect, useState } from 'react';
import { AGENTS_CHANGED, fetchAgentsRuns, type ApiAgentRun } from '../data/agents-api';
import { useAgentsAvailable } from '../data/agents-availability';

export const RECENT_RUNS = 5;
export const RECENT_RUNS_FETCH_LIMIT = 15;

/**
 * The person's latest agent sessions/runs for the Agents rail's Sessions list: GET /api/agents/runs,
 * not archived, newest first. Read on mount, on window focus and when agents are stopped or resumed; no polling.
 * Nothing is requested until the availability probe (GET /api/agents/summary) has said the agents API answers for this account,
 * so an account without agents never sends a request that can only be a 404. null while unread or unavailable (then the list is not shown).
 */
export function useRecentRuns(): ApiAgentRun[] | null {
  const available = useAgentsAvailable();
  const [runs, setRuns] = useState<ApiAgentRun[] | null>(null);
  const load = useCallback(async () => {
    try { setRuns((await fetchAgentsRuns({ archived: '0', limit: RECENT_RUNS_FETCH_LIMIT }))?.runs.slice(0, RECENT_RUNS_FETCH_LIMIT) ?? null); } catch { /* keep the last list */ }
  }, []);
  useEffect(() => {
    if (!available) { setRuns(null); return; }
    void load();
    const on = () => void load();
    window.addEventListener('focus', on);
    window.addEventListener(AGENTS_CHANGED, on);
    return () => { window.removeEventListener('focus', on); window.removeEventListener(AGENTS_CHANGED, on); };
  }, [available, load]);
  return runs;
}
