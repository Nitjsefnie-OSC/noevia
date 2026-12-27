// Settings > Engine > Embedding model (admin only, Piece C #10).
// Covers choosing a next model (set-next / service-switch), tracking real server-reported
// re-index progress, switching, rolling back / cancelling, finishing, and turning off a managed service.
// Never touches Diary embedding state (all non-service actions use scope: 'projects') and never
// reads or displays the Diary half of /api/embedding.

import { useCallback, useContext, useEffect, useId, useRef, useState } from 'react';
import { RefreshCw } from 'lucide-react';
import { fetchAssignments, type ServiceAssignment } from '../../shared/models/assignments';
import { modelDisplayName } from '../../shared/model-display-name';
import { notifyModelsChanged } from '../../shared/models-changed';
import { Badge } from '../components/ui/badge';
import { Button, buttonVariants } from '../components/ui/button';
import { Progress } from '../components/ui/progress';
import {
  AlertDialog, AlertDialogAction, AlertDialogCancel, AlertDialogContent, AlertDialogDescription,
  AlertDialogFooter, AlertDialogHeader, AlertDialogTitle,
} from '../components/ui/alert-dialog';
import {
  cancelEmbeddingNext, embeddingErrorKey, embeddingServedOptions, fetchEmbeddingStatus,
  finishEmbeddingMigration, rollbackEmbeddingSwitch, startEmbeddingNext, switchEmbeddingToNext,
  turnOffEmbeddingService, type EmbeddingAdminStatus, type EmbeddingOption,
} from '../data/admin-services-api';
import { SessionContext } from '../data/session';
import { useT, type V2Key } from '../i18n';
import { formatCount, formatPct } from '../i18n/format';
import '../i18n/common';
import '../i18n/settings';
import { cn } from '../lib/utils';
import { Section } from './settings-ui';

const POLL_MS = 4000;

type ConfirmAction =
  | { kind: 'start'; option: EmbeddingOption; fromOff: boolean }
  | { kind: 'switch'; nextModel: string }
  | { kind: 'cancel'; nextModel: string }
  | { kind: 'rollback'; previousModel: string }
  | { kind: 'finish'; previousModel: string }
  | { kind: 'off' };

export function EmbeddingAdminSection() {
  const session = useContext(SessionContext);
  if (!session || session.user.role !== 'admin') return null;
  return <EmbeddingAdminBody />;
}

function stateBadge(
  status: EmbeddingAdminStatus,
  assignment: ServiceAssignment | undefined,
): { key: V2Key; variant: 'default' | 'success' | 'brand' | 'destructive' | 'outline' | 'warning' } {
  const managedOff = status.service?.managed && !status.service.enabled;
  if (status.projects.damaged) return { key: 'settings.embed.stateDamaged', variant: 'destructive' };
  if (status.projects.next) return { key: 'settings.embed.stateReindexing', variant: 'warning' };
  if (status.projects.previous) return { key: 'settings.embed.stateSwitched', variant: 'brand' };
  if (managedOff || assignment?.state === 'off') return { key: 'settings.embed.stateOff', variant: 'outline' };
  if (assignment?.state === 'missing') return { key: 'settings.embed.stateMissing', variant: 'warning' };
  if (assignment?.state === 'unloaded') return { key: 'settings.embed.stateUnloaded', variant: 'outline' };
  return { key: 'settings.embed.stateActive', variant: 'success' };
}

function EmbeddingAdminBody() {
  const t = useT();
  const uid = useId();
  const [status, setStatus] = useState<EmbeddingAdminStatus | null>(null);
  const [assignment, setAssignment] = useState<ServiceAssignment | undefined>(undefined);
  const [loading, setLoading] = useState(true);
  const [loadError, setLoadError] = useState<V2Key | null>(null);
  const [selected, setSelected] = useState('');
  const [busy, setBusy] = useState(false);
  const busyRef = useRef(false);
  const [confirm, setConfirm] = useState<ConfirmAction | null>(null);
  const [dialogOpen, setDialogOpen] = useState(false);
  const [feedback, setFeedback] = useState<{ ok: boolean; key: V2Key } | null>(null);
  const seqRef = useRef(0);

  const openConfirm = (action: ConfirmAction) => {
    setConfirm(action);
    setDialogOpen(true);
  };

  const load = useCallback(async (quiet = false) => {
    const mine = ++seqRef.current;
    if (!quiet) { setLoading(true); setLoadError(null); }
    try {
      const [emb, assign] = await Promise.all([
        fetchEmbeddingStatus(),
        fetchAssignments().catch(() => null),
      ]);
      if (mine !== seqRef.current) return;
      setStatus(emb);
      const row = assign?.services.find((s) => s.id === 'embedding');
      setAssignment(row);
      const opts = embeddingServedOptions(row);
      setSelected((prev) => (prev && opts.some((o) => o.model === prev) ? prev : opts[0]?.model ?? ''));
      setLoadError(null);
    } catch (err) {
      if (mine !== seqRef.current) return;
      if (!quiet) setLoadError(embeddingErrorKey(err));
    } finally {
      if (mine === seqRef.current && !quiet) setLoading(false);
    }
  }, []);

  useEffect(() => {
    void load(false);
    return () => { seqRef.current += 1; };
  }, [load]);

  // Gently poll real server progress while a re-index is active and not yet ready.
  const polling = Boolean(status?.projects.next && !status.projects.coverage.next?.ready);
  useEffect(() => {
    if (!polling) return;
    const id = window.setInterval(() => {
      if (typeof document !== 'undefined' && document.hidden) return;
      if (!busyRef.current) void load(true);
    }, POLL_MS);
    return () => window.clearInterval(id);
  }, [polling, load]);

  const runAction = async (fn: () => Promise<Partial<EmbeddingAdminStatus>>, okKey: V2Key) => {
    if (busyRef.current) return;
    busyRef.current = true;
    setBusy(true);
    setFeedback(null);
    try {
      const reply = await fn();
      // Apply what the server returned immediately, then refresh full state from server.
      setStatus((prev) => (prev
        ? {
            projects: reply.projects ?? prev.projects,
            service: 'service' in reply ? (reply.service ?? null) : prev.service,
          }
        : prev));
      notifyModelsChanged();
      await load(true);
      setFeedback({ ok: true, key: okKey });
    } catch (err) {
      setFeedback({ ok: false, key: embeddingErrorKey(err) });
      await load(true);
    } finally {
      busyRef.current = false;
      setBusy(false);
    }
  };

  const executeConfirm = () => {
    const action = confirm;
    setDialogOpen(false);
    if (!action || !status) return;
    const managed = Boolean(status.service?.managed || assignment?.managed);
    if (action.kind === 'start') {
      void runAction(
        () => startEmbeddingNext(action.option, { managed, baseUrl: assignment?.baseUrl ?? status.projects.active?.baseUrl }),
        action.fromOff ? 'settings.embed.doneTurnedOn' : 'settings.embed.doneStarted',
      );
    } else if (action.kind === 'switch') {
      void runAction(() => switchEmbeddingToNext(), 'settings.embed.doneSwitched');
    } else if (action.kind === 'cancel') {
      void runAction(() => cancelEmbeddingNext(), 'settings.embed.doneCancelled');
    } else if (action.kind === 'rollback') {
      void runAction(() => rollbackEmbeddingSwitch(), 'settings.embed.doneRolledBack');
    } else if (action.kind === 'finish') {
      void runAction(() => finishEmbeddingMigration(), 'settings.embed.doneFinished');
    } else if (action.kind === 'off') {
      void runAction(() => turnOffEmbeddingService(), 'settings.embed.doneTurnedOff');
    }
  };

  if (loading && !status) {
    return (
      <Section title={t('settings.embed.title')} hint={t('settings.embed.hint')}>
        <p role="status" className="text-xs text-fg-muted">{t('common.loading')}</p>
      </Section>
    );
  }

  if (loadError && !status) {
    return (
      <Section title={t('settings.embed.title')} hint={t('settings.embed.hint')}>
        <div className="flex flex-wrap items-center gap-2">
          <p role="alert" className="text-xs text-danger">{t(loadError)}</p>
          <Button type="button" size="sm" variant="secondary" className="min-h-touch" onClick={() => void load(false)}>
            {t('common.tryAgain')}
          </Button>
        </div>
      </Section>
    );
  }

  if (!status) return null;

  const { projects, service } = status;
  const managed = Boolean(service?.managed || assignment?.managed);
  const isOff = Boolean(service?.managed && !service.enabled) || assignment?.state === 'off';
  const locked = projects.source === 'locked';
  const damaged = projects.damaged;
  const badge = stateBadge(status, assignment);
  const options = embeddingServedOptions(assignment);
  const chosenOption = options.find((o) => o.model === selected) ?? null;
  const canStart = !busy && !locked && !damaged && !projects.next && !projects.previous && chosenOption !== null;
  const canTurnOff = managed && !isOff && !projects.next && !projects.previous && !damaged && !locked;
  const nextCov = projects.coverage.next;
  const pct = nextCov && nextCov.chunks > 0 ? Math.min(100, Math.round((nextCov.vectors / nextCov.chunks) * 100)) : 0;
  const canSwitchNow = Boolean(projects.next && nextCov?.ready && !busy && !damaged && !locked);
  const selectId = `${uid}-embedding-next`;

  const confirmCopy = (): { title: string; body: string; cta: string; destructive: boolean } | null => {
    if (!confirm) return null;
    switch (confirm.kind) {
      case 'start':
        return {
          title: t(confirm.fromOff ? 'settings.embed.confirmOnTitle' : 'settings.embed.confirmStartTitle', { model: modelDisplayName(confirm.option.model) }),
          body: t(confirm.fromOff ? 'settings.embed.confirmOnBody' : 'settings.embed.confirmStartBody'),
          cta: t(confirm.fromOff ? 'settings.embed.confirmOnAction' : 'settings.embed.confirmStartAction'),
          destructive: false,
        };
      case 'switch':
        return {
          title: t('settings.embed.confirmSwitchTitle', { model: modelDisplayName(confirm.nextModel) }),
          body: t('settings.embed.confirmSwitchBody'),
          cta: t('settings.embed.switchBtn'),
          destructive: false,
        };
      case 'cancel':
        return {
          title: t('settings.embed.confirmCancelTitle'),
          body: t('settings.embed.confirmCancelBody', { model: modelDisplayName(confirm.nextModel) }),
          cta: t('settings.embed.cancelNextBtn'),
          destructive: true,
        };
      case 'rollback':
        return {
          title: t('settings.embed.confirmRollbackTitle', { model: modelDisplayName(confirm.previousModel) }),
          body: t('settings.embed.confirmRollbackBody'),
          cta: t('settings.embed.rollbackBtn'),
          destructive: false,
        };
      case 'finish':
        return {
          title: t('settings.embed.confirmFinishTitle'),
          body: t('settings.embed.confirmFinishBody', { model: modelDisplayName(confirm.previousModel) }),
          cta: t('settings.embed.finishBtn'),
          destructive: true,
        };
      case 'off':
        return {
          title: t('settings.embed.confirmOffTitle'),
          body: t('settings.embed.confirmOffBody'),
          cta: t('settings.embed.turnOffBtn'),
          destructive: true,
        };
    }
  };
  const dlg = confirmCopy();

  return (
    <Section title={t('settings.embed.title')} hint={t('settings.embed.hint')}>
      <div data-admin-embedding="" className="flex min-w-0 flex-col gap-3 rounded-lg bg-surface p-3.5">
        <div className="flex min-w-0 flex-wrap items-center justify-between gap-2">
          <div className="flex min-w-0 flex-col gap-0.5">
            <span className="text-xs text-fg-muted">{t('settings.embed.currentLabel')}</span>
            <span data-embedding-active="" className="break-words text-sm font-medium text-fg">
              {isOff
                ? t('settings.embed.offValue')
                : projects.active?.model
                  ? modelDisplayName(projects.active.model)
                  : t('settings.embed.noneActive')}
            </span>
          </div>
          <div className="flex flex-wrap items-center gap-2">
            <Badge variant={badge.variant} data-embedding-state="">{t(badge.key)}</Badge>
            <Button
              type="button"
              size="sm"
              variant="ghost"
              className="min-h-touch"
              disabled={busy}
              data-embedding-refresh=""
              aria-label={t('settings.embed.refresh')}
              onClick={() => void load(false)}
            >
              <RefreshCw aria-hidden strokeWidth={1.75} className="size-4" />
              {t('settings.embed.refresh')}
            </Button>
          </div>
        </div>

        {damaged && <p role="alert" className="rounded-md bg-danger/10 p-2.5 text-xs text-danger">{t('settings.embed.errDamaged')}</p>}
        {locked && <p className="text-xs text-fg-muted">{t('settings.embed.lockedNote')}</p>}

        {/* Active re-indexing state (projects.next is set) */}
        {projects.next && (
          <div data-embedding-progress="" className="flex min-w-0 flex-col gap-2.5 rounded-md border border-border bg-field p-3">
            <div className="flex min-w-0 flex-wrap items-baseline justify-between gap-2">
              <span className="break-words text-sm font-medium text-fg">
                {t('settings.embed.nextTarget', { model: modelDisplayName(projects.next.model) })}
              </span>
              {nextCov && nextCov.chunks > 0 && (
                <span data-embedding-pct="" className="text-xs font-medium text-fg-muted">
                  {formatPct(pct, t.locale)}
                </span>
              )}
            </div>

            {nextCov && nextCov.chunks > 0 && (
              <Progress
                value={nextCov.vectors}
                max={nextCov.chunks}
                aria-label={t('settings.embed.progressAria')}
              />
            )}

            <p data-embedding-counts="" className="break-words text-xs text-fg-muted">
              {nextCov
                ? nextCov.chunks > 0
                  ? t.plural('settings.embed.progressCounts', nextCov.indexes, {
                      done: formatCount(nextCov.vectors, t.locale, 0),
                      total: formatCount(nextCov.chunks, t.locale, 0),
                    })
                  : nextCov.ready
                    ? t('settings.embed.progressReadyEmpty')
                    : t('settings.embed.progressWaiting')
                : t('settings.embed.progressWaiting')}
            </p>

            {nextCov && nextCov.unavailable > 0 && (
              <p role="status" className="text-xs text-warning">
                {t.plural('settings.embed.unavailableIndexes', nextCov.unavailable)}
              </p>
            )}
            {projects.running && <p className="text-xs text-fg-subtle">{t('settings.embed.workerRunning')}</p>}
            {projects.stale && <p className="text-xs text-fg-subtle">{t('settings.embed.workerStale')}</p>}
            {projects.nextServed === false && (
              <p role="alert" className="text-xs text-warning">{t('settings.embed.nextNotServed')}</p>
            )}

            <div className="flex flex-wrap items-center gap-2 pt-1">
              <Button
                type="button"
                size="sm"
                className="min-h-touch"
                disabled={!canSwitchNow}
                data-embedding-switch=""
                onClick={() => openConfirm({ kind: 'switch', nextModel: projects.next!.model })}
              >
                {t('settings.embed.switchBtn')}
              </Button>
              <Button
                type="button"
                size="sm"
                variant="outline"
                className="min-h-touch border border-border bg-surface text-fg hover:bg-hover"
                disabled={busy || locked || damaged}
                data-embedding-cancel=""
                onClick={() => openConfirm({ kind: 'cancel', nextModel: projects.next!.model })}
              >
                {t('settings.embed.cancelNextBtn')}
              </Button>
            </div>
            {!nextCov?.ready && (
              <p className="text-xs text-fg-subtle">{t('settings.embed.switchWaitHint')}</p>
            )}
          </div>
        )}

        {/* Post-switch rollback / finish state (projects.previous is kept) */}
        {!projects.next && projects.previous && (
          <div data-embedding-previous="" className="flex min-w-0 flex-col gap-2.5 rounded-md border border-border bg-field p-3">
            <p className="break-words text-sm text-fg">
              {t('settings.embed.previousKept', { model: modelDisplayName(projects.previous.model) })}
            </p>
            <p className="break-words text-xs text-fg-muted">{t('settings.embed.previousHint')}</p>
            <div className="flex flex-wrap items-center gap-2 pt-1">
              <Button
                type="button"
                size="sm"
                className="min-h-touch"
                disabled={busy || locked || damaged}
                data-embedding-finish=""
                onClick={() => openConfirm({ kind: 'finish', previousModel: projects.previous!.model })}
              >
                {t('settings.embed.finishBtn')}
              </Button>
              <Button
                type="button"
                size="sm"
                variant="outline"
                className="min-h-touch border border-border bg-surface text-fg hover:bg-hover"
                disabled={busy || locked || damaged}
                data-embedding-rollback=""
                onClick={() => openConfirm({ kind: 'rollback', previousModel: projects.previous!.model })}
              >
                {t('settings.embed.rollbackBtn')}
              </Button>
            </div>
          </div>
        )}

        {/* Idle state: pick next embedding model or turn managed service off */}
        {!projects.next && !projects.previous && !damaged && !locked && (
          <div className="flex min-w-0 flex-col gap-2.5">
            {options.length === 0 ? (
              <p className="text-xs text-fg-muted">{t('settings.embed.noOptions')}</p>
            ) : (
              <>
                <label htmlFor={selectId} className="text-xs text-fg-muted">
                  {t(isOff ? 'settings.embed.pickToTurnOn' : 'settings.embed.pickNext')}
                </label>
                <div className="flex min-w-0 flex-wrap items-center gap-2">
                  <select
                    id={selectId}
                    value={selected}
                    disabled={busy}
                    onChange={(e) => { setSelected(e.target.value); setFeedback(null); }}
                    className="min-h-touch min-w-0 flex-1 basis-48 rounded-md bg-field px-2.5 text-sm text-fg outline-none focus-visible:ring-2 focus-visible:ring-brand disabled:opacity-60"
                  >
                    {options.map((o) => (
                      <option key={o.model} value={o.model}>{modelDisplayName(o.model)}</option>
                    ))}
                  </select>
                  <Button
                    type="button"
                    size="sm"
                    variant="secondary"
                    className="min-h-touch"
                    disabled={!canStart}
                    data-embedding-start=""
                    onClick={() => { if (chosenOption) openConfirm({ kind: 'start', option: chosenOption, fromOff: isOff }); }}
                  >
                    {busy ? t('settings.embed.working') : t(isOff ? 'settings.embed.turnOnBtn' : 'settings.embed.chooseNextBtn')}
                  </Button>
                </div>
                <p className="break-words text-xs text-fg-subtle">{t('settings.embed.reindexWarning')}</p>
              </>
            )}

            {canTurnOff && (
              <div className="flex flex-wrap items-center justify-between gap-2 border-t border-border pt-2.5">
                <span className="min-w-0 flex-1 break-words text-xs text-fg-muted">{t('settings.embed.turnOffHint')}</span>
                <Button
                  type="button"
                  size="sm"
                  variant="outline"
                  className="min-h-touch border border-danger/30 bg-danger/10 text-danger hover:bg-danger/20"
                  disabled={busy}
                  data-embedding-off=""
                  onClick={() => openConfirm({ kind: 'off' })}
                >
                  {t('settings.embed.turnOffBtn')}
                </Button>
              </div>
            )}
          </div>
        )}

        {feedback && (
          <p
            role={feedback.ok ? 'status' : 'alert'}
            data-embedding-feedback=""
            className={cn('break-words text-xs', feedback.ok ? 'text-fg-muted' : 'text-danger')}
          >
            {t(feedback.key)}
          </p>
        )}
      </div>

      <AlertDialog open={dialogOpen && dlg !== null} onOpenChange={setDialogOpen}>
        <AlertDialogContent>
          <AlertDialogHeader>
            <AlertDialogTitle>{dlg?.title}</AlertDialogTitle>
            <AlertDialogDescription>{dlg?.body}</AlertDialogDescription>
          </AlertDialogHeader>
          <AlertDialogFooter>
            <AlertDialogCancel className="min-h-touch">{t('common.cancel')}</AlertDialogCancel>
            <AlertDialogAction
              className={cn(dlg?.destructive ? buttonVariants({ variant: 'destructive' }) : undefined, 'min-h-touch')}
              onClick={executeConfirm}
            >
              {dlg?.cta}
            </AlertDialogAction>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>
    </Section>
  );
}
