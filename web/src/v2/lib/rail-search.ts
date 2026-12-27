import type { Project } from '../../shared/types';
import { searchText } from '../../shared/sidebar-search';
import { LEGACY_ASSISTANTS_SEARCH_WORD } from '../../shared/legacy-assistant-names';
import { SETTINGS_PAGES } from './entry-routes';
import { searchSettings } from './settings-search';

// C22 Search beyond chats. Classic's sidebar search also finds destinations and project files (Space pages come from the Spaces search in Rail.tsx). Typed text finds, besides chats:
// the places Noevia has (Chat, Agents, Projects, Diary, Spaces, Assistants, Engine), Settings pages by name or task word, and files in the person's projects. Pure, no React.

export type Place = 'chat' | 'agents' | 'projects' | 'diary' | 'engine' | 'spaces' | 'assistants';
export type DestinationHit =
  | { kind: 'place'; id: Place; label: string }
  | { kind: 'settings'; id: string; label: string; slug: string; via: string | null };
export interface FileHit { projectId: string; projectName: string; file: string }

const PLACES: { id: Place; label: string; words: string }[] = [
  { id: 'chat', label: 'Chat', words: 'new chat conversation' },
  { id: 'agents', label: 'Agents', words: 'tasks schedule' },
  { id: 'projects', label: 'Projects', words: 'project files' },
  { id: 'diary', label: 'Diary', words: 'journal notes entry' },
  { id: 'engine', label: 'Engine', words: 'models usage downloads machines' },
  { id: 'spaces', label: 'Spaces', words: 'pages notes folders documents' },
  { id: 'assistants', label: 'Assistants', words: `helpers teammates ${LEGACY_ASSISTANTS_SEARCH_WORD}` },
];
/** The most a search shows of each kind. */
export const MAX_DESTINATIONS = 5;
export const MAX_FILES = 8;
const SLUG_FOR: Record<string, string> = Object.fromEntries(Object.entries(SETTINGS_PAGES).map(([slug, name]) => [name, slug]));

/** How a place and a Settings page are named on screen. The English names and task words always match too (they are what the ids and keywords are written in);
 *  the names in the interface language match as well, so typing "Einstellungen" finds Settings in German. */
export interface DestinationNames { place: (id: Place) => string; settings: (page: string) => string; page: (page: string) => string }
const ENGLISH_NAMES: DestinationNames = { place: (id) => PLACES.find((p) => p.id === id)?.label ?? id, settings: (page) => `Settings · ${page}`, page: (page) => page };

/** Places and Settings pages that match, in that order. `visible` is which places this account is offered; `pages` which Settings pages. */
export function destinationHits(query: string, visible: readonly Place[], pages: readonly string[], names: DestinationNames = ENGLISH_NAMES): DestinationHit[] {
  const q = query.trim().toLowerCase();
  if (q.length < 2) return [];
  const places: DestinationHit[] = PLACES.filter((p) => visible.includes(p.id) && (p.label.toLowerCase().includes(q) || names.place(p.id).toLowerCase().includes(q) || p.words.includes(q))).map((p) => ({ kind: 'place', id: p.id, label: names.place(p.id) }));
  const byTask = searchSettings(pages, q);
  const byName = pages.filter((id) => names.page(id).toLowerCase().includes(q) && !byTask.some((m) => m.id === id)).map<{ id: string; via: string | null }>((id) => ({ id, via: null }));
  const matched = pages.flatMap((id) => [...byTask, ...byName].filter((m) => m.id === id));
  const settings: DestinationHit[] = matched.filter((m) => SLUG_FOR[m.id]).map((m) => ({ kind: 'settings', id: m.id, label: names.settings(m.id), slug: SLUG_FOR[m.id], via: m.via ?? (names.page(m.id).toLowerCase().includes(q) ? null : m.id) }));
  return [...places, ...settings].slice(0, MAX_DESTINATIONS);
}

/** Files in the person's own projects whose name holds the text (archived projects are left out), at most `max`. */
export function fileHits(projects: readonly Pick<Project, 'id' | 'name' | 'files' | 'archived'>[], query: string, max: number = MAX_FILES): FileHit[] {
  const q = searchText(query.trim());
  if (q.length < 2) return [];
  const out: FileHit[] = [];
  for (const p of projects) {
    if (p.archived) continue;
    for (const f of p.files ?? []) {
      if (f && typeof f.name === 'string' && searchText(f.name).includes(q)) out.push({ projectId: p.id, projectName: p.name, file: f.name });
      if (out.length >= max) return out;
    }
  }
  return out;
}
