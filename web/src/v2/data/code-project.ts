import { useCallback, useContext, useEffect, useRef, useState } from 'react';
import { cancelTask, decideTask, fetchCode, isUnreadableTask, startTask, type CodeState, type CodeTask, type StartTask } from '../../shared/code/api';
import { isDecisionStale } from '../../shared/code/decision-guard';
import { AGAIN, useActivePoll, useVisibleInterval } from '../lib/poll';
import { cancelFailed, codePaused, holdsNext, isActiveCode, isPausedRefusal, readFailed, staleDecision, startFailure } from '../lib/code-tab-model';
import { plainError } from '../lib/errors';
import { answerRefused } from '../lib/task-model';
import { HeldHash } from '../shell/routes';
import { refreshCodeTasks } from './code-tasks';

export type Decision = 'approve' | 'approve_all' | 'deny';
export interface CodeProject {
  /** Null until the project has answered once. */
  state: CodeState | null;
  /** The project could not be read at all: not there, not this person's, no answer, or the Diary is locked. */
  missing: 'gone' | 'failed' | 'paused' | null;
  error: string;
  /** What is being sent right now ('start', 'decide:<task>', 'cancel:<task>'), or empty. */
  busy: string;
  /** The server refused a read, a start or an answer because the account is locked after a Diary read. Novie's Diary switch says nothing about it: his own
   *  tasks run while she may read (rs diary_lock_jobs.rs). */
  paused: boolean;
  running: boolean;
  /** A task that keeps the next one from starting: not every one that is unfinished does. */
  held: boolean;
  load: () => Promise<void>;
  start: (body: StartTask) => Promise<string | null>;
  decide: (task: CodeTask, decision: Decision, approvalId: string) => void;
  stop: (task: CodeTask) => void;
}

/** One project's code: what a task there may use, its tasks, and the four things a person can do. The same requests, rules and words as the project's
 *  Code page had: a click answers the card that was on screen, one thing is sent at a time, every failure is a fixed sentence. */
export function useCodeProject(projectId: string, canAct: boolean): CodeProject {
  const [read, setRead] = useState<{ id: string; state: CodeState | null; missing: CodeProject['missing'] }>({ id: '', state: null, missing: null });
  const [readError, setReadError] = useState('');
  const [actionError, setActionError] = useState('');
  const [busy, setBusy] = useState('');
  const [paused, setPaused] = useState(false);
  const mine = read.id === projectId ? read : { id: projectId, state: null, missing: null };
  // What an answer that comes back late is held against: the project on screen now, and the newest tasks.
  const now = useRef({ projectId, state: mine.state });
  now.current = { projectId, state: mine.state };
  const live = useRef(true);
  useEffect(() => { live.current = true; return () => { live.current = false; }; }, []);
  const here = useCallback(() => live.current && now.current.projectId === projectId, [projectId]);

  const load = useCallback(async () => {
    if (!projectId) return;
    try {
      const state = await fetchCode(projectId);
      // A read that works says that the pause is over, and what was said because of it goes too.
      if (here()) { setRead({ id: projectId, state, missing: null }); setReadError(''); setPaused(false); setActionError((e) => (e === codePaused() ? '' : e)); }
    } catch (e) {
      if (!here()) return;
      if (isPausedRefusal(e)) { setPaused(true); if (!now.current.state) setRead({ id: projectId, state: null, missing: 'paused' }); return; }
      const gone = [403, 404].includes((e as { status?: number }).status ?? 0);
      if (now.current.state) { if (canAct || !gone) setReadError(readFailed()); } else setRead({ id: projectId, state: null, missing: gone ? 'gone' : 'failed' });
    }
  }, [projectId, canAct, here]);
  useEffect(() => { setReadError(''); setActionError(''); setBusy(''); void load(); }, [load]);
  const tasks = mine.state?.tasks ?? [];
  const running = tasks.some(isActiveCode);
  const held = tasks.some((x) => !isUnreadableTask(x) && holdsNext(x));
  useActivePoll(running, load, tasks.some((x) => x.status === 'waiting_approval'));
  useVisibleInterval(paused && !running, load, AGAIN.ms);
  // Coming back to the page (another tab, or Settings, where an assistant may have been set up meanwhile) reads it once; while something runs the poll does.
  const under = useContext(HeldHash) !== null;
  const wasUnder = useRef(false);
  useEffect(() => { if (wasUnder.current && !under) void load(); wasUnder.current = under; }, [under, load]);
  useEffect(() => {
    if (running) return undefined;
    const back = () => { if (document.visibilityState === 'visible') void load(); };
    document.addEventListener('visibilitychange', back);
    return () => document.removeEventListener('visibilitychange', back);
  }, [running, load]);
  // The menu follows a task that ended or asks while its page is open.
  const states = tasks.map((x) => x.status).join();
  const known = useRef('');
  useEffect(() => { if (known.current && states && known.current !== states) void refreshCodeTasks(); known.current = states; }, [states]);

  const act = async <T,>(label: string, work: () => Promise<T>, words: (e: unknown) => string): Promise<T | null> => {
    if (busy || !canAct) return null;
    setBusy(label); setActionError('');
    try {
      const done = await work();
      if (here()) { setPaused(false); await load(); }
      void refreshCodeTasks();
      return done;
    } catch (e) {
      if (here()) {
        if ((e as { status?: number }).status === 409) await load();
        if (isPausedRefusal(e)) setPaused(true);
        setActionError(isPausedRefusal(e) ? (label === 'start' ? '' : codePaused()) : words(e));
      }
      return null;
    } finally { if (here()) setBusy(''); }
  };
  return {
    state: mine.state, missing: mine.missing, error: actionError || readError, busy, paused, running, held, load,
    start: async (body) => (await act('start', () => startTask(projectId, body), startFailure))?.taskId ?? null,
    decide: (task, decision, approvalId) => {
      // The click carries the card that was on screen; if the task has moved on to another question, refresh instead of answering the wrong one.
      if (!canAct) return;
      const current = now.current.state?.tasks.find((x) => x.id === task.id)?.approval?.id;
      if (isDecisionStale(current, approvalId)) { setActionError(staleDecision()); void load(); return; }
      void act(`decide:${task.id}`, () => decideTask(projectId, task.id, approvalId, decision), answerRefused);
    },
    stop: (task) => void act(`cancel:${task.id}`, () => cancelTask(projectId, task.id), (e) => plainError(e, cancelFailed())),
  };
}
