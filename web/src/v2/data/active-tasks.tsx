import { createContext, useCallback, useContext, useEffect, useMemo, useRef, useState, type ReactNode } from 'react';
import { apiFetch } from '../../shared/api';
import { useSession } from './session';
import { useFeature } from './features';
import { parseActiveTasks, type ActiveTask } from '../../shared/code/active-tasks';
import { latestRequestGate } from './latest-request';
import { isPausedRefusal } from '../lib/code-tab-model';
import '../i18n/shell';
import { t } from '../i18n';

// The one agent-like thing the server really runs today: code tasks (GET /api/code/active). The
// rail badge and Agents → Tasks read it; everything else on the Agents page is sample data until
// the server has an agent runner, scheduler and briefing service.

interface ActiveTasksState {
  tasks: ActiveTask[];
  total: number;
  /** Tasks that are paused for the person's decision. */
  needsYou: number;
  error: string | null;
  /** The server only shows code tasks to administrators (403): not an error, just nothing for this account. */
  restricted: boolean;
  /** The Diary read lock is on for this account: the server reads out no task until it is off again. */
  paused: boolean;
  loaded: boolean;
  refresh: () => Promise<void>;
}

const Ctx = createContext<ActiveTasksState | null>(null);

export function useActiveTasks(): ActiveTasksState {
  const ctx = useContext(Ctx);
  if (!ctx) throw new Error('useActiveTasks must be used inside <ActiveTasksProvider>');
  return ctx;
}

export function useOptionalActiveTasks(): ActiveTasksState | null {
  return useContext(Ctx);
}

const POLL_MS = 20_000;

export function ActiveTasksProvider({ children }: { children: ReactNode }) {
  // The server shows code tasks to administrators only; asking as a member is a 403 on every page load.
  const isAdmin = useSession().user.role === 'admin';
  // With the code harness switched off there are no code tasks to ask about (classic asks only while it is on): no request, nothing to show.
  const harness = useFeature('codeHarness');
  const asks = isAdmin && harness.known && harness.on;
  const [tasks, setTasks] = useState<ActiveTask[]>([]);
  const [total, setTotal] = useState(0);
  const [error, setError] = useState<string | null>(null);
  const [loaded, setLoaded] = useState(false);
  const [restricted, setRestricted] = useState(false);
  const [paused, setPaused] = useState(false);

  // Overlapping refreshes (poll, visibility, answered event): only the newest request may write state.
  const [gate] = useState(() => latestRequestGate());
  const refresh = useCallback(async () => {
    const current = gate.begin();
    if (!isAdmin) { setRestricted(true); setLoaded(true); return; }
    if (!asks) { setTasks([]); setTotal(0); setError(null); setPaused(false); setLoaded(harness.known); return; }
    try {
      const r = await apiFetch('/api/code/active');
      if (!current()) return;
      if (r.status === 403) {
        const why = await r.json().catch(() => null) as { error?: string } | null;
        if (!current()) return;
        // The lock comes off again, so the asking goes on. "Not an administrator" stays true.
        const locked = isPausedRefusal({ message: why?.error });
        setPaused(locked); setRestricted(!locked); setTasks([]); setTotal(0); setError(null);
        return;
      }
      if (!r.ok) { await r.body?.cancel?.().catch(() => undefined); throw new Error('not ok'); }
      const parsed = parseActiveTasks(await r.json());
      if (!current()) return;
      setTasks(parsed.tasks);
      setTotal(parsed.total);
      setError(null);
      setPaused(false);
    } catch {
      if (!current()) return;
      // A fixed sentence: the server's words and the network's ("Failed to fetch", a status line) are not for a person.
      setError(t('shell.activeTaskStatusFailed'));
    } finally {
      if (current()) setLoaded(true);
    }
  }, [isAdmin, asks, harness.known, gate]);

  const restrictedRef = useRef(false);
  restrictedRef.current = restricted;
  useEffect(() => {
    void refresh();
    const tick = () => { if (document.visibilityState === 'visible' && !restrictedRef.current) void refresh(); };
    const timer = window.setInterval(tick, POLL_MS);
    const answered = () => void refresh();
    window.addEventListener('noevia:code-task-answered', answered);
    document.addEventListener('visibilitychange', tick);
    return () => {
      window.clearInterval(timer);
      window.removeEventListener('noevia:code-task-answered', answered);
      document.removeEventListener('visibilitychange', tick);
    };
  }, [refresh]);

  const value = useMemo<ActiveTasksState>(
    () => ({ tasks, total, needsYou: tasks.filter((t) => t.status === 'waiting_approval').length, error, restricted, paused, loaded, refresh }),
    [tasks, total, error, restricted, paused, loaded, refresh],
  );
  return <Ctx.Provider value={value}>{children}</Ctx.Provider>;
}
