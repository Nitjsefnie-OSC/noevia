// Pure timeline & consistency helpers for the Agents Everything conversational feed.
// No DOM or i18n imports so unit tests can load it directly.
import type { ActiveTask } from '../../shared/code/active-tasks';
import type { AgentTask } from '../data/agents-types';
import type { AgentHomeFeedItem } from './AgentHome';
import { buildTasksPanelGroups } from './tasks-panel-model';

export interface EverythingFeedItem extends AgentHomeFeedItem {
  /** Epoch ms when the item was created (used for chronological ordering and timestamp grouping). */
  createdAt?: number;
}

export interface SessionTurn {
  id: string;
  prompt: string;
  createdAt: number;
  runId: string;
}

export type EverythingEntry =
  | { kind: 'feed'; id: string; createdAt: number; when: string; showTimestamp: boolean; item: EverythingFeedItem }
  | { kind: 'user'; id: string; createdAt: number; when: string; showTimestamp: boolean; prompt: string; runId: string }
  | { kind: 'agent-route'; id: string; createdAt: number; when: string; showTimestamp: boolean; runId: string; prompt: string };

/** Gap after which a centred timestamp divider is shown between entries (20 minutes). */
const TIMESTAMP_GAP_MS = 20 * 60 * 1000;

/**
 * Builds the chronological conversational feed (oldest -> newest so the latest check-in and
 * user replies sit right above the bottom bare composer).
 *
 * Notice: active Needs-you / Running task lists are NOT duplicated here; the right collapsible
 * TasksPanel is the single task list. Open approval items still appear inline in the feed so
 * the user can Approve or Deny directly in context.
 */
export function buildEverythingTimeline(
  feedItems: readonly EverythingFeedItem[],
  sessionTurns: readonly SessionTurn[] = [],
  formatWhen: (ms: number) => string = () => '',
): EverythingEntry[] {
  const activeFeed = feedItems.filter((f) => !f.dismissedAt);

  type RawEntry =
    | { kind: 'feed'; id: string; createdAt: number; order: number; when: string; item: EverythingFeedItem }
    | { kind: 'user'; id: string; createdAt: number; order: number; when: string; prompt: string; runId: string }
    | { kind: 'agent-route'; id: string; createdAt: number; order: number; when: string; runId: string; prompt: string };

  const raw: RawEntry[] = [];
  activeFeed.forEach((item, idx) => {
    raw.push({
      kind: 'feed',
      id: item.id,
      createdAt: typeof item.createdAt === 'number' && Number.isFinite(item.createdAt) ? item.createdAt : idx,
      order: idx,
      when: item.when,
      item,
    });
  });

  const baseOrder = activeFeed.length;
  sessionTurns.forEach((turn, idx) => {
    const when = formatWhen(turn.createdAt);
    raw.push({
      kind: 'user',
      id: `user-${turn.id}`,
      createdAt: turn.createdAt,
      order: baseOrder + idx * 2,
      when,
      prompt: turn.prompt,
      runId: turn.runId,
    });
    raw.push({
      kind: 'agent-route',
      id: `route-${turn.id}`,
      createdAt: turn.createdAt + 1,
      order: baseOrder + idx * 2 + 1,
      when,
      runId: turn.runId,
      prompt: turn.prompt,
    });
  });

  raw.sort((a, b) => (a.createdAt !== b.createdAt ? a.createdAt - b.createdAt : a.order - b.order));

  const out: EverythingEntry[] = [];
  let lastTs = -Infinity;
  for (const entry of raw) {
    // Agent routing confirmation immediately follows its user message without a redundant timestamp divider.
    const showTimestamp = entry.kind !== 'agent-route' && (
      out.length === 0
      || (entry.createdAt > 1_000_000_000_000 && lastTs > 1_000_000_000_000 && Math.abs(entry.createdAt - lastTs) >= TIMESTAMP_GAP_MS)
      || (entry.when !== '' && out.length > 0 && out[out.length - 1]!.when !== entry.when && entry.createdAt <= 1_000_000_000_000)
    );
    if (entry.kind !== 'agent-route') lastTs = entry.createdAt;
    if (entry.kind === 'feed') {
      out.push({ kind: 'feed', id: entry.id, createdAt: entry.createdAt, when: entry.when, showTimestamp, item: entry.item });
    } else if (entry.kind === 'user') {
      out.push({ kind: 'user', id: entry.id, createdAt: entry.createdAt, when: entry.when, showTimestamp, prompt: entry.prompt, runId: entry.runId });
    } else {
      out.push({ kind: 'agent-route', id: entry.id, createdAt: entry.createdAt, when: entry.when, showTimestamp: false, runId: entry.runId, prompt: entry.prompt });
    }
  }
  return out;
}

/**
 * Counts active items from the exact same TasksPanel source (runs + approvals + code tasks)
 * so the mobile Tasks trigger pill always agrees 1:1 with the right Tasks panel.
 */
export function countTasksPanelSummary(
  runs: readonly AgentTask[],
  feedItems: readonly AgentHomeFeedItem[],
  codeTasks: readonly ActiveTask[],
): { important: number; needsInput: number } {
  const groups = buildTasksPanelGroups(runs, feedItems, { codeTasks });
  return {
    important: groups.totalCounts.important,
    needsInput: groups.important.filter((i) => i.ring === 'needs-input').length,
  };
}
