import { useContext, useEffect, useRef, useState } from 'react';
import { ChevronDown, X } from 'lucide-react';
import { notifyModelsChanged } from '../../shared/models-changed';
import { safeLocal } from '../../shared/safe-storage';
import { Button } from './ui/button';
import { CornerPanel } from './ui/corner-panel';
import { Progress } from './ui/progress';
import { cancelDownloadJob, fetchDownloadJobs, fetchUnregistered, HandTunedError, type DownloadJob } from '../data/engine-api';
import { downloadErrorKey } from '../data/download-errors';
import { createWatchTracker, planDownloadActions, setUpMessageKey, setUpOnceForJobs } from '../data/download-setup';
import { useFeature } from '../data/features';
import { DOWNLOADS_CHANGED, fetchTuneQueue, startQueuedTune, type QueuedTune } from '../data/model-catalog';
import { useMayTune } from '../data/tune-guard';
import { sectionFor } from '../data/hf-paste';
import { usePolled } from '../data/poll';
import { SessionContext } from '../data/session';
import { useT } from '../i18n';
import { formatSizeGB } from '../i18n/format';
import '../i18n/engine';
import '../i18n/common';
import { plainError } from '../lib/errors';
import { cn } from '../lib/utils';
import { staggerStyle } from '../lib/motion';

// S5 global downloads tray (plan 2026-12-02-single-pane-models-providers A5, §5 S5): bottom-right on every page for an administrator, behind aiPane + modelCatalog.
// Reload-safe: everything comes from the server (the model service's download jobs and the auto-tune queue), read on load and again while something runs.
// Real bytes only: "6.1 of 17.3 GB" with a bar from those bytes, an indeterminate bar when the size is unknown, no percent and no time left. A queued auto-tune
// waits for the Start button: nothing starts by itself.
// Where it sits (#317): on a phone it floats above the tab bar and starts folded. From the md breakpoint up it is docked under the page (CornerPanel), so the
// page ends above it and it never covers a row or a button. It starts folded there too unless something waits for the owner (an auto-tune waiting for
// Start), and it unfolds when something new arrives during the visit (a download that was just started, an auto-tune that now waits), so the space it takes
// follows what needs attention.

const size = (bytes: number) => formatSizeGB(bytes / 1e9);
const HIDDEN_KEY = 'noevia.v2.downloadsTray.hidden';
const running = (j: DownloadJob) => j.status === 'queued' || j.status === 'downloading';
/** What the owner should see unfolded: a running download, an auto-tune waiting for Start. */
const attentionIds = (jobs: DownloadJob[], queue: QueuedTune[] | null) => [...jobs.filter(running).map((j) => j.id), ...(queue ?? []).filter((q) => q.state === 'waiting').map((q) => `tune:${q.id}`)];
const readHidden = (): string[] => { try { const v = JSON.parse(safeLocal.get(HIDDEN_KEY) ?? '[]'); return Array.isArray(v) ? v.filter((x) => typeof x === 'string') : []; } catch { return []; } };

/** `inDialog`: the strip at the foot of the Settings dialog, which covers the one under the page. */
export function DownloadsTray({ inDialog = false }: { inDialog?: boolean } = {}) {
  const session = useContext(SessionContext);
  const admin = session?.user.role === 'admin';
  const pane = useFeature('aiPane').on;
  const catalog = useFeature('modelCatalog').on;
  return pane && catalog && admin ? <Tray inDialog={inDialog} /> : null;
}

function Tray({ inDialog }: { inDialog: boolean }) {
  const t = useT();
  const { data: jobs, error: jobsError, status: jobsStatus, reload } = usePolled(fetchDownloadJobs, 2000, (v) => v.some(running), { keepRetrying: true });
  // The queue answer is `{ items: null }` when the server has no queue route (404); `data` itself is null only until the first answer.
  const { data: queueAnswer, reload: readQueue } = usePolled(async () => ({ items: await fetchTuneQueue() }), 5000, (v) => !!v.items?.some((q) => q.state === 'running'), { keepRetrying: true });
  // A tune that may not be started (tune-guard.ts) isn't shown as waiting for him either: there is nothing to press.
  const { may } = useMayTune(!!queueAnswer?.items?.some((q) => q.state === 'waiting'));
  const queue: QueuedTune[] | null = queueAnswer?.items?.filter((q) => q.state !== 'waiting' || may([q.model])) ?? null;
  const [hidden, setHidden] = useState<string[]>(readHidden);
  const [failure, setFailure] = useState('');
  const [setUpNote, setSetUpNote] = useState<{ ok: boolean; text: string } | null>(null);
  const [busy, setBusy] = useState<string | null>(null);
  // Folded on a phone by default, so the tray never covers the page it sits on; the header unfolds it. Elsewhere `null` until the first answers decide it.
  const [phone] = useState(() => typeof window.matchMedia === 'function' && window.matchMedia('(max-width: 767px)').matches);
  const [open, setOpen] = useState<boolean | null>(phone ? false : null);
  const known = useRef<Set<string> | null>(null);
  useEffect(() => {
    if (!jobs) return;
    const now = attentionIds(jobs, queue);
    if (!known.current) {
      // The first list of downloads: what was already running before this visit stays folded; an auto-tune that waits for Start needs the owner, so it
      // shows (one the queue reports only after this counts as new, below).
      known.current = new Set(now);
      setOpen((o) => o ?? (queue ?? []).some((q) => q.state === 'waiting' && !hidden.includes(`tune:${q.id}`)));
      return;
    }
    const fresh = now.filter((id) => !known.current!.has(id));
    for (const id of fresh) known.current.add(id);
    if (fresh.length && !phone) setOpen(true);
  }, [jobs, queueAnswer, may]); // eslint-disable-line react-hooks/exhaustive-deps
  useEffect(() => {
    window.addEventListener(DOWNLOADS_CHANGED, reload);
    return () => window.removeEventListener(DOWNLOADS_CHANGED, reload);
  }, []); // eslint-disable-line react-hooks/exhaustive-deps

  // Coordinate finished downloads through one shared planner/cache (download-setup.ts): once per finished download group (all parts done,
  // never for helper/projector/drafter/steering/imatrix files), sharing the settled result with Engine's RealDownloads.
  const tracker = useRef(createWatchTracker());
  const queueItemsRef = useRef<QueuedTune[] | null>(null);
  queueItemsRef.current = queueAnswer?.items ?? null;
  useEffect(() => {
    if (!jobs) return;
    const kindOf = (j: DownloadJob) => {
      const sec = sectionFor(j.filename);
      const match = queueItemsRef.current?.find((q) => q.file === j.filename || q.model === sec);
      return match?.card?.kind ?? null;
    };
    const runSetUp = (jobIds: string[], primaryFilename: string, watched: boolean) => {
      const name = primaryFilename.split('/').pop() ?? primaryFilename;
      void setUpOnceForJobs(jobIds, primaryFilename).then((r) => {
        if (!watched && (r === 'existsReady' || r === 'exists')) return;
        const msg = setUpMessageKey(r);
        setSetUpNote({ ok: msg.ok, text: t(msg.key, { name }) });
        if (!phone && msg.needsAttention) setOpen(true);
      }).finally(() => {
        notifyModelsChanged();
        readQueue();
      });
    };
    const plan = planDownloadActions(jobs, tracker.current, kindOf);
    if (plan.watchedFailed && !phone) setOpen(true);
    for (const action of plan.actions) {
      if (action.kind === 'setup') {
        runSetUp(action.jobIds, action.primaryFilename, action.watched);
      } else if (action.kind === 'incompleteParts') {
        setSetUpNote({ ok: false, text: t('engine.get.partsIncomplete', { name: action.displayName }) });
        if (!phone) setOpen(true);
        readQueue();
      } else if (action.kind === 'helper') {
        setSetUpNote({ ok: true, text: t('engine.get.helperDownloaded', { name: action.displayName }) });
        notifyModelsChanged();
        readQueue();
      }
    }
    if (plan.unwatchedModels.length) {
      void fetchUnregistered().then((names) => {
        for (const u of plan.unwatchedModels) {
          if (names.includes(u.section)) runSetUp(u.jobIds, u.primaryFilename, false);
        }
      }).catch(() => undefined);
    }
  }, [jobs]); // eslint-disable-line react-hooks/exhaustive-deps

  const hide = (id: string) => { const next = [...hidden, id].slice(-50); setHidden(next); safeLocal.set(HIDDEN_KEY, JSON.stringify(next)); };
  const act = (id: string, fn: () => Promise<void>, fallback: string, after: () => void) => {
    if (busy) return;
    setBusy(id); setFailure('');
    fn().then(after).catch((e: unknown) => setFailure(e instanceof HandTunedError ? t('engine.tune.handsOff') : plainError(e, fallback))).finally(() => setBusy(null));
  };
  const shownJobs = (jobs ?? []).filter((j) => running(j) || !hidden.includes(j.id)).slice(0, 4);
  const shownTunes = (queue ?? []).filter((q) => !hidden.includes(`tune:${q.id}`)).slice(0, 3);
  const pollStopped = jobsStatus === 401 || jobsStatus === 403;
  if (shownJobs.length === 0 && shownTunes.length === 0 && !setUpNote) return null;

  const jobLine = (j: DownloadJob) => j.status === 'queued' ? t('ai.dl.waiting')
    : j.status === 'downloading' ? (j.bytes ? t('ai.dl.progress', { done: size(j.done ?? 0), total: size(j.bytes) }) : t('ai.dl.soFar', { done: size(j.done ?? 0) }))
      : j.status === 'done' ? t('ai.dl.done') : j.status === 'error' ? t(downloadErrorKey(j.error)) : t('ai.dl.cancelled');
  return (
    <CornerPanel data-downloads-tray aria-label={t('ai.dl.title')} className={cn('gap-3', inDialog && 'md:m-0 md:max-h-48 md:w-auto md:self-stretch md:rounded-none md:border-t md:border-border md:bg-transparent md:px-6 md:shadow-none')}>
      <h2 className="text-xs font-medium text-fg-subtle">
        <button type="button" data-tray-toggle aria-expanded={!!open} onClick={() => setOpen((o) => !o)} className="flex min-h-touch w-full items-center justify-between gap-2 rounded-md outline-none focus-visible:ring-2 focus-visible:ring-ring">
          <span>{t('ai.dl.titleCount', { n: String(shownJobs.filter(running).length) })}</span>
          <ChevronDown className={cn('size-4 transition-transform duration-sm ease-standard motion-reduce:transition-none', open ? undefined : 'rotate-180')} aria-hidden />
        </button>
      </h2>
      {open && (<>
      {jobsError && <p role="alert" data-tray-poll-error className="text-xs text-danger">{t(pollStopped ? 'ai.dl.pollStopped' : 'ai.dl.pollLost')}</p>}
      {setUpNote && <p role={setUpNote.ok ? 'status' : 'alert'} data-tray-setup className={cn('text-xs break-words', setUpNote.ok ? 'text-fg-muted' : 'text-danger')}>{setUpNote.text}</p>}
      {failure && <p role="alert" className="text-xs text-danger">{failure}</p>}
      {shownJobs.map((j, i) => {
        const name = j.filename.split('/').pop() || j.repo;
        return (
          <div key={j.id} data-tray-job={j.id} data-job-status={j.status} style={staggerStyle(i)} className="nv-list-item flex flex-col gap-1.5">
            <div className="flex items-center gap-2 text-sm">
              <span className="min-w-0 flex-1 truncate text-fg" title={j.repo}>{name}</span>
              {running(j) ? (
                <Button size="sm" variant="ghost" data-tray-cancel disabled={busy !== null} aria-label={t('ai.dl.cancelName', { name })}
                  onClick={() => act(j.id, () => cancelDownloadJob(j.id), t('ai.dl.cancelFailed'), reload)}>{busy === j.id ? t('engine.dl.cancelling') : t('common.cancel')}</Button>
              ) : (
                <Button size="icon-sm" variant="ghost" aria-label={t('ai.dl.hide', { name })} onClick={() => hide(j.id)}><X /></Button>
              )}
            </div>
            <span data-tray-bytes className={cn('text-xs tabular-nums break-words', j.status === 'error' ? 'text-danger' : 'text-fg-muted')}>{jobLine(j)}</span>
            {j.status === 'downloading' && (j.bytes
              ? <Progress value={Math.min(100, ((j.done ?? 0) / j.bytes) * 100)} aria-label={t('engine.dl.progressName', { name })} />
              : <div data-indeterminate role="progressbar" aria-label={t('engine.dl.progressName', { name })} className="relative h-1.5 w-full overflow-hidden rounded-full bg-selected"><div className="nv-shimmer-bar absolute inset-y-0 left-0 w-2/5 rounded-full bg-brand" /></div>)}
          </div>
        );
      })}
      {shownTunes.map((q, i) => (
        <div key={q.id} data-tray-tune={q.id} data-tune-state={q.state} style={staggerStyle(shownJobs.length + i)} className="nv-list-item flex flex-col gap-1.5 border-t border-border pt-3">
          <span className="truncate text-sm text-fg" title={q.repo}>{q.model || q.file}</span>
          <span className="text-xs text-fg-muted">{t(`ai.tune.${q.state}` as 'ai.tune.waiting')}</span>
          <div data-tune-card className="text-xs text-fg-subtle">
            {q.card && (Object.keys(q.card.sampling).length > 0 || q.card.kind) ? (
              <>
                <span className="block">{t('ai.tune.card')}</span>{' '}
                <span className="block tabular-nums">
                  {[...Object.entries(q.card.sampling).map(([k, v]) => `${k} ${v}`), ...(q.card.kind ? [t('ai.tune.kind', { kind: q.card.kind })] : []),
                    ...(q.card.contextLength ? [t('ai.tune.context', { n: String(q.card.contextLength) })] : [])].join(' · ')}
                </span>
              </>
            ) : t('ai.tune.cardNone')}
          </div>
          {q.state === 'waiting' && (
            <div className="flex flex-wrap items-center gap-2">
              <Button size="sm" data-tune-start disabled={busy !== null} onClick={() => act(`tune:${q.id}`, () => startQueuedTune(q.id, q.model), t('ai.tune.startFailed'), readQueue)}>{t('ai.tune.start')}</Button>
              <Button size="sm" variant="ghost" onClick={() => hide(`tune:${q.id}`)}>{t('ai.tune.later')}</Button>
              <span className="text-xs text-fg-subtle">{t('ai.tune.startNote')}</span>
            </div>
          )}
          {q.state !== 'waiting' && q.state !== 'running' && (
            <Button size="sm" variant="ghost" className="self-start" onClick={() => hide(`tune:${q.id}`)}>{t('ai.tune.hide')}</Button>
          )}
        </div>
      ))}
      </>)}
    </CornerPanel>
  );
}
