import { useEffect, useMemo, useState } from 'react';
import { plainError } from '../lib/errors';
import { Archive, ArchiveRestore, ArrowLeft, BarChart3, BookOpen, Briefcase, Code2, Coffee, FileText, FlaskConical, Folder, Globe, GraduationCap, Heart, Home, Lightbulb, Link2, MoreHorizontal, Music, Pencil, Pin, PinOff, Plane, Plus, Search, Server, Sparkles, Sprout, Star, Terminal, UtensilsCrossed, type LucideIcon } from 'lucide-react';
import { cn } from '../lib/utils';
import { useIsMobile } from '../lib/use-mobile';
import { Button } from '../components/ui/button';
import { Badge } from '../components/ui/badge';
import { Card, CardHeader, CardTitle } from '../components/ui/card';
import { Input } from '../components/ui/input';
import { Textarea } from '../components/ui/textarea';
import { ScrollArea } from '../components/ui/scroll-area';
import { Tabs, TabsContent, TabsList, TabsTrigger } from '../components/ui/tabs';
import { DropdownMenu, DropdownMenuContent, DropdownMenuItem, DropdownMenuTrigger } from '../components/ui/dropdown-menu';
import { ResizableHandle, ResizablePanel, ResizablePanelGroup } from '../components/ui/resizable';
import { Column, SurfaceLayout } from '../shell/SurfaceLayout';
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from '../components/ui/dialog';
import {
  AlertDialog, AlertDialogAction, AlertDialogCancel, AlertDialogContent, AlertDialogDescription, AlertDialogFooter, AlertDialogHeader, AlertDialogTitle,
} from '../components/ui/alert-dialog';
import { VAULT, VAULT_DIFF, type VaultFile } from '../data/mock';
import { go, useSubroute } from '../shell/routes';
import { Composer } from '../components/Composer';
import { uid } from '../data/use-chat';
import { queueProjectChat } from '../data/new-chat';
import { shortAge, useWorkspace } from '../data/workspace';
import { useSourceSync } from '../data/use-source-sync';
import { useShowUnfinished } from '../lib/unfinished';
import { createProject, deleteProject, saveProjectConfig } from '../../shared/api';
import type { Project } from '../../shared/types';
import { ArchiveDialog, InstructionsCard, MemoryCard, useSetArchived } from './ProjectCards';
import { FilesCard } from './ProjectFiles';
import { SkillsCard } from './ProjectSkills';
import { ProjectTabsHost } from './ProjectTabs';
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
          <label className="flex flex-col gap-1 text-sm">{t('projects.new.name')}<Input value={name} onChange={(e) => setName(e.target.value)} autoFocus maxLength={120} aria-label={t('projects.new.nameAria')} /></label>
          <label className="flex flex-col gap-1 text-sm">{t('projects.new.goal')} <span className="text-xs text-fg-subtle">{t('projects.new.optional')}</span><Textarea value={goal} onChange={(e) => setGoal(e.target.value)} rows={3} maxLength={2000} aria-label={t('projects.new.goalAria')} className="min-h-20 rounded-md px-3 py-2 text-sm focus-visible:ring-2 focus-visible:ring-brand bg-field" /></label>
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
          <label className="flex flex-col gap-1 text-sm">{t('projects.new.name')}<Input value={name} onChange={(e) => setName(e.target.value)} autoFocus maxLength={80} aria-label={t('projects.new.nameAria')} /></label>
          <label className="flex flex-col gap-1 text-sm">{t('projects.new.goal')} <span className="text-xs text-fg-subtle">{t('projects.new.optional')}</span><Textarea value={goal} onChange={(e) => setGoal(e.target.value)} rows={3} aria-label={t('projects.new.goalAria')} className="min-h-20 rounded-md px-3 py-2 text-sm focus-visible:ring-2 focus-visible:ring-brand bg-field" /></label>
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

export function Library({ onOpen, onNew }: { onOpen: (p: Project) => void; onNew: () => void }) {
  const t = useT();
  const { projects, loaded, error, refresh } = useWorkspace();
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
  const flip = async (p: Project, archived: boolean) => { setArchiving(null); setFailure(null); await archive.set(p, archived); };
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
    try { await deleteProject(doomed.id); setDoomed(null); setFailure(null); await refresh(); } catch (e) { setFailure(plainError(e, t('projects.lib.deleteFailed'))); setDoomed(null); }
  };
  return (
    <Column width="page" className="flex flex-col gap-6 py-10">
      <h1 className="font-display text-display">{t('shell.nav.projects')}</h1>
      {/* Tabs, search, sort and New share one row; no control sits inside the title (#413). */}
      <Tabs value={tab} onValueChange={(v) => setTab(v as 'yours' | 'archived')} className="gap-0">
        <TabsList>
          <TabsTrigger value="yours">{t('projects.lib.yours')}</TabsTrigger>
          <TabsTrigger value="archived">{archivedCount ? t('projects.lib.archivedCount', { count: archivedCount }) : t('projects.lib.archived')}</TabsTrigger>
        </TabsList>
      </Tabs>
      <div className="flex flex-wrap items-center gap-2">
        <label className="flex h-control min-w-0 flex-1 items-center gap-2 rounded-md px-3 focus-within:ring-2 focus-within:ring-brand bg-field">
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
        <Button onClick={onNew}><Plus /> {t('projects.new.title')}</Button>
      </div>
      {(error || failure || archive.error) && <p role="alert" className="text-sm text-danger">{failure || archive.error || error}</p>}
      <div className="grid gap-3 md:grid-cols-2 lg:grid-cols-3">
        {filtered.map((p) => {
          const Icon = PROJECT_ICON[p.icon ?? ''] ?? Folder;
          const last = Math.max(0, ...(p.chats || []).map((c) => c.updatedAt || 0));
          return (
            <Card key={p.id} data-project-card={p.id} className="cursor-pointer transition-colors duration-instant hover:bg-hover" onClick={() => onOpen(p)}>
              <CardHeader>
                <span className="flex min-w-0 items-center gap-2">
                  <Icon className="size-4 shrink-0 text-brand" strokeWidth={1.75} />
                  <CardTitle className="truncate">{p.name}</CardTitle>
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
                    <DropdownMenuItem onSelect={() => setDoomed(p)}>{t('projects.lib.deleteProject')}</DropdownMenuItem>
                  </DropdownMenuContent>
                </DropdownMenu>
              </CardHeader>
              <p className="line-clamp-2 break-words text-sm text-fg-muted">{p.goal || t('projects.lib.noDescription')}</p>
              {p.archived && (
                <div className="flex items-center justify-between gap-2">
                  <Badge variant="outline">{t('projects.lib.archived')}</Badge>
                  <Button size="sm" variant="secondary" disabled={archive.busy} onClick={(e) => { e.stopPropagation(); void flip(p, false); }}>{t('projects.lib.restore')}</Button>
                </div>
              )}
              <div className="flex items-center justify-between gap-2 pt-1 text-xs text-fg-subtle">
                <span>{t.plural('projects.lib.chats', (p.chats || []).length)} · {t.plural('projects.lib.files', (p.files || []).length)}</span>
                <span>{last ? shortAge(last) : ''}</span>
              </div>
            </Card>
          );
        })}
        {loaded && !error && tab === 'yours' && live.length === 0 && archivedCount === 0 && !query && <p className="col-span-full py-6 text-center text-sm text-fg-subtle">{t('projects.lib.emptyNone')}</p>}
        {loaded && !error && tab === 'yours' && live.length === 0 && archivedCount > 0 && !query && <p className="col-span-full py-6 text-center text-sm text-fg-subtle">{t('projects.lib.emptyAllArchived')}</p>}
        {loaded && !error && tab === 'archived' && archivedCount === 0 && <p className="col-span-full py-6 text-center text-sm text-fg-subtle">{t('projects.lib.emptyArchive')}</p>}
        {filtered.length === 0 && query && !error && (
          <p className="col-span-full py-6 text-center text-sm text-fg-subtle">{t('projects.lib.noMatch', { query })}</p>
        )}
      </div>
      <EditProjectDialog project={editing} onClose={() => setEditing(null)} />
      <ArchiveDialog project={archiving} onClose={() => setArchiving(null)} onArchive={(p) => void flip(p, true)} />
      <AlertDialog open={!!doomed} onOpenChange={(o) => { if (!o) setDoomed(null); }}>
        <AlertDialogContent>
          <AlertDialogHeader>
            <AlertDialogTitle>{t('projects.lib.deleteTitle', { name: doomed?.name ?? '' })}</AlertDialogTitle>
            <AlertDialogDescription>{t('projects.lib.deleteBody')}</AlertDialogDescription>
          </AlertDialogHeader>
          <AlertDialogFooter>
            <AlertDialogCancel>{t('common.cancel')}</AlertDialogCancel>
            <AlertDialogAction onClick={() => void remove()}>{t('projects.lib.deleteAction')}</AlertDialogAction>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>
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
          </div>
          {!project.archived && (
            <DropdownMenu>
              <DropdownMenuTrigger asChild><Button variant="ghost" size="icon-sm" aria-label={t('projects.home.actions')}><MoreHorizontal /></Button></DropdownMenuTrigger>
              <DropdownMenuContent align="end">
                <DropdownMenuItem disabled={pinning} onSelect={() => void togglePin()}>{project.pinned ? <PinOff /> : <Pin />} {project.pinned ? t('projects.lib.unpin') : t('projects.lib.pin')}</DropdownMenuItem>
                <DropdownMenuItem onSelect={() => setEditing(project)}><Pencil /> {t('projects.lib.editDetails')}</DropdownMenuItem>
                <DropdownMenuItem onSelect={() => setConfirming(project)}><Archive /> {t('projects.lib.archiveProject')}</DropdownMenuItem>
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
        <ArchiveDialog project={confirming} onClose={() => setConfirming(null)} onArchive={(p) => { setConfirming(null); void archive.set(p, true).then((ok) => { if (ok) go('projects'); }); }} />
        <Composer placeholder={t('projects.home.ask', { name: project.name })} project={project} webChat={nextChatId ? { chatId: nextChatId, home: project.id } : undefined} onSend={(text) => { const id = nextChatId ?? uid(); setNext({ projectId: project.id, chatId: uid() }); queueProjectChat({ chatId: id, projectId: project.id, text }); go('chat', id); }} />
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

function properties(body: string) {
  const props: [string, string][] = [];
  const rest: string[] = [];
  for (const line of body.split('\n')) {
    const m = /^([a-z-]+):: (.*)$/.exec(line);
    if (m) props.push([m[1], m[2]]);
    else rest.push(line);
  }
  return { props, text: rest.join('\n').replace(/^\n+/, '') };
}

function FileTree({ current, onPick }: { current: string; onPick: (f: VaultFile) => void }) {
  const groups = useMemo(() => {
    const out: Record<string, VaultFile[]> = {};
    for (const f of VAULT) (out[f.path.split('/')[0]] ??= []).push(f);
    return out;
  }, []);
  return (
    <nav aria-label="Vault files" className="flex flex-col gap-3 p-2">
      {Object.entries(groups).map(([dir, files]) => (
        <div key={dir} className="flex flex-col gap-0.5">
          <span className="flex items-center gap-1.5 px-2 text-xs text-fg-subtle"><Folder className="size-3.5" />{dir}</span>
          {files.map((f) => (
            <button
              key={f.path}
              type="button"
              onClick={() => onPick(f)}
              className={cn('flex h-row items-center gap-2 rounded-md pr-2 pl-5 text-sm text-fg-muted hover:bg-hover hover:text-fg', current === f.path && 'bg-selected text-fg')}
            >
              <FileText className="size-3.5 shrink-0" /><span className="truncate">{f.title}.md</span>
            </button>
          ))}
        </div>
      ))}
    </nav>
  );
}

function Editor({ file, onPick }: { file: VaultFile; onPick: (f: VaultFile) => void }) {
  const { props, text } = properties(file.body);
  const [value, setValue] = useState(text);
  const linkedFiles = file.links.map((title) => VAULT.find((f) => f.title === title)).filter((f): f is VaultFile => !!f);
  return (
    <Column className="flex flex-col gap-4 py-8">
      <h1 className="font-display text-display">{file.title}</h1>
      {props.length > 0 && (
        <dl className="grid grid-cols-3 gap-x-4 gap-y-1 rounded-md bg-surface p-3 text-sm">
          {props.map(([k, v]) => (
            <div key={k} className="contents">
              <dt className="font-mono text-xs text-fg-subtle">{k}</dt>
              <dd className="col-span-2 text-fg-muted">{v}</dd>
            </div>
          ))}
        </dl>
      )}
      <Textarea key={file.path} value={value} onChange={(e) => setValue(e.target.value)} aria-label={`${file.title} contents`} className="min-h-40 font-mono text-sm" />
      {linkedFiles.length > 0 && (
        <div className="flex flex-wrap items-center gap-1.5 pt-1">
          <span className="flex items-center gap-1 text-xs text-fg-subtle"><Link2 className="size-3.5" /> Links</span>
          {linkedFiles.map((lf) => (
            <button key={lf.path} type="button" onClick={() => onPick(lf)} className="min-h-8 phone:min-h-touch rounded-full px-2.5 py-0.5 text-xs text-fg-muted transition-colors duration-instant hover:bg-hover hover:text-fg bg-field">
              [[{lf.title}]]
            </button>
          ))}
        </div>
      )}
      <p className="text-xs text-fg-subtle">Plain Markdown in {file.path}. Opens in Logseq or Obsidian too.</p>
    </Column>
  );
}

function Graph({ current, onPick }: { current: VaultFile; onPick: (f: VaultFile) => void }) {
  const nodes = [current.title, ...current.links];
  const cx = 140; const cy = 90;
  return (
    <div className="flex flex-col gap-2">
      <svg viewBox="0 0 280 180" role="img" aria-label={`Graph around ${current.title}`} className="w-full rounded-md bg-bg">
        {nodes.slice(1).map((n, i) => {
          const a = (i / Math.max(1, nodes.length - 1)) * Math.PI * 2;
          const x = cx + Math.cos(a) * 80; const y = cy + Math.sin(a) * 55;
          const target = VAULT.find((f) => f.title === n);
          return (
            <g key={n} className={target ? 'cursor-pointer' : undefined} onClick={() => target && onPick(target)}>
              <line x1={cx} y1={cy} x2={x} y2={y} className="stroke-border-strong" />
              <circle cx={x} cy={y} r={5} className="fill-fg-subtle transition-colors duration-instant hover:fill-brand" />
              <text x={x} y={y - 9} textAnchor="middle" className="fill-fg-muted text-xs">{n}</text>
            </g>
          );
        })}
        <circle cx={cx} cy={cy} r={7} className="fill-brand" />
        <text x={cx} y={cy + 20} textAnchor="middle" className="fill-fg text-xs font-medium">{current.title}</text>
      </svg>
      <span className="text-xs text-fg-subtle">Click a linked node to open its page.</span>
    </div>
  );
}

function DiffInbox() {
  const [decided, setDecided] = useState<null | 'approved' | 'rejected'>(null);
  const adds = VAULT_DIFF.lines.filter((l) => l.kind === 'add').length;
  const dels = VAULT_DIFF.lines.filter((l) => l.kind === 'del').length;
  return (
    <Card>
      <CardHeader>
        <CardTitle>{VAULT_DIFF.agent} proposes {adds + dels} changes</CardTitle>
        <span className="flex items-center gap-1 font-mono text-xs tabular-nums">
          <span className="text-success">+{adds}</span>
          <span className="text-danger">−{dels}</span>
        </span>
      </CardHeader>
      <div className="overflow-hidden rounded-md bg-bg">
        <div className="border-b border-border bg-surface px-2.5 py-1 font-mono text-xs text-fg-subtle">{VAULT_DIFF.file}</div>
        <pre className="overflow-x-auto py-1 font-mono text-xs">
          {VAULT_DIFF.lines.map((l, i) => (
            <div
              key={i}
              className={cn(
                'px-2.5 py-0.5',
                l.kind === 'add' && 'bg-success/10 text-success',
                l.kind === 'del' && 'bg-danger/10 text-danger line-through',
                l.kind === 'same' && 'text-fg-subtle',
              )}
            >
              {l.kind === 'add' ? '+ ' : l.kind === 'del' ? '- ' : '  '}{l.text}
            </div>
          ))}
        </pre>
      </div>
      {decided ? (
        <div className="flex items-center justify-between text-sm">
          <span className="text-fg-muted">Change {decided}.</span>
          <Button size="sm" variant="ghost" onClick={() => setDecided(null)}>Undo</Button>
        </div>
      ) : (
        <div className="flex gap-2">
          <Button size="sm" onClick={() => setDecided('approved')}>Approve</Button>
          <Button size="sm" variant="ghost" onClick={() => setDecided('rejected')}>Reject</Button>
        </div>
      )}
    </Card>
  );
}

function VaultSide({ file, onPick }: { file: VaultFile; onPick: (f: VaultFile) => void }) {
  const backlinks = VAULT.filter((f) => f.path !== file.path && f.links.includes(file.title));
  return (
    <Tabs defaultValue="backlinks">
      <TabsList>
        <TabsTrigger value="backlinks">Backlinks</TabsTrigger>
        <TabsTrigger value="graph">Graph</TabsTrigger>
        <TabsTrigger value="inbox">Inbox <Badge>1</Badge></TabsTrigger>
      </TabsList>
      <TabsContent value="backlinks" className="flex flex-col gap-1">
        {backlinks.length === 0 && <p className="text-sm text-fg-subtle">No pages link here yet.</p>}
        {backlinks.map((b) => (
          <button key={b.path} type="button" onClick={() => onPick(b)} className="flex flex-col rounded-md px-2 py-1.5 text-left hover:bg-hover">
            <span className="text-sm">{b.title}</span>
            <span className="truncate text-xs text-fg-subtle">{b.path}</span>
          </button>
        ))}
      </TabsContent>
      <TabsContent value="graph"><Graph current={file} onPick={onPick} /></TabsContent>
      <TabsContent value="inbox"><DiffInbox /></TabsContent>
    </Tabs>
  );
}

export function ProjectsSurface() {
  const t = useT();
  const isMobile = useIsMobile();
  const sub = useSubroute();
  const { projects } = useWorkspace();
  const unfinished = useShowUnfinished();
  const [pickedView, setView] = useState<'home' | 'vault'>('home');
  // The Vault (sample notes, an editor that keeps nothing, a made-up proposed change) is an unfinished feature.
  const view = unfinished ? pickedView : 'home';
  const [file, setFile] = useState<VaultFile>(VAULT[0]);
  const project = sub && sub !== 'new' ? projects.find((p) => p.id === sub) ?? null : null;
  const dialog = <NewProjectDialog open={sub === 'new'} onOpenChange={(o) => { if (!o) go('projects'); }} onCreated={(p) => go('projects', p.id)} />;

  if (!project) {
    return <SurfaceLayout title={t('shell.nav.projects')}><Library onOpen={(p) => { setView('home'); go('projects', p.id); }} onNew={() => go('projects', 'new')} />{dialog}</SurfaceLayout>;
  }

  const switcher = !unfinished ? null : (
    <Tabs value={view} onValueChange={(v) => setView(v as 'home' | 'vault')} className="gap-0">
      <TabsList>
        <TabsTrigger value="home">Home</TabsTrigger>
        <TabsTrigger value="vault">Vault</TabsTrigger>
      </TabsList>
    </Tabs>
  );

  const title = (
    <span className="flex items-center gap-1">
      <Button variant="ghost" size="icon-sm" aria-label={t('projects.home.all')} onClick={() => go('projects')}><ArrowLeft /></Button>
      {project.name}
    </span>
  );

  if (view === 'home') {
    // On a phone the Home / Vault switch sits under the bar, so the project name is not squeezed to a few letters.
    return <SurfaceLayout title={title} actions={isMobile || !switcher ? undefined : switcher}>{isMobile && switcher && <div className="px-4 pt-3">{switcher}</div>}<ProjectHome project={project} />{dialog}</SurfaceLayout>;
  }

  return (
    <SurfaceLayout
      title={title}
      actions={isMobile || !switcher ? undefined : switcher}
      preview="The Vault shows sample notes and a sample proposed change. Your project's real files are listed under Context on the Home tab."
      inspectorTitle="Links and inbox"
      inspector={<VaultSide file={file} onPick={setFile} />}
      bare
    >
      {isMobile && switcher && <div className="shrink-0 border-b border-border px-4 py-2">{switcher}</div>}
      {isMobile ? (
        <ScrollArea className="flex-1">
          <div className="border-b border-border"><FileTree current={file.path} onPick={setFile} /></div>
          <Editor key={file.path} file={file} onPick={setFile} />
        </ScrollArea>
      ) : (
        <ResizablePanelGroup orientation="horizontal" id="noevia-vault">
          <ResizablePanel id="tree" defaultSize="240px" minSize="180px" maxSize="360px">
            <ScrollArea className="size-full bg-surface"><FileTree current={file.path} onPick={setFile} /></ScrollArea>
          </ResizablePanel>
          <ResizableHandle />
          <ResizablePanel id="editor">
            <ScrollArea className="size-full"><Editor key={file.path} file={file} onPick={setFile} /></ScrollArea>
          </ResizablePanel>
        </ResizablePanelGroup>
      )}
    </SurfaceLayout>
  );
}
