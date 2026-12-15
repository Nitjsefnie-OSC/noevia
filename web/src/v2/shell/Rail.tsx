import { useEffect, useRef, useState, type ReactNode } from 'react';
import {
  Archive, ArchiveRestore, ArrowLeft, Bot, BookOpen, LogOut, Cpu, Download, FolderInput, FolderKanban, LayoutGrid, ListFilter,
  MessageCircle, MoreHorizontal, PanelLeftClose, PanelLeftOpen, Pencil, Pin, PinOff, Plus, Search, Settings, SlidersHorizontal, SquarePen, Trash2,
  ChevronRight, Code2, FileText, Hash, Library, Users, type LucideIcon, Activity, ListChecks, Workflow, OctagonX, Play } from 'lucide-react';
import { cn } from '../lib/utils';
import { plainError } from '../lib/errors';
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
import { DEFAULT_LAYOUT, visibleRailSections, type AgentRailEntry, type RailEntry } from './layout-model';
import { useAgentStop } from './AgentStop';
import { useRecentRuns } from './agent-recent';
import { ARCHIVED_EVENT, takeArchivedRequest } from '../lib/entry-routes';
import '../i18n/common';
import '../i18n/shell';
import { useT } from '../i18n';
import '../i18n/engine';
import '../i18n/diary';
import { surfaceLabel } from '../i18n/labels';
import { WIRE_CODE_TASK_MODE } from '../../shared/legacy-wire-names';
import type { Health } from '../data/workspaces';
import { openPalette } from './CommandPalette';
import type { RailMode } from './rail-mode';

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
  settings: { icon: Settings },
};

type Nav = (s: Surface, sub?: string) => void;

function RailRow({
  icon: Icon, label, active, collapsed, onClick, trailing, danger, disabled, primary,
}: { icon: LucideIcon; label: string; active?: boolean; collapsed: boolean; onClick?: () => void; trailing?: ReactNode; danger?: boolean; disabled?: boolean; primary?: boolean }) {
  const row = (
    <button
      type="button"
      onClick={onClick}
      disabled={disabled}
      aria-label={collapsed ? label : undefined}
      aria-current={active ? 'page' : undefined}
      className={cn('nav-i', primary && 'primary', danger && 'danger text-danger', disabled && 'pointer-events-none opacity-60')}
    >
      <Icon className="i" strokeWidth={1.6} />
      {!collapsed && <span>{label}</span>}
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

function SectionLabel({ children, trailing }: { children: ReactNode; trailing?: ReactNode }) {
  return (
    <div className="side-label">
      <span>{children}</span>
      {trailing}
    </div>
  );
}

const LIST_ROW_BASE = 'recent group';
const LIST_ROW = LIST_ROW_BASE;

/** The one Projects entry in the rail: its heading opens the Projects surface, the rows are the person's projects. */
function ProjectsList({ nav, active }: { nav: Nav; active: boolean }) {
  const { projects } = useWorkspace();
  const t = useT();
  const shown = projects.filter((p) => !p.archived).sort((a, b) => Number(!!b.pinned) - Number(!!a.pinned)).slice(0, 8);
  return (
    <section aria-label={surfaceLabel(t, 'projects')} className="flex flex-col">
      <div className="side-label">
        <button type="button" onClick={() => nav('projects')} aria-current={active ? 'page' : undefined} className="row side-link">
          <FolderKanban className="i s" strokeWidth={1.6} />
          {surfaceLabel(t, 'projects')}
        </button>
        <button type="button" className="icon-btn xs" aria-label={t('rail.newProject')} onClick={() => go('projects', 'new')}><Plus className="i s" strokeWidth={1.6} /></button>
      </div>
      {shown.map((p) => (
        <button key={p.id} type="button" onClick={() => nav('projects', p.id)} className="recent sub">
          <span className="ell">{p.name}</span>
        </button>
      ))}
    </section>
  );
}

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
    <ul className="flex flex-col">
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

  const row = (c: ChatRow) => (
    <div key={c.id} data-chat-row={c.id} data-restored={restoredShown && restored === c.id ? '' : undefined}
      className={cn(LIST_ROW, 'pr-1', restoredShown && restored === c.id && 'bg-selected text-fg')}>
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
          className="flex h-full min-w-0 flex-1 items-center gap-2 text-left no-underline"
        >
          {c.pinned && <Pin className="size-3 shrink-0 text-fg-subtle" strokeWidth={1.75} aria-label={t('rail.pinned')} />}
          {c.mode === WIRE_CODE_TASK_MODE && <Code2 className="size-3 shrink-0 text-fg-subtle" strokeWidth={1.75} aria-label={t('rail.task')} />}
          <span className="ell">{c.title || t('rail.untitledChat')}</span>
          <span className="end group-hover:hidden group-focus-within:hidden">{shortAge(c.updatedAt)}</span>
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
    <section ref={listRef} aria-label={t('rail.allChats')} className="flex flex-col">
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

      {pinned.length > 0 && <div className="side-label"><span>{t('rail.pinned')}</span></div>}
      {pinned.map(row)}
      {pinned.length > 0 && rest.length > 0 && <div className="side-label"><span>{t('rail.recent')}</span></div>}
      {rest.map(row)}
      {searchFailed && <span role="alert" className="px-2 py-1.5 text-xs text-danger">{t('rail.searchChatsFailed')}</span>}
      {error && <span role="alert" className="px-2 py-1.5 text-xs text-danger">{error}</span>}
      {visible.length === 0 && !error && (
        <span className="px-2 py-1.5 text-xs text-fg-subtle">{!loaded ? t('rail.loadingChats') : q ? t('rail.noMatch', { query: query ?? '' }) : showArchived ? t('rail.nothingArchived') : t('rail.noChats')}</span>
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

/** Focus the Agents composer once the page has drawn it (the rail's "New task" goes to the composer, not to a list). */
function focusComposer(): void {
  let tries = 0;
  const tick = () => {
    const el = document.querySelector<HTMLElement>('main textarea:not([disabled])');
    if (el) { el.focus(); return; }
    if (++tries < 30) requestAnimationFrame(tick);
  };
  requestAnimationFrame(tick);
}

/** What the Agents list needs from the shell: which embedded apps answer (Workflows shows only while n8n does), the Workflows row's switch, and whether Recent shows. */
export interface AgentNav {
  health: Health;
  /** Settings > Layout: whether the Workflows row shows (default: yes). */
  items?: AgentRailEntry[];
  recent?: 'show' | 'hide';
}

/** Chat's list: projects, then chats, in the order Settings > Layout saved. Collapsed, only the Projects icon is drawn. */
function ChatList({ surface, collapsed, rail, nav }: { surface: Surface | null; collapsed: boolean; rail: RailEntry[]; nav: Nav }) {
  const t = useT();
  if (collapsed) return <RailRow icon={FolderKanban} label={surfaceLabel(t, 'projects')} collapsed active={surface === 'projects'} onClick={() => nav('projects')} />;
  return (
    <>
      {visibleRailSections(rail).map((id) => id === 'projects'
        ? <ProjectsList key={id} nav={nav} active={surface === 'projects'} />
        : <RecentsList key={id} onOpen={(chatId) => nav('chat', chatId)} />)}
    </>
  );
}

/** Agents' list: the one New task entry lives in the primary slot above; here are Workflows (while n8n answers), the recent runs and the global Stop. */
function AgentsList({ surface, collapsed, agentNav, nav, onNavigate, stopFirst }: { surface: Surface | null; collapsed: boolean; agentNav: AgentNav; nav: Nav; onNavigate?: () => void; stopFirst?: boolean }) {
  const t = useT();
  const parts = useHashParts();
  const onAgents = surface === 'agents';
  const openRun = onAgents && parts[0] === 'tasks' && parts[1] ? parts[1] : null;
  const recent = useRecentRuns();
  const stop = useAgentStop();
  const { needsYou } = useActiveTasks();
  const workflowsOn = (agentNav.items ?? DEFAULT_LAYOUT.agentRail).some((e) => e.id === 'workflows' && e.visible);
  const stopSection = stop.shown && (
        // The global Stop sits in the rail, outside the Agents page's own layout, so it is always one step away in Agents.
        <section aria-label={t('rail.agent.controls')} data-agent-stop={stop.paused ? 'paused' : 'running'} className={cn('flex flex-col gap-0.5', stopFirst ? 'border-b border-border pb-3' : 'border-t border-border pt-3')}>
          {stop.paused
            ? <RailRow icon={Play} label={t('rail.agent.resume')} collapsed={collapsed} disabled={stop.busy} onClick={stop.resume}
                trailing={<span className="text-xs text-warning">{t('rail.agent.pausedBadge')}</span>} />
            : <RailRow icon={OctagonX} label={t('rail.agent.stop')} collapsed={collapsed} danger disabled={stop.busy} onClick={stop.askStop} />}
          {!collapsed && <p role="status" className={cn('px-2 text-xs', stop.note?.tone === 'error' ? 'text-danger' : 'text-fg-subtle')}>{stop.note?.text ?? ''}</p>}
          {stop.dialog}
        </section>
  );
  return (
    <>
      {stopFirst && stopSection}
      {/* The task list is its own page (#/agents/tasks), a different one from New task, which is the Agents home with the composer. */}
      <RailRow icon={ListChecks} label={t('rail.agent.tasks')} collapsed={collapsed} active={onAgents && parts[0] === 'tasks' && !openRun}
        onClick={() => nav('agents', 'tasks')}
        trailing={needsYou > 0 ? <span aria-label={t('rail.waiting', { count: needsYou })} className="badge">{needsYou}</span> : null} />
      {agentNav.health.n8n && workflowsOn && (
        <RailRow icon={Workflow} label={t('rail.agent.workflows')} collapsed={collapsed} active={onAgents && parts[0] === 'workflows'} onClick={() => nav('agents', 'workflows')} />
      )}
      {!collapsed && agentNav.recent !== 'hide' && recent && recent.length > 0 && (
        <section aria-label={t('rail.recent')} data-agent-recent="" className="flex flex-col">
          <div className="side-label"><span>{t('rail.recent')}</span></div>
          {recent.map((r) => (
            <button key={r.id} type="button" data-recent-run={r.id} aria-current={openRun === r.id ? 'page' : undefined}
              onClick={() => { goPath('agents', 'tasks', r.id); onNavigate?.(); }}
              className="recent">
              <span className="ell">{r.title}</span>
              {r.createdAt ? <span className="end">{shortAge(r.createdAt)}</span> : null}
            </button>
          ))}
        </section>
      )}
      {!stopFirst && stopSection}
    </>
  );
}

/** Diary's list: the two things you do in a diary. Sharing, Extras and Storage are settings, reached from Diary's own page. */
function DiaryList({ collapsed }: { collapsed: boolean }) {
  const t = useT();
  const sub = useSubroute();
  const onFiles = sub === 'files';
  return (
    <>
      <RailRow icon={BookOpen} label={t('diary.tab.journal')} collapsed={collapsed} active={!onFiles} onClick={() => go('diary')} />
      <RailRow icon={FileText} label={t('diary.tab.files')} collapsed={collapsed} active={onFiles} onClick={() => go('diary', 'files')} />
    </>
  );
}

/**
 * The slot under Search that follows the mode: New chat, New task, or nothing in Diary (its list is the two things you do there).
 * Agents' New task opens the composer; the Tasks row under it is the task list page (#/agents/tasks), a different page.
 */
export function RailPrimary({ mode, collapsed, onNavigate }: { mode: RailMode; collapsed: boolean; onNavigate?: () => void }) {
  const t = useT();
  const parts = useHashParts();
  const surface = useSurface();
  if (mode === 'diary') return null;
  const agents = mode === 'agents';
  return (
    <RailRow
      icon={SquarePen}
      label={t(agents ? 'rail.agent.newTask' : 'rail.newChat')}
      collapsed={collapsed}
      primary
      active={agents && surface === 'agents' && parts[0] !== 'tasks' && parts[0] !== 'workflows'}
      onClick={() => { go(agents ? 'agents' : 'chat'); if (agents) focusComposer(); onNavigate?.(); }}
    />
  );
}

/** The mode's own list: the only part of the rail that differs between Chat, Agents and Diary. */
export function RailList({ mode, surface, collapsed, rail, agentNav, onNavigate, stopFirst }: {
  mode: RailMode; surface: Surface | null; collapsed: boolean; rail: RailEntry[]; agentNav: AgentNav; onNavigate?: () => void;
  /** The phone drawer is the only way to Stop all there, so it puts the control first, where it is seen without scrolling. */
  stopFirst?: boolean;
}) {
  const nav: Nav = (s, sub) => { go(s, sub); onNavigate?.(); };
  return (
    <div data-rail-list={mode} className="flex flex-col gap-3 pb-3">
      {mode === 'agents' ? <AgentsList surface={surface} collapsed={collapsed} agentNav={agentNav} nav={nav} onNavigate={onNavigate} stopFirst={stopFirst} />
        : mode === 'diary' ? <DiaryList collapsed={collapsed} />
        : <ChatList surface={surface} collapsed={collapsed} rail={rail} nav={nav} />}
    </div>
  );
}

/**
 * The one profile button (it replaces the separate Settings row and account row): avatar, name and a small engine status dot. Its menu holds
 * Settings and Sign out, so exactly one control in the rail opens Settings.
 */
export function ProfileButton({ collapsed, onSettings }: { collapsed: boolean; onSettings: () => void }) {
  const { user, signOut } = useSession();
  const stats = useEngineStats();
  const t = useT();
  const name = user.displayName || user.username;
  const status = !stats ? '' : stats.up === false ? 'err' : 'ok';
  return (
    <DropdownMenu>
      <DropdownMenuTrigger asChild>
        <button type="button" data-profile-button="" aria-label={t('rail.account', { name })} className="profile">
          <span aria-hidden className="avatar">{name.slice(0, 1).toUpperCase()}</span>
          {!collapsed && <span className="who ell">{name}</span>}
          {!collapsed && status && <span aria-label={status === 'err' ? t('rail.engineDown') : t('rail.engineIdle')} className={cn('dot ml-auto', status)} />}
        </button>
      </DropdownMenuTrigger>
      <DropdownMenuContent align="start" side="top">
        <DropdownMenuLabel>{user.role === 'admin' ? t('rail.userAdmin', { username: user.username }) : user.username}</DropdownMenuLabel>
        <DropdownMenuItem onSelect={onSettings}><Settings /> {t('common.settings')}</DropdownMenuItem>
        <DropdownMenuSeparator />
        <DropdownMenuItem onSelect={() => void signOut().catch(() => window.alert(t('shell.signOutFailed')))}><LogOut /> {t('common.signOut')}</DropdownMenuItem>
      </DropdownMenuContent>
    </DropdownMenu>
  );
}

/** The search field at the top of the rail: it is the ⌘K palette's door, the same in every mode. */
export function RailSearch({ collapsed }: { collapsed: boolean }) {
  const t = useT();
  const field = (
    <button type="button" data-rail-search="" className="rail-search" aria-label={t('rail.searchChats')} title={t('rail.searchChatsShortcut', { keys: '⌘K' })} onClick={openPalette}>
      <Search className="i s" strokeWidth={1.6} aria-hidden />
      {!collapsed && <span className="ell">{t('rail.searchChats')}</span>}
      {!collapsed && <kbd aria-hidden>⌘K</kbd>}
    </button>
  );
  if (!collapsed) return field;
  return <Tooltip><TooltipTrigger asChild>{field}</TooltipTrigger><TooltipContent side="right">{t('rail.searchChats')}</TooltipContent></Tooltip>;
}

/**
 * The sidebar, one skeleton in every mode (L38 PR 3): header, Search (⌘K), the mode's primary action, the mode's list, one profile button.
 * Only the list changes with the mode, and a page that belongs to no mode (Settings, Engine) keeps the mode you were in.
 */
export function Rail({
  surface, mode, collapsed, rail, onToggle, onSettings, livePanel, agentNav, homeHref = '#/agents',
}: { surface: Surface | null; mode: RailMode; collapsed: boolean; rail: RailEntry[]; onToggle: () => void; onSettings: () => void; agentNav: AgentNav; /** Where the top-left brand link opens (default landing: Agents home, or Chat when Agents is off). */ homeHref?: string; /** The live engine panel's switch (shown only where there is room for the panel). */ livePanel?: { open: boolean; onToggle: () => void } }) {
  const t = useT();
  return (
    <nav
      aria-label={t('shell.nav.main')}
      data-rail-mode={mode}
      className={cn('side print:hidden transition-width duration-sheet ease-snap', collapsed ? 'collapsed w-rail-collapsed' : 'w-rail')}
    >
      <div className="side-head">
        {!collapsed && <a href={homeHref} data-brand-home="" aria-label={t('shell.nav.homeLink')} className="brand"><NoeviaMark className="logo" />Noevia</a>}
        {!collapsed && <span className="sp" />}
        {livePanel && !collapsed && (
          <button type="button" className="icon-btn" data-live-panel-toggle aria-pressed={livePanel.open} aria-label={livePanel.open ? t('engine.anim.toggleHide') : t('engine.anim.toggleShow')} title={livePanel.open ? t('engine.anim.toggleHide') : t('engine.anim.toggleShow')} onClick={livePanel.onToggle}>
            <Activity className={cn('i', livePanel.open && 'text-fg')} strokeWidth={1.6} />
          </button>
        )}
        <button type="button" className="icon-btn" aria-label={collapsed ? t('rail.expand') : t('rail.collapse')} aria-expanded={!collapsed} onClick={onToggle}>
          {collapsed ? <PanelLeftOpen className="i" strokeWidth={1.6} /> : <PanelLeftClose className="i" strokeWidth={1.6} />}
        </button>
      </div>
      <div className="side-top">
        <RailSearch collapsed={collapsed} />
        <RailPrimary mode={mode} collapsed={collapsed} />
      </div>
      <div className="side-scroll">
        <RailList mode={mode} surface={surface} collapsed={collapsed} rail={rail} agentNav={agentNav} />
      </div>
      <div className="side-foot">
        <ProfileButton collapsed={collapsed} onSettings={onSettings} />
      </div>
    </nav>
  );
}
