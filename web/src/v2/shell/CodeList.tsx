import { useContext, useMemo, useState } from 'react';
import { Check, ChevronDown, Search } from 'lucide-react';
import type { CodeTaskRow } from '../../shared/code/api';
import { needGroups, refreshCodeTasks, useCodeTasks, type Need } from '../data/code-tasks';
import { ChoiceSheet } from '../components/ChoiceSheet';
import { setLastProject } from '../data/code-last-project';
import { folderOf, foldersHere } from '../data/code-folder';
import { SessionContext } from '../data/session';
import { shortAge } from '../data/workspace';
import { codePaused, isActiveCode, rowEnd } from '../lib/code-tab-model';
import { usePref } from '../lib/persist';
import { engineWords, waitsForEngine } from '../lib/task-model';
import '../i18n/common';
import '../i18n/projects';
import { useT } from '../i18n';
import { goPath, useHashParts, type Surface } from './routes';
import './code-list.css';

const EARLIER = 30;
const HEADING = { waiting: 'projects.code.status.waiting_approval', working: 'projects.code.groupWorking', earlier: 'projects.code.earlier' } as const satisfies Record<Need, string>;

/** Since when, with nothing for this very minute: "Waiting now" would be odd. */
const sinceWords = (at: number): string => (Date.now() - at < 60000 ? '' : shortAge(at));

/** The project's mark: its first letters. */
export const markOf = (name: string): string => { const w = name.trim().split(/\s+/).filter(Boolean); return ((w[0]?.[0] ?? '') + (w.length > 1 ? w[1][0] : w[0]?.[1] ?? '')).toLocaleUpperCase() || '·'; };

/** Code's list, in its menu and as the phone's first page: the tasks of all projects, what waits for him first. A row says what it is, which project it is listed under, how it
 *  stands and since when. Working has no time: the server doesn't say when a task began (asked for: hub lanes/ui/code-start-shapes.md, 0b). */
export function CodeList({ surface, onNavigate, member = false }: { surface: Surface | null; onNavigate?: () => void; /** The page of somebody who reads only: an empty list says who starts a task. */ member?: boolean }) {
  const t = useT();
  const { tasks, total, unfinishedOnly, loaded, failed, paused } = useCodeTasks();
  const [projectId = '', taskId = ''] = useHashParts();
  const [all, setAll] = useState(false);
  const [words, setWords] = useState('');
  const [only, setOnly] = usePref('codeOnly', '');
  const [picking, setPicking] = useState(false);
  const names = useMemo(() => [...new Map(tasks.map((x) => [x.projectId, x.projectName])).entries()].sort((a, b) => a[1].localeCompare(b[1])), [tasks]);
  const chosen = names.some(([id]) => id === only) ? only : '';
  const user = useContext(SessionContext)?.user.id ?? '';
  const here = useMemo(() => foldersHere(user), [tasks, user]); // eslint-disable-line react-hooks/exhaustive-deps -- read again with every new list
  /** Where the work is, then what it is listed under. Without a known folder only the project. */
  const place = (x: CodeTaskRow): string => [folderOf(x, here), x.projectName].filter(Boolean).join(' · ');
  const find = words.normalize('NFC').trim().toLocaleLowerCase();
  const seen = tasks.filter((x) => (!chosen || x.projectId === chosen) && (!find || `${x.title} ${place(x)}`.normalize('NFC').toLocaleLowerCase().includes(find)));
  const isOpen = (x: CodeTaskRow) => surface === 'code' && x.projectId === projectId && x.id === taskId;
  const stands = (x: CodeTaskRow): string => (x.status === 'waiting_approval' ? [t('projects.code.row.waiting'), sinceWords(x.updatedAt)].filter(Boolean).join(' ') : waitsForEngine(x) ? engineWords() : isActiveCode(x) ? t('projects.code.working') : [rowEnd(x.status, ''), shortAge(x.updatedAt)].filter(Boolean).join(' · '));
  // New follows the project the list is narrowed to.
  const pick = (id: string) => { setOnly(id); if (id) setLastProject(id); setPicking(false); };
  const elsewhere = chosen ? tasks.filter((x) => x.projectId !== chosen && x.status === 'waiting_approval').length : 0;
  return (
    <>
      {tasks.length > 0 && (
        <div className="code-find">
          <label><Search aria-hidden strokeWidth={1.75} /><input type="search" value={words} onChange={(e) => setWords(e.target.value)} placeholder={t('projects.code.search')} aria-label={t('projects.code.search')} /></label>
          {names.length > 1 && (
            <ChoiceSheet title={t('projects.code.whichProjects')} open={picking} onOpen={setPicking} align="end"
              trigger={<button type="button" data-code-only="" className="code-only"><span dir="auto">{names.find(([id]) => id === chosen)?.[1] ?? t('projects.code.allProjects')}</span><ChevronDown aria-hidden strokeWidth={1.75} /></button>}>
              <div role="group" aria-label={t('projects.code.whichProjects')} className="choice-group">
                {[['', t('projects.code.allProjects')], ...names].map(([id, name]) => <button key={id} type="button" data-only={id} aria-pressed={id === chosen} onClick={() => pick(id)}><span dir="auto">{name}</span>{id === chosen && <Check aria-hidden strokeWidth={1.75} />}</button>)}
              </div>
            </ChoiceSheet>
          )}
        </div>
      )}
      {!loaded && <p className="code-list-note">{t('common.loading')}</p>}
      {failed && <p role="alert" className="code-list-note">{t(tasks.length > 0 ? 'projects.code.readFailed' : 'projects.code.listFailed')} <button type="button" onClick={() => void refreshCodeTasks()}>{t('common.tryAgain')}</button></p>}
      {paused && <p role="status" className="code-list-note">{codePaused()}</p>}
      {loaded && !failed && !paused && tasks.length === 0 && <p className="code-list-note">{t(unfinishedOnly ? 'projects.code.listNoneOpen' : member ? 'projects.code.noTasksMember' : 'projects.code.listEmpty')}</p>}
      {tasks.length > 0 && seen.length === 0 && <p role="status" className="code-list-note">{t('projects.code.noMatch')}</p>}
      {elsewhere > 0 && <p role="status" className="code-list-note" data-waits-elsewhere="">{t.plural('projects.code.waitsElsewhere', elsewhere)} <button type="button" onClick={() => pick('')}>{t('projects.code.allProjects')}</button></p>}
      {needGroups(seen).map(({ need, tasks: rows }) => {
        const cut = need === 'earlier' && !all && !find && rows.length > EARLIER;
        return (
          <section key={need} data-need={need} aria-label={t(HEADING[need])} className="flex flex-col">
            <div className="side-label"><span>{t(HEADING[need])}</span></div>
            {rows.filter((x, i) => !cut || i < EARLIER || isOpen(x)).map((x) => (
              <button key={x.id} type="button" className="code-row" data-task-id={x.id} aria-current={isOpen(x) ? 'page' : undefined} onClick={() => { goPath('code', x.projectId, x.id); onNavigate?.(); }}>
                <span className="code-mark-of" aria-hidden="true">{markOf(x.projectName)}</span>
                <span className="code-row-words"><span dir="auto">{x.title || t('projects.active.codeTask')}</span><span dir="auto">{place(x)}</span></span>
                <span className="code-row-end" data-stands={need}>{stands(x)}</span>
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
