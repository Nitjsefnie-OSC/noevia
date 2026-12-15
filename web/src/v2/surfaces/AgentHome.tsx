import { useMemo, useState, type ReactNode } from 'react';
import { ChevronRight, Pause, Play, RotateCw, TriangleAlert, Users, Workflow, X } from 'lucide-react';
import { NoeviaMark } from '../components/NoeviaMark';
import {
  AlertDialog,
  AlertDialogAction,
  AlertDialogCancel,
  AlertDialogContent,
  AlertDialogDescription,
  AlertDialogFooter,
  AlertDialogHeader,
  AlertDialogTitle,
} from '../components/ui/alert-dialog';
import { buttonVariants } from '../components/ui/button';
import { Collapsible, CollapsibleContent, CollapsibleTrigger } from '../components/ui/collapsible';
import { go } from '../shell/routes';
import { useAgentStop } from '../shell/AgentStop';
import { useIsMobile } from '../lib/use-mobile';
import { cn } from '../lib/utils';
import { plainError } from '../lib/errors';
import { useActiveTasks } from '../data/active-tasks';
import { shortAge } from '../data/workspace';
import { cancelTask } from '../../shared/code/api';
import { describeInterruptedReason, describeQueuedReason } from '../data/agents-parse';
import type { AgentsBackendState, AgentsSummary, ApprovalState } from '../data/agents-api';
import type { AgentTask, TaskLink, TaskState } from '../data/agents-types';
import { useT } from '../i18n';
import { surfaceLabel } from '../i18n/labels';
import { formatCount } from '../i18n/format';
import '../i18n/agents';
import '../i18n/common';
import '../i18n/shell';
import './agent-home.css';
import { AgentDraft } from './AgentDraft';
import { BriefingScheduleLine } from './BriefingScheduleLine';

const DOT_TONE: Record<string, string> = { needs: 'warn', running: 'acc', failed: 'err', done: '', error: 'err', ok: '' };
/** The prototype's .lead: a 7px dot aligned to the first line of the row. The data-agent-dot hook stays on the dot. */
function Lead({ tone }: { tone: string }) {
  return <span className="lead" aria-hidden><span data-agent-dot={tone} className={cn('dot', DOT_TONE[tone])} /></span>;
}

export interface AgentHomeDiff {
  file: string;
  lines: { kind: 'same' | 'add' | 'del'; text: string }[];
}

export interface AgentHomeFeedItem {
  id: string;
  kind: 'briefing' | 'alert' | 'update' | 'approval';
  channel: string;
  when: string;
  title: string;
  runId?: string;
  readAt?: number | null;
  dismissedAt?: number | null;
  points?: string[];
  body?: string;
  source?: string;
  agent?: string;
  action?: string;
  detail?: string;
  diff?: AgentHomeDiff;
  approval?: { id: string; state: ApprovalState };
  /** The runs a result links to (shown in full on the run's own page). */
  links?: TaskLink[];
}

export interface AgentHomeProps {
  live: boolean;
  backend: AgentsBackendState;
  feedItems: AgentHomeFeedItem[];
  runs: AgentTask[];
  summary: AgentsSummary | null;
  onTask: (id: string) => void;
  renderDiff: (diff: AgentHomeDiff) => ReactNode;
  renderCodeApproval: (task: { id: string; projectId: string }, onDone: () => void) => ReactNode;
  /** Personas (the Assistants page) is offered to this account. */
  personasAvailable?: boolean;
  /** The n8n workspace is switched on for this account, so Workflows has something behind it. */
  workflowsAvailable?: boolean;
}

const STATE_KEY = {
  running: 'agents.state.running',
  'needs-input': 'agents.state.needsInput',
  queued: 'agents.state.queued',
  done: 'agents.state.done',
  failed: 'agents.state.failed',
  cancelled: 'agents.state.cancelled',
  interrupted: 'agents.state.interrupted',
} as const satisfies Record<TaskState, string>;

function renderSlots(text: string, slots: Record<string, ReactNode>): ReactNode[] {
  return text.split(/(\{[a-zA-Z]+\})/).map((piece, i) => {
    const m = /^\{([a-zA-Z]+)\}$/.exec(piece);
    return m && m[1] in slots ? <span key={i}>{slots[m[1]]}</span> : piece;
  });
}

function ApprovalHomeRow({
  item,
  onDecide,
  renderDiff,
}: {
  item: AgentHomeFeedItem;
  onDecide: (approvalId: string, choice: 'approve' | 'reject') => Promise<ApprovalState>;
  renderDiff: (diff: AgentHomeDiff) => ReactNode;
}) {
  const t = useT();
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [decided, setDecided] = useState<ApprovalState | null>(null);
  const state = decided ?? item.approval?.state ?? 'open';

  const submit = async (choice: 'approve' | 'reject') => {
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
    <li data-agent-row="" className="needs-row">
      <Lead tone="needs" />
      <div data-agent-row-main="" className="grow">
        <h3 data-agent-row-title="" className="t">{item.title}</h3>
        <p data-agent-row-meta="" className="m">
          {renderSlots(t('agents.wantsTo', { agent: '{agent}', action: '{action}' }), {
            agent: <span className="font-medium text-fg">{item.agent || t('agents.agentFallback')}</span>,
            action: <code>{item.action || item.title}</code>,
          })}
          {item.detail ? ` · ${item.detail}` : ''}
        </p>
        {item.diff && <div className="mt-2">{renderDiff(item.diff)}</div>}
        {error && <p role="alert" className="mt-1 text-xs text-danger">{error}</p>}
      </div>
      <div data-agent-actions="" className="acts">
        {state === 'open' ? (
          <>
            <button
              type="button"
              data-agent-action="deny" className="btn sm ghost"
              disabled={busy}
              onClick={() => void submit('reject')}
            >
              {t('agents.deny')}
            </button>
            <button
              type="button"
              data-agent-action="approve" className="btn sm ink"
              disabled={busy}
              onClick={() => void submit('approve')}
            >
              {t('agents.approve')}
            </button>
          </>
        ) : (
          <span data-agent-row-end="" className="end">
            {state === 'approved' ? t('agents.approved') : state === 'rejected' ? t('agents.rejected') : t('agents.expired')}
          </span>
        )}
      </div>
    </li>
  );
}

/**
 * Phone only (L38 PR 4): "Stop all agents" is not in the More sheet, so it sits in the Running section header, where the person sees the activity.
 * The same confirmed control as the rail's (useAgentStop); it is a child so the settings read happens only on a phone.
 */
function RunningStop() {
  const t = useT();
  const stop = useAgentStop();
  if (!stop.shown || stop.paused) return null;
  return (
    <>
      <button type="button" data-running-stop="" className="btn sm danger" style={{ marginLeft: 'auto' }} disabled={stop.busy} onClick={stop.askStop}>{t('rail.agent.stop')}</button>
      {stop.dialog}
    </>
  );
}

export function AgentHome({
  live,
  backend,
  feedItems,
  runs,
  summary,
  onTask,
  renderDiff,
  renderCodeApproval,
  personasAvailable = false,
  workflowsAvailable = false,
}: AgentHomeProps) {
  const t = useT();
  const isMobile = useIsMobile();
  const liveCode = useActiveTasks();
  const [ctlBusy, setCtlBusy] = useState<'brief' | 'pause' | 'stop' | null>(null);
  const [ctlNote, setCtlNote] = useState<{ tone: 'ok' | 'error'; text: string; runId?: string } | null>(null);
  const [confirm, setConfirm] = useState<'pause' | 'stop' | null>(null);
  const [rowBusy, setRowBusy] = useState<string | null>(null);
  const [rowError, setRowError] = useState<string | null>(null);
  const [openCodeId, setOpenCodeId] = useState<string | null>(null);
  const [recapOpen, setRecapOpen] = useState(false);

  const activeFeed = useMemo(
    () => (live ? feedItems.filter((f) => !f.dismissedAt) : []),
    [live, feedItems],
  );
  const visibleRuns = useMemo(
    () => (live ? runs.filter((r) => !r.archived) : []),
    [live, runs],
  );

  // Map non-dismissed feed items by runId so one event never appears twice across sections.
  const feedByRunId = useMemo(() => {
    const map = new Map<string, AgentHomeFeedItem>();
    for (const item of activeFeed) {
      if (item.runId && !map.has(item.runId)) map.set(item.runId, item);
    }
    return map;
  }, [activeFeed]);

  const openApprovals = useMemo(
    () => activeFeed.filter((f) => f.kind === 'approval' && f.approval?.state === 'open'),
    [activeFeed],
  );
  const coveredRunIds = useMemo(() => {
    const ids = new Set<string>();
    for (const a of openApprovals) if (a.runId) ids.add(a.runId);
    return ids;
  }, [openApprovals]);

  const waitingCodeTasks = useMemo(
    () => liveCode.tasks.filter((task) => task.status === 'waiting_approval'),
    [liveCode.tasks],
  );
  const activeCodeTasks = useMemo(
    () => liveCode.tasks.filter((task) => task.status === 'running' || task.status === 'queued'),
    [liveCode.tasks],
  );
  const needsRuns = useMemo(
    () => visibleRuns.filter((r) => r.state === 'needs-input' && !coveredRunIds.has(r.id)),
    [visibleRuns, coveredRunIds],
  );
  const runningRuns = useMemo(
    () => visibleRuns.filter((r) => r.state === 'running' || r.state === 'queued'),
    [visibleRuns],
  );
  const finishedRuns = useMemo(
    () => visibleRuns.filter((r) => r.state === 'done' || r.state === 'failed' || r.state === 'cancelled' || r.state === 'interrupted'),
    [visibleRuns],
  );

  const renderedRunIds = useMemo(() => {
    const ids = new Set<string>(coveredRunIds);
    for (const r of needsRuns) ids.add(r.id);
    for (const r of runningRuns) ids.add(r.id);
    for (const r of finishedRuns) ids.add(r.id);
    return ids;
  }, [coveredRunIds, needsRuns, runningRuns, finishedRuns]);

  const standaloneEarlierFeed = useMemo(
    () =>
      activeFeed.filter((f) => {
        if (f.kind === 'approval' && f.approval?.state === 'open') return false;
        if (f.runId && renderedRunIds.has(f.runId)) return false;
        return true;
      }),
    [activeFeed, renderedRunIds],
  );

  const needsCount = openApprovals.length + waitingCodeTasks.length + needsRuns.length;
  const runningCount = runningRuns.length + activeCodeTasks.length;
  const earlierCount = finishedRuns.length + standaloneEarlierFeed.length;
  const totalCount = needsCount + runningCount + earlierCount;
  const errorText = backend.error || liveCode.error || null;
  const initialLoading = (live ? backend.loading && !summary : false) && totalCount === 0 && !errorText;
  const isEmpty = !initialLoading && !errorText && totalCount === 0;
  const paused = backend.settings?.paused === true;

  const awayCount = summary
    ? summary.away.finished + summary.away.outputs + summary.away.needs + summary.away.lines.length
    : 0;

  const liveCodeStatus = (status: string) =>
    status === 'queued'
      ? t('agents.state.queued')
      : status === 'running'
        ? t('agents.state.running')
        : status === 'waiting_approval'
          ? t('agents.live.waiting')
          : status;

  const handleRunBrief = async () => {
    setCtlBusy('brief');
    setCtlNote(null);
    try {
      const { runId } = await backend.startBrief();
      setCtlNote({ tone: 'ok', text: t('agents.ctl.briefFeed'), runId });
    } catch (e) {
      setCtlNote({ tone: 'error', text: e instanceof Error ? e.message : t('agents.ctl.failed') });
    } finally {
      setCtlBusy(null);
    }
  };

  const handleSetPaused = async (next: boolean) => {
    setCtlBusy('pause');
    setCtlNote(null);
    try {
      await backend.setPaused(next);
      setCtlNote({ tone: 'ok', text: next ? t('agents.ctl.paused') : t('agents.ctl.resumed') });
    } catch (e) {
      setCtlNote({ tone: 'error', text: e instanceof Error ? e.message : t('agents.ctl.failed') });
    } finally {
      setCtlBusy(null);
    }
  };

  const handleStopAll = async () => {
    setCtlBusy('stop');
    setCtlNote(null);
    try {
      const { cancelled } = await backend.stopAll();
      setCtlNote({ tone: 'ok', text: t.plural('agents.ctl.stopped', cancelled) });
    } catch (e) {
      setCtlNote({ tone: 'error', text: e instanceof Error ? e.message : t('agents.ctl.failed') });
    } finally {
      setCtlBusy(null);
    }
  };

  const handleCancelRun = async (id: string) => {
    setRowBusy(id);
    setRowError(null);
    try {
      await backend.cancelRun(id);
    } catch (e) {
      setRowError(e instanceof Error ? e.message : t('agents.tasks.actionFailed'));
    } finally {
      setRowBusy(null);
    }
  };

  const handleArchiveRun = async (id: string) => {
    setRowBusy(id);
    setRowError(null);
    try {
      await backend.archiveRun(id, true);
    } catch (e) {
      setRowError(e instanceof Error ? e.message : t('agents.tasks.actionFailed'));
    } finally {
      setRowBusy(null);
    }
  };

  const handleDismissFeed = async (id: string) => {
    setRowBusy(id);
    setRowError(null);
    try {
      await backend.dismissFeed(id);
    } catch (e) {
      setRowError(e instanceof Error ? e.message : t('agents.feed.dismissFailed'));
    } finally {
      setRowBusy(null);
    }
  };

  const handleCancelCodeTask = async (task: { id: string; projectId: string }) => {
    setRowBusy(task.id);
    setRowError(null);
    try {
      await cancelTask(task.projectId, task.id);
      await liveCode.refresh();
    } catch (e) {
      setRowError(plainError(e, t('agents.code.cancelFailed')));
    } finally {
      setRowBusy(null);
    }
  };

  const handleRetry = () => {
    void backend.refresh();
    void liveCode.refresh();
  };

  const approvalOutcome = (state: ApprovalState) =>
    state === 'approved' ? t('agents.approved') : state === 'rejected' ? t('agents.rejected') : t('agents.expired');

  return (
    <div
      data-agent-home=""
      className={cn('agent', isEmpty && 'empty')}
      data-empty={isEmpty ? 'true' : undefined}
      data-agent-empty={isEmpty ? 'true' : undefined}
      aria-label={t('agents.home.homeAria')}
    >
      {errorText && (
        <div data-agent-banner="" data-tone="error" className="banner err" role="alert">
          <TriangleAlert className="i" strokeWidth={1.6} aria-hidden />
          <span className="grow">{errorText}</span>
          <button type="button" data-agent-action="secondary" className="btn sm" onClick={handleRetry}>
            <RotateCw className="size-3.5" strokeWidth={1.75} aria-hidden />
            {t('common.tryAgain')}
          </button>
        </div>
      )}

      {live && paused && (
        <div data-agent-banner="" data-tone="warn" className="banner warn" role="status">
          <Pause className="i" strokeWidth={1.6} aria-hidden />
          <span className="grow">{t('agents.home.pausedNotice')}</span>
          <button
            type="button"
            data-agent-action="secondary" className="btn sm"
            disabled={ctlBusy !== null}
            onClick={() => void handleSetPaused(false)}
          >
            <Play className="size-3.5" strokeWidth={1.75} aria-hidden />
            {t('agents.ctl.resume')}
          </button>
        </div>
      )}

      <header data-agent-hero="" className="greet">
        <NoeviaMark data-agent-mark="" className="logo" />
        <h1 className="display">{isEmpty ? t('agents.home.titleEmpty') : t('agents.home.title')}</h1>
        {live && summary && (
          <p className="under" data-agent-status="">
            {summary.agent.name}
            {summary.agent.last !== null ? ` · ${t(/^\d/.test(shortAge(summary.agent.last)) ? 'agents.head.lastRunAgo' : 'agents.head.lastRun', { age: shortAge(summary.agent.last) })}` : ''}
          </p>
        )}
      </header>

      {live && <AgentDraft fullAuto={backend.settings?.fullAuto === true} />}

      {(live || !errorText) && (
      <div data-agent-note="" className="under">
        {live ? (
          <>
            <button
              type="button"
              data-run-brief=""
              data-agent-action="ghost" className="btn sm ghost"
              disabled={ctlBusy !== null || paused}
              onClick={() => void handleRunBrief()}
            >
              <Play className="size-3.5" strokeWidth={1.75} aria-hidden />
              {t('agents.ctl.runBrief')}
            </button>
            <button
              type="button"
              data-agent-action="ghost" className="btn sm ghost"
              disabled={ctlBusy !== null}
              onClick={() => (paused ? void handleSetPaused(false) : setConfirm('pause'))}
            >
              {paused ? <Play className="size-3.5" strokeWidth={1.75} aria-hidden /> : <Pause className="size-3.5" strokeWidth={1.75} aria-hidden />}
              {paused ? t('agents.ctl.resume') : t('agents.ctl.pause')}
            </button>
          </>
        ) : (
          <>
            <span>{t('agents.home.backendOff')}</span>
            <button type="button" data-agent-action="ghost" className="btn sm ghost" onClick={() => go('projects')}>
              {t('agents.home.openProjects')}
            </button>
          </>
        )}
      </div>
      )}

      {live && <BriefingScheduleLine />}
      {live && backend.settings && backend.settings.dailyTokenCap > 0 && (
        <details data-agent-usage="" className="mt-2 text-center text-xs text-fg-subtle">
          <summary className="cursor-pointer select-none">{t('agents.home.usage')}</summary>
          <p className="mt-1">{t('agents.ctl.tokens', { used: formatCount(backend.settings.usedToday), cap: formatCount(backend.settings.dailyTokenCap) })}</p>
        </details>
      )}

      {ctlNote && (
        <p role={ctlNote.tone === 'error' ? 'alert' : 'status'} data-agent-note="" className={cn('under', ctlNote.tone === 'error' && 'text-danger')}>
          <span>{ctlNote.text}</span>
          {ctlNote.runId && (
            <button type="button" data-agent-action="ghost" className="btn sm ghost" onClick={() => onTask(ctlNote.runId!)}>
              {t('agents.ctl.openTasks')}
            </button>
          )}
        </p>
      )}

      {rowError && (
        <p role="alert" data-agent-note="" className="under text-danger">
          {rowError}
        </p>
      )}

      {initialLoading && (
        <p role="status" data-agent-note="" className="under">
          {t('agents.home.loading')}
        </p>
      )}

      {needsCount > 0 && (
        <section data-agent-section="needs" aria-label={t('agents.home.sectionNeeds')}>
          <header data-agent-section-head="" className="sec-label">
            <span className="dot warn" data-agent-dot="needs" aria-hidden />
            <h2>{t('agents.home.sectionNeeds')}</h2>
            <span data-agent-count="">· {needsCount}</span>
          </header>
          <ul data-agent-list="" className="list">
            {openApprovals.map((item) => (
              <ApprovalHomeRow
                key={item.id}
                item={item}
                onDecide={backend.decideApproval}
                renderDiff={renderDiff}
              />
            ))}
            {waitingCodeTasks.map((task) => {
              const expanded = openCodeId === task.id;
              return (
                <li key={`code-${task.id}`} data-agent-row="" className="needs-row">
                  <Lead tone="needs" />
                  <div data-agent-row-main="" className="grow">
                    <h3 data-agent-row-title="" className="t">{task.title || t('agents.code.untitled')}</h3>
                    <p data-agent-row-meta="" className="m">
                      {liveCodeStatus(task.status)}
                      {task.approvalAction ? ` · ${task.approvalAction}` : ''}
                      {` · ${task.projectName}`}
                      {task.stage ? ` · ${task.stage}` : ''}
                      {` · ${shortAge(task.updatedAt)}`}
                    </p>
                    {expanded && (
                      <div className="mt-2">
                        {renderCodeApproval(task, () => {
                          setOpenCodeId(null);
                          void liveCode.refresh();
                        })}
                      </div>
                    )}
                  </div>
                  <div data-agent-actions="" className="acts">
                    <button
                      type="button"
                      data-agent-action="review" className="btn sm"
                      aria-expanded={expanded}
                      onClick={() => setOpenCodeId(expanded ? null : task.id)}
                    >
                      {expanded ? t('agents.home.hideRequest') : t('agents.home.reviewRequest')}
                    </button>
                    <button
                      type="button"
                      data-agent-action="ghost" className="btn sm ghost"
                      disabled={rowBusy === task.id}
                      onClick={() => void handleCancelCodeTask(task)}
                    >
                      {t('common.cancel')}
                    </button>
                  </div>
                </li>
              );
            })}
            {needsRuns.map((run) => (
              <li key={run.id} data-agent-row="" className="needs-row">
                <Lead tone="needs" />
                <button
                  type="button"
                  data-agent-row-open=""
                  data-agent-row-main=""
                  className="grow needs-open"
                  onClick={() => onTask(run.id)}
                >
                  <h3 data-agent-row-title="" className="t">{run.title}</h3>
                  <span data-agent-row-meta="" className="m">{`${t('agents.state.needsInput')} · #${run.channel}`}</span>
                </button>
                <div data-agent-actions="" className="acts">
                  <button type="button" data-agent-action="review" className="btn sm" onClick={() => onTask(run.id)}>
                    {t('agents.home.openRun')}
                  </button>
                </div>
              </li>
            ))}
          </ul>
        </section>
      )}

      {runningCount > 0 && (
        <section data-agent-section="running" aria-label={t('agents.state.running')}>
          <header data-agent-section-head="" className="sec-label">
            <h2>{t('agents.state.running')}</h2>
            <span data-agent-count="">· {runningCount}</span>
            {isMobile && <RunningStop />}
          </header>
          <ul data-agent-list="" className="list">
            {runningRuns.map((run) => {
              const feedMatch = feedByRunId.get(run.id);
              const queuedWhy = run.state === 'queued' && (run.reason === 'busy' || run.reason === 'no-model') ? describeQueuedReason(run.reason) : null;
              const isRunning = run.state === 'running';
              const meta = queuedWhy
                ? `${t('agents.state.queued')} · ${queuedWhy}`
                : feedMatch?.body
                  ? feedMatch.body
                  : t(STATE_KEY[run.state]);
              return (
                <li key={run.id} data-agent-row="" className="run-row">
                  <Lead tone={isRunning ? 'running' : ''} />
                  <button
                    type="button"
                    data-agent-row-open=""
                    data-agent-row-main=""
                    className="grow needs-open"
                    onClick={() => onTask(run.id)}
                  >
                    <span data-agent-row-title="" className="t">{feedMatch?.title ?? run.title}</span>
                    <span data-agent-row-meta="" className="m">{meta}</span>
                  </button>
                  {isRunning ? (
                    <span data-agent-live="" className="live"><span className="beat" aria-hidden />{run.elapsed}</span>
                  ) : (
                    <span data-agent-row-end="" className="end">{run.elapsed}</span>
                  )}
                  <div data-agent-actions="" className="acts">
                    <button
                      type="button"
                      data-agent-action="ghost" className="btn sm ghost"
                      aria-label={t('agents.home.stopRunNamed', { name: feedMatch?.title ?? run.title })}
                      disabled={rowBusy === run.id}
                      onClick={() => void handleCancelRun(run.id)}
                    >
                      {t('agents.home.stopRun')}
                    </button>
                  </div>
                </li>
              );
            })}
            {activeCodeTasks.map((task) => {
              const isRunning = task.status === 'running';
              return (
                <li key={`code-${task.id}`} data-agent-row="" className="run-row">
                  <Lead tone={isRunning ? 'running' : ''} />
                  <div data-agent-row-main="">
                    <h3 data-agent-row-title="" className="t">{task.title || t('agents.code.untitled')}</h3>
                    <p data-agent-row-meta="" className="m">
                      {`${liveCodeStatus(task.status)} · ${task.projectName}${task.stage ? ` · ${task.stage}` : ''}`}
                    </p>
                  </div>
                  {isRunning ? (
                    <span data-agent-live="" className="live"><span className="beat" aria-hidden />{shortAge(task.updatedAt)}</span>
                  ) : (
                    <span data-agent-row-end="" className="end">{shortAge(task.updatedAt)}</span>
                  )}
                  <div data-agent-actions="" className="acts">
                    <button
                      type="button"
                      data-agent-action="ghost" className="btn sm ghost"
                      aria-label={t('agents.home.stopRunNamed', { name: task.title || t('agents.code.untitled') })}
                      disabled={rowBusy === task.id}
                      onClick={() => void handleCancelCodeTask(task)}
                    >
                      {t('agents.home.stopRun')}
                    </button>
                  </div>
                </li>
              );
            })}
          </ul>
        </section>
      )}

      {earlierCount > 0 && (
        <section data-agent-section="earlier" aria-label={t('agents.home.sectionEarlier')}>
          <header data-agent-section-head="" className="sec-label">
            <h2>{t('agents.home.sectionRecent')}</h2>
          </header>
          <ul data-agent-list="" className="list">
            {finishedRuns.map((run) => {
              const feedMatch = feedByRunId.get(run.id);
              const reconcile = run.state === 'interrupted' ? describeInterruptedReason(run.reason) : null;
              const dotTone = run.state === 'done' ? 'done' : run.state === 'failed' ? 'failed' : undefined;
              const stateText = feedMatch?.approval && feedMatch.approval.state !== 'open'
                ? approvalOutcome(feedMatch.approval.state)
                : t(STATE_KEY[run.state]);
              const detailText = feedMatch?.kind === 'approval' && feedMatch.action
                ? feedMatch.action
                : feedMatch?.body || feedMatch?.points?.[0] || '';
              return (
                <li key={run.id} data-agent-row="" className="run-row">
                  <Lead tone={dotTone ?? ''} />
                  <button
                    type="button"
                    data-agent-row-open=""
                    data-agent-row-main=""
                    className="grow needs-open"
                    onClick={() => onTask(run.id)}
                  >
                    <span data-agent-row-title="" className="t">{feedMatch?.title ?? run.title}</span>
                    <span data-agent-row-meta="" className="m">
                      {detailText ? `${stateText} · ${detailText}` : stateText}
                      {reconcile && (
                        <>
                          {' · '}
                          <span data-interrupted-reason="needs_reconcile" className="text-warning">
                            {reconcile}
                          </span>
                        </>
                      )}
                    </span>
                  </button>
                  <span data-agent-row-end="" className="end">{feedMatch?.when || run.elapsed}</span>
                  <div data-agent-actions="" className="acts">
                    <button
                      type="button"
                      data-agent-action="ghost" className="btn sm ghost"
                      disabled={rowBusy === run.id}
                      onClick={() => void handleArchiveRun(run.id)}
                    >
                      {t('agents.tasks.archive')}
                    </button>
                  </div>
                </li>
              );
            })}
            {standaloneEarlierFeed.map((item) => {
              const summaryText = item.kind === 'approval' && item.approval
                ? `${approvalOutcome(item.approval.state)}${item.action ? ` · ${item.action}` : ''}`
                : item.body || item.points?.[0] || '';
              return (
                <li key={item.id} data-agent-row="" className="run-row">
                  <Lead tone={item.kind === 'alert' ? 'needs' : ''} />
                  <button
                    type="button"
                    data-agent-row-open=""
                    data-agent-row-main=""
                    className="grow needs-open"
                    onClick={() => onTask(item.id)}
                  >
                    <span data-agent-row-title="" className="t">{item.title}</span>
                    {summaryText && <span data-agent-row-meta="" className="m">{summaryText}</span>}
                  </button>
                  <span data-agent-row-end="" className="end">{item.when}</span>
                  <div data-agent-actions="" className="acts">
                    <button
                      type="button"
                      data-agent-action="ghost" className="btn sm ghost"
                      disabled={rowBusy === item.id}
                      aria-label={t('agents.dismiss', { title: item.title })}
                      onClick={() => void handleDismissFeed(item.id)}
                    >
                      <X className="size-3.5" strokeWidth={1.75} aria-hidden />
                    </button>
                  </div>
                </li>
              );
            })}
          </ul>
        </section>
      )}

      {isEmpty && live && (
        <div data-agent-banner="" role="status" className="banner mt-6">
          <div className="min-w-0 flex-1">
            <p className="font-medium text-fg">{t('agents.home.emptyTitle')}</p>
            <p className="text-xs text-fg-subtle">{t('agents.home.emptyBody')}</p>
          </div>
        </div>
      )}

      {!live && needsCount === 0 && runningCount === 0 && !errorText && (
        <section data-agent-section="earlier" aria-label={t('agents.code.title')}>
          <header data-agent-section-head="" className="sec-label">
            <h2>{t('agents.code.title')}</h2>
          </header>
          <div data-agent-banner="" className="banner">
            <span className="min-w-0 flex-1 text-fg-muted">
              {liveCode.restricted ? t('agents.code.restricted') : t('agents.home.emptyCodeBody')}
            </span>
          </div>
        </section>
      )}

      {live && summary && awayCount > 0 && (
        <Collapsible open={recapOpen} onOpenChange={setRecapOpen} className="mt-6">
          <CollapsibleTrigger asChild>
            <button type="button" data-agent-action="ghost" className="btn sm ghost w-full justify-start">
              <ChevronRight className={cn('size-4 shrink-0 transition-transform duration-fast', recapOpen && 'rotate-90')} aria-hidden />
              <span className="font-medium text-fg">{t('agents.away.title')}</span>
              <span className="text-xs text-fg-subtle">
                {t('agents.home.recapSummary', {
                  finished: summary.away.finished,
                  outputs: summary.away.outputs,
                  needs: summary.away.needs,
                })}
              </span>
            </button>
          </CollapsibleTrigger>
          <CollapsibleContent>
            {summary.away.lines.length > 0 && (
              <ul className="mt-2 list-disc space-y-1 pl-6 text-sm text-fg-muted">
                {summary.away.lines.map((line) => (
                  <li key={line}>{line}</li>
                ))}
              </ul>
            )}
          </CollapsibleContent>
        </Collapsible>
      )}

      {(personasAvailable || workflowsAvailable) && (
        <section data-agent-cards="" aria-label={t('agents.home.navAria')} className="mt-6 grid gap-3 sm:grid-cols-2">
          {personasAvailable && (
            <button type="button" data-agent-card="personas" onClick={() => go('assistants')} className="flex items-start gap-3 rounded-lg bg-surface p-3 text-left hover:bg-hover">
              <Users className="mt-0.5 size-4 shrink-0 text-fg-muted" strokeWidth={1.75} aria-hidden />
              <span className="min-w-0">
                <span className="block text-sm font-medium">{surfaceLabel(t, 'assistants')}</span>
                <span className="block text-xs text-fg-subtle">{t('agents.home.personasBody')}</span>
              </span>
            </button>
          )}
          {workflowsAvailable && (
            <button type="button" data-agent-card="workflows" onClick={() => go('agents', 'workflows')} className="flex items-start gap-3 rounded-lg bg-surface p-3 text-left hover:bg-hover">
              <Workflow className="mt-0.5 size-4 shrink-0 text-fg-muted" strokeWidth={1.75} aria-hidden />
              <span className="min-w-0">
                <span className="block text-sm font-medium">{t('agents.workflows.title')}</span>
                <span className="block text-xs text-fg-subtle">{t('agents.home.workflowsBody')}</span>
              </span>
            </button>
          )}
        </section>
      )}

      <nav aria-label={t('agents.home.navAria')} data-agent-note="" className="under mt-6">
        <button type="button" data-agent-action="ghost" className="btn sm ghost" onClick={() => go('agents', 'tasks')}>
          {t('agents.home.allTasks')}
        </button>
        <button type="button" data-agent-action="ghost" className="btn sm ghost" onClick={() => go('agents', 'access')}>
          {t('agents.home.whatAgentsUse')}
        </button>
      </nav>

      <AlertDialog open={confirm !== null} onOpenChange={(open) => !open && setConfirm(null)}>
        <AlertDialogContent>
          <AlertDialogHeader>
            <AlertDialogTitle>
              {confirm === 'stop' ? t('agents.ctl.stopTitle') : t('agents.ctl.pauseTitle')}
            </AlertDialogTitle>
            <AlertDialogDescription>
              {confirm === 'stop' ? t('agents.ctl.stopBody') : t('agents.ctl.pauseBody')}
            </AlertDialogDescription>
          </AlertDialogHeader>
          <AlertDialogFooter>
            <AlertDialogCancel>{t('common.cancel')}</AlertDialogCancel>
            <AlertDialogAction
              className={buttonVariants({ variant: confirm === 'stop' ? 'destructive' : 'default' })}
              onClick={() => {
                const choice = confirm;
                setConfirm(null);
                void (choice === 'stop' ? handleStopAll() : handleSetPaused(true));
              }}
            >
              {confirm === 'stop' ? t('agents.ctl.stopAll') : t('agents.ctl.pause')}
            </AlertDialogAction>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>
    </div>
  );
}
