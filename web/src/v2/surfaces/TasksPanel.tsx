import { useCallback, useEffect, useMemo, useState, type FormEvent } from 'react';
import {
  Archive,
  ArchiveRestore,
  ArrowUpRight,
  CalendarClock,
  Check,
  ChevronRight,
  Clock,
  CornerDownLeft,
  LayoutTemplate,
  ListFilter,
  Minus,
  MoreHorizontal,
  Pause,
  Play,
  Plus,
  RotateCw,
  Search,
  Sparkles,
  Trash2,
  Workflow,
  X,
} from 'lucide-react';
import { cn } from '../lib/utils';
import { staggerStyle } from '../lib/motion';
import { plainError } from '../lib/errors';
import { Button } from '../components/ui/button';
import { Collapsible, CollapsibleContent, CollapsibleTrigger } from '../components/ui/collapsible';
import { DropdownMenu, DropdownMenuContent, DropdownMenuItem, DropdownMenuTrigger } from '../components/ui/dropdown-menu';
import { cancelTask } from '../../shared/code/api';
import { useActiveTasks } from '../data/active-tasks';
import { AGENTS_CHANGED, startTaskRun } from '../data/agents-api';
import {
  createAgentSchedule,
  deleteAgentSchedule,
  fetchAgentSchedules,
  parseSchedulePhrase,
  setAgentScheduleEnabled,
  viewerTimeZone,
  type AgentSchedule,
  type ScheduleProposal,
} from '../data/agents-schedules-api';
import { useFeature } from '../data/features';
import { flowStarters, type FlowStarter } from '../data/flow-starters';
import { FlowsApiError, listFlows, setFlowEnabled, type Flow } from '../data/flows-api';
import { FlowStarterScheduleDialog } from './NativeWorkflowStarters';
import { describeCron, FlowTriggers } from './NativeWorkflowTriggers';
import { describeInterruptedReason, describeQueuedReason } from '../data/agents-parse';
import { shortAge } from '../data/workspace';
import type { AgentTask } from '../data/agents-types';
import { go } from '../shell/routes';
import { useT } from '../i18n';
import { formatClock, formatMonthDay } from '../i18n/format';
import '../i18n/agents';
import '../i18n/common';
import type { AgentHomeFeedItem } from './AgentHome';
import {
  buildTasksPanelGroups,
  type TaskRingKind,
  type TasksPanelFilter,
  type TasksPanelItem,
  type TasksPanelTab,
} from './tasks-panel-model';

export interface TasksPanelProps {
  runs: AgentTask[];
  feedItems: AgentHomeFeedItem[];
  onOpenRun: (id: string) => void;
  onCancelRun: (id: string) => Promise<void>;
  onArchiveRun: (id: string, archived?: boolean) => Promise<void>;
  onRefresh: () => Promise<void>;
  /** When set, strictly scopes the panel and quick-add to this `#channel`. */
  channelName?: string | null;
}

const TABS: readonly { id: TasksPanelTab; key: 'agents.tasksPanel.tabAll' | 'agents.tasksPanel.tabSuggested' | 'agents.tasksPanel.tabScheduled' }[] = [
  { id: 'all', key: 'agents.tasksPanel.tabAll' },
  { id: 'suggested', key: 'agents.tasksPanel.tabSuggested' },
  { id: 'scheduled', key: 'agents.tasksPanel.tabScheduled' },
];

const FILTERS: readonly { id: TasksPanelFilter; key: 'agents.tasksPanel.filterAll' | 'agents.tasksPanel.filterNeedsInput' | 'agents.tasksPanel.filterRunning' | 'agents.tasksPanel.filterReady' }[] = [
  { id: 'all', key: 'agents.tasksPanel.filterAll' },
  { id: 'needs-input', key: 'agents.tasksPanel.filterNeedsInput' },
  { id: 'running', key: 'agents.tasksPanel.filterRunning' },
  { id: 'ready-for-review', key: 'agents.tasksPanel.filterReady' },
];

function StatusRing({ ring }: { ring: TaskRingKind }) {
  if (ring === 'needs-input') {
    return (
      <svg viewBox="0 0 16 16" className="mt-0.5 size-4 shrink-0 text-warning" aria-hidden="true" data-status-ring="needs-input">
        <circle cx="8" cy="8" r="5.5" fill="none" stroke="currentColor" strokeWidth="1.75" strokeDasharray="24 11" strokeLinecap="round" />
      </svg>
    );
  }
  if (ring === 'running') {
    return (
      <svg viewBox="0 0 16 16" className="mt-0.5 size-4 shrink-0 text-brand motion-safe:animate-spin" aria-hidden="true" data-status-ring="running">
        <circle cx="8" cy="8" r="5.5" fill="none" stroke="currentColor" strokeWidth="1.75" strokeDasharray="3.2 3.2" strokeLinecap="round" />
      </svg>
    );
  }
  if (ring === 'ready-for-review') {
    return (
      <svg viewBox="0 0 16 16" className="mt-0.5 size-4 shrink-0 text-success" aria-hidden="true" data-status-ring="ready-for-review">
        <circle cx="8" cy="8" r="5.5" fill="none" stroke="currentColor" strokeWidth="1.75" />
      </svg>
    );
  }
  if (ring === 'failed') {
    return (
      <svg viewBox="0 0 16 16" className="mt-0.5 size-4 shrink-0 text-danger" aria-hidden="true" data-status-ring="failed">
        <circle cx="8" cy="8" r="5.5" fill="none" stroke="currentColor" strokeWidth="1.75" strokeDasharray="16 5" />
      </svg>
    );
  }
  return (
    <svg viewBox="0 0 16 16" className="mt-0.5 size-4 shrink-0 text-fg-subtle" aria-hidden="true" data-status-ring="resolved">
      <circle cx="8" cy="8" r="5.5" fill="none" stroke="currentColor" strokeWidth="1.5" />
      <path d="M5.5 8.2L7.2 9.8L10.6 6.4" fill="none" stroke="currentColor" strokeWidth="1.5" strokeLinecap="round" strokeLinejoin="round" />
    </svg>
  );
}

const STATUS_TONE: Record<TaskRingKind, string> = {
  'needs-input': 'text-warning',
  running: 'text-fg-muted',
  'ready-for-review': 'text-success',
  failed: 'text-danger',
  resolved: 'text-fg-subtle',
};

function TaskRow({
  item,
  index = 0,
  animate = true,
  busy,
  onOpen,
  onCancel,
  onArchiveRun,
}: {
  item: TasksPanelItem;
  index?: number;
  animate?: boolean;
  busy: boolean;
  onOpen: (item: TasksPanelItem) => void;
  onCancel: (item: TasksPanelItem) => void;
  onArchiveRun: (id: string, archived: boolean) => void;
}) {
  const t = useT();
  const title = item.title || (item.source === 'code' ? t('agents.code.untitled') : item.runId);
  const age = item.age || (item.updatedAt ? shortAge(item.updatedAt) : '');
  const statusLabel = (() => {
    if (item.ring === 'needs-input') return t('agents.tasksPanel.ringNeedsInput');
    if (item.ring === 'running') return item.state === 'queued' ? t('agents.tasksPanel.ringQueued') : t('agents.tasksPanel.ringRunning');
    if (item.ring === 'ready-for-review') return t('agents.tasksPanel.ringReady');
    if (item.ring === 'failed') return t('agents.tasksPanel.ringFailed');
    return t('agents.tasksPanel.ringResolved');
  })();

  const detail = (() => {
    if (item.approvalDetail) return item.approvalDetail;
    if (item.state === 'queued' && (item.reason === 'busy' || item.reason === 'no-model' || item.reason === 'loading')) return describeQueuedReason(item.reason) ?? '';
    if (item.state === 'interrupted' && item.reason === 'needs_reconcile') return describeInterruptedReason(item.reason) ?? '';
    if (item.excerpt && item.excerpt.lines[0]) return item.excerpt.lines[0];
    return '';
  })();

  const canCancel = !item.archived && (item.state === 'running' || item.state === 'queued' || item.state === 'needs-input');
  const canArchive = item.source === 'run' && !item.archived && (item.state === 'done' || item.state === 'failed' || item.state === 'cancelled' || item.state === 'interrupted');
  const channelLabel = item.channel && item.channel !== 'brief' && item.channel !== 'general' ? item.channel : '';

  return (
    <li data-tasks-panel-row={item.id} data-task-ring={item.ring} style={animate ? staggerStyle(index) : undefined} className={cn(animate && 'nv-list-item', 'group flex flex-col gap-1.5 py-1.5')}>
      <div className="flex items-start gap-2.5">
        <button
          type="button"
          data-tasks-row-open={item.runId}
          onClick={() => onOpen(item)}
          className="flex min-h-8 phone:min-h-touch min-w-0 flex-1 items-start gap-2.5 rounded-md px-1.5 py-1 text-left transition-colors duration-instant hover:bg-hover focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
        >
          <StatusRing ring={item.ring} />
          <span className="min-w-0 flex-1">
            <span className="flex items-baseline gap-2">
              <span className="min-w-0 flex-1 truncate text-sm font-medium text-fg">{title}</span>
              {age && <span className="shrink-0 text-xs text-fg-subtle tabular-nums">{age}</span>}
            </span>
            <span className="mt-0.5 flex items-baseline gap-1.5 text-xs">
              <span className={cn('shrink-0 font-medium', STATUS_TONE[item.ring])}>{statusLabel}</span>
              {detail && <span className="min-w-0 flex-1 truncate text-fg-subtle">· {detail}</span>}
              {channelLabel && <span className="ml-auto shrink-0 text-fg-subtle">{channelLabel}</span>}
            </span>
          </span>
        </button>

        <DropdownMenu>
          <DropdownMenuTrigger asChild>
            <Button
              variant="ghost"
              size="icon-sm"
              disabled={busy}
              data-tasks-row-actions={item.id}
              aria-label={t('agents.tasks.actions', { title })}
              className="mt-0.5 shrink-0 opacity-70 hover:opacity-100 focus-visible:opacity-100"
            >
              <MoreHorizontal className="size-4" aria-hidden />
            </Button>
          </DropdownMenuTrigger>
          <DropdownMenuContent align="end">
            <DropdownMenuItem onSelect={() => onOpen(item)}>
              <ArrowUpRight className="size-4" aria-hidden /> {t('agents.tasksPanel.openDetails')}
            </DropdownMenuItem>
            {canCancel && (
              <DropdownMenuItem
                data-tasks-row-stop={item.id}
                aria-label={t('agents.home.stopRunNamed', { name: item.title })}
                onSelect={() => onCancel(item)}
              >
                <Minus className="size-4" aria-hidden /> {t('agents.home.stopRun')}
              </DropdownMenuItem>
            )}
            {canArchive && (
              <DropdownMenuItem onSelect={() => onArchiveRun(item.runId, true)}>
                <Archive className="size-4" aria-hidden /> {t('agents.tasks.archive')}
              </DropdownMenuItem>
            )}
            {item.source === 'run' && item.archived && (
              <DropdownMenuItem onSelect={() => onArchiveRun(item.runId, false)}>
                <ArchiveRestore className="size-4" aria-hidden /> {t('agents.tasks.unarchive')}
              </DropdownMenuItem>
            )}
          </DropdownMenuContent>
        </DropdownMenu>
      </div>

      {item.ring === 'ready-for-review' && item.excerpt && (
        <div className="ml-3.5 border-l border-border pl-4">
          <button
            type="button"
            data-tasks-excerpt={item.runId}
            aria-label={t('agents.tasksPanel.excerptAria', { title })}
            onClick={() => onOpen(item)}
            className="flex w-full flex-col gap-1 rounded-md bg-elevated p-2.5 text-left text-xs text-fg-muted transition-colors duration-instant hover:bg-hover focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
          >
            {item.excerpt.lines.map((line, i) => (
              <span key={`${i}-${line}`} className="line-clamp-1 block text-fg-muted">{line}</span>
            ))}
          </button>
        </div>
      )}
    </li>
  );
}

/**
 * Collapsible right Tasks panel for Agents mode:
 * - All | Suggested | Scheduled switcher + filter + search
 * - One-line quick-add (starts a real task run with safe ask default, or parses + confirms a plain-language schedule)
 * - Grouped rows (Important, Resolved accordion, Archived accordion) across agent runs, approvals, and active code tasks
 *   so the panel always matches AgentHome's Needs you and Running lists
 * - Every row opens the full inspectable RunDetail or Project task view so background work is never a black box.
 */
export function TasksPanel({
  runs,
  feedItems,
  onOpenRun,
  onCancelRun,
  onArchiveRun,
  onRefresh,
  channelName = null,
}: TasksPanelProps) {
  const t = useT();
  const liveCode = useActiveTasks();
  const { on: nativeWorkflows } = useFeature('nativeWorkflows');
  const [tab, setTab] = useState<TasksPanelTab>('all');
  const [filterOpen, setFilterOpen] = useState(false);
  const [filter, setFilter] = useState<TasksPanelFilter>('all');
  const [searchOpen, setSearchOpen] = useState(false);
  const [query, setQuery] = useState('');

  const [importantOpen, setImportantOpen] = useState(true);
  const [resolvedOpen, setResolvedOpen] = useState(false);
  const [archivedOpen, setArchivedOpen] = useState(false);

  const [draft, setDraft] = useState('');
  const [addBusy, setAddBusy] = useState(false);
  const [addError, setAddError] = useState<string | null>(null);
  const [startedRunId, setStartedRunId] = useState<string | null>(null);

  const [rowBusy, setRowBusy] = useState<string | null>(null);
  const [rowError, setRowError] = useState<string | null>(null);

  const [schedules, setSchedules] = useState<AgentSchedule[] | null>(null);
  const [schedulesAvailable, setSchedulesAvailable] = useState(true);
  const [schedulesLoading, setSchedulesLoading] = useState(false);
  const [schedulesError, setSchedulesError] = useState<string | null>(null);
  const [scheduleDraft, setScheduleDraft] = useState('');
  const [scheduleBusy, setScheduleBusy] = useState(false);
  const [proposal, setProposal] = useState<ScheduleProposal | null>(null);
  const [scheduleActionError, setScheduleActionError] = useState<string | null>(null);
  const [scheduleRowBusy, setScheduleRowBusy] = useState<string | null>(null);

  const [flows, setFlows] = useState<Flow[] | null>(null);
  const [flowsAvailable, setFlowsAvailable] = useState(true);
  const [flowsLoading, setFlowsLoading] = useState(false);
  const [flowsError, setFlowsError] = useState<string | null>(null);
  const [flowRowBusy, setFlowRowBusy] = useState<string | null>(null);
  const [flowNotice, setFlowNotice] = useState<{ tone: 'info' | 'error'; text: string } | null>(null);
  const [timingFlowId, setTimingFlowId] = useState<string | null>(null);
  const [addingStarter, setAddingStarter] = useState<FlowStarter | null>(null);

  const loadSchedules = useCallback(async () => {
    setSchedulesLoading(true);
    setSchedulesError(null);
    try {
      const list = await fetchAgentSchedules();
      if (list === null) {
        setSchedulesAvailable(false);
        setSchedules([]);
      } else {
        setSchedulesAvailable(true);
        setSchedules(list);
      }
    } catch (e) {
      setSchedulesError(e instanceof Error ? e.message : t('agents.tasksPanel.scheduleLoadError'));
    } finally {
      setSchedulesLoading(false);
    }
  }, [t]);

  const loadFlows = useCallback(async () => {
    if (!nativeWorkflows) return;
    setFlowsLoading(true);
    setFlowsError(null);
    try {
      const list = await listFlows();
      setFlowsAvailable(true);
      setFlows(list);
    } catch (e) {
      if (e instanceof FlowsApiError && (e.status === 401 || e.status === 403 || e.status === 404)) {
        setFlowsAvailable(false);
        setFlows([]);
      } else {
        setFlowsError(e instanceof Error ? e.message : t('agents.tasksPanel.workflowLoadError'));
      }
    } finally {
      setFlowsLoading(false);
    }
  }, [nativeWorkflows, t]);

  useEffect(() => {
    if (tab === 'scheduled' && schedules === null && !schedulesLoading && !schedulesError) {
      void loadSchedules();
    }
  }, [tab, schedules, schedulesLoading, schedulesError, loadSchedules]);

  useEffect(() => {
    if (tab === 'scheduled' && nativeWorkflows && flows === null && !flowsLoading && !flowsError) {
      void loadFlows();
    }
  }, [tab, nativeWorkflows, flows, flowsLoading, flowsError, loadFlows]);

  const scopedRuns = useMemo(
    () => (channelName ? runs.filter((r) => r.channel === channelName) : runs),
    [runs, channelName],
  );
  const scopedFeed = useMemo(
    () => (channelName ? feedItems.filter((f) => f.channel === channelName) : feedItems),
    [feedItems, channelName],
  );
  const groups = useMemo(
    () => buildTasksPanelGroups(scopedRuns, scopedFeed, {
      query,
      filter,
      codeTasks: channelName ? [] : liveCode.tasks,
    }),
    [scopedRuns, scopedFeed, query, filter, channelName, liveCode.tasks],
  );

  const filteredSchedules = useMemo(() => {
    const list = schedules ?? [];
    const needle = query.trim().toLowerCase();
    if (!needle) return list;
    return list.filter(
      (s) => s.title.toLowerCase().includes(needle)
        || s.description.toLowerCase().includes(needle)
        || s.prompt.toLowerCase().includes(needle),
    );
  }, [schedules, query]);

  const scheduledFlows = useMemo(() => {
    if (!nativeWorkflows || !flowsAvailable) return [];
    const list = (flows ?? []).filter((f) => f.schedule !== null);
    const needle = query.trim().toLowerCase();
    if (!needle) return list;
    return list.filter(
      (f) => f.name.toLowerCase().includes(needle)
        || f.description.toLowerCase().includes(needle)
        || (f.schedule ? describeCron(f.schedule.cron).toLowerCase().includes(needle) : false),
    );
  }, [nativeWorkflows, flowsAvailable, flows, query]);

  const visibleTemplates = useMemo(() => {
    if (!nativeWorkflows || !flowsAvailable) return [];
    const list = flowStarters();
    const needle = query.trim().toLowerCase();
    if (!needle) return list;
    return list.filter(
      (st) => st.definition.name.toLowerCase().includes(needle)
        || st.definition.description.toLowerCase().includes(needle),
    );
  }, [nativeWorkflows, flowsAvailable, query]);

  const existingFlowNames = useMemo(
    () => new Set((flows ?? []).map((f) => f.name)),
    [flows],
  );

  const timingFlow = useMemo(
    () => (timingFlowId ? (flows ?? []).find((f) => f.id === timingFlowId) ?? null : null),
    [timingFlowId, flows],
  );

  const submitQuickTask = async (e: FormEvent) => {
    e.preventDefault();
    const prompt = draft.trim();
    if (!prompt || addBusy) return;
    setAddBusy(true);
    setAddError(null);
    setStartedRunId(null);
    try {
      const { runId } = await startTaskRun({
        prompt,
        harness: 'auto',
        approval: 'ask',
        ...(channelName ? { channel: channelName } : {}),
      });
      setDraft('');
      setStartedRunId(runId);
      setImportantOpen(true);
      window.dispatchEvent(new Event(AGENTS_CHANGED));
      await onRefresh();
    } catch (err) {
      setAddError(err instanceof Error ? err.message : t('agents.tasksPanel.addFailed'));
    } finally {
      setAddBusy(false);
    }
  };

  const submitSchedulePhrase = async (e: FormEvent) => {
    e.preventDefault();
    const text = scheduleDraft.trim();
    if (!text || scheduleBusy) return;
    setScheduleBusy(true);
    setScheduleActionError(null);
    setProposal(null);
    try {
      const parsed = await parseSchedulePhrase(text, viewerTimeZone(), true);
      setProposal(parsed);
    } catch (err) {
      setScheduleActionError(err instanceof Error ? err.message : t('agents.tasksPanel.scheduleParseError'));
    } finally {
      setScheduleBusy(false);
    }
  };

  const confirmScheduleProposal = async () => {
    if (!proposal || scheduleBusy) return;
    setScheduleBusy(true);
    setScheduleActionError(null);
    try {
      await createAgentSchedule({
        rule: proposal.rule,
        timezone: proposal.timezone || viewerTimeZone(),
        kind: proposal.kind,
        prompt: proposal.task ?? undefined,
        enabled: true,
      });
      setProposal(null);
      setScheduleDraft('');
      await loadSchedules();
    } catch (err) {
      setScheduleActionError(err instanceof Error ? err.message : t('agents.tasksPanel.scheduleSaveError'));
    } finally {
      setScheduleBusy(false);
    }
  };

  const handleOpenItem = (item: TasksPanelItem) => {
    if (item.codeTask) {
      go('projects', item.codeTask.projectId);
      return;
    }
    onOpenRun(item.runId);
  };

  const handleCancelItem = async (item: TasksPanelItem) => {
    setRowBusy(item.id);
    setRowError(null);
    try {
      if (item.codeTask) {
        await cancelTask(item.codeTask.projectId, item.codeTask.id);
        await liveCode.refresh();
      } else {
        await onCancelRun(item.runId);
      }
    } catch (err) {
      setRowError(
        item.codeTask
          ? plainError(err, t('agents.code.cancelFailed'))
          : err instanceof Error ? err.message : t('agents.tasks.actionFailed'),
      );
    } finally {
      setRowBusy(null);
    }
  };

  const handleArchiveRun = async (id: string, archived: boolean) => {
    setRowBusy(id);
    setRowError(null);
    try {
      await onArchiveRun(id, archived);
    } catch (err) {
      setRowError(err instanceof Error ? err.message : t('agents.tasks.actionFailed'));
    } finally {
      setRowBusy(null);
    }
  };

  const handleToggleSchedule = async (s: AgentSchedule) => {
    setScheduleRowBusy(s.id);
    setScheduleActionError(null);
    try {
      const updated = await setAgentScheduleEnabled(s.id, !s.enabled);
      setSchedules((prev) => (prev ? prev.map((x) => (x.id === updated.id ? updated : x)) : prev));
    } catch (err) {
      setScheduleActionError(err instanceof Error ? err.message : t('agents.tasksPanel.scheduleUpdateError'));
    } finally {
      setScheduleRowBusy(null);
    }
  };

  const handleDeleteSchedule = async (id: string) => {
    setScheduleRowBusy(id);
    setScheduleActionError(null);
    try {
      await deleteAgentSchedule(id);
      setSchedules((prev) => (prev ? prev.filter((x) => x.id !== id) : prev));
    } catch (err) {
      setScheduleActionError(err instanceof Error ? err.message : t('agents.tasksPanel.scheduleUpdateError'));
    } finally {
      setScheduleRowBusy(null);
    }
  };

  const handleToggleFlow = async (flow: Flow) => {
    setFlowRowBusy(flow.id);
    setFlowNotice(null);
    try {
      const removed = await setFlowEnabled(flow.id, !flow.enabled);
      if (removed) {
        setFlowNotice({ tone: 'error', text: t('agents.flows.auto.removed', { name: flow.name }) });
      }
      await loadFlows();
    } catch (err) {
      setFlowNotice({ tone: 'error', text: err instanceof Error ? err.message : t('agents.tasksPanel.scheduleUpdateError') });
    } finally {
      setFlowRowBusy(null);
    }
  };

  const formatFlowNext = (flow: Flow): string | null => {
    if (!flow.enabled || !flow.schedule?.nextRunAt) return null;
    const dt = new Date(flow.schedule.nextRunAt);
    return `${formatMonthDay(dt, t.locale)} ${formatClock(dt, t.locale)}`;
  };

  const formatScheduleNext = (s: AgentSchedule): string | null => {
    if (!s.enabled) return null;
    if (s.nextRunAt !== null) {
      const dt = new Date(s.nextRunAt);
      return `${formatMonthDay(dt, t.locale)} ${formatClock(dt, t.locale)}`;
    }
    return s.nextRun;
  };

  const formatScheduleLastResult = (result: string): string => {
    switch (result) {
      case 'started': return t('agents.tasksPanel.scheduleResult.started');
      case 'busy': return t('agents.tasksPanel.scheduleResult.busy');
      case 'paused': return t('agents.tasksPanel.scheduleResult.paused');
      case 'cap': return t('agents.tasksPanel.scheduleResult.cap');
      case 'not_allowed': return t('agents.tasksPanel.scheduleResult.notAllowed');
      case 'channel_missing': return t('agents.tasksPanel.scheduleResult.channelMissing');
      case 'missed': return t('agents.tasksPanel.scheduleResult.missed');
      case 'error': return t('agents.tasksPanel.scheduleResult.error');
      default: return result;
    }
  };

  const hasFilterOrQuery = query.trim().length > 0 || filter !== 'all';

  return (
    <div data-tasks-panel="" className="flex flex-col gap-3">
      <div className="flex items-center gap-1.5">
        <div
          role="radiogroup"
          aria-label={t('agents.tasksPanel.tabsAria')}
          className="inline-flex min-w-0 flex-1 items-center gap-0.5 rounded-md bg-field p-0.5 text-xs"
          onKeyDown={(e) => {
            const idx = TABS.findIndex((o) => o.id === tab);
            const next = e.key === 'ArrowRight' || e.key === 'ArrowDown'
              ? (idx + 1) % TABS.length
              : e.key === 'ArrowLeft' || e.key === 'ArrowUp'
                ? (idx - 1 + TABS.length) % TABS.length
                : e.key === 'Home'
                  ? 0
                  : e.key === 'End'
                    ? TABS.length - 1
                    : -1;
            if (next < 0) return;
            e.preventDefault();
            setTab(TABS[next].id);
            (e.currentTarget.querySelectorAll('[role=radio]')[next] as HTMLElement | undefined)?.focus();
          }}
        >
          {TABS.map((opt) => {
            const selected = tab === opt.id;
            return (
              <button
                key={opt.id}
                type="button"
                role="radio"
                data-tasks-tab={opt.id}
                aria-checked={selected}
                tabIndex={selected ? 0 : -1}
                onClick={() => setTab(opt.id)}
                className={cn(
                  'min-h-7 phone:min-h-touch flex-1 truncate rounded-sm px-2 py-1 text-center font-medium transition-colors duration-instant focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring',
                  selected ? 'bg-selected text-fg' : 'text-fg-muted hover:text-fg',
                )}
              >
                {t(opt.key)}
              </button>
            );
          })}
        </div>

        {tab === 'all' && (
          <Button
            type="button"
            variant={filterOpen || filter !== 'all' ? 'secondary' : 'ghost'}
            size="icon-sm"
            data-tasks-filter-toggle=""
            aria-label={t('agents.tasksPanel.filterAria')}
            aria-expanded={filterOpen}
            onClick={() => setFilterOpen((v) => !v)}
          >
            <ListFilter className="size-4" aria-hidden />
          </Button>
        )}

        <Button
          type="button"
          variant={searchOpen || query ? 'secondary' : 'ghost'}
          size="icon-sm"
          data-tasks-search-toggle=""
          aria-label={t('agents.tasksPanel.searchAria')}
          aria-expanded={searchOpen}
          onClick={() => setSearchOpen((v) => !v)}
        >
          <Search className="size-4" aria-hidden />
        </Button>
      </div>

      {searchOpen && (
        <div className="flex items-center gap-1.5 rounded-md bg-field px-2.5 py-1.5 focus-within:ring-2 focus-within:ring-ring">
          <Search className="size-3.5 shrink-0 text-fg-subtle" aria-hidden />
          <input
            type="search"
            value={query}
            onChange={(e) => setQuery(e.target.value)}
            placeholder={t('agents.tasksPanel.searchPlaceholder')}
            aria-label={t('agents.tasksPanel.searchAria')}
            data-tasks-search=""
            className="min-w-0 flex-1 bg-transparent text-xs text-fg outline-none placeholder:text-fg-subtle"
          />
          {query && (
            <button
              type="button"
              aria-label={t('agents.tasksPanel.clearSearch')}
              onClick={() => setQuery('')}
              className="rounded-sm p-0.5 text-fg-subtle hover:text-fg"
            >
              <X className="size-3.5" aria-hidden />
            </button>
          )}
        </div>
      )}

      {tab === 'all' && filterOpen && (
        <div role="group" aria-label={t('agents.tasksPanel.filterAria')} data-tasks-filters="" className="flex flex-wrap gap-1">
          {FILTERS.map((f) => (
            <button
              key={f.id}
              type="button"
              data-tasks-filter={f.id}
              aria-pressed={filter === f.id}
              onClick={() => setFilter(f.id)}
              className={cn(
                'min-h-7 rounded-full px-2.5 py-0.5 text-xs transition-colors duration-instant focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring',
                filter === f.id ? 'bg-selected font-medium text-fg' : 'bg-field text-fg-muted hover:bg-hover hover:text-fg',
              )}
            >
              {t(f.key)}
            </button>
          ))}
        </div>
      )}

      {tab !== 'scheduled' ? (
        <div className="flex flex-col gap-1.5">
          <form
            data-tasks-quick-add=""
            onSubmit={(e) => void submitQuickTask(e)}
            className="flex items-center gap-2 rounded-lg bg-field px-2.5 py-1.5 focus-within:ring-2 focus-within:ring-ring"
          >
            <Plus className="size-4 shrink-0 text-fg-subtle" aria-hidden />
            <input
              type="text"
              value={draft}
              disabled={addBusy}
              onChange={(e) => { setDraft(e.target.value); if (addError) setAddError(null); }}
              placeholder={t('agents.tasksPanel.addPlaceholder')}
              aria-label={t('agents.tasksPanel.addAria')}
              data-tasks-add-input=""
              className="min-h-7 min-w-0 flex-1 bg-transparent text-sm text-fg outline-none placeholder:text-fg-subtle"
            />
            <button
              type="submit"
              disabled={!draft.trim() || addBusy}
              data-tasks-add-submit=""
              aria-label={t('agents.tasksPanel.addSubmit')}
              className="inline-flex size-7 shrink-0 items-center justify-center rounded-md text-fg-subtle transition-colors duration-instant hover:bg-hover hover:text-fg disabled:opacity-40"
            >
              <CornerDownLeft className="size-3.5" aria-hidden />
            </button>
          </form>
          {addError && <p role="alert" data-tasks-add-error="" className="px-1 text-xs text-danger">{addError}</p>}
          {startedRunId && (
            <p role="status" data-tasks-add-started="" className="px-1 text-xs text-fg-muted">
              {t('agents.tasksPanel.addStarted')}{' '}
              <button
                type="button"
                data-tasks-add-open=""
                onClick={() => onOpenRun(startedRunId)}
                className="underline hover:text-fg"
              >
                {t('agents.tasksPanel.openDetails')}
              </button>
            </p>
          )}
        </div>
      ) : (
        schedulesAvailable && (
          <div className="flex flex-col gap-2">
            <form
              data-tasks-schedule-add=""
              onSubmit={(e) => void submitSchedulePhrase(e)}
              className="flex items-center gap-2 rounded-lg bg-field px-2.5 py-1.5 focus-within:ring-2 focus-within:ring-ring"
            >
              <Plus className="size-4 shrink-0 text-fg-subtle" aria-hidden />
              <input
                type="text"
                value={scheduleDraft}
                disabled={scheduleBusy}
                onChange={(e) => { setScheduleDraft(e.target.value); if (scheduleActionError) setScheduleActionError(null); }}
                placeholder={t('agents.tasksPanel.schedulePlaceholder')}
                aria-label={t('agents.tasksPanel.scheduleAria')}
                data-tasks-schedule-input=""
                className="min-h-7 min-w-0 flex-1 bg-transparent text-sm text-fg outline-none placeholder:text-fg-subtle"
              />
              <button
                type="submit"
                disabled={!scheduleDraft.trim() || scheduleBusy}
                data-tasks-schedule-submit=""
                aria-label={t('agents.tasksPanel.scheduleSubmit')}
                className="inline-flex size-7 shrink-0 items-center justify-center rounded-md text-fg-subtle transition-colors duration-instant hover:bg-hover hover:text-fg disabled:opacity-40"
              >
                <CornerDownLeft className="size-3.5" aria-hidden />
              </button>
            </form>

            {proposal && (
              <div data-schedule-proposal="" className="flex flex-col gap-2 rounded-md bg-elevated p-2.5 text-xs">
                <p className="text-fg">{proposal.confirm}</p>
                <div className="flex items-center gap-2">
                  <Button
                    type="button"
                    size="sm"
                    disabled={scheduleBusy}
                    data-schedule-confirm=""
                    onClick={() => void confirmScheduleProposal()}
                  >
                    {t('agents.tasksPanel.scheduleConfirmSave')}
                  </Button>
                  <Button
                    type="button"
                    size="sm"
                    variant="ghost"
                    disabled={scheduleBusy}
                    onClick={() => setProposal(null)}
                  >
                    {t('common.cancel')}
                  </Button>
                </div>
              </div>
            )}
            {scheduleActionError && (
              <p role="alert" data-schedule-action-error="" className="px-1 text-xs text-danger">{scheduleActionError}</p>
            )}
          </div>
        )
      )}

      {rowError && <p role="alert" data-tasks-row-error="" className="px-1 text-xs text-danger">{rowError}</p>}

      {tab === 'all' && (
        <div data-tasks-view="all" className="flex flex-col gap-3">
          <Collapsible open={importantOpen} onOpenChange={setImportantOpen} data-tasks-group="important">
            <CollapsibleTrigger asChild>
              <button
                type="button"
                className="flex min-h-7 phone:min-h-touch w-full items-center gap-1.5 px-1 text-left text-xs font-medium text-fg-muted hover:text-fg"
              >
                <span>{t('agents.tasksPanel.groupImportant')}</span>
                <span className="text-fg-subtle tabular-nums">· {groups.important.length}</span>
                <ChevronRight className={cn('size-3.5 text-fg-subtle transition-transform duration-sm ease-standard motion-reduce:transition-none', importantOpen && 'rotate-90')} aria-hidden />
              </button>
            </CollapsibleTrigger>
            <CollapsibleContent>
              {groups.important.length === 0 ? (
                <p data-tasks-empty="important" className="px-1.5 py-3 text-xs text-fg-subtle">
                  {hasFilterOrQuery ? t('agents.tasksPanel.emptySearch') : t('agents.tasksPanel.emptyImportant')}
                </p>
              ) : (
                <ul aria-label={t('agents.tasksPanel.groupImportant')} className="mt-1 flex flex-col divide-y divide-border/50">
                  {groups.important.map((item, idx) => (
                    <TaskRow
                      key={item.id}
                      item={item}
                      index={idx}
                      busy={rowBusy === item.id}
                      onOpen={handleOpenItem}
                      onCancel={(it) => void handleCancelItem(it)}
                      onArchiveRun={(id, archived) => void handleArchiveRun(id, archived)}
                    />
                  ))}
                </ul>
              )}
            </CollapsibleContent>
          </Collapsible>

          {groups.totalCounts.resolved > 0 && (
            <Collapsible open={resolvedOpen} onOpenChange={setResolvedOpen} data-tasks-group="resolved" className="border-t border-border pt-2">
              <CollapsibleTrigger asChild>
                <button
                  type="button"
                  data-tasks-accordion="resolved"
                  className="flex min-h-7 phone:min-h-touch w-full items-center gap-1.5 px-1 text-left text-xs font-medium text-fg-muted hover:text-fg"
                >
                  <span>{t('agents.tasksPanel.groupResolved')}</span>
                  <span className="text-fg-subtle tabular-nums">· {groups.resolved.length}</span>
                  <ChevronRight className={cn('size-3.5 text-fg-subtle transition-transform duration-sm ease-standard motion-reduce:transition-none', resolvedOpen && 'rotate-90')} aria-hidden />
                </button>
              </CollapsibleTrigger>
              <CollapsibleContent>
                <ul aria-label={t('agents.tasksPanel.groupResolved')} className="mt-1 flex flex-col divide-y divide-border/50">
                  {groups.resolved.map((item, idx) => (
                    <TaskRow
                      key={item.id}
                      item={item}
                      index={idx}
                      animate={false}
                      busy={rowBusy === item.id}
                      onOpen={handleOpenItem}
                      onCancel={(it) => void handleCancelItem(it)}
                      onArchiveRun={(id, archived) => void handleArchiveRun(id, archived)}
                    />
                  ))}
                </ul>
              </CollapsibleContent>
            </Collapsible>
          )}

          {groups.totalCounts.archived > 0 && (
            <Collapsible open={archivedOpen} onOpenChange={setArchivedOpen} data-tasks-group="archived" className="border-t border-border pt-2">
              <CollapsibleTrigger asChild>
                <button
                  type="button"
                  data-tasks-accordion="archived"
                  className="flex min-h-7 phone:min-h-touch w-full items-center gap-1.5 px-1 text-left text-xs font-medium text-fg-muted hover:text-fg"
                >
                  <span>{t('agents.tasksPanel.groupArchived')}</span>
                  <span className="text-fg-subtle tabular-nums">· {groups.archived.length}</span>
                  <ChevronRight className={cn('size-3.5 text-fg-subtle transition-transform duration-sm ease-standard motion-reduce:transition-none', archivedOpen && 'rotate-90')} aria-hidden />
                </button>
              </CollapsibleTrigger>
              <CollapsibleContent>
                <ul aria-label={t('agents.tasksPanel.groupArchived')} className="mt-1 flex flex-col divide-y divide-border/50">
                  {groups.archived.map((item, idx) => (
                    <TaskRow
                      key={item.id}
                      item={item}
                      index={idx}
                      animate={false}
                      busy={rowBusy === item.id}
                      onOpen={handleOpenItem}
                      onCancel={(it) => void handleCancelItem(it)}
                      onArchiveRun={(id, archived) => void handleArchiveRun(id, archived)}
                    />
                  ))}
                </ul>
              </CollapsibleContent>
            </Collapsible>
          )}
        </div>
      )}

      {tab === 'suggested' && (
        <section data-tasks-view="suggested" aria-label={t('agents.tasksPanel.tabSuggested')} className="flex flex-col items-start gap-2 rounded-lg bg-elevated p-3.5 text-xs">
          <div className="flex items-center gap-2 text-sm font-medium text-fg">
            <Sparkles className="size-4 text-fg-muted" aria-hidden />
            <span>{t('agents.tasksPanel.suggestedTitle')}</span>
          </div>
          <p className="text-fg-muted">{t('agents.tasksPanel.suggestedBody')}</p>
          <Button type="button" size="sm" variant="ghost" onClick={() => go('agents', 'access')}>
            {t('agents.tasksPanel.suggestedAction')}
          </Button>
        </section>
      )}

      {tab === 'scheduled' && (
        <section data-tasks-view="scheduled" aria-label={t('agents.tasksPanel.tabScheduled')} className="flex flex-col gap-3">
          {channelName && (
            <p data-schedules-global-note="" className="px-1 text-xs text-fg-subtle">
              {t('agents.tasksPanel.schedulesGlobalNote')}
            </p>
          )}
          {schedulesLoading && schedules === null && (
            <p role="status" className="px-1 py-2 text-xs text-fg-subtle">{t('agents.tasksPanel.scheduleLoading')}</p>
          )}
          {schedulesError && (
            <div role="alert" data-schedules-error="" className="flex items-center justify-between gap-2 rounded-md bg-elevated p-2.5 text-xs text-danger">
              <span>{schedulesError}</span>
              <Button type="button" size="sm" variant="ghost" onClick={() => void loadSchedules()}>
                <RotateCw className="size-3.5" aria-hidden /> {t('common.tryAgain')}
              </Button>
            </div>
          )}
          {!schedulesLoading && !schedulesError && !schedulesAvailable && !(nativeWorkflows && flowsAvailable) && (
            <p data-schedules-unavailable="" className="px-1 py-3 text-xs text-fg-subtle">
              {t('agents.tasksPanel.scheduleUnavailable')}
            </p>
          )}
          {!schedulesLoading && !schedulesError && schedulesAvailable && filteredSchedules.length === 0 && scheduledFlows.length === 0 && (
            (!query.trim() || visibleTemplates.length === 0) && (
              <p data-schedules-empty="" className="px-1 py-2 text-xs text-fg-subtle">
                {query.trim()
                  ? t('agents.tasksPanel.emptySearch')
                  : nativeWorkflows && flowsAvailable
                    ? t('agents.tasksPanel.scheduleEmptyWithTemplates')
                    : t('agents.tasksPanel.scheduleEmpty')}
              </p>
            )
          )}
          {schedulesAvailable && filteredSchedules.length > 0 && (
            <ul aria-label={t('agents.tasksPanel.tabScheduled')} className="flex flex-col divide-y divide-border/50">
              {filteredSchedules.map((s, idx) => {
                const nextWhen = formatScheduleNext(s);
                const isBusy = scheduleRowBusy === s.id;
                return (
                  <li key={s.id} data-schedule-row={s.id} style={staggerStyle(idx)} className="nv-list-item flex items-start gap-2.5 py-2">
                    <Clock className={cn('mt-0.5 size-4 shrink-0', s.enabled ? 'text-success' : 'text-fg-subtle')} aria-hidden />
                    <div className="min-w-0 flex-1">
                      <p className="truncate text-sm font-medium text-fg">{s.title}</p>
                      <p className="text-xs text-fg-muted">{s.description}</p>
                      <p className="mt-0.5 text-xs text-fg-subtle">
                        {s.enabled && nextWhen
                          ? t('agents.tasksPanel.scheduleNext', { when: nextWhen })
                          : t('agents.tasksPanel.schedulePaused')}
                      </p>
                      {s.lastResult && (
                        <p
                          data-schedule-last-result={s.lastResult}
                          className={cn(
                            'mt-0.5 text-xs',
                            s.lastResult === 'started' ? 'text-fg-subtle' : 'text-warning',
                          )}
                        >
                          {t('agents.tasksPanel.scheduleLastResult', { result: formatScheduleLastResult(s.lastResult) })}
                        </p>
                      )}
                    </div>
                    <div className="flex shrink-0 items-center gap-1">
                      <Button
                        type="button"
                        size="icon-sm"
                        variant="ghost"
                        disabled={isBusy}
                        data-schedule-toggle={s.id}
                        aria-label={s.enabled ? t('agents.tasksPanel.schedulePause') : t('agents.tasksPanel.scheduleResume')}
                        title={s.enabled ? t('agents.tasksPanel.schedulePause') : t('agents.tasksPanel.scheduleResume')}
                        onClick={() => void handleToggleSchedule(s)}
                      >
                        {s.enabled ? <Pause className="size-3.5" aria-hidden /> : <Play className="size-3.5" aria-hidden />}
                      </Button>
                      {s.kind !== 'brief' && (
                        <Button
                          type="button"
                          size="icon-sm"
                          variant="ghost"
                          disabled={isBusy}
                          data-schedule-delete={s.id}
                          aria-label={t('agents.tasksPanel.scheduleRemove')}
                          title={t('agents.tasksPanel.scheduleRemove')}
                          onClick={() => void handleDeleteSchedule(s.id)}
                        >
                          <Trash2 className="size-3.5" aria-hidden />
                        </Button>
                      )}
                    </div>
                  </li>
                );
              })}
            </ul>
          )}

          {nativeWorkflows && flowsAvailable && (
            <>
              <div
                data-scheduled-workflows=""
                className={cn(
                  'flex flex-col gap-2',
                  (scheduledFlows.length > 0 || flowsError || flowNotice || flowsLoading) && filteredSchedules.length > 0 && 'border-t border-border pt-2.5',
                )}
              >
                {(scheduledFlows.length > 0 || flowsError || flowNotice || flowsLoading || visibleTemplates.length === 0) && (
                  <div className="flex items-center justify-between gap-2 px-1">
                    <span className="inline-flex min-w-0 items-center gap-1.5 text-xs font-medium text-fg-muted">
                      <Workflow className="size-3.5 shrink-0" aria-hidden />
                      <span className="truncate">{t('agents.workflows.title')}</span>
                      {scheduledFlows.length > 0 && (
                        <span className="text-fg-subtle tabular-nums">· {scheduledFlows.length}</span>
                      )}
                    </span>
                    <button
                      type="button"
                      data-scheduled-open-workflows=""
                      onClick={() => go('agents', 'workflows')}
                      className="inline-flex min-h-7 phone:min-h-touch shrink-0 items-center gap-1 rounded-sm px-1.5 text-xs font-medium text-fg-muted transition-colors duration-instant hover:bg-hover hover:text-fg focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
                    >
                      <span>{t('agents.tasksPanel.manageWorkflows')}</span>
                      <ArrowUpRight className="size-3" aria-hidden />
                    </button>
                  </div>
                )}

                {flowNotice && (
                  <div
                    role={flowNotice.tone === 'error' ? 'alert' : 'status'}
                    data-scheduled-flow-notice={flowNotice.tone}
                    className={cn(
                      'flex items-start gap-2 rounded-md bg-field px-2.5 py-2 text-xs',
                      flowNotice.tone === 'error' ? 'text-danger' : 'text-fg-muted',
                    )}
                  >
                    {flowNotice.tone === 'info' && <Check className="mt-0.5 size-3.5 shrink-0 text-success" aria-hidden />}
                    <span className="min-w-0 flex-1">{flowNotice.text}</span>
                    <button
                      type="button"
                      aria-label={t('common.close')}
                      onClick={() => setFlowNotice(null)}
                      className="shrink-0 rounded-sm p-0.5 text-fg-subtle hover:bg-hover hover:text-fg focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
                    >
                      <X className="size-3" aria-hidden />
                    </button>
                  </div>
                )}

                {flowsError && (
                  <div role="alert" data-scheduled-flows-error="" className="flex items-center justify-between gap-2 rounded-md bg-field p-2.5 text-xs text-danger">
                    <span>{flowsError}</span>
                    <Button type="button" size="sm" variant="ghost" onClick={() => void loadFlows()}>
                      <RotateCw className="size-3.5" aria-hidden /> {t('common.tryAgain')}
                    </Button>
                  </div>
                )}

                {flowsLoading && flows === null && (
                  <p role="status" className="px-1 py-1 text-xs text-fg-subtle">{t('agents.workflows.loading')}</p>
                )}

                {scheduledFlows.length > 0 && (
                  <ul aria-label={t('agents.workflows.title')} className="flex flex-col divide-y divide-border/50">
                    {scheduledFlows.map((flow) => {
                      const nextWhen = formatFlowNext(flow);
                      const isBusy = flowRowBusy === flow.id;
                      return (
                        <li key={flow.id} data-scheduled-flow-row={flow.id} className="flex items-start gap-2.5 py-2">
                          <CalendarClock className={cn('mt-0.5 size-4 shrink-0', flow.enabled ? 'text-success' : 'text-fg-subtle')} aria-hidden />
                          <div className="min-w-0 flex-1">
                            <div className="flex min-w-0 items-center gap-1.5">
                              <button
                                type="button"
                                onClick={() => go('agents', 'workflows')}
                                className="min-w-0 truncate text-left text-sm font-medium text-fg hover:underline focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
                              >
                                {flow.name}
                              </button>
                              <span className="shrink-0 rounded-full bg-field px-1.5 py-0.5 text-xs text-fg-subtle">
                                {t('agents.tasksPanel.workflowBadge')}
                              </span>
                            </div>
                            {flow.schedule && (
                              <p className="text-xs text-fg-muted">{describeCron(flow.schedule.cron)}</p>
                            )}
                            <p className="mt-0.5 text-xs text-fg-subtle">
                              {flow.enabled && nextWhen
                                ? t('agents.tasksPanel.scheduleNext', { when: nextWhen })
                                : t('agents.tasksPanel.schedulePaused')}
                            </p>
                          </div>
                          <div className="flex shrink-0 items-center gap-1">
                            <Button
                              type="button"
                              size="icon-sm"
                              variant="ghost"
                              disabled={isBusy}
                              data-scheduled-flow-toggle={flow.id}
                              aria-label={flow.enabled ? t('agents.tasksPanel.schedulePause') : t('agents.tasksPanel.scheduleResume')}
                              title={flow.enabled ? t('agents.tasksPanel.schedulePause') : t('agents.tasksPanel.scheduleResume')}
                              onClick={() => void handleToggleFlow(flow)}
                            >
                              {flow.enabled ? <Pause className="size-3.5" aria-hidden /> : <Play className="size-3.5" aria-hidden />}
                            </Button>
                            <Button
                              type="button"
                              size="icon-sm"
                              variant="ghost"
                              disabled={isBusy}
                              data-scheduled-flow-timing={flow.id}
                              aria-label={t('agents.tasksPanel.workflowEditSchedule', { name: flow.name })}
                              title={t('agents.tasksPanel.workflowEditSchedule', { name: flow.name })}
                              onClick={() => setTimingFlowId(flow.id)}
                            >
                              <CalendarClock className="size-3.5" aria-hidden />
                            </Button>
                          </div>
                        </li>
                      );
                    })}
                  </ul>
                )}
              </div>

              {visibleTemplates.length > 0 && (
                <div data-scheduled-templates="" className="flex flex-col gap-2 border-t border-border pt-2.5">
                  <div className="flex flex-col gap-0.5 px-1">
                    <div className="flex items-center justify-between gap-2">
                      <span className="inline-flex items-center gap-1.5 text-xs font-medium text-fg-muted">
                        <LayoutTemplate className="size-3.5 shrink-0" aria-hidden />
                        <span>{t('agents.flows.starter.title')}</span>
                      </span>
                      {!(scheduledFlows.length > 0 || flowsError || flowNotice || flowsLoading) && (
                        <button
                          type="button"
                          data-scheduled-open-workflows=""
                          onClick={() => go('agents', 'workflows')}
                          className="inline-flex min-h-7 phone:min-h-touch shrink-0 items-center gap-1 rounded-sm px-1.5 text-xs font-medium text-fg-muted transition-colors duration-instant hover:bg-hover hover:text-fg focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
                        >
                          <span>{t('agents.tasksPanel.manageWorkflows')}</span>
                          <ArrowUpRight className="size-3" aria-hidden />
                        </button>
                      )}
                    </div>
                    <p className="text-xs text-fg-subtle">{t('agents.tasksPanel.templatesHint')}</p>
                  </div>
                  <ul aria-label={t('agents.flows.starter.title')} className="flex flex-col gap-1.5">
                    {visibleTemplates.map((starter) => {
                      const have = existingFlowNames.has(starter.definition.name);
                      return (
                        <li
                          key={starter.id}
                          data-scheduled-template={starter.id}
                          className="flex items-start gap-2 rounded-lg bg-field px-2.5 py-2"
                        >
                          <div className="min-w-0 flex-1">
                            <p className="text-xs font-medium text-fg break-words">
                              {starter.definition.name}
                              {have && (
                                <span
                                  className="ml-1.5 inline-flex items-center gap-0.5 align-middle text-xs font-normal text-fg-subtle"
                                  data-scheduled-template-have={starter.id}
                                >
                                  <Check className="size-3" aria-hidden />{t('agents.flows.starter.have')}
                                </span>
                              )}
                            </p>
                            <p className="mt-0.5 line-clamp-2 text-xs text-fg-subtle">{starter.definition.description}</p>
                          </div>
                          <Button
                            type="button"
                            size="sm"
                            variant={have ? 'ghost' : 'secondary'}
                            className={cn('min-w-12 shrink-0 justify-center phone:min-h-touch', have && 'text-fg-muted')}
                            data-scheduled-template-add={starter.id}
                            aria-label={t('agents.flows.starter.addAria', { name: starter.definition.name })}
                            onClick={() => setAddingStarter(starter)}
                          >
                            {t('agents.flows.starter.add')}
                          </Button>
                        </li>
                      );
                    })}
                  </ul>
                </div>
              )}

              {timingFlow && (
                <FlowTriggers
                  key={timingFlow.id}
                  flow={timingFlow}
                  onClose={() => setTimingFlowId(null)}
                  onChanged={() => void loadFlows()}
                />
              )}

              {addingStarter && (
                <FlowStarterScheduleDialog
                  key={addingStarter.id}
                  starter={addingStarter}
                  defaultPreset="daily"
                  onClose={() => setAddingStarter(null)}
                  onAdded={(name, cron) => {
                    setAddingStarter(null);
                    setFlowNotice({
                      tone: 'info',
                      text: cron
                        ? t('agents.flows.starter.addedScheduled', { name, when: describeCron(cron) })
                        : t('agents.flows.starter.added', { name }),
                    });
                    void loadFlows();
                  }}
                />
              )}
            </>
          )}
        </section>
      )}
    </div>
  );
}
