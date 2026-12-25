import { useContext, useState } from 'react';
import { ChevronDown, Code2 } from 'lucide-react';
import { cn } from '../lib/utils';
import { Button } from './ui/button';
import { useActiveTasks } from '../data/active-tasks';
import { SessionContext } from '../data/session';
import { useFeature } from '../data/features';
import { goPath } from '../shell/routes';
import { activeRow, activeSummary } from '../lib/code-tab-model';
import '../i18n/common';
import '../i18n/projects';
import { useT } from '../i18n';

/** H5: a line above every page while a coding task runs or waits for you, for an administrator with the server's codeHarness switch on (classic's rule).
 *  It reads the one shared list the rail badge uses (no second request) and opens the task in Code. Nothing is drawn when there is nothing to say. */
export function ActiveTasksBanner() {
  const t = useT();
  const isAdmin = useContext(SessionContext)?.user.role === 'admin';
  const harness = useFeature('codeHarness');
  const { tasks, total, error, refresh } = useActiveTasks();
  const [open, setOpen] = useState(false);
  if (!isAdmin || !harness.on) return null;
  const summary = error ? t('projects.active.unavailable') : activeSummary(tasks);
  if (!summary) return null;
  const hot = error === null && tasks.some((task) => task.status === 'waiting_approval');
  return (
    <aside aria-label={t('projects.active.label')} data-active-tasks="" className="shrink-0 border-b border-border bg-surface text-sm">
      <button type="button" aria-expanded={open} onClick={() => setOpen(!open)} className="flex w-full min-w-0 items-center gap-2 px-4 py-2 text-left hover:bg-hover focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring">
        <Code2 className={cn('size-4 shrink-0', hot ? 'text-warning' : 'text-fg-subtle')} strokeWidth={1.75} aria-hidden />
        <span className="min-w-0 flex-1 truncate">{summary}</span>
        <ChevronDown className={cn('size-4 shrink-0 text-fg-subtle transition-transform duration-instant', open ? 'rotate-180' : undefined)} strokeWidth={1.75} aria-hidden />
      </button>
      {open && (
        <div className="flex flex-col gap-2 border-t border-border px-4 py-2">
          {error && <p role="alert" className="flex flex-wrap items-center gap-2 text-fg-muted">{t('projects.active.readFailed')} <Button size="sm" variant="ghost" onClick={() => void refresh()}>{t('common.tryAgain')}</Button></p>}
          {total > tasks.length && <p className="text-xs text-fg-subtle">{t('projects.active.showing', { shown: tasks.length, total })}</p>}
          <ul className="flex flex-col">
            {tasks.map((task) => (
              <li key={task.id} className="flex min-w-0 flex-wrap items-center gap-x-3 gap-y-1 border-t border-border py-2 first:border-t-0">
                <span className="flex min-w-0 flex-1 flex-col">
                  <span className="min-w-0 truncate"><strong className="font-medium">{task.projectName}</strong> · {activeRow(task)}</span>
                  <span className="min-w-0 truncate text-xs text-fg-subtle">{task.title || t('projects.active.codeTask')}</span>
                </span>
                <Button size="sm" variant="secondary" aria-label={t('projects.active.open', { name: task.projectName })} onClick={() => { setOpen(false); goPath('code', task.projectId, task.id); }}>{t('projects.active.openBtn')}</Button>
              </li>
            ))}
          </ul>
        </div>
      )}
    </aside>
  );
}
