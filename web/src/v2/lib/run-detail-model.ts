// Pure helpers for D6 RunDetail: defensive parsing for GET /api/agents/runs/{id},
// GET /api/agents/runs/{id}/outputs, POST /api/agents/runs/{id}/steer, step progress
// summaries, safe download URLs, and cosmetic presentation of server-redacted tool args.
// Note: the server (`agents_routes::redact_tool_entry`) is the single source of truth for
// tool-arg redaction and Diary hiding; the client never re-parses or mutates raw tool args.

export type RunStepState = 'done' | 'running' | 'failed' | 'pending';

export interface RunStepItem {
  id: string;
  label: string;
  state: RunStepState;
}

export interface RunToolItem {
  at: number;
  tool: string;
  arg: string | null;
  ok: boolean | null;
  diaryHidden: boolean;
}

export interface RunOutputArtifact {
  id: string;
  name: string;
  title: string;
  mimeType: string;
  bytes: number;
  excerpt: string;
  createdAt: number;
}

export interface RunSteerItem {
  id: string;
  channel: string;
  runId: string;
  instruction: string;
  createdAt: number;
  appliedAt: number | null;
}

export interface RunAttachmentItem {
  name: string;
  bytes: number;
}

export interface RunDetailPayload {
  id: string;
  title: string;
  channel: string;
  kind: string;
  state: string;
  model: string | null;
  errorCode: string | null;
  reason: string | null;
  archived: boolean;
  steps: RunStepItem[];
  tools: RunToolItem[];
  steerable: boolean;
  steers: RunSteerItem[];
  outputs: RunOutputArtifact[];
  attachments: RunAttachmentItem[];
  channelIsolated: boolean;
}

export type RunSteerResponse =
  | { steerable: true; steer: RunSteerItem }
  | { steerable: false; reason: 'past_steerable_point' | 'not_active' | 'not_steerable' | 'unknown' };

export const DIARY_HIDDEN_PLACEHOLDER = 'Diary (hidden)';
export const MAX_STEER_CHARS = 2048;

const HIDDEN_FIELDS_KEY_RE = /^\[\d+ hidden fields?\]$/;

/**
 * Purely cosmetic pretty-printer over the server's canonical redacted JSON object string.
 * If `arg` is not a plain JSON object or cannot be formatted safely, returns the server string as-is.
 */
export function formatRedactedArgForDisplay(arg: string | null): string | null {
  if (!arg) return null;
  if (!arg.startsWith('{') || !arg.endsWith('}')) return arg;
  try {
    const parsed: unknown = JSON.parse(arg);
    if (!parsed || typeof parsed !== 'object' || Array.isArray(parsed)) return arg;
    const formatVal = (v: unknown): string | null => {
      if (v === null) return 'null';
      if (typeof v === 'string') return v;
      if (typeof v === 'number' || typeof v === 'boolean') return String(v);
      if (Array.isArray(v)) {
        const elems: string[] = [];
        for (const item of v) {
          const s = formatVal(item);
          if (s === null) return null;
          elems.push(s);
        }
        return `[${elems.join(', ')}]`;
      }
      if (typeof v === 'object') {
        const subParts: string[] = [];
        for (const [sk, sv] of Object.entries(v as Record<string, unknown>)) {
          if (sk === '…' && sv === '…') {
            subParts.push('…');
          } else if (HIDDEN_FIELDS_KEY_RE.test(sk) && sv === '[hidden]') {
            subParts.push(sk);
          } else {
            const fs = formatVal(sv);
            if (fs === null) return null;
            subParts.push(`${sk}: ${fs}`);
          }
        }
        return `{${subParts.join(', ')}}`;
      }
      return null;
    };
    const parts: string[] = [];
    for (const [k, v] of Object.entries(parsed as Record<string, unknown>)) {
      if (k === '…' && v === '…') {
        parts.push('…');
      } else if (HIDDEN_FIELDS_KEY_RE.test(k) && v === '[hidden]') {
        parts.push(k);
      } else {
        const fv = formatVal(v);
        if (fv === null) return arg;
        parts.push(`${k}: ${fv}`);
      }
    }
    return parts.length > 0 ? parts.join(', ') : arg;
  } catch {
    return arg;
  }
}

export function parseRunOutputs(raw: unknown): RunOutputArtifact[] {
  const list = Array.isArray(raw)
    ? raw
    : raw && typeof raw === 'object' && Array.isArray((raw as { outputs?: unknown }).outputs)
      ? (raw as { outputs: unknown[] }).outputs
      : [];
  const out: RunOutputArtifact[] = [];
  for (const item of list) {
    if (!item || typeof item !== 'object') continue;
    const o = item as Record<string, unknown>;
    const name = typeof o.name === 'string' && o.name.trim() ? o.name.trim() : '';
    if (!name) continue;
    out.push({
      id: typeof o.id === 'string' && o.id ? o.id : name,
      name,
      title: typeof o.title === 'string' && o.title.trim() ? o.title.trim() : name,
      mimeType: typeof o.mimeType === 'string' && o.mimeType ? o.mimeType : 'text/plain',
      bytes: typeof o.bytes === 'number' && Number.isFinite(o.bytes) && o.bytes >= 0 ? o.bytes : 0,
      excerpt: typeof o.excerpt === 'string' ? o.excerpt : '',
      createdAt: typeof o.createdAt === 'number' && Number.isFinite(o.createdAt) ? o.createdAt : 0,
    });
  }
  return out;
}

function parseSteerItem(raw: unknown, fallbackRunId: string): RunSteerItem | null {
  if (!raw || typeof raw !== 'object') return null;
  const o = raw as Record<string, unknown>;
  const id = typeof o.id === 'string' && o.id ? o.id : '';
  const instruction = typeof o.instruction === 'string' ? o.instruction : '';
  if (!id || !instruction) return null;
  return {
    id,
    channel: typeof o.channel === 'string' ? o.channel : 'tasks',
    runId: typeof o.runId === 'string' && o.runId ? o.runId : fallbackRunId,
    instruction,
    createdAt: typeof o.createdAt === 'number' && Number.isFinite(o.createdAt) ? o.createdAt : 0,
    appliedAt: typeof o.appliedAt === 'number' && Number.isFinite(o.appliedAt) ? o.appliedAt : null,
  };
}

export function parseRunDetail(raw: unknown): RunDetailPayload | null {
  if (!raw || typeof raw !== 'object') return null;
  const o = raw as Record<string, unknown>;
  const id = typeof o.id === 'string' && o.id ? o.id : '';
  if (!id) return null;

  const steps: RunStepItem[] = Array.isArray(o.steps)
    ? o.steps.flatMap((s) => {
        if (!s || typeof s !== 'object') return [];
        const r = s as Record<string, unknown>;
        const sid = typeof r.id === 'string' ? r.id : '';
        const label = typeof r.label === 'string' ? r.label : sid;
        const st = r.state === 'done' || r.state === 'running' || r.state === 'failed' ? r.state : 'pending';
        return sid ? [{ id: sid, label, state: st }] : [];
      })
    : [];

  // Server is the single source of truth for redaction & Diary hiding: preserve strings verbatim.
  const tools: RunToolItem[] = Array.isArray(o.tools)
    ? o.tools.flatMap((entry) => {
        if (!entry || typeof entry !== 'object') return [];
        const r = entry as Record<string, unknown>;
        const diaryHidden = r.diaryHidden === true;
        const rawTool = typeof r.tool === 'string' && r.tool ? r.tool : 'tool';
        const rawArg = typeof r.arg === 'string' && r.arg ? r.arg : null;
        return [{
          at: typeof r.at === 'number' && Number.isFinite(r.at) ? r.at : 0,
          tool: diaryHidden ? DIARY_HIDDEN_PLACEHOLDER : rawTool,
          arg: diaryHidden ? DIARY_HIDDEN_PLACEHOLDER : rawArg,
          ok: typeof r.ok === 'boolean' ? r.ok : null,
          diaryHidden,
        }];
      })
    : [];

  const steers: RunSteerItem[] = Array.isArray(o.steers)
    ? o.steers.flatMap((s) => {
        const parsed = parseSteerItem(s, id);
        return parsed ? [parsed] : [];
      })
    : [];

  const attachments: RunAttachmentItem[] = Array.isArray(o.attachments)
    ? o.attachments.flatMap((a) => {
        if (!a || typeof a !== 'object') return [];
        const r = a as Record<string, unknown>;
        return typeof r.name === 'string' && typeof r.bytes === 'number'
          ? [{ name: r.name, bytes: r.bytes }]
          : [];
      })
    : [];

  const taskObj = o.task && typeof o.task === 'object' ? (o.task as Record<string, unknown>) : null;
  const channelIsolated = Boolean(taskObj && taskObj.channelContext && typeof taskObj.channelContext === 'object');

  return {
    id,
    title: typeof o.title === 'string' ? o.title : '',
    channel: typeof o.channel === 'string' ? o.channel : '',
    kind: typeof o.kind === 'string' ? o.kind : 'task',
    state: typeof o.state === 'string' ? o.state : 'queued',
    model: typeof o.model === 'string' && o.model ? o.model : null,
    errorCode: typeof o.errorCode === 'string' && o.errorCode ? o.errorCode : null,
    reason: typeof o.reason === 'string' && o.reason ? o.reason : null,
    archived: o.archived === true,
    steps,
    tools,
    steerable: o.steerable === true,
    steers,
    outputs: parseRunOutputs(o.outputs),
    attachments,
    channelIsolated,
  };
}

export function parseRunSteerResponse(raw: unknown, fallbackRunId: string): RunSteerResponse {
  if (raw && typeof raw === 'object') {
    const o = raw as Record<string, unknown>;
    if (o.steerable === true) {
      const steer = parseSteerItem(o.steer, fallbackRunId);
      if (steer) return { steerable: true, steer };
    }
    const r = o.reason;
    if (r === 'past_steerable_point' || r === 'not_active' || r === 'not_steerable') {
      return { steerable: false, reason: r };
    }
  }
  return { steerable: false, reason: 'unknown' };
}

export function runOutputDownloadUrl(runId: string, name: string): string {
  return `/api/agents/runs/${encodeURIComponent(runId)}/outputs/${encodeURIComponent(name)}`;
}

export function stepProgressSummary(steps: readonly RunStepItem[]): {
  done: number;
  total: number;
  activeLabel: string | null;
} {
  const total = steps.length;
  const done = steps.filter((s) => s.state === 'done').length;
  const active = steps.find((s) => s.state === 'running') ?? steps.find((s) => s.state === 'failed') ?? null;
  return { done, total, activeLabel: active?.label ?? null };
}
