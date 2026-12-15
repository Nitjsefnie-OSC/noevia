// Client helpers for the Agents schedules API (/api/agents/schedules, L38 PR 6).
// Defensive parsing: malformed server rows are dropped rather than blanking the panel.
import { apiFetch } from '../../shared/api';
import { t } from '../i18n';

export interface AgentSchedule {
  id: string;
  kind: 'brief' | 'task';
  title: string;
  prompt: string;
  rule: string;
  timezone: string;
  enabled: boolean;
  description: string;
  nextRunAt: number | null;
  nextRun: string | null;
  lastRunAt: number | null;
  lastResult: string | null;
  origin: string;
  note: string | null;
}

export interface ScheduleProposal {
  kind: 'brief' | 'task';
  rule: string;
  timezone: string;
  description: string;
  task: string | null;
  nextRunAt: number | null;
  nextRun: string | null;
  confirm: string;
  method: string;
}

const isObj = (v: unknown): v is Record<string, unknown> => typeof v === 'object' && v !== null && !Array.isArray(v);
const str = (v: unknown, fallback = ''): string => (typeof v === 'string' ? v : fallback);
const strOrNull = (v: unknown): string | null => (typeof v === 'string' && v.length > 0 ? v : null);
const numOrNull = (v: unknown): number | null => (typeof v === 'number' && Number.isFinite(v) ? v : null);

export function parseSchedule(raw: unknown): AgentSchedule | null {
  if (!isObj(raw) || typeof raw.id !== 'string' || !raw.id) return null;
  const kind = raw.kind === 'brief' ? 'brief' : 'task';
  return {
    id: raw.id,
    kind,
    title: str(raw.title, raw.id),
    prompt: str(raw.prompt),
    rule: str(raw.rule),
    timezone: str(raw.timezone),
    enabled: raw.enabled === true,
    description: str(raw.description, str(raw.rule)),
    nextRunAt: numOrNull(raw.nextRunAt),
    nextRun: strOrNull(raw.nextRun),
    lastRunAt: numOrNull(raw.lastRunAt),
    lastResult: strOrNull(raw.lastResult),
    origin: str(raw.origin),
    note: strOrNull(raw.note),
  };
}

export function parseSchedulesResponse(raw: unknown): AgentSchedule[] {
  if (!isObj(raw) || !Array.isArray(raw.schedules)) return [];
  return raw.schedules.map(parseSchedule).filter((s): s is AgentSchedule => s !== null);
}

export function parseScheduleProposal(raw: unknown): ScheduleProposal | null {
  const src = isObj(raw) && isObj(raw.parsed) ? raw.parsed : raw;
  if (!isObj(src) || typeof src.rule !== 'string' || !src.rule) return null;
  const kind = src.kind === 'brief' ? 'brief' : 'task';
  return {
    kind,
    rule: src.rule,
    timezone: str(src.timezone),
    description: str(src.description, src.rule),
    task: strOrNull(src.task),
    nextRunAt: numOrNull(src.nextRunAt),
    nextRun: strOrNull(src.nextRun),
    confirm: str(src.confirm, str(src.description, src.rule)),
    method: str(src.method, 'rules'),
  };
}

async function readJson(res: Response): Promise<Record<string, unknown> | null> {
  const ct = res.headers.get('content-type') || '';
  if (!ct.includes('application/json')) {
    await res.body?.cancel?.().catch(() => undefined);
    return null;
  }
  try {
    const data = await res.json();
    return isObj(data) ? data : null;
  } catch {
    return null;
  }
}

/** Browser IANA timezone when available, falling back to UTC only if Intl omits it. */
export function viewerTimeZone(): string {
  try {
    const tz = Intl.DateTimeFormat().resolvedOptions().timeZone;
    if (typeof tz === 'string' && tz.trim()) return tz;
  } catch { /* fall through */ }
  return 'UTC';
}

/** null means schedules are not enabled/allowed for this account (403 or 404). */
export async function fetchAgentSchedules(): Promise<AgentSchedule[] | null> {
  const res = await apiFetch('/api/agents/schedules');
  if (res.status === 403 || res.status === 404) {
    await res.body?.cancel?.().catch(() => undefined);
    return null;
  }
  const data = await readJson(res);
  if (!res.ok) {
    const msg = typeof data?.error === 'string' && data.error ? data.error : t('agents.tasksPanel.scheduleLoadError');
    throw new Error(msg);
  }
  return parseSchedulesResponse(data);
}

export async function parseSchedulePhrase(text: string, timezone: string, useModel = true): Promise<ScheduleProposal> {
  const res = await apiFetch('/api/agents/schedules/parse', {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ text, timezone, useModel }),
  });
  const data = await readJson(res);
  if (!res.ok) {
    const msg = typeof data?.error === 'string' && data.error ? data.error : t('agents.tasksPanel.scheduleParseError');
    throw new Error(msg);
  }
  const parsed = parseScheduleProposal(data);
  if (!parsed) throw new Error(t('agents.tasksPanel.scheduleParseError'));
  return parsed;
}

export async function createAgentSchedule(input: {
  rule: string;
  timezone: string;
  kind: 'brief' | 'task';
  prompt?: string;
  title?: string;
  enabled?: boolean;
}): Promise<AgentSchedule> {
  const body: Record<string, unknown> = {
    rule: input.rule,
    timezone: input.timezone,
    kind: input.kind,
    enabled: input.enabled ?? true,
  };
  if (input.prompt) body.prompt = input.prompt;
  if (input.title) body.title = input.title;
  const res = await apiFetch('/api/agents/schedules', {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify(body),
  });
  const data = await readJson(res);
  if (!res.ok) {
    const msg = typeof data?.error === 'string' && data.error ? data.error : t('agents.tasksPanel.scheduleSaveError');
    throw new Error(msg);
  }
  const sched = parseSchedule(data?.schedule);
  if (!sched) throw new Error(t('agents.tasksPanel.scheduleSaveError'));
  return sched;
}

export async function setAgentScheduleEnabled(id: string, enabled: boolean): Promise<AgentSchedule> {
  const action = enabled ? 'resume' : 'pause';
  const res = await apiFetch(`/api/agents/schedules/${encodeURIComponent(id)}/${action}`, {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({}),
  });
  const data = await readJson(res);
  if (!res.ok) {
    const msg = typeof data?.error === 'string' && data.error ? data.error : t('agents.tasksPanel.scheduleUpdateError');
    throw new Error(msg);
  }
  const sched = parseSchedule(data?.schedule);
  if (!sched) throw new Error(t('agents.tasksPanel.scheduleUpdateError'));
  return sched;
}

export async function deleteAgentSchedule(id: string): Promise<void> {
  const res = await apiFetch(`/api/agents/schedules/${encodeURIComponent(id)}`, { method: 'DELETE' });
  const data = await readJson(res);
  if (!res.ok) {
    const msg = typeof data?.error === 'string' && data.error ? data.error : t('agents.tasksPanel.scheduleUpdateError');
    throw new Error(msg);
  }
}
