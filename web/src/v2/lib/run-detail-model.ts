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
const PATH_KEYS = new Set(['path', 'file', 'filename', 'dir']);

const DIARY_ARG_NEEDLES = [
  '/var/lib/noevia-diary',
  'noevia-diary',
  'diaryro',
  'diary_entry',
  'diary-entry',
];

function asciiLowerCase(s: string): string {
  let out = '';
  for (let i = 0; i < s.length; i += 1) {
    const c = s.charCodeAt(i);
    out += c >= 65 && c <= 90 ? String.fromCharCode(c + 32) : s[i];
  }
  return out;
}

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

/** Bounded, zero-allocation ASCII case-insensitive substring scan using UTF-8 byte cap. */
function containsAsciiCiBounded(haystack: string, needleLower: string, maxBytes: number): boolean {
  const nLen = needleLower.length;
  if (nLen === 0) return true;
  let bytes = 0;
  let limit = 0;
  while (limit < haystack.length) {
    const c = haystack.charCodeAt(limit);
    let stepBytes = 1;
    let stepIdx = 1;
    if (c < 0x80) stepBytes = 1;
    else if (c < 0x800) stepBytes = 2;
    else if (c >= 0xd800 && c <= 0xdbff && limit + 1 < haystack.length) {
      const next = haystack.charCodeAt(limit + 1);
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
    limit += stepIdx;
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

function touchesDiaryText(s: string): boolean {
  for (const needle of DIARY_ARG_NEEDLES) {
    if (containsAsciiCiBounded(s, needle, REDACT_SCAN_MAX_BYTES)) return true;
  }
  return false;
}

function touchesDiary(tool: string | null, arg: string | null): boolean {
  if (tool && containsAsciiCiBounded(tool, 'diary', 256)) return true;
  if (!arg) return false;
  return touchesDiaryText(arg);
}

function jsonContainsDiary(val: unknown): boolean {
  if (typeof val === 'string') return touchesDiaryText(val);
  if (Array.isArray(val)) return val.some((item) => jsonContainsDiary(item));
  if (val !== null && typeof val === 'object') {
    for (const [k, v] of Object.entries(val as Record<string, unknown>)) {
      if (touchesDiaryText(k) || jsonContainsDiary(v)) return true;
    }
  }
  return false;
}

function containsPem(s: string): boolean {
  return (
    containsAsciiCiBounded(s, '-----begin', REDACT_SCAN_MAX_BYTES)
    && containsAsciiCiBounded(s, 'private key', REDACT_SCAN_MAX_BYTES)
  );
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
    (code >= 48 && code <= 57)
    || (code >= 65 && code <= 90)
    || (code >= 97 && code <= 122)
    || code === 95
    || code === 43
    || code === 47
    || code === 61
    || code === 45
  );
}

function isUrlTokenSegChar(code: number): boolean {
  return (
    (code >= 48 && code <= 57)
    || (code >= 65 && code <= 90)
    || (code >= 97 && code <= 122)
    || code === 95
    || code === 45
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
  if (tok.startsWith('AKIA') && tok.length > 4) return true;
  const low = asciiLowerCase(tok);
  if (low.startsWith('sk-') && tok.length > 3) return true;
  if (
    (low.startsWith('ghp_') || low.startsWith('gho_') || low.startsWith('ghu_') || low.startsWith('ghs_'))
    && tok.length > 4
  ) {
    return true;
  }
  if (low.startsWith('github_pat_') && tok.length > 11) return true;
  if (low.startsWith('ngr1.') && tok.length > 5) return true;
  if (
    low.startsWith('xox')
    && tok.length > 5
    && (low[3] === 'b' || low[3] === 'p' || low[3] === 'a' || low[3] === 's' || low[3] === 'r')
    && low[4] === '-'
  ) {
    return true;
  }
  return false;
}

/** Final belt-and-braces pass: PEM, Bearer/Basic + anything, known prefixes, %-encoded runs, >=20-char [A-Za-z0-9_+/=-] runs. */
export function beltAndBracesScrub(raw: string): string {
  const cleaned = raw.replace(/[\u0000-\u001F\u007F]/g, ' ');
  if (containsPem(cleaned)) return '[redacted]';
  const bearerReplaced = cleaned.replace(/(^|[^A-Za-z0-9_])(bearer|basic)(?:[\s:=]+|%20).*$/i, '$1[redacted]');
  const parts = bearerReplaced.split(/(\s+)/);
  const scrubbedTokens = parts.map((part) => {
    if (!part || /^\s+$/.test(part)) return part;
    if (part === '[redacted]' || part === '[hidden]') return part;
    if (containsPercentEncoded(part)) return '[redacted]';
    const trimmed = part.replace(/^["'()[\]{},;]+|["'()[\]{},;]+$/g, '');
    if (hasKnownSecretPrefix(trimmed)) return '[redacted]';
    let out = '';
    let i = 0;
    while (i < part.length) {
      if (isTokenRunChar(part.charCodeAt(i))) {
        let j = i;
        while (j < part.length && isTokenRunChar(part.charCodeAt(j))) j += 1;
        out += j - i >= 20 ? '[redacted]' : part.slice(i, j);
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

function isValidHostLabel(label: string): boolean {
  if (!label || label.length >= 20) return false;
  if (label.startsWith('-') || label.endsWith('-')) return false;
  if (!/^[A-Za-z0-9-]+$/.test(label)) return false;
  if (hasKnownSecretPrefix(label)) return false;
  return true;
}

function isSafePathSegment(seg: string): boolean {
  if (!seg) return false;
  if (seg.includes('=') || seg.includes('+') || containsPercentEncoded(seg)) return false;
  if (!/^[A-Za-z0-9._-]+$/.test(seg)) return false;
  if (isTokenLikePathSegment(seg) || hasKnownSecretPrefix(seg)) return false;
  if (beltAndBracesScrub(seg) !== seg) return false;
  return true;
}

/** Strict URL sanitizer using real WHATWG `URL` parser: http/https only, stripped userinfo/query/fragment, validated host labels & numeric port, per-segment path filtering. */
function sanitizeUrlDisplay(raw: string): string {
  if (/[\u0000-\u001F\u007F\\]/.test(raw)) return '[hidden]';
  const trimmed = raw.trim();
  const low = asciiLowerCase(trimmed);
  if (!low.startsWith('http://') && !low.startsWith('https://')) return '[hidden]';
  let parsed: URL;
  try {
    parsed = new URL(trimmed);
  } catch {
    return '[hidden]';
  }
  const scheme = parsed.protocol === 'https:' ? 'https' : parsed.protocol === 'http:' ? 'http' : '';
  if (!scheme) return '[hidden]';

  const host = parsed.hostname;
  if (!host) return '[hidden]';
  if (host.startsWith('[') && host.endsWith(']')) {
    // IPv6 literal: validate safe hex/colon/dot charset only
    const inner = host.slice(1, -1);
    if (!inner || !/^[0-9a-fA-F:.]+$/.test(inner)) return '[hidden]';
  } else {
    const labels = host.split('.');
    if (labels.some((lbl) => !isValidHostLabel(lbl))) return '[hidden]';
  }

  const port = parsed.port;
  if (port && !/^\d{1,5}$/.test(port)) return '[hidden]';

  const kept: string[] = [];
  for (const seg of parsed.pathname.split('/')) {
    if (!seg) continue;
    if (isSafePathSegment(seg)) kept.push(seg);
  }

  const authority = port ? `${host}:${port}` : host;
  return kept.length > 0 ? `${scheme}://${authority}/${kept.join('/')}` : `${scheme}://${authority}`;
}

/** Segment-by-segment path sanitizer: preserves normal long paths while dropping token-like, `=`, `%`, and secret-prefix segments. */
function sanitizePathDisplay(raw: string): string {
  if (/[\u0000-\u001F\u007F\\]/.test(raw)) return '[hidden]';
  const trimmed = raw.trim();
  if (!trimmed || containsPem(trimmed)) return '[hidden]';
  if (/[?#@:`\s]/.test(trimmed)) return '[hidden]';
  const leadingSlash = trimmed.startsWith('/');
  const kept: string[] = [];
  for (const seg of trimmed.split('/')) {
    if (!seg) continue;
    if (isSafePathSegment(seg)) kept.push(seg);
  }
  if (kept.length === 0) return '[hidden]';
  return (leadingSlash ? '/' : '') + kept.join('/');
}

const FREE_TEXT_CHAR_RE = /^[\p{L}0-9 .,\-_'?!]+$/u;

/** Strict free-text gate: allowed charset only, every word < 20 chars, no forbidden punctuation, no PEM, no known prefixes, no Bearer/Basic. */
function formatFreeTextDisplay(raw: string): string {
  const trimmed = raw.trim();
  if (!trimmed) return '';
  if (containsPem(trimmed)) return '[hidden]';
  if (!FREE_TEXT_CHAR_RE.test(trimmed)) return '[hidden]';
  if (beltAndBracesScrub(trimmed) !== trimmed) return '[hidden]';
  for (const word of trimmed.split(' ')) {
    if (!word) continue;
    if (unicodeScalarCount(word) >= 20) return '[hidden]';
    const bare = word.replace(/^[.,'?!]+|[.,'?!]+$/g, '');
    if (hasKnownSecretPrefix(bare)) return '[hidden]';
  }
  return trimmed;
}

function isSafeIdentifierKey(k: string): boolean {
  if (!k || k.length > 48) return false;
  if (!/^[A-Za-z0-9_.-]+$/.test(k)) return false;
  if (hasKnownSecretPrefix(k)) return false;
  if (beltAndBracesScrub(k) !== k) return false;
  return true;
}

function formatJsonObject(obj: Record<string, unknown>, depth: number, maxChars: number): string {
  if (depth >= MAX_JSON_DEPTH) return JSON.stringify('[hidden]');
  const keys = Object.keys(obj).sort();
  const entries: Array<[string, string]> = [];
  const seenKeys = new Set<string>();

  for (const k of keys) {
    const v = obj[k];
    if (k === '…' && v === '…') {
      if (!seenKeys.has('…')) {
        seenKeys.add('…');
        entries.push(['…', JSON.stringify('…')]);
      }
      continue;
    }
    const safeKey = isSafeIdentifierKey(k) ? k : '[hidden]';
    if (seenKeys.has(safeKey)) continue;
    seenKeys.add(safeKey);

    const kLow = asciiLowerCase(k);
    let valJson: string;
    if (v !== null && typeof v === 'object' && !Array.isArray(v)) {
      valJson = depth + 1 >= MAX_JSON_DEPTH
        ? JSON.stringify('[hidden]')
        : formatJsonObject(v as Record<string, unknown>, depth + 1, Math.max(32, maxChars - 16));
    } else if (safeKey !== '[hidden]' && SAFE_KEYS.has(kLow)) {
      if (typeof v === 'string') {
        const display = URL_KEYS.has(kLow)
          ? sanitizeUrlDisplay(v)
          : PATH_KEYS.has(kLow)
            ? sanitizePathDisplay(v)
            : formatFreeTextDisplay(v);
        valJson = JSON.stringify(display);
      } else if (typeof v === 'number' || typeof v === 'boolean' || v === null) {
        valJson = JSON.stringify(v);
      } else if (Array.isArray(v)) {
        valJson = depth + 1 >= MAX_JSON_DEPTH
          ? JSON.stringify('[hidden]')
          : formatJsonArray(v, depth + 1, kLow, Math.max(32, maxChars - 16));
      } else {
        valJson = JSON.stringify('[hidden]');
      }
    } else {
      valJson = JSON.stringify('[hidden]');
    }
    entries.push([safeKey, valJson]);
  }

  // Sort by emitted safeKey (with "…" always last) so f(f(x)) == f(x) even when raw keys remap to "[hidden]".
  entries.sort((a, b) => {
    if (a[0] === '…' && b[0] !== '…') return 1;
    if (b[0] === '…' && a[0] !== '…') return -1;
    return a[0] < b[0] ? -1 : a[0] > b[0] ? 1 : 0;
  });

  // Build valid JSON object keeping whole key:value units within maxChars; truncate with "…":"…"
  const ellipsisPair = '"…":"…"';
  const ellipsisLen = unicodeScalarCount(ellipsisPair);
  let body = '';
  let bodyLen = 0;
  let truncated = false;

  for (let idx = 0; idx < entries.length; idx += 1) {
    const [ek, ev] = entries[idx];
    const pair = `${JSON.stringify(ek)}:${ev}`;
    const pairLen = unicodeScalarCount(pair);
    const sepLen = bodyLen === 0 ? 0 : 1;
    const hasMore = idx + 1 < entries.length;
    const reserve = hasMore ? 1 + ellipsisLen : 0; // ,"…":"…"
    if (2 + bodyLen + sepLen + pairLen + reserve <= maxChars) {
      if (bodyLen > 0) {
        body += ',';
        bodyLen += 1;
      }
      body += pair;
      bodyLen += pairLen;
    } else {
      truncated = true;
      break;
    }
  }

  if (truncated) {
    if (bodyLen === 0) return `{${ellipsisPair}}`;
    return `{${body},${ellipsisPair}}`;
  }
  return `{${body}}`;
}

function formatJsonArray(arr: unknown[], depth: number, keyLower: string, maxChars: number): string {
  if (depth >= MAX_JSON_DEPTH) return JSON.stringify('[hidden]');
  const items: string[] = [];
  const cap = Math.min(arr.length, MAX_ARRAY_ITEMS);
  for (let i = 0; i < cap; i += 1) {
    const item = arr[i];
    if (item === '…') {
      items.push(JSON.stringify('…'));
    } else if (item === null || typeof item === 'number' || typeof item === 'boolean') {
      items.push(JSON.stringify(item));
    } else if (typeof item === 'string') {
      const display = URL_KEYS.has(keyLower)
        ? sanitizeUrlDisplay(item)
        : PATH_KEYS.has(keyLower)
          ? sanitizePathDisplay(item)
          : formatFreeTextDisplay(item);
      items.push(JSON.stringify(display));
    } else if (Array.isArray(item)) {
      items.push(depth + 1 >= MAX_JSON_DEPTH ? JSON.stringify('[hidden]') : formatJsonArray(item, depth + 1, keyLower, Math.max(24, maxChars - 8)));
    } else if (typeof item === 'object') {
      items.push(depth + 1 >= MAX_JSON_DEPTH ? JSON.stringify('[hidden]') : formatJsonObject(item as Record<string, unknown>, depth + 1, Math.max(24, maxChars - 8)));
    } else {
      items.push(JSON.stringify('[hidden]'));
    }
  }
  const hasOverflow = arr.length > MAX_ARRAY_ITEMS;
  const ell = JSON.stringify('…');
  const ellLen = unicodeScalarCount(ell);
  let body = '';
  let bodyLen = 0;
  let truncated = hasOverflow;
  for (let idx = 0; idx < items.length; idx += 1) {
    const it = items[idx];
    const itLen = unicodeScalarCount(it);
    const sepLen = bodyLen === 0 ? 0 : 1;
    const more = hasOverflow || idx + 1 < items.length;
    const reserve = more ? 1 + ellLen : 0;
    if (2 + bodyLen + sepLen + itLen + reserve <= maxChars) {
      if (bodyLen > 0) {
        body += ',';
        bodyLen += 1;
      }
      body += it;
      bodyLen += itLen;
    } else {
      truncated = true;
      break;
    }
  }
  if (truncated) {
    if (bodyLen === 0) return `[${ell}]`;
    return `[${body},${ell}]`;
  }
  return `[${body}]`;
}

function allowlistedToolSummary(tool: string | null, raw: string): string | null {
  if (tool === 'runs.finished' && /^\d{1,6} runs$/.test(raw)) return raw;
  if (/^argument hidden \(\d+ chars\)$/.test(raw)) return raw;
  return null;
}

/** Client-side idempotent allowlist display & redaction mirroring server-side `redact_tool_entry` byte-for-byte. */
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

  // Oversized args (> 4 KiB) are never sliced or parsed to avoid boundary-cut secret/Diary leaks.
  if (utf8ByteLength(arg) > REDACT_SCAN_MAX_BYTES) {
    return { tool: safeTool, arg: `argument hidden (${unicodeScalarCount(arg)} chars)`, diaryHidden: false };
  }

  const trimmed = arg.trim();
  if (trimmed.startsWith('{')) {
    try {
      const parsed: unknown = JSON.parse(trimmed);
      if (parsed !== null && typeof parsed === 'object' && !Array.isArray(parsed)) {
        if (jsonContainsDiary(parsed)) {
          return {
            tool: DIARY_HIDDEN_PLACEHOLDER,
            arg: DIARY_HIDDEN_PLACEHOLDER,
            diaryHidden: true,
          };
        }
        return {
          tool: safeTool,
          arg: formatJsonObject(parsed as Record<string, unknown>, 0, MAX_DISPLAY_CHARS),
          diaryHidden: false,
        };
      }
    } catch {
      // Not valid JSON object -> fall through to allowlisted summary / hidden.
    }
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

/** Pure UI presentation helper formatting an already-redacted JSON object arg into readable `key: value` text. */
export function formatRedactedArgForDisplay(arg: string | null): string | null {
  if (!arg) return null;
  if (!arg.startsWith('{')) return arg;
  try {
    const parsed: unknown = JSON.parse(arg);
    if (!parsed || typeof parsed !== 'object' || Array.isArray(parsed)) return arg;
    const formatVal = (v: unknown): string => {
      if (v === null) return 'null';
      if (typeof v === 'string') return v;
      if (typeof v === 'number' || typeof v === 'boolean') return String(v);
      if (Array.isArray(v)) return `[${v.map(formatVal).join(', ')}]`;
      if (typeof v === 'object') {
        const parts = Object.entries(v as Record<string, unknown>).map(([k, sv]) =>
          k === '…' && sv === '…' ? '…' : `${k}: ${formatVal(sv)}`,
        );
        return `{${parts.join(', ')}}`;
      }
      return '[hidden]';
    };
    const parts = Object.entries(parsed as Record<string, unknown>).map(([k, v]) =>
      k === '…' && v === '…' ? '…' : `${k}: ${formatVal(v)}`,
    );
    return parts.join(', ');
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
