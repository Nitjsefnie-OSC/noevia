import { clientTimeFields } from '../../shared/turn-time';
import {
  parseRunDetail,
  parseRunOutputs,
  parseRunSteerResponse,
  runOutputDownloadUrl,
  type RunDetailPayload,
  type RunOutputArtifact,
  type RunSteerResponse,
} from '../lib/run-detail-model';
import { useCallback, useEffect, useRef, useState } from 'react';
import { apiFetch } from '../../shared/api';
import {
  describeAgentsError, hasLiveRun, parseAudit, parseFeed, parseRunReason, parseRuns, parseSettings, parseSummary, pollDelayMs, sinceToSend,
  POLL_FAST_AFTER_RUN_MS,
  type QueuedReason, type ParsedAuditEntry, type ParsedFeedItem, type ParsedRun, type ParsedSettings, type ParsedSummary,
} from './agents-parse';
import { safeLocal } from '../../shared/safe-storage';
import { t } from '../i18n';
import { fetchFeatureFlags } from '../../shared/features/api';

export type AgentsSummary = ParsedSummary;
export type ApiFeedItemBase = ParsedFeedItem;
export type ApiAgentRun = ParsedRun;
export type AgentsSettings = ParsedSettings;
export type ApprovalState = 'open' | 'approved' | 'rejected' | 'expired';

export interface AgentsFeedResponse { items: ApiFeedItemBase[]; next: number | null }
export interface AgentsRunsResponse { runs: ApiAgentRun[] }

/** Sent on window after agents are stopped, paused or resumed, so every control showing that state reads it again. `detail` names the sender. */
export const AGENTS_CHANGED = 'noevia:agents-changed';
/** Sent on window once the server has taken an answer to an agent's question, or stopped a run: what waits for him is read again (data/waiting.ts). */
export const AGENT_ANSWERED = 'noevia:agent-answered';
const answered = () => { window.dispatchEvent(new Event(AGENT_ANSWERED)); };
const announce = (from: string) => window.dispatchEvent(new CustomEvent(AGENTS_CHANGED, { detail: from }));

export class AgentsApiError extends Error {
  status: number;
  code?: string;

  constructor(message: string, status: number, code?: string) {
    super(message);
    this.name = 'AgentsApiError';
    this.status = status;
    this.code = code;
  }
}

/** Every call goes through the app's apiFetch, which adds the CSRF header to POST/PUT. A 404 means "off or not allowed" (S1 contract). */
async function agentsFetch(
  path: string,
  init: RequestInit & { json?: unknown; allow404?: boolean } = {},
): Promise<unknown | null> {
  const { json, allow404, headers: initHeaders, ...rest } = init;
  const headers = new Headers(initHeaders);
  let body = rest.body;
  if (json !== undefined) {
    if (!headers.has('Content-Type')) headers.set('Content-Type', 'application/json');
    body = JSON.stringify(json);
  }
  const res = await apiFetch(path, { ...rest, headers, body });
  if (allow404 && res.status === 404) {
    await res.body?.cancel?.().catch(() => undefined);
    return null;
  }

  let payload: Record<string, unknown> | null = null;
  const ct = res.headers.get('content-type') || '';
  if (ct.includes('application/json')) {
    try {
      payload = (await res.json()) as Record<string, unknown>;
    } catch {
      payload = null;
    }
  } else {
    await res.body?.cancel?.().catch(() => undefined);
  }
  if (!res.ok) {
    const code = typeof payload?.code === 'string' ? payload.code : undefined;
    const serverText = typeof payload?.error === 'string' ? payload.error : undefined;
    throw new AgentsApiError(describeAgentsError(res.status, code, serverText), res.status, code);
  }
  return payload ?? {};
}

function buildQuery(params: Record<string, string | number | undefined>): string {
  const qs = new URLSearchParams();
  for (const [k, v] of Object.entries(params)) {
    if (v !== undefined && v !== '') qs.set(k, String(v));
  }
  const s = qs.toString();
  return s ? `?${s}` : '';
}

/** null = the backend answered 404 (off, or this account is not allowed): the page falls back to Sample data. */
export async function fetchAgentsSummary(since?: number): Promise<AgentsSummary | null> {
  const raw = await agentsFetch(`/api/agents/summary${buildQuery({ since })}`, { allow404: true });
  return raw === null ? null : parseSummary(raw);
}

export async function fetchAgentsFeed(params: { channel?: string; before?: number; limit?: number } = {}): Promise<AgentsFeedResponse | null> {
  const raw = await agentsFetch(
    `/api/agents/feed${buildQuery({ channel: params.channel, before: params.before, limit: params.limit ?? 50 })}`,
    { allow404: true },
  );
  return raw === null ? null : parseFeed(raw);
}

export async function dismissFeedItem(id: string): Promise<void> {
  await agentsFetch(`/api/agents/feed/${encodeURIComponent(id)}/dismiss`, { method: 'POST', json: {} });
}

export async function fetchAgentsRuns(params: { state?: string; archived?: '0' | '1' | 'all'; channel?: string; limit?: number } = {}): Promise<AgentsRunsResponse | null> {
  const raw = await agentsFetch(
    `/api/agents/runs${buildQuery({ state: params.state, archived: params.archived, channel: params.channel, limit: params.limit })}`,
    { allow404: true },
  );
  return raw === null ? null : { runs: parseRuns(raw) };
}

/** The runs that wait for an answer, for a count that must be right: an answer without the list, or with a row nobody can read, is a failure and not "none". */
export async function fetchWaitingRuns(limit: number): Promise<ApiAgentRun[] | null> {
  const raw = await agentsFetch(`/api/agents/runs${buildQuery({ state: 'needs-input', archived: '0', limit })}`, { allow404: true });
  if (raw === null) return null;
  const runs = parseRuns(raw);
  const list = (raw as { runs?: unknown }).runs;
  if (!Array.isArray(list) || runs.length !== list.length) throw new AgentsApiError('No list', 502, 'bad_response');
  return runs;
}

/** The person's own agent records, newest first (`before` = an entry id, for the next page; at most 100 a page). null = off or not allowed (404). */
export async function fetchAgentsAudit(params: { before?: number; limit?: number } = {}): Promise<ParsedAuditEntry[] | null> {
  const raw = await agentsFetch(`/api/agents/audit${buildQuery({ before: params.before, limit: params.limit })}`, { allow404: true });
  return raw === null ? null : parseAudit(raw);
}

/** The reason a queued run is waiting (`busy` / `no-model`); only the detail route carries it. null if none or if the call fails. */
export async function fetchRunReason(id: string): Promise<QueuedReason | null> {
  const raw = await agentsFetch(`/api/agents/runs/${encodeURIComponent(id)}`, { allow404: true });
  return parseRunReason(raw);
}

/** Reads full D6 run detail (steps, redacted tools, steers, steerable, persisted outputs, attachments). */
export async function fetchRunDetail(id: string, signal?: AbortSignal): Promise<RunDetailPayload | null> {
  const raw = await agentsFetch(`/api/agents/runs/${encodeURIComponent(id)}`, { allow404: true, signal });
  return raw === null ? null : parseRunDetail(raw);
}

/** Lists persisted output artifacts for one run (`GET /api/agents/runs/{id}/outputs`). */
export async function fetchRunOutputs(id: string, signal?: AbortSignal): Promise<RunOutputArtifact[]> {
  const raw = await agentsFetch(`/api/agents/runs/${encodeURIComponent(id)}/outputs`, { allow404: true, signal });
  return raw === null ? [] : parseRunOutputs(raw);
}

/** Reads the plain-text/Markdown body of one allowlisted run output (`GET /api/agents/runs/{id}/outputs/{name}`). */
export async function fetchRunOutputText(id: string, name: string, signal?: AbortSignal): Promise<string> {
  const res = await apiFetch(runOutputDownloadUrl(id, name), { signal });
  if (!res.ok) {
    await res.body?.cancel?.().catch(() => undefined);
    throw new AgentsApiError(describeAgentsError(res.status, undefined, undefined), res.status);
  }
  return res.text();
}

/** Submits a mid-run steer directly on a run (`POST /api/agents/runs/{id}/steer`). */
export async function steerAgentRun(id: string, text: string): Promise<RunSteerResponse> {
  const raw = await agentsFetch(`/api/agents/runs/${encodeURIComponent(id)}/steer`, {
    method: 'POST',
    json: { text },
  });
  const parsed = parseRunSteerResponse(raw, id);
  if (parsed.steerable) announce('run-steer');
  return parsed;
}

export async function startBriefRun(): Promise<{ runId: string }> {
  const raw = (await agentsFetch('/api/agents/runs', { method: 'POST', json: { kind: 'brief' } })) as { runId?: unknown };
  return { runId: typeof raw?.runId === 'string' ? raw.runId : '' };
}

export interface StartTaskInput {
  prompt: string;
  harness?: string;
  effort?: 'low' | 'medium' | 'high';
  approval?: 'ask' | 'auto';
  channel?: string;
}

export async function startTaskRun(input: StartTaskInput): Promise<{ runId: string }> {
  const { channel, ...rest } = input;
  const payload: Record<string, unknown> = { kind: 'task', ...rest, ...clientTimeFields(undefined) };
  if (typeof channel === 'string' && channel.trim()) payload.channel = channel.trim().toLowerCase();
  const raw = (await agentsFetch('/api/agents/runs', {
    method: 'POST',
    json: payload,
  })) as { runId?: unknown };
  const runId = typeof raw?.runId === 'string' ? raw.runId : '';
  if (!runId) throw new AgentsApiError('Missing runId', 500, 'bad_response');
  return { runId };
}

export async function uploadRunAttachment(
  runId: string,
  file: { name: string; contentType: string; dataBase64: string },
): Promise<{ name: string; bytes: number; contentType: string }> {
  const raw = (await agentsFetch(`/api/agents/runs/${encodeURIComponent(runId)}/attachments`, {
    method: 'POST',
    json: file,
  })) as { name?: unknown; bytes?: unknown; contentType?: unknown };
  return {
    name: typeof raw?.name === 'string' ? raw.name : file.name,
    bytes: typeof raw?.bytes === 'number' ? raw.bytes : 0,
    contentType: typeof raw?.contentType === 'string' ? raw.contentType : file.contentType,
  };
}

export async function listRunAttachments(runId: string): Promise<{ name: string; bytes: number }[]> {
  const raw = (await agentsFetch(`/api/agents/runs/${encodeURIComponent(runId)}/attachments`, {
    allow404: true,
  })) as { attachments?: unknown } | null;
  if (!raw || !Array.isArray(raw.attachments)) return [];
  return raw.attachments.flatMap((x) => {
    if (!x || typeof x !== 'object') return [];
    const o = x as { name?: unknown; bytes?: unknown };
    return typeof o.name === 'string' && typeof o.bytes === 'number' ? [{ name: o.name, bytes: o.bytes }] : [];
  });
}

export async function cancelAgentRun(id: string): Promise<{ state: string }> {
  const raw = (await agentsFetch(`/api/agents/runs/${encodeURIComponent(id)}/cancel`, { method: 'POST', json: {} })) as { state?: unknown };
  answered();
  return { state: typeof raw?.state === 'string' ? raw.state : 'cancelled' };
}

export async function archiveAgentRun(id: string, archived = true): Promise<{ archived: boolean }> {
  const raw = (await agentsFetch(`/api/agents/runs/${encodeURIComponent(id)}/archive`, { method: 'POST', json: { archived } })) as { archived?: unknown };
  return { archived: typeof raw?.archived === 'boolean' ? raw.archived : archived };
}

/** Approvals do not exist in S1: the route 404s, and the caller must show "not available yet" and leave the card alone. */
export async function decideAgentApproval(id: string, choice: 'approve' | 'reject'): Promise<{ state: ApprovalState }> {
  try {
    const raw = (await agentsFetch(`/api/agents/approvals/${encodeURIComponent(id)}`, { method: 'POST', json: { choice } })) as { state?: unknown };
    const s = raw?.state;
    if (s === 'approved' || s === 'rejected' || s === 'expired' || s === 'open') { answered(); return { state: s }; }
    throw new AgentsApiError(t('agents.err.decisionNotConfirmed'), 502);
  } catch (e) {
    if (e instanceof AgentsApiError && e.status === 404) throw new AgentsApiError(t('agents.err.approvalsUnavailable'), 404, 'approvals_unavailable');
    throw e;
  }
}

export async function fetchAgentsSettings(): Promise<AgentsSettings | null> {
  const raw = await agentsFetch('/api/agents/settings', { allow404: true });
  return raw === null ? null : parseSettings(raw);
}

export async function putAgentsSettings(patch: { paused?: boolean; dailyTokenCap?: number }): Promise<AgentsSettings> {
  const raw = await agentsFetch('/api/agents/settings', { method: 'PUT', json: patch });
  const parsed = parseSettings(raw);
  if (!parsed) throw new AgentsApiError(t('agents.err.changeNotConfirmed'), 502);
  return parsed;
}

export { announce as announceAgentsChanged };

export async function stopAllAgents(): Promise<{ paused: boolean; cancelled: number }> {
  const raw = (await agentsFetch('/api/agents/stop', { method: 'POST', json: {} })) as { paused?: unknown; cancelled?: unknown };
  return { paused: raw?.paused === true, cancelled: typeof raw?.cancelled === 'number' ? raw.cancelled : 0 };
}

/** A queued run's reason is re-read at most this often. */
const REASON_TTL_MS = 30_000;
const REASON_MAX_PER_PASS = 3;
const SEEN_KEY = 'noevia.v2.agents.feedSeenAt';

function readSeenAt(): number | undefined {
  try { return sinceToSend(safeLocal.get(SEEN_KEY), Date.now()); } catch { return undefined; }
}
function writeSeenAt(): void {
  safeLocal.set(SEEN_KEY, String(Date.now())); // refused: the server default (now - 12 h) applies
}

export interface AgentsBackendState {
  available: boolean;
  loading: boolean;
  error: string | null;
  summary: AgentsSummary | null;
  settings: AgentsSettings | null;
  feed: ApiFeedItemBase[];
  runs: ApiAgentRun[];
  /** run id -> why a queued run waits (only queued runs, read from the run detail and cached). */
  queuedReasons: Record<string, QueuedReason>;
  refresh: () => Promise<void>;
  decideApproval: (approvalId: string, choice: 'approve' | 'reject') => Promise<ApprovalState>;
  dismissFeed: (id: string) => Promise<void>;
  cancelRun: (id: string) => Promise<void>;
  archiveRun: (id: string, archived?: boolean) => Promise<void>;
  startBrief: () => Promise<{ runId: string }>;
  setPaused: (paused: boolean) => Promise<void>;
  stopAll: () => Promise<{ cancelled: number }>;
}

/**
 * Polls the agents routes while the Agents surface is mounted and the tab is visible (S1 has no event stream): every 4 s while a run is
 * queued/running or a brief was just started, every 30 s otherwise; each consecutive failure doubles the wait (up to 60 s).
 * A 404 on any read means the backend is off or this account is not allowed: `available: false`, no error, Sample data.
 * `since` sent to /summary is the time the feed was last shown (kept in localStorage; the server defaults to now - 12 h).
 */
export function useAgentsBackend(channel?: string | null): AgentsBackendState {
  const scopedChannel = channel && channel.trim() ? channel.trim().toLowerCase() : undefined;
  const [available, setAvailable] = useState(false);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string | null>(null);
  const [summary, setSummary] = useState<AgentsSummary | null>(null);
  const [settings, setSettings] = useState<AgentsSettings | null>(null);
  const [feed, setFeed] = useState<ApiFeedItemBase[]>([]);
  const [runs, setRuns] = useState<ApiAgentRun[]>([]);
  const [queuedReasons, setQueuedReasons] = useState<Record<string, QueuedReason>>({});
  const reasonCache = useRef(new Map<string, { at: number; reason: QueuedReason | null }>());
  const timerRef = useRef<number | undefined>(undefined);
  const failuresRef = useRef(0);
  const runsRef = useRef<ApiAgentRun[]>([]);
  const fastUntilRef = useRef(0);
  const loadRef = useRef<() => Promise<void>>(async () => {});
  const availableRef = useRef<boolean | null>(null);
  const mountedRef = useRef(true);
  const sinceRef = useRef<number | undefined>(undefined);
  const sinceReadRef = useRef(false);
  if (!sinceReadRef.current) { sinceReadRef.current = true; sinceRef.current = readSeenAt(); }

  const goUnavailable = useCallback(() => {
    availableRef.current = false;
    setAvailable(false);
    setSummary(null);
    setSettings(null);
    setFeed([]);
    setRuns([]);
    setError(null);
  }, []);

  const schedule = useCallback(() => {
    window.clearTimeout(timerRef.current);
    if (!mountedRef.current || availableRef.current === false) return;
    const fast = fastUntilRef.current > Date.now() || hasLiveRun(runsRef.current);
    timerRef.current = window.setTimeout(() => {
      if (document.visibilityState === 'visible') void loadRef.current();
      else schedule();
    }, pollDelayMs(fast, failuresRef.current));
  }, []);

  const loadSeq = useRef(0);
  const loadAll = useCallback(async () => {
    // A newer load started after this one: an older, slower response must not overwrite the newer list.
    const seq = ++loadSeq.current;
    try {
      // The server says first (`agents` in /api/features). With the flag off, absent or unreadable the backend is not there for this account
      // (the routes answer 404 by design), so nothing is requested at all (noevia#3777).
      const flags = await fetchFeatureFlags().catch(() => ({} as Record<string, boolean | undefined>));
      if (!mountedRef.current || seq !== loadSeq.current) return;
      if ((flags as Record<string, boolean | undefined>).agents !== true) { goUnavailable(); return; }
      const s = await fetchAgentsSummary(sinceRef.current);
      if (!mountedRef.current || seq !== loadSeq.current) return;
      if (s === null) { goUnavailable(); return; }
      const [feedRes, runsRes, settingsRes] = await Promise.all([
        fetchAgentsFeed({ channel: scopedChannel, limit: 50 }),
        fetchAgentsRuns({ archived: 'all', channel: scopedChannel, limit: 100 }),
        fetchAgentsSettings().catch(() => null),
      ]);
      if (!mountedRef.current || seq !== loadSeq.current) return;
      if (feedRes === null || runsRes === null) { goUnavailable(); return; }
      availableRef.current = true;
      setAvailable(true);
      setSummary(s);
      setSettings((prev) => settingsRes ?? prev);
      setFeed(feedRes.items);
      runsRef.current = runsRes.runs;
      failuresRef.current = 0;
      setRuns(runsRes.runs);
      setError(null);
    } catch (e) {
      // A superseded load owns no state: its failure must not show a banner over newer data.
      if (!mountedRef.current || seq !== loadSeq.current) return;
      failuresRef.current += 1;
      setError(e instanceof Error ? e.message : t('agents.err.loadFailed'));
    } finally {
      // Only the newest load re-arms the timer, otherwise overlapping loads keep superseding each other.
      if (mountedRef.current && seq === loadSeq.current) { setLoading(false); schedule(); }
    }
  }, [goUnavailable, schedule, scopedChannel]);
  loadRef.current = loadAll;

  const refreshSummary = useCallback(async () => {
    try {
      const s = await fetchAgentsSummary(sinceRef.current);
      if (mountedRef.current && s) setSummary(s);
    } catch { /* the next poll reports a real outage */ }
  }, []);

  useEffect(() => {
    mountedRef.current = true;
    setFeed([]);
    setRuns([]);
    runsRef.current = [];
    setLoading(true);
    void loadAll();
    const tick = () => {
      if (document.visibilityState === 'visible' && availableRef.current !== false) {
        void loadAll();
      }
    };
    const onHide = () => { if (availableRef.current) writeSeenAt(); };
    document.addEventListener('visibilitychange', tick);
    window.addEventListener('pagehide', onHide);
    return () => {
      mountedRef.current = false;
      window.clearTimeout(timerRef.current);
      document.removeEventListener('visibilitychange', tick);
      window.removeEventListener('pagehide', onHide);
      onHide();
    };
  }, [loadAll]);

  // Why a queued run waits: read from the run detail, queued rows only, at most REASON_MAX_PER_PASS per list refresh, each re-read no sooner than REASON_TTL_MS.
  useEffect(() => {
    const queued = runs.filter((r) => r.state === 'queued' && !r.archived).map((r) => r.id);
    const cache = reasonCache.current;
    for (const id of [...cache.keys()]) if (!queued.includes(id)) cache.delete(id);
    const now = Date.now();
    const due = queued.filter((id) => { const c = cache.get(id); return !c || now - c.at >= REASON_TTL_MS; }).slice(0, REASON_MAX_PER_PASS);
    const publish = () => {
      const next: Record<string, QueuedReason> = {};
      for (const r of runsRef.current) { const c = r.state === 'queued' ? cache.get(r.id) : undefined; if (c?.reason) next[r.id] = c.reason; }
      setQueuedReasons((prev) => {
        const pk = Object.keys(prev), nk = Object.keys(next);
        return pk.length === nk.length && nk.every((k) => prev[k] === next[k]) ? prev : next;
      });
    };
    publish();
    if (due.length === 0) return;
    due.forEach((id) => cache.set(id, { at: now, reason: cache.get(id)?.reason ?? null }));
    void Promise.all(due.map(async (id) => {
      let reason: QueuedReason | null = cache.get(id)?.reason ?? null;
      try { reason = await fetchRunReason(id); } catch { /* the reason is optional: keep the last known one */ }
      cache.set(id, { at: Date.now(), reason });
    })).then(() => { if (mountedRef.current) publish(); });
  }, [runs]);

  const decideApproval = useCallback(
    async (approvalId: string, choice: 'approve' | 'reject'): Promise<ApprovalState> => {
      // Throws on failure (404 in S1), so the card is never flipped by a failed call.
      const res = await decideAgentApproval(approvalId, choice);
      setFeed((prev) =>
        prev.map((item) =>
          item.approval?.id === approvalId ? { ...item, approval: { ...item.approval, state: res.state } } : item,
        ),
      );
      void loadAll();
      return res.state;
    },
    [loadAll],
  );

  const dismissFeed = useCallback(
    async (id: string) => {
      await dismissFeedItem(id);
      setFeed((prev) => prev.filter((item) => item.id !== id));
      void refreshSummary();
    },
    [refreshSummary],
  );

  const cancelRun = useCallback(
    async (id: string) => {
      await cancelAgentRun(id);
      await loadAll();
    },
    [loadAll],
  );

  const archiveRun = useCallback(
    async (id: string, archived = true) => {
      await archiveAgentRun(id, archived);
      await loadAll();
    },
    [loadAll],
  );

  const startBrief = useCallback(async () => {
    const res = await startBriefRun();
    fastUntilRef.current = Date.now() + POLL_FAST_AFTER_RUN_MS;
    await loadAll();
    return res;
  }, [loadAll]);

  const setPaused = useCallback(
    async (paused: boolean) => {
      const next = await putAgentsSettings({ paused });
      if (mountedRef.current) setSettings(next);
      await loadAll();
      announce('agents-page');
    },
    [loadAll],
  );

  const stopAll = useCallback(async () => {
    const res = await stopAllAgents();
    await loadAll();
    announce('agents-page');
    return { cancelled: res.cancelled };
  }, [loadAll]);

  // A stop or resume from the shell (rail or phone sheet) is read here at once instead of at the next poll.
  useEffect(() => {
    const on = (e: Event) => { if ((e as CustomEvent).detail !== 'agents-page') void loadAll(); };
    window.addEventListener(AGENTS_CHANGED, on);
    return () => window.removeEventListener(AGENTS_CHANGED, on);
  }, [loadAll]);

  return {
    available, loading, error, summary, settings, feed, runs, queuedReasons,
    refresh: loadAll, decideApproval, dismissFeed, cancelRun, archiveRun, startBrief, setPaused, stopAll,
  };
}
