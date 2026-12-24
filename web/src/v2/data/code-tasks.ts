// The Code tab's list: the code tasks of every own project, finished ones too (GET /api/code/tasks). One store for the menu, the page and the question
// whether a member has Code at all. A server from before that route still works: an administrator then gets the unfinished tasks from /api/code/active,
// a member (who may not read that one) the tasks of their own projects, asked one by one.
import { useContext, useEffect, useSyncExternalStore } from 'react';
import { SessionContext } from './session';
import { useFeature } from './features';
import { useOptionalWorkspace } from './workspace';
import { latestRequestGate } from './latest-request';
import { AGAIN, useVisibleInterval } from '../lib/poll';
import { apiFetch } from '../../shared/api';
import { fetchCode, fetchCodeTasks, isUnreadableTask, type CodeTaskRow } from '../../shared/code/api';
import { CODE_TASK_ANSWERED, parseActiveTasks } from '../../shared/code/active-tasks';
import { isActiveCode, isPausedRefusal } from '../lib/code-tab-model';
import type { Project } from '../../shared/types';

export interface CodeTasksState {
  tasks: CodeTaskRow[];
  total: number;
  /** The server has not got the full list: only unfinished tasks are here. */
  unfinishedOnly: boolean;
  loaded: boolean;
  failed: boolean;
  /** The account is locked after a Diary read: the server then reads out no task at all. */
  paused: boolean;
  /** The server let this account read at least one list. For a member that is the answer to "do I have Code". */
  readable: boolean;
}
const EMPTY: CodeTasksState = { tasks: [], total: 0, unfinishedOnly: false, loaded: false, failed: false, paused: false, readable: false };
const MEMBER_PROJECTS = 12;

let state = EMPTY;
let oldServer = false;
let gate = latestRequestGate();
const listeners = new Set<() => void>();
const set = (next: CodeTasksState) => { state = next; for (const l of [...listeners]) l(); };

/** Another account, or a page left: nothing of the one before stays. */
function reset(): void { oldServer = false; gate = latestRequestGate(); set(EMPTY); }

const status = (e: unknown): number => (e as { status?: number } | null)?.status ?? 0;

async function olderServer(admin: boolean, projects: readonly Project[]): Promise<Pick<CodeTasksState, 'tasks' | 'total' | 'unfinishedOnly' | 'readable'>> {
  if (admin) {
    const r = await apiFetch('/api/code/active');
    if (!r.ok) {
      // The code goes along: the Diary lock is said as what it is here too.
      const code = ((await r.json().catch(() => null)) as { error?: unknown } | null)?.error;
      throw Object.assign(new Error(typeof code === 'string' ? code : 'not ok'), { status: r.status });
    }
    return { ...parseActiveTasks(await r.json()), unfinishedOnly: true, readable: true };
  }
  const own = projects.filter((p) => !p.archived).sort((a, b) => (b.updatedAt || 0) - (a.updatedAt || 0)).slice(0, MEMBER_PROJECTS);
  let failure: unknown = null;
  const answers = await Promise.all(own.map((p) => fetchCode(p.id).then((c) => ({ p, c }), (e: unknown) => { if (![403, 404].includes(status(e))) failure = e; return null; })));
  const read = answers.filter((x) => x !== null);
  // No answer at all is not a no.
  if (read.length === 0 && failure) throw failure;
  const tasks = read.flatMap(({ p, c }) => c.tasks.flatMap((x): CodeTaskRow[] => (isUnreadableTask(x) ? []
    : [{ id: x.id, projectId: p.id, projectName: p.name, title: x.task, status: x.status, stage: x.stage, updatedAt: x.updatedAt, approvalAction: x.approval?.action ?? null }])));
  return { tasks, total: tasks.length, unfinishedOnly: false, readable: read.length > 0 };
}

async function load(admin: boolean, projects: readonly Project[]): Promise<void> {
  const current = gate.begin();
  try {
    let next: Pick<CodeTasksState, 'tasks' | 'total' | 'unfinishedOnly' | 'readable'> | null = null;
    if (!oldServer) {
      try { next = { ...(await fetchCodeTasks()), unfinishedOnly: false, readable: true }; }
      catch (e) {
        // 404 and 405: not there. 403: not for this account, whose own projects may still answer. Anything else is a failure, and tried again.
        if (isPausedRefusal(e) || ![403, 404, 405].includes(status(e))) throw e;
        if (status(e) !== 403) oldServer = true;
      }
    }
    next ??= await olderServer(admin, projects);
    if (current()) set({ ...next, loaded: true, failed: false, paused: false });
  } catch (e) {
    // What was shown stays, and the list says that it may be old.
    if (current()) set({ ...state, loaded: true, failed: !isPausedRefusal(e), paused: isPausedRefusal(e) });
  }
}

let asker: () => Promise<void> = () => Promise.resolve();
/** After a start, an answer or a stop: the menu does not wait for its next turn. */
export const refreshCodeTasks = (): Promise<void> => asker();

const subscribe = (l: () => void) => { listeners.add(l); return () => { listeners.delete(l); }; };
export const useCodeTasks = (): CodeTasksState => useSyncExternalStore(subscribe, () => state, () => EMPTY);

/** Whether this person has Code: an administrator where the server's switch is on; a member once the server let them read a list of their own.
 *  `failed`: the server gave a member no answer; it is asked again. */
export function useCodeAccess(): 'checking' | 'allowed' | 'off' | 'failed' {
  const feature = useFeature('codeHarness');
  const role = useContext(SessionContext)?.user.role;
  const { loaded, failed, readable, paused } = useCodeTasks();
  if (!feature.known) return 'checking';
  if (!feature.on || !role) return 'off';
  if (role === 'admin' || readable || paused) return 'allowed';
  return failed ? 'failed' : loaded ? 'off' : 'checking';
}

/** Keeps the list current; mounted once, by the shell. `open`: the list is on screen. Closed, an administrator's is not asked for at all (the count on the
 *  tab comes from active-tasks.tsx) and a member's until the server has answered, to know whether there is one. */
export function useCodeTasksFeed(open: boolean): void {
  const user = useContext(SessionContext)?.user;
  const on = useFeature('codeHarness').on;
  const workspace = useOptionalWorkspace();
  const admin = user?.role === 'admin';
  const ready = on && !!user && (admin || workspace?.loaded === true);
  useEffect(() => reset, [user?.id]);
  asker = () => (ready ? load(admin, workspace?.projects ?? []) : Promise.resolve());
  const { tasks, loaded, failed, readable, paused } = useCodeTasks();
  useEffect(() => { if (ready && (open || (!admin && !loaded))) void asker(); }, [ready, open, admin, loaded]);
  useEffect(() => {
    if (!ready || !open) return undefined;
    const answered = () => void asker();
    window.addEventListener(CODE_TASK_ANSWERED, answered);
    return () => window.removeEventListener(CODE_TASK_ANSWERED, answered);
  }, [ready, open]);
  useVisibleInterval(ready && open, () => asker(), paused ? AGAIN.ms : tasks.some(isActiveCode) ? 5_000 : 20_000);
  // Closed, a member's list that gave no answer, or was shut, is asked for again: without it there would be no Code until the page is loaded anew.
  useVisibleInterval(ready && !open && !admin && ((failed && !readable) || paused), () => asker(), AGAIN.ms);
}

export type Need = 'waiting' | 'working' | 'earlier';
/** The rows by what they need from him: an answer, nothing yet, nothing any more. The newest first in each. */
export function needGroups(tasks: readonly CodeTaskRow[]): { need: Need; tasks: CodeTaskRow[] }[] {
  const of = (x: CodeTaskRow): Need => (x.status === 'waiting_approval' ? 'waiting' : isActiveCode(x) ? 'working' : 'earlier');
  const newest = [...tasks].sort((a, b) => b.updatedAt - a.updatedAt);
  return (['waiting', 'working', 'earlier'] as const).map((need) => ({ need, tasks: newest.filter((x) => of(x) === need) })).filter((g) => g.tasks.length > 0);
}
