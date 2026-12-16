// Pure timeline & consistency helpers for the Agents Everything conversational feed.
// No DOM or i18n imports so unit tests can load it directly.
import type { ActiveTask } from '../../shared/code/active-tasks';
import type { FeedScheduleProposal, PersistedFeedMessage } from '../data/agents-feed-reply';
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
  | { kind: 'user'; id: string; createdAt: number; when: string; showTimestamp: boolean; prompt: string; runId?: string; targetChannel?: string }
  | { kind: 'agent-route'; id: string; createdAt: number; when: string; showTimestamp: boolean; runId: string; prompt: string; targetChannel?: string }
  | { kind: 'agent-steer'; id: string; createdAt: number; when: string; showTimestamp: boolean; runId?: string; body: string; steerable: boolean; targetChannel?: string }
  | { kind: 'agent-result'; id: string; createdAt: number; when: string; showTimestamp: boolean; runId: string; body: string; failed: boolean; targetChannel?: string }
  | { kind: 'schedule-proposal'; id: string; createdAt: number; when: string; showTimestamp: boolean; body: string; proposal: FeedScheduleProposal; targetChannel?: string };

/** Gap after which a centred timestamp divider is shown between entries (20 minutes). */
const TIMESTAMP_GAP_MS = 20 * 60 * 1000;

function isAgentReplyKind(kind: EverythingEntry['kind']): boolean {
  return kind === 'agent-route' || kind === 'agent-steer' || kind === 'agent-result' || kind === 'schedule-proposal';
}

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
  persistedMessages: readonly PersistedFeedMessage[] = [],
): EverythingEntry[] {
  const activeFeed = feedItems.filter((f) => !f.dismissedAt);

  type RawEntry =
    | { kind: 'feed'; id: string; createdAt: number; order: number; when: string; item: EverythingFeedItem }
    | { kind: 'user'; id: string; createdAt: number; order: number; when: string; prompt: string; runId?: string; targetChannel?: string }
    | { kind: 'agent-route'; id: string; createdAt: number; order: number; when: string; runId: string; prompt: string; targetChannel?: string }
    | { kind: 'agent-steer'; id: string; createdAt: number; order: number; when: string; runId?: string; body: string; steerable: boolean; targetChannel?: string }
    | { kind: 'agent-result'; id: string; createdAt: number; order: number; when: string; runId: string; body: string; failed: boolean; targetChannel?: string }
    | { kind: 'schedule-proposal'; id: string; createdAt: number; order: number; when: string; body: string; proposal: FeedScheduleProposal; targetChannel?: string };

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

  const persistedIds = new Set<string>();
  const persistedRunIds = new Set<string>();
  let orderCursor = activeFeed.length;
  for (const msg of persistedMessages) {
    if (!msg.id || persistedIds.has(msg.id)) continue;
    persistedIds.add(msg.id);
    if (msg.runId) persistedRunIds.add(msg.runId);
    const ts = Number.isFinite(msg.createdAt) && msg.createdAt > 0 ? msg.createdAt : orderCursor;
    const when = ts > 1_000_000_000_000 ? formatWhen(ts) : '';
    if (msg.role === 'user') {
      raw.push({
        kind: 'user',
        id: msg.id,
        createdAt: ts,
        order: orderCursor++,
        when,
        prompt: msg.body,
        runId: msg.runId,
        targetChannel: msg.targetChannel,
      });
    } else if (msg.action === 'schedule_proposal' && msg.proposal) {
      raw.push({
        kind: 'schedule-proposal',
        id: msg.id,
        createdAt: ts,
        order: orderCursor++,
        when,
        body: msg.body,
        proposal: msg.proposal,
        targetChannel: msg.targetChannel,
      });
    } else if (msg.action === 'steer' || msg.action === 'steer_unavailable') {
      raw.push({
        kind: 'agent-steer',
        id: msg.id,
        createdAt: ts,
        order: orderCursor++,
        when,
        runId: msg.runId,
        body: msg.body,
        steerable: msg.action === 'steer',
        targetChannel: msg.targetChannel,
      });
    } else if ((msg.action === 'task_done' || msg.action === 'task_failed') && msg.runId) {
      // The run's result card is written with the same time as this reply. While that card is on
      // screen it already says it all; without it (another channel, dismissed) the reply does.
      if (activeFeed.some((f) => f.runId === msg.runId && f.createdAt === msg.createdAt)) continue;
      raw.push({
        kind: 'agent-result',
        id: msg.id,
        createdAt: ts,
        order: orderCursor++,
        when,
        runId: msg.runId,
        body: msg.body,
        failed: msg.action === 'task_failed',
        targetChannel: msg.targetChannel,
      });
    } else if (msg.runId) {
      raw.push({
        kind: 'agent-route',
        id: msg.id,
        createdAt: ts,
        order: orderCursor++,
        when,
        runId: msg.runId,
        prompt: msg.body,
        targetChannel: msg.targetChannel,
      });
    }
  }

  for (const turn of sessionTurns) {
    if (turn.runId && persistedRunIds.has(turn.runId)) continue;
    const when = formatWhen(turn.createdAt);
    raw.push({
      kind: 'user',
      id: `user-${turn.id}`,
      createdAt: turn.createdAt,
      order: orderCursor++,
      when,
      prompt: turn.prompt,
      runId: turn.runId,
    });
    raw.push({
      kind: 'agent-route',
      id: `route-${turn.id}`,
      createdAt: turn.createdAt + 1,
      order: orderCursor++,
      when,
      runId: turn.runId,
      prompt: turn.prompt,
    });
  }

  raw.sort((a, b) => (a.createdAt !== b.createdAt ? a.createdAt - b.createdAt : a.order - b.order));

  const out: EverythingEntry[] = [];
  let lastTs = -Infinity;
  for (const entry of raw) {
    const replyKind = isAgentReplyKind(entry.kind);
    // Agent reply cards immediately follow their user message without a redundant timestamp divider.
    const showTimestamp = !replyKind && (
      out.length === 0
      || (entry.createdAt > 1_000_000_000_000 && lastTs > 1_000_000_000_000 && Math.abs(entry.createdAt - lastTs) >= TIMESTAMP_GAP_MS)
      || (entry.when !== '' && out.length > 0 && out[out.length - 1]!.when !== entry.when && entry.createdAt <= 1_000_000_000_000)
    );
    if (!replyKind) lastTs = entry.createdAt;
    if (entry.kind === 'feed') {
      out.push({ kind: 'feed', id: entry.id, createdAt: entry.createdAt, when: entry.when, showTimestamp, item: entry.item });
    } else if (entry.kind === 'user') {
      out.push({ kind: 'user', id: entry.id, createdAt: entry.createdAt, when: entry.when, showTimestamp, prompt: entry.prompt, runId: entry.runId, targetChannel: entry.targetChannel });
    } else if (entry.kind === 'agent-steer') {
      out.push({ kind: 'agent-steer', id: entry.id, createdAt: entry.createdAt, when: entry.when, showTimestamp: false, runId: entry.runId, body: entry.body, steerable: entry.steerable, targetChannel: entry.targetChannel });
    } else if (entry.kind === 'agent-result') {
      out.push({ kind: 'agent-result', id: entry.id, createdAt: entry.createdAt, when: entry.when, showTimestamp: false, runId: entry.runId, body: entry.body, failed: entry.failed, targetChannel: entry.targetChannel });
    } else if (entry.kind === 'schedule-proposal') {
      out.push({ kind: 'schedule-proposal', id: entry.id, createdAt: entry.createdAt, when: entry.when, showTimestamp: false, body: entry.body, proposal: entry.proposal, targetChannel: entry.targetChannel });
    } else {
      out.push({ kind: 'agent-route', id: entry.id, createdAt: entry.createdAt, when: entry.when, showTimestamp: false, runId: entry.runId, prompt: entry.prompt, targetChannel: entry.targetChannel });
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
