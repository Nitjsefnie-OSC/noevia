import { useCallback, useEffect, useId, useMemo, useRef, useState, type FormEvent, type ReactNode } from 'react';
import {
  ArrowUp,
  ArrowUpRight,
  CalendarClock,
  Check,
  Coffee,
  CornerDownRight,
  FileText,
  Hash,
  History,
  ListChecks,
  MicOff,
  Paperclip,
  Pause,
  Pencil,
  Play,
  Plus,
  RotateCw,
  Shield,
  ShieldCheck,
  TriangleAlert,
  Users,
  Workflow,
  Wrench,
  X,
} from 'lucide-react';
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
import { Badge } from '../components/ui/badge';
import { AgentApprovalArgs, splitApprovalDetail } from '../components/AgentApprovalArgs';
import { Button, buttonVariants } from '../components/ui/button';
import { Popover, PopoverContent, PopoverTrigger } from '../components/ui/popover';
import { useIsMobile } from '../lib/use-mobile';
import { cn } from '../lib/utils';
import { useAgentStop } from '../shell/AgentStop';
import { go, goPath } from '../shell/routes';
import { useShell } from '../shell/shell-context';
import { useActiveTasks } from '../data/active-tasks';
import {
  AgentsApiError,
  uploadRunAttachment,
  type AgentsBackendState,
  type AgentsSummary,
  type ApprovalState,
} from '../data/agents-api';
import {
  cancelFeedProposal,
  confirmFeedProposal,
  fetchFeedMessages,
  mergeFeedMessages,
  sendFeedReply,
  type FeedProposalStatus,
  type FeedScheduleProposal,
  type PersistedFeedMessage,
} from '../data/agents-feed-reply';
import {
  createAgentSchedule,
  viewerTimeZone,
} from '../data/agents-schedules-api';
import type { AgentTask, TaskLink } from '../data/agents-types';
import { updateAgentChannelPersona, type AgentChannel } from '../data/agents-channels';
import { useT } from '../i18n';
import { formatClock } from '../i18n/format';
import { surfaceLabel } from '../i18n/labels';
import '../i18n/agents';
import '../i18n/common';
import '../i18n/shell';
import type { AgentHomeDiff } from './AgentHome';
import { harnessReasonText, useHarnesses } from './AgentHarnesses';
import { BriefingScheduleLine } from './BriefingScheduleLine';
import {
  buildEverythingTimeline,
  countTasksPanelSummary,
  type EverythingFeedItem,
  type SessionTurn,
} from './everything-feed-model';

type Effort = 'auto' | 'low' | 'high';
type TaskApproval = 'ask' | 'auto';

export interface EverythingFeedProps {
  backend: AgentsBackendState;
  feedItems: EverythingFeedItem[];
  runs: AgentTask[];
  summary: AgentsSummary | null;
  onTask: (id: string) => void;
  renderDiff: (diff: AgentHomeDiff) => ReactNode;
  personasAvailable?: boolean;
  workflowsAvailable?: boolean;
  missionsAvailable?: boolean;
  /** When set, strictly scopes this feed, session turns, and composer to the isolated `#channel`. */
  activeChannel?: AgentChannel | null;
  /** Known user channels so `Everything` can render clickable inline `#channel` links. */
  channels?: AgentChannel[];
}

function renderSlots(text: string, slots: Record<string, ReactNode>): ReactNode[] {
  return text.split(/(\{[a-zA-Z]+\})/).map((piece, i) => {
    const m = /^\{([a-zA-Z]+)\}$/.exec(piece);
    return m && m[1] in slots ? <span key={i}>{slots[m[1]]}</span> : piece;
  });
}

async function fileToBase64(file: File): Promise<string> {
  const buf = await file.arrayBuffer();
  const bytes = new Uint8Array(buf);
  let bin = '';
  for (let i = 0; i < bytes.length; i += 1) bin += String.fromCharCode(bytes[i]!);
  return btoa(bin);
}

function InlineTaskLinks({
  links,
  runId,
  channelLink,
  onTask,
}: {
  links?: TaskLink[];
  runId?: string;
  channelLink?: string | null;
  onTask: (id: string) => void;
}) {
  const t = useT();
  const items = links ?? [];
  const hasRunLink = Boolean(runId && items.some((l) => l.id === runId));
  if (items.length === 0 && !runId && !channelLink) return null;
  return (
    <div className="flex flex-wrap items-center gap-2 pt-1">
      {channelLink && (
        <button
          type="button"
          data-feed-channel-link={channelLink}
          onClick={() => goPath('agents', 'channels', channelLink)}
          className="inline-flex min-h-7 phone:min-h-touch items-center gap-1 rounded-full bg-elevated px-2.5 py-0.5 text-xs font-medium text-fg-muted transition-colors duration-instant hover:bg-hover hover:text-fg focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
        >
          <Hash className="size-3 shrink-0" aria-hidden />
          <span className="truncate">{channelLink}</span>
        </button>
      )}
      {items.map((link) => (
        <button
          key={link.id}
          type="button"
          data-feed-task-link={link.id}
          onClick={() => onTask(link.id)}
          className="inline-flex min-h-7 phone:min-h-touch items-center gap-1 rounded-full bg-elevated px-2.5 py-0.5 text-xs font-medium text-brand transition-colors duration-instant hover:bg-hover focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
        >
          <span className="truncate">{link.title}</span>
          <ArrowUpRight className="size-3 shrink-0" aria-hidden />
        </button>
      ))}
      {runId && !hasRunLink && (
        <button
          type="button"
          data-feed-task-link={runId}
          onClick={() => onTask(runId)}
          className="inline-flex min-h-7 phone:min-h-touch items-center gap-1 rounded-full bg-elevated px-2.5 py-0.5 text-xs text-fg-muted transition-colors duration-instant hover:bg-hover hover:text-fg focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
        >
          <span>{t('agents.feed.inspectRun')}</span>
          <ArrowUpRight className="size-3 shrink-0" aria-hidden />
        </button>
      )}
    </div>
  );
}

function FeedApprovalCard({
  item,
  onDecide,
  onTask,
  renderDiff,
}: {
  item: EverythingFeedItem;
  onDecide: (approvalId: string, choice: 'approve' | 'reject') => Promise<ApprovalState>;
  onTask: (id: string) => void;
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

  const parsed = splitApprovalDetail(item.detail, item.arguments);
  return (
    <article
      data-feed-card="approval"
      data-feed-id={item.id}
      className={cn(
        'flex w-full flex-col gap-3 rounded-2xl px-5 py-4',
        state === 'open' ? 'bg-warning/10' : 'bg-surface',
      )}
    >
      <header className="flex items-start gap-2.5">
        <ShieldCheck className={cn('mt-0.5 size-4 shrink-0', state === 'open' ? 'text-warning' : 'text-fg-muted')} aria-hidden />
        <div className="min-w-0 flex-1">
          <h3 className="text-sm font-medium text-fg">{item.title}</h3>
          <p className="mt-0.5 text-xs text-fg-muted break-words">
            {renderSlots(t('agents.wantsTo', { agent: '{agent}', action: '{action}' }), {
              agent: <span className="font-medium text-fg">{item.agent || t('agents.agentFallback')}</span>,
              action: <code className="font-mono text-fg">{item.action || item.title}</code>,
            })}
            {parsed.reason ? ` · ${parsed.reason}` : ''}
          </p>
        </div>
      </header>
      <AgentApprovalArgs args={parsed.args} />
      {item.diff && renderDiff(item.diff)}
      {error && <p role="alert" className="text-xs text-danger">{error}</p>}
      <div className="flex flex-wrap items-center gap-2">
        {state === 'open' ? (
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
        {item.runId && (
          <button
            type="button"
            data-feed-task-link={item.runId}
            onClick={() => onTask(item.runId!)}
            className="ml-auto inline-flex min-h-7 phone:min-h-touch items-center gap-1 rounded-md px-2 text-xs text-fg-muted hover:bg-hover hover:text-fg"
          >
            {t('agents.feed.inspectRun')} <ArrowUpRight className="size-3" aria-hidden />
          </button>
        )}
      </div>
    </article>
  );
}

function FeedCheckInCard({
  item,
  channelLink,
  onTask,
  onDismiss,
}: {
  item: EverythingFeedItem;
  channelLink?: string | null;
  onTask: (id: string) => void;
  onDismiss: (id: string) => void;
}) {
  const t = useT();
  return (
    <article
      data-feed-card={item.kind}
      data-feed-id={item.id}
      className="group flex w-full flex-col gap-2.5 rounded-2xl bg-surface px-5 py-4"
    >
      <header className="flex items-start gap-2.5">
        {item.kind === 'briefing' && <Coffee className="mt-0.5 size-4 shrink-0 text-fg-muted" strokeWidth={1.75} aria-hidden />}
        {item.kind === 'alert' && <TriangleAlert className="mt-0.5 size-4 shrink-0 text-warning" strokeWidth={1.75} aria-hidden />}
        <div className="min-w-0 flex-1">
          {item.kind === 'alert' && (
            <p className="text-xs font-medium text-warning">
              {t('agents.feed.headsUp')}
              {item.source ? ` · ${item.source}` : ''}
            </p>
          )}
          <h3 className="text-sm font-semibold text-fg">{item.title}</h3>
        </div>
        <Button
          type="button"
          variant="ghost"
          size="icon-sm"
          data-feed-dismiss={item.id}
          aria-label={t('agents.dismiss', { title: item.title })}
          onClick={() => onDismiss(item.id)}
          className="shrink-0 opacity-60 transition-opacity duration-instant hover:opacity-100 focus-visible:opacity-100"
        >
          <X className="size-3.5" aria-hidden />
        </Button>
      </header>

      {item.kind === 'briefing' && item.points && item.points.length > 0 && (
        <ul className="flex list-disc flex-col gap-1.5 pl-5 text-sm text-fg-muted">
          {item.points.map((point, idx) => (
            <li key={`${idx}-${point}`}>{point}</li>
          ))}
        </ul>
      )}

      {item.kind !== 'briefing' && item.body && (
        <p className="whitespace-pre-wrap break-words text-sm text-fg-muted">{item.body}</p>
      )}

      <InlineTaskLinks links={item.links} runId={item.runId} channelLink={channelLink} onTask={onTask} />
    </article>
  );
}

function browserTimeZone(): string | undefined {
  try {
    const tz = Intl.DateTimeFormat().resolvedOptions().timeZone;
    return typeof tz === 'string' && tz.trim() ? tz.trim() : undefined;
  } catch {
    return undefined;
  }
}

function FeedScheduleProposalCard({
  id,
  body,
  proposal,
  onStatusChange,
}: {
  id: string;
  body: string;
  proposal: FeedScheduleProposal;
  onStatusChange?: (messageId: string, nextStatus: FeedProposalStatus) => void;
}) {
  const t = useT();
  const [status, setStatus] = useState<FeedProposalStatus>(proposal.status);
  const [busy, setBusy] = useState(false);
  const busyRef = useRef(false);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    setStatus(proposal.status);
  }, [proposal.status]);

  const confirm = async () => {
    if (busyRef.current || status !== 'pending') return;
    busyRef.current = true;
    setBusy(true);
    setError(null);
    try {
      if (proposal.id) {
        await confirmFeedProposal(proposal.id);
      } else {
        await createAgentSchedule({
          kind: proposal.kind,
          rule: proposal.rule,
          timezone: proposal.timezone || viewerTimeZone(),
          ...(proposal.task ? { prompt: proposal.task } : {}),
        });
      }
      setStatus('confirmed');
      onStatusChange?.(id, 'confirmed');
      window.dispatchEvent(new Event('noevia:agents-changed'));
    } catch (err) {
      setError(err instanceof Error && err.message ? err.message : t('agents.reply.scheduleFailed'));
    } finally {
      busyRef.current = false;
      setBusy(false);
    }
  };

  const cancel = async () => {
    if (busyRef.current || status !== 'pending') return;
    busyRef.current = true;
    setBusy(true);
    setError(null);
    try {
      if (proposal.id) {
        await cancelFeedProposal(proposal.id);
      }
      setStatus('cancelled');
      onStatusChange?.(id, 'cancelled');
    } catch (err) {
      setError(err instanceof Error && err.message ? err.message : t('agents.reply.scheduleFailed'));
    } finally {
      busyRef.current = false;
      setBusy(false);
    }
  };

  return (
    <article
      data-feed-card="schedule-proposal"
      data-feed-id={id}
      data-proposal-status={status}
      className="flex w-full flex-col gap-3 rounded-2xl bg-surface px-5 py-4"
    >
      <header className="flex items-start gap-2.5">
        <CalendarClock className="mt-0.5 size-4 shrink-0 text-brand" strokeWidth={1.75} aria-hidden />
        <div className="min-w-0 flex-1">
          <h3 className="text-sm font-semibold text-fg">{t('agents.reply.scheduleAskTitle')}</h3>
          <p className="mt-0.5 text-sm text-fg-muted">{proposal.localConfirmation || proposal.confirm || body}</p>
        </div>
      </header>
      {error && <p role="alert" className="text-xs text-danger">{error}</p>}
      <div className="flex flex-wrap items-center gap-2">
        {status === 'pending' ? (
          <>
            <button
              type="button"
              data-feed-schedule-confirm=""
              disabled={busy}
              onClick={() => void confirm()}
              className="btn sm ink phone:min-h-touch"
            >
              {t('agents.reply.scheduleConfirm')}
            </button>
            <button
              type="button"
              data-feed-schedule-cancel=""
              disabled={busy}
              onClick={() => void cancel()}
              className="btn sm ghost phone:min-h-touch"
            >
              {t('common.cancel')}
            </button>
          </>
        ) : status === 'confirmed' ? (
          <Badge variant="success" data-feed-schedule-confirmed="">
            {t('agents.reply.scheduleConfirmed')}
          </Badge>
        ) : (
          <Badge variant="outline" data-feed-schedule-cancelled="">
            {t('agents.reply.scheduleCancelled')}
          </Badge>
        )}
      </div>
    </article>
  );
}

/**
 * Phone only (L38 PR 4): "Stop all agents" stays one tap away on the Agents page while a run is active.
 * Uses the same confirmed control as the desktop rail (useAgentStop).
 */
function RunningStop() {
  const t = useT();
  const stop = useAgentStop();
  if (!stop.shown || stop.paused) return null;
  return (
    <>
      <button
        type="button"
        data-running-stop=""
        className="btn sm danger phone:min-h-touch"
        disabled={stop.busy}
        onClick={stop.askStop}
      >
        {t('rail.agent.stop')}
      </button>
      {stop.dialog}
    </>
  );
}

/**
 * Everything conversational feed + bottom-pinned bare composer for Agents mode (L41 PR D2).
 * Replaces the duplicate Needs you / Running lists in the centre so the right collapsible
 * TasksPanel is the single live task list, while keeping inline approvals and inspectable
 * task links right inside the conversation.
 */
export function EverythingFeed({
  backend,
  feedItems,
  runs,
  summary,
  onTask,
  renderDiff,
  personasAvailable = false,
  workflowsAvailable = false,
  missionsAvailable = false,
  activeChannel = null,
  channels = [],
}: EverythingFeedProps) {
  const t = useT();
  const shell = useShell();
  const isMobile = useIsMobile();
  const liveCode = useActiveTasks();
  const fileInput = useRef<HTMLInputElement>(null);
  const scrollRef = useRef<HTMLDivElement>(null);
  const prevLenRef = useRef(0);
  const effortName = useId();
  const scopeKey = activeChannel ? `channel:${activeChannel.id}` : '__everything__';

  // Bare composer state
  const [draft, setDraft] = useState('');
  const [files, setFiles] = useState<File[]>([]);
  const [pickedApproval, setPickedApproval] = useState<TaskApproval>('ask');
  const fullAuto = backend.settings?.fullAuto === true;
  const approval: TaskApproval = fullAuto ? pickedApproval : 'ask';
  const [effort, setEffort] = useState<Effort>('auto');
  const [provider, setProvider] = useState<string | null>(null);
  const [plusOpen, setPlusOpen] = useState(false);
  const [sending, setSending] = useState(false);
  const [sendError, setSendError] = useState<string | null>(null);
  // Session turns & persisted feed messages are strictly partitioned by channel scope so switching channels never bleeds context.
  const [turnsByScope, setTurnsByScope] = useState<Record<string, SessionTurn[]>>({});
  const [messagesByScope, setMessagesByScope] = useState<Record<string, PersistedFeedMessage[]>>({});
  const [messagesLoadingByScope, setMessagesLoadingByScope] = useState<Record<string, boolean>>({});
  const [messagesErrorByScope, setMessagesErrorByScope] = useState<Record<string, string | null>>({});
  const msgFetchSeqRef = useRef<Record<string, number>>({});
  const sessionTurns = turnsByScope[scopeKey] ?? [];
  const persistedMessages = messagesByScope[scopeKey] ?? [];
  const messagesLoading = messagesLoadingByScope[scopeKey] ?? true;
  const messagesError = messagesErrorByScope[scopeKey] ?? null;

  const loadMessages = useCallback(async (ch: AgentChannel | null) => {
    const targetScope = ch ? `channel:${ch.id}` : '__everything__';
    const seq = (msgFetchSeqRef.current[targetScope] ?? 0) + 1;
    msgFetchSeqRef.current[targetScope] = seq;
    setMessagesLoadingByScope((prev) => ({ ...prev, [targetScope]: true }));
    try {
      const msgs = await fetchFeedMessages(ch?.name ?? null);
      if (msgFetchSeqRef.current[targetScope] !== seq) return;
      setMessagesByScope((prev) => ({
        ...prev,
        [targetScope]: mergeFeedMessages(prev[targetScope] ?? [], msgs),
      }));
      setMessagesErrorByScope((prev) => ({ ...prev, [targetScope]: null }));
    } catch {
      if (msgFetchSeqRef.current[targetScope] !== seq) return;
      setMessagesErrorByScope((prev) => ({ ...prev, [targetScope]: t('agents.reply.messagesLoadFailed') }));
    } finally {
      if (msgFetchSeqRef.current[targetScope] === seq) {
        setMessagesLoadingByScope((prev) => ({ ...prev, [targetScope]: false }));
      }
    }
  }, [t]);

  useEffect(() => {
    void loadMessages(activeChannel);
    const onChanged = () => { void loadMessages(activeChannel); };
    window.addEventListener('noevia:agents-changed', onChanged);
    return () => {
      window.removeEventListener('noevia:agents-changed', onChanged);
    };
  }, [activeChannel?.id, activeChannel?.name, loadMessages]);

  // A finished run arrives as a new feed card on a poll; its reply is read with it.
  const feedKey = feedItems.map((f) => f.id).join('|');
  const feedKeyRef = useRef(feedKey);
  useEffect(() => {
    if (feedKeyRef.current === feedKey) return;
    feedKeyRef.current = feedKey;
    void loadMessages(activeChannel);
  }, [feedKey, loadMessages]);

  // Reset cached scope state when a channel is deleted so recreating a channel with the same slug starts clean.
  useEffect(() => {
    const validScopes = new Set(['__everything__', ...channels.map((c) => `channel:${c.id}`)]);
    setMessagesByScope((prev) => {
      const stale = Object.keys(prev).filter((k) => !validScopes.has(k));
      if (stale.length === 0) return prev;
      const next = { ...prev };
      for (const k of stale) delete next[k];
      return next;
    });
    setTurnsByScope((prev) => {
      const stale = Object.keys(prev).filter((k) => !validScopes.has(k));
      if (stale.length === 0) return prev;
      const next = { ...prev };
      for (const k of stale) delete next[k];
      return next;
    });
  }, [channels]);

  const handleProposalStatusChange = useCallback(
    (messageId: string, nextStatus: FeedProposalStatus) => {
      const targetScope = scopeKey;
      // Invalidate any in-flight GET snapshot started before this confirm/cancel decision.
      msgFetchSeqRef.current[targetScope] = (msgFetchSeqRef.current[targetScope] ?? 0) + 1;
      setMessagesByScope((prev) => {
        const list = prev[targetScope] ?? [];
        return {
          ...prev,
          [targetScope]: list.map((m) => (
            m.id === messageId && m.proposal
              ? { ...m, proposal: { ...m.proposal, status: nextStatus } }
              : m
          )),
        };
      });
    },
    [scopeKey],
  );

  // Channel specialty editor state
  const [editingPersona, setEditingPersona] = useState(false);
  const [personaDraft, setPersonaDraft] = useState('');
  const [personaBusy, setPersonaBusy] = useState(false);
  const [personaError, setPersonaError] = useState<string | null>(null);

  useEffect(() => {
    setEditingPersona(false);
    setPersonaError(null);
    setPersonaDraft(activeChannel?.personaPrompt ?? '');
    prevLenRef.current = 0;
  }, [activeChannel?.id, activeChannel?.personaPrompt]);

  // Feed control state
  const [ctlBusy, setCtlBusy] = useState<'brief' | 'pause' | null>(null);
  const [ctlNote, setCtlNote] = useState<{ tone: 'ok' | 'error'; text: string; runId?: string } | null>(null);
  const [confirmPause, setConfirmPause] = useState(false);
  const [dismissError, setDismissError] = useState<string | null>(null);

  const [registry, retryHarnesses] = useHarnesses(plusOpen);
  const choices = registry.kind === 'ready' ? registry.harnesses : [];
  const taskHarnessOk = (id: string) => id === 'auto';
  const selectedHarness = choices.find((h) => h.id === provider && taskHarnessOk(h.id) && h.available && (h.signedIn || h.localEndpoint));
  const efforts = { auto: t('agents.draft.auto'), low: t('agents.draft.low'), high: t('agents.draft.high') };

  const knownChannelNames = useMemo(() => new Set(channels.map((c) => c.name)), [channels]);
  const scopedFeedItems = useMemo(
    () => (activeChannel ? feedItems.filter((f) => f.channel === activeChannel.name) : feedItems),
    [feedItems, activeChannel],
  );
  const scopedRuns = useMemo(
    () => (activeChannel ? runs.filter((r) => r.channel === activeChannel.name) : runs),
    [runs, activeChannel],
  );

  const timeline = useMemo(
    () => buildEverythingTimeline(scopedFeedItems, sessionTurns, (ms) => formatClock(new Date(ms), t.locale), persistedMessages),
    [scopedFeedItems, sessionTurns, persistedMessages, t.locale],
  );
  useEffect(() => {
    const el = scrollRef.current;
    if (el && timeline.length > prevLenRef.current) {
      el.scrollTop = el.scrollHeight;
    }
    prevLenRef.current = timeline.length;
  }, [timeline.length, scopeKey]);
  const tasksSummary = useMemo(
    () => countTasksPanelSummary(scopedRuns, scopedFeedItems, activeChannel ? [] : liveCode.tasks),
    [scopedRuns, scopedFeedItems, activeChannel, liveCode.tasks],
  );

  const errorText = backend.error || (!activeChannel ? liveCode.error : null) || messagesError || null;
  const paused = backend.settings?.paused === true;
  // Show a loading state while switching channels or on initial fetch (never flash empty placeholder while feed or messages load).
  const initialLoading = (backend.loading || messagesLoading) && timeline.length === 0 && !errorText;
  const isEmpty = !initialLoading && !errorText && timeline.length === 0;
  const compactDrawer = shell.isMobile || shell.isTablet;
  // Stop all agents is always global: keep it one tap away on phones whenever ANY run is active across any channel.
  const hasRunning = (summary?.running ?? 0) > 0
    || runs.some((r) => r.state === 'running' || r.state === 'queued')
    || liveCode.tasks.some((task) => task.status === 'running');

  const submit = async (e?: FormEvent) => {
    e?.preventDefault();
    const prompt = draft.trim();
    if (!prompt || sending) return;
    setPlusOpen(false);
    setSending(true);
    setSendError(null);
    const targetScope = scopeKey;
    try {
      const tz = browserTimeZone();
      const res = await sendFeedReply({
        text: prompt,
        channel: activeChannel?.name ?? null,
        ...(tz ? { timezone: tz } : {}),
        harness: 'auto',
        effort: effort === 'auto' ? 'medium' : effort,
        approval,
      });
      const failedFiles: string[] = [];
      const hadAttachments = files.length > 0;
      const canUploadAttachments = res.action === 'task' && Boolean(res.runId);
      const keepsAttachments = hadAttachments && !canUploadAttachments;
      if (canUploadAttachments && res.runId) {
        for (const file of files) {
          try {
            const dataBase64 = await fileToBase64(file);
            await uploadRunAttachment(res.runId, {
              name: file.name,
              contentType: file.type || 'application/octet-stream',
              dataBase64,
            });
          } catch {
            failedFiles.push(file.name);
          }
        }
      }
      setDraft('');
      if (!keepsAttachments) setFiles([]);
      const incoming = [res.userMessage, res.replyMessage].filter(
        (m): m is PersistedFeedMessage => Boolean(m),
      );
      if (incoming.length > 0) {
        setMessagesByScope((prev) => ({
          ...prev,
          [targetScope]: mergeFeedMessages(prev[targetScope] ?? [], incoming),
        }));
      } else if (res.runId) {
        const rid = res.runId;
        setTurnsByScope((prev) => ({
          ...prev,
          [targetScope]: [...(prev[targetScope] ?? []), { id: `${rid}-${Date.now()}`, prompt, createdAt: Date.now(), runId: rid }],
        }));
      }
      if (failedFiles.length) {
        setSendError(t('agents.draft.attachFailed', { names: failedFiles.join(', ') }));
      } else if (keepsAttachments) {
        setSendError(t('agents.reply.attachmentsKept'));
      }
      window.dispatchEvent(new Event('noevia:agents-changed'));
      void backend.refresh();
    } catch (err) {
      setSendError(err instanceof AgentsApiError && err.message ? err.message : t('agents.draft.sendFailed'));
    } finally {
      setSending(false);
    }
  };

  const savePersona = async (e: FormEvent) => {
    e.preventDefault();
    if (!activeChannel || personaBusy) return;
    setPersonaBusy(true);
    setPersonaError(null);
    try {
      await updateAgentChannelPersona(activeChannel.id, personaDraft);
      setEditingPersona(false);
    } catch (err) {
      setPersonaError(err instanceof Error ? err.message : t('agents.ctl.failed'));
    } finally {
      setPersonaBusy(false);
    }
  };

  const handleRunBrief = async () => {
    setPlusOpen(false);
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
    setPlusOpen(false);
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

  const handleDismiss = async (id: string) => {
    setDismissError(null);
    try {
      await backend.dismissFeed(id);
    } catch (e) {
      setDismissError(e instanceof Error ? e.message : t('agents.feed.dismissFailed'));
    }
  };

  const handleRetry = () => {
    void backend.refresh();
    void liveCode.refresh();
    void loadMessages(activeChannel);
  };

  return (
    <div
      data-agent-home=""
      data-everything-feed=""
      data-active-channel={activeChannel?.name ?? undefined}
      data-empty={isEmpty ? 'true' : undefined}
      data-agent-empty={isEmpty ? 'true' : undefined}
      aria-label={t('agents.home.homeAria')}
      className="flex min-h-0 flex-1 flex-col"
    >
      {((compactDrawer && !shell.inspectorOpen && tasksSummary.important > 0) || (isMobile && hasRunning)) && (
        <div className="shrink-0 flex flex-wrap items-center justify-center gap-2 px-4 pt-3 pb-1 md:px-6">
          {compactDrawer && !shell.inspectorOpen && tasksSummary.important > 0 && (
            <button
              type="button"
              data-mobile-tasks-pill=""
              onClick={() => shell.setInspectorOpen(true)}
              className="inline-flex min-h-8 phone:min-h-touch items-center gap-2 rounded-full bg-surface px-3.5 py-1 text-xs font-medium text-fg transition-colors duration-instant hover:bg-hover focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
            >
              <span className={cn('size-2 rounded-full', tasksSummary.needsInput > 0 ? 'bg-warning' : 'bg-brand')} aria-hidden />
              <span>{t('agents.feed.openTasks')} · {tasksSummary.important}</span>
            </button>
          )}
          {isMobile && hasRunning && <RunningStop />}
        </div>
      )}

      <div ref={scrollRef} className="min-h-0 flex-1 overflow-y-auto px-4 py-6 md:px-6">
        <div className="mx-auto flex w-full max-w-chat flex-col gap-5">
          {errorText && (
            <div data-agent-banner="" data-tone="error" role="alert" className="flex items-center gap-2.5 rounded-xl bg-danger/10 px-4 py-3 text-sm text-danger">
              <TriangleAlert className="size-4 shrink-0" aria-hidden />
              <span className="min-w-0 flex-1">{errorText}</span>
              <Button type="button" size="sm" variant="ghost" onClick={handleRetry}>
                <RotateCw className="size-3.5" aria-hidden /> {t('common.tryAgain')}
              </Button>
            </div>
          )}

          {paused && (
            <div data-agent-banner="" data-tone="warn" role="status" className="flex items-center gap-2.5 rounded-xl bg-warning/10 px-4 py-3 text-sm text-fg">
              <Pause className="size-4 shrink-0 text-warning" aria-hidden />
              <span className="min-w-0 flex-1">{t('agents.home.pausedNotice')}</span>
              <Button type="button" size="sm" variant="secondary" disabled={ctlBusy !== null} onClick={() => void handleSetPaused(false)}>
                <Play className="size-3.5" aria-hidden /> {t('agents.ctl.resume')}
              </Button>
            </div>
          )}

          {ctlNote && (
            <p role={ctlNote.tone === 'error' ? 'alert' : 'status'} className={cn('text-center text-xs', ctlNote.tone === 'error' ? 'text-danger' : 'text-fg-muted')}>
              {ctlNote.text}
              {ctlNote.runId && (
                <>
                  {' '}
                  <button type="button" onClick={() => onTask(ctlNote.runId!)} className="underline hover:text-fg">
                    {t('agents.feed.inspectRun')}
                  </button>
                </>
              )}
            </p>
          )}

          {dismissError && <p role="alert" className="text-center text-xs text-danger">{dismissError}</p>}

          {activeChannel && (
            <header data-channel-header={activeChannel.name} className="flex w-full flex-col gap-2 rounded-2xl bg-surface px-5 py-4">
              <div className="flex flex-wrap items-center gap-2">
                <Hash className="size-4 shrink-0 text-brand" strokeWidth={1.75} aria-hidden />
                <h1 className="font-display text-lg font-medium text-fg">{activeChannel.name}</h1>
                <span className="rounded-full bg-elevated px-2.5 py-0.5 text-xs text-fg-muted">
                  {t('agents.channel.isolatedNote')}
                </span>
                <button
                  type="button"
                  data-channel-edit-persona=""
                  onClick={() => { setEditingPersona((v) => !v); setPersonaDraft(activeChannel.personaPrompt); setPersonaError(null); }}
                  className="ml-auto inline-flex min-h-7 phone:min-h-touch items-center gap-1 rounded-md px-2 text-xs text-fg-muted hover:bg-hover hover:text-fg"
                >
                  <Pencil className="size-3" aria-hidden />
                  <span>{t('agents.channel.editPersona')}</span>
                </button>
              </div>
              {!editingPersona && activeChannel.personaPrompt && (
                <p data-channel-persona-text="" className="text-xs text-fg-muted">
                  <span className="font-medium text-fg">{t('agents.channel.specialtyLabel')}:</span> {activeChannel.personaPrompt}
                </p>
              )}
              {editingPersona && (
                <form data-channel-persona-form="" onSubmit={(e) => void savePersona(e)} className="flex flex-col gap-2 pt-1">
                  <textarea
                    rows={2}
                    maxLength={4096}
                    data-channel-persona-input=""
                    value={personaDraft}
                    onChange={(e) => setPersonaDraft(e.target.value)}
                    placeholder={t('agents.channel.personaPlaceholder')}
                    aria-label={t('agents.channel.personaPlaceholder')}
                    className="w-full resize-none rounded-lg bg-field px-3 py-2 text-xs text-fg outline-none focus:ring-2 focus:ring-brand placeholder:text-fg-muted"
                  />
                  {personaError && <p role="alert" className="text-xs text-danger">{personaError}</p>}
                  <div className="flex items-center gap-2">
                    <button type="submit" data-channel-persona-save="" disabled={personaBusy} className="btn sm ink">
                      {t('agents.channel.savePersona')}
                    </button>
                    <button type="button" onClick={() => setEditingPersona(false)} className="btn sm ghost">
                      {t('common.cancel')}
                    </button>
                  </div>
                </form>
              )}
            </header>
          )}

          {initialLoading ? (
            <section data-feed-loading="" role="status" className="flex flex-col items-center gap-2 py-14 text-center">
              <p className="text-sm text-fg-muted">{activeChannel ? t('agents.channel.loading') : t('agents.feed.loading')}</p>
            </section>
          ) : isEmpty ? (
            <section data-everything-empty="" className="flex flex-col items-center gap-3 py-14 text-center">
              {!activeChannel && <NoeviaMark data-agent-mark="" className="size-7 text-fg" />}
              {activeChannel ? (
                <>
                  <h2 className="font-display text-xl font-medium text-fg">{t('agents.channel.emptyTitle', { name: activeChannel.name })}</h2>
                  <p className="max-w-md text-sm text-fg-muted">{t('agents.channel.emptyBody')}</p>
                </>
              ) : (
                <>
                  <h1 className="font-display text-2xl font-medium text-fg">{t('agents.feed.emptyTitle')}</h1>
                  <p className="max-w-md text-sm text-fg-muted">{t('agents.feed.emptyBody')}</p>
                  <BriefingScheduleLine />
                </>
              )}
            </section>
          ) : (
            <>
              {!activeChannel && (
                <header className="flex flex-col items-center gap-1 text-center">
                  <NoeviaMark data-agent-mark="" className="size-6 text-fg" />
                  <h1 className="sr-only">{t('agents.title')}</h1>
                  <BriefingScheduleLine />
                  {missionsAvailable && (
                    <Button type="button" size="sm" variant="ghost" data-missions-link="" onClick={() => go('agents', 'missions')}>
                      <History className="size-3.5" aria-hidden /> {t('agents.missions.title')}
                    </Button>
                  )}
                </header>
              )}

              <div role="feed" aria-label={t('agents.feed.aria')} data-feed-stream="" className="flex flex-col gap-4">
                {timeline.map((entry) => (
                  <div key={entry.id} className="flex flex-col gap-2">
                    {entry.showTimestamp && entry.when && (
                      <p className="text-center text-xs text-fg-subtle tabular-nums">{entry.when}</p>
                    )}

                    {entry.kind === 'feed' && (
                      entry.item.kind === 'approval' ? (
                        <FeedApprovalCard
                          item={entry.item}
                          onDecide={backend.decideApproval}
                          onTask={onTask}
                          renderDiff={renderDiff}
                        />
                      ) : (
                        <FeedCheckInCard
                          item={entry.item}
                          channelLink={!activeChannel && entry.item.channel && knownChannelNames.has(entry.item.channel) ? entry.item.channel : null}
                          onTask={onTask}
                          onDismiss={(id) => void handleDismiss(id)}
                        />
                      )
                    )}

                    {entry.kind === 'user' && (
                      <div
                        data-feed-card="user"
                        className="ml-auto max-w-lg rounded-2xl bg-elevated px-4 py-2.5 text-sm text-fg"
                      >
                        {entry.prompt}
                      </div>
                    )}

                    {entry.kind === 'schedule-proposal' && (
                      <FeedScheduleProposalCard
                        id={entry.id}
                        body={entry.body}
                        proposal={entry.proposal}
                        onStatusChange={handleProposalStatusChange}
                      />
                    )}

                    {entry.kind === 'agent-steer' && (
                      <div
                        data-feed-card={entry.steerable ? 'agent-steer' : 'agent-steer-unavailable'}
                        role="status"
                        className="flex w-full flex-wrap items-center gap-2 rounded-2xl bg-surface px-5 py-3.5 text-sm text-fg-muted"
                      >
                        <CornerDownRight className="size-4 shrink-0 text-brand" aria-hidden />
                        <span>{entry.steerable ? t('agents.reply.steered') : (entry.body || t('agents.reply.steerUnavailable'))}</span>
                        {!activeChannel && entry.targetChannel && knownChannelNames.has(entry.targetChannel) && (
                          <button
                            type="button"
                            data-feed-channel-link={entry.targetChannel}
                            onClick={() => goPath('agents', 'channels', entry.targetChannel!)}
                            className="inline-flex min-h-7 phone:min-h-touch items-center gap-1 rounded-full bg-elevated px-2.5 py-0.5 text-xs font-medium text-fg-muted hover:bg-hover hover:text-fg"
                          >
                            <Hash className="size-3 shrink-0" aria-hidden />
                            <span>{entry.targetChannel}</span>
                          </button>
                        )}
                        {entry.runId && (
                          <a
                            href={`#/agents/tasks/${encodeURIComponent(entry.runId)}`}
                            data-draft-open-task=""
                            onClick={(ev) => { ev.preventDefault(); onTask(entry.runId!); }}
                            className="font-medium text-brand underline underline-offset-2 hover:text-fg"
                          >
                            {t('agents.feed.inspectRun')}
                          </a>
                        )}
                      </div>
                    )}

                    {entry.kind === 'agent-result' && (
                      <div
                        data-feed-card={entry.failed ? 'agent-failed' : 'agent-done'}
                        role="status"
                        className="flex w-full flex-col items-start gap-1 rounded-2xl bg-surface px-5 py-3.5 text-sm text-fg-muted"
                      >
                        <span className="font-medium text-fg">
                          {entry.failed ? t('agents.feed.taskFailed') : t('agents.feed.taskDone')}
                        </span>
                        {entry.body && <bdi className="max-w-full break-words">{entry.body}</bdi>}
                        <a
                          href={`#/agents/tasks/${encodeURIComponent(entry.runId)}`}
                          data-draft-open-task=""
                          onClick={(ev) => { ev.preventDefault(); onTask(entry.runId); }}
                          className="inline-flex items-center font-medium text-brand underline underline-offset-2 hover:text-fg phone:min-h-touch"
                        >
                          {t('agents.draft.openTask')}
                        </a>
                      </div>
                    )}

                    {entry.kind === 'agent-route' && (
                      <div
                        data-feed-card="agent-route"
                        role="status"
                        className="flex w-full flex-wrap items-center gap-2 rounded-2xl bg-surface px-5 py-3.5 text-sm text-fg-muted"
                      >
                        {!activeChannel && entry.targetChannel && knownChannelNames.has(entry.targetChannel) && (
                          <button
                            type="button"
                            data-feed-channel-link={entry.targetChannel}
                            onClick={() => goPath('agents', 'channels', entry.targetChannel!)}
                            className="inline-flex min-h-7 phone:min-h-touch items-center gap-1 rounded-full bg-elevated px-2.5 py-0.5 text-xs font-medium text-fg-muted hover:bg-hover hover:text-fg"
                          >
                            <Hash className="size-3 shrink-0" aria-hidden />
                            <span>{entry.targetChannel}</span>
                          </button>
                        )}
                        <span>
                          {t('agents.feed.routedStarted')}{' '}
                          <a
                            href={`#/agents/tasks/${encodeURIComponent(entry.runId)}`}
                            data-draft-open-task=""
                            onClick={(ev) => { ev.preventDefault(); onTask(entry.runId); }}
                            className="font-medium text-brand underline underline-offset-2 hover:text-fg"
                          >
                            {t('agents.draft.openTask')}
                          </a>
                          .
                        </span>
                      </div>
                    )}
                  </div>
                ))}
              </div>
            </>
          )}
        </div>
      </div>

      {/* Bottom-pinned bare composer: + | Message Noevia | mic (unavailable) | send */}
      <div className="shrink-0 px-4 pb-4 pt-2 md:px-6">
        <div className="mx-auto flex w-full max-w-chat flex-col gap-1.5">
          {files.length > 0 && (
            <div data-draft-files="" className="flex flex-wrap gap-1.5 px-1">
              {files.map((file) => (
                <button
                  key={file.name}
                  type="button"
                  aria-label={t('agents.draft.remove', { name: file.name })}
                  onClick={() => setFiles((prev) => prev.filter((f) => f.name !== file.name))}
                  className="inline-flex min-h-7 items-center gap-1.5 rounded-full bg-elevated px-2.5 py-0.5 text-xs text-fg-muted hover:bg-hover hover:text-fg"
                >
                  <FileText className="size-3.5" aria-hidden />
                  <bdi className="max-w-44 truncate">{file.name}</bdi>
                  <X className="size-3" aria-hidden />
                </button>
              ))}
            </div>
          )}

          <form
            data-agent-composer=""
            data-bare-composer=""
            data-active={draft.trim() ? '' : undefined}
            onSubmit={(e) => void submit(e)}
            className="flex items-end gap-2 rounded-2xl bg-field px-3 py-2 focus-within:ring-2 focus-within:ring-ring"
          >
            <input
              type="file"
              multiple
              hidden
              ref={fileInput}
              onChange={(e) => {
                const picked = Array.from(e.currentTarget.files ?? []);
                setFiles((prev) => {
                  const seen = new Set(prev.map((f) => f.name));
                  return [...prev, ...picked.filter((f) => !seen.has(f.name))];
                });
                e.currentTarget.value = '';
              }}
            />

            <Popover open={plusOpen} onOpenChange={setPlusOpen}>
              <PopoverTrigger asChild>
                <button
                  type="button"
                  data-bare-plus=""
                  aria-label={t('agents.feed.plusAria')}
                  aria-expanded={plusOpen}
                  className="inline-flex size-8 phone:min-h-touch phone:min-w-touch shrink-0 items-center justify-center rounded-full text-fg-muted transition-colors duration-instant hover:bg-hover hover:text-fg focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
                >
                  <Plus className="size-4" aria-hidden />
                </button>
              </PopoverTrigger>
              <PopoverContent align="start" side="top" collisionPadding={12} data-bare-menu="" className="flex w-72 flex-col gap-2 p-2.5 text-xs">
                <button
                  type="button"
                  onClick={() => { setPlusOpen(false); fileInput.current?.click(); }}
                  className="flex min-h-8 phone:min-h-touch items-center gap-2 rounded-md px-2 py-1.5 text-left text-sm text-fg hover:bg-hover"
                >
                  <Paperclip className="size-4 text-fg-muted" aria-hidden />
                  <span>{t('agents.feed.attachFiles')}</span>
                </button>

                <div className="border-t border-border pt-2">
                  <p className="px-2 pb-1 text-xs font-medium text-fg-subtle">{t('agents.draft.approval')}</p>
                  {fullAuto ? (
                    <div className="flex flex-col gap-0.5">
                      {(['ask', 'auto'] as const).map((value) => (
                        <button
                          key={value}
                          type="button"
                          data-draft-approval={value === approval ? approval : undefined}
                          data-draft-approval-choice={value}
                          aria-pressed={value === approval}
                          onClick={() => { setPickedApproval(value); }}
                          className="flex min-h-8 phone:min-h-touch items-center gap-2 rounded-md px-2 py-1 text-left text-sm text-fg hover:bg-hover"
                        >
                          {value === 'auto' ? <ShieldCheck className="size-4 text-fg-muted" aria-hidden /> : <Shield className="size-4 text-fg-muted" aria-hidden />}
                          <span className="flex-1">{value === 'auto' ? t('agents.appr.chipAuto') : t('agents.draft.ask')}</span>
                          {value === approval && <Check className="size-4 text-brand" aria-hidden />}
                        </button>
                      ))}
                    </div>
                  ) : (
                    <span data-draft-approval="ask" className="flex items-center gap-2 px-2 py-1 text-sm text-fg-muted">
                      <Shield className="size-4" aria-hidden />
                      <span>{t('agents.draft.ask')}</span>
                    </span>
                  )}
                </div>

                {/* Provider / harness slot (Auto = local harness; ready for L40 external providers one click deep) */}
                <div className="border-t border-border pt-2">
                  <div className="flex items-center justify-between px-2 pb-1">
                    <span className="font-medium text-fg-subtle">{t('agents.draft.provider')}</span>
                    <button type="button" onClick={() => { setPlusOpen(false); shell.openSettings('Providers'); }} className="text-fg-muted underline hover:text-fg">
                      {t('agents.draft.manage')}
                    </button>
                  </div>
                  <button
                    type="button"
                    aria-pressed={!selectedHarness}
                    onClick={() => setProvider(null)}
                    className="flex min-h-8 phone:min-h-touch w-full items-center gap-2 rounded-md px-2 py-1 text-left text-sm text-fg hover:bg-hover"
                  >
                    <NoeviaMark className="size-3.5" />
                    <span className="flex-1">{t('agents.draft.auto')}</span>
                    {!selectedHarness && <Check className="size-4 text-brand" aria-hidden />}
                  </button>
                  {registry.kind === 'error' && (
                    <button type="button" onClick={retryHarnesses} className="px-2 py-1 text-left text-xs text-danger underline">
                      {t('common.tryAgain')}
                    </button>
                  )}
                  {choices.map((h) => (
                    <button
                      key={h.id}
                      type="button"
                      data-draft-harness={h.id}
                      disabled={!taskHarnessOk(h.id) || !h.available || !(h.signedIn || h.localEndpoint)}
                      aria-pressed={h.id === selectedHarness?.id}
                      onClick={() => setProvider(h.id)}
                      className="flex min-h-8 w-full items-center gap-2 rounded-md px-2 py-1 text-left text-xs text-fg-muted hover:bg-hover disabled:opacity-50"
                    >
                      <span className="flex-1 truncate"><bdi>{h.label}</bdi></span>
                      <span className="text-fg-subtle">
                        {!taskHarnessOk(h.id) ? t('agents.draft.autoOnly') : !h.available ? harnessReasonText(h.reason) : h.signedIn ? t('agents.harness.signedIn') : t('agents.harness.signedOut')}
                      </span>
                    </button>
                  ))}
                  <div className="mt-1.5 flex items-center gap-2 px-2">
                    <span id={effortName} className="text-fg-subtle">{t('agents.draft.effort')}</span>
                    <div role="radiogroup" aria-labelledby={effortName} className="ml-auto inline-flex gap-1">
                      {(['auto', 'low', 'high'] as const).map((level) => (
                        <button
                          key={level}
                          type="button"
                          role="radio"
                          aria-checked={effort === level}
                          data-draft-effort={level}
                          onClick={() => setEffort(level)}
                          className={cn(
                            'rounded-sm px-2 py-0.5 text-xs',
                            effort === level ? 'bg-selected font-medium text-fg' : 'text-fg-muted hover:bg-hover',
                          )}
                        >
                          {efforts[level]}
                        </button>
                      ))}
                    </div>
                  </div>
                </div>

                <div className="flex flex-col gap-0.5 border-t border-border pt-2">
                  <button
                    type="button"
                    data-run-brief=""
                    disabled={ctlBusy !== null}
                    onClick={() => void handleRunBrief()}
                    className="flex min-h-8 phone:min-h-touch items-center gap-2 rounded-md px-2 py-1 text-left text-sm text-fg hover:bg-hover disabled:opacity-50"
                  >
                    <Play className="size-4 text-fg-muted" aria-hidden />
                    <span>{t('agents.ctl.runBrief')}</span>
                  </button>
                  <button
                    type="button"
                    disabled={ctlBusy !== null}
                    onClick={() => { if (paused) void handleSetPaused(false); else { setPlusOpen(false); setConfirmPause(true); } }}
                    className="flex min-h-8 phone:min-h-touch items-center gap-2 rounded-md px-2 py-1 text-left text-sm text-fg hover:bg-hover disabled:opacity-50"
                  >
                    {paused ? <Play className="size-4 text-fg-muted" aria-hidden /> : <Pause className="size-4 text-fg-muted" aria-hidden />}
                    <span>{paused ? t('agents.ctl.resume') : t('agents.ctl.pause')}</span>
                  </button>
                </div>

                <div className="flex flex-col gap-0.5 border-t border-border pt-2">
                  {personasAvailable && (
                    <button
                      type="button"
                      data-agent-card="personas"
                      onClick={() => { setPlusOpen(false); go('assistants'); }}
                      className="flex min-h-8 phone:min-h-touch items-center gap-2 rounded-md px-2 py-1 text-left text-sm text-fg hover:bg-hover"
                    >
                      <Users className="size-4 text-fg-muted" aria-hidden />
                      <span>{surfaceLabel(t, 'assistants')}</span>
                    </button>
                  )}
                  {missionsAvailable && (
                    <button
                      type="button"
                      data-agent-card="missions"
                      onClick={() => { setPlusOpen(false); go('agents', 'missions'); }}
                      className="flex min-h-8 phone:min-h-touch items-center gap-2 rounded-md px-2 py-1 text-left text-sm text-fg hover:bg-hover"
                    >
                      <History className="size-4 text-fg-muted" aria-hidden />
                      <span>{t('agents.missions.title')}</span>
                    </button>
                  )}
                  {workflowsAvailable && (
                    <button
                      type="button"
                      data-agent-card="workflows"
                      onClick={() => { setPlusOpen(false); go('agents', 'workflows'); }}
                      className="flex min-h-8 phone:min-h-touch items-center gap-2 rounded-md px-2 py-1 text-left text-sm text-fg hover:bg-hover"
                    >
                      <Workflow className="size-4 text-fg-muted" aria-hidden />
                      <span>{t('agents.workflows.title')}</span>
                    </button>
                  )}
                  <button
                    type="button"
                    onClick={() => { setPlusOpen(false); go('agents', 'tasks'); }}
                    className="flex min-h-8 phone:min-h-touch items-center gap-2 rounded-md px-2 py-1 text-left text-sm text-fg hover:bg-hover"
                  >
                    <ListChecks className="size-4 text-fg-muted" aria-hidden />
                    <span>{t('agents.home.allTasks')}</span>
                  </button>
                  <button
                    type="button"
                    onClick={() => { setPlusOpen(false); go('agents', 'access'); }}
                    className="flex min-h-8 phone:min-h-touch items-center gap-2 rounded-md px-2 py-1 text-left text-sm text-fg hover:bg-hover"
                  >
                    <Wrench className="size-4 text-fg-muted" aria-hidden />
                    <span>{t('agents.home.whatAgentsUse')}</span>
                  </button>
                </div>
              </PopoverContent>
            </Popover>

            <label className="sr-only" htmlFor="agent-home-draft">{t('agents.home.draftLabel')}</label>
            <textarea
              id="agent-home-draft"
              rows={1}
              autoComplete="off"
              value={draft}
              disabled={sending}
              onChange={(e) => { setDraft(e.target.value); if (sendError) setSendError(null); }}
              onKeyDown={(e) => {
                if (e.key === 'Enter' && (!e.shiftKey || e.metaKey || e.ctrlKey)) {
                  e.preventDefault();
                  void submit();
                }
              }}
              placeholder={activeChannel ? t('agents.channel.composerPlaceholder', { name: activeChannel.name }) : t('agents.feed.composerPlaceholder')}
              className="max-h-32 min-h-8 min-w-0 flex-1 resize-none bg-transparent py-1.5 text-sm text-fg outline-none placeholder:text-fg-subtle"
            />

            <button
              type="button"
              disabled
              data-bare-mic=""
              title={t('agents.feed.micUnavailable')}
              aria-label={t('agents.feed.micUnavailable')}
              className="inline-flex size-8 phone:min-h-touch phone:min-w-touch shrink-0 items-center justify-center rounded-full text-fg-subtle opacity-50"
            >
              <MicOff className="size-4" aria-hidden />
            </button>

            <button
              type="submit"
              data-draft-send=""
              disabled={!draft.trim() || sending}
              title={sending ? t('agents.draft.sending') : t('agents.draft.send')}
              aria-label={sending ? t('agents.draft.sending') : t('agents.draft.send')}
              className={cn(
                'inline-flex size-8 phone:min-h-touch phone:min-w-touch shrink-0 items-center justify-center rounded-full transition-colors duration-instant focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring disabled:opacity-40',
                draft.trim() ? 'bg-brand text-brand-fg' : 'bg-selected text-fg-muted',
              )}
            >
              <ArrowUp className="size-4" aria-hidden />
            </button>
          </form>

          {sendError && <p role="alert" data-draft-error="" className="px-2 text-xs text-danger">{sendError}</p>}
          <p data-composer-hint="" className="px-2 text-center text-xs text-fg-subtle">{t('agents.feed.composerHint')}</p>
        </div>
      </div>

      <AlertDialog open={confirmPause} onOpenChange={setConfirmPause}>
        <AlertDialogContent>
          <AlertDialogHeader>
            <AlertDialogTitle>{t('agents.ctl.pauseTitle')}</AlertDialogTitle>
            <AlertDialogDescription>{t('agents.ctl.pauseBody')}</AlertDialogDescription>
          </AlertDialogHeader>
          <AlertDialogFooter>
            <AlertDialogCancel>{t('common.cancel')}</AlertDialogCancel>
            <AlertDialogAction className={buttonVariants({ variant: 'default' })} onClick={() => { setConfirmPause(false); void handleSetPaused(true); }}>
              {t('agents.ctl.pause')}
            </AlertDialogAction>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>
    </div>
  );
}
