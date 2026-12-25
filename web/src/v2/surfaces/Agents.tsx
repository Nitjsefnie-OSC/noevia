import { apiFetch } from '../../shared/api';
import { useCallback, useContext, useEffect, useMemo, useRef, useState, type ReactNode } from 'react';
import {
  Archive,
  ArrowLeft,
  ArrowUpRight,
  Minus,
  Check,
  ChevronRight,
  Globe,
  Monitor,
  MoreHorizontal,
  RotateCw,
  Workflow,
  Wrench,
} from 'lucide-react';
import { cn } from '../lib/utils';

import { StatusDot } from '../components/StatusDot';
import { Button } from '../components/ui/button';

import { Badge } from '../components/ui/badge';
import { WholeDiff } from '../components/ApprovalCard';
import { TaskApproval } from '../components/TaskApproval';
import { plainError } from '../lib/errors';
import { actionName, engineWords, neverBegan, waitsForEngine } from '../lib/task-model';
import { Tabs, TabsContent, TabsList, TabsTrigger } from '../components/ui/tabs';

import { Collapsible, CollapsibleContent, CollapsibleTrigger } from '../components/ui/collapsible';
import { DropdownMenu, DropdownMenuContent, DropdownMenuItem, DropdownMenuTrigger } from '../components/ui/dropdown-menu';

import { Column, SurfaceLayout } from '../shell/SurfaceLayout';
import { RunDetail } from './RunDetail';

import { AgentHome } from './AgentHome';
import { TasksPanel } from './TasksPanel';
import { EverythingFeed } from './EverythingFeed';

import { WorkflowsSurface } from './Workflows';
import { MissionsPage } from './Missions';
import { NativeWorkflowsSurface } from './NativeWorkflows';
import { go, goPath, useHashParts, useSubroute } from '../shell/routes';
import { useNovieHome } from '../shell/novie-home';
import { ChannelsList } from '../shell/Rail';

import { useAreas } from '../data/areas';
import { useActiveTasks } from '../data/active-tasks';
import { useAgentsAvailable } from '../data/agents-availability';
import { useAgentChannels } from '../data/agents-channels';
import { useFeatureFlagState } from '../../shared/features/useFeatureFlags';
import { SessionContext } from '../data/session';
import { t, useT } from '../i18n';
import { formatClock, formatMonthDay } from '../i18n/format';
import '../i18n/agents';
import '../i18n/shell';
import '../i18n/common';
import { toolListRetryDelay } from '../data/tool-list-retry';
import { useAgentsBackend, type ApiAgentRun, type ApiFeedItemBase, type ApprovalState } from '../data/agents-api';
import { describeInterruptedReason, describeQueuedReason } from '../data/agents-parse';
import { cancelTask, decideTask, fetchTask, isUnreadableTask, type CodeApproval } from '../../shared/code/api';
import { shortAge } from '../data/workspace';
import { fetchPermittedTools, ToolsPreparingError } from '../../shared/api';
import type { PermittedBox } from '../../shared/tool-catalogue';
import { isInAppBox, toolboxCopy } from '../../shared/toolbox-copy';
import { toolLabel } from '../../shared/tool-copy';
import { t as sharedT } from '../../shared/i18n';
import type { AgentTask, FeedItem, RunNode, TaskState } from '../data/agents-types';

function TreeNode({ node, depth = 0, selected, onSelect }: { node: RunNode; depth?: number; selected: string; onSelect: (id: string) => void }) {
  const t = useT();
  const [open, setOpen] = useState(true);
  const hasKids = !!node.children?.length;
  const [who, ...rest] = node.label.split(' · ');
  const taskText = rest.join(' · ');
  const isSelected = selected === node.id;
  return (
    <Collapsible open={open} onOpenChange={setOpen}>
      <div className={cn('flex items-start gap-1.5 rounded-md px-1.5 py-1.5 transition-colors duration-instant hover:bg-hover', depth > 0 && 'border-l border-border pl-2.5', isSelected && 'bg-selected')}>
        {hasKids ? (
          <CollapsibleTrigger aria-label={open ? t('agents.tree.collapse') : t('agents.tree.expand')} title={open ? t('agents.tree.collapse') : t('agents.tree.expand')} className="-m-1.5 mt-0 shrink-0 p-1.5 text-fg-subtle hover:text-fg">
            <ChevronRight className={cn('size-3.5 transition-transform duration-sm ease-standard motion-reduce:transition-none', open && 'rotate-90')} />
          </CollapsibleTrigger>
        ) : <span className="w-3.5 shrink-0" />}
        <button type="button" onClick={() => onSelect(node.id)} className="flex min-w-0 flex-1 flex-col gap-0.5 text-left">
          <span className="flex items-center gap-1.5 text-sm">
            <StatusDot state={node.status} />
            <span className="font-medium text-fg">{who}</span>
            <span className="ml-auto shrink-0 font-mono text-xs text-fg-muted tabular-nums">{node.elapsed}</span>
          </span>
          {taskText && <span className="line-clamp-2 pl-3.5 text-xs text-fg-muted">{taskText}</span>}
          <span className="pl-3.5 text-xs text-fg-muted tabular-nums">{t.plural('agents.tools.count', node.tools)}</span>
        </button>
      </div>
      {hasKids && (
        <CollapsibleContent className="ml-3 flex flex-col gap-0.5 pt-0.5">
          {node.children!.map((c) => <TreeNode key={c.id} node={c} depth={depth + 1} selected={selected} onSelect={onSelect} />)}
        </CollapsibleContent>
      )}
    </Collapsible>
  );
}

/**
 * Whether the server reports the remote browser as switched on (GET /api/agents/browser/sessions answers `enabled: true`).
 * null until the first answer; false when it says off, answers an error or cannot be reached. The Remote browser tab and the
 * "Open in Remote Browser" button show only on true, so a switched-off feature is never offered.
 */
export function useRemoteBrowserEnabled(available = true): boolean | null {
  const [enabled, setEnabled] = useState<boolean | null>(null);
  useEffect(() => {
    // An account without Agents has no /api/agents/*: asking would be one 404 on every visit.
    if (!available) { setEnabled(false); return undefined; }
    let live = true;
    apiFetch('/api/agents/browser/sessions')
      .then((r) => (r.ok ? r.json() : null))
      .then((data) => { if (live) setEnabled(data?.enabled === true); })
      .catch(() => { if (live) setEnabled(false); });
    return () => { live = false; };
  }, [available]);
  return enabled;
}

/** Right-inspector Remote Browser / Desktop Container panel. */
export function RemoteDesktop() {
  const t = useT();
  const [enabled, setEnabled] = useState<boolean | null>(null);
  const [sessions, setSessions] = useState<Array<{ id: string; url: string; title: string; status: string; click_count?: number; frame_png_b64?: string }>>([]);
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState<string | null>(null);

  const load = useCallback(() => {
    apiFetch('/api/agents/browser/sessions')
      .then((r) => (r.ok ? r.json() : { enabled: false, sessions: [] }))
      .then((data) => {
        setEnabled(Boolean(data?.enabled));
        setSessions(Array.isArray(data?.sessions) ? data.sessions : []);
      })
      .catch(() => { setEnabled(false); setSessions([]); });
  }, []);

  useEffect(() => { load(); }, [load]);

  const startSession = async () => {
    setBusy(true);
    setErr(null);
    try {
      const r = await apiFetch('/api/agents/browser/sessions', {
        method: 'POST',
        headers: { 'content-type': 'application/json' },
        body: JSON.stringify({}),
      });
      if (!r.ok) { setErr(t('agents.desktop.actionError')); return; }
      const data = await r.json();
      if (data?.session) setSessions((prev) => [...prev, data.session]);
    } catch {
      setErr(t('agents.desktop.actionError'));
    } finally {
      setBusy(false);
    }
  };

  const sendAction = async (id: string, kind: string) => {
    setBusy(true);
    setErr(null);
    try {
      const r = await apiFetch(`/api/agents/browser/sessions/${encodeURIComponent(id)}/action`, {
        method: 'POST',
        headers: { 'content-type': 'application/json' },
        body: JSON.stringify({ kind }),
      });
      if (!r.ok) { setErr(t('agents.desktop.actionError')); return; }
      const data = await r.json();
      if (data?.session) {
        setSessions((prev) => prev.map((x) => (x.id === id ? data.session : x)));
      }
    } catch {
      setErr(t('agents.desktop.actionError'));
    } finally {
      setBusy(false);
    }
  };

  const endSession = async (id: string) => {
    setBusy(true);
    setErr(null);
    try {
      const r = await apiFetch(`/api/agents/browser/sessions/${encodeURIComponent(id)}`, { method: 'DELETE' });
      if (!r.ok) { setErr(t('agents.desktop.actionError')); return; }
      setSessions((prev) => prev.filter((x) => x.id !== id));
    } catch {
      setErr(t('agents.desktop.actionError'));
    } finally {
      setBusy(false);
    }
  };

  const active = sessions[0] ?? null;

  return (
    <div data-remote-browser="" className="flex flex-col gap-3">
      <div className="flex items-center gap-2 text-sm">
        <Monitor className="size-4 text-fg-muted" strokeWidth={1.75} />
        <span className="flex-1 font-medium">{t('agents.desktop.title')}</span>
      </div>
      {err && <p role="alert" data-remote-browser-error="" className="text-xs text-danger">{err}</p>}
      {enabled === false ? (
        <p data-remote-browser-off="" className="rounded-lg bg-surface p-4 text-xs text-fg-muted">{t('agents.desktop.flagOff')}</p>
      ) : !active ? (
        <div data-remote-browser-empty="" className="flex flex-col items-start gap-2 rounded-lg bg-surface p-4 text-xs text-fg-muted">
          <span>{t('agents.desktop.empty')}</span>
          <button type="button" data-remote-browser-start="" disabled={busy} onClick={() => void startSession()} className="btn sm">
            {t('agents.desktop.start')}
          </button>
        </div>
      ) : (
        <div data-remote-browser-frame="" className="flex flex-col gap-2 overflow-hidden rounded-md bg-bg">
          <div className="flex h-8 shrink-0 items-center gap-1.5 bg-surface px-2 text-xs text-fg-subtle">
            <StatusDot state="running" />
            <Globe className="size-3 shrink-0" />
            <span className="min-w-0 flex-1 truncate font-mono">{active.url}</span>
            <Button variant="ghost" size="icon-sm" aria-label={t('agents.desktop.reload')} className="size-6" disabled={busy} onClick={() => void sendAction(active.id, 'reload')}>
              <RotateCw className="size-3" />
            </Button>
          </div>
          <div className="flex aspect-video flex-col items-center justify-center gap-1.5 overflow-hidden bg-surface p-2 text-center">
            {active.frame_png_b64 ? (
              <img data-remote-browser-img="" src={`data:image/png;base64,${active.frame_png_b64}`} alt={active.title} className="max-h-full max-w-full object-contain" />
            ) : (
              <span className="text-xs font-medium text-fg">{active.title}</span>
            )}
            <span data-remote-browser-clicks="" className="font-mono text-xs text-fg-subtle tabular-nums">{active.click_count ?? 0}</span>
          </div>
          <div className="flex items-center gap-2 px-1 pb-1">
            <button type="button" data-remote-browser-click="" disabled={busy} onClick={() => void sendAction(active.id, 'click')} className="btn sm ghost">
              {t('agents.desktop.click')}
            </button>
            <button type="button" data-remote-browser-end="" disabled={busy} onClick={() => void endSession(active.id)} className="btn sm danger ml-auto">
              {t('agents.desktop.end')}
            </button>
          </div>
        </div>
      )}
    </div>
  );
}

// ── Agents hub: Feed · Tasks · Outputs · Access (2026-11-28) ────────────────────────────────

type InspectorTab = 'run' | 'desktop';

const TASK_LABEL_KEY = {
  running: 'agents.state.running', 'needs-input': 'agents.state.needsInput', queued: 'agents.state.queued', done: 'agents.state.done',
  failed: 'agents.state.failed', cancelled: 'agents.state.cancelled', interrupted: 'agents.state.interrupted',
} as const;
const taskLabel = (state: TaskState): string => t(TASK_LABEL_KEY[state]);

/** Task status mark: green dot running, amber half-dot needs input, hollow ring queued, check done, red dot failed, neutral cancelled/interrupted. */
function TaskDot({ state }: { state: TaskState }) {
  // One fixed 12px slot for every state (the done check is 12px, the dots are 8px) so titles beside it line up (#156).
  return <span data-slot="task-dot" className="inline-flex size-3 shrink-0 items-center justify-center"><TaskMark state={state} /></span>;
}

function TaskMark({ state }: { state: TaskState }) {
  const label = taskLabel(state);
  if (state === 'done') return <Check role="img" aria-label={label} className="size-3 shrink-0 text-fg-subtle" strokeWidth={2.25} />;
  if (state === 'failed') return <span role="img" aria-label={label} className="inline-block size-2 shrink-0 rounded-full bg-danger" />;
  if (state === 'cancelled') return <span role="img" aria-label={label} className="inline-block size-2 shrink-0 rounded-full bg-fg-subtle" />;
  if (state === 'interrupted') return <span role="img" aria-label={label} className="inline-block size-2 shrink-0 rounded-full border border-fg-subtle bg-fg-subtle/40" />;
  if (state === 'needs-input') {
    return (
      <span role="img" aria-label={label} className="relative inline-block size-2 shrink-0 overflow-hidden rounded-full border border-warning">
        <span className="absolute inset-y-0 left-0 w-1/2 bg-warning" />
      </span>
    );
  }
  if (state === 'queued') return <span role="img" aria-label={label} className="inline-block size-2 shrink-0 rounded-full border border-fg-subtle" />;
  return <StatusDot state="running" />;
}

type LiveFeedItem = FeedItem & {
  runId?: string;
  approval?: { id: string; state: ApprovalState };
  readAt?: number | null;
  dismissedAt?: number | null;
};

function formatFeedWhen(epochMs: number): string {
  const d = new Date(epochMs);
  if (Number.isNaN(d.getTime())) return '';
  const now = new Date();
  const sameDay = d.getFullYear() === now.getFullYear() && d.getMonth() === now.getMonth() && d.getDate() === now.getDate();
  if (sameDay) return formatClock(d);
  return formatMonthDay(d);
}

function formatElapsedMs(ms: number): string {
  if (!Number.isFinite(ms) || ms <= 0) return '0s';
  const totalSec = Math.floor(ms / 1000);
  const h = Math.floor(totalSec / 3600);
  const m = Math.floor((totalSec % 3600) / 60);
  const s = totalSec % 60;
  if (h > 0) return `${h}h ${m}m`;
  if (m > 0) return `${m}m ${s < 10 ? '0' : ''}${s}s`;
  return `${s}s`;
}

function apiFeedToUiFeed(item: ApiFeedItemBase): LiveFeedItem {
  const when = formatFeedWhen(item.createdAt);
  const base = { id: item.id, runId: item.runId, createdAt: item.createdAt, channel: item.channel, when, title: item.title, readAt: item.readAt, dismissedAt: item.dismissedAt };
  if (item.kind === 'briefing') {
    return { ...base, kind: 'briefing', points: item.points ?? [], links: item.links ?? [] };
  }
  if (item.kind === 'alert') {
    return { ...base, kind: 'alert', body: item.body ?? '', source: item.source ?? '', links: item.links ?? [] };
  }
  if (item.kind === 'approval') {
    return {
      ...base,
      kind: 'approval',
      agent: item.agent ?? t('agents.agentFallback'),
      action: item.action ?? item.title,
      detail: item.detail ?? '',
      arguments: item.arguments,
      browser: item.browser,
      diff: item.diff,
      approval: item.approval,
    };
  }
  return { ...base, kind: 'update', body: item.body ?? '', links: item.links ?? [] };
}

function apiRunToUiTask(run: ApiAgentRun): AgentTask {
  return {
    id: run.id,
    title: run.title,
    channel: run.channel,
    state: run.state,
    elapsed: run.state === 'queued' ? t('agents.tasks.queuedElapsed') : formatElapsedMs(run.elapsedMs),
    bucket: run.bucket,
    reason: run.reason,
    archived: run.archived,
  };
}

// Real runs have a bucket (needs-you | active | finished), so the list leads with Active.
const TASK_FILTERS = [
  { id: 'active', key: 'agents.tasks.fActive' },
  { id: 'all', key: 'agents.tasks.fAll' },
  { id: 'resolved', key: 'agents.tasks.fFinished' },
  { id: 'archived', key: 'agents.tasks.fArchived' },
] as const;
type TaskFilter = (typeof TASK_FILTERS)[number]['id'];

function Segmented<T extends string>({ label, options, value, onChange }: { label: string; options: readonly { id: T; label: string }[]; value: T; onChange: (v: T) => void }) {
  return (
    <div
      role="radiogroup"
      aria-label={label}
      className="inline-flex rounded-md bg-surface p-0.5 text-sm"
      onKeyDown={(e) => {
        // Radio-group keys: arrows move the choice and the focus, Home/End jump to the ends.
        const i = options.findIndex((o) => o.id === value);
        const to = e.key === 'ArrowRight' || e.key === 'ArrowDown' ? (i + 1) % options.length : e.key === 'ArrowLeft' || e.key === 'ArrowUp' ? (i - 1 + options.length) % options.length : e.key === 'Home' ? 0 : e.key === 'End' ? options.length - 1 : -1;
        if (to < 0) return;
        e.preventDefault();
        onChange(options[to].id);
        (e.currentTarget.querySelectorAll('[role=radio]')[to] as HTMLElement | undefined)?.focus();
      }}
    >
      {options.map((o) => (
        <button
          key={o.id}
          type="button"
          role="radio"
          aria-checked={value === o.id}
          tabIndex={value === o.id ? 0 : -1}
          onClick={() => onChange(o.id)}
          className={cn('h-7 rounded-sm px-3 text-fg-muted transition-colors duration-instant hover:text-fg', value === o.id && 'bg-selected font-medium text-fg')}
        >
          {o.label}
        </button>
      ))}
    </div>
  );
}

/** A task row's title area: a button that opens the run when there is a run view, plain text when there is not. */
function Wrapper({ onOpen, children }: { onOpen?: () => void; children: ReactNode }) {
  return onOpen
    ? <button type="button" onClick={onOpen} className="flex min-w-0 flex-1 flex-col text-left">{children}</button>
    : <div className="flex min-w-0 flex-1 flex-col text-left">{children}</div>;
}

const liveStatus = (status: string): string => (status === 'queued' ? t('agents.state.queued') : status === 'running' ? t('agents.state.running') : status === 'waiting_approval' ? t('agents.live.waiting') : status);

/** The question a code task waits on, read from the task itself and drawn by the one card the chat has too (TaskApproval): what is allowed there is allowed here, by the
 *  same rule. After an answer, and whenever the list says that the task has moved, it is read again: the next question is a new card, and an old one never stays. */
function CodeApprovalCard({ task, onDone }: { task: { id: string; projectId: string; updatedAt: number }; onDone: () => void }) {
  const t = useT();
  const [approval, setApproval] = useState<CodeApproval | null | undefined>(undefined);
  const [empty, setEmpty] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const live = useRef(true);
  useEffect(() => { live.current = true; return () => { live.current = false; }; }, []);
  // `at`: the latest reading, for two can cross. `open`: a question that nobody has answered yet stands here. `failed`: the sentence below is about a reading.
  const now = useRef({ at: 0, open: false, failed: false });
  const read = useCallback(async () => {
    const mine = ++now.current.at;
    const last = () => live.current && mine === now.current.at;
    try {
      const got = await fetchTask(task.projectId, task.id);
      if (!last()) return;
      const next = isUnreadableTask(got) ? null : got.approval;
      if (now.current.failed) setError(null);
      now.current = { at: mine, open: !!next, failed: false };
      setApproval(next); setEmpty(!isUnreadableTask(got) && neverBegan(got));
    } catch (e) {
      if (!last() || now.current.open) return; // a reading that fails takes away no question that still waits
      now.current.failed = true;
      setApproval(null); setError(e instanceof Error ? e.message : t('agents.code.readFailed'));
    }
  }, [task.id, task.projectId, t]);
  useEffect(() => { void read(); }, [read, task.updatedAt]);
  const decide = async (decision: 'approve' | 'approve_all' | 'deny', approvalId: string) => {
    setBusy(true); setError(null); now.current.open = false;
    try { await decideTask(task.projectId, task.id, approvalId, decision); }
    catch (e) { if (live.current) setError((e as { status?: number }).status === 409 ? t('agents.code.answered') : e instanceof Error ? e.message : t('agents.code.sendFailed')); }
    onDone();
    await read();
    if (live.current) setBusy(false);
  };
  if (approval === undefined) return <p className="pb-2 text-xs text-fg-subtle">{t('agents.code.loading')}</p>;
  if (!approval) return <p role={error ? 'alert' : undefined} className="pb-2 text-xs text-fg-muted">{error || t('agents.code.notWaiting')}</p>;
  return (
    <div className="flex min-w-0 flex-col gap-2">
      <TaskApproval key={approval.id} approval={approval} empty={empty} busy={busy} onDecide={(d, id) => void decide(d, id)} onOpen={() => goPath('code', task.projectId, task.id)} />
      {error && <p role="alert" className="text-xs text-danger">{error}</p>}
    </div>
  );
}

/** The real thing: code tasks the server is running now (GET /api/code/active), with their approval cards and Cancel. */
function LiveCodeTasks() {
  const t = useT();
  const { tasks, error, restricted, loaded, refresh } = useActiveTasks();
  const [busy, setBusy] = useState<string | null>(null);
  const [failure, setFailure] = useState<string | null>(null);
  const waiting = tasks.filter((row) => row.status === 'waiting_approval').length;
  const cancel = async (row: { id: string; projectId: string }) => {
    setBusy(row.id); setFailure(null);
    try { await cancelTask(row.projectId, row.id); await refresh(); } catch (e) { setFailure(plainError(e, t('agents.code.cancelFailed'))); } finally { setBusy(null); }
  };
  return (
    <section aria-label={t('agents.code.title')} className="flex flex-col gap-2 rounded-lg p-3 bg-surface">
      <h2 className="flex items-center gap-2 text-sm font-medium">{t('agents.code.title')}<span className="ml-auto text-xs font-normal text-fg-subtle">{waiting > 0 ? t('agents.code.runningWaiting', { running: tasks.length - waiting, waiting }) : t('agents.code.running', { running: tasks.length - waiting })}</span></h2>
      {error && <p role="alert" className="text-sm text-danger">{error}</p>}
      {failure && <p role="alert" className="text-sm text-danger">{failure}</p>}
      {restricted && <p className="text-sm text-fg-subtle">{t('agents.code.restricted')}</p>}
      {loaded && !error && !restricted && tasks.length === 0 && <p className="text-sm text-fg-subtle">{t('agents.code.none')}</p>}
      <ul className="flex flex-col">
        {tasks.map((row) => (
          <li key={row.id} className="flex flex-col border-t border-border py-2 first:border-t-0">
            <span className="flex items-center gap-3 pb-1">
              <span className="flex min-w-0 flex-1 flex-col">
                <span className="truncate text-sm">{row.title || t('agents.code.untitled')}</span>
                <span className={cn('text-xs text-fg-subtle', row.status === 'waiting_approval' && 'text-warning')}>
                  {waitsForEngine(row) ? engineWords() : liveStatus(row.status)}{row.approvalAction ? ` · ${actionName(row.approvalAction)}` : ''} · {row.projectName} · {shortAge(row.updatedAt)}
                </span>
              </span>
              <Button size="sm" variant="ghost" disabled={busy === row.id} onClick={() => void cancel(row)}>{t('common.cancel')}</Button>
            </span>
            {row.status === 'waiting_approval' && <CodeApprovalCard task={row} onDone={() => void refresh()} />}
          </li>
        ))}
      </ul>
    </section>
  );
}

export function TasksTab({
  old = false, onOpen, live, liveRuns, onCancelRun, onArchiveRun,
}: {
  /** Beside Novie these are the tasks from before her; Code has its own list in its own tab. */
  old?: boolean;
  /** Opens a run's own page (#/agents/tasks/<run>). Always there: every row, an archived one too, opens its result. */
  onOpen?: (id: string) => void;
  /** The agents backend answered. Without it only the real code tasks are listed. */
  live?: boolean;
  liveRuns?: AgentTask[];
  onCancelRun?: (id: string) => Promise<void>;
  onArchiveRun?: (id: string, archived?: boolean) => Promise<void>;
}) {
  const t = useT();
  const [filter, setFilter] = useState<TaskFilter>('active');
  useEffect(() => { setFilter('active'); }, [live]);
  const listRef = useRef<HTMLUListElement>(null);
  const focusAfterRef = useRef<string | null>(null);
  const [actionError, setActionError] = useState<string | null>(null);

  const tasks = liveRuns ?? [];
  const shown = tasks.filter((t) => {
    if (filter === 'archived') return t.archived;
    if (t.archived) return false;
    if (filter === 'resolved') return t.state === 'done' || t.state === 'failed' || t.state === 'cancelled' || t.state === 'interrupted';
    if (filter === 'active') return t.bucket !== 'finished';
    return true;
  });
  const counts = useMemo(() => ({
    running: tasks.filter((t) => !t.archived && t.state === 'running').length,
    input: tasks.filter((t) => !t.archived && t.state === 'needs-input').length,
  }), [tasks]);

  const shownKey = shown.map((t) => t.id).join(',');
  // After an archive/cancel the row may leave the list: focus the next row's actions button (or the previous, or the list).
  useEffect(() => {
    const target = focusAfterRef.current;
    if (!target) return;
    focusAfterRef.current = null;
    const list = listRef.current;
    const el = (target !== '__list' ? list?.querySelector<HTMLElement>(`[data-run-actions="${target}"]`) : null) ?? list;
    el?.focus();
  }, [shownKey]);

  const runAction = async (fn: (() => Promise<void>) | undefined, rowId?: string) => {
    if (!fn) return;
    setActionError(null);
    if (rowId) {
      const ids = shown.map((t) => t.id);
      const i = ids.indexOf(rowId);
      focusAfterRef.current = ids[i + 1] ?? ids[i - 1] ?? '__list';
    }
    try { await fn(); } catch (e) { focusAfterRef.current = null; setActionError(e instanceof Error ? e.message : t('agents.tasks.actionFailed')); }
    // The row stayed (action refused, or it did not leave this filter): keep focus on its button.
    if (rowId && focusAfterRef.current) {
      const keep = rowId;
      window.setTimeout(() => {
        if (focusAfterRef.current) { const still = shownIdsRef.current.includes(keep); focusAfterRef.current = null; if (still) listRef.current?.querySelector<HTMLElement>(`[data-run-actions="${keep}"]`)?.focus(); }
      }, 250);
    }
  };
  const shownIdsRef = useRef<string[]>([]);
  shownIdsRef.current = shown.map((t) => t.id);

  // Without the Agents backend the code tasks are the only real thing here.
  if (!live) return old ? null : <div className="flex flex-col gap-4"><LiveCodeTasks /></div>;

  return (
    <div className="flex flex-col gap-4">
      {!old && <LiveCodeTasks />}
      {!old && <h2 className="text-sm font-medium">{t('agents.tasks.runs')}</h2>}
      {actionError && <p role="alert" className="text-sm text-danger">{actionError}</p>}
      <div className="flex flex-wrap items-center gap-3">
        <Segmented<TaskFilter> label={t('agents.tasks.showAria')} options={TASK_FILTERS.map((f) => ({ id: f.id, label: t(f.key) }))} value={filter} onChange={setFilter} />
        <span className="ml-auto flex items-center gap-3 text-xs text-fg-subtle">
          <span className="flex items-center gap-1.5"><TaskDot state="running" /> {t('agents.tasks.running', { count: counts.running })}</span>
          <span className="flex items-center gap-1.5"><TaskDot state="needs-input" /> {t.plural('agents.tasks.needsInput', counts.input)}</span>
        </span>
      </div>
      <ul aria-label={t('agents.tasks.listAria')} ref={listRef} tabIndex={-1} className="flex flex-col rounded-lg outline-none bg-field">
        {shown.map((row) => (
          <li
            key={row.id}
            className="group flex items-center gap-3 border-b border-border px-3 py-2.5 last:border-b-0"
          >
            <TaskDot state={row.state} />
            <Wrapper onOpen={onOpen ? () => onOpen(row.id) : undefined}>
              <span className="truncate text-sm text-fg">{row.title}</span>
              <span className="flex flex-wrap items-center gap-x-2 text-xs text-fg-subtle">
                {row.state === 'failed' || row.state === 'cancelled' || row.state === 'interrupted' ? (
                  <Badge variant={row.state === 'failed' ? 'destructive' : 'outline'}>{taskLabel(row.state)}</Badge>
                ) : (
                  <span className={cn(row.state === 'needs-input' && 'text-warning')}>{taskLabel(row.state)}</span>
                )}
                {row.state === 'queued' && (row.reason === 'busy' || row.reason === 'no-model' || row.reason === 'loading') && <span data-queued-reason={row.reason}>· {describeQueuedReason(row.reason)}</span>}
                {row.state === 'interrupted' && describeInterruptedReason(row.reason) && <span data-interrupted-reason={row.reason} className="text-warning">· {describeInterruptedReason(row.reason)}</span>}
              </span>
            </Wrapper>
            <span className="shrink-0 font-mono text-xs text-fg-subtle tabular-nums">{row.elapsed}</span>
            <DropdownMenu>
              <DropdownMenuTrigger asChild>
                <Button variant="ghost" size="icon-sm" aria-label={t('agents.tasks.actions', { title: row.title })} data-run-actions={row.id}><MoreHorizontal /></Button>
              </DropdownMenuTrigger>
              <DropdownMenuContent align="end">
                {onOpen && <DropdownMenuItem onSelect={() => onOpen(row.id)}><ArrowUpRight /> {t('agents.tasks.openRun')}</DropdownMenuItem>}
                {(row.state === 'running' || row.state === 'queued' || row.state === 'needs-input') && (
                  <DropdownMenuItem onSelect={() => void runAction(() => onCancelRun?.(row.id) ?? Promise.resolve(), row.id)}><Minus /> {t('common.cancel')}</DropdownMenuItem>
                )}
                {row.bucket === 'finished' && !row.archived && (
                  <DropdownMenuItem onSelect={() => void runAction(() => onArchiveRun?.(row.id, true) ?? Promise.resolve(), row.id)}><Archive /> {t('agents.tasks.archive')}</DropdownMenuItem>
                )}
                {row.archived && (
                  <DropdownMenuItem onSelect={() => void runAction(() => onArchiveRun?.(row.id, false) ?? Promise.resolve(), row.id)}><Archive /> {t('agents.tasks.unarchive')}</DropdownMenuItem>
                )}
              </DropdownMenuContent>
            </DropdownMenu>
          </li>
        ))}
        {shown.length === 0 && <li className="px-3 py-6 text-center text-sm text-fg-subtle">{t('agents.tasks.none')}</li>}
      </ul>
    </div>
  );
}

const permissionLabel = (p: string): string => (p === 'allowed' ? t('agents.perm.allowed') : p === 'needs-approval' ? t('agents.perm.asks') : p === 'unavailable' ? t('agents.perm.unavailable') : p);

/** The real access list: the tool boxes this account may use and how each tool is gated (GET /api/toolboxes/permitted). Read-only; the server decides. */
function LiveTools() {
  const t = useT();
  const [boxes, setBoxes] = useState<PermittedBox[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  // The server says "being prepared" with Retry-After; the wait is capped, then the page says so instead of polling forever.
  const [stalled, setStalled] = useState(false);
  useEffect(() => {
    let live = true;
    let timer = 0;
    let retries = 0;
    const load = () => fetchPermittedTools(null, 'chat').then((r) => { if (live) { setBoxes(r.boxes); setError(null); setStalled(false); } }).catch((e: unknown) => {
      if (!live) return;
      if (e instanceof ToolsPreparingError) {
        const delay = toolListRetryDelay(retries, e.retryAfterMs);
        if (delay === null) { setStalled(true); return; }
        retries += 1;
        timer = window.setTimeout(load, delay);
        return;
      }
      setError(e instanceof Error ? e.message : t('agents.tools.readFailed'));
    });
    void load();
    return () => { live = false; window.clearTimeout(timer); };
  }, []);
  return (
    <section aria-label={t('agents.tools.title')} className="flex flex-col gap-1 rounded-lg bg-surface p-3">
      <header className="flex items-center gap-2 pb-1">
        <Wrench className="size-4 shrink-0 text-fg-muted" strokeWidth={1.75} />
        <h2 className="flex-1 text-sm font-medium">{t('agents.tools.title')}</h2>
        <Badge variant="success">{t('agents.tools.live')}</Badge>
      </header>
      {error && <p role="alert" className="text-sm text-danger">{error}</p>}
      {stalled && <p role="alert" className="text-sm text-danger">{t('agents.tools.stillPreparing')}</p>}
      {!error && !stalled && !boxes && <p className="text-sm text-fg-subtle">{t('agents.tools.reading')}</p>}
      {boxes?.length === 0 && <p className="text-sm text-fg-subtle">{t('agents.tools.none')}</p>}
      {boxes?.map((b) => (
        <Collapsible key={b.id}>
          <CollapsibleTrigger className="group/box flex w-full items-center gap-2 rounded-md px-1 py-1.5 text-left hover:bg-hover">
            <ChevronRight className="size-3.5 shrink-0 text-fg-subtle transition-transform duration-sm ease-standard motion-reduce:transition-none group-data-[state=open]/box:rotate-90" />
            <span className="min-w-0 flex-1">
              <span className="block truncate text-sm">{toolboxCopy(sharedT, b).label}</span>
              <span className="block truncate text-xs text-fg-subtle">{b.state === 'available' ? toolboxCopy(sharedT, b).description : b.reason || t('agents.perm.unavailable')}</span>
            </span>
            <Badge variant={b.state === 'available' ? 'outline' : 'warning'}>{b.state === 'available' ? t.plural('agents.tools.count', b.tools.length) : t('agents.perm.unavailable')}</Badge>
          </CollapsibleTrigger>
          <CollapsibleContent className="flex flex-col gap-0.5 pb-1 pl-6">
            {b.tools.length === 0 && <span className="text-xs text-fg-subtle">{t('agents.tools.noIndividual')}</span>}
            {b.tools.map((tool) => (
              <span key={tool.name} className="flex items-center gap-2 text-xs">
                <span className="min-w-0 flex-1 truncate text-fg-muted" title={tool.name}>{toolLabel(sharedT, tool.name, { inApp: isInAppBox(b) })}</span>
                <span className={cn('shrink-0', tool.permission === 'needs-approval' ? 'text-warning' : 'text-fg-subtle')}>{permissionLabel(tool.permission)}{tool.write ? ` · ${t('agents.tools.writes')}` : ''}</span>
              </span>
            ))}
          </CollapsibleContent>
        </Collapsible>
      ))}
    </section>
  );
}

export function AccessTab() {
  return (
    <div className="flex flex-col gap-4">
      <LiveTools />
    </div>
  );
}

function buildLiveRunTree(run: AgentTask, events: Array<{ id?: string; kind?: string; detail?: string }>): RunNode {
  const toStatus = (st: TaskState): RunNode['status'] =>
    st === 'running' ? 'running' : st === 'needs-input' ? 'waiting' : 'done';
  const kids: RunNode[] = events.map((ev, idx) => ({
    id: ev.id || `${run.id}-ev-${idx}`,
    label: `${ev.kind || 'step'} · ${ev.detail || ''}`.trim(),
    status: run.state === 'running' && idx === events.length - 1 ? 'running' : 'done',
    tools: 0,
    elapsed: '',
  }));
  return {
    id: run.id,
    label: `${run.title} · #${run.channel}`,
    status: toStatus(run.state),
    tools: events.length,
    elapsed: run.elapsed,
    children: kids.length > 0 ? kids : undefined,
  };
}

function Inspector({ tab, onTab, runs, onSelectRun, remoteBrowser }: { tab: InspectorTab; onTab: (tab: InspectorTab) => void; runs: AgentTask[]; onSelectRun?: (id: string) => void; remoteBrowser: boolean }) {
  const t = useT();
  const activeRuns = runs.filter((r) => !r.archived);
  const [selectedRunId, setSelectedRunId] = useState<string>('');
  const [selectedNode, setSelectedNode] = useState<string>('');
  const [eventsByRun, setEventsByRun] = useState<Record<string, Array<{ id?: string; kind?: string; detail?: string }>>>({});
  const currentRun = activeRuns.find((r) => r.id === selectedRunId) ?? activeRuns[0] ?? null;

  useEffect(() => {
    if (!currentRun) return;
    let cancelled = false;
    apiFetch(`/api/agents/runs/${encodeURIComponent(currentRun.id)}`)
      .then((r) => (r.ok ? r.json() : null))
      .then((data) => {
        if (cancelled || !data) return;
        const evs = Array.isArray(data.events) ? data.events : [];
        setEventsByRun((prev) => ({ ...prev, [currentRun.id]: evs }));
      })
      .catch(() => undefined);
    return () => { cancelled = true; };
  }, [currentRun?.id]);

  const tree = currentRun ? buildLiveRunTree(currentRun, eventsByRun[currentRun.id] ?? []) : null;

  return (
    <Tabs value={tab === 'desktop' && !remoteBrowser ? 'run' : tab} onValueChange={(v) => onTab(v as InspectorTab)}>
      <TabsList>
        <TabsTrigger value="run">{t('agents.insp.runTree')}</TabsTrigger>
        {remoteBrowser && <TabsTrigger value="desktop">{t('agents.insp.browser')}</TabsTrigger>}
      </TabsList>
      <TabsContent value="run" className="flex flex-col gap-2" data-run-rail="">
        {activeRuns.length === 0 ? (
          <p data-run-rail-empty="" className="px-2 py-3 text-xs text-fg-muted">{t('agents.insp.emptyRuns')}</p>
        ) : (
          <>
            <ul className="flex flex-col gap-1" data-run-rail-list="">
              {activeRuns.map((r) => (
                <li key={r.id}>
                  <button
                    type="button"
                    data-run-rail-item={r.id}
                    aria-pressed={currentRun?.id === r.id}
                    onClick={() => { setSelectedRunId(r.id); setSelectedNode(r.id); onSelectRun?.(r.id); }}
                    className={cn('flex w-full items-center gap-2 rounded-md px-2 py-1.5 text-left text-xs hover:bg-hover', currentRun?.id === r.id && 'bg-selected')}
                  >
                    <TaskDot state={r.state} />
                    <span className="min-w-0 flex-1 truncate">{r.title}</span>
                    <span className="shrink-0 font-mono text-xs text-fg-subtle tabular-nums">{r.elapsed}</span>
                  </button>
                </li>
              ))}
            </ul>
            {tree && (
              <div data-run-rail-tree="" className="border-t border-border pt-2">
                <TreeNode node={tree} selected={selectedNode || tree.id} onSelect={setSelectedNode} />
              </div>
            )}
          </>
        )}
      </TabsContent>
      {remoteBrowser && <TabsContent value="desktop"><RemoteDesktop /></TabsContent>}
    </Tabs>
  );
}

/** The one agents page: write a task, see what needs you, what is running and what finished. Tasks and Access are plain pages one step away; there are no tabs. */
export function AgentsSurface() {
  const novie = useNovieHome().on;
  const t = useT();
  const sub = useSubroute();
  const [inspectorTab, setInspectorTab] = useState<InspectorTab>('run');
  // #/agents/tasks/<run> (a Recent row, a row on All tasks, the rail's Recent list, a shared link) is that run's own page.
  const hashParts = useHashParts();
  // #/agents/channels/<slug>: isolated channel view (server-scoped feed + runs + Tasks panel).
  const channelSlug = sub === 'channels' && hashParts[1] ? hashParts[1].toLowerCase() : null;

  const backend = useAgentsBackend(channelSlug);
  const live = backend.available;
  const channelState = useAgentChannels();
  // The Remote browser is offered only while the server reports it switched on.
  const remoteBrowser = useRemoteBrowserEnabled(useAgentsAvailable()) === true;
  const { flags, settled: flagsSettled } = useFeatureFlagState();
  // Missions and tools: dark until the server lists the switch (data/missions-api.ts holds the contract).
  // Administrators only, as the routes are.
  const isAdmin = useContext(SessionContext)?.user.role === 'admin';
  const missionsAvailable = isAdmin && flagsSettled && flags.agentMissions === true;
  const personasAvailable = useAreas().assistants;
  const nativeWorkflows = flags.nativeWorkflows === true;
  const workflowsAvailable = nativeWorkflows || flags.workspaceN8n === true;
  const liveRuns = useMemo(() => backend.runs.map((r) => ({ ...apiRunToUiTask(r), reason: backend.queuedReasons[r.id] ?? r.reason })), [backend.runs, backend.queuedReasons]);
  const liveFeedItems = useMemo(() => backend.feed.map(apiFeedToUiFeed), [backend.feed]);

  // The address names the run (#/agents/tasks/<run>), so a reload or a shared link opens the same run.
  const onTask = (id: string) => goPath('agents', 'tasks', id);
  const inspector = <Inspector tab={inspectorTab} onTab={setInspectorTab} runs={liveRuns} onSelectRun={onTask} remoteBrowser={remoteBrowser} />;

  if (sub === 'workflows') {
    return (
      <SurfaceLayout title={t('agents.workflows.title')}>
        {nativeWorkflows ? (flagsSettled ? <NativeWorkflowsSurface /> : null) : <WorkflowsSurface />}
      </SurfaceLayout>
    );
  }

  if (sub === 'missions' && missionsAvailable) return <MissionsPage tool={hashParts[1]} sha={hashParts[2]} />;

  // #/agents/tasks/<run>: that run in full (every point of a brief, the whole result, its links, its timeline).
  const openRunId = sub === 'tasks' ? hashParts[1] : undefined;
  if (openRunId) {
    return (
      <SurfaceLayout title={t('agents.title')}>
        <RunDetail id={openRunId} runs={liveRuns} feedItems={liveFeedItems} loading={backend.loading} refresh={backend.refresh} onOpen={onTask} onCancelRun={backend.cancelRun} onArchiveRun={backend.archiveRun} onDecideApproval={backend.decideApproval} />
      </SurfaceLayout>
    );
  }

  if (sub === 'tasks' || sub === 'access') {
    return (
      <SurfaceLayout calm={novie} title={novie ? t('rail.hers.earlier') : t('agents.title')} inspectorTitle={t('agents.console.run')} inspector={sub === 'tasks' && !novie ? inspector : undefined}>
        <Column width="composer" className="flex flex-col gap-6 py-8">
          <Button variant="ghost" size="sm" className="self-start" onClick={() => go('agents')}>
            <ArrowLeft /> {novie ? t('rail.hers.talk') : t('agents.home.backHome')}
          </Button>
          {novie && sub === 'tasks' ? <h1 className="sr-only">{t('rail.hers.earlier')}</h1> : (
          <div className="flex flex-wrap items-center justify-between gap-2">
            <h2 className="font-display text-xl">{sub === 'tasks' ? t('agents.tab.tasks') : t('agents.access.page')}</h2>
            {sub === 'tasks' && nativeWorkflows && flagsSettled && (
              <Button variant="ghost" size="sm" data-tasks-open-workflows="" onClick={() => go('agents', 'workflows')}>
                <Workflow className="size-4" aria-hidden /> {t('agents.workflows.title')}
              </Button>
            )}
          </div>
          )}
          {backend.error && <p role="alert" className="text-sm text-danger">{backend.error}</p>}
          {sub === 'tasks' ? (
            <TasksTab
              old={novie}
              onOpen={onTask}
              live={live}
              liveRuns={liveRuns}
              onCancelRun={backend.cancelRun}
              onArchiveRun={backend.archiveRun}
            />
          ) : <AccessTab />}
          {/* The old channels keep their texts and talks here until those have a new home. */}
          {sub === 'tasks' && novie && live && <ChannelsList activeChannel={null} runs={backend.runs} onOpen={(name) => goPath('agents', 'channels', name)} />}
        </Column>
      </SurfaceLayout>
    );
  }

  const activeChannel = channelSlug ? channelState.channels.find((c) => c.name === channelSlug) ?? null : null;

  if (channelSlug && live && !channelState.loaded) {
    return (
      <SurfaceLayout title={`#${channelSlug}`}>
        <Column width="composer" className="flex flex-col gap-4 py-12">
          <div data-channel-loading={channelSlug} role="status" className="flex flex-col items-start gap-2 rounded-2xl bg-surface p-6">
            <h2 className="font-display text-lg font-medium text-fg">#{channelSlug}</h2>
            <p className="text-sm text-fg-muted">{t('agents.channel.loading')}</p>
          </div>
        </Column>
      </SurfaceLayout>
    );
  }

  if (channelSlug && live && channelState.error && !activeChannel) {
    return (
      <SurfaceLayout title={`#${channelSlug}`}>
        <Column width="composer" className="flex flex-col gap-4 py-12">
          <div data-channel-error={channelSlug} role="alert" className="flex flex-col items-start gap-3 rounded-2xl bg-surface p-6">
            <h2 className="font-display text-lg font-medium text-fg">#{channelSlug}</h2>
            <p className="text-sm text-danger">{t('agents.channel.loadFailed')}</p>
            <div className="flex items-center gap-2">
              <Button type="button" size="sm" variant="secondary" data-channel-retry="" onClick={() => void channelState.refresh()}>
                {t('common.tryAgain')}
              </Button>
              <Button type="button" size="sm" variant="ghost" onClick={() => go('agents')}>
                <ArrowLeft className="size-3.5" aria-hidden /> {t('agents.channel.backToEverything')}
              </Button>
            </div>
          </div>
        </Column>
      </SurfaceLayout>
    );
  }

  if (channelSlug && live && channelState.loaded && !activeChannel) {
    return (
      <SurfaceLayout title={t('agents.title')}>
        <Column width="composer" className="flex flex-col gap-4 py-12">
          <div data-channel-not-found="" className="flex flex-col items-start gap-3 rounded-2xl bg-surface p-6">
            <h2 className="font-display text-lg font-medium text-fg">#{channelSlug}</h2>
            <p className="text-sm text-fg-muted">{t('agents.channel.notFound')}</p>
            <Button type="button" size="sm" variant="secondary" onClick={() => go('agents')}>
              <ArrowLeft className="size-3.5" aria-hidden /> {t('agents.channel.backToEverything')}
            </Button>
          </div>
        </Column>
      </SurfaceLayout>
    );
  }

  // Everything else (the old Feed and Outputs addresses included) is the home page (or an isolated #channel).
  const tasksPanel = live ? (
    <TasksPanel
      runs={liveRuns}
      feedItems={liveFeedItems}
      onOpenRun={onTask}
      onCancelRun={backend.cancelRun}
      onArchiveRun={backend.archiveRun}
      onRefresh={backend.refresh}
      channelName={activeChannel?.name ?? null}
    />
  ) : undefined;

  return (
    <SurfaceLayout
      title={activeChannel ? `#${activeChannel.name}` : t('agents.title')}
      bare={live}
      inspectorTitle={live ? t('agents.tasksPanel.title') : undefined}
      inspector={tasksPanel}
    >
      {live ? (
        <EverythingFeed
          backend={backend}
          feedItems={liveFeedItems}
          runs={liveRuns}
          summary={backend.summary}
          onTask={onTask}
          renderDiff={(diff) => <WholeDiff {...diff} />}
          personasAvailable={personasAvailable}
          workflowsAvailable={workflowsAvailable}
          missionsAvailable={missionsAvailable}
          activeChannel={activeChannel}
          channels={channelState.channels}
        />
      ) : (
        <AgentHome
          live={false}
          backend={backend}
          feedItems={liveFeedItems}
          runs={liveRuns}
          summary={backend.summary}
          onTask={onTask}
          renderDiff={(diff) => <WholeDiff {...diff} />}
          renderCodeApproval={(task, onDone) => <CodeApprovalCard task={task} onDone={onDone} />}
          personasAvailable={personasAvailable}
          workflowsAvailable={workflowsAvailable}
        />
      )}
    </SurfaceLayout>
  );
}
