import { useContext, useEffect, useMemo, useRef, useState, type ReactNode } from 'react';
import { Bot, BookOpen, ChevronDown, Cpu, FileText, FolderKanban, MessageCircle, Search, Settings, SquarePen, Sunrise, Users, type LucideIcon } from 'lucide-react';
import { cn } from '../lib/utils';
import { Dialog, DialogContent, DialogDescription, DialogTitle } from '../components/ui/dialog';
import { projectFileTextSearchOffered, searchChatText, searchProjectFileText } from '../../shared/api';
import { FILE_RESULTS_MAX, SEARCH_MAX_QUERY, highlightSegments, mergeProjectFileHits, searchQuery, searchText, type ProjectFileTextSearch } from '../../shared/sidebar-search';
import { useWorkspace } from '../data/workspace';
import { useNavFacts } from './nav-facts';
import { useNovieHome } from './novie-home';
import { ShellContext } from './shell-context';
import { go, goPath } from './routes';
import { destinationHits, fileHits, type Place } from '../lib/rail-search';
import { useFeature } from '../data/features';
import { SETTINGS_ADMIN_ONLY, SETTINGS_PAGE_LIST } from '../lib/settings-search';
import { SETTINGS_PAGES } from '../lib/entry-routes';
import { surfaceVisible } from '../lib/unfinished-model';
import { settingsPageLabel, surfaceLabel } from '../i18n/labels';
import '../i18n/common';
import '../i18n/shell';
import { useT } from '../i18n';

/** Anything can ask for the palette (the rail's Search field, the phone's Search button) without importing it. */
export const PALETTE_EVENT = 'noevia:palette-open';
export const openPalette = (): void => { window.dispatchEvent(new Event(PALETTE_EVENT)); };

const PLACE_ICON: Record<Place, LucideIcon> = {
  chat: MessageCircle, agents: Bot, projects: FolderKanban, diary: BookOpen, engine: Cpu, spaces: FileText, assistants: Users,
};
/** The places a person can jump to with nothing typed: the modes first, then the pages that live outside the rail. */
const QUICK_PLACES: Place[] = ['agents', 'chat', 'diary', 'projects', 'assistants', 'engine'];
const MAX_CHATS = 8;
const MAX_PROJECTS = 4;
const MAX_ARCHIVED = 4;
/** How many rows each press on "… more chats" adds. */
const MORE_STEP = 50;
type Listed = 'chats' | 'projects' | 'archived';

interface Item { key: string; label: string; hint?: string; title?: string; /** The words around a match in a file's text. */ excerpt?: string; icon: LucideIcon; run: () => void; /** Lists more of its group; the box stays open. */ more?: true }

/**
 * ⌘K / Ctrl+K, in every mode and on every page: one box that finds chats, projects, files in projects, places and Settings pages, and jumps there.
 * It replaces the rail's inline filter (which sat inside the collapsed "More" fold in Agents mode, so ⌘K showed nothing there, L38-019).
 */
export function CommandPalette() {
  const t = useT();
  const shell = useContext(ShellContext);
  const facts = useNavFacts();
  const novie = useNovieHome().on;
  const { chats, projects } = useWorkspace();
  const [open, setOpen] = useState(false);
  const [query, setQuery] = useState('');
  const [active, setActive] = useState(0);
  const [chatText, setChatText] = useState<{ query: string; ids: Set<string>; truncated: boolean; failed: boolean } | null>(null);
  const [more, setMore] = useState<{ query: string; steps: Partial<Record<Listed, number>> }>({ query: '', steps: {} });
  const [fileText, setFileText] = useState<(ProjectFileTextSearch & { query: string }) | null>(null);
  const listRef = useRef<HTMLDivElement>(null);
  const inputRef = useRef<HTMLInputElement>(null);

  useEffect(() => {
    const show = () => { setQuery(''); setActive(0); setOpen(true); };
    const onKey = (e: KeyboardEvent) => {
      if (e.isComposing || e.altKey || e.shiftKey || !(e.metaKey || e.ctrlKey) || e.key.toLowerCase() !== 'k') return;
      e.preventDefault();
      setOpen((was) => { if (!was) { setQuery(''); setActive(0); } return !was; });
    };
    window.addEventListener('keydown', onKey);
    window.addEventListener(PALETTE_EVENT, show);
    return () => { window.removeEventListener('keydown', onKey); window.removeEventListener(PALETTE_EVENT, show); };
  }, []);

  useEffect(() => { if (!open) setMore({ query: '', steps: {} }); }, [open]);

  // A text longer than the server takes is searched by its beginning, and the box says so.
  const { q, cut } = searchQuery(query);
  // Titles match here, message text on the server (debounced), the same split the chat list always had (#1450). Like the files' answer below it counts
  // only for the text it was asked for: Enter right after a new text never opens a chat found for the old one.
  const askChatText = open && q.length >= 2;
  useEffect(() => {
    if (!askChatText) { setChatText(null); return undefined; }
    let live = true;
    const id = window.setTimeout(() => {
      searchChatText(q)
        .then((r) => { if (live) setChatText({ query: q, ids: new Set(r.chats), truncated: r.truncated, failed: false }); })
        .catch(() => { if (live) setChatText({ query: q, ids: new Set(), truncated: false, failed: true }); });
    }, 250);
    return () => { live = false; window.clearTimeout(id); };
  }, [askChatText, q]);
  const chatAnswer = chatText?.query === q ? chatText : null;

  // What is written in the files of the person's projects is matched on the server too, where it offers that (#2953). An answer counts only for
  // the text it was asked for; a server without this search is asked once, and names are then all there is.
  const askFileText = open && q.length >= 2 && projectFileTextSearchOffered();
  useEffect(() => {
    if (!askFileText) { setFileText(null); return undefined; }
    let live = true;
    const id = window.setTimeout(() => {
      searchProjectFileText(q)
        .then((r) => { if (live) setFileText({ ...r, query: q }); })
        .catch(() => { if (live) setFileText({ files: [], truncated: false, failed: true, query: q }); });
    }, 300);
    return () => { live = false; window.clearTimeout(id); };
  }, [askFileText, q]);
  const fileAnswer = fileText?.query === q ? fileText : null;
  const pending = (askChatText && !chatAnswer) || (askFileText && !fileAnswer);

  const close = () => setOpen(false);
  const openSettings = (slug: string) => { if (shell) shell.openSettings(SETTINGS_PAGES[slug]); else window.location.hash = `/settings/${slug}`; };

  const mailOn = useFeature('mail').on;
  const [groups, filesCut] = useMemo((): [{ label: string; items: Item[] }[], boolean] => {
    const places = (QUICK_PLACES as Place[]).filter((id) => surfaceVisible(id, facts));
    const settingsPages = [...SETTINGS_PAGE_LIST.filter((n) => facts.isAdmin || !(SETTINGS_ADMIN_ONLY as readonly string[]).includes(n)), ...(mailOn ? ['Mail'] : [])];
    const names = { place: (id: Place) => (novie && id === 'agents' ? t('shell.mode.novie') : surfaceLabel(t, id)), settings: (page: string) => t('rail.settingsDestination', { page: settingsPageLabel(t, page) }), page: (page: string) => settingsPageLabel(t, page) };
    const placeIcon = (id: Place) => (novie && id === 'agents' ? Sunrise : PLACE_ICON[id]);
    const live = chats.filter((c) => !c.archived);
    const out: { label: string; items: Item[] }[] = [];
    const chatItem = (c: (typeof live)[number]): Item => ({ key: `chat:${c.id}`, label: c.title || t('rail.untitledChat'), hint: projects.find((p) => p.id === c.projectId)?.name, icon: MessageCircle, run: () => go('chat', c.id) });
    // The things you do and the Settings front door: listed when nothing is typed, and found by their name when something is (so "sett" finds Settings).
    const newChat: Item = { key: 'new-chat', label: t('rail.newChat'), icon: SquarePen, run: () => go('chat') };
    // With Novie there is no box that makes a task of what is typed.
    const newTask: Item[] = !novie && surfaceVisible('agents', facts) ? [{ key: 'new-task', label: t('rail.agent.newTask'), icon: SquarePen, run: () => go('agents') }] : [];
    const settingsRoot: Item = { key: 'settings', label: t('common.settings'), icon: Settings, run: () => { if (shell) shell.openSettings(); else window.location.hash = '/settings'; } };
    if (!q) {
      const jump: Item[] = [
        newChat,
        ...newTask,
        ...places.map((id): Item => ({ key: `place:${id}`, label: names.place(id), icon: placeIcon(id), run: () => go(id) })),
        settingsRoot,
      ];
      out.push({ label: t('rail.goTo'), items: jump });
      const recent = [...live].sort((a, b) => (b.updatedAt || 0) - (a.updatedAt || 0)).slice(0, MAX_CHATS).map(chatItem);
      if (recent.length) out.push({ label: t('rail.recent'), items: recent });
      return [out, false];
    }
    const has = (s: string | undefined) => searchText(s || '').includes(q);
    // The first few of a group, then a row that says how many are left and lists more of them.
    const add = (kind: Listed, label: string, items: Item[], first: number, rest: (n: number) => string) => {
      const shown = first + (more.query === q ? more.steps[kind] ?? 0 : 0);
      const left = items.length - shown;
      const row: Item[] = left > 0 ? [{ key: `more:${kind}`, label: rest(left), icon: ChevronDown, more: true, run: () => setMore((m) => { const steps = m.query === q ? m.steps : {}; return { query: q, steps: { ...steps, [kind]: (steps[kind] ?? 0) + MORE_STEP } }; }) }] : [];
      if (items.length) out.push({ label, items: [...items.slice(0, shown), ...row] });
    };
    const projectNames = new Map(projects.map((p) => [p.id, p.name]));
    const chatMatches = (c: (typeof chats)[number]) => has(c.title) || (!!c.projectId && has(projectNames.get(c.projectId))) || !!chatAnswer?.ids.has(c.id);
    const projectItem = (p: (typeof projects)[number], excerpt?: string): Item => ({ key: `project:${p.id}`, label: p.name, excerpt, icon: FolderKanban, run: () => go('projects', p.id) });
    add('chats', t('rail.allChats'), live.filter(chatMatches).map(chatItem), MAX_CHATS, (n) => t.plural('rail.moreChats', n));
    add('projects', surfaceLabel(t, 'projects'), projects.filter((p) => !p.archived && has(p.name)).map((p) => projectItem(p)), MAX_PROJECTS, (n) => t.plural('rail.moreProjects', n));
    const dest = destinationHits(q, places.concat(surfaceVisible('spaces', facts) ? ['spaces'] : []), settingsPages, names)
      .map((d): Item => d.kind === 'place'
        ? { key: `place:${d.id}`, label: d.label, icon: placeIcon(d.id), run: () => go(d.id) }
        : { key: `settings:${d.id}`, label: d.label, hint: d.via ? t('rail.matchesWord', { word: d.via }) : undefined, icon: Settings, run: () => openSettings(d.slug) });
    const actions = q.length >= 2 ? [newChat, ...newTask, settingsRoot].filter((i) => i.label.toLowerCase().includes(q)) : [];
    if (actions.length || dest.length) out.push({ label: t('rail.goTo'), items: [...actions, ...dest] });
    const byName = fileHits(projects, q, FILE_RESULTS_MAX + 1).map((f) => ({ id: `${f.projectId}/${f.file}`, projectId: f.projectId, projectName: f.projectName, name: f.file }));
    const found = mergeProjectFileHits(byName, fileAnswer?.files ?? [], projects, FILE_RESULTS_MAX + 1);
    const files = found.slice(0, FILE_RESULTS_MAX).map((f): Item => ({ key: `file:${f.id}`, label: f.name, hint: f.projectName, title: t('rail.fileInProject', { file: f.name, project: f.projectName }), excerpt: f.excerpt, icon: FileText, run: () => goPath('projects', f.projectId, 'file', f.name) }));
    if (files.length) out.push({ label: t('rail.filesInProjects'), items: files });
    // What is put away is found too, under its own heading at the end. A file in an archived project (by its name) leads to the project.
    const archived = projects.filter((p) => p.archived).flatMap((p): Item[] => {
      const file = q.length < 2 || has(p.name) ? undefined : (p.files ?? []).find((f) => typeof f?.name === 'string' && has(f.name));
      return file || has(p.name) ? [projectItem(p, file?.name.normalize('NFC'))] : [];
    }).concat(chats.filter((c) => c.archived && chatMatches(c)).map(chatItem));
    add('archived', t('rail.headingArchived'), archived, MAX_ARCHIVED, (n) => t.plural('rail.moreArchived', n));
    return [out, found.length > FILE_RESULTS_MAX];
  }, [q, chats, projects, facts, mailOn, novie, chatAnswer, fileAnswer, more, t, shell]);

  const flat = groups.flatMap((g) => g.items);
  const safeActive = Math.min(active, Math.max(0, flat.length - 1));
  useEffect(() => { listRef.current?.querySelector<HTMLElement>('[data-active="true"]')?.scrollIntoView({ block: 'nearest' }); }, [safeActive, flat.length]);

  const choose = (item: Item | undefined) => {
    if (!item) return;
    // The row that lists more is gone after it: the keyboard stays in the field, and the first new row is the chosen one.
    if (item.more) { item.run(); inputRef.current?.focus(); return; }
    close(); item.run();
  };
  // "Nothing matches" only when all of it was searched.
  const truncated = !!chatAnswer?.truncated || !!fileAnswer?.truncated;
  const shortQuery = cut ? `${q.slice(0, 40).replace(/[\uD800-\uDBFF]$/, '')}…` : query;
  const nothing = pending ? t('rail.searching')
    : chatAnswer?.failed ? t('rail.chatsFailed')
      : truncated || fileAnswer?.failed ? t('rail.noMatchPart', { query: shortQuery })
        : cut ? t('rail.noMatchCut', { count: SEARCH_MAX_QUERY }) : t('rail.noMatch', { query });
  const archivedFiles = !pending && askFileText && !fileAnswer?.failed && projects.some((p) => p.archived && !!p.files?.length);
  let index = -1;
  const body: ReactNode = flat.length === 0
    ? <p className="palette-empty" role="status">{nothing}</p>
    : groups.map((g) => (
      <div key={g.label} role="group" aria-label={g.label} className="palette-group">
        <div className="palette-label">{g.label}</div>
        {g.items.map((item) => {
          index += 1;
          const mine = index;
          const Icon = item.icon;
          return (
            <button key={item.key} type="button" id={`palette-opt-${mine}`} role="option" aria-selected={mine === safeActive} data-active={mine === safeActive} data-palette-item=""
              onMouseMove={() => setActive(mine)} onMouseDown={item.more ? (e) => e.preventDefault() : undefined} onClick={() => choose(item)} title={item.title} className={cn('palette-row', item.excerpt && 'has-excerpt', mine === safeActive && 'on')}>
              <Icon className="i s" strokeWidth={1.6} aria-hidden />
              <span className="ell" data-testid="palette-label">{item.label}</span>
              {item.hint && <span className="sr-only">, </span>}
              {item.hint && <span className="hint ell" data-testid="palette-hint">{item.hint}</span>}
              {item.excerpt && <span className="sr-only">, </span>}
              {item.excerpt && <span className="excerpt" data-testid="palette-excerpt">{highlightSegments(item.excerpt.normalize('NFC'), q).map((s) => (s.match ? <mark key={s.key}>{s.text}</mark> : s.text))}</span>}
            </button>
          );
        })}
      </div>
    ));

  return (
    <Dialog open={open} onOpenChange={setOpen}>
      <DialogContent className="palette" data-palette="" pinnedClose={false}>
        <DialogTitle className="sr-only">{t('rail.searchChats')}</DialogTitle>
        <DialogDescription className="sr-only">{t('rail.searchLabel')}</DialogDescription>
        <label className="palette-field">
          <Search className="i s" strokeWidth={1.6} aria-hidden />
          <input
            ref={inputRef}
            data-palette-input=""
            role="combobox"
            aria-expanded="true"
            aria-controls="palette-list"
            aria-activedescendant={flat.length ? `palette-opt-${safeActive}` : undefined}
            aria-label={t('rail.searchLabel')}
            placeholder={t('rail.searchPlaceholder')}
            value={query}
            onChange={(e) => { setQuery(e.target.value); setActive(0); }}
            onKeyDown={(e) => {
              if (e.key === 'ArrowDown') { e.preventDefault(); setActive((safeActive + 1) % Math.max(1, flat.length)); }
              else if (e.key === 'ArrowUp') { e.preventDefault(); setActive((safeActive - 1 + flat.length) % Math.max(1, flat.length)); }
              else if (e.key === 'Enter') { e.preventDefault(); choose(flat[safeActive]); }
            }}
          />
        </label>
        <div id="palette-list" ref={listRef} role="listbox" aria-label={t('rail.goTo')} className="palette-list">{body}</div>
        {fileAnswer?.failed && <p className="palette-note" role="status">{t('rail.filesFailed')}</p>}
        {flat.length > 0 && chatAnswer?.failed && <p className="palette-note" role="status">{t('rail.chatsFailed')}</p>}
        {flat.length > 0 && cut && <p className="palette-note" role="status">{t('rail.searchCut', { count: SEARCH_MAX_QUERY })}</p>}
        {flat.length === 0 && archivedFiles && <p className="palette-note" role="status">{t('rail.archivedFilesSkipped')}</p>}
        {flat.length > 0 && (truncated || filesCut) && <p className="palette-note" role="status">{t('rail.filesTruncated')}</p>}
      </DialogContent>
    </Dialog>
  );
}
