// What waits for his answer, from the routes that exist: code tasks (the one list in active-tasks.tsx) and the agents' runs that need him
// (GET /api/agents/runs?state=needs-input, which carries no card). The line, the page and the counts all read this, so they never disagree.
// Chats, browser tasks and Novie are not here yet: the server has no list of theirs.
import { useContext, useEffect, useMemo, useSyncExternalStore } from 'react';
import { SessionContext } from './session';
import { useActiveTasks } from './active-tasks';
import { AGENT_ANSWERED, AGENTS_CHANGED, fetchAgentsRuns, type AgentsApiError, type ApiAgentRun } from './agents-api';
import { useAgentsAvailable, useAgentsProbeError, useAgentsProbeSettled } from './agents-availability';
import { latestRequestGate } from './latest-request';
import { isPausedRefusal } from '../lib/code-tab-model';
import { useVisibleInterval } from '../lib/poll';
import { agentWaits, codeWaits, type WaitingPlace, type WaitingRead } from '../lib/waiting-model';

/** How often it is asked: while the page is open, and otherwise. */
export const WAITING_MS = { open: 4_000, closed: 20_000, settle: 2_000 };

interface Runs { runs: ApiAgentRun[]; failed: boolean; locked: boolean; loaded: boolean }
const NONE: Runs = { runs: [], failed: false, locked: false, loaded: false };
let state = NONE;
let gate = latestRequestGate();
const listeners = new Set<() => void>();
const set = (next: Runs) => { state = next; for (const l of [...listeners]) l(); };
const subscribe = (l: () => void) => { listeners.add(l); return () => { listeners.delete(l); }; };
/** Another account, or no agents any more: nothing of before stays, an answer on its way included. */
function reset(): void { gate = latestRequestGate(); set(NONE); }

async function load(): Promise<void> {
  const mine = gate;
  const current = mine.begin();
  const still = () => mine === gate && current();
  try {
    const got = await fetchAgentsRuns({ state: 'needs-input', archived: '0', limit: 100 });
    if (still()) set({ runs: got?.runs ?? [], failed: false, locked: false, loaded: true });
  } catch (e) {
    if (!still()) return;
    if (isPausedRefusal({ message: (e as AgentsApiError).code })) set({ runs: [], failed: false, locked: true, loaded: true });
    else set({ ...state, failed: true, loaded: true });
  }
}

/** Keeps the agents' part current; mounted once, by the shell. `open`: the page is on screen. */
export function useWaitingFeed(open: boolean): void {
  const ready = useAgentsAvailable();
  const user = useContext(SessionContext)?.user.id;
  useEffect(() => reset, [user, ready]);
  useEffect(() => { if (ready) void load(); }, [ready, open, user]);
  useEffect(() => {
    if (!ready) return undefined;
    let later = 0;
    // The run goes on a moment after the answer is taken, so it is looked at twice.
    const again = () => { void load(); window.clearTimeout(later); later = window.setTimeout(() => void load(), WAITING_MS.settle); };
    window.addEventListener(AGENT_ANSWERED, again);
    window.addEventListener(AGENTS_CHANGED, again);
    return () => { window.clearTimeout(later); window.removeEventListener(AGENT_ANSWERED, again); window.removeEventListener(AGENTS_CHANGED, again); };
  }, [ready]);
  useVisibleInterval(ready, load, open ? WAITING_MS.open : WAITING_MS.closed);
}

export interface Waiting extends Record<WaitingPlace, WaitingRead> {
  /** More code tasks run than the server lists, so one that waits may be missing. */
  codeCut: { shown: number; total: number } | null;
  refresh: () => void;
}
export function useWaiting(): Waiting {
  const code = useActiveTasks();
  const agents = useSyncExternalStore(subscribe, () => state, () => NONE);
  const available = useAgentsAvailable();
  const settled = useAgentsProbeSettled();
  const { failed: noAnswer, retry } = useAgentsProbeError();
  return useMemo(() => ({
    code: { items: codeWaits(code.tasks), failed: code.error !== null, locked: code.paused, loaded: code.loaded },
    agents: { items: agentWaits(agents.runs), failed: agents.failed || noAnswer, locked: agents.locked, loaded: available ? agents.loaded : settled },
    codeCut: code.total > code.tasks.length ? { shown: code.tasks.length, total: code.total } : null,
    refresh: () => { void code.refresh(); if (available) void load(); else if (noAnswer) retry(); },
  }), [code, agents, available, settled, noAnswer, retry]);
}

let from = '';
/** The page he was on when he followed the line: Back goes there. Empty when he came another way. */
export const waitingFrom = { note: () => { from = window.location.hash; }, get: () => from };
