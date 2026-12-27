import { useCallback, useEffect, useRef, useState } from 'react';
import { Ban } from 'lucide-react';
import { Button } from './ui/button';
import { cancelTask, decideTask, fetchTask, type CodeTask, type UnreadableTask } from '../../shared/code/api';
import { isDecisionStale } from '../../shared/code/decision-guard';
import { TASK_FINAL } from '../../shared/chat-mode';
import type { CodeTaskRef } from '../../shared/types';
import { plainError } from '../lib/errors';
import { answerRefused, cancelFailed, engineWords, neverBegan, ownSteps, readFailed, taskStatus, waitsForEngine } from '../lib/task-model';
import { staleDecision } from '../lib/code-tab-model';
import '../i18n/common';
import '../i18n/projects';
import { useT } from '../i18n';
import { goPath } from '../shell/routes';
import { TaskApproval } from './TaskApproval';
import { PipelineDetails, PipelineStrip } from './PipelineCards';

/** C27: a coding task inside the chat: its status, latest steps and output, the permission question (all three answers), Cancel while it
 *  runs and "Retry as a new task" once it failed or stopped. It follows the task by asking its own address every two seconds; nothing here
 *  decides for the person. Every failure is a fixed sentence (never the server's words or a route). */
export function TaskCard({ task: ref, onRetry, disabled }: { task: CodeTaskRef; onRetry: () => void; disabled: boolean }) {
  const t = useT();
  const [task, setTask] = useState<CodeTask | UnreadableTask | null>(null);
  const [error, setError] = useState('');
  const [busy, setBusy] = useState(false);
  const live = useRef<CodeTask | UnreadableTask | null>(null);
  // What became of his answer, and to which question. It stays while the card is read again every two seconds, until there is another question or the task has ended.
  const [said, setSaid] = useState<{ to: string; words: string } | null>(null);
  const load = useCallback(async () => {
    try { const next = await fetchTask(ref.projectId, ref.taskId); live.current = next; setTask(next); setError('');
      const now = next.approval?.id ?? '';
      setSaid((was) => (was && ((now && now !== was.to) || TASK_FINAL.has(next.status)) ? null : was)); return next; }
    catch { setError(readFailed()); return null; }
  }, [ref.projectId, ref.taskId]);
  useEffect(() => {
    let stop = false; let timer = 0;
    const tick = async () => {
      const next = await load();
      if (!stop && !(next && (next.status === 'unreadable' || TASK_FINAL.has(next.status)))) timer = window.setTimeout(tick, 2000);
    };
    void tick();
    return () => { stop = true; window.clearTimeout(timer); };
  }, [load]);
  const decide = async (decision: 'approve' | 'approve_all' | 'deny', approvalId: string) => {
    // The click carries the card that was on screen; if the task has moved on to another question, refresh instead of answering the wrong one.
    if (isDecisionStale(live.current?.approval?.id ?? null, approvalId)) { setError(staleDecision()); void load(); return; }
    setBusy(true); setSaid(null);
    try { await decideTask(ref.projectId, ref.taskId, approvalId, decision); setError(''); }
    catch (e) { setSaid({ to: approvalId, words: answerRefused(e) }); }
    finally { setBusy(false); void load(); }
  };
  const cancel = async () => {
    setBusy(true);
    try { setTask(await cancelTask(ref.projectId, ref.taskId)); setError(''); }
    catch { setError(cancelFailed()); }
    finally { setBusy(false); }
  };
  const unreadable = task?.status === 'unreadable';
  const final = !!task && (unreadable || TASK_FINAL.has(task.status));
  const full = task && !unreadable ? (task as CodeTask) : null;
  const output = full?.assistantOutput?.text?.trim() ?? '';
  return (
    <section aria-label={t('projects.task.in', { repo: ref.repository })} aria-busy={!final} className="flex min-w-0 flex-col gap-2 rounded-lg bg-elevated p-3 text-sm">
      <header className="flex min-w-0 flex-wrap items-center justify-between gap-x-3 gap-y-1">
        <span className="min-w-0 truncate font-medium">{t('projects.task.header', { repo: ref.repository })}</span>
        <span role="status" data-status={task?.status ?? 'loading'} className="shrink-0 text-xs text-fg-muted">{task ? (full && waitsForEngine(full) ? engineWords() : taskStatus(task.status)) : t('common.loading')}</span>
      </header>
      {full && waitsForEngine(full) && <p className="text-xs text-fg-muted">{t(neverBegan(full) ? 'projects.code.engine.starts' : 'projects.code.engine.goesOn')}</p>}
      {full && <PipelineStrip task={full} />}
      {full && ownSteps(full).length > 0 && (
        <ol aria-label={t('projects.task.latestSteps')} className="flex flex-col gap-0.5 text-xs text-fg-muted">
          {ownSteps(full).slice(-5).map((s) => <li key={s.id} data-status={s.status} className="min-w-0 truncate">{s.title}</li>)}
        </ol>
      )}
      {full && <PipelineDetails task={full} />}
      {output && <pre aria-label={t('projects.task.output')} className="max-h-64 overflow-auto whitespace-pre-wrap break-words rounded-sm bg-bg p-2 font-mono text-xs">{output.length > 1200 ? `…${output.slice(-1200)}` : output}</pre>}
      {full?.approval && full.status === 'waiting_approval' && <TaskApproval approval={full.approval} empty={neverBegan(full)} busy={busy} onDecide={(d, id) => void decide(d, id)} onOpen={() => goPath('code', ref.projectId, ref.taskId)} />}
      {(full?.error || full?.needsReconcile) && <p role="alert" className="text-xs text-danger">{full.error ? plainError(new Error(full.error), full.needsReconcile ? t('projects.code.needsReconcile') : t('projects.task.stopped')) : t('projects.code.needsReconcile')}</p>}
      {full && final && full.status !== 'cancelled' && !full.error && !full.needsReconcile && neverBegan(full) && <p data-never-began="">{t('projects.code.neverBegan')}</p>}
      {said && <p role="alert" data-answer-refused="" className="text-xs text-danger">{said.words}</p>}
      {error && <p role="alert" className="text-xs text-danger">{error}</p>}
      <div className="flex flex-wrap items-center gap-2">
        {task && !final && <Button size="sm" variant="secondary" disabled={busy} onClick={() => void cancel()}><Ban /> {t('projects.task.cancel')}</Button>}
        {task && final && !unreadable && (task.status !== 'completed' || (full && neverBegan(full))) && <Button size="sm" variant="secondary" disabled={disabled} onClick={onRetry}>{t('projects.task.retry')}</Button>}
        {full?.branch && <span className="min-w-0 break-all text-xs text-fg-muted">{t('projects.pipe.branch')} <code>{full.branch}</code></span>}
      </div>
    </section>
  );
}
