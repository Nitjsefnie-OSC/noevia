import { useCallback, useEffect, useMemo, useRef, useState, type FormEvent } from 'react';
import {
  Archive,
  ArchiveRestore,
  ArrowLeft,
  CheckCircle2,
  Circle,
  Download,
  Eye,
  FilePlus2,
  FileText,
  Hash,
  Loader2,
  Paperclip,
  RotateCw,
  SendHorizontal,
  ShieldAlert,
  Square,
  TriangleAlert,
  Wrench,
  XCircle,
} from 'lucide-react';
import { Badge } from '../components/ui/badge';
import { AgentApprovalArgs, splitApprovalDetail } from '../components/AgentApprovalArgs';
import { Button } from '../components/ui/button';
import { Input } from '../components/ui/input';
import { Column } from '../shell/SurfaceLayout';
import { go, goPath } from '../shell/routes';
import { useNavFacts } from '../shell/nav-facts';
import {
  AGENTS_CHANGED,
  fetchRunDetail,
  fetchRunOutputText,
  steerAgentRun,
  type ApprovalState,
} from '../data/agents-api';
import type { AgentTask, TaskLink, TaskState } from '../data/agents-types';
import {
  formatRedactedArgForDisplay,
  MAX_STEER_CHARS,
  runOutputDownloadUrl,
  stepProgressSummary,
  type RunDetailPayload,
  type RunOutputArtifact,
} from '../lib/run-detail-model';
import { bytesText } from '../lib/spaces-model';
import { createPage, listSpaces } from '../../shared/spaces-api';
import { MarkdownPreview } from '../../shared/markdown-preview';
import { useT } from '../i18n';
import { formatClockSeconds } from '../i18n/format';
import '../i18n/agents';
import '../i18n/common';
import { RunTimeline } from './RunTimeline';

const STATE_KEY = {
  running: 'agents.state.running',
  'needs-input': 'agents.state.needsInput',
  queued: 'agents.state.queued',
  done: 'agents.state.done',
  failed: 'agents.state.failed',
  cancelled: 'agents.state.cancelled',
  interrupted: 'agents.state.interrupted',
} as const satisfies Record<TaskState, string>;

/** The parts of a feed item the result page reads. */
export interface RunDetailFeedItem {
  id: string;
  kind: 'briefing' | 'alert' | 'update' | 'approval';
  runId?: string;
  when: string;
  title: string;
  points?: string[];
  body?: string;
  source?: string;
  agent?: string;
  action?: string;
  detail?: string;
  arguments?: string;
  approval?: { id: string; state: ApprovalState };
  links?: TaskLink[];
}

function RunDetailApprovalCard({
  item,
  onDecide,
}: {
  item: RunDetailFeedItem;
  onDecide?: (approvalId: string, choice: 'approve' | 'reject') => Promise<ApprovalState>;
}) {
  const t = useT();
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [decided, setDecided] = useState<ApprovalState | null>(null);
  const state = decided ?? item.approval?.state ?? 'open';
  const parsed = splitApprovalDetail(item.detail, item.arguments);

  const submit = async (choice: 'approve' | 'reject') => {
    if (!onDecide) return;
    const approvalId = item.approval?.id ?? item.id;
    setBusy(true);
    setError(null);
    try {
      const next = await onDecide(approvalId, choice);
      setDecided(next);
    } catch (e) {
      setError(e instanceof Error ? e.message : t('agents.decisionFailed'));
    } finally {
      setBusy(false);
    }
  };

  return (
    <div data-run-approval-card={item.id} className="flex min-w-0 flex-col gap-2 rounded-xl bg-surface p-4">
      <p className="whitespace-pre-wrap break-words text-fg">
        {[item.agent, item.action, parsed.reason].filter(Boolean).join(' · ')}
      </p>
      <AgentApprovalArgs args={parsed.args} />
      {error && <p role="alert" className="text-xs text-danger">{error}</p>}
      {item.approval && (
        <div className="flex flex-wrap items-center gap-2 pt-1">
          {state === 'open' && onDecide ? (
            <>
              <button
                type="button"
                data-agent-action="approve"
                className="btn sm ink"
                disabled={busy}
                onClick={() => void submit('approve')}
              >
                {t('agents.approve')}
              </button>
              <button
                type="button"
                data-agent-action="deny"
                className="btn sm ghost"
                disabled={busy}
                onClick={() => void submit('reject')}
              >
                {t('agents.deny')}
              </button>
            </>
          ) : (
            <Badge variant={state === 'approved' ? 'success' : state === 'rejected' ? 'destructive' : 'outline'}>
              {state === 'approved' ? t('agents.approved') : state === 'rejected' ? t('agents.rejected') : t('agents.expired')}
            </Badge>
          )}
        </div>
      )}
    </div>
  );
}

function asTaskState(s: string | undefined): TaskState | null {
  if (
    s === 'running'
    || s === 'needs-input'
    || s === 'queued'
    || s === 'done'
    || s === 'failed'
    || s === 'cancelled'
    || s === 'interrupted'
  ) {
    return s;
  }
  return null;
}

/**
 * #/agents/tasks/<run>: one run in full (D6).
 * Reads live detail from `GET /api/agents/runs/{id}`: step progress, mid-run steering
 * (`POST /api/agents/runs/{id}/steer`, with honest past-cutoff state), persisted output artifacts
 * (Markdown preview, Download, Save to Space), redacted tool-call log (with `Diary (hidden)`),
 * uploaded attachments, feed result items, and audit timeline.
 */
export function RunDetail({
  id,
  runs,
  feedItems,
  loading,
  refresh,
  onOpen,
  onCancelRun,
  onArchiveRun,
  onDecideApproval,
}: {
  id: string;
  runs: AgentTask[];
  feedItems: RunDetailFeedItem[];
  loading: boolean;
  /** Reads the lists again. */
  refresh: () => Promise<void>;
  onOpen: (id: string) => void;
  onCancelRun?: (id: string) => Promise<void>;
  onArchiveRun?: (id: string, archived?: boolean) => Promise<void>;
  onDecideApproval?: (approvalId: string, choice: 'approve' | 'reject') => Promise<ApprovalState>;
}) {
  const t = useT();
  const facts = useNavFacts();
  const run = runs.find((r) => r.id === id) ?? null;
  const items = feedItems.filter((f) => f.runId === id || f.id === id);

  const [detail, setDetail] = useState<RunDetailPayload | null>(null);
  const [detailSettledId, setDetailSettledId] = useState<string | null>(null);
  const runEpochRef = useRef(0);
  const detailSeqRef = useRef(0);
  const detailAbortRef = useRef<AbortController | null>(null);
  const prevRunStateRef = useRef<{ id: string; state: string | undefined }>({ id, state: run?.state });
  const currentRunStateRef = useRef<string | undefined>(run?.state);
  currentRunStateRef.current = run?.state;

  // Mid-run steering state
  const [steerText, setSteerText] = useState('');
  const [steerBusy, setSteerBusy] = useState(false);
  const [steerFeedback, setSteerFeedback] = useState<{ tone: 'ok' | 'warn' | 'err'; text: string } | null>(null);

  // Output preview + Save to Space state
  const [previewName, setPreviewName] = useState<string | null>(null);
  const [previewBody, setPreviewBody] = useState<string | null>(null);
  const [previewLoading, setPreviewLoading] = useState(false);
  const [previewError, setPreviewError] = useState<string | null>(null);
  const previewSeqRef = useRef(0);
  const previewAbortRef = useRef<AbortController | null>(null);
  const [savingName, setSavingName] = useState<string | null>(null);
  const [savedNames, setSavedNames] = useState<Record<string, { spaceId: string; pageId: string }>>({});
  const [saveError, setSaveError] = useState<string | null>(null);

  // Action busy & error state (Cancel / Archive)
  const [actionBusy, setActionBusy] = useState(false);
  const [actionError, setActionError] = useState<string | null>(null);

  const loadDetail = useCallback(async () => {
    const seq = ++detailSeqRef.current;
    detailAbortRef.current?.abort();
    const ac = new AbortController();
    detailAbortRef.current = ac;
    try {
      const got = await fetchRunDetail(id, ac.signal);
      if (ac.signal.aborted || seq !== detailSeqRef.current) return;
      setDetail(got);
      setDetailSettledId(id);
    } catch {
      if (ac.signal.aborted || seq !== detailSeqRef.current) return;
      setDetailSettledId(id);
    }
  }, [id]);

  useEffect(() => {
    runEpochRef.current += 1;
    setDetail(null);
    setDetailSettledId(null);
    setSteerText('');
    setSteerBusy(false);
    setSteerFeedback(null);
    setPreviewName(null);
    setPreviewBody(null);
    setPreviewLoading(false);
    setPreviewError(null);
    setSavingName(null);
    setSavedNames({});
    setSaveError(null);
    setActionBusy(false);
    setActionError(null);
    prevRunStateRef.current = { id, state: currentRunStateRef.current };
    void loadDetail();
    return () => {
      runEpochRef.current += 1;
      detailSeqRef.current += 1;
      detailAbortRef.current?.abort();
      previewSeqRef.current += 1;
      previewAbortRef.current?.abort();
    };
  }, [id, loadDetail]);

  // Refresh run detail only when the same run's state actually transitions.
  useEffect(() => {
    const prev = prevRunStateRef.current;
    prevRunStateRef.current = { id, state: run?.state };
    if (prev.id === id && prev.state !== run?.state && run?.state) {
      void loadDetail();
    }
  }, [id, run?.state, loadDetail]);

  useEffect(() => {
    if (typeof window === 'undefined') return undefined;
    const onChanged = () => { void loadDetail(); };
    window.addEventListener(AGENTS_CHANGED, onChanged);
    return () => window.removeEventListener(AGENTS_CHANGED, onChanged);
  }, [loadDetail]);

  const missing = !run && !detail && items.length === 0;
  const [checkedId, setCheckedId] = useState<string | null>(null);
  const askedFor = useRef<string | null>(null);
  useEffect(() => {
    if (!missing || loading || askedFor.current === id) return;
    askedFor.current = id;
    void refresh().catch(() => undefined).finally(() => setCheckedId(id));
  }, [missing, loading, id, refresh]);
  const reading = loading || detailSettledId !== id || (missing && checkedId !== id);

  const effectiveState = asTaskState(detail?.state) ?? run?.state ?? null;
  const title = detail?.title || items[0]?.title || run?.title || '';
  const when = items[0]?.when ?? run?.elapsed ?? '';
  const channel = detail?.channel || run?.channel || '';
  const isCustomChannel = Boolean(channel && channel !== 'tasks' && channel !== 'brief');
  const isActive = effectiveState === 'queued' || effectiveState === 'running' || effectiveState === 'needs-input';
  const progress = useMemo(() => stepProgressSummary(detail?.steps ?? []), [detail?.steps]);

  const openOutputPreview = async (artifact: RunOutputArtifact) => {
    if (previewName === artifact.name && previewBody !== null && !previewError) {
      previewSeqRef.current += 1;
      previewAbortRef.current?.abort();
      setPreviewName(null);
      setPreviewBody(null);
      setPreviewLoading(false);
      setPreviewError(null);
      return;
    }
    const seq = ++previewSeqRef.current;
    previewAbortRef.current?.abort();
    const ac = new AbortController();
    previewAbortRef.current = ac;
    setPreviewName(artifact.name);
    setPreviewBody(null);
    setPreviewError(null);
    setPreviewLoading(true);
    try {
      const text = await fetchRunOutputText(id, artifact.name, ac.signal);
      if (ac.signal.aborted || seq !== previewSeqRef.current) return;
      setPreviewBody(text);
    } catch {
      if (ac.signal.aborted || seq !== previewSeqRef.current) return;
      setPreviewError(t('agents.run.outputLoadError'));
    } finally {
      if (!ac.signal.aborted && seq === previewSeqRef.current) setPreviewLoading(false);
    }
  };

  const handleSaveOutputToSpace = async (artifact: RunOutputArtifact) => {
    if (savingName !== null) return;
    const epoch = runEpochRef.current;
    const runIdAtStart = id;
    setSavingName(artifact.name);
    setSaveError(null);
    try {
      const { spaces } = await listSpaces();
      if (epoch !== runEpochRef.current) return;
      const targetSpace = spaces[0];
      if (!targetSpace) {
        setSaveError(t('agents.run.saveNoSpace'));
        return;
      }
      const content = previewName === artifact.name && previewBody !== null
        ? previewBody
        : await fetchRunOutputText(runIdAtStart, artifact.name);
      if (epoch !== runEpochRef.current) return;
      const created = await createPage(targetSpace.id, artifact.title || title || artifact.name, content);
      if (epoch !== runEpochRef.current) return;
      setSavedNames((prev) => ({ ...prev, [artifact.name]: { spaceId: targetSpace.id, pageId: created.id } }));
    } catch {
      if (epoch === runEpochRef.current) setSaveError(t('agents.run.saveFailed'));
    } finally {
      if (epoch === runEpochRef.current) setSavingName(null);
    }
  };

  const handleSteerSubmit = async (e: FormEvent) => {
    e.preventDefault();
    const clean = steerText.trim();
    if (!clean || steerBusy) return;
    const epoch = runEpochRef.current;
    const runIdAtStart = id;
    setSteerBusy(true);
    setSteerFeedback(null);
    try {
      const res = await steerAgentRun(runIdAtStart, clean);
      if (epoch !== runEpochRef.current) return;
      if (res.steerable) {
        setSteerText('');
        setSteerFeedback({ tone: 'ok', text: t('agents.run.steerQueued') });
        setDetail((prev) => (prev
          ? {
              ...prev,
              steers: prev.steers.some((s) => s.id === res.steer.id)
                ? prev.steers
                : [...prev.steers, res.steer],
            }
          : prev));
      } else if (res.reason === 'past_steerable_point') {
        setSteerFeedback({ tone: 'warn', text: t('agents.run.steerPastCutoff') });
        setDetail((prev) => (prev ? { ...prev, steerable: false } : prev));
      } else {
        setSteerFeedback({ tone: 'warn', text: t('agents.run.steerNotActive') });
        setDetail((prev) => (prev ? { ...prev, steerable: false } : prev));
      }
    } catch {
      if (epoch === runEpochRef.current) setSteerFeedback({ tone: 'err', text: t('agents.run.steerError') });
    } finally {
      if (epoch === runEpochRef.current) setSteerBusy(false);
    }
  };

  const handleCancel = async () => {
    if (!onCancelRun || actionBusy) return;
    const epoch = runEpochRef.current;
    setActionBusy(true);
    setActionError(null);
    try {
      await onCancelRun(id);
      if (epoch !== runEpochRef.current) return;
      await loadDetail();
    } catch {
      if (epoch === runEpochRef.current) setActionError(t('agents.run.actionError'));
    } finally {
      if (epoch === runEpochRef.current) setActionBusy(false);
    }
  };

  const handleArchive = async () => {
    if (!onArchiveRun || actionBusy) return;
    const epoch = runEpochRef.current;
    const nextArchived = !(detail?.archived ?? run?.archived ?? false);
    setActionBusy(true);
    setActionError(null);
    try {
      await onArchiveRun(id, nextArchived);
      if (epoch !== runEpochRef.current) return;
      await loadDetail();
    } catch {
      if (epoch === runEpochRef.current) setActionError(t('agents.run.actionError'));
    } finally {
      if (epoch === runEpochRef.current) setActionBusy(false);
    }
  };

  const showSteerSection = Boolean(
    detail && (detail.kind === 'task' && (isActive || detail.steers.length > 0)),
  );

  return (
    <Column width="composer" className="flex min-w-0 flex-col gap-6 py-8">
      <Button variant="ghost" size="sm" className="self-start phone:min-h-touch" onClick={() => go('agents')}>
        <ArrowLeft /> {t('agents.home.backHome')}
      </Button>
      {missing ? (
        <p data-run-detail-missing="" role="status" className="text-sm text-fg-muted">
          {reading ? t('agents.timeline.reading') : t('agents.run.notFound')}
        </p>
      ) : (
        <article data-run-detail={id} className="flex min-w-0 flex-col gap-5">
          <header className="flex flex-col gap-2">
            <div className="flex flex-wrap items-start justify-between gap-2">
              <h2 data-run-detail-title="" className="min-w-0 flex-1 break-words font-display text-xl">
                {title}
              </h2>
              <div className="flex flex-wrap items-center gap-1.5">
                {isActive && onCancelRun && (
                  <Button
                    type="button"
                    size="sm"
                    variant="ghost"
                    data-run-detail-cancel=""
                    disabled={actionBusy}
                    className="phone:min-h-touch"
                    onClick={() => void handleCancel()}
                  >
                    <Square className="size-3.5" aria-hidden /> {t('common.cancel')}
                  </Button>
                )}
                {!isActive && effectiveState && onArchiveRun && (
                  <Button
                    type="button"
                    size="sm"
                    variant="ghost"
                    data-run-detail-archive=""
                    disabled={actionBusy}
                    className="phone:min-h-touch"
                    onClick={() => void handleArchive()}
                  >
                    {(detail?.archived ?? run?.archived)
                      ? <><ArchiveRestore className="size-3.5" aria-hidden /> {t('agents.tasks.unarchive')}</>
                      : <><Archive className="size-3.5" aria-hidden /> {t('agents.tasks.archive')}</>}
                  </Button>
                )}
              </div>
            </div>
            <div className="flex flex-wrap items-center gap-2 text-xs text-fg-subtle">
              {effectiveState && (
                <Badge data-run-detail-state={effectiveState} variant={effectiveState === 'failed' ? 'destructive' : 'outline'}>
                  {t(STATE_KEY[effectiveState])}
                </Badge>
              )}
              {isCustomChannel && (
                <button
                  type="button"
                  data-run-detail-channel={channel}
                  onClick={() => goPath('agents', 'channels', channel)}
                  className="inline-flex max-w-40 min-h-6 phone:min-h-touch items-center gap-1 rounded-full bg-surface px-2.5 py-0.5 text-xs font-medium text-brand hover:bg-hover"
                >
                  <Hash className="size-3 shrink-0" aria-hidden />
                  <span className="truncate">{channel}</span>
                </button>
              )}
              {detail?.channelIsolated && (
                <Badge variant="outline" data-run-detail-isolated="">{t('agents.run.isolatedChannel')}</Badge>
              )}
              {detail?.model && <span className="truncate font-mono text-fg-muted">{detail.model}</span>}
              {when && <span className="tabular-nums">{when}</span>}
            </div>
            {actionError && (
              <p role="alert" data-run-detail-action-error="" className="text-xs text-danger">
                {actionError}
              </p>
            )}
          </header>

          {/* 1. Live step progress strip */}
          {detail && detail.steps.length > 0 && (
            <section
              aria-label={t('agents.run.stepsTitle')}
              data-run-detail-steps=""
              className="flex min-w-0 flex-col gap-2.5 rounded-xl bg-surface p-4"
            >
              <div className="flex flex-wrap items-center justify-between gap-2">
                <h3 className="text-xs font-medium text-fg-muted">{t('agents.run.stepsTitle')}</h3>
                <span className="text-xs tabular-nums text-fg-subtle">
                  {t('agents.run.stepsCount', { done: String(progress.done), total: String(progress.total) })}
                </span>
              </div>
              <ol className="flex flex-wrap gap-2">
                {detail.steps.map((step) => (
                  <li
                    key={step.id}
                    data-run-step={step.id}
                    data-run-step-state={step.state}
                    className="inline-flex max-w-full min-w-0 items-center gap-1.5 rounded-full bg-elevated px-2.5 py-1 text-xs"
                  >
                    {step.state === 'done' && <CheckCircle2 className="size-3.5 shrink-0 text-success" aria-hidden />}
                    {step.state === 'running' && <Loader2 className="size-3.5 shrink-0 text-brand motion-safe:animate-spin" aria-hidden />}
                    {step.state === 'failed' && <XCircle className="size-3.5 shrink-0 text-danger" aria-hidden />}
                    {step.state === 'pending' && <Circle className="size-3.5 shrink-0 text-fg-subtle" aria-hidden />}
                    <span className={step.state === 'pending' ? 'truncate text-fg-subtle' : 'truncate text-fg'}>
                      {step.label}
                    </span>
                  </li>
                ))}
              </ol>
            </section>
          )}

          {/* 2. Mid-run steering panel (honest past-cutoff handling, zero fake queueing) */}
          {showSteerSection && detail && (
            <section
              aria-label={t('agents.run.steerTitle')}
              data-run-detail-steer=""
              className="flex min-w-0 flex-col gap-3 rounded-xl bg-surface p-4"
            >
              <div className="flex flex-wrap items-center justify-between gap-2">
                <h3 className="text-xs font-medium text-fg-muted">{t('agents.run.steerTitle')}</h3>
                {isActive && (
                  <Badge variant={detail.steerable ? 'outline' : 'warning'} data-run-steer-status={detail.steerable ? 'open' : 'closed'}>
                    {detail.steerable ? t('agents.run.steerOpen') : t('agents.run.steerClosedBadge')}
                  </Badge>
                )}
              </div>

              {detail.steers.length > 0 && (
                <ul data-run-steer-list="" className="flex flex-col gap-1.5">
                  {detail.steers.map((st) => (
                    <li
                      key={st.id}
                      data-run-steer-item={st.id}
                      className="flex min-w-0 flex-wrap items-center justify-between gap-2 rounded-lg bg-elevated px-3 py-2 text-xs"
                    >
                      <span className="min-w-0 flex-1 break-words text-fg">{st.instruction}</span>
                      <Badge variant="outline">
                        {st.appliedAt !== null ? t('agents.run.steerApplied') : t('agents.run.steerPending')}
                      </Badge>
                    </li>
                  ))}
                </ul>
              )}

              {isActive && detail.steerable && (
                <form
                  data-run-steer-form=""
                  onSubmit={(e) => void handleSteerSubmit(e)}
                  className="flex flex-wrap items-center gap-2"
                >
                  <Input
                    data-run-steer-input=""
                    maxLength={MAX_STEER_CHARS}
                    value={steerText}
                    onChange={(e) => setSteerText(e.target.value)}
                    placeholder={t('agents.run.steerPlaceholder')}
                    aria-label={t('agents.run.steerPlaceholder')}
                    className="min-w-44 flex-1"
                  />
                  <button
                    type="submit"
                    data-run-steer-send=""
                    disabled={steerBusy || !steerText.trim()}
                    className="btn sm ink phone:min-h-touch"
                  >
                    <SendHorizontal className="size-3.5" aria-hidden /> {t('agents.run.steerSend')}
                  </button>
                </form>
              )}

              {isActive && !detail.steerable && (
                <p data-run-steer-closed="" className="text-xs text-fg-muted">
                  {t('agents.run.steerPastCutoff')}
                </p>
              )}

              {steerFeedback && (
                <p
                  role={steerFeedback.tone === 'err' ? 'alert' : 'status'}
                  data-run-steer-feedback={steerFeedback.tone}
                  className={
                    steerFeedback.tone === 'err'
                      ? 'text-xs text-danger'
                      : steerFeedback.tone === 'warn'
                        ? 'text-xs text-warning'
                        : 'text-xs text-success'
                  }
                >
                  {steerFeedback.text}
                </p>
              )}
            </section>
          )}

          {/* 3. Persisted Output Artifacts (Preview, Download, Save to own Space) */}
          {detail && detail.outputs.length > 0 && (
            <section
              aria-label={t('agents.run.outputsTitle')}
              data-run-detail-outputs=""
              className="flex min-w-0 flex-col gap-3 rounded-xl bg-surface p-4"
            >
              <h3 className="text-xs font-medium text-fg-muted">{t('agents.run.outputsTitle')}</h3>
              {saveError && <p role="alert" data-run-output-save-error="" className="text-xs text-danger">{saveError}</p>}
              <ul className="flex flex-col gap-2.5">
                {detail.outputs.map((out) => {
                  const isOpen = previewName === out.name;
                  const saved = savedNames[out.name];
                  return (
                    <li
                      key={out.id}
                      data-run-output-card={out.name}
                      className="flex min-w-0 flex-col gap-2 overflow-hidden rounded-lg bg-elevated p-3.5"
                    >
                      <div className="flex min-w-0 flex-wrap items-center gap-2">
                        <FileText className="size-4 shrink-0 text-brand" aria-hidden />
                        <span className="min-w-0 flex-1 truncate text-sm font-medium text-fg">{out.title}</span>
                        <Badge variant="outline" className="max-w-36 truncate font-mono">{out.name}</Badge>
                        <span className="shrink-0 text-xs tabular-nums text-fg-subtle">{bytesText(out.bytes)}</span>
                      </div>
                      {out.excerpt && !isOpen && (
                        <p className="line-clamp-2 break-words text-xs text-fg-muted">{out.excerpt}</p>
                      )}
                      <div className="flex flex-wrap items-center gap-2">
                        <button
                          type="button"
                          data-run-output-preview-btn={out.name}
                          onClick={() => void openOutputPreview(out)}
                          className="inline-flex min-h-7 phone:min-h-touch items-center gap-1 rounded-md bg-surface px-2.5 text-xs font-medium text-fg hover:bg-hover"
                        >
                          <Eye className="size-3.5" aria-hidden />
                          <span>{isOpen ? t('common.close') : t('agents.run.previewOutput')}</span>
                        </button>
                        <a
                          data-run-output-download={out.name}
                          href={runOutputDownloadUrl(id, out.name)}
                          download={out.name}
                          className="inline-flex min-h-7 phone:min-h-touch items-center gap-1 rounded-md px-2 text-xs text-fg-muted hover:bg-hover hover:text-fg"
                        >
                          <Download className="size-3.5" aria-hidden />
                          <span>{t('agents.run.downloadOutput')}</span>
                        </a>
                        {facts.spacesAvailable && (
                          saved ? (
                            <button
                              type="button"
                              data-run-output-open-space={out.name}
                              onClick={() => goPath('spaces', saved.spaceId, saved.pageId)}
                              className="ml-auto inline-flex min-h-7 phone:min-h-touch items-center gap-1 rounded-md bg-surface px-2.5 text-xs font-medium text-brand hover:bg-hover"
                            >
                              <FilePlus2 className="size-3.5" aria-hidden />
                              <span>{t('agents.run.savedToSpace')}</span>
                            </button>
                          ) : (
                            <button
                              type="button"
                              data-run-output-save={out.name}
                              disabled={savingName !== null}
                              onClick={() => void handleSaveOutputToSpace(out)}
                              className="ml-auto inline-flex min-h-7 phone:min-h-touch items-center gap-1 rounded-md bg-surface px-2.5 text-xs font-medium text-fg hover:bg-hover disabled:opacity-50"
                            >
                              <FilePlus2 className="size-3.5" aria-hidden />
                              <span>{t('agents.run.saveToSpace')}</span>
                            </button>
                          )
                        )}
                      </div>

                      {isOpen && (
                        <div
                          data-run-output-preview={out.name}
                          className="min-w-0 break-words overflow-x-auto rounded-lg bg-surface px-3.5 py-3 text-sm text-fg"
                        >
                          {previewLoading ? (
                            <p role="status" className="text-xs text-fg-muted">{t('agents.timeline.reading')}</p>
                          ) : previewError ? (
                            <div role="alert" data-run-output-preview-error="" className="flex flex-wrap items-center justify-between gap-2 text-xs text-danger">
                              <span>{previewError}</span>
                              <Button type="button" size="sm" variant="ghost" onClick={() => void openOutputPreview(out)}>
                                <RotateCw className="size-3.5" aria-hidden /> {t('common.tryAgain')}
                              </Button>
                            </div>
                          ) : previewBody !== null ? (
                            <MarkdownPreview text={previewBody} />
                          ) : null}
                        </div>
                      )}
                    </li>
                  );
                })}
              </ul>
            </section>
          )}

          {/* 4. Feed result items */}
          {items.length > 0 && (
            <section aria-label={t('agents.run.result')} data-run-detail-result="" className="flex min-w-0 flex-col gap-4">
              <h3 className="text-xs font-medium text-fg-muted">{t('agents.run.result')}</h3>
              {items.map((item) => (
                <div key={item.id} data-run-detail-item={item.kind} className="flex min-w-0 flex-col gap-2 text-sm">
                  {item.kind === 'briefing' && (
                    <ul className="flex list-disc flex-col gap-1.5 pl-5 text-fg">
                      {(item.points ?? []).map((p, i) => <li key={`${i}-${p}`} data-run-detail-point="">{p}</li>)}
                    </ul>
                  )}
                  {(item.kind === 'alert' || item.kind === 'update') && (
                    <p className="whitespace-pre-wrap break-words text-fg">
                      {item.kind === 'alert' && item.source && (
                        <span className="mr-1.5 inline-flex items-center gap-1 text-xs text-warning">
                          <TriangleAlert className="size-3" aria-hidden /> {item.source}
                        </span>
                      )}
                      {item.body}
                    </p>
                  )}
                  {item.kind === 'approval' && (
                    <RunDetailApprovalCard item={item} onDecide={onDecideApproval} />
                  )}
                  {(item.links?.length ?? 0) > 0 && (
                    <div className="flex flex-col gap-1 pt-1">
                      <span className="text-xs text-fg-subtle">{t('agents.run.links')}</span>
                      <ul className="flex flex-col gap-1">
                        {item.links!.map((l) => (
                          <li key={l.id}>
                            <button
                              type="button"
                              data-run-detail-link={l.id}
                              onClick={() => onOpen(l.id)}
                              className="inline-flex min-h-7 phone:min-h-touch items-center gap-2 text-left text-sm text-brand hover:underline"
                            >
                              <span>{l.title}</span>
                              {l.state && <Badge variant="outline">{t(STATE_KEY[l.state])}</Badge>}
                            </button>
                          </li>
                        ))}
                      </ul>
                    </div>
                  )}
                </div>
              ))}
            </section>
          )}

          {/* 5. Inspectable Redacted Tool Log (with Diary (hidden) placeholder) */}
          {detail && detail.tools.length > 0 && (
            <section
              aria-label={t('agents.run.toolsTitle')}
              data-run-detail-tools=""
              className="flex min-w-0 flex-col gap-2.5 rounded-xl bg-surface p-4"
            >
              <div className="flex items-center gap-2">
                <Wrench className="size-3.5 shrink-0 text-fg-muted" aria-hidden />
                <h3 className="text-xs font-medium text-fg-muted">{t('agents.run.toolsTitle')}</h3>
              </div>
              <ul className="flex flex-col gap-2">
                {detail.tools.map((tool, i) => (
                  <li
                    key={`${tool.at}-${tool.tool}-${i}`}
                    data-run-tool-row={tool.diaryHidden ? 'diary-hidden' : tool.tool}
                    className="flex min-w-0 flex-wrap items-baseline gap-2 rounded-lg bg-elevated px-3 py-2 text-xs"
                  >
                    {tool.at > 0 && (
                      <time
                        dateTime={new Date(tool.at).toISOString()}
                        className="shrink-0 font-mono tabular-nums text-fg-subtle"
                      >
                        {formatClockSeconds(tool.at, t.locale)}
                      </time>
                    )}
                    {tool.diaryHidden ? (
                      <span data-run-tool-diary-hidden="" className="inline-flex items-center gap-1 font-medium text-fg-muted">
                        <ShieldAlert className="size-3.5 shrink-0" aria-hidden />
                        {t('agents.run.diaryHidden')}
                      </span>
                    ) : (
                      <>
                        <span className="font-mono font-medium text-fg">{tool.tool}</span>
                        {tool.arg && (
                          <span className="min-w-0 flex-1 break-all font-mono text-fg-muted">
                            {formatRedactedArgForDisplay(tool.arg)}
                          </span>
                        )}
                      </>
                    )}
                    <Badge
                      variant={tool.ok === false ? 'destructive' : 'outline'}
                      className="ml-auto shrink-0"
                    >
                      {tool.ok === true
                        ? t('agents.run.toolOk')
                        : tool.ok === false
                          ? t('agents.run.toolFailed')
                          : t('agents.run.toolRunning')}
                    </Badge>
                  </li>
                ))}
              </ul>
            </section>
          )}

          {/* 6. Uploaded Attachments */}
          {detail && detail.attachments.length > 0 && (
            <section
              aria-label={t('agents.run.attachmentsTitle')}
              data-run-detail-attachments=""
              className="flex min-w-0 flex-col gap-2 rounded-xl bg-surface p-4"
            >
              <div className="flex items-center gap-2">
                <Paperclip className="size-3.5 shrink-0 text-fg-muted" aria-hidden />
                <h3 className="text-xs font-medium text-fg-muted">{t('agents.run.attachmentsTitle')}</h3>
              </div>
              <ul className="flex flex-wrap gap-2">
                {detail.attachments.map((att) => (
                  <li
                    key={att.name}
                    className="inline-flex max-w-full min-w-0 items-center gap-1.5 rounded-full bg-elevated px-3 py-1 text-xs text-fg"
                  >
                    <span className="truncate">{att.name}</span>
                    <span className="shrink-0 tabular-nums text-fg-subtle">{bytesText(att.bytes)}</span>
                  </li>
                ))}
              </ul>
            </section>
          )}

          {/* 7. Audit Timeline */}
          {(run || detail) && <RunTimeline runId={run?.id ?? detail!.id} state={effectiveState ?? 'queued'} />}
        </article>
      )}
    </Column>
  );
}
