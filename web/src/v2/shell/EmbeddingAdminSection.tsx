// Settings > Engine > Embedding model (admin only, Piece C #10).
// - When the embedding service is managed (shared with the Diary) or has no dedicated external
//   address, this section is read-only: it shows the active model, whether it answers, and why it
//   cannot be changed here. No switch and no turn-off are offered.
// - When projects has its own external embedding address (not managed), offers the projects-only
//   choose / re-index / switch / cancel / rollback / finish flow (scope: 'projects' only), backed
//   by useServerJob so lost connections are reported while polling and Cancel stay available.

import { useCallback, useContext, useEffect, useId, useState } from 'react';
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
  cancelEmbeddingNext, embeddingErrorKey, embeddingProgressPct, embeddingServedOptions,
  externalEmbeddingBaseUrl, fetchEmbeddingStatus, finishEmbeddingMigration, rollbackEmbeddingSwitch,
  startEmbeddingNext, switchEmbeddingToNext, type EmbeddingAdminStatus, type EmbeddingHeldCode,
  type EmbeddingLastPass, type EmbeddingOption,
} from '../data/admin-services-api';
import { useServerJob } from '../data/server-job';
import { SessionContext } from '../data/session';
import { useT, type V2Key } from '../i18n';
import { formatCount, formatPct } from '../i18n/format';
import '../i18n/common';
import '../i18n/settings';
import { cn } from '../lib/utils';
import { Section } from './settings-ui';

const POLL_MS = 3000;
const HIDDEN_POLL_MS = 12000;

interface LoadedEmbedding {
  status: EmbeddingAdminStatus;
  assignment: ServiceAssignment | undefined;
}

type ConfirmAction =
  | { kind: 'start'; option: EmbeddingOption; baseUrl: string }
  | { kind: 'switch'; nextModel: string }
  | { kind: 'cancel'; nextModel: string }
  | { kind: 'rollback'; previousModel: string }
  | { kind: 'finish'; previousModel: string };

export function EmbeddingAdminSection() {
  const session = useContext(SessionContext);
  if (!session || session.user.role !== 'admin') return null;
  return <EmbeddingAdminBody />;
}

function stateBadge(
  status: EmbeddingAdminStatus,
  assignment: ServiceAssignment | undefined,
  readOnly: boolean,
): { key: V2Key; variant: 'default' | 'success' | 'brand' | 'destructive' | 'outline' | 'warning' } {
  const managedOff = status.service?.managed && !status.service.enabled;
  if (status.projects.damaged) return { key: 'settings.embed.stateDamaged', variant: 'destructive' };
  if (readOnly) {
    if (status.service?.stale) return { key: 'settings.embed.stateNotAnswering', variant: 'warning' };
    if (managedOff || assignment?.state === 'off') return { key: 'settings.embed.stateOff', variant: 'outline' };
    if (assignment?.state === 'missing') return { key: 'settings.embed.stateMissing', variant: 'warning' };
    if (assignment?.state === 'unloaded') return { key: 'settings.embed.stateUnloaded', variant: 'outline' };
    return { key: 'settings.embed.stateAnswering', variant: 'success' };
  }
  if (status.projects.next) return { key: 'settings.embed.stateReindexing', variant: 'warning' };
  if (status.projects.previous) return { key: 'settings.embed.stateSwitched', variant: 'brand' };
  if (assignment?.state === 'off') return { key: 'settings.embed.stateOff', variant: 'outline' };
  if (assignment?.state === 'missing') return { key: 'settings.embed.stateMissing', variant: 'warning' };
  if (assignment?.state === 'unloaded') return { key: 'settings.embed.stateUnloaded', variant: 'outline' };
  return { key: 'settings.embed.stateActive', variant: 'success' };
}

function heldReasonKey(code: EmbeddingHeldCode): V2Key {
  if (code === 'modelNotServed') return 'settings.embed.heldNotServed';
  if (code === 'endpointUnverified') return 'settings.embed.heldUnverified';
  return 'settings.embed.heldOther';
}

function lastPassNoteKey(pass: EmbeddingLastPass | null): V2Key | null {
  if (!pass) return null;
  if (pass.hasError || pass.failed > 0) return 'settings.embed.lastPassError';
  if (pass.aborted) return 'settings.embed.lastPassAborted';
  if (pass.refused > 0) return 'settings.embed.lastPassRefused';
  return null;
}

function EmbeddingAdminBody() {
  const t = useT();
  const uid = useId();
  const [selected, setSelected] = useState('');
  const [confirm, setConfirm] = useState<ConfirmAction | null>(null);
  const [dialogOpen, setDialogOpen] = useState(false);
  const [feedback, setFeedback] = useState<{ ok: boolean; key: V2Key } | null>(null);

  const readState = useCallback(async (): Promise<LoadedEmbedding> => {
    const [status, assign] = await Promise.all([
      fetchEmbeddingStatus(),
      fetchAssignments().catch(() => null),
    ]);
    const assignment = assign?.services.find((s) => s.id === 'embedding');
    return { status, assignment };
  }, []);

  const isRunning = useCallback((loaded: LoadedEmbedding | null): boolean => {
    if (!loaded) return false;
    const ext = externalEmbeddingBaseUrl(loaded.status, loaded.assignment);
    if (!ext) return false;
    return Boolean(loaded.status.projects.next && !loaded.status.projects.coverage.next?.ready);
  }, []);

  const job = useServerJob<LoadedEmbedding>({
    read: readState,
    isRunning,
    pollMs: POLL_MS,
    hiddenPollMs: HIDDEN_POLL_MS,
  });

  const loaded = job.data;
  const activeModel = loaded?.status.projects.active?.model ?? loaded?.assignment?.model ?? null;
  const options = embeddingServedOptions(loaded?.assignment, activeModel);

  useEffect(() => {
    setSelected((prev) => (prev && options.some((o) => o.model === prev) ? prev : options[0]?.model ?? ''));
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [loaded?.assignment, activeModel]);

  const openConfirm = (action: ConfirmAction) => {
    setConfirm(action);
    setDialogOpen(true);
  };

  const runMutation = async (
    fn: () => Promise<Partial<EmbeddingAdminStatus>>,
    okKey: V2Key,
  ) => {
    if (job.mutating) return;
    setFeedback(null);
    try {
      await job.runAction(async () => {
        const reply = await fn();
        notifyModelsChanged();
        const fresh = await readState().catch(() => {
          if (!loaded) return null;
          return {
            status: {
              projects: reply.projects ?? loaded.status.projects,
              service: 'service' in reply ? (reply.service ?? null) : loaded.status.service,
            },
            assignment: loaded.assignment,
          };
        });
        return { result: reply, next: fresh ?? undefined };
      });
      setFeedback({ ok: true, key: okKey });
    } catch (err) {
      setFeedback({ ok: false, key: embeddingErrorKey(err) });
      void job.refresh();
    }
  };

  const executeConfirm = () => {
    const action = confirm;
    setDialogOpen(false);
    if (!action || !loaded) return;
    if (action.kind === 'start') {
      void runMutation(
        () => startEmbeddingNext(action.option, action.baseUrl),
        'settings.embed.doneStarted',
      );
    } else if (action.kind === 'switch') {
      void runMutation(() => switchEmbeddingToNext(), 'settings.embed.doneSwitched');
    } else if (action.kind === 'cancel') {
      void runMutation(() => cancelEmbeddingNext(), 'settings.embed.doneCancelled');
    } else if (action.kind === 'rollback') {
      void runMutation(() => rollbackEmbeddingSwitch(), 'settings.embed.doneRolledBack');
    } else if (action.kind === 'finish') {
      void runMutation(() => finishEmbeddingMigration(), 'settings.embed.doneFinished');
    }
  };

  if (job.loading && !loaded) {
    return (
      <Section title={t('settings.embed.title')} hint={t('settings.embed.hint')}>
        <p role="status" className="text-xs text-fg-muted">{t('common.loading')}</p>
      </Section>
    );
  }

  if (job.initialError && !loaded) {
    return (
      <Section title={t('settings.embed.title')} hint={t('settings.embed.hint')}>
        <div className="flex flex-wrap items-center gap-2">
          <p role="alert" className="text-xs text-danger">{t(embeddingErrorKey(job.initialError))}</p>
          <Button type="button" size="sm" variant="secondary" className="min-h-touch" onClick={() => void job.refresh({ showLoading: true })}>
            {t('common.tryAgain')}
          </Button>
        </div>
      </Section>
    );
  }

  if (!loaded) return null;

  const { status, assignment } = loaded;
  const { projects, service } = status;
  const externalBaseUrl = externalEmbeddingBaseUrl(status, assignment);
  const readOnly = externalBaseUrl === null;
  const isOff = Boolean(service?.managed && !service.enabled) || assignment?.state === 'off';
  const locked = projects.source === 'locked';
  const damaged = projects.damaged;
  const badge = stateBadge(status, assignment, readOnly);
  const busy = job.mutating;
  const chosenOption = options.find((o) => o.model === selected) ?? null;
  const canStart = !readOnly && !busy && !locked && !damaged && !projects.next && !projects.previous && chosenOption !== null;
  const nextCov = projects.coverage.next;
  const pct = embeddingProgressPct(nextCov);
  const canSwitchNow = Boolean(!readOnly && projects.next && nextCov?.ready && !busy && !damaged && !locked);
  const selectId = `${uid}-embedding-next`;
  const lastPassKey = lastPassNoteKey(projects.lastPass);
  const isStalled = Boolean(
    projects.next &&
    !nextCov?.ready &&
    !projects.running &&
    !projects.stale &&
    !projects.nextHeldCode &&
    projects.nextServed !== false,
  );

  const confirmCopy = (): { title: string; body: string; cta: string; destructive: boolean } | null => {
    if (!confirm) return null;
    switch (confirm.kind) {
      case 'start':
        return {
          title: t('settings.embed.confirmStartTitle', { model: modelDisplayName(confirm.option.model) }),
          body: t('settings.embed.confirmStartBody'),
          cta: t('settings.embed.confirmStartAction'),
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
                : activeModel
                  ? modelDisplayName(activeModel)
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
              onClick={() => void job.refresh()}
            >
              <RefreshCw aria-hidden strokeWidth={1.75} className="size-4" />
              {t('settings.embed.refresh')}
            </Button>
          </div>
        </div>

        {job.connectionLost && (
          <p role="status" data-embedding-connection-lost="" className="rounded-md bg-warning/10 p-2.5 text-xs text-warning">
            {t('settings.embed.connectionLost')}
          </p>
        )}

        {damaged && <p role="alert" className="rounded-md bg-danger/10 p-2.5 text-xs text-danger">{t('settings.embed.errDamaged')}</p>}

        {/* Managed or shared embedding service: read-only status + plain explanation */}
        {readOnly && (
          <p data-embedding-managed-note="" className="break-words text-xs text-fg-muted">
            {t('settings.embed.managedSharedNote')}
          </p>
        )}

        {!readOnly && locked && <p className="text-xs text-fg-muted">{t('settings.embed.lockedNote')}</p>}

        {/* External projects-only re-indexing state (projects.next is set) */}
        {!readOnly && projects.next && (
          <div data-embedding-progress="" className="flex min-w-0 flex-col gap-2.5 rounded-md bg-field p-3">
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
                value={pct}
                max={100}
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
            {projects.running && <p className="text-xs text-fg-muted">{t('settings.embed.workerRunning')}</p>}
            {projects.stale && <p role="status" data-embedding-stale="" className="text-xs text-fg-muted">{t('settings.embed.workerStale')}</p>}
            {projects.nextHeldCode && (
              <p role="status" data-embedding-held="" className="text-xs text-warning">
                {t(heldReasonKey(projects.nextHeldCode))}
              </p>
            )}
            {projects.nextServed === false && !projects.nextHeldCode && (
              <p role="alert" className="text-xs text-warning">{t('settings.embed.nextNotServed')}</p>
            )}
            {isStalled && (
              <p role="status" data-embedding-stalled="" className="text-xs text-warning">
                {t('settings.embed.workerStalled')}
              </p>
            )}
            {lastPassKey && (
              <p role="status" data-embedding-last-pass="" className="text-xs text-warning">
                {t(lastPassKey)}
              </p>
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
                className="min-h-touch bg-surface text-fg hover:bg-hover"
                disabled={busy || locked || damaged}
                data-embedding-cancel=""
                onClick={() => openConfirm({ kind: 'cancel', nextModel: projects.next!.model })}
              >
                {t('settings.embed.cancelNextBtn')}
              </Button>
            </div>
            {!nextCov?.ready && (
              <p className="text-xs text-fg-muted">{t('settings.embed.switchWaitHint')}</p>
            )}
          </div>
        )}

        {/* External projects-only post-switch rollback / finish state */}
        {!readOnly && !projects.next && projects.previous && (
          <div data-embedding-previous="" className="flex min-w-0 flex-col gap-2.5 rounded-md bg-field p-3">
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
                className="min-h-touch bg-surface text-fg hover:bg-hover"
                disabled={busy || locked || damaged}
                data-embedding-rollback=""
                onClick={() => openConfirm({ kind: 'rollback', previousModel: projects.previous!.model })}
              >
                {t('settings.embed.rollbackBtn')}
              </Button>
            </div>
          </div>
        )}

        {/* External projects-only idle state: pick next embedding model */}
        {!readOnly && !projects.next && !projects.previous && !damaged && !locked && (
          <div className="flex min-w-0 flex-col gap-2.5">
            {options.length === 0 ? (
              <p className="text-xs text-fg-muted">{t('settings.embed.noOptions')}</p>
            ) : (
              <>
                <label htmlFor={selectId} className="text-xs text-fg-muted">
                  {t('settings.embed.pickNext')}
                </label>
                <div className="flex min-w-0 flex-wrap items-center gap-2">
                  <select
                    id={selectId}
                    data-embedding-select=""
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
                    onClick={() => {
                      if (chosenOption && externalBaseUrl) {
                        openConfirm({ kind: 'start', option: chosenOption, baseUrl: externalBaseUrl });
                      }
                    }}
                  >
                    {busy ? t('settings.embed.working') : t('settings.embed.chooseNextBtn')}
                  </Button>
                </div>
                <p className="break-words text-xs text-fg-subtle">{t('settings.embed.reindexWarning')}</p>
              </>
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
