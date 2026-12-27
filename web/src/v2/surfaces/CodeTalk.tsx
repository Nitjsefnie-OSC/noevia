import { useContext, useState } from 'react';
import { Folder } from 'lucide-react';
import type { CodeTask } from '../../shared/code/api';
import { MarkdownPreview } from '../../shared/markdown-preview';
import { PipelineDetails, PipelineStrip, ReviewVerdict } from '../components/PipelineCards';
import { folderOf, foldersHere } from '../data/code-folder';
import { SessionContext } from '../data/session';
import { capabilityLine, elapsedText, isActiveCode, isMessageStart, metaLine, networkLines, resultLine, reviewDecision, taskOutcome, taskProblem } from '../lib/code-tab-model';
import { ownSteps, waitsForEngine } from '../lib/task-model';
import '../i18n/common';
import '../i18n/projects';
import { useT } from '../i18n';
import { formatAgo } from '../i18n/format';

const STEPS = 6;

const refusedSites = (task: CodeTask): string => (!isActiveCode(task) && task.result?.network ? networkLines(task.result.network)?.refused ?? '' : '');

/** A task as talk: his message, what the assistant said, what it did as quiet lines, and what went wrong. */
export function CodeTalk({ task, empty, unchanged = false }: { task: CodeTask; /** It did nothing at all. */ empty: boolean; /** The server says that it changed nothing. */ unchanged?: boolean }) {
  const t = useT();
  const [allSteps, setAllSteps] = useState(false);
  const active = isActiveCode(task);
  const problem = taskProblem(task);
  const output = task.assistantOutput?.text?.trim();
  const steps = ownSteps(task);
  const net = refusedSites(task);
  const user = useContext(SessionContext)?.user.id ?? '';
  const folder = folderOf(task, foldersHere(user));
  return (
    <>
      {folder && <p data-code-folder="" className="code-quiet code-in"><Folder aria-hidden strokeWidth={1.6} /><span dir="auto">{t('projects.code.worksIn', { folder })}</span></p>}
      {task.task?.trim() && <div className="code-said"><div dir="auto">{task.task}</div>{isMessageStart(task) && <p>{t('projects.code.messageStart')}</p>}</div>}
      <PipelineStrip task={task} />
      {output && (
        <section aria-label={t('projects.code.assistantSaid')} className="code-answer" dir="auto">
          <MarkdownPreview text={output} autolink />
          {task.assistantOutput?.truncated && <p className="code-quiet">{t('projects.code.answerShortened')}</p>}
        </section>
      )}
      {(steps.length > 0 || active) && (
        <div className="code-did">
          {steps.length > STEPS && <button type="button" aria-expanded={allSteps} onClick={() => setAllSteps(!allSteps)}>{allSteps ? t('projects.code.showFewer') : t('projects.code.earlierSteps', { count: steps.length - STEPS })}</button>}
          {steps.length > 0 && <ol aria-label={t(active ? 'projects.task.latestSteps' : 'projects.code.steps')}>{(allSteps ? steps : steps.slice(-STEPS)).map((s) => <li key={s.id} data-status={s.status}>{s.title}{s.status === 'failed' ? ` · ${t('projects.code.rowFailed')}` : ''}</li>)}</ol>}
        </div>
      )}
      {waitsForEngine(task) && <p role="status" data-waits-engine="">{t(empty ? 'projects.code.engine.starts' : 'projects.code.engine.goesOn')}</p>}
      {problem && <p role="alert" className="code-problem">{problem}</p>}
      {net && <p className="code-problem">{t('projects.code.netRefused', { hosts: net })}</p>}
      {!active && !problem && empty && <p data-never-began="">{t('projects.code.neverBegan')}</p>}
      {!active && task.review && !empty && <section aria-label={t('projects.pipe.reviewerFound')} className="code-about"><ReviewVerdict review={task.review} />{reviewDecision(task, unchanged) && <p>{reviewDecision(task, unchanged)}</p>}</section>}
    </>
  );
}

/** How it stands, and behind that what is only looked up now and then. */
export function TaskDetails({ task }: { task: CodeTask }) {
  const t = useT();
  const active = isActiveCode(task);
  const net = !active && task.result?.network ? networkLines(task.result.network) : null;
  return (
    <details className="code-fold" data-code-details="">
      <summary>{task.approval ? t('common.details') : `${taskOutcome(task)} · ${elapsedText(task)}`}</summary>
      <div>
        {task.approval && <p>{taskOutcome(task)} · {elapsedText(task)}</p>}
        <p>{Date.now() - task.updatedAt < 60000 ? t('projects.code.updatedNow') : t('projects.code.updated', { when: formatAgo(task.updatedAt) })}</p>
        <p>{capabilityLine(task)}</p>
        {task.plan && task.plan.status !== 'skipped' && task.plan.subQuestions.length > 0 && (
          <div><p>{t('projects.code.planReported')}</p>
            <ul>{task.plan.subQuestions.map((p, i) => <li key={i}>{p}</li>)}</ul>
            {task.plan.truncated && <p>{t('projects.code.planShortened')}</p>}</div>
        )}
        <PipelineDetails task={task} />
        {!active && task.result && <p>{resultLine(task)}</p>}
        {net && (net.none ? <p>{t('projects.code.netNone')}</p> : net.reached && <p>{t('projects.code.netReached', { hosts: net.reached })}</p>)}
        {!active && task.meta && (
          <>
            {metaLine(task.meta) && <p>{metaLine(task.meta)}</p>}
            {task.meta.limitations.length > 0 && <div><p>{t('projects.code.notReported', { count: task.meta.limitations.length })}</p><ul>{task.meta.limitations.map((l) => <li key={l}>{l}</li>)}</ul></div>}
          </>
        )}
      </div>
    </details>
  );
}
