// Pure helpers for the Make surface: real [[wikilink]] extraction (including #Heading and |Alias),
// (spaceId, pageId)-keyed backlink indexing, O(1) page lookup indexes, defensive /api/agents/outputs
// parsing, and safe Markdown artifact formatting. Zero DOM or i18n imports so unit tests load directly.

export interface MakePageEntry {
  spaceId: string;
  spaceName: string;
  id: string;
  title: string;
  bytes: number;
  updatedAt: number;
  content?: string;
}

export interface MakeOutputItem {
  id: string;
  runId?: string;
  kind: 'briefing' | 'output' | 'update';
  title: string;
  body: string;
  points: string[];
  createdAt: number;
  channel?: string;
}

export interface BacklinkRef {
  spaceId: string;
  pageId: string;
  title: string;
}

export interface PageIndexes {
  byKey: Map<string, MakePageEntry>;
  bySpaceTitle: Map<string, Map<string, MakePageEntry>>;
  byTitle: Map<string, MakePageEntry>;
}

/** Stable composite key identifying one page uniquely across Spaces. */
export function pageKey(spaceId: string, pageId: string): string {
  return `${spaceId}:${pageId}`;
}

// Supports [[Page]], [[Page|Alias]], [[Page#Heading]], and [[Page#Heading|Alias]].
const WIKILINK_RE = /\[\[([^[\]|#\n]+?)(?:#[^[\]|\n]+)?(?:\|[^[\]\n]+)?\]\]/g;

/** Extracts unique trimmed `[[Page Title]]` targets from Markdown content in appearance order. */
export function extractWikiLinks(markdown: string): string[] {
  if (!markdown) return [];
  const seen = new Set<string>();
  const out: string[] = [];
  for (const match of markdown.matchAll(WIKILINK_RE)) {
    const raw = (match[1] ?? '').trim();
    if (!raw) continue;
    const key = raw.toLowerCase();
    if (seen.has(key)) continue;
    seen.add(key);
    out.push(raw);
  }
  return out;
}

/** Pre-indexes pages by `(spaceId, pageId)` and normalized title for O(1) resolution. */
export function buildPageIndexes(pages: readonly MakePageEntry[]): PageIndexes {
  const byKey = new Map<string, MakePageEntry>();
  const bySpaceTitle = new Map<string, Map<string, MakePageEntry>>();
  const byTitle = new Map<string, MakePageEntry>();
  for (const page of pages) {
    byKey.set(pageKey(page.spaceId, page.id), page);
    const norm = page.title.trim().toLowerCase();
    if (!norm) continue;
    let spaceMap = bySpaceTitle.get(page.spaceId);
    if (!spaceMap) {
      spaceMap = new Map<string, MakePageEntry>();
      bySpaceTitle.set(page.spaceId, spaceMap);
    }
    if (!spaceMap.has(norm)) spaceMap.set(norm, page);
    if (!byTitle.has(norm)) byTitle.set(norm, page);
  }
  return { byKey, bySpaceTitle, byTitle };
}

/** Resolves a `[[Target]]` wikilink title against loaded pages (preferring the same Space) in O(1) when indexed. */
export function resolveWikiLinkTarget(
  targetTitle: string,
  pages: readonly MakePageEntry[],
  preferredSpaceId?: string,
  indexes?: PageIndexes,
): MakePageEntry | null {
  const key = targetTitle.trim().toLowerCase();
  if (!key) return null;
  if (indexes) {
    if (preferredSpaceId) {
      const inSpace = indexes.bySpaceTitle.get(preferredSpaceId)?.get(key);
      if (inSpace) return inSpace;
    }
    return indexes.byTitle.get(key) ?? null;
  }
  if (preferredSpaceId) {
    const inSpace = pages.find((p) => p.spaceId === preferredSpaceId && p.title.trim().toLowerCase() === key);
    if (inSpace) return inSpace;
  }
  return pages.find((p) => p.title.trim().toLowerCase() === key) ?? null;
}

/**
 * Builds a backlink map keyed strictly by resolved target `pageKey(spaceId, pageId)` (`${spaceId}:${pageId}`),
 * preventing cross-Space misattribution when two Spaces share a page title and avoiding false self-link skips.
 */
export function buildBacklinkIndex(
  pages: readonly MakePageEntry[],
  indexes: PageIndexes = buildPageIndexes(pages),
): Map<string, BacklinkRef[]> {
  const index = new Map<string, BacklinkRef[]>();
  for (const page of pages) {
    if (!page.content) continue;
    const links = extractWikiLinks(page.content);
    for (const targetTitle of links) {
      const resolved = resolveWikiLinkTarget(targetTitle, pages, page.spaceId, indexes);
      if (!resolved) continue;
      if (resolved.spaceId === page.spaceId && resolved.id === page.id) continue;
      const key = pageKey(resolved.spaceId, resolved.id);
      const list = index.get(key) ?? [];
      if (!list.some((ref) => ref.spaceId === page.spaceId && ref.pageId === page.id)) {
        list.push({ spaceId: page.spaceId, pageId: page.id, title: page.title });
      }
      index.set(key, list);
    }
  }
  return index;
}

/** Defensively parses `GET /api/agents/outputs` (`{ outputs: [...] }`). */
export function parseMakeOutputs(raw: unknown): MakeOutputItem[] {
  if (!raw || typeof raw !== 'object') return [];
  const list = (raw as { outputs?: unknown }).outputs;
  if (!Array.isArray(list)) return [];
  const out: MakeOutputItem[] = [];
  for (const entry of list) {
    if (!entry || typeof entry !== 'object') continue;
    const o = entry as Record<string, unknown>;
    const id = typeof o.id === 'string' && o.id.trim() ? o.id.trim() : '';
    const title = typeof o.title === 'string' && o.title.trim() ? o.title.trim() : '';
    if (!id || !title) continue;
    const kind = o.kind === 'briefing' || o.kind === 'output' ? o.kind : 'update';
    const points = Array.isArray(o.points)
      ? o.points.filter((p): p is string => typeof p === 'string' && p.trim().length > 0)
      : [];
    const body = typeof o.body === 'string' ? o.body.trim() : '';
    out.push({
      id,
      runId: typeof o.runId === 'string' && o.runId.trim() ? o.runId.trim() : undefined,
      kind,
      title,
      body,
      points,
      createdAt: typeof o.createdAt === 'number' && Number.isFinite(o.createdAt) ? o.createdAt : 0,
      channel: typeof o.channel === 'string' && o.channel.trim() ? o.channel.trim() : undefined,
    });
  }
  return out;
}

/** Formats an agent output as a clean Markdown document for saving into a Space or downloading. */
export function formatOutputMarkdown(output: MakeOutputItem): string {
  const lines: string[] = [`# ${output.title}`, ''];
  if (output.points.length > 0) {
    for (const pt of output.points) lines.push(`- ${pt}`);
    lines.push('');
  }
  if (output.body) {
    lines.push(output.body);
    lines.push('');
  }
  return lines.join('\n').trim() + '\n';
}

/** Produces a safe ASCII `.md` filename slug from an artifact title (strips traversal, control chars, and CRLF). */
export function outputDownloadName(title: string): string {
  const slug = title
    .toLowerCase()
    .replace(/[^a-z0-9]+/g, '-')
    .replace(/^-+|-+$/g, '')
    .slice(0, 60);
  return `${slug || 'artifact'}.md`;
}
