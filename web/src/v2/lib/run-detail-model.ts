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
export const MAX_STEER_CHARS = 2048;

const REDACT_SCAN_MAX_CHARS = 4096;
const SENSITIVE_KEY_RE = /^(api[_-]?key|apikey|x-api-key|access_token|refresh_token|auth_token|id_token|token|password|passwd|secret|client_secret|private_key|authorization|cookie|set-cookie)$/i;
const SECRET_PREFIX_RE = /^(sk-[a-zA-Z0-9_-]{7,}|gh[pous]_[a-zA-Z0-9]{6,}|github_pat_[a-zA-Z0-9_]{6,}|xox[bpas]-[a-zA-Z0-9-]{6,}|AKIA[0-9A-Z]{16}|ngr1\.[^\s,;]+)$/;

function touchesDiary(tool: string | null, arg: string | null): boolean {
  const t = (tool ?? '').slice(0, 256).toLowerCase();
  if (t.includes('diary')) return true;
  const a = (arg ?? '').slice(0, REDACT_SCAN_MAX_CHARS).toLowerCase();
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

function hasUnclosedQuote(v: string): string | null {
  if (v.length === 0) return null;
  const q = v[0];
  if (q !== '"' && q !== "'") return null;
  return v.indexOf(q, 1) === -1 ? q : null;
}

interface RedactState {
  redactNext: boolean;
  redactUntilQuote: string | null;
}

function redactKvAtom(atom: string, state: RedactState): string {
  const eq = atom.indexOf('=');
  if (eq > 0) {
    const k = atom.slice(0, eq);
    const v = atom.slice(eq + 1);
    const qIdx = k.indexOf('?');
    const kParam = qIdx >= 0 ? k.slice(qIdx + 1) : k;
    if (SENSITIVE_KEY_RE.test(stripTrimPunct(kParam)) || SECRET_PREFIX_RE.test(stripTrimPunct(v))) {
      const openQ = hasUnclosedQuote(v);
      if (openQ) state.redactUntilQuote = openQ;
      return `${k}=[redacted]`;
    }
  }
  const colon = atom.indexOf(':');
  if (colon > 0) {
    const k = atom.slice(0, colon);
    const v = atom.slice(colon + 1);
    if (SENSITIVE_KEY_RE.test(stripTrimPunct(k))) {
      const vLow = stripTrimPunct(v).toLowerCase();
      const openQ = hasUnclosedQuote(v);
      if (openQ) {
        state.redactUntilQuote = openQ;
        return `${k}:[redacted]`;
      }
      if (!v || vLow === 'bearer' || vLow === 'basic') {
        state.redactNext = true;
        return !v ? `${k}:` : `${k}:[redacted]`;
      }
      return `${k}:[redacted]`;
    }
    if (SECRET_PREFIX_RE.test(stripTrimPunct(v))) {
      return `${k}:[redacted]`;
    }
    if (v.includes(':') || v.includes('=')) {
      return `${k}:${redactKvAtom(v, state)}`;
    }
  }
  if (SECRET_PREFIX_RE.test(stripTrimPunct(atom))) {
    return '[redacted]';
  }
  return atom;
}

function redactPlainToken(tok: string, state: RedactState): string {
  const commaParts: string[] = [];
  for (const cseg of tok.split(',')) {
    const ampParts: string[] = [];
    for (const aseg of cseg.split('&')) {
      const semiParts: string[] = [];
      for (const sseg of aseg.split(';')) {
        semiParts.push(redactKvAtom(sseg, state));
      }
      ampParts.push(semiParts.join(';'));
    }
    commaParts.push(ampParts.join('&'));
  }
  return commaParts.join(',');
}

function redactPlainSegment(raw: string): string {
  if (raw.includes('-----BEGIN ') && raw.includes('PRIVATE KEY-----')) {
    return '[redacted]';
  }
  const cleaned = raw.replace(/[\u0000-\u001F\u007F]/g, ' ');
  const out: string[] = [];
  const state: RedactState = { redactNext: false, redactUntilQuote: null };
  for (const tok of cleaned.split(/\s+/).filter(Boolean)) {
    if (state.redactUntilQuote !== null) {
      const closeIdx = tok.indexOf(state.redactUntilQuote);
      if (closeIdx === -1) {
        continue;
      }
      state.redactUntilQuote = null;
      const tail = tok.slice(closeIdx + 1);
      if (tail && tail !== '}' && tail !== ']' && tail !== ',' && tail !== ';') {
        out.push(redactPlainToken(tail, state));
      }
      continue;
    }
    const bare = stripTrimPunct(tok).toLowerCase();
    if (bare === 'bearer' || bare === 'basic') {
      out.push(tok);
      state.redactNext = true;
      continue;
    }
    if (state.redactNext) {
      const suffix = tok.endsWith('"') ? '"' : '';
      out.push(`[redacted]${suffix}`);
      state.redactNext = false;
      continue;
    }
    out.push(redactPlainToken(tok, state));
  }
  return out.join(' ');
}

function redactJsonValue(val: unknown): unknown {
  if (Array.isArray(val)) {
    return val.map((item) => redactJsonValue(item));
  }
  if (val && typeof val === 'object') {
    const obj = val as Record<string, unknown>;
    const next: Record<string, unknown> = {};
    for (const [k, v] of Object.entries(obj)) {
      next[k] = SENSITIVE_KEY_RE.test(stripTrimPunct(k)) ? '[redacted]' : redactJsonValue(v);
    }
    return next;
  }
  if (typeof val === 'string') {
    return redactPlainSegment(val);
  }
  return val;
}

function findBalancedJsonEnd(s: string, start: number): number {
  const open = s[start];
  const close = open === '{' ? '}' : open === '[' ? ']' : '';
  if (!close) return -1;
  let depth = 0;
  let inStr = false;
  let escaped = false;
  for (let i = start; i < s.length; i += 1) {
    const ch = s[i];
    if (inStr) {
      if (escaped) escaped = false;
      else if (ch === '\\') escaped = true;
      else if (ch === '"') inStr = false;
      continue;
    }
    if (ch === '"') inStr = true;
    else if (ch === open) depth += 1;
    else if (ch === close) {
      depth -= 1;
      if (depth === 0) return i + 1;
    }
  }
  return -1;
}

/** Client-side defense-in-depth redaction mirroring server-side `redact_tool_arg`. */
export function redactClientToolDisplay(
  tool: string | null,
  arg: string | null,
  diaryHidden = false,
): { tool: string; arg: string | null; diaryHidden: boolean } {
  const boundedArg = arg === null ? null : arg.slice(0, REDACT_SCAN_MAX_CHARS);
  if (diaryHidden || touchesDiary(tool, boundedArg)) {
    return {
      tool: DIARY_HIDDEN_PLACEHOLDER,
      arg: DIARY_HIDDEN_PLACEHOLDER,
      diaryHidden: true,
    };
  }
  const safeTool = (tool ?? 'tool').trim() || 'tool';
  if (!boundedArg) return { tool: safeTool, arg: null, diaryHidden: false };
  if (boundedArg.includes('-----BEGIN ') && boundedArg.includes('PRIVATE KEY-----')) {
    return { tool: safeTool, arg: '[redacted]', diaryHidden: false };
  }
  const trimmed = boundedArg.trim();
  if (trimmed.startsWith('{') || trimmed.startsWith('[')) {
    try {
      const parsed: unknown = JSON.parse(trimmed);
      return {
        tool: safeTool,
        arg: JSON.stringify(redactJsonValue(parsed)).slice(0, 320),
        diaryHidden: false,
      };
    } catch {
      // Fall through to embedded JSON / plain-text scanning.
    }
  }
  const chunks: string[] = [];
  let cursor = 0;
  while (cursor < boundedArg.length) {
    let pos = -1;
    for (let i = cursor; i < boundedArg.length; i += 1) {
      if (boundedArg[i] === '{' || boundedArg[i] === '[') {
        pos = i;
        break;
      }
    }
    if (pos === -1) {
      const tail = boundedArg.slice(cursor).trim();
      if (tail) chunks.push(redactPlainSegment(tail));
      break;
    }
    const end = findBalancedJsonEnd(boundedArg, pos);
    if (end !== -1) {
      try {
        const parsed: unknown = JSON.parse(boundedArg.slice(pos, end));
        const prefix = boundedArg.slice(cursor, pos).trim();
        if (prefix) chunks.push(redactPlainSegment(prefix));
        chunks.push(JSON.stringify(redactJsonValue(parsed)));
        cursor = end;
        continue;
      } catch {
        // Not valid JSON at pos; advance one char.
      }
    }
    const seg = boundedArg.slice(cursor, pos + 1).trim();
    if (seg) chunks.push(redactPlainSegment(seg));
    cursor = pos + 1;
  }
  return { tool: safeTool, arg: chunks.join(' ').trim().slice(0, 320), diaryHidden: false };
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
