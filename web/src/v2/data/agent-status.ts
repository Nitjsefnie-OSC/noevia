// The always-online agent's status as the server hands it over (GET /api/agent/status, signed-in administrators, read-only, counts only, schemaVersion 1).
// Everything is read defensively and nothing is made up: a field that is not the expected kind is left out, a version this page does not know is "unsupported",
// and a server with no status to give (`available: false`, or 404, 401, 403) is "missing". Only counts, flags, timestamps and fixed reason codes are kept; no free text is ever read from it.
import { apiFetch } from '../../shared/api';

export const AGENT_STATUS_PATH = '/api/agent/status';
export const AGENT_STATUS_SCHEMA = 1;

export interface AgentQueue { waiting: number; userWaiting: number; running: number; swapping: boolean; etaS: number | null }
export interface AgentCounts { activeItems: number; shortTermMemories: number; longTermMemories: number; verifiedMethods: number; toolsBuilt: number; diaryLaneEnabled: boolean }
export interface AgentAction { tsMs: number; kind: string; reasonCode: string | null; ok: boolean }
export interface AgentStatus {
  state: string;
  lastTickMs: number | null;
  lastTickOutcome: string | null;
  tickCount: number | null;
  queue: AgentQueue | null;
  counts: AgentCounts | null;
  recent: AgentAction[];
}

const MAX_COUNT = 10_000_000;
const MAX_ACTIONS = 20;
const CODE = /^[a-z][a-z0-9_]{0,63}$/;
const num = (v: unknown): number | null => (typeof v === 'number' && Number.isInteger(v) && v >= 0 && v <= MAX_COUNT ? v : null);
const code = (v: unknown): string | null => (typeof v === 'string' && CODE.test(v) ? v : null);
const time = (v: unknown): number | null => {
  if (typeof v === 'number' && Number.isFinite(v) && v > 0) return Math.round(v);
  if (typeof v === 'string') { const ms = Date.parse(v); return Number.isFinite(ms) ? ms : null; }
  return null;
};

function parseQueue(v: unknown): AgentQueue | null {
  if (!v || typeof v !== 'object') return null;
  const r = v as Record<string, unknown>;
  const waiting = num(r.waiting);
  if (waiting === null) return null;
  const eta = typeof r.etaS === 'number' && Number.isFinite(r.etaS) && r.etaS >= 0 && r.etaS <= 86400 ? Math.round(r.etaS) : null;
  return { waiting, userWaiting: num(r.userWaiting) ?? 0, running: num(r.running) ?? 0, swapping: r.swapping === true, etaS: eta };
}

function parseCounts(v: unknown): AgentCounts | null {
  if (!v || typeof v !== 'object') return null;
  const r = v as Record<string, unknown>;
  const a = num(r.activeItems), s = num(r.shortTermMemories), l = num(r.longTermMemories), m = num(r.verifiedMethods), b = num(r.toolsBuilt);
  if (a === null || s === null || l === null || m === null || b === null) return null;
  return { activeItems: a, shortTermMemories: s, longTermMemories: l, verifiedMethods: m, toolsBuilt: b, diaryLaneEnabled: r.diaryLaneEnabled === true };
}

/** The body as a status, or 'unsupported' for another schema version, or null when it is not a status at all. */
export function parseAgentStatus(body: unknown): AgentStatus | 'unsupported' | null {
  if (!body || typeof body !== 'object') return null;
  const r = body as Record<string, unknown>;
  if (r.schemaVersion !== AGENT_STATUS_SCHEMA) return typeof r.schemaVersion === 'number' ? 'unsupported' : null;
  const state = code(r.state);
  if (!state) return null;
  const recent = (Array.isArray(r.recentActions) ? r.recentActions : []).flatMap<AgentAction>((x) => {
    if (!x || typeof x !== 'object') return [];
    const a = x as Record<string, unknown>;
    const tsMs = time(a.tsUtcMs), kind = code(a.kind);
    return tsMs && kind ? [{ tsMs, kind, reasonCode: code(a.reasonCode), ok: a.ok !== false }] : [];
  }).slice(-MAX_ACTIONS).reverse();
  return {
    state,
    lastTickMs: time(r.lastTickUtc),
    lastTickOutcome: code(r.lastTickOutcome),
    tickCount: num(r.tickCount),
    queue: parseQueue(r.queue),
    counts: parseCounts(r.counts),
    recent,
  };
}

export type AgentRead = { kind: 'status'; status: AgentStatus } | { kind: 'missing' } | { kind: 'unsupported' } | { kind: 'failed' };

export async function fetchAgentStatus(signal?: AbortSignal): Promise<AgentRead> {
  let r: Response;
  try { r = await apiFetch(AGENT_STATUS_PATH, { signal, cache: 'no-store' }); } catch { return { kind: 'failed' }; }
  if (r.status === 404 || r.status === 401 || r.status === 403) { await r.body?.cancel?.().catch(() => undefined); return { kind: 'missing' }; }
  if (!r.ok) { await r.body?.cancel?.().catch(() => undefined); return { kind: 'failed' }; }
  let body: unknown;
  try { body = await r.json(); } catch { return { kind: 'failed' }; }
  if ((body as { available?: unknown } | null)?.available === false) return { kind: 'missing' };
  const s = parseAgentStatus(body);
  return s === 'unsupported' ? { kind: 'unsupported' } : s ? { kind: 'status', status: s } : { kind: 'failed' };
}
