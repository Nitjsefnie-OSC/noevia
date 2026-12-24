import { useContext, useEffect, useMemo, useRef, useState, type ReactNode } from 'react';
import { Bot, BookOpen, Cpu, FileText, FolderKanban, MessageCircle, Search, Settings, SquarePen, Sunrise, Users, type LucideIcon } from 'lucide-react';
import { cn } from '../lib/utils';
import { Dialog, DialogContent, DialogDescription, DialogTitle } from '../components/ui/dialog';
import { projectFileTextSearchOffered, searchChatText, searchProjectFileText } from '../../shared/api';
import { FILE_RESULTS_MAX, SEARCH_MAX_QUERY, highlightSegments, mergeProjectFileHits, type ProjectFileTextSearch } from '../../shared/sidebar-search';
import { useWorkspace } from '../data/workspace';
import { useNavFacts } from './nav-facts';
import { useNovieHome } from './novie-home';
import { ShellContext } from './shell-context';
import { go, goPath } from './routes';
import { destinationHits, fileHits, type Place } from '../lib/rail-search';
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

interface Item { key: string; label: string; hint?: string; title?: string; /** The words around a match in a file's text. */ excerpt?: string; icon: LucideIcon; run: () => void }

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
  const [textHits, setTextHits] = useState<Set<string>>(new Set());
  const [fileText, setFileText] = useState<(ProjectFileTextSearch & { query: string }) | null>(null);
  const listRef = useRef<HTMLDivElement>(null);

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

  const q = query.trim().toLowerCase();
  // Titles match here, message text on the server (debounced), the same split the chat list always had (#1450).
  useEffect(() => {
    if (!open || q.length < 2) { setTextHits(new Set()); return undefined; }
    let live = true;
    const id = window.setTimeout(() => { searchChatText(q).then((r) => { if (live) setTextHits(new Set(r.chats)); }).catch(() => { if (live) setTextHits(new Set()); }); }, 250);
    return () => { live = false; window.clearTimeout(id); };
  }, [open, q]);

  // What is written in the files of the person's projects is matched on the server too, where it offers that (#2953). An answer counts only for
  // the text it was asked for; a server without this search is asked once, and names are then all there is.
  const askFileText = open && q.length >= 2 && q.length <= SEARCH_MAX_QUERY && projectFileTextSearchOffered();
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
  const filesPending = askFileText && !fileAnswer;

  const close = () => setOpen(false);
  const openSettings = (slug: string) => { if (shell) shell.openSettings(SETTINGS_PAGES[slug]); else window.location.hash = `/settings/${slug}`; };

  const [groups, filesCut] = useMemo((): [{ label: string; items: Item[] }[], boolean] => {
    const places = (QUICK_PLACES as Place[]).filter((id) => surfaceVisible(id, facts));
    const settingsPages = SETTINGS_PAGE_LIST.filter((n) => facts.isAdmin || !(SETTINGS_ADMIN_ONLY as readonly string[]).includes(n));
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
    const matchedChats = live.filter((c) => (c.title || '').toLowerCase().includes(q) || projects.find((p) => p.id === c.projectId)?.name.toLowerCase().includes(q) || textHits.has(c.id)).slice(0, MAX_CHATS).map(chatItem);
    if (matchedChats.length) out.push({ label: t('rail.allChats'), items: matchedChats });
    const matchedProjects = projects.filter((p) => !p.archived && p.name.toLowerCase().includes(q)).slice(0, MAX_PROJECTS)
      .map((p): Item => ({ key: `project:${p.id}`, label: p.name, icon: FolderKanban, run: () => go('projects', p.id) }));
    if (matchedProjects.length) out.push({ label: surfaceLabel(t, 'projects'), items: matchedProjects });
    const dest = destinationHits(q, places.concat(surfaceVisible('spaces', facts) ? ['spaces'] : []), settingsPages, names)
      .map((d): Item => d.kind === 'place'
        ? { key: `place:${d.id}`, label: d.label, icon: placeIcon(d.id), run: () => go(d.id) }
        : { key: `settings:${d.id}`, label: d.label, hint: d.via ? t('rail.matchesWord', { word: d.via }) : undefined, icon: Settings, run: () => openSettings(d.slug) });
    const actions = q.length >= 2 ? [newChat, ...newTask, settingsRoot].filter((i) => i.label.toLowerCase().includes(q)) : [];
    if (actions.length || dest.length) out.push({ label: t('rail.goTo'), items: [...actions, ...dest] });
    const byName = fileHits(projects, q).map((f) => ({ id: `${f.projectId}/${f.file}`, projectId: f.projectId, projectName: f.projectName, name: f.file }));
    const found = mergeProjectFileHits(byName, fileAnswer?.files ?? [], projects, FILE_RESULTS_MAX + 1);
    const files = found.slice(0, FILE_RESULTS_MAX).map((f): Item => ({ key: `file:${f.id}`, label: f.name, hint: f.projectName, title: t('rail.fileInProject', { file: f.name, project: f.projectName }), excerpt: f.excerpt, icon: FileText, run: () => goPath('projects', f.projectId, 'file', f.name) }));
    if (files.length) out.push({ label: t('rail.filesInProjects'), items: files });
    return [out, found.length > FILE_RESULTS_MAX];
  }, [q, chats, projects, facts, novie, textHits, fileAnswer, t, shell]);

  const flat = groups.flatMap((g) => g.items);
  const safeActive = Math.min(active, Math.max(0, flat.length - 1));
  useEffect(() => { listRef.current?.querySelector<HTMLElement>('[data-active="true"]')?.scrollIntoView({ block: 'nearest' }); }, [safeActive, flat.length]);

  const choose = (item: Item | undefined) => { if (!item) return; close(); item.run(); };
  let index = -1;
  const body: ReactNode = flat.length === 0
    ? <p className="palette-empty" role="status">{filesPending ? t('rail.searching') : t('rail.noMatch', { query })}</p>
    : groups.map((g) => (
      <div key={g.label} role="group" aria-label={g.label} className="palette-group">
        <div className="palette-label">{g.label}</div>
        {g.items.map((item) => {
          index += 1;
          const mine = index;
          const Icon = item.icon;
          return (
            <button key={item.key} type="button" id={`palette-opt-${mine}`} role="option" aria-selected={mine === safeActive} data-active={mine === safeActive} data-palette-item=""
              onMouseMove={() => setActive(mine)} onClick={() => choose(item)} title={item.title} className={cn('palette-row', item.excerpt && 'has-excerpt', mine === safeActive && 'on')}>
              <Icon className="i s" strokeWidth={1.6} aria-hidden />
              <span className="ell" data-testid="palette-label">{item.label}</span>
              {item.hint && <span className="sr-only">, </span>}
              {item.hint && <span className="hint ell" data-testid="palette-hint">{item.hint}</span>}
              {item.excerpt && <span className="sr-only">, </span>}
              {item.excerpt && <span className="excerpt" data-testid="palette-excerpt">{highlightSegments(item.excerpt, q).map((s) => (s.match ? <mark key={s.key}>{s.text}</mark> : s.text))}</span>}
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
        {(fileAnswer?.truncated || filesCut) && <p className="palette-note" role="status">{t('rail.filesTruncated')}</p>}
      </DialogContent>
    </Dialog>
  );
}
