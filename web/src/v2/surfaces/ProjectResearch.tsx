import { useCallback, useEffect, useRef, useState } from 'react';
import { FileText, Plus, X } from 'lucide-react';
import { cancelResearch, fetchResearch, proposePlan, savePartialResearch, startResearch, type ResearchJob, type ResearchState } from '../../shared/research-api';
import { MarkdownPreview } from '../../shared/markdown-preview';
import { deleteProjectFile } from '../../shared/api';
import type { Project } from '../../shared/types';
import { Badge } from '../components/ui/badge';
import { Button } from '../components/ui/button';
import { Card, CardHeader, CardTitle } from '../components/ui/card';
import { Input } from '../components/ui/input';
import { Progress } from '../components/ui/progress';
import { Textarea } from '../components/ui/textarea';
import { Dialog, DialogContent, DialogDescription, DialogHeader, DialogTitle } from '../components/ui/dialog';
import {
  AlertDialog, AlertDialogAction, AlertDialogCancel, AlertDialogContent, AlertDialogDescription, AlertDialogFooter, AlertDialogHeader, AlertDialogTitle,
} from '../components/ui/alert-dialog';
import { useWorkspace } from '../data/workspace';
import { useActivePoll } from '../lib/poll';
import { plainError } from '../lib/errors';
import {
  MAX_PLAN_QUESTIONS, cancelFailed, deleteFailed, planFailed, readFailed, saveFailed, unavailable, budgetFacts, isActiveJob, jobProblem, jobProgress, jobStatus, jobTitle, progressText, resultLine, startFailure,
} from '../lib/research-model';
import '../i18n/common';
import '../i18n/projects';
import { useT } from '../i18n';

const BOX = 'min-h-20 max-h-60 overflow-y-auto rounded-md px-3 py-2 text-sm focus-visible:ring-2 focus-visible:ring-brand bg-field';

/** D8: deep research for one project. Shown only for an administrator with the server's deepResearch switch on (ProjectTabs asks `useProjectGate`).
 *  One job runs per project at a time. The list is read again only while a job runs and the page is open, slowing down as it goes. */
export function ResearchTab({ project, initial }: { project: Project; initial: ResearchState }) {
  const t = useT();
  const { refresh } = useWorkspace();
  const [state, setState] = useState<ResearchState>(initial);
  const [readError, setReadError] = useState('');
  const [actionError, setError] = useState('');
  const [busy, setBusy] = useState('');
  const [question, setQuestion] = useState('');
  const [plan, setPlan] = useState<string[] | null>(null);
  const [edited, setEdited] = useState(false);
  const [stopping, setStopping] = useState<ResearchJob | null>(null);
  const [reading, setReading] = useState<ResearchJob | null>(null);
  const [deleting, setDeleting] = useState<string | null>(null);
  const live = useRef(true);
  const saved = useRef(initial.jobs.reduce((n, j) => n + j.artifacts.length, 0));
  useEffect(() => { live.current = true; return () => { live.current = false; }; }, []);

  const publish = (next: ResearchState) => {
    setState(next);
    const count = next.jobs.reduce((n, j) => n + j.artifacts.length, 0);
    // A saved report is a file in the project: tell the Files card when one appears.
    if (count > saved.current) void refresh();
    saved.current = count;
  };
  /** One job changed (started, stopped, saved): put it first without losing a newer list that arrived meanwhile. */
  const putJob = (job: ResearchJob) => setState((prev) => ({ ...prev, jobs: [job, ...prev.jobs.filter((j) => j.id !== job.id)] }));
  const load = useCallback(async () => {
    try { const next = await fetchResearch(project.id); if (live.current) { publish(next); setReadError(''); } }
    catch { if (live.current) setReadError(readFailed()); }
    // eslint-disable-next-line react-hooks/exhaustive-deps -- publish only touches state and refs
  }, [project.id]);
  const running = state.jobs.some(isActiveJob);
  useActivePoll(running, load);

  const act = async (label: string, work: () => Promise<void>, fallback: (e: unknown) => string) => {
    if (busy) return;
    setBusy(label); setError('');
    try { await work(); }
    catch (e) { if (live.current) setError(fallback(e)); }
    finally { if (live.current) setBusy(''); }
  };
  const start = (withPlan: boolean) => act('start', async () => {
    const job = await startResearch(project.id, withPlan && plan ? { question, plan: edited ? 'edited' : 'proposed', subQuestions: plan.map((p) => p.trim()).filter(Boolean) } : { question, plan: 'skipped' });
    setQuestion(''); setPlan(null); setEdited(false);
    putJob(job);
  }, startFailure);
  const draftPlan = () => act('plan', async () => { setPlan(await proposePlan(project.id, question)); setEdited(false); }, (e) => plainError(e, planFailed()));
  const stop = (job: ResearchJob) => { setStopping(null); void act(`cancel:${job.id}`, async () => { putJob(await cancelResearch(project.id, job.id)); await load(); }, (e) => plainError(e, cancelFailed())); };
  const keepPartial = (job: ResearchJob) => act(`save:${job.id}`, async () => { putJob(await savePartialResearch(project.id, job.id)); await load(); }, (e) => plainError(e, saveFailed()));
  const removeReport = async () => {
    const name = deleting; setDeleting(null);
    if (!name) return;
    await act(`delete:${name}`, async () => { await deleteProjectFile(project.id, name); await refresh(); await load(); }, (e) => plainError(e, deleteFailed()));
  };
  const fileNames = new Set((project.files || []).map((f) => f.name));
  const planEdit = (next: string[]) => { setPlan(next); setEdited(true); };
  const hasQuestion = !!question.trim();
  const canStart = hasQuestion && !busy && !running && state.available && (!plan || plan.some((p) => p.trim()));

  return (
    <div className="flex min-w-0 flex-col gap-6">
      <Card>
        <CardHeader><CardTitle>{t('projects.research.title')}</CardTitle></CardHeader>
        <p className="text-sm text-fg-muted">{t('projects.research.intro')}</p>
        <ul aria-label={t('projects.research.limits')} className="flex flex-wrap gap-1.5">{budgetFacts(state.budget).map((f) => <li key={f}><Badge variant="outline">{f}</Badge></li>)}</ul>
        {!state.available && <p role="status" className="text-sm text-fg-muted">{plainError(new Error(state.reason || ''), unavailable())}</p>}
        {(actionError || readError) && <p role="alert" className="text-sm text-danger">{actionError || readError}</p>}
        <label className="flex flex-col gap-1 text-sm">{t('projects.research.whatFind')}
          <Textarea value={question} maxLength={2000} rows={3} disabled={!!busy || running} onChange={(e) => setQuestion(e.target.value)} aria-label={t('projects.research.questionAria')} className={BOX} placeholder={t('projects.research.questionPlaceholder')} />
        </label>
        {plan && (
          <fieldset className="flex flex-col gap-2 rounded-md p-3 bg-field">
            <legend className="px-1 text-sm font-medium">{t('projects.research.thePlan')} · {t.plural('projects.research.questions', plan.length)}</legend>
            <p className="text-xs text-fg-muted">{t('projects.research.planHint')}</p>
            <ol className="flex flex-col gap-2">
              {plan.map((item, i) => (
                <li key={i} className="flex items-center gap-2">
                  <Input value={item} maxLength={200} aria-label={t('projects.research.planQuestion', { n: i + 1 })} onChange={(e) => planEdit(plan.map((p, j) => (j === i ? e.target.value : p)))} />
                  <Button type="button" size="icon-sm" variant="ghost" aria-label={t('projects.research.removeQuestion', { n: i + 1 })} disabled={plan.length <= 1} onClick={() => planEdit(plan.filter((_, j) => j !== i))}><X /></Button>
                </li>
              ))}
            </ol>
            <span className="flex flex-wrap gap-2">
              <Button type="button" size="sm" variant="ghost" disabled={plan.length >= MAX_PLAN_QUESTIONS} onClick={() => planEdit([...plan, ''])}><Plus /> {t('projects.research.addQuestion')}</Button>
              <Button type="button" size="sm" variant="ghost" onClick={() => { setPlan(null); setEdited(false); }}>{t('projects.research.discardPlan')}</Button>
            </span>
          </fieldset>
        )}
        <div className="flex flex-wrap gap-2">
          {!plan && <Button variant="secondary" disabled={!hasQuestion || !!busy || running || !state.available} onClick={() => void draftPlan()}>{busy === 'plan' ? t('projects.research.drafting') : t('projects.research.draftFirst')}</Button>}
          <Button variant="brand" disabled={!canStart} onClick={() => void start(!!plan)}>{busy === 'start' ? t('projects.code.starting') : plan ? t('projects.research.start') : t('projects.research.startNoPlan')}</Button>
        </div>
        {running && <p role="status" className="text-xs text-fg-subtle">{t('projects.research.onePerProject')}</p>}
      </Card>

      <section aria-label={t('projects.research.jobs')} className="flex flex-col gap-3">
        {state.jobs.length === 0 && <p className="py-4 text-center text-sm text-fg-subtle">{t('projects.research.noJobs')}</p>}
        {state.jobs.map((job) => {
          const active = isActiveJob(job);
          const { done, total } = jobProgress(job);
          const problem = jobProblem(job);
          return (
            <Card key={job.id} aria-busy={active} data-status={job.status}>
              <CardHeader>
                <CardTitle className="min-w-0 break-words">{jobTitle(job)}</CardTitle>
                <Badge variant={job.status === 'completed' ? 'success' : job.status === 'failed' ? 'destructive' : 'outline'}>{jobStatus(job)}</Badge>
              </CardHeader>
              {active && <>
                <Progress value={(done / total) * 100} aria-label={t('projects.research.progressAria', { done, total })} />
                <p className="text-xs text-fg-subtle">{progressText(job)}</p>
              </>}
              {problem && <p role="alert" className="text-sm text-danger">{problem}</p>}
              {job.result && <p className="text-xs text-fg-muted">{resultLine(job)}</p>}
              {job.artifacts.length > 0 && (
                <ul aria-label={t('projects.research.savedFiles')} className="flex flex-col">
                  {job.artifacts.map((name) => (
                    <li key={name} className="flex items-center gap-2 border-t border-border py-2 text-sm first:border-t-0">
                      <FileText className="size-4 shrink-0 text-fg-subtle" strokeWidth={1.75} />
                      <span className="min-w-0 flex-1 truncate" title={name}>{name}</span>
                      {fileNames.has(name) && <Button size="sm" variant="ghost" disabled={!!busy} aria-label={t('projects.research.deleteFile', { name })} onClick={() => setDeleting(name)}>{t('common.delete')}</Button>}
                    </li>
                  ))}
                </ul>
              )}
              <div className="flex flex-wrap gap-2">
                {job.result?.markdown && <Button size="sm" variant="secondary" onClick={() => setReading(job)}>{t('projects.research.read')}</Button>}
                {job.canSavePartial && <Button size="sm" variant="brand" disabled={!!busy} onClick={() => void keepPartial(job)}>{t('projects.research.savePartial')}</Button>}
                {active && <Button size="sm" variant="ghost" disabled={!!busy} onClick={() => setStopping(job)}>{t('projects.research.stopEllipsis')}</Button>}
              </div>
            </Card>
          );
        })}
      </section>

      <AlertDialog open={!!stopping} onOpenChange={(o) => { if (!o) setStopping(null); }}>
        <AlertDialogContent>
          <AlertDialogHeader>
            <AlertDialogTitle>{t('projects.research.stopTitle')}</AlertDialogTitle>
            <AlertDialogDescription>{t('projects.research.stopBody')}</AlertDialogDescription>
          </AlertDialogHeader>
          <AlertDialogFooter>
            <AlertDialogCancel>{t('projects.research.keepRunning')}</AlertDialogCancel>
            <AlertDialogAction onClick={() => stopping && stop(stopping)}>{t('projects.research.stop')}</AlertDialogAction>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>
      <AlertDialog open={!!deleting} onOpenChange={(o) => { if (!o) setDeleting(null); }}>
        <AlertDialogContent>
          <AlertDialogHeader>
            <AlertDialogTitle>{t('projects.research.deleteTitle', { name: deleting ?? '' })}</AlertDialogTitle>
            <AlertDialogDescription>{t('projects.research.deleteBody')}</AlertDialogDescription>
          </AlertDialogHeader>
          <AlertDialogFooter>
            <AlertDialogCancel>{t('common.cancel')}</AlertDialogCancel>
            <AlertDialogAction onClick={() => void removeReport()}>{t('projects.research.deleteReport')}</AlertDialogAction>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>
      <Dialog open={!!reading} onOpenChange={(o) => { if (!o) setReading(null); }}>
        <DialogContent className="max-w-chat">
          <DialogHeader><DialogTitle className="break-words">{reading ? jobTitle(reading) : ''}</DialogTitle><DialogDescription>{t('projects.research.reportDesc')}</DialogDescription></DialogHeader>
          <div className="break-words text-sm">{reading?.result?.markdown ? <MarkdownPreview text={reading.result.markdown} /> : null}</div>
        </DialogContent>
      </Dialog>
    </div>
  );
}
