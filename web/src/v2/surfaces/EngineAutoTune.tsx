import { useCallback, useEffect, useId, useRef, useState } from 'react';
import { CheckCircle2, ChevronDown, ChevronRight, Circle, Loader2, RefreshCw } from 'lucide-react';
import { cn } from '../lib/utils';
import { Button, buttonVariants } from '../components/ui/button';
import { Badge } from '../components/ui/badge';
import { Card, CardHeader, CardTitle } from '../components/ui/card';
import {
  AlertDialog, AlertDialogAction, AlertDialogCancel, AlertDialogContent, AlertDialogDescription,
  AlertDialogFooter, AlertDialogHeader, AlertDialogTitle,
} from '../components/ui/alert-dialog';
import {
  cancelAutotune, clearAutotune, EngineAccessError, HandTunedError, UntunedListChangedError,
  fetchAutotuneSnapshots, fetchAutotuneStatus, fetchUntunedModels,
  restoreTune, resumeAutotune, saveAutotuneSettings, startAutotune,
  type PreTuneSnapshot, type TuneJob, type TuneMode, type TuneStatus, type UntunedScan,
} from '../data/engine-api';
import { notifyModelsChanged } from '../../shared/models-changed';
import { mayTune, sameModelSet } from '../data/autotune-parse';
import { useServerJob } from '../data/server-job';
import { useT } from '../i18n';
import { formatCount, formatDateTime, formatDay, formatFixed, formatList } from '../i18n/format';
import '../i18n/engine';
import '../i18n/common';

const MIN_SECONDS = 15;

type ConfirmAction =
  | { kind: 'start-single'; model: string; mode: TuneMode; seconds?: number }
  | { kind: 'start-untuned'; models: string[] }
  | { kind: 'resume'; model: string; mode?: string }
  | { kind: 'restore'; model: string; when: string; isLong: boolean };

function autotuneErrorMessage(e: unknown, fallback: string, t: ReturnType<typeof useT>): string {
  if (e instanceof UntunedListChangedError) return t('engine.tune.untunedListChanged');
  if (e instanceof HandTunedError) return t('engine.tune.handsOff');
  if (e instanceof EngineAccessError) {
    if (e.status === 401 || e.status === 403) return t('engine.tune.errForbidden');
    if (e.status === 404) return t('engine.tune.notAvailable');
    if (e.status === 409) return t('engine.tune.errBusy');
    if (e.status === 502 || e.status === 503) return t('engine.tune.errUnavailable');
  }
  return fallback;
}

function statusBadgeVariant(status: string): 'success' | 'destructive' | 'outline' {
  if (status === 'passed' || status === 'done') return 'success';
  if (status === 'failed') return 'destructive';
  return 'outline';
}

function statusWord(status: string, t: ReturnType<typeof useT>): string {
  if (status === 'running') return t('engine.tune.running');
  if (status === 'passed' || status === 'done') return t('engine.tune.finished');
  if (status === 'failed') return t('engine.job.failed');
  if (status === 'interrupted') return t('engine.tune.interrupted');
  if (status === 'cancelled' || status === 'canceled') return t('engine.job.cancelled');
  return t('engine.tune.unknown');
}

/** Map known Rust scan skip reasons to localized sentences; unknown reasons get a plain fallback (never raw server text). */
function skipReasonText(reason: string, t: ReturnType<typeof useT>): string {
  const norm = reason.trim().toLowerCase();
  if (norm === 'set up by hand') return t('engine.tune.skip.handTuned');
  if (norm === 'draft helper model') return t('engine.tune.skip.draftHelper');
  if (norm.startsWith('long-context profile')) return t('engine.tune.skip.longProfile');
  if (norm.startsWith('system routing model')) return t('engine.tune.skip.systemModel');
  if (norm.startsWith('model file missing')) return t('engine.tune.skip.missingFile');
  if (norm === 'not a configured chat model') return t('engine.tune.skip.notChat');
  if (norm === 'current tune already applied') return t('engine.tune.skip.alreadyTuned');
  return t('engine.tune.skip.unknown');
}

/** Why this model cannot be started: old servers keep `engine.tune.handsOff`; guarded servers explain hand-made or draft-helper skips. */
function handsOffMessage(scan: UntunedScan, modelName: string, t: ReturnType<typeof useT>): string {
  if (!scan.skipsHandTuned) return t('engine.tune.handsOff');
  const entry = scan.skipped.find((s) => s.model === modelName);
  const norm = entry?.reason.trim().toLowerCase() ?? '';
  if (norm === 'set up by hand') return t('engine.tune.handsOffModel');
  if (norm === 'draft helper model') return t('engine.tune.draftHelper');
  return entry ? skipReasonText(entry.reason, t) : t('engine.tune.handsOffModel');
}

/** Map known Auto-Tune phase identifiers to localized labels; unknown slugs are never shown verbatim. */
function phaseLabel(phase: string, t: ReturnType<typeof useT>): string {
  switch (phase.trim().toLowerCase()) {
    case 'sampling': return t('engine.tune.phase.sampling');
    case 'kv': return t('engine.tune.phase.kv');
    case 'context': return t('engine.tune.phase.context');
    case 'drafting': return t('engine.tune.phase.drafting');
    case 'batch': return t('engine.tune.phase.batch');
    case 'verify': return t('engine.tune.phase.verify');
    case 'restore': return t('engine.tune.phase.restore');
    default: return '';
  }
}

export function EngineAutoTune({ model }: { model: string }) {
  const t = useT();
  const q5Id = useId();
  const budgetId = useId();

  const [untuned, setUntuned] = useState<UntunedScan | null>(null);
  const [untunedLoading, setUntunedLoading] = useState(true);
  const [untunedUnavailable, setUntunedUnavailable] = useState(false);
  const [untunedError, setUntunedError] = useState<string | null>(null);
  const [showSkipped, setShowSkipped] = useState(false);

  const [mode, setMode] = useState<TuneMode>('fast');
  const [secondsByMode, setSecondsByMode] = useState<Record<TuneMode, string>>({ fast: '', long: '' });
  const [savingSettings, setSavingSettings] = useState(false);
  const [settingsNotice, setSettingsNotice] = useState<{ ok: boolean; text: string } | null>(null);

  const [confirming, setConfirming] = useState<ConfirmAction | null>(null);
  const lastConfirmRef = useRef<ConfirmAction | null>(null);
  if (confirming) lastConfirmRef.current = confirming;
  const dialogAction = confirming ?? lastConfirmRef.current;

  const [opNotice, setOpNotice] = useState<{ ok: boolean; text: string } | null>(null);
  const [restoringTarget, setRestoringTarget] = useState<string | null>(null);
  const restoring = restoringTarget !== null;
  const [restoreNotice, setRestoreNotice] = useState<{ ok: boolean; text: string } | null>(null);
  const [longSnapshot, setLongSnapshot] = useState<PreTuneSnapshot | null>(null);

  const mountedRef = useRef(true);
  const untunedReqRef = useRef(0);
  const longSnapReqRef = useRef(0);
  const confirmBusyRef = useRef(false);

  useEffect(() => {
    mountedRef.current = true;
    return () => { mountedRef.current = false; };
  }, []);

  const loadUntuned = useCallback(async () => {
    const reqId = ++untunedReqRef.current;
    setUntunedLoading(true);
    setUntunedError(null);
    try {
      const scan = await fetchUntunedModels();
      if (!mountedRef.current || reqId !== untunedReqRef.current) return;
      if (scan === null) {
        setUntuned(null);
        setUntunedUnavailable(true);
      } else {
        setUntunedUnavailable(false);
        setUntuned(scan);
      }
    } catch (e) {
      if (!mountedRef.current || reqId !== untunedReqRef.current) return;
      setUntunedError(autotuneErrorMessage(e, t('engine.tune.untunedFailed'), t));
    } finally {
      if (mountedRef.current && reqId === untunedReqRef.current) setUntunedLoading(false);
    }
  }, [t]);

  const loadLongSnapshot = useCallback(async (targetLongId: string) => {
    const reqId = ++longSnapReqRef.current;
    if (!targetLongId) {
      setLongSnapshot(null);
      return;
    }
    setLongSnapshot((prev) => (prev?.model === targetLongId ? prev : null)); // a copy of another long version is not this one's
    try {
      const list = await fetchAutotuneSnapshots();
      if (!mountedRef.current || reqId !== longSnapReqRef.current) return;
      setLongSnapshot(list ? (list.find((s) => s.model === targetLongId) ?? null) : null);
    } catch {
      // Keep last known longSnapshot on transient error; never resurrect a cleared snapshot.
    }
  }, []);

  const jobState = useServerJob<TuneStatus>({
    read: () => fetchAutotuneStatus(model),
    isRunning: (s) => s?.job?.status === 'running',
    pollMs: 3000,
    hiddenPollMs: 12000,
    resetKey: model,
    onFinished: (next) => {
      void loadUntuned();
      if (next?.longId) void loadLongSnapshot(next.longId);
    },
  });

  const status = jobState.data;
  const modes = status?.modes ?? null;
  const longId = status?.longId ?? '';

  useEffect(() => {
    if (!modes) return;
    setSecondsByMode((prev) => ({
      fast: prev.fast || String(modes.fast.defaultSeconds),
      long: prev.long || String(modes.long.defaultSeconds),
    }));
  }, [modes]);

  useEffect(() => {
    setMode('fast');
    setSecondsByMode({ fast: '', long: '' });
    setSettingsNotice(null);
    setOpNotice(null);
    setRestoreNotice(null);
    setLongSnapshot(null);
    setConfirming(null);
    void loadUntuned();
  }, [model, loadUntuned]);

  useEffect(() => {
    void loadLongSnapshot(longId);
  }, [longId, loadLongSnapshot]);

  const job = status?.job ?? null;
  const anyRunning = job?.status === 'running';
  const stopping = jobState.stopping;
  const opBusy = jobState.mutating;

  const matchesModel = (j: TuneJob | null) =>
    !!j && (!model || j.models.some((m) => m.model === model || m.base === model) || (j.models.length === 0 && j.model === model));

  const mine = matchesModel(job) ? job : null;
  const otherRunning = !mine && anyRunning;
  const shownJob = anyRunning ? job : mine;
  const finished = !!shownJob && ['passed', 'done', 'failed', 'cancelled', 'canceled', 'interrupted'].includes(shownJob.status);
  const resumable = !!shownJob && ['failed', 'cancelled', 'canceled', 'interrupted'].includes(shownJob.status) && shownJob.models.length > 0;

  // Locked by server rule whenever this model sits unfinished in an active or resumable job.
  const settingsLocked = !!model && !!job && (anyRunning || ['failed', 'cancelled', 'canceled', 'interrupted'].includes(job.status))
    && (job.modelDetails.length > 0
      ? job.modelDetails.some((m) => (m.model === model || m.base === model) && m.status !== 'passed')
      : job.model === model);

  // A tune writes its own settings over what stands in the engine's file. So a start is offered only while the server itself says
  // that it leaves hand-made settings alone, and never for a model it skips.
  const canStart = mayTune(untuned, [model]);
  const jobModels = shownJob ? [...new Set([shownJob.model, ...shownJob.models.flatMap((m) => [m.base, m.model])].filter((m): m is string => !!m))] : [];
  const canResume = jobModels.length > 0 && mayTune(untuned, jobModels);
  // A question already open is taken back when the server's answer changes meanwhile (the send asks once more itself).
  const stillAllowed = !confirming || (
    confirming.kind === 'restore'
      ? (confirming.isLong
        ? !!longSnapshot && longSnapshot.model === confirming.model && longSnapshot.model === status?.longId && !anyRunning
        : status?.hasPreTuneSnapshot === true && !anyRunning)
      : confirming.kind === 'resume'
        ? canResume
        : confirming.kind === 'start-untuned'
          ? !!untuned && mayTune(untuned, confirming.models) && sameModelSet(untuned.models, confirming.models)
          : mayTune(untuned, [confirming.model])
  );
  useEffect(() => { if (!stillAllowed && !opBusy) setConfirming(null); }, [stillAllowed, opBusy]);

  const maxSeconds = modes ? modes[mode].maxSeconds : 1800;
  const rawSeconds = secondsByMode[mode].trim();
  const parsedSeconds = Number(rawSeconds);
  const secondsValid = !modes || (/^\d+$/.test(rawSeconds) && parsedSeconds >= MIN_SECONDS && parsedSeconds <= maxSeconds);

  const withJob = (nextJob: TuneJob | null): TuneStatus => ({
    job: nextJob,
    history: status?.history ?? [],
    longId: status?.longId ?? '',
    longHistory: status?.longHistory ?? [],
    settings: status?.settings ?? null,
    kvCandidates: status?.kvCandidates ?? [],
    modes: status?.modes ?? null,
    hasPreTuneSnapshot: status?.hasPreTuneSnapshot ?? false,
    preTuneSnapshotSavedAt: status?.preTuneSnapshotSavedAt ?? null,
    preTuneSnapshotError: status?.preTuneSnapshotError ?? false,
  });

  const onToggleQ5 = async (nextAllow: boolean) => {
    if (!model || savingSettings || opBusy || settingsLocked) return;
    setSavingSettings(true);
    setSettingsNotice(null);
    try {
      const updated = await jobState.runAction(async () => {
        const res = await saveAutotuneSettings(model, nextAllow);
        return { result: res, next: res };
      });
      if (!mountedRef.current) return;
      // Only say "Saved" when the server returned what the user chose; otherwise report what holds.
      if (updated.settings?.allowQ5Kv === nextAllow) {
        setSettingsNotice({ ok: true, text: t('engine.tune.settingsSaved') });
      } else {
        const holds = updated.settings?.allowQ5Kv ? t('engine.tune.q5On') : t('engine.tune.q5Off');
        setSettingsNotice({ ok: false, text: t('engine.tune.settingsKept', { state: holds }) });
      }
    } catch (e) {
      if (!mountedRef.current) return;
      setSettingsNotice({ ok: false, text: autotuneErrorMessage(e, t('engine.tune.settingsFailed'), t) });
    } finally {
      if (mountedRef.current) setSavingSettings(false);
    }
  };

  const runConfirmed = async () => {
    if (!confirming || opBusy || confirmBusyRef.current || !stillAllowed) return;
    confirmBusyRef.current = true;
    const action = confirming;
    setOpNotice(null);
    setSettingsNotice(null);
    setRestoreNotice(null);
    if (action.kind === 'restore') {
      setRestoringTarget(action.model);
      try {
        const res = await jobState.runAction(async () => {
          const out = await restoreTune(action.model);
          if (out.restored && status) {
            // Clear the consumed snapshot immediately on 200 so a transient refresh failure never leaves a dead row.
            const nextStatus: TuneStatus = action.isLong
              ? { ...status, longHistory: [] }
              : { ...status, hasPreTuneSnapshot: false, preTuneSnapshotSavedAt: null, preTuneSnapshotError: false, history: [] };
            return { result: out, next: nextStatus };
          }
          return { result: out, keepState: true };
        });
        if (!mountedRef.current) return;
        setConfirming(null);
        if (res.restored) {
          if (action.isLong) setLongSnapshot(null);
          setRestoreNotice({ ok: true, text: t('engine.tune.restoreDone') });
          void jobState.refresh();
          void loadUntuned();
          if (longId) void loadLongSnapshot(longId);
          notifyModelsChanged();
        } else {
          setRestoreNotice({ ok: false, text: t('engine.tune.restoreUncertain') });
          void jobState.refresh();
          void loadUntuned();
          if (longId) void loadLongSnapshot(longId);
        }
      } catch (e) {
        if (!mountedRef.current) return;
        setConfirming(null);
        if (e instanceof EngineAccessError && e.status === 409) {
          setRestoreNotice({ ok: false, text: t('engine.tune.restoreBusy') });
          void jobState.refresh();
          void loadUntuned();
          if (longId) void loadLongSnapshot(longId);
        } else if (e instanceof EngineAccessError && (e.status === 401 || e.status === 403)) {
          setRestoreNotice({ ok: false, text: t('engine.tune.errForbidden') });
        } else if (e instanceof EngineAccessError && e.status >= 400 && e.status < 500) {
          // 4xx refusals occur before models.ini is written; the server confirmed nothing changed.
          setRestoreNotice({ ok: false, text: t('engine.tune.restoreFailedUnchanged') });
          if (e.status === 404) {
            if (action.isLong) setLongSnapshot(null);
            void jobState.refresh();
            void loadUntuned();
            if (longId) void loadLongSnapshot(longId);
          }
        } else {
          // 5xx or lost connection after the request started: never claim nothing changed; read again.
          setRestoreNotice({ ok: false, text: t('engine.tune.restoreUncertain') });
          void jobState.refresh();
          void loadUntuned();
          if (longId) void loadLongSnapshot(longId);
        }
      } finally {
        confirmBusyRef.current = false;
        if (mountedRef.current) setRestoringTarget(null);
      }
      return;
    }
    try {
      await jobState.runStart(async () => {
        const nextJob = action.kind === 'start-single'
          ? await startAutotune({
            model: action.model,
            confirmPause: true,
            ...(modes ? { mode: action.mode, promptBudgetSeconds: action.seconds } : {}),
          })
          : action.kind === 'start-untuned'
            ? await startAutotune({ untuned: true, expectedModels: action.models, confirmPause: true })
            : await resumeAutotune(jobModels);
        return withJob(nextJob);
      });
      if (!mountedRef.current) return;
      setConfirming(null);
      setOpNotice({ ok: true, text: action.kind === 'resume' ? t('engine.tune.resumed') : t('engine.tune.started') });
    } catch (e) {
      if (!mountedRef.current) return;
      setConfirming(null);
      if (e instanceof UntunedListChangedError) {
        void loadUntuned();
      }
      setOpNotice({
        ok: false,
        text: autotuneErrorMessage(e, action.kind === 'resume' ? t('engine.tune.resumeFailed') : t('engine.tune.startFailed'), t),
      });
    } finally {
      confirmBusyRef.current = false;
    }
  };

  const onCancel = async () => {
    if (opBusy || stopping || !anyRunning) return;
    setOpNotice(null);
    try {
      const next = await jobState.runStop(async () => withJob(await cancelAutotune()));
      if (!mountedRef.current) return;
      if (next?.job?.status === 'running') {
        setOpNotice({ ok: true, text: t('engine.tune.cancelRequested') });
      }
    } catch (e) {
      if (!mountedRef.current) return;
      setOpNotice({ ok: false, text: autotuneErrorMessage(e, t('engine.tune.cancelFailed'), t) });
    }
  };

  const onClear = async () => {
    if (opBusy || anyRunning || !finished) return;
    setOpNotice(null);
    try {
      const res = await jobState.runAction(async () => {
        const cleared = await clearAutotune();
        return {
          result: cleared,
          ...(cleared.cleared ? { next: withJob(null) } : { keepState: true }),
        };
      });
      if (!mountedRef.current) return;
      if (res.cleared) {
        setOpNotice({ ok: true, text: t('engine.tune.dismissed') });
        void loadUntuned();
      } else {
        setOpNotice({ ok: false, text: t('engine.tune.dismissFailed') });
      }
    } catch (e) {
      if (!mountedRef.current) return;
      setOpNotice({ ok: false, text: autotuneErrorMessage(e, t('engine.tune.dismissFailed'), t) });
    }
  };

  if (jobState.loading && !status && !jobState.unavailable && !jobState.initialError) {
    return <p className="px-1 py-4 text-sm text-fg-subtle">{t('engine.tune.reading')}</p>;
  }
  if (jobState.unavailable) {
    return <p data-tune-unavailable="" className="px-1 py-4 text-sm text-fg-subtle">{t('engine.tune.notAvailable')}</p>;
  }
  if (jobState.initialError && !status) {
    return (
      <div role="alert" className="flex flex-wrap items-center gap-2 rounded-lg bg-surface px-3 py-3 text-sm text-danger">
        <span>{autotuneErrorMessage(jobState.initialError, t('engine.tune.loadFailed'), t)}</span>
        <Button size="sm" variant="outline" className="min-h-touch" onClick={() => void jobState.refresh({ showLoading: true })}>{t('common.tryAgain')}</Button>
      </div>
    );
  }

  const history = status?.history ?? [];
  const longHistory = status?.longHistory ?? [];
  const activeHistory = mode === 'long' && longHistory.length > 0 ? longHistory : history;
  const shownPhase = shownJob && shownJob.steps.length === 0 ? phaseLabel(shownJob.phase, t) : '';
  const snapshotWhen = status?.preTuneSnapshotSavedAt ? formatDateTime(status.preTuneSnapshotSavedAt) : '';
  const longSnapshotWhen = longSnapshot?.savedAt ? formatDateTime(longSnapshot.savedAt) : '';
  const keepsBeforeStart = untuned?.skipsHandTuned === true;
  const isLongSelected = !!modes && mode === 'long';

  return (
    <div className="flex flex-col gap-4" data-autotune-panel="">
      {/* 1. Untuned models discovery & bulk start */}
      {!untunedUnavailable && (untuned ? untuned.skipsHandTuned : !!untunedError) && (
        <Card data-autotune-untuned="" className="bg-field/50">
          <CardHeader className="flex flex-wrap items-center justify-between gap-2">
            <CardTitle>{t('engine.tune.untunedTitle')}</CardTitle>
            <Button
              type="button"
              size="sm"
              variant="ghost"
              className="min-h-touch"
              data-autotune-scan=""
              disabled={untunedLoading || opBusy}
              onClick={() => void loadUntuned()}
            >
              <RefreshCw className={cn('mr-1.5 size-3.5', untunedLoading && 'motion-safe:animate-spin')} aria-hidden />
              {untunedLoading ? t('engine.tune.scanning') : t('engine.tune.scanAgain')}
            </Button>
          </CardHeader>
          {untunedLoading && !untuned && <p className="text-xs text-fg-subtle">{t('engine.tune.scanning')}</p>}
          {untunedError && <p role="alert" className="text-xs text-danger">{untunedError}</p>}
          {untuned && (
            <div className="flex flex-col gap-2">
              {untuned.models.length === 0 ? (
                <p data-autotune-untuned-empty="" className="text-xs text-fg-subtle">{t('engine.tune.untunedAllDone')}</p>
              ) : (
                <>
                  <p className="text-xs text-fg-muted">{t.plural('engine.tune.untunedCount', untuned.models.length)}</p>
                  <ul className="flex flex-wrap gap-1.5" aria-label={t('engine.tune.untunedTitle')}>
                    {untuned.models.map((name) => (
                      <li key={name} className="max-w-full truncate rounded-md bg-field px-2 py-1 font-mono text-xs text-fg" title={name}>{name}</li>
                    ))}
                  </ul>
                  {!anyRunning && (
                    <div className="flex flex-col gap-2">
                      {keepsBeforeStart && (
                        <p data-autotune-kept-note="" className="text-xs text-fg-muted">{t('engine.tune.keptBeforeStart')}</p>
                      )}
                      <div>
                        <Button
                          type="button"
                          size="sm"
                          variant="outline"
                          className="min-h-touch"
                          data-autotune-start-untuned=""
                          disabled={opBusy || restoring}
                          onClick={() => { setOpNotice(null); setConfirming({ kind: 'start-untuned', models: [...untuned.models] }); }}
                        >
                          {t('engine.tune.tuneUntuned')}
                        </Button>
                      </div>
                    </div>
                  )}
                </>
              )}
              {untuned.skipped.length > 0 && (
                <div className="pt-1">
                  <button
                    type="button"
                    aria-expanded={showSkipped}
                    onClick={() => setShowSkipped((v) => !v)}
                    className="flex min-h-touch items-center gap-1 text-xs text-fg-subtle hover:text-fg focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
                  >
                    {showSkipped ? <ChevronDown className="size-3.5" aria-hidden /> : <ChevronRight className="size-3.5" aria-hidden />}
                    {t.plural('engine.tune.skippedCount', untuned.skipped.length)}
                  </button>
                  {showSkipped && (
                    <ul className="mt-1 flex flex-col gap-1 rounded-md bg-field/60 p-2 text-xs text-fg-muted">
                      {untuned.skipped.map((s) => (
                        <li key={s.model} className="flex flex-wrap justify-between gap-x-2">
                          <span className="truncate font-mono text-fg" title={s.model}>{s.model}</span>
                          <span className="text-fg-subtle">{skipReasonText(s.reason, t)}</span>
                        </li>
                      ))}
                    </ul>
                  )}
                </div>
              )}
            </div>
          )}
        </Card>
      )}

      {/* 2. Per-model Auto-Tune status, controls, settings, history */}
      <Card className="bg-field/50">
        <CardHeader className="flex flex-wrap items-center justify-between gap-2">
          <CardTitle className="min-w-0 break-words">
            {t('engine.tune.title')}{model ? ` · ${model}` : ''}
          </CardTitle>
          {shownJob && (
            <Badge variant={statusBadgeVariant(shownJob.status)} data-autotune-status={shownJob.status}>
              {stopping && anyRunning ? t('engine.tune.stopping') : statusWord(shownJob.status, t)}
            </Badge>
          )}
        </CardHeader>

        {!shownJob && <p className="text-sm text-fg-subtle">{t('engine.tune.none')}</p>}

        {shownJob && (
          <div className="flex flex-col gap-3 rounded-lg bg-field/60 p-3" data-autotune-job="">
            <div className="flex flex-wrap items-center justify-between gap-2">
              <div className="min-w-0 flex-1 text-sm text-fg">
                <p className="font-medium break-words">
                  {stopping && anyRunning
                    ? t('engine.tune.stopping')
                    : otherRunning
                      ? (shownJob.model ? t('engine.tune.otherModelNamed', { model: shownJob.model }) : t('engine.tune.otherModel'))
                      : statusWord(shownJob.status, t)}
                  {shownPhase ? ` · ${shownPhase}` : ''}
                </p>
                {shownJob.queueProgress && shownJob.queueProgress.total > 1 && (
                  <p className="text-xs tabular-nums text-fg-muted">
                    {t('engine.tune.queueProgress', {
                      done: formatCount(shownJob.queueProgress.done, undefined, 0),
                      total: formatCount(shownJob.queueProgress.total, undefined, 0),
                    })}
                  </p>
                )}
              </div>
              <div className="flex flex-wrap items-center gap-2">
                {anyRunning && (
                  <Button
                    type="button"
                    size="sm"
                    variant="destructive"
                    className="min-h-touch"
                    data-autotune-cancel=""
                    disabled={opBusy || stopping}
                    onClick={() => void onCancel()}
                  >
                    {stopping ? t('engine.tune.stopping') : t('engine.tune.stop')}
                  </Button>
                )}
                {!anyRunning && resumable && canResume && (
                  <Button
                    type="button"
                    size="sm"
                    variant="outline"
                    className="min-h-touch"
                    data-autotune-resume=""
                    disabled={opBusy || restoring}
                    onClick={() => { setOpNotice(null); setConfirming({ kind: 'resume', model: shownJob.model, mode: shownJob.mode }); }}
                  >
                    {t('engine.tune.resume')}
                  </Button>
                )}
                {!anyRunning && finished && (
                  <Button
                    type="button"
                    size="sm"
                    variant="ghost"
                    className="min-h-touch"
                    data-autotune-clear=""
                    disabled={opBusy}
                    onClick={() => void onClear()}
                  >
                    {t('engine.tune.dismiss')}
                  </Button>
                )}
              </div>
            </div>

            {jobState.connectionLost && (anyRunning || stopping) && (
              <p role="alert" data-autotune-connection-lost="" className="rounded-md bg-warning/10 px-2.5 py-1.5 text-xs text-warning">
                {t('engine.tune.connectionLost')}
              </p>
            )}

            {shownJob.error && (
              <p role="alert" className="text-xs text-danger">{t('engine.tune.problem')}</p>
            )}

            {shownJob.steps.length > 0 && (
              <div className="flex flex-col gap-1.5">
                {shownJob.steps.map((st, i) => (
                  <div key={`${i}-${st.id}`} className="flex items-center gap-2 text-xs">
                    {st.status === 'done' || st.status === 'passed' ? <CheckCircle2 className="size-4 shrink-0 text-success" aria-hidden />
                      : st.status === 'running' ? <Loader2 className="size-4 shrink-0 text-brand motion-safe:animate-spin" aria-hidden />
                      : <Circle className="size-4 shrink-0 text-fg-subtle" aria-hidden />}
                    <span className={cn('min-w-0 break-words', st.status === 'pending' && 'text-fg-muted')}>{st.label}</span>
                  </div>
                ))}
              </div>
            )}
          </div>
        )}

        {/* Quiet pre-tune snapshot row ("Put back my settings") */}
        {model && status?.hasPreTuneSnapshot && (
          <div
            data-autotune-restore-row=""
            className="flex flex-col items-start gap-2 rounded-lg bg-field/60 px-3 py-2.5 text-xs sm:flex-row sm:items-center sm:justify-between"
          >
            <p className="min-w-0 flex-1 break-words text-fg-muted">
              {snapshotWhen
                ? t('engine.tune.restoreKeptAt', { when: snapshotWhen })
                : t('engine.tune.restoreKept')}
            </p>
            <Button
              type="button"
              size="sm"
              variant="outline"
              className="h-auto min-h-touch max-w-full whitespace-normal py-2 text-center sm:shrink-0"
              data-autotune-restore=""
              disabled={opBusy || restoring || anyRunning}
              onClick={() => { setRestoreNotice(null); setOpNotice(null); setConfirming({ kind: 'restore', model, when: snapshotWhen, isLong: false }); }}
            >
              {restoringTarget === model ? t('engine.tune.restoring') : t('engine.tune.restoreButton')}
            </Button>
          </div>
        )}
        {/* Quiet pre-tune snapshot row for the separate long version (`longId`) */}
        {model && longSnapshot && longSnapshot.model === status?.longId && (
          <div
            data-autotune-restore-long-row=""
            className="flex flex-col items-start gap-2 rounded-lg bg-field/60 px-3 py-2.5 text-xs sm:flex-row sm:items-center sm:justify-between"
          >
            <p className="min-w-0 flex-1 break-words text-fg-muted">
              {longSnapshotWhen
                ? t('engine.tune.restoreLongKeptAt', { when: longSnapshotWhen })
                : t('engine.tune.restoreLongKept')}
            </p>
            <Button
              type="button"
              size="sm"
              variant="outline"
              className="h-auto min-h-touch max-w-full whitespace-normal py-2 text-center sm:shrink-0"
              data-autotune-restore-long=""
              disabled={opBusy || restoring || anyRunning}
              onClick={() => { setRestoreNotice(null); setOpNotice(null); setConfirming({ kind: 'restore', model: longSnapshot.model, when: longSnapshotWhen, isLong: true }); }}
            >
              {restoringTarget === longSnapshot.model ? t('engine.tune.restoring') : t('engine.tune.restoreButton')}
            </Button>
          </div>
        )}
        {model && !status?.hasPreTuneSnapshot && status?.preTuneSnapshotError && (
          <p role="alert" data-autotune-restore-error="" className="text-xs text-fg-muted">
            {t('engine.tune.restoreUnreadable')}
          </p>
        )}
        {restoreNotice && (
          <p role={restoreNotice.ok ? 'status' : 'alert'} data-autotune-restore-notice="" className={cn('text-xs', restoreNotice.ok ? 'text-fg-muted' : 'text-danger')}>
            {restoreNotice.text}
          </p>
        )}

        {/* Per-model Q5 KV cache setting */}
        {model && status?.settings && (
          <div className="flex flex-col gap-2 border-t border-border pt-3" data-autotune-settings="">
            <div className="flex flex-col gap-2 sm:flex-row sm:items-start sm:justify-between sm:gap-3">
              <label htmlFor={q5Id} className="flex min-h-touch min-w-0 flex-1 cursor-pointer items-start gap-2.5 py-1 text-xs">
                <input
                  id={q5Id}
                  type="checkbox"
                  data-autotune-q5=""
                  checked={status.settings.allowQ5Kv}
                  disabled={savingSettings || opBusy || settingsLocked}
                  onChange={(e) => void onToggleQ5(e.target.checked)}
                  className="mt-0.5 size-4 shrink-0 accent-brand"
                />
                <span className="flex min-w-0 flex-col gap-0.5">
                  <span className="font-medium text-fg">{t('engine.tune.allowQ5')}</span>
                  <span className="text-fg-subtle">
                    {t('engine.tune.allowQ5Help')}
                    {settingsLocked ? ` ${t('engine.tune.allowQ5Locked')}` : ''}
                  </span>
                </span>
              </label>
              {status.kvCandidates.length > 0 && (
                <span className="shrink-0 pl-6 font-mono text-xs text-fg-subtle sm:pl-0" data-autotune-kv-list="">
                  {status.kvCandidates.join(', ')}
                </span>
              )}
            </div>
            {settingsNotice && (
              <p role={settingsNotice.ok ? 'status' : 'alert'} className={cn('text-xs', settingsNotice.ok ? 'text-fg-muted' : 'text-danger')}>
                {settingsNotice.text}
              </p>
            )}
          </div>
        )}

        {/* Mode, prompt time budget, and Start button (never offered while any run is active) */}
        {!anyRunning && model && untuned && !canStart && (
          <p data-autotune-hands-off="" className="border-t border-border pt-3 text-sm text-fg-muted">{handsOffMessage(untuned, model, t)}</p>
        )}
        {!anyRunning && model && canStart && (
          <div className="flex flex-col gap-3 border-t border-border pt-3" data-autotune-start-controls="">
            {keepsBeforeStart && (
              isLongSelected
                ? <p data-autotune-long-note="" className="text-xs text-fg-muted">{t('engine.tune.longSeparateNote')}</p>
                : <p data-autotune-kept-note="" className="text-xs text-fg-muted">{t('engine.tune.keptBeforeStart')}</p>
            )}
            {modes && (
              <div className="flex flex-col gap-3 sm:flex-row sm:items-end">
                <div className="flex flex-col gap-1">
                  <span className="text-xs text-fg-muted">{t('engine.tune.modeLabel')}</span>
                  <div role="group" aria-label={t('engine.tune.modeLabel')} className="inline-flex flex-wrap self-start rounded-lg bg-field p-0.5 text-xs">
                    {(['fast', 'long'] as const).map((m) => (
                      <button
                        key={m}
                        type="button"
                        data-autotune-mode={m}
                        aria-pressed={mode === m}
                        disabled={opBusy}
                        onClick={() => setMode(m)}
                        className={cn(
                          'min-h-touch rounded-md px-3 py-1 transition-colors duration-instant focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring',
                          mode === m ? 'bg-selected font-medium text-fg' : 'text-fg-muted hover:text-fg',
                        )}
                      >
                        {m === 'fast' ? t('engine.tune.modeFast') : t('engine.tune.modeLong')}
                      </button>
                    ))}
                  </div>
                </div>
                <label htmlFor={budgetId} className="flex min-w-0 flex-col gap-1 text-xs text-fg-muted">
                  {t('engine.tune.budgetLabel', { min: String(MIN_SECONDS), max: String(maxSeconds) })}
                  <input
                    id={budgetId}
                    type="number"
                    inputMode="numeric"
                    min={MIN_SECONDS}
                    max={maxSeconds}
                    step={1}
                    value={secondsByMode[mode]}
                    data-autotune-budget=""
                    disabled={opBusy}
                    aria-invalid={!secondsValid || undefined}
                    onChange={(e) => setSecondsByMode((prev) => ({ ...prev, [mode]: e.target.value }))}
                    className="min-h-touch w-36 rounded-md bg-field px-2.5 text-sm text-fg outline-none focus-visible:ring-2 focus-visible:ring-brand tabular-nums"
                  />
                </label>
              </div>
            )}
            {modes && !secondsValid && (
              <p role="alert" className="text-xs text-danger">
                {t('engine.tune.budgetInvalid', { min: String(MIN_SECONDS), max: String(maxSeconds) })}
              </p>
            )}
            <div className="flex flex-wrap items-center gap-2">
              <Button
                type="button"
                size="sm"
                className="min-h-touch"
                data-autotune-start=""
                disabled={opBusy || restoring || !secondsValid}
                onClick={() => {
                  setOpNotice(null);
                  setConfirming({ kind: 'start-single', model, mode, seconds: modes ? parsedSeconds : undefined });
                }}
              >
                {t('engine.tune.start')}
              </Button>
            </div>
          </div>
        )}

        {opNotice && (
          <p role={opNotice.ok ? 'status' : 'alert'} className={cn('text-xs', opNotice.ok ? 'text-fg-muted' : 'text-danger')}>
            {opNotice.text}
          </p>
        )}

        {/* History */}
        {activeHistory.length > 0 && (
          <div className="flex flex-col gap-1 border-t border-border pt-3">
            <h3 className="text-xs text-fg-subtle">{t('engine.tune.earlier')}</h3>
            {activeHistory.slice(0, 3).map((h) => (
              <span key={h.at} className="flex flex-wrap items-baseline justify-between gap-x-3 gap-y-0.5 text-sm text-fg-muted">
                <span className="min-w-0 break-words">{h.specLabel || t('engine.tune.fallback')}</span>
                <span className="shrink-0 font-mono text-xs tabular-nums">
                  {h.generation != null ? t('engine.tune.tokS', { n: formatFixed(h.generation, 1) }) : ''}
                  {h.at ? ` · ${formatDay(h.at)}` : ''}
                </span>
              </span>
            ))}
          </div>
        )}
      </Card>

      {/* One-step confirmation dialog (GPU/chat-pause for starts/resume; brief reload pause for restore) */}
      <AlertDialog open={!!confirming} onOpenChange={(o) => { if (!o && !opBusy) setConfirming(null); }}>
        <AlertDialogContent>
          <AlertDialogHeader>
            <AlertDialogTitle className="break-words">
              {dialogAction?.kind === 'restore'
                ? t('engine.tune.restoreConfirmTitle', { model: dialogAction.model })
                : dialogAction?.kind === 'resume'
                  ? t('engine.tune.confirmResumeTitle')
                  : dialogAction?.kind === 'start-untuned'
                    ? t('engine.tune.confirmUntunedTitle')
                    : t('engine.tune.confirmStartTitle', { model: dialogAction?.kind === 'start-single' ? dialogAction.model : model })}
            </AlertDialogTitle>
            <AlertDialogDescription>
              {dialogAction?.kind === 'restore'
                ? (dialogAction.when
                  ? t('engine.tune.restoreConfirmBodyAt', { when: dialogAction.when })
                  : t('engine.tune.restoreConfirmBody'))
                : dialogAction?.kind === 'resume'
                  ? t('engine.tune.confirmResumeBody')
                  : dialogAction?.kind === 'start-untuned'
                    ? t.plural('engine.tune.confirmUntunedBody', dialogAction.models.length, { models: formatList(dialogAction.models) })
                    : t('engine.tune.confirmStartBody', { model: dialogAction?.kind === 'start-single' ? dialogAction.model : model })}
            </AlertDialogDescription>
            {dialogAction && dialogAction.kind !== 'restore' && keepsBeforeStart && (
              <p className="text-xs text-fg-muted">
                {(dialogAction.kind === 'start-single' && dialogAction.mode === 'long') || (dialogAction.kind === 'resume' && dialogAction.mode === 'long')
                  ? t('engine.tune.longSeparateNote')
                  : t('engine.tune.keptBeforeStart')}
              </p>
            )}
          </AlertDialogHeader>
          <AlertDialogFooter className="flex-wrap">
            <AlertDialogCancel disabled={opBusy}>{t('common.cancel')}</AlertDialogCancel>
            <AlertDialogAction
              className={buttonVariants({ variant: 'default' })}
              data-autotune-confirm-go=""
              data-autotune-confirm-kind={dialogAction?.kind}
              disabled={opBusy}
              onClick={(e) => { e.preventDefault(); void runConfirmed(); }}
            >
              {dialogAction?.kind === 'restore'
                ? (opBusy ? t('engine.tune.restoring') : t('engine.tune.restoreConfirmGo'))
                : opBusy
                  ? t('engine.tune.starting')
                  : dialogAction?.kind === 'resume'
                    ? t('engine.tune.resumeConfirm')
                    : t('engine.tune.startConfirm')}
            </AlertDialogAction>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>
    </div>
  );
}
