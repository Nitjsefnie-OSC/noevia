import { apiFetch } from '../../shared/api';
import { AgentsApiError, startTaskRun } from './agents-api';
import { parseScheduleProposal, type ScheduleProposal } from './agents-schedules-api';

export type FeedReplyAction = 'task' | 'task_done' | 'task_failed' | 'steer' | 'steer_unavailable' | 'schedule_proposal' | '';
export type FeedProposalStatus = 'pending' | 'confirmed' | 'cancelled';

export interface FeedScheduleProposal extends ScheduleProposal {
  id?: string;
  status: FeedProposalStatus;
  scheduleId?: string;
  channel?: string;
  localConfirmation?: string;
}

export interface PersistedFeedMessage {
  id: string;
  channel: string;
  role: 'user' | 'agent';
  body: string;
  action: FeedReplyAction;
  runId?: string;
  targetChannel?: string;
  proposal?: FeedScheduleProposal | null;
  createdAt: number;
}

export interface SendFeedReplyInput {
  text: string;
  channel?: string | null;
  timezone?: string;
  approval?: 'ask' | 'auto';
  effort?: 'low' | 'medium' | 'high';
  harness?: string;
}

export interface FeedReplyResult {
  action: 'task' | 'steer' | 'steer_unavailable' | 'schedule_proposal';
  runId?: string;
  steerId?: string;
  steerable?: boolean;
  proposalId?: string;
  channel?: string | null;
  proposal?: FeedScheduleProposal | null;
  needsConfirmation?: boolean;
  userMessage?: PersistedFeedMessage | null;
  replyMessage?: PersistedFeedMessage | null;
}

function asAction(v: unknown): FeedReplyAction {
  return v === 'task' || v === 'task_done' || v === 'task_failed' || v === 'steer' || v === 'steer_unavailable' || v === 'schedule_proposal' ? v : '';
}

function asProposalStatus(v: unknown): FeedProposalStatus {
  return v === 'confirmed' || v === 'cancelled' ? v : 'pending';
}

function normalizeProposal(raw: unknown): FeedScheduleProposal | null {
  if (!raw || typeof raw !== 'object') return null;
  const parsed = parseScheduleProposal({ ok: true, parsed: raw });
  if (!parsed) return null;
  const o = raw as Record<string, unknown>;
  const localConfirmation = typeof o.localConfirmation === 'string' && o.localConfirmation.trim()
    ? o.localConfirmation.trim()
    : undefined;
  const confirmation = localConfirmation
    ?? (typeof o.confirmation === 'string' && o.confirmation.trim()
      ? o.confirmation.trim()
      : typeof o.confirm === 'string' && o.confirm.trim()
        ? o.confirm.trim()
        : parsed.confirm);
  return {
    ...parsed,
    confirm: confirmation,
    id: typeof o.id === 'string' && o.id ? o.id : undefined,
    status: asProposalStatus(o.status),
    scheduleId: typeof o.scheduleId === 'string' && o.scheduleId ? o.scheduleId : undefined,
    channel: typeof o.channel === 'string' && o.channel ? o.channel : undefined,
    localConfirmation,
  };
}

export function parseFeedMessage(raw: unknown): PersistedFeedMessage | null {
  if (!raw || typeof raw !== 'object') return null;
  const o = raw as Record<string, unknown>;
  const id = typeof o.id === 'string' && o.id ? o.id : '';
  const role = o.role === 'user' || o.role === 'agent' ? o.role : null;
  const body = typeof o.body === 'string' ? o.body : '';
  if (!id || !role) return null;
  const proposal = normalizeProposal(o.proposal);
  return {
    id,
    channel: typeof o.channel === 'string' ? o.channel : '',
    role,
    body,
    action: asAction(o.action),
    runId: typeof o.runId === 'string' && o.runId ? o.runId : undefined,
    targetChannel: typeof o.targetChannel === 'string' && o.targetChannel ? o.targetChannel : undefined,
    proposal,
    createdAt: typeof o.createdAt === 'number' && Number.isFinite(o.createdAt) ? o.createdAt : 0,
  };
}

export function parseFeedMessagesResponse(raw: unknown): PersistedFeedMessage[] {
  if (!raw || typeof raw !== 'object') return [];
  const list = (raw as { messages?: unknown }).messages;
  if (!Array.isArray(list)) return [];
  return list.flatMap((m) => {
    const parsed = parseFeedMessage(m);
    return parsed ? [parsed] : [];
  });
}

/**
 * Merges incoming feed messages with existing scope messages by `id` so a slower in-flight
 * GET snapshot never erases messages that were just sent, while authoritative server fields
 * (such as persisted proposal status) win for matching IDs.
 */
export function mergeFeedMessages(
  existing: readonly PersistedFeedMessage[],
  incoming: readonly PersistedFeedMessage[],
): PersistedFeedMessage[] {
  const byId = new Map<string, PersistedFeedMessage>();
  const order: string[] = [];
  for (const m of existing) {
    if (!m.id) continue;
    if (!byId.has(m.id)) order.push(m.id);
    byId.set(m.id, m);
  }
  for (const m of incoming) {
    if (!m.id) continue;
    const prev = byId.get(m.id);
    if (!prev) {
      order.push(m.id);
      byId.set(m.id, m);
      continue;
    }
    // Proposal status transitions (pending -> confirmed|cancelled) are monotonic:
    // a slower in-flight GET snapshot must never revert a decided proposal back to pending.
    if (prev.proposal && m.proposal && prev.proposal.status !== 'pending' && m.proposal.status === 'pending') {
      byId.set(m.id, {
        ...m,
        proposal: {
          ...m.proposal,
          status: prev.proposal.status,
          scheduleId: prev.proposal.scheduleId ?? m.proposal.scheduleId,
        },
      });
    } else {
      byId.set(m.id, m);
    }
  }
  const idx = new Map<string, number>();
  order.forEach((id, i) => idx.set(id, i));
  return Array.from(byId.values()).sort((a, b) => {
    if (a.createdAt !== b.createdAt) return a.createdAt - b.createdAt;
    return (idx.get(a.id) ?? 0) - (idx.get(b.id) ?? 0);
  });
}

export async function fetchFeedMessages(channel?: string | null, limit = 50): Promise<PersistedFeedMessage[]> {
  const qs = new URLSearchParams();
  if (channel && channel.trim()) qs.set('channel', channel.trim().toLowerCase());
  qs.set('limit', String(limit));
  const r = await apiFetch(`/api/agents/feed/messages?${qs.toString()}`);
  if (r.status === 404 || r.status === 403) return [];
  if (!r.ok) throw new AgentsApiError(`HTTP ${r.status}`, r.status);
  return parseFeedMessagesResponse(await r.json());
}

/**
 * Sends a plain-English reply in `Everything` or inside an isolated `#channel`.
 * Inspects 404 JSON bodies first so `channel_not_found` and access-denial errors always throw
 * rather than falling back to `startTaskRun`.
 */
export async function sendFeedReply(input: SendFeedReplyInput): Promise<FeedReplyResult> {
  const payload: Record<string, unknown> = {
    text: input.text,
    harness: input.harness ?? 'auto',
    effort: input.effort ?? 'medium',
    approval: input.approval ?? 'ask',
  };
  if (input.channel && input.channel.trim()) payload.channel = input.channel.trim().toLowerCase();
  if (input.timezone) {
    payload.timezone = input.timezone;
    payload.clientTimeZone = input.timezone;
  }
  payload.clientSentAt = Date.now();

  const r = await apiFetch('/api/agents/feed/reply', {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify(payload),
  });

  const data = (await r.json().catch(() => ({}))) as Record<string, unknown>;

  if (r.status === 404) {
    const code = typeof data.code === 'string' && data.code ? data.code : undefined;
    const errText = typeof data.error === 'string' ? data.error.trim() : '';
    // Fall back to legacy `startTaskRun` ONLY on bare empty `{}` 404s from unimplemented test harnesses.
    // Real server 404s (`channel_not_found`, `not_found`, revoked access) always carry `code` or `error` and throw directly.
    if (code || errText) {
      throw new AgentsApiError(errText || `HTTP 404`, 404, code);
    }
    const { runId } = await startTaskRun({
      prompt: input.text,
      harness: input.harness ?? 'auto',
      effort: input.effort ?? 'medium',
      approval: input.approval ?? 'ask',
      ...(input.channel && input.channel.trim() ? { channel: input.channel.trim().toLowerCase() } : {}),
    });
    return { action: 'task', runId, channel: input.channel ?? null };
  }

  if (!r.ok) {
    const msg = typeof data.error === 'string' && data.error ? data.error : `HTTP ${r.status}`;
    const code = typeof data.code === 'string' ? data.code : undefined;
    throw new AgentsApiError(msg, r.status, code);
  }

  if (
    data.action !== 'task'
    && data.action !== 'steer'
    && data.action !== 'steer_unavailable'
    && data.action !== 'schedule_proposal'
  ) {
    // Legacy prefix stubs (e.g. matching `/api/agents/feed*`) return `{ items: [] }` with no `action`; fall back to startTaskRun.
    const { runId } = await startTaskRun({
      prompt: input.text,
      harness: input.harness ?? 'auto',
      effort: input.effort ?? 'medium',
      approval: input.approval ?? 'ask',
      ...(input.channel && input.channel.trim() ? { channel: input.channel.trim().toLowerCase() } : {}),
    });
    return { action: 'task', runId, channel: input.channel ?? null };
  }

  const action = data.action;
  const proposal = normalizeProposal(data.proposal);
  return {
    action,
    runId: typeof data.runId === 'string' && data.runId ? data.runId : undefined,
    steerId: typeof data.steerId === 'string' && data.steerId ? data.steerId : undefined,
    steerable: typeof data.steerable === 'boolean' ? data.steerable : undefined,
    proposalId: typeof data.proposalId === 'string' && data.proposalId ? data.proposalId : proposal?.id,
    channel: typeof data.channel === 'string' && data.channel ? data.channel : null,
    proposal,
    needsConfirmation: data.needsConfirmation === true,
    userMessage: parseFeedMessage(data.userMessage),
    replyMessage: parseFeedMessage(data.replyMessage),
  };
}

export async function confirmFeedProposal(
  proposalId: string,
): Promise<{ status: 'confirmed'; scheduleId?: string }> {
  const r = await apiFetch(`/api/agents/feed/proposals/${encodeURIComponent(proposalId)}/confirm`, {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: '{}',
  });
  const data = (await r.json().catch(() => ({}))) as Record<string, unknown>;
  if (!r.ok) {
    const msg = typeof data.error === 'string' && data.error ? data.error : `HTTP ${r.status}`;
    const code = typeof data.code === 'string' ? data.code : undefined;
    throw new AgentsApiError(msg, r.status, code);
  }
  const sched = data.schedule && typeof data.schedule === 'object' ? (data.schedule as Record<string, unknown>) : null;
  return {
    status: 'confirmed',
    scheduleId: typeof sched?.id === 'string' ? sched.id : undefined,
  };
}

export async function cancelFeedProposal(proposalId: string): Promise<{ status: 'cancelled' }> {
  const r = await apiFetch(`/api/agents/feed/proposals/${encodeURIComponent(proposalId)}/cancel`, {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: '{}',
  });
  const data = (await r.json().catch(() => ({}))) as Record<string, unknown>;
  if (!r.ok) {
    const msg = typeof data.error === 'string' && data.error ? data.error : `HTTP ${r.status}`;
    const code = typeof data.code === 'string' ? data.code : undefined;
    throw new AgentsApiError(msg, r.status, code);
  }
  return { status: 'cancelled' };
}
