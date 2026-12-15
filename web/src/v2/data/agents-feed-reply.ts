import { apiFetch } from '../../shared/api';
import { AgentsApiError, startTaskRun } from './agents-api';
import { parseScheduleProposal, type ScheduleProposal } from './agents-schedules-api';

export type FeedReplyAction = 'task' | 'steer' | 'schedule_proposal' | '';

export interface PersistedFeedMessage {
  id: string;
  channel: string;
  role: 'user' | 'agent';
  body: string;
  action: FeedReplyAction;
  runId?: string;
  targetChannel?: string;
  proposal?: ScheduleProposal | null;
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
  action: 'task' | 'steer' | 'schedule_proposal';
  runId?: string;
  steerId?: string;
  channel?: string | null;
  proposal?: ScheduleProposal | null;
  needsConfirmation?: boolean;
  userMessage?: PersistedFeedMessage | null;
  replyMessage?: PersistedFeedMessage | null;
}

function asAction(v: unknown): FeedReplyAction {
  return v === 'task' || v === 'steer' || v === 'schedule_proposal' ? v : '';
}

function normalizeProposal(raw: unknown): ScheduleProposal | null {
  if (!raw || typeof raw !== 'object') return null;
  const parsed = parseScheduleProposal({ ok: true, parsed: raw });
  if (!parsed) return null;
  const o = raw as Record<string, unknown>;
  const confirmation = typeof o.confirmation === 'string' && o.confirmation.trim()
    ? o.confirmation.trim()
    : typeof o.confirm === 'string' && o.confirm.trim()
      ? o.confirm.trim()
      : parsed.confirm;
  return { ...parsed, confirm: confirmation };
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
 * Falls back to `startTaskRun` only if the server returns 404 (pre-D4 server).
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

  if (r.status === 404) {
    // Graceful fallback for servers/test harnesses without /api/agents/feed/reply.
    const { runId } = await startTaskRun({
      prompt: input.text,
      harness: input.harness ?? 'auto',
      effort: input.effort ?? 'medium',
      approval: input.approval ?? 'ask',
      ...(input.channel && input.channel.trim() ? { channel: input.channel.trim().toLowerCase() } : {}),
    });
    return { action: 'task', runId, channel: input.channel ?? null };
  }

  const data = (await r.json().catch(() => ({}))) as Record<string, unknown>;
  if (!r.ok) {
    const msg = typeof data.error === 'string' && data.error ? data.error : `HTTP ${r.status}`;
    const code = typeof data.code === 'string' ? data.code : undefined;
    throw new AgentsApiError(msg, r.status, code);
  }

  if (data.action !== 'task' && data.action !== 'steer' && data.action !== 'schedule_proposal') {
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
    channel: typeof data.channel === 'string' && data.channel ? data.channel : null,
    proposal,
    needsConfirmation: data.needsConfirmation === true,
    userMessage: parseFeedMessage(data.userMessage),
    replyMessage: parseFeedMessage(data.replyMessage),
  };
}
