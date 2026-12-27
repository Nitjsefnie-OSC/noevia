// Pure grouping, status-ring classification and filtering for the collapsible right Tasks panel.
// No DOM or i18n imports so unit tests can load it directly.
import { searchText } from '../../shared/sidebar-search';
import type { ActiveTask } from '../../shared/code/active-tasks';
import { plainLines } from '../lib/plain-lines';
import { actionName, engineWords, waitsForEngine } from '../lib/task-model';
import type { AgentTask, TaskState } from '../data/agents-types';
import type { AgentHomeFeedItem } from './AgentHome';

export type TaskRingKind = 'needs-input' | 'running' | 'ready-for-review' | 'failed' | 'resolved';
export type TasksPanelTab = 'all' | 'suggested' | 'scheduled';
export type TasksPanelFilter = 'all' | 'needs-input' | 'running' | 'ready-for-review';

export interface TasksPanelExcerpt {
  kind: 'briefing' | 'update' | 'alert';
  title: string;
  lines: string[];
}

export interface TasksPanelItem {
  id: string;
  runId: string;
  source: 'run' | 'code';
  title: string;
  ring: TaskRingKind;
  state: TaskState;
  channel: string;
  age: string;
  updatedAt?: number;
  archived: boolean;
  reason?: AgentTask['reason'];
  /** Present when this row backs an active code task (/api/code/active). */
  codeTask?: { id: string; projectId: string };
  /** Short detail for an open approval waiting on user input, or active code stage. */
  approvalDetail?: string;
  /** Result lines for a finished run ready for review (inspectable inline preview). */
  excerpt?: TasksPanelExcerpt;
}

export interface TasksPanelGroups {
  important: TasksPanelItem[];
  resolved: TasksPanelItem[];
  archived: TasksPanelItem[];
  totalCounts: {
    important: number;
    resolved: number;
    archived: number;
  };
}

const RING_PRIORITY: Record<TaskRingKind, number> = {
  'needs-input': 0,
  running: 1,
  failed: 2,
  'ready-for-review': 3,
  resolved: 4,
};

function buildExcerpt(item: AgentHomeFeedItem | undefined): TasksPanelExcerpt | undefined {
  if (!item || item.kind === 'approval') return undefined;
  if (item.kind === 'briefing') {
    const lines = (item.points ?? []).map((p) => plainLines(p).join(' ')).filter(Boolean).slice(0, 3);
    if (lines.length === 0) return undefined;
    return { kind: 'briefing', title: item.title, lines };
  }
  const lines = plainLines(item.body ?? '').slice(0, 3);
  if (lines.length === 0) return undefined;
  return { kind: item.kind, title: item.title, lines };
}

/** Everything a result says, one line each: the row shows only its first lines, the search reads all of them. */
const resultLines = (item: AgentHomeFeedItem): string[] => [item.title, ...(item.points ?? []), ...(item.body ?? '').split(/\r?\n/)].map((l) => l.trim()).filter(Boolean);

function matchesQuery(item: TasksPanelItem, needle: string, result: readonly string[]): boolean {
  if (!needle) return true;
  return [item.title, item.channel, item.approvalDetail ?? '', ...result].some((s) => searchText(s).includes(needle));
}

/** About how much of a line the row has room for on a phone. */
const LINE_SHOWN = 40;
/** A result found by a word its row does not show gets one more line: the words around the match. */
function withMatch(item: TasksPanelItem, needle: string, result: readonly string[]): TasksPanelItem {
  if (!needle || !item.excerpt) return item;
  const shown = [item.title, item.channel, ...item.excerpt.lines.map((l) => l.slice(0, LINE_SHOWN))];
  if (shown.some((s) => searchText(s).includes(needle))) return item;
  const line = result.map((l) => l.normalize('NFC')).find((l) => searchText(l).includes(needle));
  if (!line) return item;
  const from = Math.max(0, searchText(line).indexOf(needle) - 12);
  return { ...item, excerpt: { ...item.excerpt, lines: [...item.excerpt.lines, from > 0 ? `…${line.slice(from)}` : line] } };
}

function matchesFilter(item: TasksPanelItem, filter: TasksPanelFilter): boolean {
  if (filter === 'all') return true;
  return item.ring === filter;
}

/**
 * Classifies all live agent runs, open approvals, and active code tasks (/api/code/active)
 * into the Tasks panel sections so the panel always agrees with AgentHome's Needs you and Running lists:
 * - Important: needs-input (open approvals / waiting runs / waiting_approval code tasks),
 *   running/queued (agent runs + active code tasks), failed/interrupted, and done runs with
 *   a non-dismissed result (ready-for-review).
 * - Resolved: other non-archived finished runs (done without unread result, cancelled).
 * - Archived: archived runs.
 */
export function buildTasksPanelGroups(
  runs: readonly AgentTask[],
  feedItems: readonly AgentHomeFeedItem[],
  opts: { query?: string; filter?: TasksPanelFilter; codeTasks?: readonly ActiveTask[] } = {},
): TasksPanelGroups {
  const activeFeed = feedItems.filter((f) => !f.dismissedAt);

  const openApprovalByRun = new Map<string, AgentHomeFeedItem>();
  const resultByRun = new Map<string, AgentHomeFeedItem>();
  const linesByRun = new Map<string, string[]>();
  for (const item of activeFeed) {
    if (item.runId && item.kind !== 'approval') linesByRun.set(item.runId, [...(linesByRun.get(item.runId) ?? []), ...resultLines(item)]);
    if (item.kind === 'approval' && item.approval?.state === 'open') {
      if (item.runId && !openApprovalByRun.has(item.runId)) openApprovalByRun.set(item.runId, item);
    } else if (item.runId && !resultByRun.has(item.runId)) {
      resultByRun.set(item.runId, item);
    }
  }

  const allImportant: TasksPanelItem[] = [];
  const allResolved: TasksPanelItem[] = [];
  const allArchived: TasksPanelItem[] = [];
  const coveredApprovalIds = new Set<string>();

  for (const run of runs) {
    const openApproval = openApprovalByRun.get(run.id);
    if (openApproval) coveredApprovalIds.add(openApproval.id);
    const result = resultByRun.get(run.id);
    const excerpt = buildExcerpt(result);

    if (run.archived) {
      allArchived.push({
        id: run.id,
        runId: run.id,
        source: 'run',
        title: run.title,
        ring: 'resolved',
        state: run.state,
        channel: run.channel,
        age: run.elapsed,
        archived: true,
        reason: run.reason,
      });
      continue;
    }

    if (run.state === 'needs-input' || openApproval) {
      allImportant.push({
        id: run.id,
        runId: run.id,
        source: 'run',
        title: openApproval?.title || run.title,
        ring: 'needs-input',
        state: 'needs-input',
        channel: openApproval?.channel || run.channel,
        age: openApproval?.when || run.elapsed,
        archived: false,
        reason: run.reason,
        approvalDetail: openApproval?.detail || openApproval?.action,
      });
      continue;
    }

    if (run.state === 'running' || run.state === 'queued') {
      allImportant.push({
        id: run.id,
        runId: run.id,
        source: 'run',
        title: result?.title || run.title,
        ring: 'running',
        state: run.state,
        channel: result?.channel || run.channel,
        age: run.elapsed,
        archived: false,
        reason: run.reason,
        approvalDetail: excerpt?.lines[0],
      });
      continue;
    }

    if (run.state === 'failed' || run.state === 'interrupted') {
      allImportant.push({
        id: run.id,
        runId: run.id,
        source: 'run',
        title: run.title,
        ring: 'failed',
        state: run.state,
        channel: run.channel,
        age: run.elapsed,
        archived: false,
        reason: run.reason,
      });
      continue;
    }

    if (run.state === 'done' && excerpt) {
      allImportant.push({
        id: run.id,
        runId: run.id,
        source: 'run',
        title: run.title,
        ring: 'ready-for-review',
        state: run.state,
        channel: run.channel,
        age: result?.when || run.elapsed,
        archived: false,
        excerpt,
      });
      continue;
    }

    allResolved.push({
      id: run.id,
      runId: run.id,
      source: 'run',
      title: run.title,
      ring: 'resolved',
      state: run.state,
      channel: run.channel,
      age: run.elapsed,
      archived: false,
    });
  }

  // Standalone open approvals (not covered by a run in the current list) stay visible under Important.
  for (const item of activeFeed) {
    if (item.kind !== 'approval' || item.approval?.state !== 'open') continue;
    if (coveredApprovalIds.has(item.id)) continue;
    allImportant.push({
      id: item.id,
      runId: item.runId || item.id,
      source: 'run',
      title: item.title,
      ring: 'needs-input',
      state: 'needs-input',
      channel: item.channel,
      age: item.when,
      archived: false,
      approvalDetail: item.detail || item.action,
    });
  }

  // Active code tasks (/api/code/active) shown in AgentHome's Needs you and Running sections.
  for (const task of opts.codeTasks ?? []) {
    const waiting = task.status === 'waiting_approval';
    const detail = waiting
      ? (task.approvalAction ? actionName(task.approvalAction) : '')
      : waitsForEngine(task) ? engineWords() : '';
    allImportant.push({
      id: `code-${task.id}`,
      runId: task.id,
      source: 'code',
      title: task.title || '',
      ring: waiting ? 'needs-input' : 'running',
      state: waiting ? 'needs-input' : task.status === 'queued' ? 'queued' : 'running',
      channel: task.projectName || '',
      age: '',
      updatedAt: task.updatedAt,
      archived: false,
      codeTask: { id: task.id, projectId: task.projectId },
      approvalDetail: detail || undefined,
    });
  }

  allImportant.sort((a, b) => RING_PRIORITY[a.ring] - RING_PRIORITY[b.ring]);

  const needle = searchText((opts.query ?? '').trim());
  const filter = opts.filter ?? 'all';
  const lines = (i: TasksPanelItem): readonly string[] => (i.source === 'run' ? linesByRun.get(i.runId) : undefined) ?? [];
  const matches = (i: TasksPanelItem) => matchesQuery(i, needle, lines(i));

  return {
    important: allImportant.filter((i) => matchesFilter(i, filter) && matches(i)).map((i) => withMatch(i, needle, lines(i))),
    resolved: allResolved.filter((i) => filter === 'all' && matches(i)),
    archived: allArchived.filter((i) => filter === 'all' && matches(i)),
    totalCounts: {
      important: allImportant.length,
      resolved: allResolved.length,
      archived: allArchived.length,
    },
  };
}
