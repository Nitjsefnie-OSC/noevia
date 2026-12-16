// Pure helpers for D6 RunDetail: defensive parsing for GET /api/agents/runs/{id},
// GET /api/agents/runs/{id}/outputs, POST /api/agents/runs/{id}/steer, step progress
// summaries, safe download URLs, and defense-in-depth client redaction / Diary hiding.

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

const SENSITIVE_KEY_RE = /^(api[_-]?key|x-api-key|access_token|refresh_token|auth_token|id_token|token|password|passwd|secret|client_secret|private_key|authorization|cookie|set-cookie)$/i;
const SECRET_PREFIX_RE = /^(sk-[a-zA-Z0-9_-]{7,}|gh[pous]_[a-zA-Z0-9]{6,}|github_pat_[a-zA-Z0-9_]{6,}|xox[bpas]-[a-zA-Z0-9-]{6,}|AKIA[0-9A-Z]{16}|ngr1\.[^\s,;]+)$/;

function touchesDiary(tool: string | null, arg: string | null): boolean {
  const t = (tool ?? '').toLowerCase();
  if (t.includes('diary')) return true;
  const a = (arg ?? '').toLowerCase();
  return (
    a.includes('/var/lib/noevia-diary')
    || a.includes('noevia-diary')
    || a.includes('diaryro')
    || a.includes('diary_entry')
    || a.includes('diary-entry')
  );
}

function stripTrimPunct(s: string): string {
  return s.replace(/^["'{[(),;]+|["'}\]),;]+$/g, '');
}

/** Client-side defense-in-depth redaction mirroring server-side `redact_tool_arg`. */
export function redactClientToolDisplay(
  tool: string | null,
  arg: string | null,
  diaryHidden = false,
): { tool: string; arg: string | null; diaryHidden: boolean } {
  if (diaryHidden || touchesDiary(tool, arg)) {
    return {
      tool: DIARY_HIDDEN_PLACEHOLDER,
      arg: DIARY_HIDDEN_PLACEHOLDER,
      diaryHidden: true,
    };
  }
  const safeTool = (tool ?? 'tool').trim() || 'tool';
  if (!arg) return { tool: safeTool, arg: null, diaryHidden: false };
  if (arg.includes('-----BEGIN ') && arg.includes('PRIVATE KEY-----')) {
    return { tool: safeTool, arg: '[redacted]', diaryHidden: false };
  }
  const cleaned = arg.replace(/[\u0000-\u001F\u007F]/g, ' ');
  const out: string[] = [];
  let redactNext = false;
  for (const tok of cleaned.split(/\s+/).filter(Boolean)) {
    const bare = stripTrimPunct(tok).toLowerCase();
    if (bare === 'bearer' || bare === 'basic') {
      out.push(tok);
      redactNext = true;
      continue;
    }
    if (redactNext) {
      out.push('[redacted]');
      redactNext = false;
      continue;
    }
    const subParts: string[] = [];
    for (const seg of tok.split(',')) {
      const eq = seg.indexOf('=');
      if (eq > 0) {
        const k = seg.slice(0, eq);
        const v = seg.slice(eq + 1);
        if (SENSITIVE_KEY_RE.test(stripTrimPunct(k)) || SECRET_PREFIX_RE.test(stripTrimPunct(v))) {
          subParts.push(`${k}=[redacted]`);
          continue;
        }
      }
      const colon = seg.indexOf(':');
      if (colon > 0) {
        const k = seg.slice(0, colon);
        const v = seg.slice(colon + 1);
        if (SENSITIVE_KEY_RE.test(stripTrimPunct(k))) {
          if (!v) {
            subParts.push(`${k}:`);
            redactNext = true;
          } else {
            subParts.push(`${k}:[redacted]`);
          }
          continue;
        }
        if (SECRET_PREFIX_RE.test(stripTrimPunct(v))) {
          subParts.push(`${k}:[redacted]`);
          continue;
        }
      }
      if (SECRET_PREFIX_RE.test(stripTrimPunct(seg))) {
        subParts.push('[redacted]');
        continue;
      }
      subParts.push(seg);
    }
    out.push(subParts.join(','));
  }
  return { tool: safeTool, arg: out.join(' ').slice(0, 320), diaryHidden: false };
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

  const tools: RunToolItem[] = Array.isArray(o.tools)
    ? o.tools.flatMap((entry) => {
        if (!entry || typeof entry !== 'object') return [];
        const r = entry as Record<string, unknown>;
        const rawTool = typeof r.tool === 'string' ? r.tool : null;
        const rawArg = typeof r.arg === 'string' ? r.arg : null;
        const safe = redactClientToolDisplay(rawTool, rawArg, r.diaryHidden === true);
        return [{
          at: typeof r.at === 'number' && Number.isFinite(r.at) ? r.at : 0,
          tool: safe.tool,
          arg: safe.arg,
          ok: typeof r.ok === 'boolean' ? r.ok : null,
          diaryHidden: safe.diaryHidden,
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
