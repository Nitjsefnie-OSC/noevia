import { useState } from 'react';
import type { CodeTaskRow } from '../../shared/code/api';
import { needGroups, refreshCodeTasks, useCodeTasks, type Need } from '../data/code-tasks';
import { codePaused, rowEnd } from '../lib/code-tab-model';
import '../i18n/common';
import '../i18n/projects';
import { useT } from '../i18n';
import { goPath, useHashParts, type Surface } from './routes';
import './code-list.css';

const EARLIER = 30;
const HEADING = { waiting: 'projects.code.status.waiting_approval', working: 'projects.code.groupWorking', earlier: 'projects.code.earlier' } as const satisfies Record<Need, string>;

/** Code's list, in its menu and as the phone's first page: the tasks of all projects by what they need from him, the project as quiet text at the end. */
export function CodeList({ surface, onNavigate }: { surface: Surface | null; onNavigate?: () => void }) {
  const t = useT();
  const { tasks, total, unfinishedOnly, loaded, failed, paused } = useCodeTasks();
  const [projectId = '', taskId = ''] = useHashParts();
  const [all, setAll] = useState(false);
  const isOpen = (x: CodeTaskRow) => surface === 'code' && x.projectId === projectId && x.id === taskId;
  return (
    <>
      {!loaded && <p className="code-list-note">{t('common.loading')}</p>}
      {failed && <p role="alert" className="code-list-note">{t(tasks.length > 0 ? 'projects.code.readFailed' : 'projects.code.listFailed')} <button type="button" onClick={() => void refreshCodeTasks()}>{t('common.tryAgain')}</button></p>}
      {paused && <p role="status" className="code-list-note">{codePaused()}</p>}
      {loaded && !failed && !paused && tasks.length === 0 && <p className="code-list-note">{t(unfinishedOnly ? 'projects.code.listNoneOpen' : 'projects.code.listEmpty')}</p>}
      {needGroups(tasks).map(({ need, tasks: rows }) => {
        const cut = need === 'earlier' && !all && rows.length > EARLIER;
        return (
          <section key={need} data-need={need} aria-label={t(HEADING[need])} className="flex flex-col">
            <div className="side-label"><span>{t(HEADING[need])}</span></div>
            {rows.filter((x, i) => !cut || i < EARLIER || isOpen(x)).map((x) => (
              <button key={x.id} type="button" className="recent" data-task-id={x.id} aria-current={isOpen(x) ? 'page' : undefined} onClick={() => { goPath('code', x.projectId, x.id); onNavigate?.(); }}>
                <span className="ell" dir="auto">{x.title || t('projects.active.codeTask')}</span>
                <span className="end code-end">{rowEnd(x.status, x.projectName)}</span>
              </button>
            ))}
            {cut && <button type="button" className="recent" onClick={() => setAll(true)}><span className="ell code-end">{t('projects.code.showAllTasks', { count: rows.length })}</span></button>}
          </section>
        );
      })}
      {total > tasks.length && <p className="code-list-note">{t('projects.code.listShowing', { shown: tasks.length, total })}</p>}
      {unfinishedOnly && tasks.length > 0 && <p className="code-list-note">{t('projects.code.listUnfinishedOnly')}</p>}
    </>
  );
}
