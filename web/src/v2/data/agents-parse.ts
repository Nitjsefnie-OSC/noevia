// Pure parsing + wording for the Agents backend (noevia#3423, S1). Its only import is the language layer; the Agents surface (surfaces/Agents.tsx) registers the `agents` words, so the always-loaded availability probe does not carry them.
import { t } from '../i18n';
// Everything here is defensive: a malformed row is dropped, never thrown, so one bad item cannot blank the page.

export type RunState = 'queued' | 'running' | 'needs-input' | 'done' | 'failed' | 'cancelled' | 'interrupted';
export type RunBucket = 'needs-you' | 'active' | 'finished';
export type AgentLiveStatus = 'idle' | 'running' | 'waiting';

export interface ParsedSummary {
  needsYou: number;
  unread: number;
  running: number;
  since: number;
  away: { finished: number; outputs: number; needs: number; lines: string[] };
  agent: { name: string; status: AgentLiveStatus; last: number | null };
}

export interface ParsedLink { id: string; title: string; state: RunState | null }

export interface ParsedFeedItem {
  id: string;
  kind: 'briefing' | 'alert' | 'update' | 'approval';
  channel: string;
  title: string;
  createdAt: number;
  readAt: number | null;
  dismissedAt: number | null;
  runId?: string;
  points?: string[];
  body?: string;
  source?: string;
  links: ParsedLink[];
  // approval fields (not emitted in S1; kept so a later slice needs no client change)
  agent?: string;
  action?: string;
  detail?: string;
  arguments?: string;
  browser?: boolean;
  approval?: { id: string; state: 'open' | 'approved' | 'rejected' | 'expired' };
  diff?: { file: string; lines: { kind: 'same' | 'add' | 'del'; text: string }[] };
}

export interface ParsedRun {
  id: string;
  title: string;
  channel: string;
  state: RunState;
  elapsedMs: number;
  bucket: RunBucket;
  trigger?: string;
  kind?: string;
  createdAt?: number;
  reason?: RunReason;
  archived: boolean;
}

export interface ParsedSettings {
  paused: boolean;
  fullAuto: boolean;
  dailyTokenCap: number;
  usedToday: number;
  runTokenCap: number;
  maxRunSecs: number;
}

const RUN_STATES: readonly string[] = ['queued', 'running', 'needs-input', 'done', 'failed', 'cancelled', 'interrupted'];
const BUCKETS: readonly string[] = ['needs-you', 'active', 'finished'];
const KINDS: readonly string[] = ['briefing', 'alert', 'update', 'approval'];

const isObj = (v: unknown): v is Record<string, unknown> => typeof v === 'object' && v !== null && !Array.isArray(v);
const str = (v: unknown, fallback = ''): string => (typeof v === 'string' ? v : fallback);
const num = (v: unknown, fallback = 0): number => (typeof v === 'number' && Number.isFinite(v) ? v : fallback);
const numOrNull = (v: unknown): number | null => (typeof v === 'number' && Number.isFinite(v) ? v : null);
const isRunState = (v: unknown): v is RunState => typeof v === 'string' && RUN_STATES.includes(v);

export function parseSummary(raw: unknown): ParsedSummary | null {
  if (!isObj(raw)) return null;
  const away = isObj(raw.away) ? raw.away : {};
  const agent = isObj(raw.agent) ? raw.agent : {};
  const status = agent.status === 'running' || agent.status === 'waiting' ? agent.status : 'idle';
  return {
    needsYou: num(raw.needsYou),
    unread: num(raw.unread),
    running: num(raw.running),
    since: num(raw.since),
    away: {
      finished: num(away.finished),
      outputs: num(away.outputs),
      needs: num(away.needs),
      lines: Array.isArray(away.lines) ? away.lines.filter((l): l is string => typeof l === 'string').slice(0, 5) : [],
    },
    agent: { name: str(agent.name, 'Noevia agent'), status, last: numOrNull(agent.last) },
  };
}

function parseLinks(raw: unknown): ParsedLink[] {
  if (!Array.isArray(raw)) return [];
  const out: ParsedLink[] = [];
  for (const l of raw) {
    if (!isObj(l) || typeof l.id !== 'string') continue;
    out.push({ id: l.id, title: str(l.title, 'Run'), state: isRunState(l.state) ? l.state : null });
  }
  return out;
}

export function parseFeedItem(raw: unknown): ParsedFeedItem | null {
  if (!isObj(raw) || typeof raw.id !== 'string' || typeof raw.kind !== 'string' || !KINDS.includes(raw.kind)) return null;
  const item: ParsedFeedItem = {
    id: raw.id,
    kind: raw.kind as ParsedFeedItem['kind'],
    channel: str(raw.channel, 'brief'),
    title: str(raw.title, 'Update'),
    createdAt: num(raw.createdAt),
    readAt: numOrNull(raw.readAt),
    dismissedAt: numOrNull(raw.dismissedAt),
    links: parseLinks(raw.links),
  };
  if (typeof raw.runId === 'string') item.runId = raw.runId;
  if (Array.isArray(raw.points)) item.points = raw.points.filter((p): p is string => typeof p === 'string');
  if (typeof raw.body === 'string') item.body = raw.body;
  if (typeof raw.source === 'string') item.source = raw.source;
  if (typeof raw.agent === 'string') item.agent = raw.agent;
  if (typeof raw.action === 'string') item.action = raw.action;
  if (typeof raw.detail === 'string') item.detail = raw.detail;
  if (typeof raw.arguments === 'string') item.arguments = raw.arguments;
  if (raw.browser === true) item.browser = true;
  if (isObj(raw.approval) && typeof raw.approval.id === 'string') {
    const s = raw.approval.state;
    item.approval = { id: raw.approval.id, state: s === 'approved' || s === 'rejected' || s === 'expired' ? s : 'open' };
  }
  return item;
}

export function parseFeed(raw: unknown): { items: ParsedFeedItem[]; next: number | null } {
  if (!isObj(raw) || !Array.isArray(raw.items)) return { items: [], next: null };
  const items = raw.items.map(parseFeedItem).filter((i): i is ParsedFeedItem => i !== null);
  return { items, next: numOrNull(raw.next) };
}

export function parseRun(raw: unknown): ParsedRun | null {
  if (!isObj(raw) || typeof raw.id !== 'string' || !isRunState(raw.state)) return null;
  const bucket = typeof raw.bucket === 'string' && BUCKETS.includes(raw.bucket)
    ? (raw.bucket as RunBucket)
    : raw.state === 'needs-input' ? 'needs-you' : raw.state === 'queued' || raw.state === 'running' ? 'active' : 'finished';
  const run: ParsedRun = {
    id: raw.id,
    title: str(raw.title, 'Agent run'),
    channel: str(raw.channel, 'brief'),
    state: raw.state,
    elapsedMs: num(raw.elapsedMs),
    bucket,
    archived: raw.archived === true,
  };
  if (typeof raw.trigger === 'string') run.trigger = raw.trigger;
  if (typeof raw.kind === 'string') run.kind = raw.kind;
  if (typeof raw.createdAt === 'number') run.createdAt = raw.createdAt;
  if (raw.reason === 'busy' || raw.reason === 'no-model' || raw.reason === 'loading' || raw.reason === 'needs_reconcile') run.reason = raw.reason;
  return run;
}

export function parseRuns(raw: unknown): ParsedRun[] {
  if (!isObj(raw) || !Array.isArray(raw.runs)) return [];
  return raw.runs.map(parseRun).filter((r): r is ParsedRun => r !== null);
}

export function parseSettings(raw: unknown): ParsedSettings | null {
  if (!isObj(raw) || typeof raw.paused !== 'boolean') return null;
  return {
    paused: raw.paused,
    fullAuto: raw.fullAuto === true,
    dailyTokenCap: num(raw.dailyTokenCap),
    usedToday: num(raw.usedToday),
    runTokenCap: num(raw.runTokenCap),
    maxRunSecs: num(raw.maxRunSecs),
  };
}

export interface ParsedAuditEntry {
  id: number; at: number; runId: string | null; actor: string; action: string; target: string | null; outcome: string; detailCode: string | null;
}

export function parseAudit(raw: unknown): ParsedAuditEntry[] {
  if (!isObj(raw) || !Array.isArray(raw.entries)) return [];
  const out: ParsedAuditEntry[] = [];
  for (const e of raw.entries) {
    if (!isObj(e) || typeof e.id !== 'number' || typeof e.action !== 'string') continue;
    out.push({
      id: e.id, at: num(e.at), runId: typeof e.runId === 'string' ? e.runId : null, actor: str(e.actor), action: e.action,
      target: typeof e.target === 'string' ? e.target : null, outcome: str(e.outcome), detailCode: typeof e.detailCode === 'string' ? e.detailCode : null,
    });
  }
  return out;
}

const errorText = (code: string): string | undefined => {
  switch (code) {
    case 'paused': return t('agents.err.paused');
    case 'busy': return t('agents.err.busy');
    case 'cap': return t('agents.err.cap');
    case 'active': return t('agents.err.active');
    case 'bad_kind': return t('agents.err.badKind');
    case 'routines_unavailable': return t('agents.err.routines');
    case 'full_auto_unavailable': return t('agents.err.fullAuto');
    case 'bad_body': return t('agents.err.badBody');
    case 'bad_query': return t('agents.err.badQuery');
    case 'channel_not_found': return t('agents.err.channelNotFound');
    default: return undefined;
  }
};

/** One short sentence for an agents API failure. Never shows a raw status line to the owner. */
export function describeAgentsError(status: number, code: string | undefined, serverText: string | undefined): string {
  const known = code ? errorText(code) : undefined;
  if (known) return known;
  if (status === 404) return t('agents.err.notAvailable');
  if (status === 401) return t('agents.err.session');
  if (status === 403) return t('agents.err.forbidden');
  if (status >= 500) return t('agents.err.server');
  if (serverText && serverText.length <= 140) return serverText;
  return t('agents.err.generic');
}

/** The since value to send: the time the feed was last shown, if it is a sane epoch-ms number in the past. */
export function sinceToSend(stored: string | null, now: number): number | undefined {
  if (!stored) return undefined;
  const n = Number(stored);
  if (!Number.isFinite(n) || n <= 0 || n > now) return undefined;
  return Math.floor(n);
}

// ── Polling pace and queued-run reasons (retest 3) ─────────────────────────────────────────────

export const POLL_SLOW_MS = 30_000;
export const POLL_FAST_MS = 4_000;
export const POLL_MAX_MS = 60_000;
/** How long after "Run brief now" the page keeps polling fast even if the run is not listed yet. */
export const POLL_FAST_AFTER_RUN_MS = 15_000;

/** Delay before the next poll: fast while a run is queued/running (or just started), slow otherwise; doubles per consecutive failure, capped. */
export function pollDelayMs(fast: boolean, failures: number): number {
  const base = fast ? POLL_FAST_MS : POLL_SLOW_MS;
  const n = Math.max(0, Math.min(10, Math.floor(failures)));
  return Math.min(POLL_MAX_MS, base * 2 ** n);
}

/** True when a run is waiting or running on the server, so its state can change within seconds. */
export function hasLiveRun(runs: readonly { state: string; archived?: boolean }[]): boolean {
  return runs.some((r) => !r.archived && (r.state === 'queued' || r.state === 'running'));
}

export type QueuedReason = 'busy' | 'no-model' | 'loading';
export type RunReason = QueuedReason | 'needs_reconcile';

/** `reason` from GET /api/agents/runs/{id}: only meaningful while the run is queued. Anything else is null. */
export function parseRunReason(raw: unknown): QueuedReason | null {
  if (!raw || typeof raw !== 'object') return null;
  const r = (raw as Record<string, unknown>).reason;
  return r === 'busy' || r === 'no-model' || r === 'loading' ? r : null;
}

/** Short, readable text for why a queued run is waiting. */
export function describeQueuedReason(reason: QueuedReason): string {
  if (reason === 'loading') return t('agents.reason.loading');
  return reason === 'no-model' ? t('agents.reason.noModel') : t('agents.reason.busy');
}

/** Short, readable text for an interrupted run that requires verification before retrying. */
export function describeInterruptedReason(reason: string | undefined): string | null {
  return reason === 'needs_reconcile' ? t('agents.reason.needsReconcile') : null;
}
