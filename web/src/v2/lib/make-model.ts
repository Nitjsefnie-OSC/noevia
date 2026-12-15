// Pure helpers for the Make surface: real [[wikilink]] extraction, backlink indexing,
// defensive /api/agents/outputs parsing, and Markdown artifact formatting.
// Zero DOM or i18n imports so unit tests can import directly.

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

const WIKILINK_RE = /\[\[([^[\]|#\n]+?)(?:\|[^[\]\n]+)?\]\]/g;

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

/**
 * Builds a case-insensitive backlink map (`targetTitle.toLowerCase() -> referencing pages`)
 * across loaded Space pages. A page never lists itself as its own backlink.
 */
export function buildBacklinkIndex(pages: readonly MakePageEntry[]): Map<string, BacklinkRef[]> {
  const index = new Map<string, BacklinkRef[]>();
  for (const page of pages) {
    if (!page.content) continue;
    const selfKey = page.title.trim().toLowerCase();
    const links = extractWikiLinks(page.content);
    for (const target of links) {
      const key = target.toLowerCase();
      if (key === selfKey) continue;
      const list = index.get(key) ?? [];
      if (!list.some((ref) => ref.spaceId === page.spaceId && ref.pageId === page.id)) {
        list.push({ spaceId: page.spaceId, pageId: page.id, title: page.title });
      }
      index.set(key, list);
    }
  }
  return index;
}

/** Resolves a `[[Target]]` wikilink title against loaded pages (preferring the same Space). */
export function resolveWikiLinkTarget(
  targetTitle: string,
  pages: readonly MakePageEntry[],
  preferredSpaceId?: string,
): MakePageEntry | null {
  const key = targetTitle.trim().toLowerCase();
  if (!key) return null;
  if (preferredSpaceId) {
    const inSpace = pages.find((p) => p.spaceId === preferredSpaceId && p.title.trim().toLowerCase() === key);
    if (inSpace) return inSpace;
  }
  return pages.find((p) => p.title.trim().toLowerCase() === key) ?? null;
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

/** Produces a safe ASCII `.md` filename slug from an artifact title. */
export function outputDownloadName(title: string): string {
  const slug = title
    .toLowerCase()
    .replace(/[^a-z0-9]+/g, '-')
    .replace(/^-+|-+$/g, '')
    .slice(0, 60);
  return `${slug || 'artifact'}.md`;
}
