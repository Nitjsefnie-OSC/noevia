import { apiFetch } from '../../shared/api';
import { useCallback, useEffect, useMemo, useRef, useState, type ReactNode } from 'react';
import {
  Archive, ArrowLeft, ArrowUpRight, BarChart3, Braces, Columns3, Coffee, LayoutList, Minus, ScrollText, Waves, Calendar, Check, ChevronRight, Copy, Download, FileText, FolderOpen, Globe,
  KeyRound, Lock, Mail, Monitor, MoreHorizontal, Palette, Plug, Plus, RotateCw, Server, Shield, ShieldCheck, ShieldOff,
  Pause, Play, Square, Sun, Terminal, TriangleAlert, Wrench, X, type LucideIcon,
} from 'lucide-react';
import { cn } from '../lib/utils';
import { useIsMobile } from '../lib/use-mobile';
import { Composer } from '../components/Composer';
import { StatusDot } from '../components/StatusDot';
import { Button, buttonVariants } from '../components/ui/button';
import { AlertDialog, AlertDialogAction, AlertDialogCancel, AlertDialogContent, AlertDialogDescription, AlertDialogFooter, AlertDialogHeader, AlertDialogTitle } from '../components/ui/alert-dialog';
import { Badge } from '../components/ui/badge';
import { plainError } from '../lib/errors';
import { Card, CardHeader, CardTitle } from '../components/ui/card';
import { Switch } from '../components/ui/switch';
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from '../components/ui/select';
import { Tabs, TabsContent, TabsList, TabsTrigger } from '../components/ui/tabs';
import { Popover, PopoverContent, PopoverTrigger } from '../components/ui/popover';
import { Drawer, DrawerContent, DrawerDescription, DrawerTitle, DrawerTrigger } from '../components/ui/drawer';
import { Collapsible, CollapsibleContent, CollapsibleTrigger } from '../components/ui/collapsible';
import { Input } from '../components/ui/input';
import { DropdownMenu, DropdownMenuContent, DropdownMenuItem, DropdownMenuTrigger } from '../components/ui/dropdown-menu';
import { NoeviaMark } from '../components/NoeviaMark';
import { Column, SurfaceLayout } from '../shell/SurfaceLayout';
import { isValidZone, knownZones, nextBriefing } from '../lib/briefing-time';
import { HarnessChooser } from './AgentHarnesses';
import { AgentHome } from './AgentHome';
import { RunTimeline } from './RunTimeline';
import { AgentActivityCard } from './AgentActivityCard';
import { FOCUS_RUN_EVENT } from '../shell/agent-recent';
import { go, goPath, useHashParts, useSubroute } from '../shell/routes';
import { useShell } from '../shell/shell-context';
import { AGENT_MODES, type AgentMode } from '../shell/layout-model';
import { Progress } from '../components/ui/progress';
import { downloadText, slug } from '../lib/download';
import { useActiveTasks } from '../data/active-tasks';
import { useShowUnfinished } from '../lib/unfinished';
import { t, useT } from '../i18n';
import { formatClock, formatCount, formatMonthDay } from '../i18n/format';
import '../i18n/agents';
import '../i18n/common';
import { toolListRetryDelay } from '../data/tool-list-retry';
import {
  useAgentsBackend,
  type AgentsBackendState,
  type AgentsSettings,
  type AgentsSummary,
  type ApiAgentRun,
  type ApiFeedItemBase,
  type ApprovalState,
} from '../data/agents-api';
import { describeInterruptedReason, describeQueuedReason } from '../data/agents-parse';
import { cancelTask, decideTask, fetchTask, isUnreadableTask, type CodeApproval } from '../../shared/code/api';
import { shortAge } from '../data/workspace';
import { fetchPermittedTools, ToolsPreparingError } from '../../shared/api';
import type { PermittedBox } from '../../shared/tool-catalogue';
import { isInAppBox, toolboxCopy } from '../../shared/toolbox-copy';
import { toolLabel } from '../../shared/tool-copy';
import { t as sharedT } from '../../shared/i18n';
import {
  ACCESS, AGENTS, AWAY, CHANNELS, FEED, RUN_FLOW, TOOL_LOG, WORKSPACE, OUTPUTS, PROJECTS, PROVIDERS, ROUTINES, RUN_TREE, SUGGESTED_CONNECTORS, TASKS,
  type AccessGroup, type AgentOutput, type FlowStepState, type WorkspaceFile, type AgentTask, type FeedItem, type OutputKind, type RunNode, type TaskLink, type TaskState,
} from '../data/mock';

type Approval = 'manual' | 'auto' | 'skip';
const APPROVALS = [
  { id: 'manual', label: 'agents.appr.manual', hint: 'agents.appr.manualHint', chip: 'agents.appr.chipManual', icon: Shield },
  { id: 'auto', label: 'agents.appr.auto', hint: 'agents.appr.autoHint', chip: 'agents.appr.chipAuto', icon: ShieldCheck },
  { id: 'skip', label: 'agents.appr.skip', hint: 'agents.appr.skipHint', chip: 'agents.appr.chipSkip', icon: ShieldOff },
] as const satisfies readonly { id: Approval; label: string; hint: string; chip: string; icon: typeof Shield }[];

/** G6 chip that opens the C7 approval-mode list (Popover desktop, bottom sheet mobile). */
function ApprovalChip({ value, onChange }: { value: Approval; onChange: (a: Approval) => void }) {
  const t = useT();
  const isMobile = useIsMobile();
  const [open, setOpen] = useState(false);
  const current = APPROVALS.find((a) => a.id === value)!;
  const trigger = (
    <button type="button" className="inline-flex h-8 items-center gap-1 rounded-md px-2 text-sm text-fg-muted hover:bg-hover hover:text-fg">
      <current.icon className="size-4" strokeWidth={1.75} />
      {t(current.chip)}
    </button>
  );
  const list = (
    <div className="flex flex-col">
      {APPROVALS.map((a) => (
        <button key={a.id} type="button" onClick={() => { onChange(a.id); setOpen(false); }} className="flex items-start gap-3 rounded-md px-2 py-2 text-left hover:bg-hover">
          <a.icon className="mt-0.5 size-4 text-fg-muted" strokeWidth={1.75} />
          <span className="flex-1">
            <span className="block text-sm">{t(a.label)}</span>
            <span className="block text-xs text-fg-subtle">{t(a.hint)}</span>
          </span>
          {value === a.id && <Check className="size-4 text-brand" />}
        </button>
      ))}
    </div>
  );
  if (isMobile) {
    return (
      <Drawer open={open} onOpenChange={setOpen}>
        <DrawerTrigger asChild>{trigger}</DrawerTrigger>
        <DrawerContent>
          <DrawerTitle>{t('agents.appr.title')}</DrawerTitle>
          <DrawerDescription>{t('agents.appr.desc')}</DrawerDescription>
          <div className="px-2 pb-4">{list}</div>
        </DrawerContent>
      </Drawer>
    );
  }
  return (
    <Popover open={open} onOpenChange={setOpen}>
      <PopoverTrigger asChild>{trigger}</PopoverTrigger>
      <PopoverContent align="start" className="w-80">{list}</PopoverContent>
    </Popover>
  );
}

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
            <ChevronRight className={cn('size-3.5 transition-transform duration-fast', open && 'rotate-90')} />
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

function formatInlineCode(text: string) {
  const parts = text.split(/(`[^`]+`)/g);
  return parts.map((part, i) =>
    part.startsWith('`') && part.endsWith('`')
      ? <code key={i} className="rounded-sm bg-surface px-1.5 py-0.5 font-mono text-xs text-fg">{part.slice(1, -1)}</code>
      : <span key={i}>{part}</span>,
  );
}

function RunView({ label, task }: { label: string; task: string }) {
  const t = useT();
  const [started, setStarted] = useState(false);
  return (
    <div className="flex flex-col gap-4">
      <div className="ml-auto max-w-4/5 animate-message-in rounded-lg bg-elevated px-4 py-2">{task}</div>
      <Card>
        <CardHeader><CardTitle>{t('agents.run.plan')}</CardTitle><Badge variant="outline">{label}</Badge></CardHeader>
        <ol className="flex list-decimal flex-col gap-1 pl-5 text-sm text-fg-muted">
          <li>{t('agents.run.step1')}</li>
          <li>{t('agents.run.step2')}</li>
          <li>{t('agents.run.step3')}</li>
        </ol>
        {!started && (
          <div className="flex gap-2">
            <Button size="sm" variant="ghost" disabled title={t('agents.run.editPlanOff')}>{t('agents.run.editPlan')}</Button>
            <Button size="sm" onClick={() => setStarted(true)}>{t('agents.run.start')}</Button>
          </div>
        )}
      </Card>
      {started && <FlowGate />}
      {started && (
        <Card className="bg-warning/10">
          <CardHeader><CardTitle>{t('agents.run.wantsWrite')}</CardTitle><StatusDot state="waiting" /></CardHeader>
          <pre className="overflow-x-auto rounded-md bg-bg p-2 font-mono text-xs text-fg-muted">{`write_file\n  path: HomeLab/pages/weekly-2026-48.md\n  bytes: 1,284`}</pre>
          <div className="flex flex-wrap gap-2">
            <Button size="sm" disabled title={t('agents.sample.noAgent')}>{t('agents.run.approveOnce')}</Button>
            <Button size="sm" variant="secondary" disabled title={t('agents.sample.noAgent')}>{t('agents.run.alwaysRun')}</Button>
            <Button size="sm" variant="ghost" disabled title={t('agents.sample.noAgent')}>{t('agents.deny')}</Button>
          </div>
        </Card>
      )}
    </div>
  );
}

// ── Agents hub: Feed · Tasks · Outputs · Access (2026-11-28) ────────────────────────────────

export const AGENT_TABS = ['feed', 'tasks', 'outputs', 'access'] as const;
type AgentTab = (typeof AGENT_TABS)[number];
type InspectorTab = 'run' | 'desktop' | 'output';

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
  const base = { id: item.id, runId: item.runId, channel: item.channel, when, title: item.title, readAt: item.readAt, dismissedAt: item.dismissedAt };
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

function TaskChip({ link, onOpen }: { link: TaskLink; onOpen: (id: string) => void }) {
  return (
    <button
      type="button"
      onClick={() => onOpen(link.id)}
      className="inline-flex h-7 max-w-full items-center gap-1.5 rounded-full bg-bg px-2.5 text-xs text-fg-muted transition-colors duration-instant hover:text-fg"
    >
      {link.state && <TaskDot state={link.state} />}
      <span className="truncate">{link.title}</span>
      {link.state && <span className="shrink-0 text-fg-subtle">· {taskLabel(link.state)}</span>}
    </button>
  );
}

function ChannelTag({ channel }: { channel: string }) {
  return <span className="shrink-0 font-mono text-xs text-fg-subtle">#{channel}</span>;
}

/** A translated sentence with {name} slots filled by elements (the words stay in the language, the pieces keep their style). */
function parts(text: string, slots: Record<string, ReactNode>): ReactNode[] {
  return text.split(/(\{[a-zA-Z]+\})/).map((piece, i) => { const m = /^\{([a-zA-Z]+)\}$/.exec(piece); return m && m[1] in slots ? <span key={i}>{slots[m[1]]}</span> : piece; });
}

const FEED_ICON: Record<FeedItem['kind'], LucideIcon> = { briefing: Sun, alert: Mail, update: Server, approval: ShieldCheck };

function FeedCardShell({ item, children, tone, live, onDismiss }: { item: FeedItem; children: ReactNode; tone?: 'warning'; live?: boolean; onDismiss?: (id: string) => void }) {
  const t = useT();
  const Icon = FEED_ICON[item.kind];
  return (
    <article className={cn('feed-card animate-message-in', tone === 'warning' && 'warn')}>
      <header className="flex flex-wrap items-center gap-x-2 gap-y-1">
        <Icon className={cn('size-4 shrink-0', item.kind === 'briefing' ? 'text-brand' : 'text-fg-muted')} strokeWidth={1.75} />
        <h3 className="min-w-0 flex-1 basis-40 text-sm font-medium sm:truncate">{item.title}</h3>
        {!live && <Badge variant="outline">{t('agents.sample.badge')}</Badge>}
        <ChannelTag channel={item.channel} />
        <span className="shrink-0 font-mono text-xs text-fg-subtle tabular-nums">{item.when}</span>
        {live && onDismiss && (
          <Button variant="ghost" size="icon-sm" aria-label={t('agents.dismiss', { title: item.title })} data-dismiss={item.id} onClick={() => onDismiss(item.id)}><X /></Button>
        )}
      </header>
      {children}
    </article>
  );
}

/** AG-UI style inline action card: Approve / Deny / Open in Remote Browser, with Undo on sample cards. */
function ApprovalCard({
  item, onBrowser, live, onDecide, onDismiss,
}: {
  item: Extract<LiveFeedItem, { kind: 'approval' }>;
  /** Absent in the normal view: the remote browser is not built yet. */
  onBrowser?: () => void;
  live?: boolean;
  onDecide?: (approvalId: string, choice: 'approve' | 'reject') => Promise<ApprovalState>;
  onDismiss?: (id: string) => void;
}) {
  const t = useT();
  const [liveDecided, setLiveDecided] = useState<ApprovalState | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const serverState = live ? (liveDecided ?? item.approval?.state ?? 'open') : null;
  // A sample card can never be answered (its buttons are disabled), so only a live card is ever resolved.
  const isResolved = live && serverState !== 'open';

  const submit = async (choice: 'approve' | 'reject') => {
    if (!onDecide) return;
    const approvalId = item.approval?.id ?? item.id;
    setBusy(true);
    setError(null);
    try {
      const next = await onDecide(approvalId, choice);
      setLiveDecided(next);
    } catch (e) {
      setError(e instanceof Error ? e.message : t('agents.decisionFailed'));
    } finally {
      setBusy(false);
    }
  };

  return (
    <FeedCardShell item={item} tone={isResolved ? undefined : 'warning'} live={live} onDismiss={onDismiss}>
      <p className="text-sm text-fg-muted">{parts(t('agents.wantsTo', { agent: '{agent}', action: '{action}' }), { agent: <span className="font-medium text-fg">{item.agent}</span>, action: formatInlineCode(`\`${item.action}\``) })}</p>
      <p className="text-xs text-fg-subtle">{item.detail}</p>
      {item.diff && <DiffBlock diff={item.diff} />}
      {error && <p role="alert" className="text-xs text-danger">{error}</p>}
      {live ? (
        serverState !== 'open' ? (
          <div className="flex items-center gap-2 text-xs text-fg-muted">
            <Badge variant={serverState === 'approved' ? 'success' : serverState === 'rejected' ? 'destructive' : 'outline'}>
              {serverState === 'approved' ? t('agents.approved') : serverState === 'rejected' ? t('agents.rejected') : t('agents.expired')}
            </Badge>
          </div>
        ) : (
          <div className="flex flex-wrap gap-2">
            <button type="button" className="btn sm ink" disabled={busy} onClick={() => void submit('approve')}>{t('agents.approve')}</button>
            <button type="button" className="btn sm ghost" disabled={busy} onClick={() => void submit('reject')}>{t('agents.deny')}</button>
            {item.browser && onBrowser && <button type="button" className="btn sm ml-auto" onClick={onBrowser}><Monitor className="i" /> {t('agents.openBrowser')}</button>}
          </div>
        )
      ) : (
        <div className="flex flex-wrap gap-2">
          {/* A sample card: nothing is connected, so it cannot be answered (it must never say "Approved"). */}
          <button type="button" className="btn sm ink" disabled title={t('agents.sample.cardNoAgent')}>{t('agents.approve')}</button>
          <button type="button" className="btn sm ghost" disabled title={t('agents.sample.cardNoAgent')}>{t('agents.deny')}</button>
          {item.browser && onBrowser && <button type="button" className="btn sm ml-auto" onClick={onBrowser}><Monitor className="i" /> {t('agents.openBrowser')}</button>}
        </div>
      )}
    </FeedCardShell>
  );
}

function FeedCard({
  item, onTask, onBrowser, live, onDecide, onDismiss,
}: {
  item: LiveFeedItem;
  onTask: (id: string) => void;
  onBrowser?: () => void;
  live?: boolean;
  onDecide?: (approvalId: string, choice: 'approve' | 'reject') => Promise<ApprovalState>;
  onDismiss?: (id: string) => void;
}) {
  if (item.kind === 'approval') return <ApprovalCard item={item} onBrowser={onBrowser} live={live} onDecide={onDecide} onDismiss={onDismiss} />;
  return (
    <FeedCardShell item={item} live={live} onDismiss={onDismiss}>
      {item.kind === 'briefing' ? (
        <ul className="flex list-disc flex-col gap-1 pl-5 text-sm text-fg-muted">
          {item.points.map((p) => <li key={p}>{p}</li>)}
        </ul>
      ) : (
        <p className="text-sm text-fg-muted">
          {item.kind === 'alert' && <span className="mr-1.5 inline-flex items-center gap-1 text-xs text-warning"><TriangleAlert className="size-3" /> {item.source}</span>}
          {item.body}
        </p>
      )}
      {item.links.length > 0 && (
        <div className="flex flex-wrap gap-1.5">{item.links.map((l) => <TaskChip key={l.id + item.id} link={l} onOpen={onTask} />)}</div>
      )}
    </FeedCardShell>
  );
}

function ChannelPills({ channels, value, onChange, onAdd }: { channels: string[]; value: string; onChange: (c: string) => void; /** Absent in the normal view: a new channel is not saved anywhere. */ onAdd?: (c: string) => void }) {
  const t = useT();
  const [adding, setAdding] = useState(false);
  const pill = (id: string, label: string) => (
    <button
      key={id}
      type="button"
      role="radio"
      aria-checked={value === id}
      onClick={() => onChange(id)}
      className={cn(
        'inline-flex h-7 shrink-0 items-center rounded-full px-3 text-xs transition-colors duration-instant bg-field',
        value === id ? 'bg-selected font-medium text-fg' : 'text-fg-muted hover:text-fg',
      )}
    >
      {label}
    </button>
  );
  return (
    <div role="radiogroup" aria-label={t('agents.ch.aria')} className="flex flex-wrap items-center gap-1.5">
      {pill('all', t('agents.ch.everything'))}
      {channels.map((c) => pill(c, c))}
      {adding && onAdd ? (
        <input
          autoFocus
          aria-label={t('agents.ch.newName')}
          placeholder={t('agents.ch.placeholder')}
          className="h-7 w-36 rounded-full bg-field px-3 font-mono text-xs text-fg outline-none"
          onBlur={() => setAdding(false)}
          onKeyDown={(e) => {
            if (e.key === 'Escape') setAdding(false);
            if (e.key === 'Enter') {
              const name = slug(e.currentTarget.value);
              if (e.currentTarget.value.trim()) onAdd?.(name);
              setAdding(false);
            }
          }}
        />
      ) : onAdd ? (
        <button type="button" onClick={() => setAdding(true)} className="inline-flex h-7 shrink-0 items-center gap-1 rounded-full px-2.5 text-xs text-fg-subtle hover:bg-hover hover:text-fg">
          <Plus className="size-3.5" /> {t('agents.ch.new')}
        </button>
      ) : null}
    </div>
  );
}

/** Run a brief now, pause or resume the agents, and the Stop-all kill switch. Only shown when the backend answers (S1 routes). */
function AgentControls({
  settings, onRunBrief, onSetPaused, onStopAll, onOpenRun, here = 'feed',
}: {
  here?: 'feed' | 'tasks';
  settings: AgentsSettings | null;
  onRunBrief: () => Promise<{ runId: string }>;
  onSetPaused: (paused: boolean) => Promise<void>;
  onStopAll: () => Promise<{ cancelled: number }>;
  onOpenRun: (id: string) => void;
}) {
  const t = useT();
  const [busy, setBusy] = useState<'brief' | 'pause' | 'stop' | null>(null);
  const [note, setNote] = useState<{ tone: 'ok' | 'error'; text: string; runId?: string } | null>(null);
  const [confirm, setConfirm] = useState<'pause' | 'stop' | null>(null);
  const paused = settings?.paused === true;
  const fail = (e: unknown) => setNote({ tone: 'error', text: e instanceof Error ? e.message : t('agents.ctl.failed') });

  const runBrief = async () => {
    setBusy('brief'); setNote(null);
    try {
      const { runId } = await onRunBrief();
      setNote({ tone: 'ok', text: here === 'tasks' ? t('agents.ctl.briefTasks') : t('agents.ctl.briefFeed'), runId: here === 'tasks' ? undefined : runId });
    } catch (e) { fail(e); } finally { setBusy(null); }
  };
  const setPaused = async (next: boolean) => {
    setBusy('pause'); setNote(null);
    try { await onSetPaused(next); setNote({ tone: 'ok', text: next ? t('agents.ctl.paused') : t('agents.ctl.resumed') }); }
    catch (e) { fail(e); } finally { setBusy(null); }
  };
  const stopAll = async () => {
    setBusy('stop'); setNote(null);
    try {
      const { cancelled } = await onStopAll();
      setNote({ tone: 'ok', text: t.plural('agents.ctl.stopped', cancelled) });
    } catch (e) { fail(e); } finally { setBusy(null); }
  };

  return (
    <section aria-label={t('agents.ctl.aria')} data-agent-controls={here} className="flex flex-col gap-2">
      <div className="flex flex-wrap items-center gap-2">
        <Button size="sm" variant="outline" data-run-brief disabled={busy !== null || paused} title={paused ? t('agents.ctl.isPaused') : undefined} onClick={() => void runBrief()}>
          <Play /> {t('agents.ctl.runBrief')}
        </Button>
        {paused ? (
          <Button size="sm" variant="secondary" disabled={busy !== null} onClick={() => void setPaused(false)}><Play /> {t('agents.ctl.resume')}</Button>
        ) : (
          <Button size="sm" variant="ghost" disabled={busy !== null} onClick={() => setConfirm('pause')}><Pause /> {t('agents.ctl.pause')}</Button>
        )}
        <Button size="sm" variant="ghost" className="text-danger" disabled={busy !== null} onClick={() => setConfirm('stop')}><Square /> {t('agents.ctl.stopAll')}</Button>
        {paused && <Badge variant="outline">{t('agents.ctl.pausedBadge')}</Badge>}
        {settings && settings.dailyTokenCap > 0 && (
          <span className="ml-auto text-xs text-fg-subtle tabular-nums">{t('agents.ctl.tokens', { used: formatCount(settings.usedToday), cap: formatCount(settings.dailyTokenCap) })}</span>
        )}
      </div>
      {note && (
        <p role={note.tone === 'error' ? 'alert' : 'status'} className={cn('flex flex-wrap items-center gap-2 text-xs', note.tone === 'error' ? 'text-danger' : 'text-fg-muted')}>
          {note.text}
          {note.runId && <Button size="sm" variant="ghost" onClick={() => onOpenRun(note.runId!)}>{t('agents.ctl.openTasks')}</Button>}
        </p>
      )}
      <AlertDialog open={confirm !== null} onOpenChange={(o) => { if (!o) setConfirm(null); }}>
        <AlertDialogContent>
          <AlertDialogHeader>
            <AlertDialogTitle>{confirm === 'stop' ? t('agents.ctl.stopTitle') : t('agents.ctl.pauseTitle')}</AlertDialogTitle>
            <AlertDialogDescription>
              {confirm === 'stop'
                ? t('agents.ctl.stopBody')
                : t('agents.ctl.pauseBody')}
            </AlertDialogDescription>
          </AlertDialogHeader>
          <AlertDialogFooter>
            <AlertDialogCancel>{t('common.cancel')}</AlertDialogCancel>
            <AlertDialogAction
              className={buttonVariants({ variant: confirm === 'stop' ? 'destructive' : 'default' })}
              onClick={() => { const c = confirm; setConfirm(null); void (c === 'stop' ? stopAll() : setPaused(true)); }}
            >
              {confirm === 'stop' ? t('agents.ctl.stopAll') : t('agents.ctl.pause')}
            </AlertDialogAction>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>
    </section>
  );
}

function FeedTab({
  channels, onAddChannel, onTask, onBrowser, live, feedItems, summary, onDecideApproval, backend, lean,
}: {
  channels: string[];
  onAddChannel?: (c: string) => void;
  onTask: (id: string) => void;
  onBrowser?: () => void;
  /** The normal view (switch off): the real feed only, with no composer, no run and no harness chooser. */
  lean?: boolean;
  live?: boolean;
  feedItems?: LiveFeedItem[];
  summary?: AgentsSummary | null;
  onDecideApproval?: (approvalId: string, choice: 'approve' | 'reject') => Promise<ApprovalState>;
  backend?: AgentsBackendState;
}) {
  const t = useT();
  const [channel, setChannel] = useState('all');
  const [approval, setApproval] = useState<Approval>('manual');
  const [project, setProject] = useState(PROJECTS[0].name);
  const [pending, setPending] = useState<string | null>(null);
  const [harness, setHarness] = useState({ id: '', label: '' });
  const pickHarness = useCallback((id: string, label: string) => setHarness({ id, label }), []);
  const [run, setRun] = useState<{ harness: string; label: string; task: string } | null>(null);
  const [away, setAway] = useState(true);
  const needsRef = useRef<HTMLDivElement>(null);
  const sourceFeed: LiveFeedItem[] = live ? (feedItems ?? []).filter((f) => !f.dismissedAt) : FEED;
  const items = channel === 'all' ? sourceFeed : sourceFeed.filter((f) => f.channel === channel);
  // Opens with what matters: approvals first, then everything else newest first.
  const needs = items.filter((f) => f.kind === 'approval' && (!live || f.approval?.state === 'open'));
  const rest = items.filter((f) => !(f.kind === 'approval' && (!live || f.approval?.state === 'open')));
  const rootRef = useRef<HTMLDivElement>(null);
  const markedRef = useRef(new Set<string>());
  const focusAfter = useRef<string | null>(null);
  const [feedNote, setFeedNote] = useState<string | null>(null);

  // Viewing the feed marks what is on screen as read (once per item, after a short beat so a quick pass-through does not count).
  const markRead = backend?.markRead;
  const unreadKey = live ? items.filter((f) => !f.readAt && !markedRef.current.has(f.id)).map((f) => f.id).join(',') : '';
  useEffect(() => {
    if (!unreadKey || !markRead) return;
    const ids = unreadKey.split(',');
    const timer = window.setTimeout(() => { ids.forEach((id) => markedRef.current.add(id)); void markRead(ids); }, 1500);
    return () => window.clearTimeout(timer);
  }, [unreadKey, markRead]);

  // After a dismiss the card is gone: move focus to the next card's Dismiss button (or the previous, or Run brief now).
  useEffect(() => {
    const target = focusAfter.current;
    if (!target) return;
    focusAfter.current = null;
    const root = rootRef.current;
    const el = (target !== '__brief' ? root?.querySelector<HTMLElement>(`[data-dismiss="${target}"]`) : null) ?? root?.querySelector<HTMLElement>('[data-run-brief]');
    el?.focus();
  }, [items]);

  const dismiss = async (id: string) => {
    if (!backend) return;
    const ids = items.map((f) => f.id);
    const i = ids.indexOf(id);
    setFeedNote(null);
    focusAfter.current = ids[i + 1] ?? ids[i - 1] ?? '__brief';
    try { await backend.dismissFeed(id); } catch (e) { focusAfter.current = null; setFeedNote(e instanceof Error ? e.message : t('agents.feed.dismissFailed')); }
  };
  const showAway = away && (!live || (summary ? summary.away.finished + summary.away.outputs + summary.away.needs + summary.away.lines.length > 0 : false));

  return (
    <div ref={rootRef} className="flex flex-col gap-4">
      {live && backend && (
        <AgentControls settings={backend.settings} onRunBrief={backend.startBrief} onSetPaused={backend.setPaused} onStopAll={backend.stopAll} onOpenRun={onTask} />
      )}
      {feedNote && <p role="alert" className="text-sm text-danger">{feedNote}</p>}
      {showAway && (
        <AwaySummary
          live={live}
          summary={summary}
          onDismiss={() => setAway(false)}
          onNeedsYou={() => { setAway(false); setChannel('all'); window.setTimeout(() => needsRef.current?.scrollIntoView({ block: 'start', behavior: 'smooth' }), 0); }}
        />
      )}
      <ChannelPills channels={channels} value={channel} onChange={setChannel} onAdd={onAddChannel && ((c) => { onAddChannel(c); setChannel(c); })} />
      {needs.length > 0 && (
        <div ref={needsRef} className="flex scroll-mt-4 flex-col gap-3" aria-label={t('agents.feed.needsAria')} role="feed">
          <h2 className="flex items-center gap-1.5 text-xs font-medium text-warning"><TaskDot state="needs-input" /> {t('agents.feed.needsHead', { count: needs.length })}</h2>
          {needs.map((f) => <FeedCard key={f.id} item={f} onTask={onTask} onBrowser={onBrowser} live={live} onDecide={onDecideApproval} onDismiss={live ? (id) => void dismiss(id) : undefined} />)}
        </div>
      )}
      <AgentActivityCard feed={sourceFeed} runs={backend?.runs ?? []} />
      <div className="flex flex-col gap-3" aria-label={t('agents.feed.updatesAria')} role="feed">
        {rest.length > 0 && <h2 className="text-xs font-medium text-fg-subtle">{t('agents.feed.updates')}</h2>}
        {rest.map((f) => <FeedCard key={f.id} item={f} onTask={onTask} onBrowser={onBrowser} live={live} onDecide={onDecideApproval} onDismiss={live ? (id) => void dismiss(id) : undefined} />)}
        {items.length === 0 && (
          <p className="rounded-lg px-4 py-6 text-center text-sm text-fg-subtle bg-surface">
            {channel === 'all' ? t('agents.feed.empty') : t('agents.feed.emptyChannel', { channel })}
          </p>
        )}
      </div>
      {!lean && run && (
        <div className="flex flex-col gap-2 pt-2">
          <div className="flex items-center gap-2 text-xs text-fg-subtle">
            <span className="flex-1">{t('agents.run.newTask')}</span>
            <Button size="sm" variant="ghost" onClick={() => setRun(null)}>{t('common.close')}</Button>
          </div>
          <RunView {...run} />
        </div>
      )}
      {!lean && <Composer
        className="pt-2"
        placeholder={run ? t('agents.composer.message') : t('agents.composer.ask')}
        showModel={false}
        topBar={
          <>
            <span>{t('agents.composer.project')}</span>
            <Select value={project} onValueChange={setProject}>
              <SelectTrigger aria-label={t('agents.composer.chooseProject')} className="h-6 px-1 text-xs"><SelectValue /></SelectTrigger>
              <SelectContent>
                {PROJECTS.map((p) => <SelectItem key={p.id} value={p.name}>{p.name}</SelectItem>)}
              </SelectContent>
            </Select>
            <span className="ml-auto">{channel === 'all' ? t('agents.ch.everything') : `#${channel}`}</span>
          </>
        }
        chips={<ApprovalChip value={approval} onChange={setApproval} />}
        inline={pending !== null && !run ? (
          <HarnessChooser
            task={pending}
            value={harness.id}
            onChange={pickHarness}
            onCancel={() => setPending(null)}
            onStart={() => { setRun({ harness: harness.id, label: harness.label, task: pending }); setPending(null); }}
          />
        ) : undefined}
        onSend={(text) => (run ? undefined : setPending(text))}
      />}
    </div>
  );
}

const TASK_FILTERS = [
  { id: 'today', key: 'agents.tasks.fToday' },
  { id: 'all', key: 'agents.tasks.fAll' },
  { id: 'resolved', key: 'agents.tasks.fResolved' },
  { id: 'archived', key: 'agents.tasks.fArchived' },
] as const;
// Real runs have no "today" bucket (needs-you | active | finished), so the live list leads with Active.
const LIVE_TASK_FILTERS = [
  { id: 'active', key: 'agents.tasks.fActive' },
  { id: 'all', key: 'agents.tasks.fAll' },
  { id: 'resolved', key: 'agents.tasks.fFinished' },
  { id: 'archived', key: 'agents.tasks.fArchived' },
] as const;
type TaskFilter = (typeof TASK_FILTERS)[number]['id'] | (typeof LIVE_TASK_FILTERS)[number]['id'];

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

/** The step a code task is waiting on, read from the task itself, with the same three answers the classic Code view gives. */
function CodeApprovalCard({ task, onDone }: { task: { id: string; projectId: string }; onDone: () => void }) {
  const t = useT();
  const [approval, setApproval] = useState<CodeApproval | null | undefined>(undefined);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  useEffect(() => {
    let live = true;
    fetchTask(task.projectId, task.id).then((got) => { if (live) setApproval(isUnreadableTask(got) ? null : got.approval); }).catch((e: unknown) => { if (live) { setApproval(null); setError(e instanceof Error ? e.message : t('agents.code.readFailed')); } });
    return () => { live = false; };
  }, [task.id, task.projectId]);
  const decide = async (decision: 'approve' | 'approve_all' | 'deny') => {
    if (!approval) return;
    setBusy(true); setError(null);
    try { await decideTask(task.projectId, task.id, approval.id, decision); onDone(); }
    catch (e) { setError((e as { status?: number }).status === 409 ? t('agents.code.answered') : e instanceof Error ? e.message : t('agents.code.sendFailed')); onDone(); }
    finally { setBusy(false); }
  };
  if (approval === undefined) return <p className="pb-2 text-xs text-fg-subtle">{t('agents.code.loading')}</p>;
  if (!approval) return <p role={error ? 'alert' : undefined} className="pb-2 text-xs text-fg-muted">{error || t('agents.code.notWaiting')}</p>;
  return (
    <div className="appr">
      <div className="appr-h"><ShieldCheck className="i" strokeWidth={1.6} /><b>{approval.title}</b></div>
      {(approval.command || approval.paths.length > 0 || approval.reason) && (
        <div className="appr-sub">
          {approval.command && <code className="break-words font-mono">{approval.command}</code>}
          {approval.paths.length > 0 && <div className="break-words font-mono">{approval.paths.join(', ')}</div>}
          {approval.reason && <div>{approval.reason}</div>}
        </div>
      )}
      {approval.diff && (
        <pre className="diff">{`${approval.diff.path}\n${approval.diff.newText ?? t('agents.code.fileRemoved')}`}</pre>
      )}
      {error && <p role="alert" className="appr-sub text-danger">{error}</p>}
      <div className="appr-f">
        <button type="button" className="btn sm ink" disabled={busy} onClick={() => void decide('approve')}>{t('agents.approve')}</button>
        <button type="button" className="btn sm" disabled={busy} onClick={() => void decide('approve_all')}>{t('agents.code.allowTask')}</button>
        <button type="button" className="btn sm ghost" disabled={busy} onClick={() => void decide('deny')}>{t('agents.deny')}</button>
      </div>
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
                  {liveStatus(row.status)}{row.approvalAction ? ` · ${row.approvalAction}` : ''} · {row.projectName}{row.stage ? ` · ${row.stage}` : ''} · {shortAge(row.updatedAt)}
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
  channels, focus, onOpenRun, live, liveRuns, onCancelRun, onArchiveRun, backend, onFocusRun, lean,
}: {
  backend?: AgentsBackendState;
  onFocusRun?: (id: string) => void;
  channels: string[];
  focus: string | null;
  /** Opens the run in the inspector. Absent in the normal view (the run tree is a sample). */
  onOpenRun?: () => void;
  /** The normal view (switch off): real runs and code tasks only; no sample list, quick add or routines. */
  lean?: boolean;
  live?: boolean;
  liveRuns?: AgentTask[];
  onCancelRun?: (id: string) => Promise<void>;
  onArchiveRun?: (id: string, archived?: boolean) => Promise<void>;
}) {
  const t = useT();
  const [filter, setFilter] = useState<TaskFilter>(live ? 'active' : 'today');
  // A focused run (#/agents/tasks/<run>) shows every task, also after the backend finishes loading:
  // the default "active" view would hide a finished run and land on "No tasks here."
  useEffect(() => { setFilter(focus ? 'all' : live ? 'active' : 'today'); }, [live, focus]);
  const listRef = useRef<HTMLUListElement>(null);
  const focusAfterRef = useRef<string | null>(null);
  const [sampleTasks, setSampleTasks] = useState<AgentTask[]>(TASKS);
  const [draft, setDraft] = useState('');
  const [channel, setChannel] = useState<string>(channels[0] ?? 'general');
  const [actionError, setActionError] = useState<string | null>(null);
  const focusRef = useRef<HTMLLIElement>(null);
  useEffect(() => { if (focus) window.setTimeout(() => focusRef.current?.scrollIntoView({ block: 'nearest' }), 0); }, [focus]);
  useEffect(() => { if (channels.length > 0 && !channels.includes(channel)) setChannel(channels[0]); }, [channels, channel]);

  const tasks = live ? (liveRuns ?? []) : sampleTasks;
  const patch = (id: string, p: Partial<AgentTask>) => setSampleTasks((ts) => ts.map((t) => (t.id === id ? { ...t, ...p } : t)));
  const shown = tasks.filter((t) => {
    if (filter === 'archived') return t.archived;
    if (t.archived) return false;
    if (filter === 'resolved') return t.state === 'done' || t.state === 'failed' || t.state === 'cancelled' || t.state === 'interrupted';
    if (filter === 'today') return t.bucket === 'today';
    if (filter === 'active') return t.bucket !== 'finished';
    return true;
  });
  const counts = useMemo(() => ({
    running: tasks.filter((t) => !t.archived && t.state === 'running').length,
    input: tasks.filter((t) => !t.archived && t.state === 'needs-input').length,
  }), [tasks]);

  const add = () => {
    const title = draft.trim();
    if (!title || live) return;
    setSampleTasks((ts) => [{ id: `t${Date.now()}`, title, channel, state: 'queued', elapsed: t('agents.tasks.queuedElapsed'), bucket: 'today' }, ...ts]);
    setDraft('');
    setFilter('today');
  };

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

  // Normal view without the Agents backend: the code tasks are the only real thing here.
  if (lean && !live) return <div className="flex flex-col gap-4"><LiveCodeTasks /></div>;

  return (
    <div className="flex flex-col gap-4">
      <LiveCodeTasks />
      {live ? (
        <>
          <h2 className="text-sm font-medium">{t('agents.tasks.runs')}</h2>
          {backend && (
            <AgentControls here="tasks" settings={backend.settings} onRunBrief={backend.startBrief} onSetPaused={backend.setPaused} onStopAll={backend.stopAll} onOpenRun={onFocusRun ?? (() => {})} />
          )}
        </>
      ) : (
        <h2 className="text-sm font-medium">{t('agents.tasks.sample')} <Badge variant="outline">{t('agents.sample.preview')}</Badge></h2>
      )}
      {actionError && <p role="alert" className="text-sm text-danger">{actionError}</p>}
      <div className="flex flex-wrap items-center gap-3">
        <Segmented<TaskFilter> label={t('agents.tasks.showAria')} options={(live ? LIVE_TASK_FILTERS : TASK_FILTERS).map((f) => ({ id: f.id, label: t(f.key) }))} value={filter} onChange={setFilter} />
        <span className="ml-auto flex items-center gap-3 text-xs text-fg-subtle">
          <span className="flex items-center gap-1.5"><TaskDot state="running" /> {t('agents.tasks.running', { count: counts.running })}</span>
          <span className="flex items-center gap-1.5"><TaskDot state="needs-input" /> {t.plural('agents.tasks.needsInput', counts.input)}</span>
        </span>
      </div>
      <ul aria-label={t('agents.tasks.listAria')} ref={listRef} tabIndex={-1} className="flex flex-col rounded-lg outline-none bg-field">
        {shown.map((row) => (
          <li
            key={row.id}
            ref={focus === row.id ? focusRef : undefined}
            className={cn('group flex items-center gap-3 border-b border-border px-3 py-2.5 last:border-b-0', focus === row.id && 'bg-selected')}
          >
            <TaskDot state={row.state} />
            <Wrapper onOpen={onOpenRun}>
              <span className="truncate text-sm text-fg">{row.title}</span>
              <span className="flex flex-wrap items-center gap-x-2 text-xs text-fg-subtle">
                {row.state === 'failed' || row.state === 'cancelled' || row.state === 'interrupted' ? (
                  <Badge variant={row.state === 'failed' ? 'destructive' : 'outline'}>{taskLabel(row.state)}</Badge>
                ) : (
                  <span className={cn(row.state === 'needs-input' && 'text-warning')}>{taskLabel(row.state)}</span>
                )}
                {row.state === 'queued' && (row.reason === 'busy' || row.reason === 'no-model') && <span data-queued-reason={row.reason}>· {describeQueuedReason(row.reason)}</span>}
                {row.state === 'interrupted' && describeInterruptedReason(row.reason) && <span data-interrupted-reason={row.reason} className="text-warning">· {describeInterruptedReason(row.reason)}</span>}
                <ChannelTag channel={row.channel} />
              </span>
            </Wrapper>
            <span className="shrink-0 font-mono text-xs text-fg-subtle tabular-nums">{row.elapsed}</span>
            <DropdownMenu>
              <DropdownMenuTrigger asChild>
                <Button variant="ghost" size="icon-sm" aria-label={t('agents.tasks.actions', { title: row.title })} data-run-actions={row.id}><MoreHorizontal /></Button>
              </DropdownMenuTrigger>
              <DropdownMenuContent align="end">
                {onOpenRun && <DropdownMenuItem onSelect={onOpenRun}><ArrowUpRight /> {t('agents.tasks.openRun')}</DropdownMenuItem>}
                {live ? (
                  <>
                    {(row.state === 'running' || row.state === 'queued' || row.state === 'needs-input') && (
                      <DropdownMenuItem onSelect={() => void runAction(() => onCancelRun?.(row.id) ?? Promise.resolve(), row.id)}><Minus /> {t('common.cancel')}</DropdownMenuItem>
                    )}
                    {row.bucket === 'finished' && !row.archived && (
                      <DropdownMenuItem onSelect={() => void runAction(() => onArchiveRun?.(row.id, true) ?? Promise.resolve(), row.id)}><Archive /> {t('agents.tasks.archive')}</DropdownMenuItem>
                    )}
                    {row.archived && (
                      <DropdownMenuItem onSelect={() => void runAction(() => onArchiveRun?.(row.id, false) ?? Promise.resolve(), row.id)}><Archive /> {t('agents.tasks.unarchive')}</DropdownMenuItem>
                    )}
                  </>
                ) : (
                  <>
                    {row.state !== 'done' && <DropdownMenuItem onSelect={() => patch(row.id, { state: 'done' })}><Check /> {t('agents.tasks.markResolved')}</DropdownMenuItem>}
                    <DropdownMenuItem onSelect={() => patch(row.id, { archived: !row.archived })}><Archive /> {row.archived ? t('agents.tasks.unarchive') : t('agents.tasks.archive')}</DropdownMenuItem>
                  </>
                )}
              </DropdownMenuContent>
            </DropdownMenu>
          </li>
        ))}
        {shown.length === 0 && <li className="px-3 py-6 text-center text-sm text-fg-subtle">{t('agents.tasks.none')}</li>}
      </ul>
      {!live && (
        <form
          className="flex items-center gap-2 rounded-lg bg-elevated px-3 py-2 shadow-raised focus-within:ring-2 focus-within:ring-ring"
          onSubmit={(e) => { e.preventDefault(); add(); }}
        >
          <Plus className="size-4 shrink-0 text-fg-subtle" strokeWidth={1.75} />
          <input
            value={draft}
            onChange={(e) => setDraft(e.target.value)}
            placeholder={t('agents.tasks.addPlaceholder')}
            aria-label={t('agents.tasks.addAria')}
            className="min-w-0 flex-1 bg-transparent text-sm text-fg outline-none placeholder:text-fg-subtle"
          />
          <Select value={channel} onValueChange={setChannel}>
            <SelectTrigger aria-label={t('agents.tasks.channelAria')} className="h-7 px-2 font-mono text-xs"><SelectValue /></SelectTrigger>
            <SelectContent>{channels.map((c) => <SelectItem key={c} value={c}>#{c}</SelectItem>)}</SelectContent>
          </Select>
          <Button size="sm" type="submit" disabled={!draft.trim()}>{t('agents.add')}</Button>
        </form>
      )}
      {!lean && <Collapsible>
        <CollapsibleTrigger className="group/rt flex min-h-8 phone:min-h-touch w-full items-center gap-1.5 text-sm text-fg-muted hover:text-fg">
          <ChevronRight className="size-3.5 transition-transform duration-fast group-data-[state=open]/rt:rotate-90" />
          {t('agents.routines.title')} <span className="text-xs text-fg-subtle">· {ROUTINES.length}</span> <Badge variant="outline">{t('agents.sample.badge')}</Badge>
          <span className="ml-auto text-xs text-fg-subtle">{t.plural('agents.routines.agents', AGENTS.length)}</span>
        </CollapsibleTrigger>
        <CollapsibleContent className="flex flex-col pt-2">
          {ROUTINES.map((r) => (
            <div key={r.id} className="flex min-h-touch items-center gap-3 border-b border-border py-2.5 last:border-b-0">
              <span className="flex-1">
                <span className="block text-sm font-medium">{r.name}</span>
                <span className="block text-xs text-fg-subtle">{t('agents.routines.to', { schedule: r.schedule, target: r.target === 'Chat' ? t('agents.routines.feed') : r.target })}</span>
              </span>
              <Switch defaultChecked={r.on} aria-label={t('agents.routines.on', { name: r.name })} />
            </div>
          ))}
          <div className="flex flex-col pt-2">
            {AGENTS.map((a) => (
              <div key={a.id} className="flex items-center gap-3 rounded-md px-1 py-1.5">
                <span aria-hidden className="flex size-7 items-center justify-center rounded-full bg-selected text-xs font-medium">{a.name[0]}</span>
                <span className="flex-1">
                  <span className="block text-sm">{a.name}</span>
                  <span className="block text-xs text-fg-subtle">{a.role}</span>
                </span>
                <StatusDot state={a.status} />
                <span className="w-28 text-right text-xs text-fg-subtle">{a.last}</span>
              </div>
            ))}
          </div>
        </CollapsibleContent>
      </Collapsible>}
    </div>
  );
}

const OUTPUT_ICON: Record<OutputKind, LucideIcon> = { page: FileText, design: Palette, report: BarChart3, script: Terminal };
const OUTPUT_FILTERS = [
  { id: 'all', key: 'agents.tasks.fAll' }, { id: 'page', key: 'agents.out.fPage' }, { id: 'design', key: 'agents.out.fDesign' },
  { id: 'report', key: 'agents.out.fReport' }, { id: 'script', key: 'agents.out.fScript' },
] as const;
const OUTPUT_KIND_KEY = { page: 'agents.out.kPage', design: 'agents.out.kDesign', report: 'agents.out.kReport', script: 'agents.out.kScript' } as const satisfies Record<OutputKind, string>;

function BriefingScheduleCard() {
  const t = useT();
  const browserTz = (() => { try { return Intl.DateTimeFormat().resolvedOptions().timeZone || 'UTC'; } catch { return 'UTC'; } })();
  const [enabled, setEnabled] = useState(true);
  const [hour, setHour] = useState(8);
  const [minute, setMinute] = useState(0);
  const [timezone, setTimezone] = useState(browserTz);
  const [days, setDays] = useState<number[] | undefined>(undefined);
  const [busy, setBusy] = useState(false);
  const zoneOk = isValidZone(timezone);
  const zones = useMemo(() => knownZones(), []);
  const next = useMemo(() => (enabled && zoneOk ? nextBriefing(Date.now(), timezone, hour, minute, days) : null), [enabled, zoneOk, timezone, hour, minute, days]);
  const [status, setStatus] = useState<{ tone: 'ok' | 'err'; text: string } | null>(null);

  useEffect(() => {
    let active = true;
    apiFetch('/api/agents/briefing/schedule')
      .then((r) => (r.ok ? r.json() : null))
      .then((data) => {
        if (!active || !data?.schedule) return;
        setEnabled(Boolean(data.schedule.enabled));
        if (typeof data.schedule.hour === 'number') setHour(data.schedule.hour);
        if (typeof data.schedule.minute === 'number') setMinute(data.schedule.minute);
        // What the server holds is what fires, so show that zone, UTC included. (A browser zone only fills the field for a schedule never read.)
        if (typeof data.schedule.timezone === 'string' && data.schedule.timezone) setTimezone(data.schedule.timezone);
        if (Array.isArray(data.schedule.days)) setDays(data.schedule.days.filter((n: unknown): n is number => typeof n === 'number'));
      })
      .catch(() => undefined);
    return () => { active = false; };
  }, []);

  const save = async () => {
    if (!zoneOk) { setStatus({ tone: 'err', text: t('agents.briefing.badZone') }); return; }
    setBusy(true);
    setStatus(null);
    try {
      const r = await apiFetch('/api/agents/briefing/schedule', {
        method: 'PUT',
        headers: { 'content-type': 'application/json' },
        body: JSON.stringify({ enabled, hour, minute, timezone: timezone.trim() }),
      });
      if (!r.ok) {
        setStatus({ tone: 'err', text: t('agents.briefing.saveError') });
        return;
      }
      setStatus({ tone: 'ok', text: t('agents.briefing.saved') });
    } catch {
      setStatus({ tone: 'err', text: t('agents.briefing.saveError') });
    } finally {
      setBusy(false);
    }
  };

  return (
    <section data-briefing-schedule="" className="flex flex-wrap items-center gap-3 rounded-lg bg-surface p-3 text-xs">
      <span className="font-medium text-fg">{t('agents.briefing.scheduleTitle')}</span>
      <label className="flex items-center gap-1.5 text-fg-muted">
        <input type="checkbox" data-briefing-enabled="" checked={enabled} onChange={(e) => setEnabled(e.target.checked)} />
        <span>{t('agents.briefing.enabled')}</span>
      </label>
      <label className="flex items-center gap-1 text-fg-muted">
        <span>{t('agents.briefing.hour')}</span>
        <input type="number" min={0} max={23} data-briefing-hour="" value={hour} onChange={(e) => setHour(Number(e.target.value))} className="w-14 rounded bg-bg px-1.5 py-0.5 text-fg tabular-nums" />
      </label>
      <label className="flex items-center gap-1 text-fg-muted">
        <span>{t('agents.briefing.minute')}</span>
        <input type="number" min={0} max={59} data-briefing-minute="" value={minute} onChange={(e) => setMinute(Number(e.target.value))} className="w-14 rounded bg-bg px-1.5 py-0.5 text-fg tabular-nums" />
      </label>
      <label className="flex items-center gap-1 text-fg-muted">
        <span>{t('agents.briefing.timezone')}</span>
        <input type="text" list="briefing-zones" data-briefing-timezone="" aria-invalid={!zoneOk} value={timezone} onChange={(e) => setTimezone(e.target.value)} className={cn('w-44 rounded bg-bg px-1.5 py-0.5 text-fg', !zoneOk && 'ring-1 ring-danger')} />
        <datalist id="briefing-zones">{zones.map((z) => <option key={z} value={z} />)}</datalist>
      </label>
      {browserTz !== timezone && isValidZone(browserTz) && (
        <button type="button" data-briefing-use-browser="" className="text-fg-muted underline" onClick={() => setTimezone(browserTz)}>{t('agents.briefing.useBrowserZone', { zone: browserTz })}</button>
      )}
      <button type="button" data-briefing-save="" disabled={busy} onClick={() => void save()} className="btn sm">
        {t('agents.briefing.save')}
      </button>
      {!zoneOk && <span role="alert" data-briefing-zone-error="" className="text-danger">{t('agents.briefing.badZone')}</span>}
      {next && (
        <span data-briefing-next="" data-briefing-shifted={next.shifted || undefined} className="basis-full text-fg-muted">
          {t('agents.briefing.next', { when: next.label })}{next.shifted ? ` ${t('agents.briefing.shifted')}` : ''}
        </span>
      )}
      {status && (
        <span role={status.tone === 'err' ? 'alert' : 'status'} data-briefing-status={status.tone} className={status.tone === 'err' ? 'text-danger' : 'text-fg-muted'}>
          {status.text}
        </span>
      )}
    </section>
  );
}

function OutputsTab({ onOpen, selected, live }: { onOpen: (o: AgentOutput) => void; selected: string | null; live?: boolean }) {
  const t = useT();
  const [kind, setKind] = useState<(typeof OUTPUT_FILTERS)[number]['id']>('all');
  const [liveOutputs, setLiveOutputs] = useState<AgentOutput[] | null>(null);
  const [loadErr, setLoadErr] = useState(false);

  const loadOutputs = useCallback(() => {
    if (!live) return;
    setLoadErr(false);
    apiFetch('/api/agents/outputs')
      .then((r) => {
        if (!r.ok) throw new Error('status ' + r.status);
        return r.json();
      })
      .then((data) => {
        const rows = Array.isArray(data?.outputs) ? data.outputs : [];
        setLiveOutputs(rows.map((row: Record<string, unknown>, i: number): AgentOutput => ({
          id: String(row.id ?? `out-${i}`),
          kind: 'report',
          title: String(row.title ?? ''),
          agent: 'Noevia agent',
          channel: String(row.channel ?? 'brief'),
          when: row.createdAt ? new Date(Number(row.createdAt)).toISOString().slice(0, 16).replace('T', ' ') : '',
          preview: String(row.body ?? row.summary ?? ''),
        })));
      })
      .catch(() => {
        setLoadErr(true);
        setLiveOutputs([]);
      });
  }, [live]);

  useEffect(() => { loadOutputs(); }, [loadOutputs]);

  if (live) {
    if (loadErr) {
      return (
        <div data-outputs-error="" role="alert" className="flex items-center gap-3 rounded-lg bg-surface p-4 text-xs text-danger">
          <span>{t('agents.out.loadError')}</span>
          <button type="button" className="btn sm ghost" onClick={loadOutputs}>{t('agents.out.retry')}</button>
        </div>
      );
    }
    const items = liveOutputs ?? [];
    if (items.length === 0) {
      return <p data-outputs-empty="" className="px-2 py-6 text-sm text-fg-muted">{t('agents.out.empty')}</p>;
    }
    return (
      <div data-outputs-list="" className="grid gap-3 sm:grid-cols-2">
        {items.map((o) => {
          const Icon = OUTPUT_ICON[o.kind];
          return (
            <button
              key={o.id}
              type="button"
              data-output-item={o.id}
              onClick={() => onOpen(o)}
              aria-pressed={selected === o.id}
              className={cn(
                'flex flex-col gap-2 rounded-lg bg-surface p-3 text-left transition-colors duration-instant',
                selected === o.id ? 'ring-2 ring-brand' : '',
              )}
            >
              <span className="flex items-center gap-2">
                <span className="flex size-7 shrink-0 items-center justify-center rounded-md bg-selected"><Icon className="size-4 text-brand" strokeWidth={1.75} /></span>
                <span className="min-w-0 flex-1">
                  <span className="block truncate text-sm font-medium text-fg">{o.title}</span>
                  <span className="block text-xs text-fg-subtle capitalize">{t(OUTPUT_KIND_KEY[o.kind])} · {o.agent}</span>
                </span>
              </span>
              <span className="line-clamp-2 font-mono text-xs text-fg-muted">{o.preview}</span>
              <span className="flex items-center gap-2 text-xs text-fg-subtle">
                <ChannelTag channel={o.channel} />
                <span className="ml-auto tabular-nums">{o.when}</span>
              </span>
            </button>
          );
        })}
      </div>
    );
  }

  const shown = kind === 'all' ? OUTPUTS : OUTPUTS.filter((o) => o.kind === kind);
  return (
    <div className="flex flex-col gap-4">
      <p className="flex items-center gap-1.5 text-xs text-fg-muted"><Badge variant="outline">{t('agents.sample.badge')}</Badge> {t('agents.out.note')}</p>
      <Segmented label={t('agents.out.typeAria')} options={OUTPUT_FILTERS.map((f) => ({ id: f.id, label: t(f.key) }))} value={kind} onChange={setKind} />
      <div className="grid gap-3 sm:grid-cols-2">
        {shown.map((o) => {
          const Icon = OUTPUT_ICON[o.kind];
          return (
            <button
              key={o.id}
              type="button"
              onClick={() => onOpen(o)}
              aria-pressed={selected === o.id}
              className={cn(
                'flex flex-col gap-2 rounded-lg bg-surface p-3 text-left transition-colors duration-instant',
                selected === o.id ? 'ring-2 ring-brand' : '',
              )}
            >
              <span className="flex items-center gap-2">
                <span className="flex size-7 shrink-0 items-center justify-center rounded-md bg-selected"><Icon className="size-4 text-brand" strokeWidth={1.75} /></span>
                <span className="min-w-0 flex-1">
                  <span className="block truncate text-sm font-medium text-fg">{o.title}</span>
                  <span className="block text-xs text-fg-subtle capitalize">{t(OUTPUT_KIND_KEY[o.kind])} · {o.agent}</span>
                </span>
              </span>
              <span className="line-clamp-2 font-mono text-xs text-fg-muted">{o.preview}</span>
              <span className="flex items-center gap-2 text-xs text-fg-subtle">
                <ChannelTag channel={o.channel} />
                <span className="ml-auto tabular-nums">{o.when}</span>
              </span>
            </button>
          );
        })}
      </div>
    </div>
  );
}

const ACCESS_ICON: Record<AccessGroup['icon'], LucideIcon> = { files: FolderOpen, mail: Mail, calendar: Calendar, server: Server, vault: KeyRound, browser: Globe };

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
            <ChevronRight className="size-3.5 shrink-0 text-fg-subtle transition-transform duration-fast group-data-[state=open]/box:rotate-90" />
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

export function AccessTab({ lean }: { lean?: boolean }) {
  const t = useT();
  const [connected, setConnected] = useState<Record<string, boolean>>({});
  const [mcpUrl, setMcpUrl] = useState('');
  return (
    <div className="flex flex-col gap-4">
      <LiveTools />
      {!lean && <>
      <h2 className="pt-2 text-sm font-medium">{t('agents.access.sample')} <Badge variant="outline">{t('agents.sample.preview')}</Badge></h2>
      <p className="text-sm text-fg-muted">{t('agents.access.note')}</p>
      {ACCESS.map((g) => {
        const Icon = ACCESS_ICON[g.icon];
        return (
          <section key={g.id} aria-label={g.title} className={cn('flex flex-col gap-1 rounded-lg bg-surface p-3', g.icon === 'vault' ? 'ring-2 ring-brand' : '')}>
            <header className="flex items-center gap-2 pb-1">
              <Icon className="size-4 shrink-0 text-fg-muted" strokeWidth={1.75} />
              <h3 className="flex-1 text-sm font-medium">{g.title}</h3>
              {g.icon === 'vault' && <Badge variant="outline"><Lock /> {t('agents.access.vault')}</Badge>}
            </header>
            {g.note && <p className="pb-1 text-xs text-fg-subtle">{g.note}</p>}
            {g.items.map((i) => (
              <label key={i.id} className="flex min-h-touch cursor-pointer items-center gap-3 rounded-md px-1 py-1.5 hover:bg-hover">
                <span className="min-w-0 flex-1">
                  <span className="block text-sm">{i.name}</span>
                  <span className="block text-xs text-fg-subtle">{i.scope}</span>
                </span>
                <Switch defaultChecked={i.on} aria-label={t('agents.access.itemAria', { name: i.name })} />
              </label>
            ))}
          </section>
        );
      })}
      <section aria-label={t('agents.access.subsAria')} className="flex flex-col gap-1 rounded-lg bg-surface p-3">
        <header className="flex items-center gap-2 pb-1">
          <Shield className="size-4 shrink-0 text-fg-muted" strokeWidth={1.75} />
          <h3 className="flex-1 text-sm font-medium">{t('agents.access.subs')}</h3>
        </header>
        {PROVIDERS.map((p) => (
          <div key={p.id} className="flex items-center gap-3 px-1 py-1.5">
            <StatusDot state={p.state} />
            <span className="min-w-0 flex-1">
              <span className="block text-sm">{p.name}</span>
              <span className="block text-xs text-fg-subtle">{p.note}</span>
            </span>
            {p.state === 'disconnected' && <Button size="sm" variant="outline" disabled title={t('agents.access.connectOff')}>{t('agents.access.connect')}</Button>}
          </div>
        ))}
      </section>
      <section aria-label={t('agents.access.suggestedAria')} className="flex flex-col gap-1">
        <h3 className="flex items-center gap-2 px-1 pb-1 text-sm font-medium"><Plug className="size-4 text-fg-muted" strokeWidth={1.75} /> {t('agents.access.suggested')}</h3>
        {SUGGESTED_CONNECTORS.map((c) => (
          <div key={c.id} className="flex items-center gap-3 rounded-md px-3 py-2 bg-field">
            <span className="min-w-0 flex-1">
              <span className="block text-sm">{c.name}</span>
              <span className="block text-xs text-fg-subtle">{c.hint}</span>
            </span>
            {connected[c.id] ? (
              <Badge variant="success"><Check /> {t('agents.access.connected')}</Badge>
            ) : (
              <Button size="sm" variant="outline" onClick={() => setConnected((s) => ({ ...s, [c.id]: true }))}>{t('agents.access.connect')}</Button>
            )}
          </div>
        ))}
        <form className="flex items-center gap-2 pt-1" onSubmit={(e) => { e.preventDefault(); setMcpUrl(''); }}>
          <Input value={mcpUrl} onChange={(e) => setMcpUrl(e.target.value)} placeholder={t('agents.access.mcpPlaceholder')} aria-label={t('agents.access.mcpAria')} className="flex-1" />
          <Button size="sm" variant="secondary" type="submit" disabled={!mcpUrl.trim()}>{t('agents.add')}</Button>
        </form>
      </section>
      </>}
    </div>
  );
}

function OutputPreview({ output }: { output: AgentOutput }) {
  const t = useT();
  const [copied, setCopied] = useState(false);
  const Icon = OUTPUT_ICON[output.kind];
  return (
    <div className="flex flex-col gap-3">
      <div className="flex items-center gap-2">
        <Icon className="size-4 text-brand" strokeWidth={1.75} />
        <span className="min-w-0 flex-1 truncate text-sm font-medium">{output.title}</span>
      </div>
      <span className="text-xs text-fg-subtle">{output.agent} · {output.when} · #{output.channel}</span>
      <pre className="overflow-x-auto rounded-md bg-bg p-3 font-mono text-xs whitespace-pre-wrap text-fg-muted">{output.preview}</pre>
      <div className="flex gap-2">
        <Button
          size="sm"
          variant="outline"
          className="flex-1"
          onClick={() => { navigator.clipboard?.writeText(output.preview).catch(() => {}); setCopied(true); window.setTimeout(() => setCopied(false), 1500); }}
        >
          {copied ? <Check className="text-success" /> : <Copy />} {copied ? t('common.copied') : t('common.copy')}
        </Button>
        <Button size="sm" variant="outline" className="flex-1" onClick={() => downloadText(output.title.includes('.') ? output.title : `${slug(output.title)}.md`, output.preview)}>
          <Download /> {t('agents.download')}
        </Button>
      </div>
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

function Inspector({ tab, onTab, output, runs, onSelectRun }: { tab: InspectorTab; onTab: (tab: InspectorTab) => void; output: AgentOutput | null; runs: AgentTask[]; onSelectRun?: (id: string) => void }) {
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
    <Tabs value={tab} onValueChange={(v) => onTab(v as InspectorTab)}>
      <TabsList>
        <TabsTrigger value="run">{t('agents.insp.runTree')}</TabsTrigger>
        <TabsTrigger value="desktop">{t('agents.insp.browser')}</TabsTrigger>
        {output && <TabsTrigger value="output">{t('agents.insp.output')}</TabsTrigger>}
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
      <TabsContent value="desktop"><RemoteDesktop /></TabsContent>
      {output && <TabsContent value="output"><OutputPreview output={output} /></TabsContent>}
    </Tabs>
  );
}

/** AG-UI style inline diff: the exact lines an agent wants to change, before you approve. */
function DiffBlock({ diff }: { diff: { file: string; lines: { kind: 'same' | 'add' | 'del'; text: string }[] } }) {
  return (
    <pre className="diff" aria-label={diff.file}>
      {diff.file}{'\n'}
      {diff.lines.map((l, i) => (
        <span key={i} className={l.kind === 'add' ? 'a' : l.kind === 'del' ? 'd' : undefined}>{l.kind === 'add' ? '+ ' : l.kind === 'del' ? '− ' : '  '}{l.text}{'\n'}</span>
      ))}
    </pre>
  );
}

const FLOW_TONE: Record<FlowStepState, string> = {
  done: 'text-fg-muted',
  running: 'text-fg bg-success/10',
  gate: 'text-fg bg-warning/10',
  pending: 'text-fg-subtle',
  failed: 'text-fg bg-danger/10',
};

/** n8n-style flow with an approval gate: the run stops at the gate until you let it through. */
function FlowGate() {
  const t = useT();
  const [open, setOpen] = useState(false);
  const steps = RUN_FLOW.map((st) => {
    if (!open) return st;
    if (st.state === 'gate') return { ...st, state: 'done' as const, detail: t('agents.flow.approvedByYou') };
    if (st.state === 'pending') return { ...st, state: 'running' as const };
    return st;
  });
  const done = steps.filter((st) => st.state === 'done').length;
  return (
    <Card>
      <CardHeader><CardTitle>{t('agents.flow.title')}</CardTitle><span className="text-xs text-fg-subtle tabular-nums">{t('agents.flow.steps', { done, total: steps.length })}</span></CardHeader>
      <Progress value={(done / steps.length) * 100} aria-label={t('agents.flow.progress')} />
      <ol aria-label={t('agents.flow.stepsAria')} className="flex flex-wrap items-center gap-1.5">
        {steps.map((st, i) => (
          <li key={st.id} className="flex items-center gap-1.5">
            <span className={cn('flex flex-col rounded-md px-2 py-1 bg-field', FLOW_TONE[st.state])}>
              <span className="flex items-center gap-1.5 text-xs font-medium">
                {st.state === 'gate' ? <Lock className="size-3 text-warning" /> : st.state === 'done' ? <Check className="size-3 text-fg-subtle" /> : st.state === 'running' ? <StatusDot state="running" className="motion-safe:animate-pulse" /> : <Minus className="size-3" />}
                {st.label}
              </span>
              <span className="text-xs text-fg-subtle">{st.detail}</span>
            </span>
            {i < steps.length - 1 && <ChevronRight aria-hidden className="size-3 shrink-0 text-fg-subtle" />}
          </li>
        ))}
      </ol>
      {!open && (
        <div className="flex flex-wrap items-center gap-2 text-xs text-fg-muted">
          <span className="flex-1">{t('agents.flow.gateNote')}</span>
          <Button size="sm" variant="secondary" onClick={() => setOpen(true)}>{t('agents.flow.open')}</Button>
        </div>
      )}
    </Card>
  );
}

const AWAY_LABEL_KEY = { done: 'agents.away.finished', outputs: 'agents.away.outputs', needs: 'agents.away.needs' } as const;

/** "While you were away": the first thing the hub shows after you have been gone a while. */
function AwaySummary({
  onNeedsYou, onDismiss, live, summary,
}: {
  onNeedsYou: () => void;
  onDismiss: () => void;
  live?: boolean;
  summary?: AgentsSummary | null;
}) {
  const t = useT();
  const since = live && summary ? formatFeedWhen(summary.since) : AWAY.since;
  const stats = live && summary
    ? [
        { id: 'done', label: t('agents.away.finished'), value: summary.away.finished },
        { id: 'outputs', label: t('agents.away.outputs'), value: summary.away.outputs },
        { id: 'needs', label: t('agents.away.needs'), value: summary.away.needs },
      ]
    : AWAY.stats.map((st) => ({ ...st, label: t(AWAY_LABEL_KEY[st.id as keyof typeof AWAY_LABEL_KEY]) }));
  const lines = live && summary ? summary.away.lines : AWAY.lines;

  return (
    <section aria-label={t('agents.away.title')} className="flex animate-message-in flex-col gap-3 rounded-lg p-4 bg-brand/10">
      <header className="flex items-center gap-2">
        <Coffee className="size-4 shrink-0 text-brand" strokeWidth={1.75} />
        <h2 className="flex-1 text-sm font-medium">
          {t('agents.away.title')} <span className="whitespace-nowrap font-normal text-fg-subtle">· {t('agents.away.since', { since })}</span>
          {!live && <> <Badge variant="outline">{t('agents.sample.badge')}</Badge></>}
        </h2>
        <Button size="sm" variant="ghost" onClick={onDismiss}>{t('agents.away.caught')}</Button>
      </header>
      <dl className="grid grid-cols-3 gap-2">
        {stats.map((st) => (
          <div key={st.id} className="rounded-md bg-bg px-3 py-2">
            <dt className="break-words text-xs text-fg-subtle">{st.label}</dt>
            <dd className={cn('font-display text-xl tabular-nums', st.id === 'needs' && 'text-warning')}>{st.value}</dd>
          </div>
        ))}
      </dl>
      {lines.length > 0 && (
        <ul className="flex list-disc flex-col gap-1 pl-5 text-sm text-fg-muted">
          {lines.map((l) => <li key={l}>{l}</li>)}
        </ul>
      )}
      <Button size="sm" variant="outline" className="self-start" onClick={onNeedsYou}>{t('agents.away.show')}</Button>
    </section>
  );
}

const MODE_ICON: Record<AgentMode, LucideIcon> = { briefing: LayoutList, stream: Waves, console: Columns3 };
const MODE_KEY = {
  briefing: { label: 'agents.mode.briefing', hint: 'agents.mode.briefingHint' },
  stream: { label: 'agents.mode.stream', hint: 'agents.mode.streamHint' },
  console: { label: 'agents.mode.console', hint: 'agents.mode.consoleHint' },
} as const satisfies Record<AgentMode, { label: string; hint: string }>;

/** Agent Workspace Mode switcher in the Agents header (same setting as Settings → Layout). */
function AgentModeMenu() {
  const t = useT();
  const { layout, setLayout } = useShell();
  const Icon = MODE_ICON[layout.agentMode];
  const current = AGENT_MODES.find((m) => m.id === layout.agentMode)!;
  return (
    <DropdownMenu>
      <DropdownMenuTrigger asChild>
        <Button variant="ghost" size="sm" aria-label={t('agents.mode.aria', { mode: t(MODE_KEY[current.id].label) })}><Icon /> <span className="hidden sm:inline">{t(MODE_KEY[current.id].label)}</span></Button>
      </DropdownMenuTrigger>
      <DropdownMenuContent align="end" className="w-72 max-w-menu">
        {AGENT_MODES.map((m) => {
          const MIcon = MODE_ICON[m.id];
          return (
            <DropdownMenuItem key={m.id} onSelect={() => setLayout({ ...layout, agentMode: m.id })} className="items-start py-1.5">
              <MIcon className="mt-0.5" />
              <span className="flex-1">
                <span className="block text-sm">{t(MODE_KEY[m.id].label)}</span>
                <span className="block text-xs text-fg-subtle">{t(MODE_KEY[m.id].hint)}</span>
              </span>
              {layout.agentMode === m.id && <Check className="text-brand" />}
            </DropdownMenuItem>
          );
        })}
      </DropdownMenuContent>
    </DropdownMenu>
  );
}

/** Minimal Stream: quiet background status dots (one per live task); open them for detail. */
function BackgroundDots({ onTask, tasks }: { onTask: (id: string) => void; tasks?: AgentTask[] }) {
  const t = useT();
  const source = tasks ?? TASKS;
  const live = source.filter((x) => !x.archived && (x.state === 'running' || x.state === 'needs-input' || x.state === 'queued'));
  return (
    <Popover>
      <PopoverTrigger asChild>
        <button type="button" aria-label={t.plural('agents.bg.aria', live.length)} className="inline-flex h-7 items-center gap-1 rounded-full px-2 hover:bg-hover">
          {live.map((x) => (
            <span key={x.id} className={cn(x.state === 'running' && 'motion-safe:animate-pulse')}><TaskDot state={x.state} /></span>
          ))}
        </button>
      </PopoverTrigger>
      <PopoverContent align="end" className="w-80">
        <p className="pb-1 text-xs text-fg-subtle">{t('agents.bg.title')}</p>
        {live.map((x) => (
          <button key={x.id} type="button" onClick={() => onTask(x.id)} className="flex w-full items-center gap-2 rounded-md px-2 py-1.5 text-left hover:bg-hover">
            <TaskDot state={x.state} />
            <span className="min-w-0 flex-1 truncate text-sm">{x.title}</span>
            <span className="shrink-0 font-mono text-xs text-fg-subtle tabular-nums">{x.elapsed}</span>
          </button>
        ))}
      </PopoverContent>
    </Popover>
  );
}

/** One feed item as a quiet stream message (no card chrome); approvals keep their inline card. */
function StreamItem({
  item, onTask, onBrowser, live, onDecideApproval,
}: {
  item: LiveFeedItem;
  onTask: (id: string) => void;
  onBrowser: () => void;
  live?: boolean;
  onDecideApproval?: (approvalId: string, choice: 'approve' | 'reject') => Promise<ApprovalState>;
}) {
  if (item.kind === 'approval') return <ApprovalCard item={item} onBrowser={onBrowser} live={live} onDecide={onDecideApproval} />;
  return (
    <article className="flex animate-message-in flex-col gap-1.5">
      <header className="flex items-center gap-2 text-xs text-fg-subtle">
        <span className="font-medium text-fg-muted">{item.title}</span>
        <ChannelTag channel={item.channel} />
        <span className="ml-auto font-mono tabular-nums">{item.when}</span>
      </header>
      {item.kind === 'briefing' ? (
        <ul className="flex list-disc flex-col gap-0.5 pl-5 text-sm text-fg">{item.points.map((p) => <li key={p}>{p}</li>)}</ul>
      ) : (
        <p className="text-sm text-fg">{item.body}</p>
      )}
      {item.links.length > 0 && <div className="flex flex-wrap gap-1.5">{item.links.map((l) => <TaskChip key={l.id + item.id} link={l} onOpen={onTask} />)}</div>}
    </article>
  );
}

function StreamView({
  onTask, onBrowser, live, feedItems, onDecideApproval,
}: {
  onTask: (id: string) => void;
  onBrowser: () => void;
  live?: boolean;
  feedItems?: LiveFeedItem[];
  onDecideApproval?: (approvalId: string, choice: 'approve' | 'reject') => Promise<ApprovalState>;
}) {
  const t = useT();
  const [pending, setPending] = useState<string | null>(null);
  const [harness, setHarness] = useState({ id: '', label: '' });
  const pickHarness = useCallback((id: string, label: string) => setHarness({ id, label }), []);
  const [run, setRun] = useState<{ harness: string; label: string; task: string } | null>(null);
  const items: LiveFeedItem[] = live ? (feedItems ?? []).filter((f) => !f.dismissedAt) : FEED;
  return (
    <div className="flex flex-col gap-6">
      <div role="feed" aria-label={t('agents.stream.aria')} className="flex flex-col gap-6">
        {items.map((f) => <StreamItem key={f.id} item={f} onTask={onTask} onBrowser={onBrowser} live={live} onDecideApproval={onDecideApproval} />)}
      </div>
      {run && <RunView {...run} />}
      <Composer
        placeholder={t('agents.stream.placeholder')}
        showModel={false}
        inline={pending !== null && !run ? (
          <HarnessChooser task={pending} value={harness.id} onChange={pickHarness} onCancel={() => setPending(null)} onStart={() => { setRun({ harness: harness.id, label: harness.label, task: pending }); setPending(null); }} />
        ) : undefined}
        onSend={(text) => (run ? undefined : setPending(text))}
      />
    </div>
  );
}

const FILE_ICON: Record<WorkspaceFile['kind'], LucideIcon> = { md: FileText, sh: Terminal, json: Braces, log: ScrollText };

function Pane({ title, aside, className, children }: { title: string; aside?: ReactNode; className?: string; children: ReactNode }) {
  return (
    <section aria-label={title} className={cn('flex min-h-0 min-w-0 flex-col', className)}>
      <header className="flex h-10 shrink-0 items-center gap-2 border-b border-border px-3 text-xs font-medium text-fg-muted">
        <span className="flex-1">{title}</span>{aside}
      </header>
      <div className="min-h-0 flex-1 overflow-y-auto p-2">{children}</div>
    </section>
  );
}

/** Sample session that owns RUN_TREE, TOOL_LOG and the flow gate. */
const SAMPLE_RUN_TASK = 't2';

/** Operator Console: sessions · live subagent run tree · workspace files with previews. */
export function ConsoleView({ focus, tasks }: { focus: string | null; tasks?: AgentTask[] }) {
  const t = useT();
  const taskList = tasks ?? TASKS;
  const isMobile = useIsMobile();
  // Live mode opens on the first live run (or nothing yet); only sample mode opens on the sample session.
  const [session, setSession] = useState(focus ?? (tasks ? taskList.find((x) => !x.archived)?.id ?? '' : SAMPLE_RUN_TASK));
  const [node, setNode] = useState(RUN_TREE.id);
  const [file, setFile] = useState(WORKSPACE[0].path);
  const [pane, setPane] = useState<'sessions' | 'run' | 'files'>('run');
  useEffect(() => { if (focus) setSession(focus); }, [focus]);
  const current = WORKSPACE.find((f) => f.path === file) ?? WORKSPACE[0];
  // Live runs can arrive after mount: fall back to the first live run instead of selecting nothing.
  // In live mode an archived match counts as missing (it has no Sessions row to highlight).
  const sess = taskList.find((t) => t.id === session && !(tasks && t.archived)) ?? (tasks ? taskList.find((t) => !t.archived) : undefined);
  // The sample run tree, tool log and gate belong to one sample session only; never show them for other or live sessions.
  const hasRunDetail = !tasks && sess?.id === SAMPLE_RUN_TASK;
  const show = (p: typeof pane) => !isMobile || pane === p;

  return (
    <div className="flex min-h-0 flex-1 flex-col">
      {isMobile && (
        <div className="border-b border-border p-2">
          <Segmented label={t('agents.console.paneAria')} options={[{ id: 'sessions', label: t('agents.console.sessions') }, { id: 'run', label: t('agents.console.run') }, { id: 'files', label: t('agents.console.files') }] as const} value={pane} onChange={setPane} />
        </div>
      )}
      <div className="flex min-h-0 flex-1">
        {show('sessions') && (
          <Pane title={t('agents.console.sessions')} aside={<span className="tabular-nums text-fg-subtle">{taskList.filter((t) => !t.archived).length}</span>} className={cn(isMobile ? 'flex-1' : 'w-64 shrink-0 border-r border-border')}>
            <ul className="flex flex-col gap-0.5">
              {taskList.filter((t) => !t.archived).map((t) => (
                <li key={t.id}>
                  <button type="button" aria-pressed={sess?.id === t.id} onClick={() => { setSession(t.id); if (isMobile) setPane('run'); }} className={cn('flex w-full items-center gap-2 rounded-md px-2 py-1.5 text-left hover:bg-hover', sess?.id === t.id && 'bg-selected')}>
                    <TaskDot state={t.state} />
                    <span className="min-w-0 flex-1">
                      <span className="block truncate text-sm">{t.title}</span>
                      <span className="block text-xs text-fg-subtle">#{t.channel}</span>
                    </span>
                    <span className="shrink-0 font-mono text-xs text-fg-subtle tabular-nums">{t.elapsed}</span>
                  </button>
                </li>
              ))}
            </ul>
          </Pane>
        )}
        {show('run') && (
          <Pane title={sess ? sess.title : t('agents.console.run')} aside={sess && <span className="flex items-center gap-1.5"><TaskDot state={sess.state} /> {taskLabel(sess.state)}</span>} className="flex-1">
            {hasRunDetail ? (
            <div className="flex flex-col gap-4 p-1">
              <TreeNode node={RUN_TREE} selected={node} onSelect={setNode} />
              <div className="flex flex-col gap-1">
                <h3 className="px-1 text-xs font-medium text-fg-muted">{t('agents.console.toolCallsHead')}</h3>
                <ol aria-label={t('agents.console.toolCalls')} className="flex flex-col rounded-md bg-bg font-mono text-xs">
                  {TOOL_LOG.map((l) => (
                    <li key={l.id} className="flex items-center gap-2 border-b border-border px-2 py-1.5 last:border-b-0">
                      <span className="shrink-0 text-fg-subtle tabular-nums">{l.at}</span>
                      <span className="shrink-0 text-fg">{l.tool}</span>
                      <span className="min-w-0 flex-1 truncate text-fg-muted">{l.arg}</span>
                      {l.ok ? <Check className="size-3 shrink-0 text-fg-subtle" /> : <StatusDot state="waiting" />}
                    </li>
                  ))}
                </ol>
              </div>
              <FlowGate />
            </div>
            ) : tasks && sess ? (
              // A live run: its own records, oldest first (slice 07). The sample tree above stays sample-only.
              <RunTimeline key={sess.id} runId={sess.id} state={sess.state} />
            ) : (
              <p data-testid="console-no-run-detail" className="px-2 py-6 text-sm text-fg-subtle">
                {sess ? t('agents.console.noRunDetail') : t('agents.console.pickSession')}
              </p>
            )}
          </Pane>
        )}
        {show('files') && (
          <Pane title={t('agents.console.workspace')} className={cn(isMobile ? 'flex-1' : 'w-80 shrink-0 border-l border-border')}>
            {tasks ? (
              // Live runs have no workspace file listing yet: never show the sample files (or their Download) for a real session.
              <p data-testid="console-no-files" className="px-2 py-6 text-sm text-fg-subtle">{t('agents.console.noFiles')}</p>
            ) : (<>
            <ul aria-label={t('agents.console.workspaceFiles')} className="flex flex-col gap-0.5 pb-2">
              {WORKSPACE.map((f) => {
                const Icon = FILE_ICON[f.kind];
                const [dir, name] = [f.path.slice(0, f.path.lastIndexOf('/')), f.path.slice(f.path.lastIndexOf('/') + 1)];
                return (
                  <li key={f.path}>
                    <button type="button" aria-pressed={file === f.path} onClick={() => setFile(f.path)} className={cn('flex w-full items-center gap-2 rounded-md px-2 py-1.5 text-left hover:bg-hover', file === f.path && 'bg-selected')}>
                      <Icon className="size-4 shrink-0 text-fg-muted" strokeWidth={1.75} />
                      <span className="min-w-0 flex-1">
                        <span className="block truncate text-sm">{name}</span>
                        <span className="block truncate font-mono text-xs text-fg-subtle">{dir}</span>
                      </span>
                      <span className="shrink-0 text-xs text-fg-subtle tabular-nums">{f.size}</span>
                    </button>
                  </li>
                );
              })}
            </ul>
            <div className="flex flex-col gap-2 border-t border-border pt-2">
              <span className="truncate px-1 font-mono text-xs text-fg-subtle">{current.path}</span>
              <pre aria-label={t('agents.console.filePreview')} className="overflow-x-auto rounded-md bg-bg p-3 font-mono text-xs whitespace-pre-wrap text-fg-muted">{current.preview}</pre>
              <Button size="sm" variant="outline" onClick={() => downloadText(current.path.split('/').pop()!, current.preview)}><Download /> {t('agents.download')}</Button>
            </div>
            </>)}
          </Pane>
        )}
      </div>
    </div>
  );
}

const SUB_PAGE_KEY = { feed: 'agents.tab.feed', tasks: 'agents.tab.tasks', outputs: 'agents.tab.outputs', access: 'agents.access.page' } as const satisfies Record<AgentTab, string>;

export function AgentsSurface() {
  const t = useT();
  const sub = useSubroute();
  const unfinished = useShowUnfinished();
  const { setInspectorOpen, layout } = useShell();
  // Normal view: one layout (the Briefing Hub), no run-tree or remote-browser inspector, no sample panels.
  const mode = unfinished ? layout.agentMode : 'briefing';
  const [inspectorTab, setInspectorTab] = useState<InspectorTab>('run');
  const [output, setOutput] = useState<AgentOutput | null>(null);
  const [customChannels, setCustomChannels] = useState<string[]>([]);
  const [focusTask, setFocusTask] = useState<string | null>(null);
  // #/agents/tasks/<run> (the rail's Recent list) opens that run.
  const hashParts = useHashParts();
  useEffect(() => { if (hashParts[0] === 'tasks' && hashParts[1]) setFocusTask(hashParts[1]); }, [hashParts]);
  // Picking the same Recent row again (the address does not change) still focuses it.
  useEffect(() => {
    const on = (e: Event) => { const id = (e as CustomEvent).detail; if (typeof id === 'string' && id) setFocusTask(id); };
    window.addEventListener(FOCUS_RUN_EVENT, on);
    return () => window.removeEventListener(FOCUS_RUN_EVENT, on);
  }, []);

  const backend = useAgentsBackend();
  const live = backend.available;
  // Tabs that have something real: the feed needs the backend, Outputs has no backend at all (sample only).
  const tabs: readonly AgentTab[] = unfinished ? AGENT_TABS : live ? ['feed', 'tasks', 'outputs', 'access'] : ['tasks', 'access'];
  const tab: AgentTab = (tabs as readonly string[]).includes(sub) ? (sub as AgentTab) : tabs[0];
  const liveFeedItems = useMemo(() => backend.feed.map(apiFeedToUiFeed), [backend.feed]);
  const liveRuns = useMemo(() => backend.runs.map((r) => ({ ...apiRunToUiTask(r), reason: backend.queuedReasons[r.id] ?? r.reason })), [backend.runs, backend.queuedReasons]);

  const channels = useMemo(() => {
    if (!live) return Array.from(new Set([...CHANNELS, ...customChannels]));
    const fromData = [
      ...backend.feed.map((f) => f.channel),
      ...backend.runs.map((r) => r.channel),
      ...customChannels,
    ].filter(Boolean);
    return Array.from(new Set(fromData));
  }, [live, backend.feed, backend.runs, customChannels]);

  const openInspector = (t: InspectorTab) => { setInspectorTab(t); setInspectorOpen(true); };
  // When the agents backend is off, the header counts the real code tasks only and the rest of the page is sample data.
  const liveCode = useActiveTasks();
  const needsYou = live && backend.summary ? backend.summary.needsYou : liveCode.needsYou;
  const running = live && backend.summary ? backend.summary.running : liveCode.tasks.filter((t) => t.status === 'running').length;
  // The address names the run (#/agents/tasks/<run>), so a reload or a shared link opens the same run.
  const onTask = (id: string) => { setFocusTask(id); goPath('agents', 'tasks', id); };
  const inspector = <Inspector tab={inspectorTab} onTab={setInspectorTab} output={output} runs={liveRuns} onSelectRun={onTask} />;

  // A failed first read is not "no agent runner": show the real error in place of the sample claim.
  const previewBanner = live || !unfinished
    ? undefined
    : backend.error ? <span role="alert" className="text-danger">{backend.error}</span> : t('agents.sample.banner');

  const header = (
    <header className="flex items-center gap-3">
      <NoeviaMark className="size-7 text-fg" />
      <div className="min-w-0 flex-1">
        <h1 className="font-display text-display leading-none">{t('agents.title')}</h1>
        <p className="mt-1 flex items-center gap-1.5 text-xs text-fg-subtle">
          {live && backend.summary ? (
            <>
              <StatusDot state={backend.summary.agent.status} />
              {backend.summary.agent.name} · {t.plural('agents.head.runs', running)} · {t.plural('agents.head.needs', needsYou)}
              {backend.summary.agent.last !== null && <> · {t(/^\d/.test(shortAge(backend.summary.agent.last)) ? 'agents.head.lastRunAgo' : 'agents.head.lastRun', { age: shortAge(backend.summary.agent.last) })}</>}
              {backend.settings?.paused && <> · <span className="text-warning">{t('agents.head.paused')}</span></>}
            </>
          ) : (
            <>
              <StatusDot state={running > 0 ? 'running' : 'idle'} /> {liveCode.restricted ? t('agents.head.codeAdmins') : t.plural('agents.head.code', running, { needs: t.plural('agents.head.needs', needsYou) })}
            </>
          )}
        </p>
      </div>
    </header>
  );

  const tabBody = (which: AgentTab) => (
    <>
      {backend.error && (live || !unfinished) && <p role="alert" className="mb-2 text-sm text-danger">{backend.error}</p>}
      {which === 'feed' && (
        <FeedTab
          channels={channels}
          onAddChannel={unfinished ? (c) => setCustomChannels((cs) => (cs.includes(c) ? cs : [...cs, c])) : undefined}
          onTask={onTask}
          onBrowser={unfinished ? () => openInspector('desktop') : undefined}
          lean={!unfinished}
          live={live}
          feedItems={liveFeedItems}
          summary={backend.summary}
          onDecideApproval={backend.decideApproval}
          backend={backend}
        />
      )}
      {which === 'tasks' && (
        <TasksTab
          channels={channels}
          focus={focusTask}
          onOpenRun={unfinished ? () => openInspector('run') : undefined}
          lean={!unfinished}
          live={live}
          liveRuns={liveRuns}
          onCancelRun={backend.cancelRun}
          onArchiveRun={backend.archiveRun}
          backend={backend}
          onFocusRun={onTask}
        />
      )}
      {which === 'outputs' && <OutputsTab live={live} selected={output?.id ?? null} onOpen={(o) => { setOutput(o); openInspector('output'); }} />}
      {which === 'access' && <AccessTab lean={!unfinished} />}
    </>
  );

  // Minimal Stream and Operator Console: Tasks, Outputs and Access stay one click away in the
  // header menu, and open as a page with a way back; Daily brief (agents/feed) lands on the stream.
  const pageLinks = (
    <DropdownMenu>
      <DropdownMenuTrigger asChild>
        <Button variant="ghost" size="icon-sm" aria-label={t('agents.pages.aria')}><MoreHorizontal /></Button>
      </DropdownMenuTrigger>
      <DropdownMenuContent align="end">
        <DropdownMenuItem onSelect={() => go('agents', 'tasks')}><LayoutList /> {t('agents.tab.tasks')}</DropdownMenuItem>
        <DropdownMenuItem onSelect={() => go('agents', 'outputs')}><FileText /> {t('agents.tab.outputs')}</DropdownMenuItem>
        <DropdownMenuItem onSelect={() => go('agents', 'access')}><KeyRound /> {t('agents.access.page')}</DropdownMenuItem>
      </DropdownMenuContent>
    </DropdownMenu>
  );
  const subPage = mode !== 'briefing' && tab !== 'feed' && (
    <Column width="composer" className="flex flex-col gap-4 py-6">
      <Button variant="ghost" size="sm" className="self-start" onClick={() => go('agents', 'feed')}>
        <ArrowLeft /> {mode === 'stream' ? t('agents.pages.backStream') : t('agents.pages.backConsole')}
      </Button>
      <h2 className="font-display text-xl capitalize">{t(SUB_PAGE_KEY[tab])}</h2>
      {tabBody(tab)}
    </Column>
  );

  if (mode === 'stream') {
    return (
      <SurfaceLayout title={t('agents.title')} preview={previewBanner} actions={<><BackgroundDots onTask={onTask} tasks={live ? liveRuns : undefined} />{pageLinks}<AgentModeMenu /></>} inspectorTitle={t('agents.console.run')} inspector={inspector}>
        {subPage || (
          <Column width="prose" className="flex flex-col gap-6 py-8">
            <StreamView onTask={onTask} onBrowser={() => openInspector('desktop')} live={live} feedItems={liveFeedItems} onDecideApproval={backend.decideApproval} />
          </Column>
        )}
      </SurfaceLayout>
    );
  }

  if (mode === 'console') {
    return (
      <SurfaceLayout title={t('agents.console.title')} preview={previewBanner} actions={<>{pageLinks}<AgentModeMenu /></>} bare={!subPage} inspectorTitle={t('agents.console.run')} inspector={subPage ? inspector : undefined}>
        {subPage || <ConsoleView focus={focusTask} tasks={live ? liveRuns : undefined} />}
      </SurfaceLayout>
    );
  }

  if (!unfinished && sub === '') {
    return (
      <SurfaceLayout title={t('agents.title')} preview={previewBanner} inspectorTitle={t('agents.console.run')} inspector={inspector}>
        <AgentHome
          live={live}
          backend={backend}
          feedItems={liveFeedItems}
          runs={liveRuns}
          summary={backend.summary}
          onTask={onTask}
          renderDiff={(diff) => <DiffBlock diff={diff} />}
          renderCodeApproval={(task, onDone) => <CodeApprovalCard task={task} onDone={onDone} />}
        />
        {live && <div className="mx-auto w-full max-w-3xl px-4 pb-6"><BriefingScheduleCard /></div>}
      </SurfaceLayout>
    );
  }

  return (
    <SurfaceLayout title={t('agents.title')} preview={previewBanner} actions={unfinished ? <AgentModeMenu /> : undefined} inspectorTitle={t('agents.console.run')} inspector={inspector}>
      <Column width="composer" className="flex flex-col gap-6 py-8">
        {!unfinished && (
          <Button variant="ghost" size="sm" className="self-start" onClick={() => go('agents')}>
            <ArrowLeft /> {t('agents.home.backHome')}
          </Button>
        )}
        {header}
        <Tabs value={tab} onValueChange={(v) => go('agents', v)}>
          <TabsList className="max-w-full overflow-x-auto">
            {tabs.includes('feed') && <TabsTrigger value="feed">{t('agents.tab.feed')}</TabsTrigger>}
            <TabsTrigger value="tasks">{t('agents.tab.tasks')}</TabsTrigger>
            {tabs.includes('outputs') && <TabsTrigger value="outputs">{t('agents.tab.outputs')}</TabsTrigger>}
            <TabsTrigger value="access">{t('agents.tab.access')}</TabsTrigger>
          </TabsList>
          {tabs.includes('feed') && <TabsContent value="feed">{tabBody('feed')}</TabsContent>}
          <TabsContent value="tasks">{tabBody('tasks')}</TabsContent>
          {live && <BriefingScheduleCard />}
          {tabs.includes('outputs') && <TabsContent value="outputs">{tabBody('outputs')}</TabsContent>}
          <TabsContent value="access">{tabBody('access')}</TabsContent>
        </Tabs>
      </Column>
    </SurfaceLayout>
  );
}
