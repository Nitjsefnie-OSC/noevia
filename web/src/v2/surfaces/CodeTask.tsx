import { useEffect, useState } from 'react';
import { Check, ChevronRight, CircleDashed, FileDiff, X } from 'lucide-react';
import { fetchChanges, type CodeChanges, type CodeTask } from '../../shared/code/api';
import { MarkdownPreview } from '../../shared/markdown-preview';
import { Button } from '../components/ui/button';
import { DiffCount, DiffView } from '../components/DiffView';
import { PipelineDetails, PipelineStrip, ReviewVerdict } from '../components/PipelineCards';
import { TaskApproval } from '../components/TaskApproval';
import type { Decision } from '../data/code-project';
import { shortAge } from '../data/workspace';
import { patchRows } from '../lib/code-diff';
import {
  capabilityLine, changesMissing, elapsedText, isActiveCode, isMessageStart, metaLine, networkLines, resultLine, reviewDecision, taskOutcome, taskProblem, taskTitle,
} from '../lib/code-tab-model';
import '../i18n/common';
import '../i18n/projects';
import { useT } from '../i18n';

const STEPS = 6;
const stepIcon = (status: string) => (status === 'failed' ? X : ['done', 'completed'].includes(status) ? Check : CircleDashed);

/** A task as a conversation: his message, what was done as quiet rows, what the assistant said, the question that waits, and what changed.
 *  Everything the task's card used to show is here; what is only looked up now and then is folded under Details. */
export function CodeConversation({ projectId, task, busy, canAct, onDecide }: { projectId: string; task: CodeTask; busy: string; canAct: boolean; onDecide?: (task: CodeTask, d: Decision, approvalId: string) => void }) {
  const t = useT();
  const [allSteps, setAllSteps] = useState(false);
  const active = isActiveCode(task);
  const problem = taskProblem(task);
  const output = task.assistantOutput?.text?.trim();
  const steps = task.steps ?? [];
  const shown = allSteps ? steps : steps.slice(-STEPS);
  const net = !active && task.result?.network ? networkLines(task.result.network) : null;
  return (
    <article className="code-talk" aria-busy={active && !task.approval} data-status={task.status} data-task-id={task.id}>
      <div className="code-said">
        <div className="msg-u" dir="auto">{taskTitle(task)}</div>
        {isMessageStart(task) && <p>{t('projects.code.messageStart')}</p>}
      </div>
      <PipelineStrip task={task} />
      {steps.length > 0 && (
        <div className="code-steps">
          {steps.length > STEPS && <button type="button" aria-expanded={allSteps} onClick={() => setAllSteps(!allSteps)}><ChevronRight aria-hidden /> {allSteps ? t('projects.code.showFewer') : t('projects.code.earlierSteps', { count: steps.length - STEPS })}</button>}
          <ol aria-label={t(active ? 'projects.task.latestSteps' : 'projects.code.steps')}>
            {shown.map((s) => { const Icon = stepIcon(s.status); return <li key={s.id} data-status={s.status}><Icon aria-hidden strokeWidth={1.75} /><span>{s.title}</span></li>; })}
          </ol>
        </div>
      )}
      {task.plan && task.plan.status !== 'skipped' && task.plan.subQuestions.length > 0 && (
        <details className="code-fold"><summary>{t('projects.code.planReported')}</summary>
          <ul className="flex list-disc flex-col gap-0.5 pt-1 pl-4">{task.plan.subQuestions.map((p, i) => <li key={i} className="break-words">{p}</li>)}</ul>
          {task.plan.truncated && <p className="pt-1 text-fg-subtle">{t('projects.code.planShortened')}</p>}
        </details>
      )}
      {output && (
        <section aria-label={t('projects.code.assistantSaid')} className="code-answer" dir="auto">
          <MarkdownPreview text={output} autolink />
          {task.assistantOutput?.truncated && <p className="code-quiet">{t('projects.code.answerShortened')}</p>}
        </section>
      )}
      {task.approval && task.status === 'waiting_approval' && <TaskApproval approval={task.approval} busy={busy.startsWith('decide:')} onDecide={onDecide ? (d, id) => onDecide(task, d, id) : undefined} />}
      {!active && canAct && <Changes projectId={projectId} task={task} />}
      {!active && task.review && <section aria-label={t('projects.pipe.reviewerFound')} className="flex flex-col gap-1"><ReviewVerdict review={task.review} />{reviewDecision(task) && <p className="code-quiet">{reviewDecision(task)}</p>}</section>}
      {problem && <p role="alert" className="text-sm text-danger">{problem}</p>}
      <p className="code-quiet"><span role={task.status === 'waiting_approval' ? 'status' : undefined}>{taskOutcome(task)}</span> · {elapsedText(task)} · {t('projects.code.updated', { when: shortAge(task.updatedAt) })}</p>
      <details className="code-fold" data-code-details="">
        <summary>{t('projects.code.details')}</summary>
        <div className="flex flex-col gap-2 pt-2">
          <p className="break-words">{capabilityLine(task)}</p>
          <PipelineDetails task={task} />
          {!active && task.result && <p>{resultLine(task)}</p>}
          {net && (net.none ? <p>{t('projects.code.netNone')}</p> : net.reached && <p className="break-words">{t('projects.code.netReached', { hosts: net.reached })}</p>)}
          {!active && task.meta && (
            <>
              {metaLine(task.meta) && <p>{metaLine(task.meta)}</p>}
              {task.meta.limitations.length > 0 && <details><summary>{t('projects.code.notReported', { count: task.meta.limitations.length })}</summary><ul className="flex list-disc flex-col gap-0.5 pt-1 pl-4">{task.meta.limitations.map((l) => <li key={l} className="break-words">{l}</li>)}</ul></details>}
            </>
          )}
        </div>
      </details>
      {net && !net.none && net.refused && <p className="break-words text-sm text-danger">{t('projects.code.netRefused', { hosts: net.refused })}</p>}
    </article>
  );
}

/** What a stopped task changed, file by file. A server from before this read answers 404: then nothing is drawn, as before. */
function Changes({ projectId, task }: { projectId: string; task: CodeTask }) {
  const t = useT();
  const [read, setRead] = useState<{ changes: CodeChanges | null; state: 'loading' | 'ready' | 'absent' | 'failed' }>({ changes: null, state: 'loading' });
  const [again, setAgain] = useState(0);
  useEffect(() => {
    let live = true;
    setRead({ changes: null, state: 'loading' });
    fetchChanges(projectId, task.id).then(
      (changes) => { if (live) setRead({ changes, state: 'ready' }); },
      (e) => { if (live) setRead({ changes: null, state: [403, 404, 405].includes((e as { status?: number }).status ?? 0) ? 'absent' : 'failed' }); },
    );
    return () => { live = false; };
  }, [projectId, task.id, task.updatedAt, again]);
  const { changes, state } = read;
  if (state === 'absent' || state === 'loading') return null;
  if (state === 'failed' || !changes) return <p role="alert" className="code-quiet">{t('projects.code.changesFailed')} <Button size="sm" variant="ghost" onClick={() => setAgain(again + 1)}>{t('common.tryAgain')}</Button></p>;
  if (!changes.available) return <p className="code-quiet" data-changes={changes.code}>{changesMissing(changes.code)}</p>;
  return (
    <section aria-label={t('projects.code.changes')} className="code-changes" data-changes="">
      <h2><FileDiff aria-hidden strokeWidth={1.75} />{t.plural('projects.code.changedFiles', changes.files.length)}</h2>
      {changes.files.map((file) => <ChangedFile key={file.path} file={file} open={changes.files.length === 1} />)}
      {changes.truncated && <p className="text-sm text-warning">{t('projects.code.filesCut')}</p>}
    </section>
  );
}

function ChangedFile({ file, open }: { file: { path: string; patch: string; truncated: boolean }; open: boolean }) {
  const t = useT();
  const [shown, setShown] = useState(open);
  const rows = patchRows(file.patch);
  return (
    <details open={shown} onToggle={(e) => setShown(e.currentTarget.open)}>
      <summary><ChevronRight aria-hidden /><span className="code-path">{file.path}</span><DiffCount rows={rows} /></summary>
      {/* A long change is only laid out when it is looked at. */}
      {shown && (rows.length > 0 || file.truncated ? <DiffView label={t('projects.approval.changesTo', { path: file.path })} rows={rows} cut={file.truncated} /> : <p className="code-quiet">{t('projects.code.noLines')}</p>)}
    </details>
  );
}
