import type { ProjectFile, SourceRef, ToolCallView } from './types';

export interface SourceChip {
  /** The project file's name, which is its key in the project. */
  file: string;
  /** What the chip says: the shortest tail of the path that tells it from every other file (`readme.md`, or
   *  `docs/readme.md` when two files share a name, #1809), never the whole storage path. */
  label: string;
  /** The full project-relative path, for the tooltip and the accessible name. */
  path: string;
  /** The first passage used from this file, for the tooltip. */
  snippet: string;
  /** False once the file has left the project; the chip then explains instead of opening. */
  available: boolean;
}

/** The last path segment, so a synced or renamed-folder path never shows as a source's name. */
export function displayName(name: string): string {
  return name.split(/[\\/]/).filter(Boolean).pop() || name;
}

/** For each name, the shortest run of trailing path segments that no other name also ends with, so two
 *  `readme.md` files read `readme.md` and `docs/readme.md` while a unique file stays its bare name (#1809).
 *  A name that is itself the tail of another one (the root `readme.md`) keeps its full name. */
export function distinguishingNames(names: string[]): Map<string, string> {
  const all = Array.from(new Set(names.filter((n) => typeof n === 'string' && n)));
  // #1814: a Windows-style `a\b\readme.md` splits like `a/b/readme.md`; compare on the slash form.
  const norm = new Map(all.map((n) => [n, n.replace(/\\/g, '/')] as const));
  const out = new Map<string, string>();
  for (const name of all) {
    const flat = norm.get(name)!;
    const parts = flat.split('/').filter(Boolean);
    let label = flat;
    for (let k = 1; k <= parts.length; k++) {
      const tail = parts.slice(-k).join('/');
      if (!all.some((o) => o !== name && (norm.get(o) === tail || norm.get(o)!.endsWith('/' + tail)))) { label = tail; break; }
    }
    out.set(name, label);
  }
  return out;
}

/** One chip per file, in the order the passages were used. */
export function sourceChips(sources: SourceRef[] | undefined, files: Pick<ProjectFile, 'name'>[] | undefined): SourceChip[] {
  const have = new Set((files ?? []).map((f) => f.name));
  const seen = new Set<string>();
  const chips: SourceChip[] = [];
  const labels = distinguishingNames([...(files ?? []).map((f) => f.name), ...(sources ?? []).map((s) => s && s.file)]);
  for (const s of sources ?? []) {
    if (!s || typeof s.file !== 'string' || seen.has(s.file)) continue;
    seen.add(s.file);
    chips.push({ file: s.file, label: labels.get(s.file) ?? displayName(s.file), path: s.file, snippet: s.snippet || '', available: have.has(s.file) });
  }
  return chips;
}

/** At most this many web sources are listed under a reply. */
export const WEB_SOURCES_MAX = 5;
export interface WebSource { url: string; label: string }
const URL_RE = /https?:\/\/[^\s"'<>`\\]+/g;

/** An address as a link may use it: the punctuation that ends a sentence taken off its end, then http(s) only. Null for anything else
 *  (`javascript:`, `data:`, `file:`, text that is not an address). */
export function webUrl(raw: string): URL | null {
  let url: URL;
  try { url = new URL(raw.replace(/[.,;:!?)\]}]+$/, '')); } catch { return null; }
  return url.protocol === 'https:' || url.protocol === 'http:' ? url : null;
}

/** A piece of tool text: plain, or an address to show as a link (`href` is the parsed address, `text` the characters as written). */
export interface LinkPart { text: string; href?: string }

/** web#307: tool text cut into plain pieces and the http(s) addresses in it, in order; joined, the pieces are the text again. */
export function linkParts(text: string): LinkPart[] {
  const out: LinkPart[] = [];
  let at = 0;
  for (const m of Array.from(text.matchAll(URL_RE))) {
    const url = webUrl(m[0]);
    if (!url) continue;
    const written = m[0].replace(/[.,;:!?)\]}]+$/, '');
    if (m.index! > at) out.push({ text: text.slice(at, m.index) });
    out.push({ text: written, href: url.href });
    at = m.index! + written.length;
  }
  if (at < text.length) out.push({ text: text.slice(at) });
  return out;
}

/** A finished read the server marked positively public (web search, Wikipedia; #1700): the only results whose addresses are shown as
 *  links, under the reply (R5-3) or in its tool card (web#307). A private tool's result may name internal addresses and stays plain text. */
export function publicRead(c: ToolCallView): c is ToolCallView & { result: string } {
  return c.public === true && c.status !== 'error' && c.status !== 'denied' && typeof c.result === 'string';
}

const SOURCE_LABEL_MAX = 48;

const TRACKING_QUERY_PARAMS = new Set([
  'ref', 'ref_src', 'ref_url', 'source', 'fbclid', 'gclid', 'mc_cid', 'mc_eid', 'igshid', 'si',
]);

/** Normalizes a URL for source deduplication: strips `www.`, trailing slashes, fragments, and
 *  tracking query params (`utm_*`, `ref`, etc.), and sorts remaining query parameters. */
function canonicalWebKey(url: URL): string {
  const host = url.hostname.toLowerCase().replace(/^www\./, '');
  const port = url.port ? `:${url.port}` : '';
  const path = url.pathname.length > 1 ? url.pathname.replace(/\/+$/, '') : url.pathname;
  const kept: [string, string][] = [];
  url.searchParams.forEach((v, k) => {
    const lk = k.toLowerCase();
    if (lk.startsWith('utm_') || TRACKING_QUERY_PARAMS.has(lk)) return;
    kept.push([k, v]);
  });
  kept.sort(([a, av], [b, bv]) => (a < b ? -1 : a > b ? 1 : av < bv ? -1 : av > bv ? 1 : 0));
  const search = kept.length ? `?${kept.map(([k, v]) => `${encodeURIComponent(k)}=${encodeURIComponent(v)}`).join('&')}` : '';
  return `${url.protocol}//${host}${port}${path}${search}`;
}

function shortPathSnippet(url: URL): string {
  const clean = url.pathname.replace(/\/+$/, '');
  if (!clean || clean === '/') return '';
  return clean.length > 28 ? `…${clean.slice(-27)}` : clean;
}

function truncateLabel(text: string, max = SOURCE_LABEL_MAX): string {
  return text.length > max ? `${text.slice(0, max - 1).trimEnd()}…` : text;
}

/** web#297 R5-3 / #4034: the pages a reply's public reads returned, first seen first, deduplicated across
 *  identical/fragment URLs. Prefers concise page titles from structured search results, and disambiguates
 *  multiple untitled pages on the same host with a short path snippet so pills never repeat bare domains. */
export function webSources(calls: ToolCallView[] | undefined): WebSource[] {
  const items: { url: string; host: string; path: string; title: string | null }[] = [];
  const seen = new Set<string>();
  const push = (href: string, rawTitle: string | null) => {
    const parsed = webUrl(href);
    if (!parsed) return;
    const key = canonicalWebKey(parsed);
    if (seen.has(key)) return;
    seen.add(key);
    const host = parsed.hostname.replace(/^www\./, '');
    const title = rawTitle && rawTitle.toLowerCase() !== host.toLowerCase() ? rawTitle : null;
    items.push({ url: parsed.href, host, path: shortPathSnippet(parsed), title });
  };
  for (const c of calls ?? []) {
    if (!c || !publicRead(c)) continue;
    const results = parseSearchResults(c.result);
    if (results) {
      for (const r of results) {
        push(r.url, r.title);
        if (items.length === WEB_SOURCES_MAX) break;
      }
    } else {
      for (const part of linkParts(c.result)) {
        if (!part.href) continue;
        push(part.href, null);
        if (items.length === WEB_SOURCES_MAX) break;
      }
    }
    if (items.length === WEB_SOURCES_MAX) break;
  }
  const hostCounts = new Map<string, number>();
  for (const it of items) hostCounts.set(it.host, (hostCounts.get(it.host) ?? 0) + 1);
  return items.map((it) => {
    if (it.title) return { url: it.url, label: truncateLabel(it.title) };
    if ((hostCounts.get(it.host) ?? 0) > 1 && it.path) {
      return { url: it.url, label: truncateLabel(`${it.host}${it.path}`) };
    }
    return { url: it.url, label: it.host };
  });
}

// web#307: a web search tool answers with JSON ({ results: [{ url, title, content }] }), sometimes after a one-line note that the server
// shortened it ("[compacted: ...]"). This reads that shape into a short list of pages; anything else (another tool, text, JSON that does not
// parse) gives null.
export interface SearchResult { url: string; title: string; host: string; snippet: string }

/** At most this many pages are listed in a tool card. */
export const SEARCH_RESULTS_MAX = 8;
const SNIPPET_MAX = 160;

const flat = (v: unknown): string => (typeof v === 'string' ? v.replace(/\s+/g, ' ').trim() : '');

/** The JSON a tool result carries after any note before it, or undefined when there is none that parses. */
function resultJson(raw: string): { at: number; value: unknown } | undefined {
  const at = raw.indexOf('{');
  if (at < 0) return undefined;
  try { return { at, value: JSON.parse(raw.slice(at)) }; } catch { return undefined; }
}

export function parseSearchResults(raw: string | undefined): SearchResult[] | null {
  if (typeof raw !== 'string') return null;
  const parsed = resultJson(raw)?.value;
  const list = parsed && typeof parsed === 'object' ? (parsed as { results?: unknown }).results : undefined;
  if (!Array.isArray(list)) return null;
  const out: SearchResult[] = [];
  const seen = new Set<string>();
  for (const item of list) {
    if (!item || typeof item !== 'object') continue;
    const rec = item as Record<string, unknown>;
    const url = webUrl(flat(rec.url));
    if (!url) continue;
    const key = canonicalWebKey(url);
    if (seen.has(key)) continue;
    seen.add(key);
    const host = url.hostname.replace(/^www\./, '');
    const snippet = flat(rec.content ?? rec.snippet).replace(/^#+\s*/, '');
    out.push({ url: url.href, title: flat(rec.title) || host, host, snippet: snippet.length > SNIPPET_MAX ? `${snippet.slice(0, SNIPPET_MAX - 1).trimEnd()}…` : snippet });
    if (out.length === SEARCH_RESULTS_MAX) break;
  }
  return out.length ? out : null;
}

/** A tool result as the card shows it: JSON after any note is indented, so a phone reads one field a line; other text is unchanged. */
export function readableResult(raw: string): string {
  const json = resultJson(raw);
  if (!json || !json.value || typeof json.value !== 'object') return raw;
  const note = raw.slice(0, json.at).trimEnd();
  return `${note ? `${note}\n` : ''}${JSON.stringify(json.value, null, 2)}`;
}
