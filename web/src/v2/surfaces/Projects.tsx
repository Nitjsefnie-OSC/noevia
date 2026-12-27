import { useEffect, useMemo, useRef, useState } from 'react';
import { PROJECT_NAME_MAX_LENGTH } from '../../shared/project-limits';
import { plainError } from '../lib/errors';
import { Archive, ArchiveRestore, ArrowLeft, BarChart3, BookOpen, Briefcase, Code2, Coffee, FlaskConical, Folder, Globe, GraduationCap, Heart, Home, Lightbulb, MoreHorizontal, Music, Pencil, Pin, PinOff, Plane, Plus, Search, Server, Sparkles, Sprout, Star, Terminal, UtensilsCrossed, type LucideIcon, Trash2 } from 'lucide-react';
import { cn } from '../lib/utils';
import { Button } from '../components/ui/button';
import { Badge } from '../components/ui/badge';
import { Card, CardHeader, CardTitle } from '../components/ui/card';
import { Input } from '../components/ui/input';
import { Textarea } from '../components/ui/textarea';
import { Tabs, TabsList, TabsTrigger } from '../components/ui/tabs';
import { DropdownMenu, DropdownMenuContent, DropdownMenuItem, DropdownMenuTrigger } from '../components/ui/dropdown-menu';
import { Column, SurfaceLayout } from '../shell/SurfaceLayout';
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from '../components/ui/dialog';
import {
  AlertDialog, AlertDialogAction, AlertDialogCancel, AlertDialogContent, AlertDialogDescription, AlertDialogFooter, AlertDialogHeader, AlertDialogTitle,
} from '../components/ui/alert-dialog';
import { go, useSubroute } from '../shell/routes';
import { Composer } from '../components/Composer';
import { uid } from '../data/use-chat';
import { queueProjectChat } from '../data/new-chat';
import { shortAge, useWorkspace } from '../data/workspace';
import { useSourceSync } from '../data/use-source-sync';
import { createProject, deleteProject, saveProjectConfig } from '../../shared/api';
import { focusAfterRemoval } from '../lib/focus-return';
import type { Project } from '../../shared/types';
import { ArchiveDialog, InstructionsCard, MemoryCard, useSetArchived } from './ProjectCards';
import { FilesCard } from './ProjectFiles';
import { SkillsCard } from './ProjectSkills';
import { ProjectTabsHost } from './ProjectTabs';
import { ProjectCodeLine } from './ProjectCodeLine';
import { pinPatch, splitProjects, type ProjectSort } from '../lib/projects-model';
import '../i18n/common';
import '../i18n/shell';
import '../i18n/projects';
import { useT } from '../i18n';

const PROJECT_ICON_OPTIONS: readonly string[] = [
  'folder', 'book', 'study', 'pencil', 'code', 'terminal', 'music', 'heart', 'plant',
  'work', 'chart', 'globe', 'plane', 'flask', 'coffee', 'home', 'star', 'spark',
];

const PROJECT_ICON: Record<string, LucideIcon> = {
  folder: Folder,
  book: BookOpen,
  study: GraduationCap,
  pencil: Pencil,
  code: Code2,
  terminal: Terminal,
  music: Music,
  heart: Heart,
  plant: Sprout,
  work: Briefcase,
  chart: BarChart3,
  globe: Globe,
  plane: Plane,
  flask: FlaskConical,
  coffee: Coffee,
  home: Home,
  star: Star,
  spark: Lightbulb,
  server: Server,
  sparkles: Sparkles,
  utensils: UtensilsCrossed,
};

function EditProjectDialog({ project, onClose }: { project: Project | null; onClose: () => void }) {
  const t = useT();
  const { refresh } = useWorkspace();
  const [name, setName] = useState('');
  const [goal, setGoal] = useState('');
  const [icon, setIcon] = useState('');
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  useEffect(() => {
    if (!project) return;
    setName(project.name);
    setGoal(project.goal || '');
    setIcon(project.icon ?? '');
    setError(null);
  }, [project]);
  const submit = async () => {
    if (!project || !name.trim() || busy) return;
    const nextName = name.trim();
    const nextGoal = goal.trim();
    const patch: Partial<Pick<Project, 'name' | 'goal' | 'icon'>> = {};
    if (nextName !== project.name) patch.name = nextName;
    if (nextGoal !== (project.goal || '')) patch.goal = nextGoal;
    if (icon && icon !== (project.icon ?? '')) patch.icon = icon;
    if (Object.keys(patch).length === 0) { onClose(); return; }
    setBusy(true); setError(null);
    try {
      await saveProjectConfig(project.id, patch);
      await refresh();
      onClose();
    } catch (e) {
      setError(plainError(e, t('projects.edit.failed')));
    } finally { setBusy(false); }
  };
  return (
    <Dialog open={!!project} onOpenChange={(o) => { if (!o) onClose(); }}>
      <DialogContent>
        <DialogHeader><DialogTitle>{t('projects.edit.title')}</DialogTitle><DialogDescription>{t('projects.edit.desc')}</DialogDescription></DialogHeader>
        <form className="flex flex-col gap-3" onSubmit={(e) => { e.preventDefault(); void submit(); }}>
          <label className="flex flex-col gap-1 text-sm">{t('projects.new.name')}<Input value={name} onChange={(e) => setName(e.target.value)} autoFocus maxLength={PROJECT_NAME_MAX_LENGTH} aria-label={t('projects.new.nameAria')} /></label>
          <label className="flex flex-col gap-1 text-sm"><span>{t('projects.new.goal')} <span className="text-xs text-fg-subtle">{t('projects.new.optional')}</span></span><Textarea value={goal} onChange={(e) => setGoal(e.target.value)} rows={3} maxLength={2000} aria-label={t('projects.new.goalAria')} className="min-h-20 rounded-md px-3 py-2 text-sm focus-visible:ring-2 focus-visible:ring-brand bg-field" /></label>
          <fieldset className="flex flex-col gap-1.5">
            <legend className="text-sm">{t('projects.edit.icon')}</legend>
            <div className="grid grid-cols-6 gap-1.5">
              {PROJECT_ICON_OPTIONS.map((id) => {
                const Ic = PROJECT_ICON[id] ?? Folder;
                const active = icon === id;
                return (
                  <button
                    key={id}
                    type="button"
                    data-project-icon-opt={id}
                    aria-label={id}
                    aria-pressed={active}
                    onClick={() => setIcon(id)}
                    className={cn('flex min-h-9 phone:min-h-touch items-center justify-center rounded-md transition-colors duration-instant', active ? 'bg-selected text-brand ring-2 ring-brand' : 'bg-field text-fg-muted hover:bg-hover hover:text-fg')}
                  >
                    <Ic className="size-4" strokeWidth={1.75} />
                  </button>
                );
              })}
            </div>
          </fieldset>
          {error && <p role="alert" className="text-sm text-danger">{error}</p>}
          <DialogFooter>
            <Button type="button" variant="ghost" onClick={onClose}>{t('common.cancel')}</Button>
            <Button type="submit" variant="brand" disabled={!name.trim() || busy}>{busy ? t('projects.edit.saving') : t('projects.edit.save')}</Button>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  );
}

function NewProjectDialog({ open, onOpenChange, onCreated }: { open: boolean; onOpenChange: (o: boolean) => void; onCreated: (p: Project) => void }) {
  const t = useT();
  const { refresh } = useWorkspace();
  const [name, setName] = useState('');
  const [goal, setGoal] = useState('');
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const submit = async () => {
    if (!name.trim() || busy) return;
    setBusy(true); setError(null);
    try {
      const p = await createProject({ name: name.trim(), goal: goal.trim() || undefined });
      await refresh();
      setName(''); setGoal('');
      onOpenChange(false);
      onCreated(p);
    } catch (e) {
      setError(plainError(e, t('projects.new.failed')));
    } finally { setBusy(false); }
  };
  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent>
        <DialogHeader><DialogTitle>{t('projects.new.title')}</DialogTitle><DialogDescription>{t('projects.new.desc')}</DialogDescription></DialogHeader>
        <form className="flex flex-col gap-3" onSubmit={(e) => { e.preventDefault(); void submit(); }}>
          <label className="flex flex-col gap-1 text-sm">{t('projects.new.name')}<Input value={name} onChange={(e) => setName(e.target.value)} autoFocus maxLength={PROJECT_NAME_MAX_LENGTH} aria-label={t('projects.new.nameAria')} /></label>
          <label className="flex flex-col gap-1 text-sm"><span>{t('projects.new.goal')} <span className="text-xs text-fg-subtle">{t('projects.new.optional')}</span></span><Textarea value={goal} onChange={(e) => setGoal(e.target.value)} rows={3} aria-label={t('projects.new.goalAria')} className="min-h-20 rounded-md px-3 py-2 text-sm focus-visible:ring-2 focus-visible:ring-brand bg-field" /></label>
          {error && <p role="alert" className="text-sm text-danger">{error}</p>}
          <DialogFooter>
            <Button type="button" variant="ghost" onClick={() => onOpenChange(false)}>{t('common.cancel')}</Button>
            <Button type="submit" variant="brand" disabled={!name.trim() || busy}>{busy ? t('projects.new.creating') : t('projects.new.create')}</Button>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  );
}

/** The one confirm before a project goes, from the library and from the project's own actions. */
function DeleteProjectDialog({ project, onClose, onDelete }: { project: Project | null; onClose: () => void; onDelete: (p: Project) => void }) {
  const t = useT();
  return (
    <AlertDialog open={!!project} onOpenChange={(o) => { if (!o) onClose(); }}>
      <AlertDialogContent>
        <AlertDialogHeader>
          <AlertDialogTitle>{t('projects.lib.deleteTitle', { name: project?.name ?? '' })}</AlertDialogTitle>
          <AlertDialogDescription>{t('projects.lib.deleteBody')}</AlertDialogDescription>
        </AlertDialogHeader>
        <AlertDialogFooter>
          <AlertDialogCancel>{t('common.cancel')}</AlertDialogCancel>
          <AlertDialogAction onClick={() => { if (project) onDelete(project); }}>{t('projects.lib.deleteAction')}</AlertDialogAction>
        </AlertDialogFooter>
      </AlertDialogContent>
    </AlertDialog>
  );
}

const newProjectButton = () => document.querySelector<HTMLElement>('[data-projects-new]');

export function Library({ onOpen, onNew }: { onOpen: (p: Project) => void; onNew: () => void }) {
  const t = useT();
  const { projects, loaded, error, again, refresh } = useWorkspace();
  const [query, setQuery] = useState('');
  const [doomed, setDoomed] = useState<Project | null>(null);
  const [failure, setFailure] = useState<string | null>(null);
  const [tab, setTab] = useState<'yours' | 'archived'>('yours');
  const [sort, setSort] = useState<ProjectSort>('recent');
  const [archiving, setArchiving] = useState<Project | null>(null);
  const [editing, setEditing] = useState<Project | null>(null);
  const [pinningId, setPinningId] = useState<string | null>(null);
  const archive = useSetArchived();
  const lists = useMemo(() => splitProjects(projects, query, sort), [projects, query, sort]);
  const live = useMemo(() => splitProjects(projects).active, [projects]);
  const archivedCount = useMemo(() => projects.filter((p) => p.archived).length, [projects]);
  const filtered = tab === 'archived' ? lists.archived : lists.active;
  // A card that leaves the list takes the focus with it: it goes to the card that moves into its place, or to New project.
  const grid = useRef<HTMLDivElement>(null);
  const cards = () => [...(grid.current?.querySelectorAll<HTMLElement>('[data-project-card]') ?? [])];
  const leaving = (p: Project) => {
    const at = cards().findIndex((c) => c.dataset.projectCard === p.id);
    const card = cards()[at] ?? null;
    return () => focusAfterRemoval(card, () => { const left = cards(); return left[Math.min(at, left.length - 1)]?.querySelector('button') ?? newProjectButton(); });
  };
  const flip = async (p: Project, archived: boolean) => { const gone = leaving(p); setArchiving(null); setFailure(null); if (await archive.set(p, archived)) gone(); };
  const togglePin = async (p: Project) => {
    if (pinningId === p.id) return;
    setPinningId(p.id);
    setFailure(null);
    try { await saveProjectConfig(p.id, pinPatch(!p.pinned)); await refresh(); }
    catch (e) { setFailure(plainError(e, t('projects.lib.pinFailed'))); }
    finally { setPinningId((cur) => (cur === p.id ? null : cur)); }
  };
  const remove = async () => {
    if (!doomed) return;
    const gone = leaving(doomed);
    try { await deleteProject(doomed.id); setDoomed(null); setFailure(null); await refresh(); gone(); } catch (e) { setFailure(plainError(e, t('projects.lib.deleteFailed'))); setDoomed(null); }
  };
  return (
    <Column width="page" className="flex flex-col gap-6 py-10">
      <div className="row"><h1 className="display h1">{t('shell.nav.projects')}</h1><span className="sp" /><button type="button" data-projects-new="" className="btn ink" onClick={onNew}><Plus className="i s" strokeWidth={1.6} />{t('projects.new.title')}</button></div>
      {/* Tabs, search, sort and New share one row; no control sits inside the title (#413). */}
      <Tabs value={tab} onValueChange={(v) => setTab(v as 'yours' | 'archived')} className="gap-0">
        <TabsList>
          <TabsTrigger value="yours">{t('projects.lib.yours')}</TabsTrigger>
          <TabsTrigger value="archived">{archivedCount ? t('projects.lib.archivedCount', { count: archivedCount }) : t('projects.lib.archived')}</TabsTrigger>
        </TabsList>
      </Tabs>
      <div className="flex flex-wrap items-center gap-2">
        <label className="flex h-control min-w-44 flex-1 items-center gap-2 rounded-md px-3 focus-within:ring-2 focus-within:ring-brand bg-field">
          <Search className="size-4 shrink-0 text-fg-subtle" />
          <Input value={query} onChange={(e) => setQuery(e.target.value)} placeholder={t('projects.lib.search')} className="h-auto bg-transparent px-0 focus-visible:ring-0" aria-label={t('projects.lib.search')} />
        </label>
        <select
          data-projects-sort=""
          aria-label={t('projects.lib.sortAria')}
          value={sort}
          onChange={(e) => setSort(e.target.value as ProjectSort)}
          className="h-control phone:min-h-touch rounded-md bg-field px-3 text-sm text-fg focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-brand"
        >
          <option value="recent">{t('projects.lib.sortRecent')}</option>
          <option value="name">{t('projects.lib.sortName')}</option>
          <option value="chats">{t('projects.lib.sortChats')}</option>
        </select>
      </div>
      {(error || failure || archive.error) && <p role="alert" className="text-sm text-danger">{failure || archive.error || error}</p>}
      {error && again && !failure && !archive.error && <Button size="sm" variant="secondary" className="self-start" onClick={again}>{t('common.tryAgain')}</Button>}
      <div ref={grid} className="pgrid">
        {filtered.map((p) => {
          const Icon = PROJECT_ICON[p.icon ?? ''] ?? Folder;
          const last = Math.max(0, ...(p.chats || []).map((c) => c.updatedAt || 0));
          return (
            <div key={p.id} data-project-card={p.id} className="pcard cursor-pointer" onClick={() => onOpen(p)}>
              <div className="t">
                <span className="flex min-w-0 flex-1 items-center gap-2">
                  <Icon className="i s shrink-0" strokeWidth={1.6} />
                  <span data-slot="card-title" className="truncate">{p.name}</span>
                  {p.pinned && <Pin data-project-pinned="" aria-label={t('projects.lib.pinned')} className="size-3.5 shrink-0 text-fg-subtle" strokeWidth={1.75} />}
                </span>
                <DropdownMenu>
                  <DropdownMenuTrigger asChild onClick={(e) => e.stopPropagation()}>
                    <Button variant="ghost" size="icon-sm" aria-label={t('projects.lib.actionsFor', { name: p.name })}><MoreHorizontal /></Button>
                  </DropdownMenuTrigger>
                  <DropdownMenuContent align="end" onClick={(e) => e.stopPropagation()}>
                    <DropdownMenuItem onSelect={() => onOpen(p)}>{t('projects.lib.open')}</DropdownMenuItem>
                    <DropdownMenuItem disabled={pinningId === p.id} onSelect={() => void togglePin(p)}>{p.pinned ? <PinOff /> : <Pin />} {p.pinned ? t('projects.lib.unpin') : t('projects.lib.pin')}</DropdownMenuItem>
                    <DropdownMenuItem onSelect={() => setEditing(p)}><Pencil /> {t('projects.lib.editDetails')}</DropdownMenuItem>
                    {p.archived
                      ? <DropdownMenuItem onSelect={() => void flip(p, false)}><ArchiveRestore /> {t('projects.lib.restoreProject')}</DropdownMenuItem>
                      : <DropdownMenuItem onSelect={() => setArchiving(p)}><Archive /> {t('projects.lib.archiveProject')}</DropdownMenuItem>}
                    <DropdownMenuItem onSelect={() => setDoomed(p)}><Trash2 /> {t('projects.lib.deleteProject')}</DropdownMenuItem>
                  </DropdownMenuContent>
                </DropdownMenu>
              </div>
              <span className="d line-clamp-2 break-words">{p.goal || t('projects.lib.noDescription')}</span>
              {p.archived && (
                <div className="flex items-center justify-between gap-2">
                  <Badge variant="outline">{t('projects.lib.archived')}</Badge>
                  <Button size="sm" variant="secondary" disabled={archive.busy} onClick={(e) => { e.stopPropagation(); void flip(p, false); }}>{t('projects.lib.restore')}</Button>
                </div>
              )}
              <span className="m">
                <span>{t.plural('projects.lib.chats', (p.chats || []).length)} · {t.plural('projects.lib.files', (p.files || []).length)}</span>
                <span>{last ? shortAge(last) : ''}</span>
              </span>
            </div>
          );
        })}
        {loaded && !error && tab === 'yours' && live.length === 0 && archivedCount === 0 && !query && <p className="col-span-full py-6 text-center text-sm text-fg-subtle">{t('projects.lib.emptyNone')}</p>}
        {loaded && !error && tab === 'yours' && live.length === 0 && archivedCount > 0 && !query && <p className="col-span-full py-6 text-center text-sm text-fg-subtle">{t('projects.lib.emptyAllArchived')}</p>}
        {loaded && !error && tab === 'archived' && archivedCount === 0 && <p className="col-span-full py-6 text-center text-sm text-fg-subtle">{t('projects.lib.emptyArchive')}</p>}
        {filtered.length === 0 && query && !error && (
          <p className="col-span-full py-6 text-center text-sm text-fg-subtle wrap-anywhere">{t('projects.lib.noMatch', { query })}</p>
        )}
      </div>
      <EditProjectDialog project={editing} onClose={() => setEditing(null)} />
      <ArchiveDialog project={archiving} onClose={() => setArchiving(null)} onArchive={(p) => void flip(p, true)} />
      <DeleteProjectDialog project={doomed} onClose={() => setDoomed(null)} onDelete={() => void remove()} />
    </Column>
  );
}

function CardStack({ project }: { project: Project }) {
  const [skillFiles, setSkillFiles] = useState<string[]>([]);
  return (
    <div className="flex flex-col gap-3">
      <InstructionsCard project={project} />
      <MemoryCard project={project} />
      <SkillsCard project={project} onFiles={setSkillFiles} />
      <FilesCard project={project} skillFiles={skillFiles} />
    </div>
  );
}

export function ProjectHome({ project }: { project: Project }) {
  const t = useT();
  const { refresh } = useWorkspace();
  // B3: linked storage folders are read again on their own while this project is open (see data/use-source-sync.ts).
  const sync = useSourceSync(project, refresh);
  // The chat this page's composer starts: its id is known before the first message so its Web chip choice carries into it (noevia-rs#924).
  // Each send, and each other project, gets a new one.
  const [next, setNext] = useState(() => ({ projectId: project.id, chatId: uid() }));
  const nextChatId = next.projectId === project.id ? next.chatId : null;
  if (nextChatId === null) setNext({ projectId: project.id, chatId: uid() });
  const allChats = [...(project.chats || [])].sort((a, b) => (b.updatedAt || 0) - (a.updatedAt || 0));
  const [showAllChats, setShowAllChats] = useState(false);
  useEffect(() => { setShowAllChats(false); }, [project.id]);
  const chats = showAllChats ? allChats : allChats.slice(0, 8);
  const archive = useSetArchived();
  const [confirming, setConfirming] = useState<Project | null>(null);
  const [editing, setEditing] = useState<Project | null>(null);
  const [pinError, setPinError] = useState<string | null>(null);
  const [pinning, setPinning] = useState(false);
  const [doomed, setDoomed] = useState<Project | null>(null);
  // Away from this page, to the list: the focus starts at New project there, not at the top of the app.
  const toLibrary = () => { const page = document.querySelector('main [data-column="page"]'); go('projects'); focusAfterRemoval(page, newProjectButton); };
  const remove = async (p: Project) => {
    setDoomed(null);
    setPinError(null);
    try { await deleteProject(p.id); toLibrary(); await refresh(); }
    catch (e) { setPinError(plainError(e, t('projects.lib.deleteFailed'))); }
  };
  const togglePin = async () => {
    if (pinning) return;
    setPinning(true);
    setPinError(null);
    try { await saveProjectConfig(project.id, pinPatch(!project.pinned)); await refresh(); }
    catch (e) { setPinError(plainError(e, t('projects.lib.pinFailed'))); }
    finally { setPinning(false); }
  };
  const overview = (
    <Column width="page" className="grid grid-cols-1 gap-8 py-10 lg:grid-cols-3">
      <div className="flex min-w-0 flex-col gap-6 lg:col-span-2">
        <div className="flex items-start justify-between gap-2">
          <div className="min-w-0">
            <h1 className="break-words font-display text-display">{project.name}</h1>
            <p className="break-words text-sm text-fg-muted">{project.goal || t('projects.lib.noDescription')}</p>
            <ProjectCodeLine projectId={project.id} />
          </div>
          {!project.archived && (
            <DropdownMenu>
              <DropdownMenuTrigger asChild><Button variant="ghost" size="icon-sm" aria-label={t('projects.home.actions')}><MoreHorizontal /></Button></DropdownMenuTrigger>
              <DropdownMenuContent align="end">
                <DropdownMenuItem disabled={pinning} onSelect={() => void togglePin()}>{project.pinned ? <PinOff /> : <Pin />} {project.pinned ? t('projects.lib.unpin') : t('projects.lib.pin')}</DropdownMenuItem>
                <DropdownMenuItem onSelect={() => setEditing(project)}><Pencil /> {t('projects.lib.editDetails')}</DropdownMenuItem>
                <DropdownMenuItem onSelect={() => setConfirming(project)}><Archive /> {t('projects.lib.archiveProject')}</DropdownMenuItem>
                <DropdownMenuItem onSelect={() => setDoomed(project)}><Trash2 /> {t('projects.lib.deleteProject')}</DropdownMenuItem>
              </DropdownMenuContent>
            </DropdownMenu>
          )}
        </div>
        {pinError && <p role="alert" className="text-sm text-danger">{pinError}</p>}
        {project.archived && (
          <Card>
            <CardHeader><CardTitle>{t('projects.home.archivedTitle')}</CardTitle><Button size="sm" variant="brand" disabled={archive.busy} onClick={() => void archive.set(project, false)}>{t('projects.lib.restoreProject')}</Button></CardHeader>
            <p className="text-sm text-fg-muted">{t('projects.home.archivedBody')}</p>
          </Card>
        )}
        {archive.error && <p role="alert" className="text-sm text-danger">{archive.error}</p>}
        {sync.note && (
          <div role="status" aria-label={t('projects.sync.title')} data-testid="source-sync-note" className="flex flex-col gap-1 rounded-md px-3 py-2 text-sm text-fg-muted bg-field">
            <span className="flex items-start gap-2">
              <span className="min-w-0 flex-1">{sync.note.kind === 'skipped' ? t.plural('projects.sync.skipped', sync.note.count ?? 1) : sync.note.text}</span>
              <Button size="sm" variant="ghost" onClick={sync.dismiss}>{t('projects.sync.dismiss')}</Button>
            </span>
            {sync.note.kind === 'skipped' && <ul className="flex flex-col gap-0.5 text-xs text-fg-subtle">{sync.note.text.split('\n').map((line, i) => <li key={i} className="break-words">{line}</li>)}</ul>}
          </div>
        )}
        <EditProjectDialog project={editing} onClose={() => setEditing(null)} />
        <DeleteProjectDialog project={doomed} onClose={() => setDoomed(null)} onDelete={(p) => void remove(p)} />
        <ArchiveDialog project={confirming} onClose={() => setConfirming(null)} onArchive={(p) => { setConfirming(null); void archive.set(p, true).then((ok) => { if (ok) toLibrary(); }); }} />
        <Composer placeholder={t('projects.home.ask', { name: project.name })} project={project} toolsChat={nextChatId ? { chatId: nextChatId, home: project.id } : undefined} onSend={(text) => { const id = nextChatId ?? uid(); setNext({ projectId: project.id, chatId: uid() }); queueProjectChat({ chatId: id, projectId: project.id, text }); go('chat', id); }} />
        <div className="flex flex-col">
          <h2 className="pb-2 text-sm font-medium">{t('projects.home.chats')}</h2>
          {chats.length === 0 && <p className="border-t border-border py-3 text-sm text-fg-subtle">{t('projects.home.noChats')}</p>}
          {chats.map((c) => (
            <button key={c.id} type="button" data-project-chat-row="" onClick={() => go('chat', c.id)} className="flex items-center gap-3 border-t border-border py-3 text-left hover:bg-hover">
              <span className="flex-1 truncate text-sm">{c.title || t('projects.home.untitled')}</span>
              <span className="text-xs text-fg-subtle">{shortAge(c.updatedAt || 0)}</span>
            </button>
          ))}
          {allChats.length > 8 && (
            <Button type="button" variant="ghost" size="sm" data-projects-show-all-chats="" className="mt-2 self-start phone:min-h-touch" onClick={() => setShowAllChats((v) => !v)}>
              {showAllChats ? t('projects.home.showFewerChats') : t('projects.home.showAllChats', { count: allChats.length })}
            </Button>
          )}
        </div>
      </div>
      <CardStack project={project} />
    </Column>
  );
  return <ProjectTabsHost project={project} overview={overview} />;
}

export function ProjectsSurface() {
  const t = useT();
  const sub = useSubroute();
  const { projects, loaded, refresh } = useWorkspace();
  const project = sub && sub !== 'new' ? projects.find((p) => p.id === sub) ?? null : null;
  const refreshedFor = useRef<string | null>(null);
  useEffect(() => {
    if (!sub || sub === 'new' || project) { refreshedFor.current = null; return; }
    if (loaded && refreshedFor.current !== sub) {
      refreshedFor.current = sub;
      void refresh();
    }
  }, [sub, project, loaded, refresh]);
  const dialog = <NewProjectDialog open={sub === 'new'} onOpenChange={(o) => { if (!o) go('projects'); }} onCreated={(p) => go('projects', p.id)} />;

  if (!project) {
    return <SurfaceLayout title={t('shell.nav.projects')} ownHeading><Library onOpen={(p) => go('projects', p.id)} onNew={() => go('projects', 'new')} />{dialog}</SurfaceLayout>;
  }

  const title = (
    <span className="flex min-w-0 items-center gap-1">
      <Button variant="ghost" size="icon-sm" className="shrink-0" aria-label={t('projects.home.all')} onClick={() => go('projects')}><ArrowLeft /></Button>
      <span className="min-w-0 truncate" title={project.name} data-project-title="">{project.name}</span>
    </span>
  );

  return <SurfaceLayout title={title} headWidth="page"><ProjectHome project={project} />{dialog}</SurfaceLayout>;
}
