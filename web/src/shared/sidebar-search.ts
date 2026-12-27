// #439: pure helpers for the sidebar search box — matching/highlighting and the flat,
// DOM-order list of results ArrowDown/ArrowUp/Enter move through. Kept out of Sidebar.tsx so
// they can be unit-tested without a DOM or React (tests/client/sidebar-search.test.cjs).

/** The longest query `GET /api/chats/search` accepts (noevia-core SEARCH_MAX_QUERY); a longer one is refused with a 400. */
export const SEARCH_MAX_QUERY = 200;

/** How a query and what it is held against are written before they are compared: without capitals, and an accented letter always as one sign. A Mac's
 *  file names write "ü" as a "u" and a dot sign, which looks the same and matched nothing. */
export const searchText = (s: string): string => s.normalize('NFC').toLowerCase();

/** The query the searches are asked: `searchText`, trimmed, and at most what the server takes. `cut` says that the end was left out. */
export function searchQuery(typed: string): { q: string; cut: boolean } {
  const all = searchText(typed.trim());
  if (all.length <= SEARCH_MAX_QUERY) return { q: all, cut: false };
  // Never half of a sign that takes two units: such a text cannot be put into an address.
  return { q: all.slice(0, SEARCH_MAX_QUERY).replace(/[\uD800-\uDBFF]$/, '').trimEnd(), cut: true };
}

/** Escapes every regex metacharacter in `s` so it can be dropped into `new RegExp(...)`
 *  literally. A query like "a.b(" must highlight only that literal text, and must never
 *  throw building the pattern — that would otherwise leave the whole search box unusable. */
export function escapeRegExp(s: string): string {
  return s.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
}

export interface HighlightSegment {
  /** A stable key for React's list rendering. */
  key: number;
  text: string;
  match: boolean;
}

/** Splits `text` into segments alternating unmatched/matched runs of `query`, case-insensitive.
 *  An empty query, or a query with no match, returns the whole text as one unmatched segment.
 *  Never builds HTML and never throws, regardless of the punctuation in `query` (#439: a query
 *  like "a.b(" must highlight literally, not be read as a regex). */
export function highlightSegments(text: string, query: string): HighlightSegment[] {
  const q = query.trim();
  if (!q) return [{ key: 0, text, match: false }];
  const re = new RegExp(escapeRegExp(q), 'ig');
  const segments: HighlightSegment[] = [];
  let last = 0;
  let m: RegExpExecArray | null;
  let key = 0;
  // eslint-disable-next-line no-cond-assign
  while ((m = re.exec(text))) {
    if (m.index > last) segments.push({ key: key++, text: text.slice(last, m.index), match: false });
    segments.push({ key: key++, text: m[0], match: true });
    last = m.index + m[0].length;
    // `query` is trimmed and only empty was excluded above, so a zero-length match cannot
    // happen in practice — this guard just keeps a future change from looping forever.
    if (m[0].length === 0) re.lastIndex += 1;
  }
  if (last < text.length) segments.push({ key: key++, text: text.slice(last), match: false });
  return segments.length ? segments : [{ key: 0, text, match: false }];
}

export type SearchResultKind = 'chat' | 'project' | 'destination' | 'page' | 'file';
export interface SearchResultRef {
  kind: SearchResultKind;
  id: string;
}

/** The flat, DOM-order list of sidebar search results: destinations, Space pages (#2601), pinned chats, pinned projects,
 *  then unpinned projects, then the (bounded) recent chats — the same order Sidebar.tsx
 *  renders them in once a query narrows the lists. ArrowDown/ArrowUp walk this array; Enter
 *  activates the button at the current index (a native button click, not modelled here). */
export function buildSearchResults(
  pinnedChats: readonly { id: string }[],
  pinnedProjects: readonly { id: string }[],
  unpinnedProjects: readonly { id: string }[],
  recentChats: readonly { id: string }[],
  destinations: readonly { id: string }[] = [],
  pages: readonly { id: string }[] = [],
  files: readonly { id: string }[] = [],
): SearchResultRef[] {
  return [
    ...destinations.map((d) => ({ kind: 'destination' as const, id: d.id })),
    ...pages.map((p) => ({ kind: 'page' as const, id: p.id })),
    ...files.map((f) => ({ kind: 'file' as const, id: f.id })),
    ...pinnedChats.map((c) => ({ kind: 'chat' as const, id: c.id })),
    ...pinnedProjects.map((p) => ({ kind: 'project' as const, id: p.id })),
    ...unpinnedProjects.map((p) => ({ kind: 'project' as const, id: p.id })),
    ...recentChats.map((c) => ({ kind: 'chat' as const, id: c.id })),
  ];
}

/** The most project files a query lists (#2950). */
export const FILE_RESULTS_MAX = 20;

/** `excerpt` (#2953) is the text around the match, on a file the server found by its text. */
export interface ProjectFileHit { id: string; projectId: string; projectName: string; name: string; excerpt?: string }

/** #2950: the project files whose name holds `text` (case-insensitive), in the projects' order, at most
 *  FILE_RESULTS_MAX. Archived projects are skipped, as in the project lists. Names only: a file's text is not
 *  in the workspace list, so it is not searched here. */
export function matchingProjectFiles(
  projects: readonly { id: string; name: string; archived?: boolean; files?: readonly { name: string }[] }[],
  text: string,
): ProjectFileHit[] {
  const needle = text.trim().toLocaleLowerCase();
  if (!needle) return [];
  const hits: ProjectFileHit[] = [];
  for (const p of projects) {
    if (p.archived) continue;
    for (const f of p.files ?? []) {
      if (typeof f.name !== 'string' || !f.name.toLocaleLowerCase().includes(needle)) continue;
      hits.push({ id: `${p.id}/${f.name}`, projectId: p.id, projectName: p.name, name: f.name });
      if (hits.length >= FILE_RESULTS_MAX) return hits;
    }
  }
  return hits;
}

/** #2953: a project file whose text holds the query, as `GET /api/workspace/search` answers it. */
export interface ProjectFileTextHit { projectId: string; name: string; excerpt: string }
/** `failed`: the files could not be searched, which is not the same as nothing found. */
export interface ProjectFileTextSearch { files: ProjectFileTextHit[]; truncated: boolean; failed?: boolean }

/** #2953: the server's answer read strictly. Anything that is not `{ files: [{ projectId, name, excerpt }], truncated }`
 *  is no hit, so an older server, a proxy's page or a half answer never puts a broken row in the list. */
export function parseProjectFileTextSearch(raw: unknown): ProjectFileTextSearch {
  const r = raw && typeof raw === 'object' ? raw as { files?: unknown; truncated?: unknown } : {};
  const files: ProjectFileTextHit[] = [];
  for (const f of Array.isArray(r.files) ? r.files : []) {
    if (!f || typeof f !== 'object') continue;
    const { projectId, name, excerpt } = f as Record<string, unknown>;
    if (typeof projectId !== 'string' || typeof name !== 'string' || !projectId || !name) continue;
    files.push({ projectId, name, excerpt: typeof excerpt === 'string' ? excerpt : '' });
  }
  return { files, truncated: r.truncated === true };
}

/** #2953: asks the server for the project files whose text holds a query. `get` is the app's own fetch. A server
 *  without the route (an older one, or one with the search switched off) answers 404: it is then not asked again
 *  (`offered()` turns false) and names are all there is. Any other answer that is not a 200 in the expected shape is no
 *  match either, and nothing is shown for it. Only a request that could not be made at all rejects. */
export function createProjectFileTextSearch(get: (url: string) => Promise<{ status: number; json(): Promise<unknown> }>) {
  let absent = false;
  return {
    offered: (): boolean => !absent,
    async search(text: string): Promise<ProjectFileTextSearch> {
      if (absent) return { files: [], truncated: false };
      const res = await get(`/api/workspace/search?q=${encodeURIComponent(text)}`);
      if (res.status === 404) { absent = true; return { files: [], truncated: false }; }
      const answer: unknown = res.status === 200 ? await res.json().catch(() => null) : null;
      return answer === null ? { files: [], truncated: false, failed: true } : parseProjectFileTextSearch(answer);
    },
  };
}

/** #2953: one Files group. The files matched by name come first; the files the server found by their text follow. One
 *  row per file: a file matched both ways keeps its place among the names and gains the excerpt. A text match in a
 *  project the person does not see (archived, or gone since) is dropped. At most `max`: whoever shows the list asks for one more, to know that it is cut. */
export function mergeProjectFileHits(
  nameHits: readonly ProjectFileHit[],
  textHits: readonly ProjectFileTextHit[],
  projects: readonly { id: string; name: string; archived?: boolean }[],
  max: number = FILE_RESULTS_MAX,
): ProjectFileHit[] {
  const live = new Map(projects.filter((p) => !p.archived).map((p) => [p.id, p.name]));
  const merged = new Map<string, ProjectFileHit>();
  for (const hit of nameHits) if (!merged.has(hit.id)) merged.set(hit.id, hit);
  for (const { projectId, name, excerpt } of textHits) {
    const id = `${projectId}/${name}`;
    const projectName = live.get(projectId);
    const known = merged.get(id);
    if (projectName === undefined || known?.excerpt) continue;
    merged.set(id, { ...(known ?? { id, projectId, projectName, name }), ...(excerpt ? { excerpt } : {}) });
  }
  return [...merged.values()].slice(0, max);
}

/** Match the label the person can actually see, including the current interface locale. */
export function matchingDestinations<T extends { label: string }>(destinations: readonly T[], query: string): T[] {
  const needle = query.trim().toLocaleLowerCase();
  return needle ? destinations.filter((d) => d.label.toLocaleLowerCase().includes(needle)) : [];
}

/** A stable string key for a search result, used both to look an element up in the ref map
 *  and to find a result's own index (`searchResultKey(kind,id)` matches what Sidebar.tsx
 *  registers each row's element under). */
export function searchResultKey(kind: SearchResultKind, id: string): string {
  return `${kind}:${id}`;
}

/** #741: a sidebar query split into `#tag` filters and the remaining words. "#work/clients plan"
 *  is the tag "work/clients" and the text "plan". A lone "#" is not a tag and is dropped. */
export function parseSidebarQuery(query: string): { tags: string[]; text: string } {
  const tags: string[] = [];
  const words: string[] = [];
  for (const word of query.trim().split(/\s+/).filter(Boolean)) {
    if (word.startsWith('#')) { const tag = word.replace(/^#+/, ''); if (tag) tags.push(tag); }
    else words.push(word);
  }
  return { tags, text: words.join(' ') };
}

/** Whether a chat shows for a sidebar query: every `#tag` must be on its frame (a parent tag also
 *  matches its nested tags, see chat-organise hasTag), and the rest must appear in its title. */
export function chatMatchesQuery<T extends { title?: string }>(chat: T, query: string, hasTag: (chat: T, tag: string) => boolean): boolean {
  const { tags, text } = parseSidebarQuery(query);
  // Without a tag the match is exactly what it always was: the whole query inside the title.
  if (!tags.length) return (chat.title || '').toLowerCase().includes(query.toLowerCase());
  if (!tags.every((tag) => hasTag(chat, tag))) return false;
  return (chat.title || '').toLowerCase().includes(text.toLowerCase());
}
