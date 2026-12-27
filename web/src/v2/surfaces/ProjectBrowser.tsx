import { useCallback, useEffect, useRef, useState } from 'react';
import { Ban } from 'lucide-react';
import { cancelBrowserTask, decideBrowserTask, fetchBrowser, isUnreadableBrowserTask, startBrowserTask, type BrowserApproval, type BrowserState, type BrowserTask } from '../../shared/browser-api';
import { isDecisionStale } from '../../shared/code/decision-guard';
import type { Project } from '../../shared/types';
import { Badge } from '../components/ui/badge';
import { ApprovalCard, ApproveButton, DenyButton, WholeText } from '../components/ApprovalCard';
import { Button } from '../components/ui/button';
import { Card, CardHeader, CardTitle } from '../components/ui/card';
import { Input } from '../components/ui/input';
import {
  AlertDialog, AlertDialogAction, AlertDialogCancel, AlertDialogContent, AlertDialogDescription, AlertDialogFooter, AlertDialogHeader, AlertDialogTitle,
} from '../components/ui/alert-dialog';
import { useActivePoll } from '../lib/poll';
import { plainError } from '../lib/errors';
import {
  cancelFailed, decisionFailed, readFailed, staleDecision, browserStatus, unreadable, actionWords, egressOf, isActiveTask, parseDomains, startFailure, taskProblem, taskTitle,
} from '../lib/browser-model';
import '../i18n/common';
import '../i18n/projects';
import { useT } from '../i18n';

/** The gate, drawn from the same card data classic draws: where it happens, the element as it is, the text that would be typed (the server masks it),
 *  the page's picture. Only Allow once and Decline: every action is asked again, so there is no standing answer. */
function BrowserApprovalCard({ approval, busy, onDecide }: { approval: BrowserApproval; busy: boolean; onDecide: (d: 'approve' | 'deny', approvalId: string) => void }) {
  const t = useT();
  const id = approval.id; // bound to the card on screen, so a click answers this card and no later one
  return (
    <ApprovalCard role="group" asks={id} aria-label={t('projects.browser.asking')} title={<>{actionWords(approval.action)}{approval.origin ? ` — ${approval.origin}` : ''}</>}
      note={t('projects.browser.askedAgain')}
      actions={<>
        <ApproveButton disabled={busy} onClick={() => onDecide('approve', id)}>{t('projects.approval.allowOnce')}</ApproveButton>
        <DenyButton disabled={busy} onClick={() => onDecide('deny', id)}>{t('projects.approval.decline')}</DenyButton>
      </>}>
      {approval.reason && <p className="break-words text-fg-muted">{plainError(new Error(approval.reason), t('projects.browser.wantsNext'))}</p>}
      {approval.element && !approval.element.text && <><span className="text-xs text-fg-muted">{t('projects.browser.actOn')}</span><WholeText label={t('projects.browser.actOn')} text={Object.values(approval.element).filter(Boolean).join(' · ') || '?'} /></>}
      {approval.element?.text && <><span className="text-xs text-fg-muted">{t('projects.browser.actOn')}</span><WholeText label={t('projects.browser.actOn')} text={approval.element.text} /></>}
      {approval.typed !== null && approval.typed !== undefined && <><span className="text-xs text-fg-muted">{t('projects.browser.typed')}</span><WholeText label={t('projects.browser.typed')} text={approval.typed} /></>}
      {approval.url && <><span className="text-xs text-fg-muted">{t('projects.browser.goTo')}</span><WholeText label={t('projects.browser.goTo')} text={approval.url} /></>}
      {approval.file && <p className="break-all text-xs text-fg-muted">{t('projects.browser.file', { file: approval.file })}</p>}
      {approval.screenshotOmitted
        ? <p className="text-xs text-fg-muted">{t('projects.browser.noPicture')}</p>
        : approval.screenshot && <img alt={t('projects.browser.pageAlt')} src={`data:image/png;base64,${approval.screenshot}`} className="max-h-64 w-full rounded-sm object-contain object-top bg-field" />}
    </ApprovalCard>
  );
}

/** D10: browser tasks for one project. Shown only for an administrator with the server's browserExecutor switch on (ProjectTabs asks `useProjectGate`).
 *  A task opens one isolated browser limited to the domains typed here; anything it sends, submits or leaves the site for stops for an answer. */
export function BrowserTab({ project, initial }: { project: Project; initial: BrowserState }) {
  const t = useT();
  const [state, setState] = useState<BrowserState>(initial);
  const [readError, setReadError] = useState('');
  const [actionError, setError] = useState('');
  const [busy, setBusy] = useState('');
  const [domains, setDomains] = useState('');
  const [stopping, setStopping] = useState<string | null>(null);
  const live = useRef(true);
  const latest = useRef(state);
  latest.current = state;
  useEffect(() => { live.current = true; return () => { live.current = false; }; }, []);

  const load = useCallback(async () => {
    try { const next = await fetchBrowser(project.id); if (live.current) { setState(next); setReadError(''); } }
    catch { if (live.current) setReadError(readFailed()); }
  }, [project.id]);
  const running = state.tasks.some(isActiveTask);
  const waiting = state.tasks.some((x) => x.status === 'waiting_approval');
  useActivePoll(running, load, waiting);

  const act = async (label: string, work: () => Promise<unknown>, fallback: (e: unknown) => string, after?: () => void) => {
    if (busy) return;
    setBusy(label); setError('');
    try { await work(); if (live.current) { after?.(); await load(); } }
    catch (e) { if (live.current) { if ((e as { status?: number }).status === 409) await load(); setError(fallback(e)); } }
    finally { if (live.current) setBusy(''); }
  };
  const decide = (task: BrowserTask, decision: 'approve' | 'deny', approvalId: string) => {
    // The click carries the card that was on screen; if the task has moved on to another question, refresh instead of answering the wrong one.
    const current = latest.current.tasks.find((x) => x.id === task.id)?.approval?.id;
    if (isDecisionStale(current, approvalId)) { setError(staleDecision()); void load(); return; }
    void act(`decide:${task.id}`, () => decideBrowserTask(project.id, task.id, approvalId, decision), () => decisionFailed());
  };
  const egress = egressOf(state);
  const list = parseDomains(domains);

  return (
    <div className="flex min-w-0 flex-col gap-6">
      <Card>
        <CardHeader><CardTitle>{t('projects.browser.title')}</CardTitle></CardHeader>
        <p className="text-sm text-fg-muted">{t('projects.browser.intro')}</p>
        {!egress.ready && (
          <div role="status" className="flex flex-col gap-1 text-sm text-danger">
            <p>{egress.text}</p>
            {egress.technical && <p className="text-xs text-fg-subtle">{t('projects.code.technical')} <code>{egress.technical}</code></p>}
            {egress.advice && <p data-note="egress-still-down" className="text-xs text-fg-subtle">{egress.advice}</p>}
          </div>
        )}
        {(actionError || readError) && <p role="alert" className="text-sm text-danger">{actionError || readError}</p>}
        <label className="flex flex-col gap-1 text-sm">{t('projects.code.sites')}
          <Input value={domains} disabled={running || !!busy} onChange={(e) => setDomains(e.target.value)} placeholder="shop.example.com, docs.example.com" aria-label={t('projects.code.sites')} />
        </label>
        <p className="text-xs text-fg-subtle">{t('projects.browser.sitesHint')}</p>
        <div className="flex flex-wrap gap-2">
          <Button variant="brand" disabled={!egress.ready || list.length === 0 || running || !!busy} onClick={() => void act('start', () => startBrowserTask(project.id, list), startFailure, () => setDomains(''))}>{busy === 'start' ? t('projects.browser.opening') : t('projects.browser.open')}</Button>
        </div>
        {running && <p role="status" className="text-xs text-fg-subtle">{t('projects.browser.onePerProject')}</p>}
      </Card>

      <section aria-label={t('projects.browser.tasksAria')} className="flex flex-col gap-3">
        {state.tasks.length === 0 && <p className="py-4 text-center text-sm text-fg-subtle">{t('projects.browser.noTasks')}</p>}
        {state.tasks.map((task) => {
          if (isUnreadableBrowserTask(task)) {
            return <Card key={task.id} data-task-id={task.id}><CardHeader><CardTitle>{t('projects.code.task')}</CardTitle><Badge variant="outline">{t('projects.code.unreadableBadge')}</Badge></CardHeader><p className="text-sm text-fg-muted">{unreadable()}</p></Card>;
          }
          const active = isActiveTask(task);
          const problem = taskProblem(task);
          return (
            <Card key={task.id} aria-busy={active && !task.approval} data-status={task.status}>
              <CardHeader>
                <CardTitle className="min-w-0 break-words">{taskTitle(task)}</CardTitle>
                <Badge variant={task.status === 'completed' ? 'success' : task.status === 'failed' ? 'destructive' : 'outline'}>{browserStatus(task.status)}</Badge>
              </CardHeader>
              {problem && <p role="alert" className="text-sm text-danger">{problem}</p>}
              {task.approval && <BrowserApprovalCard approval={task.approval} busy={busy.startsWith('decide:')} onDecide={(d, id) => decide(task, d, id)} />}
              {active && <div className="flex"><Button size="sm" variant="secondary" disabled={!!busy} onClick={() => setStopping(task.id)}><Ban /> {t('projects.code.stopThis')}</Button></div>}
            </Card>
          );
        })}
      </section>

      <AlertDialog open={!!stopping} onOpenChange={(o) => { if (!o) setStopping(null); }}>
        <AlertDialogContent>
          <AlertDialogHeader>
            <AlertDialogTitle>{t('projects.browser.stopTitle')}</AlertDialogTitle>
            <AlertDialogDescription>{t('projects.browser.stopBody')}</AlertDialogDescription>
          </AlertDialogHeader>
          <AlertDialogFooter>
            <AlertDialogCancel>{t('projects.browser.keepOpen')}</AlertDialogCancel>
            <AlertDialogAction onClick={() => { const id = stopping; setStopping(null); if (id) void act(`cancel:${id}`, () => cancelBrowserTask(project.id, id), (e) => plainError(e, cancelFailed())); }}>{t('projects.code.stopTask')}</AlertDialogAction>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>
    </div>
  );
}
