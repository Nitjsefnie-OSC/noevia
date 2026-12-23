import { useContext, useEffect, useMemo, useRef, useState } from 'react';
import { RefreshCw } from 'lucide-react';
import { isUnreadableTask, type CodeTask, type UnreadableTask } from '../../shared/code/api';
import type { Project } from '../../shared/types';
import { Button } from '../components/ui/button';
import {
  AlertDialog, AlertDialogAction, AlertDialogCancel, AlertDialogContent, AlertDialogDescription, AlertDialogFooter, AlertDialogHeader, AlertDialogTitle,
} from '../components/ui/alert-dialog';
import { SessionContext } from '../data/session';
import { useWorkspace } from '../data/workspace';
import { useCodeProject, type CodeProject } from '../data/code-project';
import { isActiveCode, taskBadge, taskTitle } from '../lib/code-tab-model';
import { usePref } from '../lib/persist';
import { goPath, useHashParts } from '../shell/routes';
import { SurfaceLayout } from '../shell/SurfaceLayout';
import { CodeFeatureRows } from '../shell/FeatureRows';
import { TaskRow } from '../shell/CodeList';
import '../i18n/common';
import '../i18n/projects';
import '../i18n/shell';
import { useT } from '../i18n';
import { CodeBox, PausedNotice } from './CodeBox';
import { CodeConversation } from './CodeTask';
import './code.css';

/** The Code tab: `#/code` is a new task, `#/code/<project>` one in that project (with the tasks it has), `#/code/<project>/<task>` a task as a conversation.
 *  The list over all projects is the tab's menu (shell/CodeList.tsx). An administrator starts, answers and stops; a member reads. */
export function CodeSurface() {
  const t = useT();
  const [projectId = '', taskId = ''] = useHashParts();
  const canAct = useContext(SessionContext)?.user.role === 'admin';
  const { projects, loaded, refresh } = useWorkspace();
  const [last, setLast] = usePref('codeProject', '');
  const open = useMemo(() => projects.filter((p) => !p.archived || p.id === projectId), [projects, projectId]);
  const project = projectId ? open.find((p) => p.id === projectId) : open.find((p) => p.id === last) ?? open[0];
  // A link to a project made elsewhere a moment ago: the list is read once more before it counts as gone.
  const asked = useRef('');
  const [checked, setChecked] = useState('');
  useEffect(() => {
    if (!loaded || !projectId || project || asked.current === projectId) return;
    asked.current = projectId;
    void refresh().catch(() => undefined).finally(() => setChecked(projectId));
  }, [loaded, projectId, project, refresh]);
  const code = useCodeProject(project?.id ?? '', canAct);
  const choose = (id: string) => { setLast(id); goPath('code', id); };

  if (!project) {
    const waiting = !loaded || (!!projectId && checked !== projectId);
    return (
      <SurfaceLayout title={t('shell.nav.code')}>
        <div className="code-note" role={waiting ? undefined : 'status'}>
          {waiting ? <p>{t('common.loading')}</p> : <>
            <p>{t(projectId ? 'projects.code.projectGone' : 'projects.code.noProjects')}</p>
            {projectId ? <Button variant="secondary" onClick={() => goPath('code')}>{t(canAct ? 'projects.code.newTask' : 'shell.nav.code')}</Button>
              : <Button variant="secondary" onClick={() => goPath('projects', 'new')}>{t('rail.newProject')}</Button>}
          </>}
        </div>
      </SurfaceLayout>
    );
  }
  const task = taskId ? code.state?.tasks.find((x) => x.id === taskId) : undefined;
  const home = t(canAct ? 'projects.code.newTask' : 'shell.nav.code');
  const title = !taskId ? home : task && !isUnreadableTask(task) ? taskTitle(task) : t('projects.code.task');
  return (
    <SurfaceLayout bare headWidth="page" title={title}
      actions={task && !isUnreadableTask(task) ? <span className="code-where"><span>{project.name}</span><span role="status">{taskBadge(task)}</span></span> : undefined}>
      <CodePage key={`${project.id}/${taskId}`} project={project} projects={open} code={code} canAct={canAct} taskId={taskId} task={task} onProject={choose} />
    </SurfaceLayout>
  );
}

function CodePage({ project, projects, code, canAct, taskId, task, onProject }: {
  project: Project; projects: Project[]; code: CodeProject; canAct: boolean; taskId: string; task?: CodeTask | UnreadableTask; onProject: (id: string) => void;
}) {
  const t = useT();
  const [stopping, setStopping] = useState<CodeTask | null>(null);
  const { state, missing, error } = code;
  const scroller = useRef<HTMLDivElement>(null);
  // A task opens at its end, where the question or the result is. Later news does not move someone who is reading.
  const drawn = !!task;
  useEffect(() => { const el = scroller.current; if (el && drawn) el.scrollTop = el.scrollHeight; }, [drawn]);
  const readable = task && !isUnreadableTask(task) ? task : undefined;
  return (
    <>
      <div ref={scroller} className="code-scroll">
        <div className="code-column" data-code-page={taskId ? 'task' : 'new'}>
          {!state && !missing && <p className="code-note">{t('common.loading')}</p>}
          {missing === 'paused' && <PausedNotice />}
          {missing && missing !== 'paused' && (
            <div role="alert" className="code-note"><p>{t(missing === 'gone' ? 'projects.code.notHere' : 'projects.code.listFailed')}</p>
              {missing === 'failed' && <Button variant="secondary" onClick={() => void code.load()}>{t('common.tryAgain')}</Button>}</div>
          )}
          {state && taskId && !task && <div role="status" className="code-note"><p>{t('projects.code.taskGone')}</p><Button variant="secondary" onClick={() => goPath('code', project.id)}>{t(canAct ? 'projects.code.newTask' : 'shell.nav.code')}</Button></div>}
          {task && isUnreadableTask(task) && <p data-task-id={task.id} className="code-note">{t('projects.code.unreadable')}</p>}
          {readable && <CodeConversation projectId={project.id} task={readable} busy={code.busy} canAct={canAct} onDecide={canAct ? code.decide : undefined} />}
          {state && !taskId && <NewTask project={project} code={code} canAct={canAct} />}
        </div>
      </div>
      {error && <p role="alert" className="code-error">{error}</p>}
      {state && canAct && (!taskId || task)
        ? <CodeBox project={project} projects={projects} code={code} state={state} task={readable} onProject={onProject} onStop={setStopping} />
        : state && !canAct && <p className="code-reads">{t('projects.code.onlyAdminActs')}</p>}
      <AlertDialog open={!!stopping} onOpenChange={(o) => { if (!o) setStopping(null); }}>
        <AlertDialogContent>
          <AlertDialogHeader>
            <AlertDialogTitle>{t('projects.code.stopTitle')}</AlertDialogTitle>
            <AlertDialogDescription>{t('projects.code.stopBody')}</AlertDialogDescription>
          </AlertDialogHeader>
          <AlertDialogFooter>
            <AlertDialogCancel>{t('projects.code.keepRunning')}</AlertDialogCancel>
            <AlertDialogAction onClick={() => { if (stopping) code.stop(stopping); setStopping(null); }}>{t('projects.code.stopTask')}</AlertDialogAction>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>
    </>
  );
}

/** Before a task (for a member: Code itself): what Code is, and the tasks this project has. */
function NewTask({ project, code, canAct }: { project: Project; code: CodeProject; canAct: boolean }) {
  const t = useT();
  const tasks = code.state?.tasks ?? [];
  const waiting = tasks.filter((x) => x.status === 'waiting_approval').length;
  const active = tasks.filter(isActiveCode).length;
  const look = tasks.some((x) => x.status === 'failed' || x.status === 'interrupted');
  return (
    <>
      <div className="code-intro">
        <h1>{t(canAct ? 'projects.code.newTask' : 'shell.nav.code')}</h1>
        {canAct ? <p>{t('projects.code.intro')}</p>
          : (code.state?.repositories.length ?? 0) > 0 && <p><span>{t('projects.code.repository')}</span> {code.state?.repositories.map((r) => r.id).join(', ')}</p>}
      </div>
      <section aria-label={t('projects.code.tasksAria')} className="code-tasks">
        <div className="code-tasks-head">
          <div><h2>{t('projects.code.tasksOf', { project: project.name })}</h2>
            <p role="status">{waiting > 0 ? t.plural('projects.code.countWaiting', waiting) : active > 0 ? t.plural('projects.code.countActive', active) : t.plural('projects.code.countSaved', tasks.length)}{look ? ` · ${t('projects.code.needLook')}` : ''}</p></div>
          <Button size="sm" variant="ghost" className="phone:min-h-touch" disabled={!!code.busy} onClick={() => void code.load()}><RefreshCw /> {t('projects.code.refresh')}</Button>
        </div>
        {tasks.length === 0 && <p data-code-empty="" className="code-empty">{t(canAct ? 'projects.code.noTasks' : 'projects.code.noTasksMember')}</p>}
        {tasks.map((x) => (isUnreadableTask(x)
          ? <p key={x.id} data-task-id={x.id} className="code-empty">{t('projects.code.unreadable')}</p>
          : <TaskRow key={x.id} id={x.id} title={taskTitle(x)} status={x.status} words={taskBadge(x)} updatedAt={x.updatedAt} onOpen={() => goPath('code', project.id, x.id)} />))}
      </section>
      {canAct && <CodeFeatureRows />}
    </>
  );
}
