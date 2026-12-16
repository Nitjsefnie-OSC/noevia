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

const REDACT_SCAN_MAX_BYTES = 4096;
const MAX_JSON_DEPTH = 4;
const MAX_DISPLAY_CHARS = 320;
const MAX_ARRAY_ITEMS = 6;

const SAFE_KEYS = new Set([
  'action', 'category', 'channel', 'channel_id', 'channelid', 'count', 'days', 'dir',
  'file', 'filename', 'format', 'from', 'hours', 'id', 'kind', 'lang', 'language',
  'limit', 'locale', 'max', 'method', 'min', 'mode', 'model', 'name', 'offset', 'order',
  'page', 'page_id', 'pageid', 'path', 'q', 'query', 'run_id', 'runid', 'scope', 'since',
  'sort', 'space_id', 'spaceid', 'status', 'title', 'to', 'type', 'until', 'uri', 'url',
]);

const URL_KEYS = new Set(['url', 'uri']);

const DIARY_ARG_NEEDLES = [
  '/var/lib/noevia-diary',
  'noevia-diary',
  'diaryro',
  'diary_entry',
  'diary-entry',
];

function utf8ByteLength(s: string): number {
  let bytes = 0;
  for (let i = 0; i < s.length; i += 1) {
    const c = s.charCodeAt(i);
    if (c < 0x80) bytes += 1;
    else if (c < 0x800) bytes += 2;
    else if (c >= 0xd800 && c <= 0xdbff && i + 1 < s.length) {
      const next = s.charCodeAt(i + 1);
      if (next >= 0xdc00 && next <= 0xdfff) {
        bytes += 4;
        i += 1;
      } else {
        bytes += 3;
      }
    } else {
      bytes += 3;
    }
  }
  return bytes;
}

function unicodeScalarCount(s: string): number {
  let count = 0;
  for (let i = 0; i < s.length; i += 1) {
    const c = s.charCodeAt(i);
    if (c >= 0xd800 && c <= 0xdbff && i + 1 < s.length) {
      const next = s.charCodeAt(i + 1);
      if (next >= 0xdc00 && next <= 0xdfff) i += 1;
    }
    count += 1;
  }
  return count;
}

function asciiLowerCode(code: number): number {
  return code >= 65 && code <= 90 ? code + 32 : code;
}

/** Bounded, zero-allocation ASCII case-insensitive substring scan. */
function containsAsciiCiBounded(haystack: string, needleLower: string, maxBytes: number): boolean {
  const nLen = needleLower.length;
  if (nLen === 0) return true;
  // Determine max UTF-16 index within maxBytes UTF-8 bytes
  let limit = haystack.length;
  if (maxBytes < haystack.length * 3) {
    let bytes = 0;
    let idx = 0;
    while (idx < haystack.length) {
      const c = haystack.charCodeAt(idx);
      let stepBytes = 1;
      let stepIdx = 1;
      if (c < 0x80) stepBytes = 1;
      else if (c < 0x800) stepBytes = 2;
      else if (c >= 0xd800 && c <= 0xdbff && idx + 1 < haystack.length) {
        const next = haystack.charCodeAt(idx + 1);
        if (next >= 0xdc00 && next <= 0xdfff) {
          stepBytes = 4;
          stepIdx = 2;
        } else {
          stepBytes = 3;
        }
      } else {
        stepBytes = 3;
      }
      if (bytes + stepBytes > maxBytes) break;
      bytes += stepBytes;
      idx += stepIdx;
    }
    limit = idx;
  }
  if (limit < nLen) return false;
  for (let i = 0; i <= limit - nLen; i += 1) {
    let match = true;
    for (let j = 0; j < nLen; j += 1) {
      if (asciiLowerCode(haystack.charCodeAt(i + j)) !== needleLower.charCodeAt(j)) {
        match = false;
        break;
      }
    }
    if (match) return true;
  }
  return false;
}

function touchesDiary(tool: string | null, arg: string | null): boolean {
  if (tool && containsAsciiCiBounded(tool, 'diary', 256)) return true;
  if (!arg) return false;
  for (const needle of DIARY_ARG_NEEDLES) {
    if (containsAsciiCiBounded(arg, needle, REDACT_SCAN_MAX_BYTES)) return true;
  }
  return false;
}

function isHexChar(ch: string): boolean {
  const c = ch.charCodeAt(0);
  return (c >= 48 && c <= 57) || (c >= 65 && c <= 70) || (c >= 97 && c <= 102);
}

function containsPercentEncoded(s: string): boolean {
  for (let i = 0; i + 2 < s.length; i += 1) {
    if (s[i] === '%' && isHexChar(s[i + 1]) && isHexChar(s[i + 2])) return true;
  }
  return false;
}

function isTokenRunChar(code: number): boolean {
  return (
    (code >= 48 && code <= 57) // 0-9
    || (code >= 65 && code <= 90) // A-Z
    || (code >= 97 && code <= 122) // a-z
    || code === 95 // _
    || code === 43 // +
    || code === 47 // /
    || code === 61 // =
    || code === 45 // -
  );
}

function isUrlTokenSegChar(code: number): boolean {
  return (
    (code >= 48 && code <= 57)
    || (code >= 65 && code <= 90)
    || (code >= 97 && code <= 122)
    || code === 95 // _
    || code === 45 // -
  );
}

function isTokenLikePathSegment(seg: string): boolean {
  if (seg.length < 20) return false;
  for (let i = 0; i < seg.length; i += 1) {
    if (!isUrlTokenSegChar(seg.charCodeAt(i))) return false;
  }
  return true;
}

function hasKnownSecretPrefix(tok: string): boolean {
  const low = tok.toLowerCase();
  if (tok.startsWith('AKIA') && tok.length > 4) return true;
  if (low.startsWith('sk-') && tok.length > 3) return true;
  if (low.startsWith('ghp_') && tok.length > 4) return true;
  if (low.startsWith('gho_') && tok.length > 4) return true;
  if (low.startsWith('ghu_') && tok.length > 4) return true;
  if (low.startsWith('ghs_') && tok.length > 4) return true;
  if (low.startsWith('github_pat_') && tok.length > 11) return true;
  if (low.startsWith('ngr1.') && tok.length > 5) return true;
  if (low.startsWith('xox') && tok.length > 4 && (low[3] === 'b' || low[3] === 'p' || low[3] === 'a' || low[3] === 's' || low[3] === 'r') && low[4] === '-') return true;
  return false;
}

/** Final belt-and-braces pass (Rule 4): PEM, Bearer/Basic + anything, known prefixes, %-encoded runs, >=20-char [A-Za-z0-9_+/=-] runs. */
export function beltAndBracesScrub(raw: string): string {
  const cleaned = raw.replace(/[\u0000-\u001F\u007F]/g, ' ');
  if (containsAsciiCiBounded(cleaned, '-----begin ', cleaned.length) && containsAsciiCiBounded(cleaned, 'private key-----', cleaned.length)) {
    return '[redacted]';
  }
  // Bearer / Basic followed by anything (space, :, =, %20, etc.) -> [redacted]
  const bearerReplaced = cleaned.replace(/(^|[^A-Za-z0-9_])(bearer|basic)(?:[\s:=]+|%20).*$/i, '$1[redacted]');
  // Token-level pass for known prefixes and %-encoded runs
  const parts = bearerReplaced.split(/(\s+)/);
  const scrubbedTokens = parts.map((part) => {
    if (!part || /^\s+$/.test(part)) return part;
    if (part === '[redacted]' || part === '[hidden]') return part;
    if (containsPercentEncoded(part)) return '[redacted]';
    const trimmed = part.replace(/^["'()[\]{},;]+|["'()[\]{},;]+$/g, '');
    if (hasKnownSecretPrefix(trimmed)) return '[redacted]';
    // Replace any contiguous >=20-char run of [A-Za-z0-9_+/=-] inside the token
    let out = '';
    let i = 0;
    while (i < part.length) {
      if (isTokenRunChar(part.charCodeAt(i))) {
        let j = i;
        while (j < part.length && isTokenRunChar(part.charCodeAt(j))) j += 1;
        if (j - i >= 20) {
          out += '[redacted]';
        } else {
          out += part.slice(i, j);
        }
        i = j;
      } else {
        out += part[i];
        i += 1;
      }
    }
    return out;
  });
  return scrubbedTokens.join('');
}

/** Sanitize URL to scheme://host[/safe-segments], stripping userinfo, query, fragment, `=`, `%`, `+`, prefixes, and >=20-char token segments. */
function sanitizeUrlDisplay(raw: string): string {
  const cleaned = raw.replace(/[\u0000-\u001F\u007F]/g, '').trim();
  const low = cleaned.toLowerCase();
  let scheme = '';
  let rest = '';
  if (low.startsWith('https://')) {
    scheme = 'https';
    rest = cleaned.slice(8);
  } else if (low.startsWith('http://')) {
    scheme = 'http';
    rest = cleaned.slice(7);
  } else {
    return '[hidden]';
  }
  // Strip fragment then query
  const hashIdx = rest.indexOf('#');
  if (hashIdx >= 0) rest = rest.slice(0, hashIdx);
  const qIdx = rest.indexOf('?');
  if (qIdx >= 0) rest = rest.slice(0, qIdx);

  const slashIdx = rest.indexOf('/');
  let authority = slashIdx >= 0 ? rest.slice(0, slashIdx) : rest;
  const pathPart = slashIdx >= 0 ? rest.slice(slashIdx + 1) : '';

  // Strip userinfo@
  const atIdx = authority.lastIndexOf('@');
  if (atIdx >= 0) authority = authority.slice(atIdx + 1);
  if (!authority || /[\s"'=<>%]/.test(authority)) return '[hidden]';

  const kept: string[] = [];
  if (pathPart) {
    for (const seg of pathPart.split('/')) {
      if (!seg) continue;
      if (seg.includes('=') || seg.includes('+') || containsPercentEncoded(seg)) continue;
      if (isTokenLikePathSegment(seg)) continue;
      if (hasKnownSecretPrefix(seg)) continue;
      if (beltAndBracesScrub(seg) !== seg) continue;
      kept.push(seg);
    }
  }
  return kept.length > 0 ? `${scheme}://${authority}/${kept.join('/')}` : `${scheme}://${authority}`;
}

function joinUnitsBounded(units: readonly string[], maxChars: number): string {
  let out = '';
  let outLen = 0;
  let truncated = false;
  for (let idx = 0; idx < units.length; idx += 1) {
    const unit = units[idx];
    const unitLen = unicodeScalarCount(unit);
    const sepLen = outLen === 0 ? 0 : 2;
    const hasMore = idx + 1 < units.length;
    const reserve = hasMore ? 3 : 0; // ", …"
    if (outLen + sepLen + unitLen + reserve <= maxChars) {
      if (outLen > 0) {
        out += ', ';
        outLen += 2;
      }
      out += unit;
      outLen += unitLen;
    } else {
      truncated = true;
      break;
    }
  }
  if (truncated) {
    return outLen === 0 ? '…' : `${out}, …`;
  }
  return out;
}

function tryParseJsonString(raw: string): { ok: true; value: unknown } | { ok: false } {
  const t = raw.trim();
  if (!t.startsWith('{') && !t.startsWith('[')) return { ok: false };
  try {
    return { ok: true, value: JSON.parse(t) };
  } catch {
    return { ok: false };
  }
}

function formatSafeString(raw: string, depth: number): string {
  const cleaned = raw.replace(/[\u0000-\u001F\u007F]/g, ' ').trim();
  if (!cleaned) return '';
  if (cleaned.includes('{') || cleaned.includes('[')) {
    const direct = tryParseJsonString(cleaned);
    if (direct.ok) {
      return depth + 1 >= MAX_JSON_DEPTH ? '[hidden]' : formatJsonValue(direct.value, depth + 1, true);
    }
    if (cleaned.includes('\\"')) {
      const unescaped = cleaned.replace(/\\\\/g, '\\').replace(/\\"/g, '"');
      const second = tryParseJsonString(unescaped);
      if (second.ok) {
        return depth + 1 >= MAX_JSON_DEPTH ? '[hidden]' : formatJsonValue(second.value, depth + 1, true);
      }
    }
    return '[hidden]';
  }
  const low = cleaned.toLowerCase();
  if ((low.startsWith('http://') || low.startsWith('https://')) && !/\s/.test(cleaned)) {
    return sanitizeUrlDisplay(cleaned);
  }
  return beltAndBracesScrub(cleaned);
}

function formatJsonObject(obj: Record<string, unknown>, depth: number, wrapBraces: boolean): string {
  if (depth >= MAX_JSON_DEPTH) return '[hidden]';
  const keys = Object.keys(obj).sort();
  const units: string[] = [];
  for (const k of keys) {
    const cleanKey = beltAndBracesScrub(k.replace(/[\u0000-\u001F\u007F]/g, ' ').trim());
    const safeKey = cleanKey.length > 0 && cleanKey.length <= 48 ? cleanKey : '[hidden]';
    const v = obj[k];
    const kLow = k.toLowerCase();
    let formattedVal: string;
    if (v !== null && typeof v === 'object' && !Array.isArray(v)) {
      formattedVal = depth + 1 >= MAX_JSON_DEPTH
        ? '[hidden]'
        : formatJsonObject(v as Record<string, unknown>, depth + 1, true);
    } else if (SAFE_KEYS.has(kLow)) {
      if (typeof v === 'string') {
        formattedVal = URL_KEYS.has(kLow) ? sanitizeUrlDisplay(v) : formatSafeString(v, depth);
      } else if (typeof v === 'number' || typeof v === 'boolean' || v === null) {
        formattedVal = String(v);
      } else if (Array.isArray(v)) {
        formattedVal = depth + 1 >= MAX_JSON_DEPTH ? '[hidden]' : formatJsonArray(v, depth + 1);
      } else {
        formattedVal = '[hidden]';
      }
    } else {
      formattedVal = '[hidden]';
    }
    units.push(`${safeKey}: ${formattedVal}`);
  }
  const budget = wrapBraces ? MAX_DISPLAY_CHARS - 2 : MAX_DISPLAY_CHARS;
  const joined = joinUnitsBounded(units, budget);
  return wrapBraces ? `{${joined}}` : joined;
}

function formatJsonArray(arr: unknown[], depth: number): string {
  if (depth >= MAX_JSON_DEPTH) return '[hidden]';
  const units: string[] = [];
  const cap = Math.min(arr.length, MAX_ARRAY_ITEMS);
  for (let i = 0; i < cap; i += 1) {
    const item = arr[i];
    if (item === null || typeof item === 'number' || typeof item === 'boolean') {
      units.push(String(item));
    } else if (typeof item === 'string') {
      units.push(formatSafeString(item, depth));
    } else if (Array.isArray(item)) {
      units.push(depth + 1 >= MAX_JSON_DEPTH ? '[hidden]' : formatJsonArray(item, depth + 1));
    } else if (typeof item === 'object') {
      units.push(depth + 1 >= MAX_JSON_DEPTH ? '[hidden]' : formatJsonObject(item as Record<string, unknown>, depth + 1, true));
    } else {
      units.push('[hidden]');
    }
  }
  if (arr.length > MAX_ARRAY_ITEMS) units.push('…');
  return `[${joinUnitsBounded(units, MAX_DISPLAY_CHARS - 2)}]`;
}

function formatJsonValue(val: unknown, depth: number, wrapObjectBraces: boolean): string {
  if (val !== null && typeof val === 'object') {
    if (Array.isArray(val)) return formatJsonArray(val, depth);
    return formatJsonObject(val as Record<string, unknown>, depth, wrapObjectBraces);
  }
  if (typeof val === 'string') return formatSafeString(val, depth);
  if (typeof val === 'number' || typeof val === 'boolean' || val === null) return String(val);
  return '[hidden]';
}

function allowlistedToolSummary(tool: string | null, raw: string): string | null {
  if (tool === 'runs.finished' && /^\d{1,6} runs$/.test(raw)) {
    return raw;
  }
  return null;
}

/** Client-side allowlist display & redaction mirroring server-side `redact_tool_arg` byte-for-byte. */
export function redactClientToolDisplay(
  tool: string | null,
  arg: string | null,
  diaryHidden = false,
  alreadyRedacted = false,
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

  // Server-redacted display strings still get a final belt-and-braces + URL defense-in-depth scrub.
  if (alreadyRedacted) {
    if (utf8ByteLength(arg) > REDACT_SCAN_MAX_BYTES) {
      return { tool: safeTool, arg: `argument hidden (${unicodeScalarCount(arg)} chars)`, diaryHidden: false };
    }
    const scrubbedUnits = arg.split(', ').map((unit) => {
      const m = /^(url|uri):\s+(https?:\/\/\S+)$/i.exec(unit);
      if (m) return `${m[1]}: ${sanitizeUrlDisplay(m[2])}`;
      return beltAndBracesScrub(unit);
    });
    return { tool: safeTool, arg: scrubbedUnits.join(', '), diaryHidden: false };
  }

  // Oversized args (> 4 KiB) are never sliced or parsed to avoid boundary-cut secret/Diary leaks.
  if (utf8ByteLength(arg) > REDACT_SCAN_MAX_BYTES) {
    return { tool: safeTool, arg: `argument hidden (${unicodeScalarCount(arg)} chars)`, diaryHidden: false };
  }

  const parsed = tryParseJsonString(arg);
  if (parsed.ok) {
    const formatted = formatJsonValue(parsed.value, 0, false);
    return { tool: safeTool, arg: formatted, diaryHidden: false };
  }

  const summary = allowlistedToolSummary(safeTool, arg);
  if (summary !== null) {
    return { tool: safeTool, arg: summary, diaryHidden: false };
  }

  return {
    tool: safeTool,
    arg: `argument hidden (${unicodeScalarCount(arg)} chars)`,
    diaryHidden: false,
  };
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
        const safe = redactClientToolDisplay(rawTool, rawArg, r.diaryHidden === true, r.redacted === true);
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
