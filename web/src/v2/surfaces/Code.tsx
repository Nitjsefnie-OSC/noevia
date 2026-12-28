import { useContext, useEffect, useMemo, useRef, useState } from 'react';
import { SquarePen } from 'lucide-react';
import { isUnreadableTask, type CodeState, type CodeTask, type UnreadableTask } from '../../shared/code/api';
import type { Project } from '../../shared/types';
import { Button } from '../components/ui/button';
import { ActionCode, hasActionCode } from '../components/ActionCode';
import { Question } from '../components/Question';
import { showEnd, showStart, useSeen, type Seen } from '../components/use-seen';
import {
  AlertDialog, AlertDialogAction, AlertDialogCancel, AlertDialogContent, AlertDialogDescription, AlertDialogFooter, AlertDialogHeader, AlertDialogTitle,
} from '../components/ui/alert-dialog';
import { SessionContext } from '../data/session';
import { shortAge, useWorkspace } from '../data/workspace';
import { setLastProject, useLastProject } from '../data/code-last-project';
import { useCodeForm } from '../data/code-form';
import { useCodeProject, type CodeProject } from '../data/code-project';
import { useCodeTasks } from '../data/code-tasks';
import { patchRows } from '../lib/code-diff';
import { holdsNext, isActiveCode, rowEnd, taskTitle, wayOut, whereWorkLies } from '../lib/code-tab-model';
import { neverBegan, waitsForEngine } from '../lib/task-model';
import { rememberStart, startAgain } from '../data/code-again';
import { CODE_DRAFT } from '../data/code-draft';
import { readDraft, writeDraft } from '../../shared/chat-drafts';
import { actionLines, questionWords } from '../lib/question-model';
import { JustBefore } from '../lib/just-before';
import { useRunFoot } from '../lib/run-foot';
import { goPath, useHashParts } from '../shell/routes';
import { SurfaceLayout } from '../shell/SurfaceLayout';
import { useShell } from '../shell/shell-context';
import { CodeList } from '../shell/CodeList';
import '../i18n/common';
import '../i18n/projects';
import '../i18n/shell';
import { useT } from '../i18n';
import { ActionWords, AnswersMean, ChangedCode, ChangesNote, linesHere, useChanges, type LinesHere } from './CodeAction';
import { CodeBox, PausedNotice } from './CodeBox';
import { FolderChoice } from './CodeChoices';
import { CodeTalk, TaskDetails } from './CodeTalk';
import './code.css';

/** The Code tab: `#/code` is the list on a phone and a new task on a computer (whose list is the menu beside it), `#/code/new` a new task, `#/code/<project>` one in
 *  that project, `#/code/<project>/<task>` a task. An administrator starts, answers and stops; a member reads. */
export function CodeSurface() {
  const t = useT();
  const { isMobile } = useShell();
  const [first = '', taskId = ''] = useHashParts();
  const projectId = first === 'new' ? '' : first;
  const canAct = useContext(SessionContext)?.user.role === 'admin';
  const { projects, loaded, refresh } = useWorkspace();
  const last = useLastProject();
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
  // An address with only a task: the list knows its project.
  const { tasks: listed } = useCodeTasks();
  const known = projectId && !project && !taskId ? listed.find((x) => x.id === projectId) : undefined;
  useEffect(() => { if (known) window.location.replace(`#/code/${encodeURIComponent(known.projectId)}/${encodeURIComponent(known.id)}`); }, [known]);
  const listOnly = isMobile && !first;
  const code = useCodeProject(listOnly ? '' : project?.id ?? '', canAct);
  const [stopping, setStopping] = useState<CodeTask | null>(null);
  const wide = !isMobile;

  if (listOnly) {
    return (
      <SurfaceLayout bare calm title={t('shell.nav.code')}>
        <div className="code-listing" data-code-page="list">
          <div className="code-home"><CodeList surface="code" member={!canAct} />{!canAct && <p className="code-list-note">{t('projects.code.onlyAdminActs')}</p>}</div>
          {canAct && <button type="button" data-code-new="" className="code-new" aria-label={t('projects.code.newTask')} onClick={() => goPath('code', 'new')}><SquarePen strokeWidth={1.75} aria-hidden /></button>}
        </div>
      </SurfaceLayout>
    );
  }
  const home = t(canAct ? 'projects.code.newTask' : 'shell.nav.code');
  if (!project) {
    const waiting = !loaded || !!known || (!!projectId && checked !== projectId);
    return (
      <SurfaceLayout calm title={t('shell.nav.code')}>
        <div className="code-note" role={waiting ? undefined : 'status'}>
          {waiting ? <p>{t('common.loading')}</p> : <>
            <p>{t(projectId ? 'projects.code.nothingHere' : 'projects.code.noProjects')}</p>
            {projectId ? <Button variant="secondary" onClick={() => goPath('code')}>{t('projects.code.toTasks')}</Button> : <Button variant="secondary" onClick={() => goPath('projects', 'new')}>{t('rail.newProject')}</Button>}
          </>}
        </div>
      </SurfaceLayout>
    );
  }
  const found = taskId ? code.state?.tasks.find((x) => x.id === taskId) : undefined;
  const task = found && !isUnreadableTask(found) ? found : undefined;
  const title = !taskId ? home : task ? taskTitle(task) : t('projects.code.task');
  const stop = task && canAct && isActiveCode(task)
    ? <button type="button" className="code-stop" aria-label={t('projects.code.stopThis')} disabled={!!code.busy} onClick={() => setStopping(task)}>{t('projects.code.stop')}</button> : null;
  if (!taskId && canAct && code.state) {
    return (
      <SurfaceLayout bare calm ownHeading title={home}>
        <StartPage key={project.id} project={project} projects={open} code={code} state={code.state} wide={wide} onProject={(id) => { setLastProject(id); goPath('code', 'new'); }} onStarted={(id) => { setLastProject(project.id); goPath('code', project.id, id); }} />
      </SurfaceLayout>
    );
  }
  return (
    <SurfaceLayout bare runs calm ownHeading title={title} actions={stop}>
      <CodePage key={`${project.id}/${taskId}`} head={wide ? <header className="code-title"><h1 dir="auto">{title}</h1>{stop}</header> : null}
        project={project} projects={open} code={code} canAct={canAct} taskId={taskId} found={found} task={task} onProject={(id) => { setLastProject(id); goPath('code', 'new'); }} onStarted={(id) => { setLastProject(project.id); goPath('code', project.id, id); }} />
      <AlertDialog open={!!stopping} onOpenChange={(o) => { if (!o) setStopping(null); }}>
        <AlertDialogContent>
          <AlertDialogHeader>
            <AlertDialogTitle>{t('projects.code.stopTitle')}</AlertDialogTitle>
            <AlertDialogDescription>{t(stopping?.status === 'waiting_approval' ? 'projects.code.stopAsks' : 'projects.code.stopBody')}</AlertDialogDescription>
          </AlertDialogHeader>
          <AlertDialogFooter>
            <AlertDialogCancel>{t(stopping?.status === 'waiting_approval' ? 'projects.code.keepWaiting' : 'projects.code.keepRunning')}</AlertDialogCancel>
            <AlertDialogAction onClick={() => { if (stopping) code.stop(stopping); setStopping(null); }}>{t('projects.code.stopTask')}</AlertDialogAction>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>
    </SurfaceLayout>
  );
}

/** Room for the code beside the talk. */
const BESIDE = 860;
function useBeside(): [React.RefObject<HTMLDivElement | null>, boolean] {
  const { isMobile } = useShell();
  const ref = useRef<HTMLDivElement>(null);
  const [room, setRoom] = useState(true);
  useEffect(() => {
    const el = ref.current;
    if (!el || typeof ResizeObserver === 'undefined') return undefined;
    const ro = new ResizeObserver(([e]) => { if (e) setRoom(e.contentRect.width >= BESIDE); });
    ro.observe(el);
    return () => ro.disconnect();
  }, []);
  return [ref, room && !isMobile];
}

const toEnd = (el: HTMLElement): number => el.scrollHeight - el.scrollTop - el.clientHeight;
const nearEnd = (el: HTMLElement): boolean => toEnd(el) < 8;
/** Keys that move the talk up, and down. */
const movesUp = (e: React.KeyboardEvent): boolean => ['ArrowUp', 'PageUp', 'Home'].includes(e.key) || (e.key === ' ' && e.shiftKey);
const movesDown = (e: React.KeyboardEvent): boolean => ['ArrowDown', 'PageDown', 'End'].includes(e.key) || (e.key === ' ' && !e.shiftKey);
/** The keys are for what the focus stands on: a space presses a button, an arrow moves in a field. */
const ownKeys = (at: EventTarget): boolean => at instanceof Element && !!at.closest('a, button, summary, input, textarea, select, [contenteditable], [role="menu"], [role="listbox"]');
/** Something inside the talk that scrolls by itself still has a way down: the move is for that. */
function innerGoesDown(at: EventTarget, el: HTMLElement): boolean {
  for (let n = at instanceof Element ? at : null; n && n !== el; n = n.parentElement) if (n.scrollHeight - n.clientHeight - n.scrollTop >= 1 && /auto|scroll/.test(getComputedStyle(n).overflowY)) return true;
  return false;
}
/** A finger that only presses is never quite still: less than this, in px, is no move. */
const STILL = 2;
/** So long after his last sign (wheel, finger, key) a move up counts as his. A flick rolls on, but its first step comes at once. */
const HIS_MS = 1000;
/** He is at something in the talk without having moved it: the focus stands on it, or text is marked (by hand, or by a search). */
function readsIn(el: HTMLElement): boolean {
  const at = document.activeElement; const marked = document.getSelection();
  return (!!at && at !== el && el.contains(at)) || (!!marked && !marked.isCollapsed && !!marked.anchorNode && el.contains(marked.anchorNode));
}
function CodePage({ head, project, projects, code, canAct, taskId, found, task, onProject, onStarted }: {
  head: React.ReactNode; project: Project; projects: Project[]; code: CodeProject; canAct: boolean; taskId: string; found?: CodeTask | UnreadableTask; task?: CodeTask; onProject: (id: string) => void; onStarted: (taskId: string) => void;
}) {
  const t = useT();
  const { state, missing, error } = code;
  const [page, beside] = useBeside();
  const approval = task?.status === 'waiting_approval' ? task.approval : null;
  const { read, again } = useChanges(project.id, task, !!task && (!isActiveCode(task) || approval?.action === 'review_change'), canAct);
  const changes = read.state === 'ready' && read.changes.available ? read.changes : null;
  // No step, no word and no change: it never began. Lines that are there say otherwise, and one that he stopped himself may have been thinking.
  const empty = !!task && task.status !== 'cancelled' && neverBegan(task) && !(read.changes?.available && read.changes.files.length > 0);
  const lies = task ? whereWorkLies(task, read.changes) : '';
  const start = useRef<HTMLDivElement>(null);
  const end = useRef<HTMLSpanElement>(null);
  const begin = useRef<HTMLSpanElement>(null);
  const beginMark = <span ref={begin} data-request-start="" aria-hidden="true" className="code-end-mark" />;
  const endMark = <span ref={end} data-action-end="" aria-hidden="true" className="code-end-mark" />;
  const inCode = !!approval && hasActionCode(approval);
  // A finished change: its end is the end of its lines, once they are there.
  const review = approval?.action === 'review_change';
  const lined = review && !!changes;
  const block = approval && inCode ? <div ref={start}>{beginMark}<ActionCode approval={approval} />{endMark}</div> : changes ? <div>{lined && beginMark}<ChangedCode changes={changes} waiting={review} />{lined && endMark}</div> : null;
  const split = beside && !!block;
  const seen = useSeen(approval && (!review || lined) ? approval.id : '', end, split, begin);
  const length = !approval ? 1 : lined ? changes!.files.reduce((n, f) => n + patchRows(f.patch).length, 0) : actionLines(approval);
  const scroller = useRef<HTMLDivElement>(null);
  // A task opens at its end, where the question or the result is, and stays there as more comes or what is there grows (a font, the Markdown, the box below). It follows only
  // while the page stands where it put itself: moved by anything else (a finger, Tab, a screen reader, the page search) he reads, and nothing pulls him down. In doubt it
  // doesn't follow. An action that is longer than the page is met at its start, once: he reads down to its end, and can then allow it.
  const follows = useRef(true);
  const put = useRef<number | null>(null);
  const touched = useRef(-Infinity);
  const met = useRef('');
  // When he last asked to go up, and whether his finger or the mouse is down on the talk (the scroll bar, marking text). A move up by his hand always counts, however small:
  // a page that merely stands a few px from its end is another matter, the browser does that by itself.
  const up = useRef(-Infinity);
  const pushed = useRef(-Infinity); // and when to go down
  const held = useRef(false);
  const finger = useRef(0);
  const was = useRef({ top: 0, gap: 0 }); // where it stood, and how far from its end
  const follow = (el: HTMLElement, on: boolean) => {
    follows.current = on;
    put.current = on ? el.scrollTop : null;
    // While it follows, the browser moves nothing by itself; while he reads, it holds his place when something above him grows.
    el.style.overflowAnchor = on ? 'none' : '';
  };
  // At the very end it is never his move up: when the talk gets shorter or the page taller (a keyboard closes, letters load), the browser moves it there by itself.
  const hisUp = (el: HTMLElement) => put.current !== null && el.scrollTop < put.current - 0.5 && toEnd(el) >= 1 && (held.current || performance.now() - up.current < HIS_MS);
  const place = useRef(() => undefined as void);
  place.current = () => {
    const el = scroller.current;
    if (!el || !task || !follows.current) return;
    if (put.current !== null && (hisUp(el) || (Math.abs(el.scrollTop - put.current) > 1 && !nearEnd(el)))) { follow(el, false); return; }
    if (put.current !== null && readsIn(el)) return;
    const from = start.current && el.contains(start.current) ? start.current.getBoundingClientRect().top - el.getBoundingClientRect().top + el.scrollTop : null;
    if (from === null || el.scrollHeight - from <= el.clientHeight) { el.scrollTop = el.scrollHeight; follow(el, true); return; }
    const id = task.approval?.id ?? '';
    if (met.current === id) return;
    met.current = id;
    el.scrollTop = from - 12;
    follow(el, true);
  };
  // Right before anything is drawn the page looks where it stands: still at the end is still its own place, also when the browser moved it (just-before.ts). Not when he did.
  const look = () => { const el = scroller.current; if (el && follows.current && put.current !== null && nearEnd(el) && !hisUp(el)) put.current = el.scrollTop; };
  useEffect(() => { place.current(); }, [task, read]);
  const foot = useRunFoot(() => place.current()); // the box below grew: the same rule
  useEffect(() => {
    const el = scroller.current;
    if (!el?.firstElementChild || typeof ResizeObserver === 'undefined') return undefined;
    // What he opens or folds himself moves nothing.
    const ro = new ResizeObserver(() => {
      if (!follows.current && !held.current) was.current = { top: el.scrollTop, gap: toEnd(el) };
      if (performance.now() - touched.current < 1000) { if (!nearEnd(el) || hisUp(el)) follow(el, false); } else place.current();
    });
    ro.observe(el); ro.observe(el.firstElementChild);
    return () => ro.disconnect();
  }, []);
  const touch = () => { touched.current = performance.now(); };
  const pullsUp = () => { up.current = performance.now(); pushed.current = -Infinity; };
  // He pushes down. What he did before no longer counts as a move up; and at the end nothing is left to scroll, so no scroll event comes: the push itself takes the following up again.
  const pushesDown = (at: EventTarget) => {
    const el = scroller.current;
    up.current = -Infinity;
    if (!el || innerGoesDown(at, el)) return;
    pushed.current = performance.now();
    if (nearEnd(el)) back(el);
  };
  // Back at the end by his own way: it follows from now on, also when the next line comes at once.
  const back = (el: HTMLElement) => { up.current = -Infinity; touched.current = -Infinity; follow(el, true); };
  useEffect(() => {
    const free = () => { held.current = false; };
    // Letting go of a scroll bar is told by nobody; the next move of the mouse without a button says it.
    const moved = (e: PointerEvent) => { if (!e.buttons) free(); };
    window.addEventListener('pointerup', free); window.addEventListener('pointercancel', free); window.addEventListener('blur', free); window.addEventListener('pointermove', moved);
    return () => { window.removeEventListener('pointerup', free); window.removeEventListener('pointercancel', free); window.removeEventListener('blur', free); window.removeEventListener('pointermove', moved); };
  }, []);
  const scrolled = (e: React.UIEvent<HTMLElement>) => {
    // While he reads, the browser holds his place as the talk grows; at the very end it goes down with it. That is no way back of his: he comes nearer to the end by it.
    const el = e.currentTarget, gap = toEnd(el), sign = held.current || performance.now() - pushed.current < HIS_MS;
    const down = sign || (el.scrollTop > was.current.top && gap < was.current.gap - 0.5);
    was.current = { top: el.scrollTop, gap };
    if (hisUp(el)) follow(el, false);
    // Once he has gone up, only his own way back down to the end takes it up again.
    else if (nearEnd(el) && !follows.current && down) back(el);
    else if (nearEnd(el) && follows.current) follow(el, true);
    // Where the page put itself, with more below it by now: that was not him.
    else if (put.current === null || Math.abs(el.scrollTop - put.current) > 1) follow(el, false);
  };
  return (
    <div ref={page} className="code-page" data-code-page={taskId ? 'task' : 'new'} data-asks={approval ? '' : undefined} data-code-split={split ? '' : undefined} data-code-wide={head ? '' : undefined}>
      <div className="code-side">
        {head}
        <JustBefore look={look} what={[task, read]} />
        <div ref={scroller} tabIndex={-1} className="code-scroll run-scroll" onScroll={scrolled}
          onPointerDownCapture={(e) => { touch(); if (e.pointerType === 'mouse') held.current = true; }}
          onKeyDownCapture={(e) => { touch(); if (movesUp(e)) pullsUp(); else if (movesDown(e) && !ownKeys(e.target)) pushesDown(e.target); }}
          onWheelCapture={(e) => { if (e.ctrlKey) return; if (e.deltaY < 0) pullsUp(); else if (e.deltaY > 0) pushesDown(e.target); }}
          onTouchStartCapture={(e) => { finger.current = e.touches[0]?.clientY ?? 0; }}
          onTouchMoveCapture={(e) => {
            const y = e.touches[0]?.clientY ?? 0, by = y - finger.current;
            if (e.touches.length !== 1 || Math.abs(by) < STILL) return;
            finger.current = y;
            if (by > 0) pullsUp(); else pushesDown(e.target);
          }}>
          <div className="code-column" data-task-id={found?.id} data-status={task?.status}>
            {!state && !missing && <p className="code-quiet">{t('common.loading')}</p>}
            {missing === 'paused' && <PausedNotice />}
            {missing && missing !== 'paused' && (
              <div role="alert" className="code-note"><p>{t(missing === 'gone' ? 'projects.code.notHere' : 'projects.code.listFailed')}</p>
                {missing === 'failed' && <Button variant="secondary" onClick={() => void code.load()}>{t('common.tryAgain')}</Button>}</div>
            )}
            {state && taskId && !found && <div role="status" className="code-note"><p>{t('projects.code.taskGone')}</p><Button variant="secondary" onClick={() => goPath('code', project.id)}>{t(canAct ? 'projects.code.newTask' : 'shell.nav.code')}</Button></div>}
            {found && !task && <p>{t('projects.code.unreadable')}</p>}
            {task && <CodeTalk task={task} empty={empty} unchanged={read.changes?.available === false && read.changes.code === 'no_change'} />}
            {task && canAct && state && <Again projectId={project.id} task={task} state={state} code={code} onStarted={onStarted} />}
            {task && !empty && <ChangesNote read={read} again={again} />}
            {approval && !canAct && <p className="code-about">{questionWords(approval, empty).title}</p>}
            {approval && (inCode ? <ActionWords approval={approval} /> : <div ref={start}>{!lined && beginMark}<ActionWords approval={approval} empty={empty} /></div>)}
            {approval?.asleep && canAct && <p data-asleep="" className="code-quiet">{t('projects.code.asleep')}</p>}
            {approval && !inCode && !lined && endMark}
            {!split && block}
            {lies && <p data-work-lies="" className="code-lies">{lies}</p>}
            {task && <div className="code-foot">{approval && canAct && <AnswersMean approval={approval} />}<TaskDetails task={task} /></div>}
            {state && !taskId && <MemberStart state={state} />}
          </div>
        </div>
        <div ref={foot} className="run-foot"><div className="code-bottom">
          {error && <p role="alert" className="code-problem">{error}</p>}
          {state && canAct && (!taskId || found) && <Bottom project={project} projects={projects} code={code} state={state} task={task} scroller={scroller} seen={seen} length={length} lines={approval?.action === 'review_change' ? linesHere(read, approval.arguments) : 'all'} onReadLines={again} onRead={() => (seen === 'above' ? showStart(begin.current, end.current) : showEnd(end.current, begin.current))} onAnswered={() => { follows.current = true; put.current = null; }} onProject={onProject} onStarted={onStarted} />}
          {state && !canAct && <p className="code-quiet">{t('projects.code.onlyAdminActs')}</p>}
        </div></div>
      </div>
      {split && <aside aria-label={t('projects.code.changes')} tabIndex={0} className="code-paper">{block}</aside>}
    </div>
  );
}

/** The one place he acts in: the message box, or the question that waits, in its place. The question never takes the focus. While he is in the middle of writing it
 *  only says that it is there, and comes when he stops; what he wrote is kept and is back after his answer. */
function Bottom({ project, projects, code, state, task, scroller, seen, length, lines, onReadLines, onRead, onAnswered, onProject, onStarted }: {
  project: Project; projects: Project[]; code: CodeProject; state: CodeState; task?: CodeTask; scroller: React.RefObject<HTMLDivElement | null>;
  /** Whether the end of the action has been in view. */
  seen: Seen;
  /** How many lines he is asked about. */
  length: number;
  /** For a finished change: whether its lines are on the page. Without them there is no Accept (Security, #4628). */
  lines: LinesHere; onReadLines: () => void; onRead: () => void;
  /** He has answered, so he is done reading: the page follows again. */
  onAnswered: () => void; onProject: (id: string) => void; onStarted: (taskId: string) => void;
}) {
  const t = useT();
  const form = useCodeForm(project.id, state, code, onStarted);
  const [writing, setWriting] = useState(false);
  const [choosing, setChoosing] = useState(false);
  const approval = task?.status === 'waiting_approval' ? task.approval : null;
  const asks = approval ? questionWords(approval, !!task && neverBegan(task)) : null;
  const without = asks?.approve && (lines === 'cut' || lines === 'none') ? lines : '';
  const words = asks && without ? { ...asks, whole: false, approve: null, standing: null, detail: t(without === 'cut' ? 'projects.code.q.linesCut' : 'projects.code.q.linesMissing') } : asks;
  const later = !!words && writing && !!form.text.trim();
  const here = useRef<HTMLDivElement>(null);
  // An answer takes its button away: the focus goes to the talk instead of nowhere.
  const asked = approval && !later ? approval.id : '';
  const held = useRef(false);
  useEffect(() => {
    if (held.current && !here.current?.contains(document.activeElement)) scroller.current?.focus({ preventScroll: true });
    held.current = false;
  }, [asked, scroller]);
  const live = liveTask(state);
  const elsewhere = live && live.id !== task?.id;
  const answer = (d: 'approve' | 'approve_all' | 'deny') => () => { if (task && approval) { held.current = !!here.current?.contains(document.activeElement); code.decide(task, d, approval.id); onAnswered(); } };
  return (
    <div ref={here} className="code-act">
      <p role="status" className="sr-only">{words ? `${t('common.approvalNeeded')}: ${words.title} ${words.detail}` : ''}</p>
      {words && approval && !later
        ? <Question id={approval.id} title={words.title} detail={words.detail} warn={!words.whole} busy={!!code.busy}
            unread={(seen !== 'seen' || lines === 'reading') && words.approve ? { label: lines === 'reading' ? '' : seen === 'below' ? t.plural('projects.code.q.goesOn', length) : seen === 'above' ? t('common.beginsAbove') : '', onRead } : undefined}
            decline={{ label: words.decline, onAnswer: answer('deny') }}
            again={without === 'none' ? { label: t('common.tryAgain'), onAnswer: onReadLines } : undefined}
            more={words.standing ? { label: words.standing, onAnswer: answer('approve_all') } : undefined}
            approve={words.approve ? { label: words.approve, onAnswer: answer('approve') } : undefined} />
        : <CodeBox state={state} form={form} busy={code.busy} onWriting={setWriting} onNoFolder={() => setChoosing(true)}
            folder={<FolderChoice state={state} form={form} project={project} projects={projects} onProject={onProject} open={choosing} onOpen={setChoosing} />}
            placeholder={t('projects.code.nextIn', { project: form.repository || project.name })}
            note={later && words ? <p className="code-box-busy">{words.title} <button type="button" onClick={() => setWriting(false)}>{t('projects.code.answerNow')}</button></p>
              : live ? <AtWork live={live} projectId={project.id} here={!elsewhere} /> : undefined} />}
    </div>
  );
}

/** A task that failed, was cut off or never began: once more with the same words, folder and permissions, in one press. A way out to the network is named on the button, for
 *  it reaches its sites without asking. Where only the words are known, they go into the box, under the task's own project, and he chooses the rest. */
function Again({ projectId, task, state, code, onStarted }: { projectId: string; task: CodeTask; state: CodeState; code: CodeProject; onStarted: (id: string) => void }) {
  const t = useT();
  const user = useContext(SessionContext)?.user.id ?? '';
  if (isActiveCode(task) || !(task.status === 'failed' || task.status === 'interrupted' || neverBegan(task))) return null;
  const again = startAgain(user, task, state);
  if (!again) return null;
  if ('words' in again) {
    const toBox = () => { const now = readDraft(CODE_DRAFT).trim(); writeDraft(CODE_DRAFT, now ? `${now}\n\n${again.words}` : again.words); setLastProject(projectId); goPath('code', 'new'); };
    return <div data-again="box"><Button variant="secondary" className="phone:min-h-touch" onClick={toBox}>{t('projects.code.toBox')}</Button></div>;
  }
  const { body } = again;
  const out = body.domains.length > 0 || body.capabilities.includes('network') ? wayOut(body.domains) : '';
  const start = async () => { const id = await code.start(body); if (id) { rememberStart(user, id, body); onStarted(id); } };
  return <div data-again="start"><Button variant="secondary" className="h-auto max-w-full whitespace-normal py-2 text-start phone:min-h-touch" disabled={code.held || !!code.busy} onClick={() => void start()}>{t('common.tryAgain')}{out && ` · ${out}`}</Button></div>;
}

/** The unfinished task to speak of over the box: the one that holds the next, else one that only waits for him. */
const liveTask = (state: CodeState): CodeTask | undefined => {
  const open = state.tasks.filter((x): x is CodeTask => !isUnreadableTask(x) && isActiveCode(x));
  return open.find(holdsNext) ?? open[0];
};

/** A task of this project is at work: which one, and the way to it. */
function AtWork({ live, projectId, here }: { live: CodeTask; projectId: string; here: boolean }) {
  const t = useT();
  return <p className="code-box-busy">{t(live.status === 'waiting_approval' ? 'projects.code.boxWaits' : waitsForEngine(live) ? 'projects.code.engine.box' : 'projects.code.boxWorks')} {here ? holdsNext(live) && t('projects.code.onePerProject') : <button type="button" onClick={() => goPath('code', projectId, live.id)}>{t('projects.code.openTask')}</button>}</p>;
}

/** A new task: one question, under it the folder, the box at the bottom, and nothing else. What the list cannot hold is said over the box: a record nobody can read, and on a
 *  server without the full list this project's finished tasks. */
function StartPage({ project, projects, code, state, wide, onProject, onStarted }: { project: Project; projects: Project[]; code: CodeProject; state: CodeState; wide: boolean; onProject: (id: string) => void; onStarted: (taskId: string) => void }) {
  const t = useT();
  const form = useCodeForm(project.id, state, code, onStarted);
  const [choosing, setChoosing] = useState(false);
  const { unfinishedOnly } = useCodeTasks();
  const live = liveTask(state);
  const rows = unfinishedOnly ? state.tasks.filter((x): x is CodeTask => !isUnreadableTask(x) && !isActiveCode(x)) : [];
  return (
    <div className="code-page" data-code-page="new" data-code-wide={wide ? '' : undefined}>
      <div className="code-side">
        <div tabIndex={-1} className="code-scroll">
          <div className="code-column">
            <div className="code-start">
              <h1>{t('projects.code.start.title')}</h1>
              <FolderChoice big state={state} form={form} project={project} projects={projects} onProject={onProject} open={choosing} onOpen={setChoosing} />
            </div>
            {rows.length > 0 && (
              <section aria-label={t('projects.code.tasksOf', { project: project.name })} className="code-older">
                <h2>{t('projects.code.tasksOf', { project: project.name })}</h2>
                {rows.map((x) => <button key={x.id} type="button" data-task-id={x.id} onClick={() => goPath('code', project.id, x.id)}><span dir="auto">{taskTitle(x)}</span><span>{rowEnd(x.status, shortAge(x.updatedAt))}</span></button>)}
              </section>
            )}
            {state.tasks.filter(isUnreadableTask).map((x) => <p key={x.id} data-task-id={x.id} className="code-quiet">{t('projects.code.unreadable')}</p>)}
          </div>
        </div>
        <div className="code-bottom">
          {code.error && <p role="alert" className="code-problem">{code.error}</p>}
          <div className="code-act">
            <CodeBox state={state} form={form} busy={code.busy} onWriting={() => undefined} onNoFolder={() => setChoosing(true)} placeholder={t('projects.code.whatPlaceholder')}
              note={<>{live && <AtWork live={live} projectId={project.id} here={false} />}
                {form.older && <p className="code-box-old"><button type="button" data-older-draft="" onClick={form.older.take}><span dir="auto">{t('projects.code.olderDraft', { text: form.older.text })}</span></button></p>}</>} />
          </div>
        </div>
      </div>
    </div>
  );
}

/** A member starts nothing: which folders there are, and that no task is there yet. */
function MemberStart({ state }: { state: CodeState }) {
  const t = useT();
  return (
    <>
      {state.repositories.length > 0 && <p className="code-quiet">{t('projects.code.repository')} {state.repositories.map((r) => r.id).join(', ')}</p>}
      {state.tasks.length === 0 && <p data-code-empty="" className="code-quiet">{t('projects.code.noTasksMember')}</p>}
      {state.tasks.filter(isUnreadableTask).map((x) => <p key={x.id} data-task-id={x.id} className="code-quiet">{t('projects.code.unreadable')}</p>)}
    </>
  );
}
