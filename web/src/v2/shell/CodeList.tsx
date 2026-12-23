import { useState } from 'react';
import { Folder } from 'lucide-react';
import type { CodeTask } from '../../shared/code/api';
import { groupTasks, refreshCodeTasks, useCodeTasks } from '../data/code-tasks';
import { shortAge } from '../data/workspace';
import { codePaused, rowTone, statusWord } from '../lib/code-tab-model';
import '../i18n/common';
import '../i18n/projects';
import { useT } from '../i18n';
import { goPath, useHashParts, type Surface } from './routes';
import './code-list.css';

/** One task as a row: what it is, how it stands, when that was. The same in the tab's menu and on the page. */
export function TaskRow({ id, title, status, words, updatedAt, current, onOpen }: {
  id: string; title: string; status: CodeTask['status']; words?: string; updatedAt: number; current?: boolean; onOpen: () => void;
}) {
  return (
    <button type="button" className="code-row" data-task-id={id} data-tone={rowTone(status)} aria-current={current ? 'page' : undefined} onClick={onOpen}>
      <span className="code-row-title" dir="auto">{title}</span>
      <span className="code-row-state"><i aria-hidden="true" /><span>{words ?? statusWord(status)}</span><span aria-hidden="true">·</span><time>{shortAge(updatedAt)}</time></span>
    </button>
  );
}

const SHOWN = 5;

/** Code's menu: the tasks of all projects, under their project, newest first. */
export function CodeList({ surface, onNavigate }: { surface: Surface | null; onNavigate?: () => void }) {
  const t = useT();
  const { tasks, total, unfinishedOnly, loaded, failed, paused } = useCodeTasks();
  const [projectId = '', taskId = ''] = useHashParts();
  const [whole, setWhole] = useState<readonly string[]>([]);
  const here = surface === 'code';
  return (
    <>
      {!loaded && <p className="code-list-note">{t('common.loading')}</p>}
      {failed && <p role="alert" className="code-list-note">{t(tasks.length > 0 ? 'projects.code.readFailed' : 'projects.code.listFailed')} <button type="button" onClick={() => void refreshCodeTasks()}>{t('common.tryAgain')}</button></p>}
      {paused && <p role="status" className="code-list-note">{codePaused()}</p>}
      {loaded && !failed && !paused && tasks.length === 0 && <p className="code-list-note">{t(unfinishedOnly ? 'projects.code.listNoneOpen' : 'projects.code.listEmpty')}</p>}
      {groupTasks(tasks).map((group) => {
        const all = whole.includes(group.id);
        // The open task is never behind the button.
        const rows = group.tasks.filter((x, i) => all || i < SHOWN || (here && x.id === taskId));
        return (
          <section key={group.id} aria-label={group.name} className="flex flex-col">
            <div className="side-label">
              <button type="button" className="row side-link code-group" aria-current={here && !taskId && projectId === group.id ? 'page' : undefined} onClick={() => { goPath('code', group.id); onNavigate?.(); }}><Folder aria-hidden strokeWidth={1.6} /><span>{group.name}</span></button>
            </div>
            {rows.map((x) => (
              <TaskRow key={x.id} id={x.id} title={x.title || t('projects.active.codeTask')} status={x.status} updatedAt={x.updatedAt} current={here && x.id === taskId}
                onOpen={() => { goPath('code', x.projectId, x.id); onNavigate?.(); }} />
            ))}
            {group.tasks.length > SHOWN && (
              <button type="button" className="recent" aria-expanded={all} onClick={() => setWhole(all ? whole.filter((x) => x !== group.id) : [...whole, group.id])}>
                <span className="ell">{all ? t('projects.code.showFewer') : t('projects.code.showAllTasks', { count: group.tasks.length })}</span>
              </button>
            )}
          </section>
        );
      })}
      {total > tasks.length && <p className="code-list-note">{t('projects.code.listShowing', { shown: tasks.length, total })}</p>}
      {unfinishedOnly && tasks.length > 0 && <p className="code-list-note">{t('projects.code.listUnfinishedOnly')}</p>}
    </>
  );
}

