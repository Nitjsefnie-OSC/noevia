import { Fragment, useContext, useEffect, useRef, useState, type ReactNode } from 'react';
import {
  Archive, ArchiveRestore, ArrowLeft, Bot, BookOpen, Clock, LogOut, Cpu, Download, FolderInput, FolderKanban, LayoutGrid, ListFilter,
  MessageCircle, MoreHorizontal, PanelLeftClose, PanelLeftOpen, Pencil, Pin, PinOff, Plus, Search, Server, Settings,
  SlidersHorizontal, Sparkles, SquarePen, Trash2, UtensilsCrossed, ChevronRight, Code2, Hash, Library, Users, type LucideIcon, Activity, ListChecks, Workflow, OctagonX, Play } from 'lucide-react';
import { cn } from '../lib/utils';
import { plainError } from '../lib/errors';
import { Button } from '../components/ui/button';
import { ScrollArea } from '../components/ui/scroll-area';
import { Tooltip, TooltipContent, TooltipTrigger } from '../components/ui/tooltip';
import { DropdownMenu, DropdownMenuContent, DropdownMenuItem, DropdownMenuLabel, DropdownMenuSeparator, DropdownMenuTrigger } from '../components/ui/dropdown-menu';
import {
  AlertDialog, AlertDialogAction, AlertDialogCancel, AlertDialogContent, AlertDialogDescription, AlertDialogFooter, AlertDialogHeader, AlertDialogTitle,
} from '../components/ui/alert-dialog';
import { useActiveTasks } from '../data/active-tasks';
import { useEngineStats } from '../data/engine-status';
import { useSession } from '../data/session';
import { shortAge, useWorkspace, type ChatRow } from '../data/workspace';
import { searchChatText } from '../../shared/api';
import { downloadChatExport } from '../../shared/chat-export';
import { archivePatch, restorePatch } from '../../shared/chat-archive';
import { chatMoveTargets } from '../../shared/chat-move';
import { hasTag, tagTree, type TagNode } from '../../shared/chat-organise';
import { parseSidebarQuery } from '../../shared/sidebar-search';
import { useFeature } from '../data/features';
import { FILTER_TAG_EVENT } from '../components/ChatLinks';
import { currentRoute, go, goPath, useHashParts, useSubroute, useSurface, type Surface } from './routes';
import { NoeviaMark } from '../components/NoeviaMark';
import { DEFAULT_LAYOUT, visibleRailSections, type AgentRailEntry, type AgentRailId, type RailEntry } from './layout-model';
import { quickActionVisible, surfaceVisible, type QuickActionId } from '../lib/unfinished-model';
import { useNavFacts } from './nav-facts';
import { useAgentStop } from './AgentStop';
import { FOCUS_RUN_EVENT, useRecentRuns } from './agent-recent';
import { ARCHIVED_EVENT, takeArchivedRequest } from '../lib/entry-routes';
import { destinationHits, fileHits, type Place } from '../lib/rail-search';
import { SETTINGS_ADMIN_ONLY, SETTINGS_PAGE_LIST } from '../lib/settings-search';
import { surfaceVisible as placeVisible } from '../lib/unfinished-model';
import '../i18n/common';
import '../i18n/shell';
import { useT } from '../i18n';
import '../i18n/engine';
import { settingsPageLabel, surfaceLabel } from '../i18n/labels';
import { WIRE_CODE_TASK_MODE } from '../../shared/legacy-wire-names';
import { ShellContext } from './shell-context';
import { usePref } from '../lib/persist';
import { WORKSPACES, type Health, type WorkspaceId } from '../data/workspaces';
import { AGENT_MODE, CLASSIC_MODE, setModeIntent } from './mode-intent';
import { SETTINGS_PAGES } from '../lib/entry-routes';

/** Each surface's icon. Its name comes from surfaceLabel(t, id): the interface language, not a string kept here. */
export const SURFACE_META: Record<Surface, { icon: LucideIcon }> = {
  chat: { icon: MessageCircle },
  agents: { icon: Bot },
  projects: { icon: FolderKanban },
  diary: { icon: BookOpen },
  engine: { icon: Cpu },
  spaces: { icon: Library },
  assistants: { icon: Users },
  ai: { icon: SlidersHorizontal },
  make: { icon: LayoutGrid },
};

const ORDER: Surface[] = ['chat', 'agents', 'projects', 'diary', 'assistants', 'engine'];
const RAIL_ORDER: Surface[] = [...ORDER.slice(0, -1), 'ai', ORDER[ORDER.length - 1]];

type Nav = (s: Surface, sub?: string) => void;

function RailRow({
  icon: Icon, label, active, collapsed, onClick, trailing, danger, disabled,
}: { icon: LucideIcon; label: string; active?: boolean; collapsed: boolean; onClick?: () => void; trailing?: ReactNode; danger?: boolean; disabled?: boolean }) {
  const row = (
    <button
      type="button"
      onClick={onClick}
      disabled={disabled}
      aria-label={collapsed ? label : undefined}
      aria-current={active ? 'page' : undefined}
      className={cn(
        'group flex h-row w-full items-center gap-2 rounded-md px-2 text-sm text-fg-muted transition-colors duration-instant hover:bg-hover hover:text-fg',
        active && 'bg-selected font-medium text-fg',
        danger && 'text-danger hover:text-danger',
        disabled && 'pointer-events-none opacity-60',
        collapsed && 'justify-center px-0',
      )}
    >
      <Icon className="size-4 shrink-0" strokeWidth={1.75} />
      {!collapsed && <span className="flex-1 truncate text-left">{label}</span>}
      {!collapsed && trailing}
    </button>
  );
  if (!collapsed) return row;
  return (
    <Tooltip>
      <TooltipTrigger asChild>{row}</TooltipTrigger>
      <TooltipContent side="right">{label}</TooltipContent>
    </Tooltip>
  );
}

/**
 * Gemini-style compact top actions: start something and see what's scheduled.
 * Diary stays a personal journal and nothing here links to it.
 */
const TOP_ACTIONS: { id: QuickActionId; label: 'rail.newChat' | 'rail.scheduled'; icon: LucideIcon; to: Surface; sub?: string }[] = [
  { id: 'new', label: 'rail.newChat', icon: SquarePen, to: 'chat' },
  { id: 'scheduled', label: 'rail.scheduled', icon: Clock, to: 'agents', sub: 'tasks' },
];

function QuickActions({ collapsed, nav }: { collapsed: boolean; nav: Nav }) {
  const facts = useNavFacts();
  const t = useT();
  return (
    <section aria-label={t('rail.quickActions')} className="flex flex-col gap-0.5">
      {TOP_ACTIONS.filter((a) => quickActionVisible(a.id, facts)).map((a) => (
        <RailRow key={a.id} icon={a.icon} label={t(a.label)} collapsed={collapsed} onClick={() => nav(a.to, a.sub)} />
      ))}
    </section>
  );
}

function Surfaces({ surface, collapsed, nav, hideProjects, hideChat }: { surface: Surface | null; collapsed: boolean; nav: Nav; hideProjects: boolean; hideChat: boolean }) {
  const { needsYou } = useActiveTasks();
  const stats = useEngineStats();
  const busy = !!stats?.up && (stats.gpuPercent ?? 0) >= 20;
  const facts = useNavFacts();
  const t = useT();
  return (
    <section aria-label={t('rail.surfaces')} className="flex flex-col gap-0.5">
      {RAIL_ORDER.filter((s) => !(hideProjects && s === 'projects') && !(hideChat && s === 'chat') && surfaceVisible(s, facts)).map((s) => (
        <RailRow
          key={s}
          icon={SURFACE_META[s].icon}
          label={surfaceLabel(t, s)}
          collapsed={collapsed}
          active={surface === s}
          onClick={() => nav(s)}
          trailing={
            s === 'agents' ? needsYou > 0 ? <span aria-label={t('rail.waiting', { count: needsYou })} className="rounded-sm bg-selected px-1.5 text-xs text-fg">{needsYou}</span> : null
            : s === 'engine' ? (stats ? <span aria-label={stats.up === false ? t('rail.engineDown') : busy ? t('rail.gpuBusy') : t('rail.engineIdle')} className={cn('size-1.5 rounded-full', stats.up === false ? 'bg-danger' : busy ? 'bg-success' : 'border border-fg-subtle')} /> : null)
            : null
          }
        />
      ))}
    </section>
  );
}

const PROJECT_ICON: Record<string, LucideIcon> = { server: Server, sparkles: Sparkles, utensils: UtensilsCrossed };

function SectionLabel({ children, trailing }: { children: ReactNode; trailing?: ReactNode }) {
  return (
    <div className="flex h-7 items-center justify-between pr-1 pl-2 text-xs text-fg-subtle">
      <span>{children}</span>
      {trailing}
    </div>
  );
}

const LIST_ROW_BASE = 'group flex w-full min-w-0 items-center gap-2 rounded-md px-2 text-sm transition-colors duration-instant hover:bg-hover hover:text-fg';
const LIST_ROW = `${LIST_ROW_BASE} h-row`;

/** The one Projects entry in the rail: its heading opens the Projects surface, the rows are the person's projects. */
function ProjectsList({ nav, active }: { nav: Nav; active: boolean }) {
  const { projects } = useWorkspace();
  const t = useT();
  const shown = projects.filter((p) => !p.archived).sort((a, b) => Number(!!b.pinned) - Number(!!a.pinned)).slice(0, 8);
  return (
    <section aria-label={surfaceLabel(t, 'projects')} className="flex flex-col gap-0.5">
      <div className="flex items-center gap-0.5">
        <button type="button" onClick={() => nav('projects')} aria-current={active ? 'page' : undefined} className={cn(LIST_ROW, 'flex-1 text-fg-muted', active && 'bg-selected font-medium text-fg')}>
          <FolderKanban className="size-4 shrink-0" strokeWidth={1.75} />
          <span className="flex-1 truncate text-left">{surfaceLabel(t, 'projects')}</span>
        </button>
        <Button variant="ghost" size="icon-sm" aria-label={t('rail.newProject')} onClick={() => go('projects', 'new')}><Plus strokeWidth={1.75} /></Button>
      </div>
      {shown.map((p) => {
        const Icon = PROJECT_ICON[p.icon ?? ''] ?? FolderKanban;
        return (
          <button key={p.id} type="button" onClick={() => nav('projects', p.id)} className={cn(LIST_ROW, 'pl-4 text-fg')}>
            <Icon className="size-4 shrink-0 text-brand" strokeWidth={1.75} />
            <span className="flex-1 truncate text-left">{p.name}</span>
          </button>
        );
      })}
    </section>
  );
}

/** The rail header's Search button asks the chat list to open its filter (it may be in a drawer). */
export const RAIL_SEARCH_EVENT = 'noevia:rail-search';

function ChatRowMenu({
  chat, onPin, onRename, onMove, onExport, onArchive, onDelete,
}: {
  chat: ChatRow; onPin: () => void; onRename: () => void; onMove: (projectId: string | null) => void;
  onExport: () => void; onArchive: () => void; onDelete: () => void;
}) {
  const { projects } = useWorkspace();
  const t = useT();
  const targets = chatMoveTargets(projects, chat);
  return (
    <DropdownMenu>
      <DropdownMenuTrigger asChild>
        <button
          type="button"
          aria-label={t('rail.chatActions', { title: chat.title })}
          title={t('rail.moreActions')}
          className="flex size-6 phone:min-h-touch phone:min-w-touch shrink-0 items-center justify-center rounded-sm text-fg-subtle opacity-0 transition-opacity duration-fast group-hover:opacity-100 group-focus-within:opacity-100 hover:bg-hover hover:text-fg focus-visible:opacity-100 data-[state=open]:opacity-100 [@media(hover:none)]:opacity-100 max-md:opacity-100"
        >
          <MoreHorizontal className="size-3.5" strokeWidth={1.75} />
        </button>
      </DropdownMenuTrigger>
      <DropdownMenuContent align="start" side="right">
        <DropdownMenuItem onSelect={onPin}>{chat.pinned ? <PinOff /> : <Pin />} {chat.pinned ? t('rail.unpin') : t('rail.pin')}</DropdownMenuItem>
        <DropdownMenuItem onSelect={onRename}><Pencil /> {t('rail.rename')}</DropdownMenuItem>
        <DropdownMenuItem onSelect={onExport}><Download /> {t('rail.exportMarkdown')}</DropdownMenuItem>
        <DropdownMenuSeparator />
        <DropdownMenuLabel>{t('rail.moveToProject')}</DropdownMenuLabel>
        {targets.map((p) => (
          <DropdownMenuItem key={p.id} onSelect={() => onMove(p.id)}>
            <FolderInput /> {p.name}
          </DropdownMenuItem>
        ))}
        {chat.projectId && <DropdownMenuItem onSelect={() => onMove(null)}><ArrowLeft /> {t('rail.removeFromProject')}</DropdownMenuItem>}
        {targets.length === 0 && !chat.projectId && <DropdownMenuItem disabled>{t('rail.noProjects')}</DropdownMenuItem>}
        <DropdownMenuSeparator />
        <DropdownMenuItem onSelect={onArchive}>{chat.archived ? <ArchiveRestore /> : <Archive />} {chat.archived ? t('rail.unarchive') : t('rail.archive')}</DropdownMenuItem>
        <DropdownMenuItem onSelect={onDelete} className="text-danger"><Trash2 /> {t('common.delete')}</DropdownMenuItem>
      </DropdownMenuContent>
    </DropdownMenu>
  );
}

/** C19: the tags on the person's chats as a tree ("work/clients" sits under "work"); choosing one filters the chat list by it. */
function TagTree({ nodes, onPick, open, toggle }: { nodes: TagNode[]; onPick: (path: string) => void; open: Record<string, boolean>; toggle: (path: string) => void }) {
  const t = useT();
  return (
    <ul className="flex flex-col gap-0.5">
      {nodes.map((tag) => (
        <li key={tag.path}>
          <div className="flex items-center gap-0.5">
            {tag.children.length > 0
              ? <button type="button" aria-label={open[tag.path] ? t('rail.hideTagsUnder', { path: tag.path }) : t('rail.showTagsUnder', { path: tag.path })} aria-expanded={!!open[tag.path]} onClick={() => toggle(tag.path)} className="flex size-6 shrink-0 items-center justify-center rounded-sm text-fg-subtle hover:bg-hover hover:text-fg"><ChevronRight className={cn('size-3.5 transition-transform duration-fast', open[tag.path] && 'rotate-90')} strokeWidth={1.75} /></button>
              : <span aria-hidden className="size-6 shrink-0" />}
            <button type="button" aria-label={t('rail.showChatsTagged', { path: tag.path })} onClick={() => onPick(tag.path)} className={cn(LIST_ROW, 'h-7 flex-1 gap-1 px-1.5 text-fg-muted')}>
              <Hash className="size-3.5 shrink-0 text-fg-subtle" strokeWidth={1.75} />
              <span className="flex-1 truncate text-left">{tag.name}</span>
              <span aria-hidden className="shrink-0 text-xs text-fg-subtle">{tag.count}</span>
            </button>
          </div>
          {tag.children.length > 0 && open[tag.path] && <div className="pl-4"><TagTree nodes={tag.children} onPick={onPick} open={open} toggle={toggle} /></div>}
        </li>
      ))}
    </ul>
  );
}

function RecentsList({ onOpen }: { onOpen: (id: string) => void }) {
  const { chats: rows, projects, loaded, error, patchChat, deleteChat, moveChat } = useWorkspace();
  const t = useT();
  const surface = useSurface();
  const openId = useSubroute();
  const [activeOnly, setActiveOnly] = useState(false);
  // `#/archived` (an old link to the archived chats) asks for the archived list; read once, whether the list was already on screen or appears later.
  const [showArchived, setShowArchived] = useState(() => takeArchivedRequest());
  useEffect(() => {
    const on = () => { if (takeArchivedRequest()) setShowArchived(true); };
    window.addEventListener(ARCHIVED_EVENT, on);
    return () => window.removeEventListener(ARCHIVED_EVENT, on);
  }, []);
  const [query, setQuery] = useState<string | null>(null);
  const [textHits, setTextHits] = useState<Set<string>>(new Set());
  const [searchFailed, setSearchFailed] = useState(false);
  const [renaming, setRenaming] = useState<string | null>(null);
  const [confirmDelete, setConfirmDelete] = useState<ChatRow | null>(null);
  // R4-1: leave a deleted chat only once its DELETE has settled, and only if it is still the open one, so no navigation runs while the write is in
  // flight. A refused delete keeps the chat open (the workspace error says why).
  const removeChat = (c: ChatRow) => deleteChat(c).then(() => {
    const now = currentRoute();
    if (now.surface === 'chat' && now.sub === c.id) go('chat');
  }, () => undefined);
  // R4-2: a chat unarchived from the archived list comes back to the main list, scrolled into view and marked for a moment, so it is not lost below the fold.
  const [restored, setRestored] = useState<string | null>(null);
  const listRef = useRef<HTMLElement>(null);
  const framing = useFeature('chatFraming').on;
  const [openTags, setOpenTags] = useState<Record<string, boolean>>({});
  const [tagsClosed, setTagsClosed] = useState(false);
  const searchRef = useRef<HTMLInputElement>(null);
  const focusSearch = useRef(false);

  useEffect(() => {
    const open = () => { focusSearch.current = true; setQuery((q) => q ?? ''); if (searchRef.current) { searchRef.current.focus(); focusSearch.current = false; } };
    window.addEventListener(RAIL_SEARCH_EVENT, open);
    return () => window.removeEventListener(RAIL_SEARCH_EVENT, open);
  }, []);
  // A tag chosen in the chat's Links panel filters the list the same way (only while chat organising is on).
  useEffect(() => {
    if (!framing) return;
    const onTag = (e: Event) => { const tag = (e as CustomEvent<{ tag?: string }>).detail?.tag; if (typeof tag === 'string' && tag) { focusSearch.current = false; setQuery(`#${tag}`); } };
    window.addEventListener(FILTER_TAG_EVENT, onTag);
    return () => window.removeEventListener(FILTER_TAG_EVENT, onTag);
  }, [framing]);
  // The field mounts on the render after the event: focus it then, not on a timer that can fire first.
  useEffect(() => { if (query !== null && focusSearch.current) { searchRef.current?.focus(); focusSearch.current = false; } }, [query]);

  const patch = (c: ChatRow, p: Partial<ChatRow>) => { void patchChat(c, p).catch(() => undefined); };
  const unarchive = (c: ChatRow) => {
    patch(c, restorePatch());
    setShowArchived(false);
    setQuery(null);
    if (activeOnly && !isActive(c)) setActiveOnly(false);
    setRestored(c.id);
  };
  const q = query?.trim().toLowerCase() ?? '';
  // C19: with chat organising on, `#tag` words filter by the chat's tags (a parent tag also matches the tags under it); the rest is the usual text match.
  const parsed = framing ? parseSidebarQuery(query ?? '') : { tags: [] as string[], text: q };
  const tagQuery = parsed.tags.length > 0;
  const textQuery = (tagQuery ? parsed.text : q).toLowerCase();
  // #1450 parity: titles match here, message text on the server (debounced).
  useEffect(() => {
    setSearchFailed(false);
    if (tagQuery || q.length < 2) { setTextHits(new Set()); return; }
    let live = true;
    const id = window.setTimeout(() => { searchChatText(q).then((r) => { if (live) setTextHits(new Set(r.chats)); }).catch(() => { if (live) { setTextHits(new Set()); setSearchFailed(true); } }); }, 250);
    return () => { live = false; window.clearTimeout(id); };
  }, [q, tagQuery]);
  const projectName = (c: ChatRow) => projects.find((p) => p.id === c.projectId)?.name;
  // "Active" = touched in the last day (the server keeps no unread state yet).
  const isActive = (c: ChatRow) => Date.now() - (c.updatedAt || 0) < 86400000;
  const visible = rows
    .filter((c) => !!c.archived === showArchived)
    .filter((c) => !activeOnly || isActive(c))
    .filter((c) => !tagQuery || parsed.tags.every((tag) => hasTag(c, tag)))
    .filter((c) => !textQuery || c.title.toLowerCase().includes(textQuery) || projectName(c)?.toLowerCase().includes(textQuery) || (!tagQuery && textHits.has(c.id)));
  const pinned = visible.filter((c) => c.pinned);
  const rest = visible.filter((c) => !c.pinned);
  const archivedCount = rows.filter((c) => c.archived).length;
  // The restored row appears once its list save lands; then it is scrolled to and keeps its mark for a few seconds.
  const restoredShown = !!restored && !showArchived && visible.some((c) => c.id === restored && !c.archived);
  useEffect(() => {
    if (!restoredShown || !restored) return undefined;
    listRef.current?.querySelector<HTMLElement>(`[data-chat-row="${CSS.escape(restored)}"]`)?.scrollIntoView({ block: 'nearest' });
    const id = window.setTimeout(() => setRestored(null), 4000);
    return () => window.clearTimeout(id);
  }, [restoredShown, restored]);
  const tags = framing ? tagTree(rows) : [];
  // C22: besides chats, typed text finds the places Noevia has, Settings pages (by name or task word) and files in the person's projects.
  const navFacts = useNavFacts();
  const shell = useContext(ShellContext);
  const settingsPages = SETTINGS_PAGE_LIST.filter((n) => navFacts.isAdmin || !(SETTINGS_ADMIN_ONLY as readonly string[]).includes(n));
  const destinations = !tagQuery && !showArchived ? destinationHits(textQuery, (['chat', 'agents', 'projects', 'diary', 'assistants', 'engine'] as Place[]).filter((id) => placeVisible(id, navFacts)), settingsPages, { place: (id) => surfaceLabel(t, id), settings: (page) => t('rail.settingsDestination', { page: settingsPageLabel(t, page) }), page: (page) => settingsPageLabel(t, page) }) : [];
  const fileMatches = !tagQuery && !showArchived ? fileHits(projects, textQuery) : [];
  const openDestination = (d: (typeof destinations)[number]) => { if (d.kind === 'place') go(d.id); else if (shell) shell.openSettings(SETTINGS_PAGES[d.slug]); else window.location.hash = `/settings/${d.slug}`; };

  const row = (c: ChatRow) => (
    <div key={c.id} data-chat-row={c.id} data-restored={restoredShown && restored === c.id ? '' : undefined}
      className={cn(LIST_ROW, 'phone:min-h-touch pr-1 text-fg-muted', restoredShown && restored === c.id && 'bg-selected text-fg')}>
      {renaming === c.id ? (
        <input
          autoFocus
          defaultValue={c.title}
          aria-label={t('rail.chatName')}
          className="h-6 min-w-0 flex-1 rounded-sm bg-field px-1.5 text-sm text-fg outline-none"
          onBlur={(e) => { const title = e.currentTarget.value.trim(); if (title && title !== c.title) patch(c, { title }); setRenaming(null); }}
          onKeyDown={(e) => {
            if (e.key === 'Enter') e.currentTarget.blur();
            if (e.key === 'Escape') setRenaming(null);
          }}
        />
      ) : (
        <a
          href={`#/chat/${encodeURIComponent(c.id)}`}
          onClick={(e) => {
            if (e.metaKey || e.ctrlKey || e.shiftKey || e.altKey || e.button !== 0) return;
            e.preventDefault();
            onOpen(c.id);
          }}
          aria-current={surface === 'chat' && openId === c.id ? 'page' : undefined}
          className={cn('flex h-full min-w-0 flex-1 items-center gap-2 text-left text-fg-muted no-underline hover:text-fg', surface === 'chat' && openId === c.id && 'text-fg')}
        >
          {c.pinned && <Pin className="size-3 shrink-0 text-fg-subtle" strokeWidth={1.75} aria-label={t('rail.pinned')} />}
          {c.mode === WIRE_CODE_TASK_MODE && <Code2 className="size-3 shrink-0 text-fg-subtle" strokeWidth={1.75} aria-label={t('rail.task')} />}
          <span className={cn('flex-1 truncate', surface === 'chat' && openId === c.id && 'font-medium text-fg')}>{c.title || t('rail.untitledChat')}</span>
          <span className="shrink-0 text-xs text-fg-subtle group-hover:hidden group-focus-within:hidden">{shortAge(c.updatedAt)}</span>
        </a>
      )}
      <ChatRowMenu
        chat={c}
        onPin={() => patch(c, { pinned: !c.pinned })}
        onRename={() => setRenaming(c.id)}
        onMove={(projectId) => { void moveChat(c, projectId).catch(() => undefined); }}
        onExport={() => { void downloadChatExport(c.id).catch((e) => window.alert(plainError(e, t('rail.exportFailed')))); }}
        onArchive={() => (c.archived ? unarchive(c) : patch(c, archivePatch()))}
        onDelete={() => setConfirmDelete(c)}
      />
    </div>
  );

  return (
    <section ref={listRef} aria-label={t('rail.allChats')} className="flex flex-col gap-0.5">
      <SectionLabel
        trailing={
          <span className="flex items-center gap-0.5">
            <Tooltip>
              <TooltipTrigger asChild>
                <button
                  type="button"
                  aria-label={activeOnly ? t('rail.showAllChats') : t('rail.showActiveChats')}
                  aria-pressed={activeOnly}
                  onClick={() => setActiveOnly(!activeOnly)}
                  className={cn('flex size-6 items-center justify-center rounded-sm text-fg-subtle hover:bg-hover hover:text-fg', activeOnly && 'bg-selected text-fg')}
                >
                  <ListFilter className="size-3.5" strokeWidth={1.75} />
                </button>
              </TooltipTrigger>
              <TooltipContent side="right">{activeOnly ? t('rail.showAll') : t('rail.onlyActive')}</TooltipContent>
            </Tooltip>
          </span>
        }
      >
        {showArchived ? t('rail.headingArchived') : t('rail.headingAll')}
      </SectionLabel>
      {query !== null && (
        <label className="mx-1 mb-1 flex h-8 items-center gap-2 rounded-md bg-bg px-2 focus-within:ring-2 focus-within:ring-brand">
          <Search className="size-3.5 shrink-0 text-fg-subtle" strokeWidth={1.75} />
          <input
            ref={searchRef}
            value={query}
            onChange={(e) => setQuery(e.target.value)}
            onKeyDown={(e) => { if (e.key === 'Escape') { setQuery(null); requestAnimationFrame(() => document.querySelector<HTMLElement>('[data-rail-search]')?.focus()); } }}
            placeholder={framing ? t('rail.searchPlaceholderTags') : t('rail.searchPlaceholder')}
            aria-label={framing ? t('rail.searchLabelTags') : t('rail.searchLabel')}
            className="min-w-0 flex-1 bg-transparent text-sm text-fg outline-none placeholder:text-fg-subtle"
          />
        </label>
      )}
      {framing && !q && tags.length > 0 && (
        <div role="group" aria-label={t('rail.tags')} className="flex flex-col gap-0.5 pb-1">
          <button type="button" aria-expanded={!tagsClosed} onClick={() => setTagsClosed(!tagsClosed)} className="flex h-6 items-center gap-1 px-2 text-xs text-fg-subtle hover:text-fg">
            <ChevronRight className={cn('size-3 transition-transform duration-fast', tagsClosed ? '' : 'rotate-90')} strokeWidth={1.75} /> {t('rail.tags')}
          </button>
          {!tagsClosed && <TagTree nodes={tags} onPick={(path) => setQuery(`#${path}`)} open={openTags} toggle={(path) => setOpenTags((o) => ({ ...o, [path]: !o[path] }))} />}
        </div>
      )}
      {destinations.length > 0 && (
        <div role="group" aria-label={t('rail.goTo')} className="flex flex-col gap-0.5 pb-1">
          <span className="px-2 pt-1 text-xs text-fg-subtle">{t('rail.goTo')}</span>
          {destinations.map((d) => (
            <button key={`${d.kind}:${d.id}`} type="button" onClick={() => openDestination(d)} className={cn(LIST_ROW, 'text-fg-muted')} title={d.kind === 'settings' && d.via ? `${d.label} (${t('rail.matchesWord', { word: d.via })})` : d.label}>
              <span className="min-w-0 flex-1 truncate text-left">{d.label}{d.kind === 'settings' && d.via ? <span className="text-fg-subtle"> · {t('rail.matchesWord', { word: d.via })}</span> : null}</span>
            </button>
          ))}
        </div>
      )}
      {fileMatches.length > 0 && (
        <div role="group" aria-label={t('rail.filesInProjects')} className="flex flex-col gap-0.5 pb-1">
          <span className="px-2 pt-1 text-xs text-fg-subtle">{t('rail.filesInProjects')}</span>
          {fileMatches.map((f) => (
            <button key={`${f.projectId}:${f.file}`} type="button" onClick={() => go('projects', f.projectId)} className={cn(LIST_ROW_BASE, 'min-h-row py-1.5 text-fg-muted')} title={t('rail.fileInProject', { file: f.file, project: f.projectName })}>
              {/* noevia#2964: file name and project are stacked, each truncating on its own line, so a long file name never hides the project. */}
              <span className="flex min-w-0 flex-1 flex-col text-left" data-testid="rail-file-result">
                <span className="truncate" data-testid="rail-file-name">{f.file}</span>
                {/* Screen readers would run name and project together; the comma is read, not shown. */}
                <span className="sr-only">, </span>
                <span className="truncate text-xs text-fg-subtle" data-testid="rail-file-project">{f.projectName}</span>
              </span>
            </button>
          ))}
        </div>
      )}
      {pinned.length > 0 && <span className="px-2 pt-1 text-xs text-fg-subtle">{t('rail.pinned')}</span>}
      {pinned.map(row)}
      {pinned.length > 0 && rest.length > 0 && <span className="px-2 pt-1 text-xs text-fg-subtle">{t('rail.recent')}</span>}
      {rest.map(row)}
      {searchFailed && <span role="alert" className="px-2 py-1.5 text-xs text-danger">{t('rail.searchChatsFailed')}</span>}
      {error && <span role="alert" className="px-2 py-1.5 text-xs text-danger">{error}</span>}
      {visible.length === 0 && !error && (
        <span className="px-2 py-1.5 text-xs text-fg-subtle">{!loaded ? t('rail.loadingChats') : q ? t(destinations.length || fileMatches.length ? 'rail.noMatchSeeAbove' : 'rail.noMatch', { query: query ?? '' }) : showArchived ? t('rail.nothingArchived') : t('rail.noChats')}</span>
      )}
      <button type="button" onClick={() => setShowArchived(!showArchived)} className={cn(LIST_ROW, 'text-xs text-fg-subtle')}>
        {showArchived ? <ArrowLeft className="size-3.5" strokeWidth={1.75} /> : <Archive className="size-3.5" strokeWidth={1.75} />}
        <span className="flex-1 truncate text-left">{showArchived ? t('rail.backToChats') : archivedCount ? t('rail.archivedChatsCount', { count: archivedCount }) : t('rail.archivedChats')}</span>
      </button>
      <AlertDialog open={confirmDelete !== null} onOpenChange={(o) => { if (!o) setConfirmDelete(null); }}>
        <AlertDialogContent>
          <AlertDialogHeader>
            <AlertDialogTitle>{t('rail.deleteTitle', { title: confirmDelete?.title ?? '' })}</AlertDialogTitle>
            <AlertDialogDescription>{t('rail.deleteBody')}</AlertDialogDescription>
          </AlertDialogHeader>
          <AlertDialogFooter>
            <AlertDialogCancel>{t('common.cancel')}</AlertDialogCancel>
            <AlertDialogAction onClick={() => { const c = confirmDelete; setConfirmDelete(null); if (c) void removeChat(c); }}>{t('common.delete')}</AlertDialogAction>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>
    </section>
  );
}

/**
 * The rail's four sections in the order and visibility chosen in Settings → Layout. Collapsed rails
 * draw only the icon sections (quick actions, surfaces).
 */
export function RailSections({
  surface, collapsed, rail, onNavigate,
}: { surface: Surface | null; collapsed: boolean; rail: RailEntry[]; onNavigate?: () => void }) {
  // The list of every place opens Engine as Models, in Classic mode, wherever the list is shown.
  const nav: Nav = (s, sub) => { if (s === 'engine') setModeIntent(CLASSIC_MODE); go(s, sub); onNavigate?.(); };
  const ids = visibleRailSections(rail, collapsed);
  const projectsShown = ids.includes('projects');
  // "New chat" and the "Chat" row went to the same place: the row stays only when Quick actions is switched off.
  const newChatShown = ids.includes('quick');
  return (
    <div className="flex flex-col gap-3 pb-3">
      {ids.map((id) => {
        switch (id) {
          case 'quick': return <QuickActions key={id} collapsed={collapsed} nav={nav} />;
          case 'surfaces': return <Surfaces key={id} surface={surface} collapsed={collapsed} nav={nav} hideProjects={projectsShown} hideChat={newChatShown} />;
          case 'projects': return <ProjectsList key={id} nav={nav} active={surface === 'projects'} />;
          default: return <RecentsList key={id} onOpen={(chatId) => nav('chat', chatId)} />;
        }
      })}
    </div>
  );
}

/** What Agent mode's rail needs from the shell: which embedded apps answer, which one is open, and how to open one (same as the workspace strip). */
export interface AgentNav {
  health: Health;
  active: Exclude<WorkspaceId, 'noevia'> | null;
  onPick: (id: WorkspaceId) => void;
  /** Settings > Layout: the movable rows in order, and whether Recent shows. Defaults: every row, in the Standard order. */
  items?: AgentRailEntry[];
  recent?: 'show' | 'hide';
}

/**
 * Agent mode's rail (redesign 1G slice 09): the agent's own places first, then everything else one click away in a disclosure below them.
 * Every entry is an existing route or embedded app with its existing gate; nothing here grants access. Workflows (n8n) and Hermes show only
 * while their health check answers, the same rule as the workspace strip. The Classic list is the unchanged RailSections, so no route is lost.
 */
export function AgentRailSections({
  surface, collapsed, rail, agentNav, onNavigate,
}: { surface: Surface | null; collapsed: boolean; rail: RailEntry[]; agentNav: AgentNav; onNavigate?: () => void }) {
  const t = useT();
  const facts = useNavFacts();
  const sub = useSubroute();
  const { needsYou } = useActiveTasks();
  const [moreOpen, setMoreOpen] = usePref('agentRailMore', false);
  const nav: Nav = (s, subroute) => { go(s, subroute); onNavigate?.(); };
  const pick = (id: WorkspaceId) => { agentNav.onPick(id); onNavigate?.(); };
  const onAgents = surface === 'agents' && !agentNav.active;
  const onActivity = onAgents && sub === 'feed';
  const parts = useHashParts();
  // A run opened from Recent (#/agents/tasks/<run>) is the current row instead of Tasks, so one row is ever highlighted.
  const openRun = onAgents && parts[0] === 'tasks' && parts[1] ? parts[1] : null;
  const recent = useRecentRuns();
  const workflows = WORKSPACES.find((w) => w.id === 'n8n');
  const hermes = WORKSPACES.find((w) => w.id === 'hermes');
  const stop = useAgentStop();
  // Each movable row, drawn in the order Settings > Layout saved (the Standard order by default).
  const agentRow: Record<AgentRailId, ReactNode> = {
    tasks: (
      <RailRow
        icon={ListChecks}
        label={t('rail.agent.tasks')}
        collapsed={collapsed}
        active={onAgents && !onActivity && parts[0] !== 'workflows' && !openRun}
        onClick={() => nav('agents')}
        trailing={needsYou > 0 ? <span aria-label={t('rail.waiting', { count: needsYou })} className="rounded-sm bg-selected px-1.5 text-xs text-fg">{needsYou}</span> : null}
      />
    ),
    workflows: (
      <>
        {workflows && agentNav.health.n8n && (
          <RailRow icon={Workflow} label={t('rail.agent.workflows')} collapsed={collapsed} active={onAgents && parts[0] === 'workflows'} onClick={() => nav('agents', 'workflows')} />
        )}
        {hermes && agentNav.health.hermes && (
          <RailRow icon={Bot} label={hermes.name} collapsed={collapsed} active={agentNav.active === 'hermes'} onClick={() => pick('hermes')} />
        )}
      </>
    ),
    machines: (
      <>
        {surfaceVisible('engine', facts) && (
          <RailRow icon={Cpu} label={t('rail.agent.machines')} collapsed={collapsed} active={surface === 'engine' && !agentNav.active}
            onClick={() => { setModeIntent(AGENT_MODE); nav('engine'); }} />
        )}
      </>
    ),
    activity: <RailRow icon={Activity} label={t('rail.agent.activity')} collapsed={collapsed} active={onActivity} onClick={() => nav('agents', 'feed')} />,
  };
  return (
    <div data-agent-rail="" className="flex flex-col gap-3 pb-3">
      <section aria-label={t('rail.agent.section')} className="flex flex-col gap-0.5">
        <RailRow icon={SquarePen} label={t('rail.agent.newTask')} collapsed={collapsed} onClick={() => nav('agents')} />
        {(agentNav.items ?? DEFAULT_LAYOUT.agentRail).filter((e) => e.visible).map((e) => <Fragment key={e.id}>{agentRow[e.id]}</Fragment>)}
      </section>
      {collapsed ? (
        <div className="border-t border-border pt-3"><RailSections surface={null} collapsed rail={rail} onNavigate={onNavigate} /></div>
      ) : (
        <section aria-label={t('rail.agent.more')} className="flex flex-col gap-0.5">
          <button
            type="button"
            data-agent-rail-more=""
            aria-expanded={moreOpen}
            onClick={() => setMoreOpen(!moreOpen)}
            className="group flex h-row w-full items-center gap-2 rounded-md px-2 text-sm text-fg-subtle transition-colors duration-instant hover:bg-hover hover:text-fg"
          >
            <ChevronRight className={cn('size-4 shrink-0 transition-transform duration-instant motion-reduce:transition-none', moreOpen && 'rotate-90')} strokeWidth={1.75} aria-hidden />
            <span className="flex-1 truncate text-left">{t('rail.agent.more')}</span>
          </button>
          {/* The agent rows above already mark the current page; the classic list marks none, so one row is ever highlighted. */}
          {moreOpen && <div data-agent-rail-classic=""><RailSections surface={null} collapsed={false} rail={rail} onNavigate={onNavigate} /></div>}
        </section>
      )}
      {!collapsed && agentNav.recent !== 'hide' && recent && recent.length > 0 && (
        <section aria-label={t('rail.recent')} data-agent-recent="" className="flex flex-col gap-0.5">
          <p className="px-2 pb-1 text-xs font-medium text-fg-subtle">{t('rail.recent')}</p>
          {recent.map((r) => (
            <button key={r.id} type="button" data-recent-run={r.id} aria-current={openRun === r.id ? 'page' : undefined}
              onClick={() => { goPath('agents', 'tasks', r.id); window.dispatchEvent(new CustomEvent(FOCUS_RUN_EVENT, { detail: r.id })); onNavigate?.(); }}
              className={cn('flex h-row w-full items-center gap-2 rounded-md px-2 text-sm text-fg-muted transition-colors duration-instant hover:bg-hover hover:text-fg', openRun === r.id && 'bg-selected font-medium text-fg')}>
              <span className="min-w-0 flex-1 truncate text-left">{r.title}</span>
              {r.createdAt ? <span className="shrink-0 text-xs text-fg-subtle tabular-nums">{shortAge(r.createdAt)}</span> : null}
            </button>
          ))}
        </section>
      )}
      {stop.shown && (
        // The global Stop sits in the rail, outside the Agents page's own layout, so it is always one step away in Agent mode.
        <section aria-label={t('rail.agent.controls')} data-agent-stop={stop.paused ? 'paused' : 'running'} className="flex flex-col gap-0.5 border-t border-border pt-3">
          {stop.paused
            ? <RailRow icon={Play} label={t('rail.agent.resume')} collapsed={collapsed} disabled={stop.busy} onClick={stop.resume}
                trailing={<span className="text-xs text-warning">{t('rail.agent.pausedBadge')}</span>} />
            : <RailRow icon={OctagonX} label={t('rail.agent.stop')} collapsed={collapsed} danger disabled={stop.busy} onClick={stop.askStop} />}
          {!collapsed && <p role="status" className={cn('px-2 text-xs', stop.note?.tone === 'error' ? 'text-danger' : 'text-fg-subtle')}>{stop.note?.text ?? ''}</p>}
          {stop.dialog}
        </section>
      )}
    </div>
  );
}

/**
 * The signed-in person and their menu. `gear` adds a Settings button beside the name, only where nothing else in view opens Settings
 * (the phone's history sheet): the rail and the More sheet already have a Settings row.
 */
export function AccountRow({ collapsed, onSettings, gear = false }: { collapsed: boolean; onSettings: () => void; gear?: boolean }) {
  const { user, signOut } = useSession();
  const t = useT();
  const name = user.displayName || user.username;
  return (
    <div className={cn('flex items-center gap-2', collapsed && 'flex-col')}>
      <DropdownMenu>
        <DropdownMenuTrigger asChild>
          <button type="button" aria-label={t('rail.account', { name })} className="flex min-w-0 flex-1 items-center gap-2 rounded-md text-left hover:bg-hover">
            <span aria-hidden className="flex size-7 shrink-0 items-center justify-center rounded-full bg-selected text-xs font-medium">{name.slice(0, 1).toUpperCase()}</span>
            {!collapsed && <span className="flex-1 truncate text-sm">{name}</span>}
          </button>
        </DropdownMenuTrigger>
        <DropdownMenuContent align="start" side="top">
          <DropdownMenuLabel>{user.role === 'admin' ? t('rail.userAdmin', { username: user.username }) : user.username}</DropdownMenuLabel>
          <DropdownMenuItem onSelect={onSettings}><Settings /> {t('common.settings')}</DropdownMenuItem>
          <DropdownMenuSeparator />
          <DropdownMenuItem onSelect={() => void signOut().catch(() => window.alert(t('shell.signOutFailed')))}><LogOut /> {t('common.signOut')}</DropdownMenuItem>
        </DropdownMenuContent>
      </DropdownMenu>
      {gear && (
        <Button variant="ghost" size="icon-sm" aria-label={t('common.settings')} onClick={onSettings}>
          <Settings strokeWidth={1.75} />
        </Button>
      )}
    </div>
  );
}

export function Rail({
  surface, collapsed, rail, onToggle, onSettings, livePanel, agentNav,
}: { surface: Surface | null; collapsed: boolean; rail: RailEntry[]; onToggle: () => void; onSettings: () => void; /** Set in Agent mode: the rail leads with the agent's places. */ agentNav?: AgentNav; /** The live engine panel's switch (shown only where there is room for the panel). */ livePanel?: { open: boolean; onToggle: () => void } }) {
  const t = useT();
  return (
    <nav
      aria-label={t('shell.nav.main')}
      className={cn(
        'flex h-full shrink-0 flex-col bg-surface print:hidden transition-width duration-sheet ease-snap',
        collapsed ? 'w-rail-collapsed' : 'w-rail',
      )}
    >
      <div className={cn('flex h-topbar shrink-0 items-center gap-2 px-3', collapsed && 'justify-center px-0')}>
        {!collapsed && (
          <>
            <NoeviaMark className="text-fg" />
            <span className="flex-1 text-base font-medium tracking-tight">Noevia</span>
            <Button variant="ghost" size="icon-sm" aria-label={t('rail.searchChats')} data-rail-search title={t('rail.searchChatsShortcut', { keys: '⌘K' })} onClick={() => window.dispatchEvent(new Event(RAIL_SEARCH_EVENT))}><Search strokeWidth={1.75} /></Button>
          </>
        )}
        {livePanel && !collapsed && (
          <Button variant="ghost" size="icon-sm" data-live-panel-toggle aria-pressed={livePanel.open} aria-label={livePanel.open ? t('engine.anim.toggleHide') : t('engine.anim.toggleShow')} title={livePanel.open ? t('engine.anim.toggleHide') : t('engine.anim.toggleShow')} onClick={livePanel.onToggle}>
            <Activity strokeWidth={1.75} className={livePanel.open ? 'text-fg' : 'text-fg-muted'} />
          </Button>
        )}
        <Button variant="ghost" size="icon-sm" aria-label={collapsed ? t('rail.expand') : t('rail.collapse')} onClick={onToggle}>
          {collapsed ? <PanelLeftOpen strokeWidth={1.75} /> : <PanelLeftClose strokeWidth={1.75} />}
        </Button>
      </div>
      <ScrollArea className="flex-1 px-2">
        {agentNav
          ? <AgentRailSections surface={surface} collapsed={collapsed} rail={rail} agentNav={agentNav} />
          : <RailSections surface={surface} collapsed={collapsed} rail={rail} />}
      </ScrollArea>
      <div className="flex flex-col gap-1 border-t border-border p-2">
        <RailRow icon={Settings} label={t('common.settings')} collapsed={collapsed} onClick={onSettings} />
        <AccountRow collapsed={collapsed} onSettings={onSettings} />
      </div>
    </nav>
  );
}
