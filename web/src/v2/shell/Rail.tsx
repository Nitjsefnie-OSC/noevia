import { Fragment, useCallback, useEffect, useLayoutEffect, useRef, useState, type KeyboardEvent, type ReactNode } from 'react';
import {
  Archive, ArchiveRestore, ArrowLeft, Bot, BookOpen, LogOut, Cpu, Download, FolderInput, FolderKanban, Layers, LayoutGrid, ListFilter,
  ChevronDown, Folder, MessageCircle, MoreHorizontal, PanelLeftClose, Pencil, Pin, PinOff, Plus, Paperclip, Search, Settings, Share2, SlidersHorizontal, SquarePen, Trash2, Waves,
  ChevronRight, Code2, FileText, Hash, Library, Users, type LucideIcon, KeyRound, ListChecks, OctagonX, Monitor, Play, ShieldAlert } from 'lucide-react';
import { cn } from '../lib/utils';
import { MOTION_DURATION } from '../lib/motion';
import {
  computeScrollTargetForIndex,
  computeVirtualWindow,
  DEFAULT_OVERSCAN,
  DESKTOP_ROW_HEIGHT,
  findScrollParent,
  MOBILE_ROW_HEIGHT,
  nextVirtualFocusIndex,
  VIRTUAL_CHAT_THRESHOLD,
  type VirtualWindow,
} from '../lib/virtual-chat-list';
import { plainError } from '../lib/errors';
import { Tooltip, TooltipContent, TooltipTrigger } from '../components/ui/tooltip';
import { DropdownMenu, DropdownMenuContent, DropdownMenuItem, DropdownMenuLabel, DropdownMenuSeparator, DropdownMenuTrigger } from '../components/ui/dropdown-menu';
import {
  AlertDialog, AlertDialogAction, AlertDialogCancel, AlertDialogContent, AlertDialogDescription, AlertDialogFooter, AlertDialogHeader, AlertDialogTitle,
} from '../components/ui/alert-dialog';
import { useSharingHidden } from '../data/diary-sharing';
import { useWaiting } from '../data/waiting';
import { counted } from '../lib/waiting-model';
import { useSession } from '../data/session';
import { shortAge, useWorkspace, type ChatRow } from '../data/workspace';
import { searchChatText } from '../../shared/api';
import { downloadChatExport } from '../../shared/chat-export';
import { clearGeneratedTitle } from '../data/chat-streams';
import { archivePatch, restorePatch } from '../../shared/chat-archive';
import { chatMoveTargets } from '../../shared/chat-move';
import { hasTag, tagTree, type TagNode } from '../../shared/chat-organise';
import { parseSidebarQuery, searchText } from '../../shared/sidebar-search';
import { useFeature } from '../data/features';
import { FILTER_TAG_EVENT } from '../components/ChatLinks';
import { currentRoute, go, goPath, useHashParts, useSubroute, useSurface, type Surface } from './routes';
import { visibleRailSections, type RailEntry } from './layout-model';
import { useAgentStop } from './AgentStop';
import { useAgentLabel } from './ModeSwitch';
import { useNovieHome } from './novie-home';
import { useHer } from '../data/novie-mood';
import { NovieThingsRailRows } from '../surfaces/NovieThings';
import { RECENT_RUNS, useRecentRuns } from './agent-recent';
import {
  createAgentChannel,
  deleteAgentChannel,
  isValidChannelName,
  useAgentChannels,
  type AgentChannel,
} from '../data/agents-channels';
import { useAgentsAvailable } from '../data/agents-availability';
import { ARCHIVED_EVENT, takeArchivedRequest } from '../lib/entry-routes';
import { Button } from '../components/ui/button';
import '../i18n/common';
import '../i18n/projects';
import '../i18n/shell';
import { useT } from '../i18n';
import '../i18n/engine';
import '../i18n/diary';
import { surfaceLabel } from '../i18n/labels';
import { WIRE_CODE_TASK_MODE } from '../../shared/legacy-wire-names';
import { openPalette } from './CommandPalette';
import type { RailMode } from './rail-mode';
import { CodeList } from './CodeList';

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
  code: { icon: Code2 },
  waiting: { icon: ShieldAlert },
};

type Nav = (s: Surface, sub?: string) => void;

export function RailRow({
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
function ProjectsList({ nav, active, sheet }: { nav: Nav; active: boolean; sheet?: boolean }) {
  const { projects } = useWorkspace();
  const t = useT();
  const openId = useSubroute();
  const shown = projects.filter((p) => !p.archived).sort((a, b) => Number(!!b.pinned) - Number(!!a.pinned)).slice(0, 8);
  return (
    <section aria-label={surfaceLabel(t, 'projects')} data-rail-section="projects" className="flex flex-col">
      <div className="side-label">
        <button type="button" onClick={() => nav('projects')} aria-current={active && (sheet || !openId) ? 'page' : undefined} className="row side-link">
          {sheet && <FolderKanban className="i s" strokeWidth={1.6} />}
          {surfaceLabel(t, 'projects')}
        </button>
        <button type="button" className="icon-btn xs" aria-label={t('rail.newProject')} onClick={() => nav('projects', 'new')}><Plus className="i s" strokeWidth={1.6} /></button>
      </div>
      {shown.map((p) => (
        <button key={p.id} type="button" onClick={() => nav('projects', p.id)} aria-current={!sheet && active && openId === p.id ? 'page' : undefined} className={sheet ? 'recent sub' : 'recent'}>
          {!sheet && <Folder className="i s" strokeWidth={1.6} aria-hidden />}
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
  // The menu gives the focus back to its button when it closes. The name's box comes after that, so it is the one that has it.
  const rename = useRef(false);
  return (
    <DropdownMenu>
      <DropdownMenuTrigger asChild>
        <button
          type="button"
          aria-label={t('rail.chatActions', { title: chat.title })}
          title={t('rail.moreActions')}
          data-row-menu=""
          className="flex size-6 phone:min-h-touch phone:min-w-touch shrink-0 items-center justify-center rounded-sm text-fg-subtle opacity-0 transition-opacity duration-fast group-hover:opacity-100 group-focus-within:opacity-100 hover:bg-hover hover:text-fg focus-visible:opacity-100 data-[state=open]:opacity-100 [@media(hover:none)]:opacity-100 max-md:opacity-100"
        >
          <MoreHorizontal className="size-3.5" strokeWidth={1.75} />
        </button>
      </DropdownMenuTrigger>
      <DropdownMenuContent align="start" side="right" onCloseAutoFocus={(e) => { if (!rename.current) return; rename.current = false; e.preventDefault(); onRename(); }}>
        <DropdownMenuItem onSelect={onPin}>{chat.pinned ? <PinOff /> : <Pin />} {chat.pinned ? t('rail.unpin') : t('rail.pin')}</DropdownMenuItem>
        <DropdownMenuItem onSelect={() => { rename.current = true; }}><Pencil /> {t('rail.rename')}</DropdownMenuItem>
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

let savedDesktopSidebarScrollTop: number | null = null;

/**
 * Windowed container for large sidebar chat histories (#4201). Mounts only the
 * visible rows plus a small overscan inside the nearest scroll container
 * (.side-scroll on desktop, .phone-menu-scroll in the phone's menu), keeping DOM
 * row counts bounded while preserving keyboard nav, scroll-to-active, and
 * scroll position across navigation.
 */
function VirtualChatRows({
  items,
  activeId,
  restoredId,
  resetKey,
  renderRow,
}: {
  items: ChatRow[];
  activeId: string | null;
  restoredId: string | null;
  resetKey: string;
  renderRow: (c: ChatRow) => ReactNode;
}) {
  const boxRef = useRef<HTMLDivElement>(null);
  const rowHeightRef = useRef<number>(DESKTOP_ROW_HEIGHT);
  const pendingFocusIdRef = useRef<string | null>(null);
  const lastScrolledActiveRef = useRef<string | null>(null);
  const lastScrolledRestoredRef = useRef<string | null>(null);
  const restoredScrollOnMountRef = useRef(false);
  const lastResetKeyRef = useRef(resetKey);

  const [win, setWin] = useState<VirtualWindow>(() => computeVirtualWindow({
    totalCount: items.length,
    rowHeight: DESKTOP_ROW_HEIGHT,
    scrollTop: 0,
    listTop: 0,
    viewportHeight: 600,
    overscan: DEFAULT_OVERSCAN,
  }));

  const measureGeometry = useCallback((scroller: HTMLElement) => {
    const box = boxRef.current;
    if (!box) return { scrollTop: scroller.scrollTop, listTop: 0, viewportHeight: scroller.clientHeight || 600, rowHeight: rowHeightRef.current };
    const isMobileSheet = scroller.classList.contains('phone-menu-scroll');
    const firstItem = box.querySelector<HTMLElement>('[role="listitem"]');
    const measuredH = firstItem ? Math.round(firstItem.getBoundingClientRect().height) : 0;
    if (measuredH >= 16) {
      rowHeightRef.current = measuredH;
    } else if (isMobileSheet && rowHeightRef.current === DESKTOP_ROW_HEIGHT) {
      rowHeightRef.current = MOBILE_ROW_HEIGHT;
    }
    const scrollerRect = scroller.getBoundingClientRect();
    const boxRect = box.getBoundingClientRect();
    const listTop = scrollerRect.height > 0
      ? Math.max(0, Math.round(boxRect.top - scrollerRect.top + scroller.scrollTop))
      : 0;
    // The Archived chats row stays at the bottom of the sidebar over the list (.side-archive), so what it covers is not on view.
    const covered = scroller.querySelector<HTMLElement>('.side-archive')?.offsetHeight ?? 0;
    const viewportHeight = (scroller.clientHeight || 600) - covered;
    return {
      scrollTop: scroller.scrollTop,
      listTop,
      viewportHeight,
      rowHeight: rowHeightRef.current,
    };
  }, []);

  const syncWindow = useCallback((scroller: HTMLElement | null) => {
    if (!scroller) return;
    const g = measureGeometry(scroller);
    const next = computeVirtualWindow({
      totalCount: items.length,
      rowHeight: g.rowHeight,
      scrollTop: g.scrollTop,
      listTop: g.listTop,
      viewportHeight: g.viewportHeight,
      overscan: DEFAULT_OVERSCAN,
    });
    setWin((prev) => (
      prev.start === next.start
      && prev.end === next.end
      && prev.topPad === next.topPad
      && prev.bottomPad === next.bottomPad
      && prev.totalHeight === next.totalHeight
        ? prev
        : next
    ));
  }, [items.length, measureGeometry]);

  // Attach passive scroll listener + ResizeObserver on the nearest scroll ancestor.
  useLayoutEffect(() => {
    const box = boxRef.current;
    const scroller = findScrollParent(box);
    if (!scroller) return undefined;

    if (!restoredScrollOnMountRef.current) {
      restoredScrollOnMountRef.current = true;
      if (scroller.classList.contains('side-scroll') && savedDesktopSidebarScrollTop !== null && scroller.scrollTop === 0) {
        scroller.scrollTop = savedDesktopSidebarScrollTop;
      }
    }

    syncWindow(scroller);

    const onScroll = () => {
      if (scroller.classList.contains('side-scroll')) {
        savedDesktopSidebarScrollTop = scroller.scrollTop;
      }
      syncWindow(scroller);
    };
    scroller.addEventListener('scroll', onScroll, { passive: true });

    let ro: ResizeObserver | null = null;
    if (typeof ResizeObserver !== 'undefined') {
      ro = new ResizeObserver(() => syncWindow(scroller));
      ro.observe(scroller);
    }

    return () => {
      scroller.removeEventListener('scroll', onScroll);
      ro?.disconnect();
    };
  }, [syncWindow]);

  // Reset scroll to top when the user switches archive/active filter or search query.
  useLayoutEffect(() => {
    if (lastResetKeyRef.current === resetKey) return;
    lastResetKeyRef.current = resetKey;
    const scroller = findScrollParent(boxRef.current);
    if (!scroller) return;
    scroller.scrollTop = 0;
    if (scroller.classList.contains('side-scroll')) {
      savedDesktopSidebarScrollTop = 0;
    }
    syncWindow(scroller);
  }, [resetKey, syncWindow]);

  // Scroll an off-screen active chat (e.g., ⌘K jump or deep link) into view without disturbing
  // scroll position when the user clicks an already-visible row.
  useEffect(() => {
    if (!activeId) {
      lastScrolledActiveRef.current = null;
      return;
    }
    if (lastScrolledActiveRef.current === activeId) return;
    const idx = items.findIndex((c) => c.id === activeId);
    if (idx < 0) return;
    const scroller = findScrollParent(boxRef.current);
    if (!scroller) return;
    lastScrolledActiveRef.current = activeId;
    const g = measureGeometry(scroller);
    const target = computeScrollTargetForIndex({
      index: idx,
      totalCount: items.length,
      rowHeight: g.rowHeight,
      scrollTop: g.scrollTop,
      listTop: g.listTop,
      viewportHeight: g.viewportHeight,
      align: 'center',
      stickyTopOffset: 44,
    });
    if (target !== null) {
      scroller.scrollTop = target;
      if (scroller.classList.contains('side-scroll')) {
        savedDesktopSidebarScrollTop = scroller.scrollTop;
      }
      syncWindow(scroller);
    }
  }, [activeId, items, measureGeometry, syncWindow]);

  // Scroll an unarchived/restored chat into view even when it lands deep in the list.
  useEffect(() => {
    if (!restoredId) {
      lastScrolledRestoredRef.current = null;
      return;
    }
    if (lastScrolledRestoredRef.current === restoredId) return;
    const idx = items.findIndex((c) => c.id === restoredId);
    if (idx < 0) return;
    const scroller = findScrollParent(boxRef.current);
    if (!scroller) return;
    lastScrolledRestoredRef.current = restoredId;
    const g = measureGeometry(scroller);
    const target = computeScrollTargetForIndex({
      index: idx,
      totalCount: items.length,
      rowHeight: g.rowHeight,
      scrollTop: g.scrollTop,
      listTop: g.listTop,
      viewportHeight: g.viewportHeight,
      align: 'center',
      stickyTopOffset: 44,
    });
    if (target !== null) {
      scroller.scrollTop = target;
      syncWindow(scroller);
    }
  }, [restoredId, items, measureGeometry, syncWindow]);

  // Complete deferred focus move after React mounts the target row slice.
  useLayoutEffect(() => {
    const id = pendingFocusIdRef.current;
    if (!id) return;
    const link = boxRef.current?.querySelector<HTMLElement>(`[data-chat-row="${CSS.escape(id)}"] a`);
    if (link) {
      pendingFocusIdRef.current = null;
      link.focus({ preventScroll: true });
    }
  }, [win.start, win.end, items]);

  const handleKeyDown = (e: KeyboardEvent<HTMLDivElement>) => {
    if (e.metaKey || e.ctrlKey || e.altKey) return;
    const target = e.target as HTMLElement | null;
    if (!target || target.tagName === 'INPUT' || target.tagName === 'TEXTAREA' || target.closest('[role="menu"]')) return;
    const rowEl = target.closest<HTMLElement>('[data-chat-row]');
    const curId = rowEl?.dataset.chatRow;
    if (!curId) return;
    const curIdx = items.findIndex((c) => c.id === curId);
    if (curIdx < 0) return;
    const scroller = findScrollParent(boxRef.current);
    const g = scroller ? measureGeometry(scroller) : { scrollTop: 0, listTop: 0, viewportHeight: 600, rowHeight: rowHeightRef.current };
    const pageSize = Math.max(1, Math.floor(g.viewportHeight / g.rowHeight) - 1);
    const nextIdx = nextVirtualFocusIndex({ key: e.key, currentIndex: curIdx, totalCount: items.length, pageSize });
    if (nextIdx === null || nextIdx === curIdx) return;
    e.preventDefault();
    const nextId = items[nextIdx].id;
    pendingFocusIdRef.current = nextId;
    if (scroller) {
      const nextScroll = computeScrollTargetForIndex({
        index: nextIdx,
        totalCount: items.length,
        rowHeight: g.rowHeight,
        scrollTop: g.scrollTop,
        listTop: g.listTop,
        viewportHeight: g.viewportHeight,
        align: 'nearest',
        stickyTopOffset: 44,
      });
      if (nextScroll !== null) {
        scroller.scrollTop = nextScroll;
        if (scroller.classList.contains('side-scroll')) {
          savedDesktopSidebarScrollTop = scroller.scrollTop;
        }
        syncWindow(scroller);
      }
    }
    const mountedLink = boxRef.current?.querySelector<HTMLElement>(`[data-chat-row="${CSS.escape(nextId)}"] a`);
    if (mountedLink) {
      pendingFocusIdRef.current = null;
      mountedLink.focus({ preventScroll: true });
    }
  };

  const slice = items.slice(win.start, win.end);
  return (
    <div
      ref={boxRef}
      role="list"
      data-virtual-chat-list=""
      onKeyDown={handleKeyDown}
      style={{ paddingTop: `${win.topPad}px`, paddingBottom: `${win.bottomPad}px` }}
      className="flex flex-col"
    >
      {slice.map((c, offset) => (
        <div key={c.id} role="listitem" aria-setsize={items.length} aria-posinset={win.start + offset + 1}>
          {renderRow(c)}
        </div>
      ))}
    </div>
  );
}

function RecentsList({ onOpen, sheet }: { onOpen: (id: string) => void; sheet?: boolean }) {
  const { chats: rows, projects, loaded, error, again, patchChat, deleteChat, moveChat } = useWorkspace();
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
  const q = searchText(query?.trim() ?? '');
  // C19: with chat organising on, `#tag` words filter by the chat's tags (a parent tag also matches the tags under it); the rest is the usual text match.
  const parsed = framing ? parseSidebarQuery(query ?? '') : { tags: [] as string[], text: q };
  const tagQuery = parsed.tags.length > 0;
  const textQuery = searchText(tagQuery ? parsed.text : q);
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
    .filter((c) => !textQuery || searchText(c.title).includes(textQuery) || searchText(projectName(c) ?? '').includes(textQuery) || (!tagQuery && textHits.has(c.id)));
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

  // Track chat rows present on initial load so only newly inserted rows animate in (no scroll/keyboard flicker).
  // Remove IDs from newChatIds once nv-list-in completes (or after a short fallback timeout) while keeping them
  // in seenChatIds so VirtualChatRows recycling and filter/archive remounts never replay the enter animation.
  const seenChatIds = useRef<{ seeded: boolean; ids: Set<string> }>({ seeded: false, ids: new Set() });
  const newChatTimers = useRef<Map<string, number>>(new Map());
  const [newChatIds, setNewChatIds] = useState<ReadonlySet<string>>(() => new Set());
  const clearNewChatId = useCallback((id: string) => {
    const timer = newChatTimers.current.get(id);
    if (timer !== undefined) {
      window.clearTimeout(timer);
      newChatTimers.current.delete(id);
    }
    setNewChatIds((prev) => {
      if (!prev.has(id)) return prev;
      const next = new Set(prev);
      next.delete(id);
      return next;
    });
  }, []);
  useEffect(() => () => {
    for (const timer of newChatTimers.current.values()) window.clearTimeout(timer);
    newChatTimers.current.clear();
  }, []);
  useLayoutEffect(() => {
    if (!loaded) return;
    const tracker = seenChatIds.current;
    if (!tracker.seeded) {
      tracker.seeded = true;
      for (const r of rows) tracker.ids.add(r.id);
      return;
    }
    const added: string[] = [];
    for (const r of rows) {
      if (!tracker.ids.has(r.id)) {
        tracker.ids.add(r.id);
        added.push(r.id);
      }
    }
    if (added.length > 0) {
      setNewChatIds((prev) => {
        const next = new Set(prev);
        for (const id of added) next.add(id);
        return next;
      });
      for (const id of added) {
        if (newChatTimers.current.has(id)) continue;
        const timer = window.setTimeout(() => clearNewChatId(id), MOTION_DURATION.sm + 80);
        newChatTimers.current.set(id, timer);
      }
    }
  }, [loaded, rows, clearNewChatId]);

  const row = (c: ChatRow) => (
    <div
      key={c.id}
      data-chat-row={c.id}
      data-restored={restoredShown && restored === c.id ? '' : undefined}
      onAnimationEnd={(e) => {
        if (e.animationName === 'nv-list-in') clearNewChatId(c.id);
      }}
      className={cn(LIST_ROW, 'pr-1', restoredShown && restored === c.id && 'bg-selected text-fg', newChatIds.has(c.id) && 'nv-list-item')}
    >
      {renaming === c.id ? (
        <input
          autoFocus
          defaultValue={c.title}
          aria-label={t('rail.chatName')}
          onFocus={(e) => e.currentTarget.select()}
          className="h-6 min-w-0 flex-1 rounded-sm bg-field px-1.5 text-sm text-fg outline-none"
          onBlur={(e) => { const title = e.currentTarget.value.trim(); if (title && title !== c.title) { clearGeneratedTitle(c.id); patch(c, { title }); } setRenaming(null); }}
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

  // The heading stands above the list or after the pinned chats. When the filter empties or fills the pinned ones it moves, and its button is a new one: that takes the focus over.
  const filterRef = useRef<HTMLButtonElement>(null);
  const filterHeld = useRef(false);
  useLayoutEffect(() => {
    if (filterHeld.current && document.activeElement !== filterRef.current) filterRef.current?.focus({ preventScroll: true });
    filterHeld.current = false;
  }, [activeOnly]);
  const heading = (
      <SectionLabel
        trailing={
          <span className="flex items-center gap-0.5">
            <Tooltip>
              <TooltipTrigger asChild>
                <button
                  ref={filterRef}
                  type="button"
                  aria-label={activeOnly ? t('rail.showAllChats') : t('rail.showActiveChats')}
                  aria-pressed={activeOnly}
                  onClick={(e) => { filterHeld.current = document.activeElement === e.currentTarget; setActiveOnly(!activeOnly); }}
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
        {showArchived ? t('rail.headingArchived') : t(sheet ? 'rail.headingAll' : 'rail.recentChats')}
      </SectionLabel>
  );

  return (
    <section ref={listRef} aria-label={t('rail.allChats')} data-rail-section="chats" className="flex flex-col">
      {/* The sidebar's list is Pinned, then Recent chats: with pinned chats the heading comes after them, not above both. */}
      {(sheet || pinned.length === 0) && heading}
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
      {pinned.length > 0 && (sheet ? rest.length > 0 && <div className="side-label"><span>{t('rail.recent')}</span></div> : heading)}
      {rest.length >= VIRTUAL_CHAT_THRESHOLD ? (
        <VirtualChatRows
          items={rest}
          activeId={surface === 'chat' ? openId : null}
          restoredId={restoredShown ? restored : null}
          resetKey={`${showArchived}:${activeOnly}:${q}`}
          renderRow={row}
        />
      ) : rest.map(row)}
      {searchFailed && <span role="alert" className="px-2 py-1.5 text-xs text-danger">{t('rail.searchChatsFailed')}</span>}
      {error && <span role="alert" className="px-2 py-1.5 text-xs text-danger">{error}</span>}
      {error && again && <Button size="sm" variant="ghost" data-chats-again="" className="self-start" onClick={again}>{t('common.tryAgain')}</Button>}
      {visible.length === 0 && !error && (
        <span className="px-2 py-1.5 text-xs text-fg-subtle">{!loaded ? t('rail.loadingChats') : q ? t('rail.noMatch', { query: query ?? '' }) : showArchived ? t('rail.nothingArchived') : t('rail.noChats')}</span>
      )}
      <button type="button" onClick={() => setShowArchived(!showArchived)} className={cn(LIST_ROW, sheet ? 'text-xs text-fg-subtle' : 'side-archive')}>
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

/** What the Agents list needs from the shell: whether the Sessions list shows. */
export interface AgentNav {
  recent?: 'show' | 'hide';
}

/** Chat's list: projects, then chats, in the order Settings > Layout saved. Collapsed, only the Projects icon is drawn. */
function ChatList({ surface, collapsed, rail, nav, sheet, extra }: { surface: Surface | null; collapsed: boolean; rail: RailEntry[]; nav: Nav; sheet?: boolean; extra?: ReactNode }) {
  const t = useT();
  if (collapsed) return <RailRow icon={FolderKanban} label={surfaceLabel(t, 'projects')} collapsed active={surface === 'projects'} onClick={() => nav('projects')} />;
  const sections = visibleRailSections(rail);
  // The phone's further pages stand before the chats: that list can be very long.
  return (
    <>
      {sections.map((id) => id === 'projects'
        ? <ProjectsList key={id} nav={nav} active={surface === 'projects'} sheet={sheet} />
        : <Fragment key={id}>{extra}<RecentsList onOpen={(chatId) => nav('chat', chatId)} sheet={sheet} /></Fragment>)}
      {!sections.includes('recents') && extra}
    </>
  );
}

/** Isolated #Channels section inside the Agents rail: each channel owns its own backing store, memory namespace, persona, and worker lane. */
export function ChannelsList({
  activeChannel,
  runs,
  onOpen,
}: {
  activeChannel: string | null;
  runs: { channel: string; state: string }[];
  onOpen: (name: string) => void;
}) {
  const t = useT();
  const { channels, allowed, error } = useAgentChannels();
  const [adding, setAdding] = useState(false);
  const [nameDraft, setNameDraft] = useState('');
  const [personaDraft, setPersonaDraft] = useState('');
  const [formBusy, setFormBusy] = useState(false);
  const [formError, setFormError] = useState<string | null>(null);
  const [filterOpen, setFilterOpen] = useState(false);
  const [filterQuery, setFilterQuery] = useState('');
  const [confirmDelete, setConfirmDelete] = useState<AgentChannel | null>(null);

  if (!allowed) return null;

  const needle = filterQuery.trim().toLowerCase();
  const visible = needle ? channels.filter((c) => c.name.toLowerCase().includes(needle)) : channels;

  const submitCreate = async () => {
    const clean = nameDraft.trim().toLowerCase();
    if (!isValidChannelName(clean) || formBusy) return;
    setFormBusy(true);
    setFormError(null);
    try {
      const created = await createAgentChannel(clean, personaDraft);
      setNameDraft('');
      setPersonaDraft('');
      setAdding(false);
      onOpen(created.name);
    } catch (e) {
      setFormError(plainError(e, t('shell.make.channelsCreateError')));
    } finally {
      setFormBusy(false);
    }
  };

  const confirmRemove = async (ch: AgentChannel) => {
    setFormBusy(true);
    setFormError(null);
    try {
      await deleteAgentChannel(ch.id);
      if (activeChannel === ch.name) go('agents');
    } catch (e) {
      setFormError(plainError(e, t('shell.make.channelsDeleteError')));
    } finally {
      setFormBusy(false);
    }
  };

  const channelStatus = (name: string): 'needs-input' | 'running' | null => {
    const mine = runs.filter((r) => r.channel === name);
    if (mine.some((r) => r.state === 'needs-input')) return 'needs-input';
    if (mine.some((r) => r.state === 'running' || r.state === 'queued')) return 'running';
    return null;
  };

  return (
    <section aria-label={t('rail.agent.channels')} data-agent-channels-rail="" className="flex flex-col">
      <SectionLabel
        trailing={
          <span className="flex items-center gap-0.5">
            {channels.length > 0 && (
              <button
                type="button"
                className={cn('icon-btn xs', filterOpen && 'bg-selected text-fg')}
                aria-label={t('rail.agent.filterChannels')}
                aria-pressed={filterOpen}
                onClick={() => { setFilterOpen((o) => !o); setFilterQuery(''); }}
              >
                <Search className="i s" strokeWidth={1.6} />
              </button>
            )}
            <button
              type="button"
              data-rail-add-channel=""
              className="icon-btn xs"
              aria-label={t('rail.agent.addChannel')}
              aria-expanded={adding}
              onClick={() => { setAdding((o) => !o); setFormError(null); }}
            >
              <Plus className="i s" strokeWidth={1.6} />
            </button>
          </span>
        }
      >
        {t('rail.agent.channels')}
      </SectionLabel>

      {filterOpen && (
        <label className="mx-1 mb-1 flex h-8 items-center gap-2 rounded-md bg-bg px-2 focus-within:ring-2 focus-within:ring-brand">
          <Search className="size-3.5 shrink-0 text-fg-subtle" strokeWidth={1.75} />
          <input
            value={filterQuery}
            onChange={(e) => setFilterQuery(e.target.value)}
            placeholder={t('rail.agent.filterChannels')}
            aria-label={t('rail.agent.filterChannels')}
            className="min-w-0 flex-1 bg-transparent text-xs text-fg outline-none placeholder:text-fg-subtle"
          />
        </label>
      )}

      {adding && (
        <form
          data-rail-channel-form=""
          onSubmit={(e) => { e.preventDefault(); void submitCreate(); }}
          className="mx-1 mb-2 flex flex-col gap-1.5 rounded-lg bg-field p-2"
        >
          <input
            autoFocus
            maxLength={40}
            data-rail-channel-name=""
            value={nameDraft}
            onChange={(e) => setNameDraft(e.target.value)}
            placeholder={t('rail.agent.channelNamePlaceholder')}
            aria-label={t('rail.agent.channelNamePlaceholder')}
            className="h-7 rounded-sm bg-bg px-2 text-xs text-fg outline-none focus:ring-2 focus:ring-brand placeholder:text-fg-subtle"
          />
          <input
            maxLength={4096}
            data-rail-channel-persona=""
            value={personaDraft}
            onChange={(e) => setPersonaDraft(e.target.value)}
            placeholder={t('rail.agent.channelPersonaPlaceholder')}
            aria-label={t('rail.agent.channelPersonaPlaceholder')}
            className="h-7 rounded-sm bg-bg px-2 text-xs text-fg outline-none focus:ring-2 focus:ring-brand placeholder:text-fg-subtle"
          />
          <div className="flex items-center gap-1.5">
            <button
              type="submit"
              data-rail-channel-submit=""
              disabled={formBusy || !isValidChannelName(nameDraft)}
              className="btn sm ink flex-1"
            >
              {t('rail.agent.channelCreate')}
            </button>
            <button
              type="button"
              onClick={() => { setAdding(false); setFormError(null); }}
              className="btn sm ghost"
            >
              {t('common.cancel')}
            </button>
          </div>
        </form>
      )}

      {formError && <p role="alert" className="px-2 py-1 text-xs text-danger">{formError}</p>}
      {error && <p role="alert" className="px-2 py-1 text-xs text-danger">{error}</p>}

      {visible.length === 0 ? (
        <span className="px-2 py-1 text-xs text-fg-subtle">{t('rail.agent.channelsEmpty')}</span>
      ) : (
        visible.map((ch) => {
          const st = channelStatus(ch.name);
          const isCurrent = activeChannel === ch.name;
          return (
            <div key={ch.id} data-rail-channel-row={ch.name} className={cn(LIST_ROW, 'pr-1')}>
              <a
                href={`#/agents/channels/${encodeURIComponent(ch.name)}`}
                data-rail-channel={ch.name}
                aria-current={isCurrent ? 'page' : undefined}
                onClick={(e) => { e.preventDefault(); onOpen(ch.name); }}
                className="flex h-full min-w-0 flex-1 items-center gap-1.5 text-left"
              >
                <Hash className="size-3.5 shrink-0 text-fg-subtle" strokeWidth={1.75} aria-hidden />
                <span className="ell">{ch.name}</span>
                {st && (
                  <span
                    aria-hidden
                    className={cn('ml-auto size-1.5 shrink-0 rounded-full', st === 'needs-input' ? 'bg-warning' : 'bg-brand')}
                  />
                )}
              </a>
              <DropdownMenu>
                <DropdownMenuTrigger asChild>
                  <button
                    type="button"
                    aria-label={t('rail.moreActions')}
                    data-row-menu=""
                    className="flex size-6 phone:min-h-touch phone:min-w-touch shrink-0 items-center justify-center rounded-sm text-fg-subtle opacity-0 transition-opacity duration-fast group-hover:opacity-100 group-focus-within:opacity-100 hover:bg-hover hover:text-fg focus-visible:opacity-100 data-[state=open]:opacity-100 [@media(hover:none)]:opacity-100 max-md:opacity-100"
                  >
                    <MoreHorizontal className="size-3.5" strokeWidth={1.75} />
                  </button>
                </DropdownMenuTrigger>
                <DropdownMenuContent align="start" side="right">
                  <DropdownMenuItem
                    data-rail-channel-delete={ch.name}
                    onSelect={() => setConfirmDelete(ch)}
                    className="text-danger"
                  >
                    <Trash2 /> {t('rail.agent.deleteChannel')}
                  </DropdownMenuItem>
                </DropdownMenuContent>
              </DropdownMenu>
            </div>
          );
        })
      )}

      <AlertDialog open={confirmDelete !== null} onOpenChange={(o) => { if (!o) setConfirmDelete(null); }}>
        <AlertDialogContent>
          <AlertDialogHeader>
            <AlertDialogTitle>{t('rail.agent.deleteChannelTitle', { name: confirmDelete?.name ?? '' })}</AlertDialogTitle>
            <AlertDialogDescription>{t('rail.agent.deleteChannelBody')}</AlertDialogDescription>
          </AlertDialogHeader>
          <AlertDialogFooter>
            <AlertDialogCancel>{t('common.cancel')}</AlertDialogCancel>
            <AlertDialogAction onClick={() => { const target = confirmDelete; setConfirmDelete(null); if (target) void confirmRemove(target); }}>
              {t('common.delete')}
            </AlertDialogAction>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>
    </section>
  );
}

/** Novie's Place, and her computer, in the Agents menu: drawn only while there is one (AppShell). */
export interface RailPlace { name: string; open: boolean; go: () => void }

/** The global Stop: in the menu, outside the Agents page's own layout, so it is always one step away in Agents. On a phone it is the menu's foot, in view without scrolling. */
export function AgentStopSection({ collapsed }: { collapsed: boolean }) {
  const t = useT();
  const stop = useAgentStop();
  return stop.shown && (
    <section aria-label={t('rail.agent.controls')} data-agent-stop={stop.paused ? 'paused' : 'running'} className="flex flex-col gap-0.5 border-t border-border pt-3">
      {stop.paused
        ? <RailRow icon={Play} label={stop.names.resume} collapsed={collapsed} disabled={stop.busy} onClick={stop.resume}
            trailing={<span className="text-xs text-warning">{t('rail.agent.pausedBadge')}</span>} />
        : <RailRow icon={OctagonX} label={stop.names.stop} collapsed={collapsed} danger disabled={stop.busy} onClick={stop.askStop} />}
      {!collapsed && <p role="status" className={cn('px-2 text-xs', stop.note?.tone === 'error' ? 'text-danger' : 'text-fg-subtle')}>{stop.note?.text ?? ''}</p>}
      {stop.dialog}
    </section>
  );
}

/** Agents' list: Everything (RailPrimary above), then Tasks, Novie's Place, her computer, #Channels, Sessions, and on a computer Stop all agents. */
function AgentsList({ surface, collapsed, agentNav, nav, onNavigate, sheet, place, computer, extra }: { surface: Surface | null; collapsed: boolean; agentNav: AgentNav; nav: Nav; onNavigate?: () => void; sheet?: boolean; place?: RailPlace; computer?: RailPlace; extra?: ReactNode }) {
  const t = useT();
  const parts = useHashParts();
  const onAgents = surface === 'agents';
  const openRun = onAgents && parts[0] === 'tasks' && parts[1] ? parts[1] : null;
  const activeChannel = onAgents && parts[0] === 'channels' && parts[1] ? parts[1].toLowerCase() : null;
  const agentsAvailable = useAgentsAvailable();
  const recent = useRecentRuns();
  // Code's own are said on Code: nothing is counted twice.
  const needsYou = counted(useWaiting().agents).length;
  const [showAllSessions, setShowAllSessions] = useState(false);

  const visibleSessions = recent ? (showAllSessions ? recent : recent.slice(0, RECENT_RUNS)) : [];
  const hasMoreSessions = Boolean(recent && recent.length > RECENT_RUNS);

  return (
    <>
      <RailRow icon={ListChecks} label={t('rail.agent.tasks')} collapsed={collapsed} active={onAgents && parts[0] === 'tasks' && !openRun}
        onClick={() => nav('agents', 'tasks')}
        trailing={needsYou > 0 ? <span aria-label={t('rail.waiting', { count: needsYou })} className="badge">{needsYou}</span> : null} />
      {place && <RailRow icon={Waves} label={place.name} collapsed={collapsed} active={place.open} onClick={place.go} />}
      {extra}
      {computer && <RailRow icon={Monitor} label={computer.name} collapsed={collapsed} active={computer.open} onClick={computer.go} />}
      {!collapsed && agentsAvailable && (
        <ChannelsList
          activeChannel={activeChannel}
          runs={recent ?? []}
          onOpen={(name) => { goPath('agents', 'channels', name); onNavigate?.(); }}
        />
      )}
      {!collapsed && agentNav.recent !== 'hide' && visibleSessions.length > 0 && (
        <section aria-label={t('rail.agent.sessions')} data-agent-recent="" data-agent-sessions="" className="flex flex-col">
          <div className="side-label"><span>{t('rail.agent.sessions')}</span></div>
          {visibleSessions.map((r) => (
            <button key={r.id} type="button" data-recent-run={r.id} aria-current={openRun === r.id ? 'page' : undefined}
              onClick={() => { goPath('agents', 'tasks', r.id); onNavigate?.(); }}
              className="recent">
              <span className="ell">{r.title}</span>
              {r.createdAt ? <span className="end">{shortAge(r.createdAt)}</span> : null}
            </button>
          ))}
          {hasMoreSessions && (
            <button
              type="button"
              data-sessions-show-all=""
              onClick={() => setShowAllSessions((v) => !v)}
              className={cn(LIST_ROW, 'text-xs text-fg-subtle')}
            >
              <span className="ell">{showAllSessions ? t('rail.agent.showLessSessions') : t('rail.agent.showAllSessions')}</span>
            </button>
          )}
        </section>
      )}
      {!sheet && <AgentStopSection collapsed={collapsed} />}
    </>
  );
}

/** Novie's menu: her computer and her place; then one way to what the old page still holds until it has a new home. */
function HerList({ surface, nav, place, computer, extra }: { surface: Surface | null; nav: Nav; place?: RailPlace; computer?: RailPlace; extra?: ReactNode }) {
  const t = useT();
  const parts = useHashParts();
  const onHers = surface === 'agents';
  const old = useAgentsAvailable();
  const waiting = counted(useWaiting().agents).length;
  const { keys, showKeys } = useHer();
  return (
    <>
      <NovieThingsRailRows onNavigate={() => nav('agents')} />
      {computer && <RailRow icon={Monitor} label={computer.name} collapsed={false} active={computer.open} onClick={computer.go} />}
      {place && <RailRow icon={Waves} label={place.name} collapsed={false} active={place.open} onClick={place.go} />}
      {keys && showKeys && (
        <RailRow icon={KeyRound} label={t('rail.hers.keys')} collapsed={false} onClick={() => { nav('agents'); showKeys(); }}
          trailing={<span className="ms-auto flex-none text-xs text-fg-muted">{keys.news ? t('rail.hers.newKey') : keys.count}</span>} />
      )}
      {extra}
      {old && (
        <RailRow icon={ListChecks} label={t('rail.hers.earlier')} collapsed={false} active={onHers && !!parts[0]} onClick={() => nav('agents', 'tasks')}
          trailing={waiting > 0 ? <span aria-label={t('rail.waiting', { count: waiting })} className="badge">{waiting}</span> : null} />
      )}
    </>
  );
}

/** Diary's list: its sections. Where it is kept, its backup and the apps with access are settings (Settings > Integrations and Devices). */
function DiaryList({ collapsed, nav }: { collapsed: boolean; nav: Nav }) {
  const t = useT();
  const sub = useSubroute();
  const hidden = useSharingHidden();
  const sharing = hidden === false || hidden === null;
  const sections: { id: string; icon: LucideIcon; label: string }[] = [
    { id: 'files', icon: FileText, label: t('diary.tab.files') },
    ...(sharing ? [{ id: 'sharing', icon: Share2, label: t('diary.tab.sharing') }] : []),
    { id: 'extras', icon: Paperclip, label: t('diary.tab.extras') },
  ];
  return (
    <>
      <RailRow icon={BookOpen} label={t('diary.tab.journal')} collapsed={collapsed} active={!sections.some((x) => x.id === sub)} onClick={() => nav('diary')} />
      {sections.map((x) => <RailRow key={x.id} icon={x.icon} label={x.label} collapsed={collapsed} active={sub === x.id} onClick={() => nav('diary', x.id)} />)}
    </>
  );
}

/**
 * The slot under Search that follows the mode: New chat, Everything, Code's New task, or nothing in Diary (its list is its sections).
 * Agents' New task opens the composer; the Tasks row under it is the task list page (#/agents/tasks), a different page.
 */
export function RailPrimary({ mode, collapsed, onNavigate }: { mode: RailMode; collapsed: boolean; onNavigate?: () => void }) {
  const t = useT();
  const admin = useSession().user.role === 'admin';
  const parts = useHashParts();
  const surface = useSurface();
  const novie = useNovieHome().on;
  const { working } = useHer();
  if (mode === 'diary') return null;
  // Only an administrator starts a task.
  if (mode === 'code') return admin && <RailRow icon={SquarePen} label={t('projects.code.newTask')} collapsed={collapsed} primary active={surface === 'code' && (!parts[0] || parts[0] === 'new')} onClick={() => { goPath('code', 'new'); onNavigate?.(); }} />;
  const agents = mode === 'agents';
  if (agents && novie) return <RailRow icon={MessageCircle} label={t('rail.hers.talk')} collapsed={collapsed} active={surface === 'agents' && !parts[0]} onClick={() => { go('agents'); onNavigate?.(); }} trailing={working ? <span className="ms-auto flex-none text-xs text-fg-muted">{t('rail.hers.working')}</span> : null} />;
  const onEverything = agents && surface === 'agents' && parts[0] !== 'tasks' && parts[0] !== 'channels';
  return (
    <RailRow
      icon={agents ? Layers : SquarePen}
      label={t(agents ? 'rail.agent.everything' : 'rail.newChat')}
      collapsed={collapsed}
      primary
      active={onEverything}
      onClick={() => { go(agents ? 'agents' : 'chat'); if (agents) focusComposer(); onNavigate?.(); }}
    />
  );
}

/** The mode's own list: the only part of the rail that differs between Chat, Agents, Code and Diary. */
export function RailList({ mode, surface, collapsed, rail, agentNav, onNavigate, sheet, place, computer, extra }: {
  mode: RailMode; surface: Surface | null; collapsed: boolean; rail: RailEntry[]; agentNav: AgentNav; onNavigate?: () => void; place?: RailPlace; computer?: RailPlace;
  /** Drawn in the phone's menu, which has its own place for Stop all agents. */
  sheet?: boolean;
  /** The phone's further pages (Assistants, Make, Novie's Place), as rows of this list. */
  extra?: ReactNode;
}) {
  const nav: Nav = (s, sub) => { go(s, sub); onNavigate?.(); };
  const novie = useNovieHome().on;
  return (
    <div data-rail-list={mode} className="flex flex-col gap-3 pb-3">
      {mode === 'agents' && novie ? <HerList surface={surface} nav={nav} place={place} computer={computer} extra={extra} />
        : mode === 'agents' ? <AgentsList surface={surface} collapsed={collapsed} agentNav={agentNav} nav={nav} onNavigate={onNavigate} sheet={sheet} place={place} computer={computer} extra={extra} />
        : mode === 'code' ? <CodeList surface={surface} onNavigate={onNavigate} />
        : mode === 'diary' ? <DiaryList collapsed={collapsed} nav={nav} />
        : <ChatList surface={surface} collapsed={collapsed} rail={rail} nav={nav} sheet={sheet} extra={extra} />}
    </div>
  );
}

/**
 * The one profile button of the computer's sidebar: avatar and name. Its menu holds Settings and Sign out. The engine's light is not drawn here: beside a
 * person it reads as "online", and the light on Settings in the slim menu has it. A phone has the account in its Settings tab.
 */
export function ProfileButton({ onSettings }: { onSettings: () => void }) {
  const { user, signOut } = useSession();
  const t = useT();
  const name = user.displayName || user.username;
  return (
    <DropdownMenu>
      <DropdownMenuTrigger asChild>
        <button type="button" data-profile-button="" aria-label={t('rail.account', { name })} className="profile">
          <span aria-hidden className="avatar">{name.slice(0, 1).toUpperCase()}</span>
          <span className="who ell">{name}</span>
          <ChevronDown className="i s" strokeWidth={1.6} aria-hidden />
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

/** The search field, the rail's first row: it is the ⌘K palette's door, the same in every mode. */
export function RailSearch({ onOpen }: { onOpen?: () => void } = {}) {
  const t = useT();
  return (
    <button type="button" data-rail-search="" className="rail-search" aria-label={t('rail.searchChats')} title={t('rail.searchChatsShortcut', { keys: '⌘K' })} onClick={() => { onOpen?.(); openPalette(); }}>
      <Search className="i s" strokeWidth={1.6} aria-hidden />
      <span className="ell">{t('rail.search')}</span>
      <kbd aria-hidden>⌘K</kbd>
    </button>
  );
}

/**
 * The second menu, one skeleton for every entry: a first row (Chat: Search; elsewhere the entry's name) with the button that puts it away, the primary action, the
 * list, then the account. Only the list changes with the entry, and a page that belongs to none (Settings, Engine) keeps the one you were in.
 */
export function Rail({
  surface, mode, rail, onClose, onSettings, agentNav, place, computer,
}: { surface: Surface | null; mode: RailMode; rail: RailEntry[]; onClose: () => void; onSettings: () => void; agentNav: AgentNav; place?: RailPlace; computer?: RailPlace }) {
  const t = useT();
  const agentLabel = useAgentLabel();
  // Her name stands once, above the talk.
  const hers = useNovieHome().on && mode === 'agents';
  return (
    <nav aria-label={t('shell.nav.main')} data-rail-mode={mode} className="side print:hidden">
      <div className="side-head">
        {mode === 'chat' ? <RailSearch /> : <h2 className={cn('side-title', hers && 'sr-only')}>{mode === 'diary' || mode === 'code' ? surfaceLabel(t, mode) : t(agentLabel)}</h2>}
        {hers && <span className="sp" />}
        <button type="button" className="icon-btn" aria-label={t('rail.collapse')} onClick={onClose}><PanelLeftClose className="i" strokeWidth={1.6} /></button>
      </div>
      <div className="side-top">
        <RailPrimary mode={mode} collapsed={false} />
      </div>
      <div className="side-scroll">
        <RailList mode={mode} surface={surface} collapsed={false} rail={rail} agentNav={agentNav} place={place} computer={computer} />
      </div>
      {hers && <div className="side-stop"><AgentStopSection collapsed={false} /></div>}
      <div className="side-foot">
        <ProfileButton onSettings={onSettings} />
      </div>
    </nav>
  );
}
