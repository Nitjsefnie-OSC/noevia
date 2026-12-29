import { useEffect, useMemo, useRef, useState, type FormEvent } from 'react';
import {
  ArrowUpRight,
  BookOpen,
  Code2,
  Download,
  FilePlus2,
  FileText,
  FolderKanban,
  FolderPlus,
  LayoutGrid,
  Link2,
  ListChecks,
  MessageSquare,
  RotateCw,
  Search,
  Sparkles,
  Users,
  X,
} from 'lucide-react';
import { searchText } from '../../shared/sidebar-search';
import { Badge } from '../components/ui/badge';
import { Button } from '../components/ui/button';
import { Input } from '../components/ui/input';
import { Column, SurfaceLayout } from '../shell/SurfaceLayout';
import { go, goPath } from '../shell/routes';
import { useNavFacts } from '../shell/nav-facts';
import { surfaceVisible, type SurfaceId } from '../lib/unfinished-model';
import { useWorkspace } from '../data/workspace';
import { useSession } from '../data/session';
import { useOptionalActiveTasks } from '../data/active-tasks';
import { useAgentsAvailable } from '../data/agents-availability';
import {
  createAgentChannel,
  deleteAgentChannel,
  isValidChannelName,
  useAgentChannels,
} from '../data/agents-channels';
import { useMakeOutputs, useMakeSpaces } from '../data/make-data';
import {
  buildBacklinkIndex,
  buildPageIndexes,
  extractWikiLinks,
  formatOutputMarkdown,
  outputDownloadName,
  pageKey,
  resolveWikiLinkTarget,
  type MakeOutputItem,
  type MakePageEntry,
} from '../lib/make-model';
import { bytesText } from '../lib/spaces-model';
import { relativeTime } from '../../shared/spaces-format';
import { MarkdownPreview } from '../../shared/markdown-preview';
import '../i18n/common';
import '../i18n/shell';
import '../i18n/spaces';
import { activeLocale, useT } from '../i18n';

function downloadMarkdown(title: string, markdown: string): void {
  if (typeof document === 'undefined' || typeof URL === 'undefined') return;
  const blob = new Blob([markdown], { type: 'text/markdown;charset=utf-8' });
  const url = URL.createObjectURL(blob);
  const a = document.createElement('a');
  a.href = url;
  a.download = outputDownloadName(title);
  document.body.appendChild(a);
  a.click();
  a.remove();
  window.setTimeout(() => URL.revokeObjectURL(url), 30_000);
}

/**
 * Make surface (PR D5): real creation & gallery studio for Spaces pages (with [[wikilinks]] & backlinks),
 * live agent outputs & code sandbox tasks, quick starters, and shared Agents #Channels. Zero mock Vault data.
 */
export function MakeSurface() {
  const t = useT();
  const facts = useNavFacts();
  const { user } = useSession();
  const userId = user?.id ?? '';
  const agentsAvailable = useAgentsAvailable();
  const { projects, chats } = useWorkspace();
  const liveCodeTasks = useOptionalActiveTasks()?.tasks ?? [];
  const { channels, allowed: chAllowed, error: chLoadError } = useAgentChannels();
  const [query, setQuery] = useState('');

  // Pages & Spaces quick-create + preview state
  const [selectedSpaceId, setSelectedSpaceId] = useState('');
  const spacesState = useMakeSpaces(Boolean(facts.spacesAvailable), selectedSpaceId, userId);
  const outputsState = useMakeOutputs(agentsAvailable, userId);
  const [newSpaceName, setNewSpaceName] = useState('');
  const [creatingSpace, setCreatingSpace] = useState(false);
  const [pageTitle, setPageTitle] = useState('');
  const [pageBody, setPageBody] = useState('');
  const [pageBusy, setPageBusy] = useState(false);
  const [pageError, setPageError] = useState<string | null>(null);
  const [previewKey, setPreviewKey] = useState<{ spaceId: string; pageId: string } | null>(null);
  const [previewLoading, setPreviewLoading] = useState(false);
  const [previewError, setPreviewError] = useState<string | null>(null);
  const userEpochRef = useRef(0);
  const previewSeqRef = useRef(0);
  const previewAbortRef = useRef<AbortController | null>(null);

  // Outputs save-to-space state
  const [savingOutputId, setSavingOutputId] = useState<string | null>(null);
  const [savedOutputIds, setSavedOutputIds] = useState<Record<string, { spaceId: string; pageId: string }>>({});
  const [outputActionError, setOutputActionError] = useState<string | null>(null);

  // Channels state
  const [newChannel, setNewChannel] = useState('');
  const [chBusy, setChBusy] = useState(false);
  const [chError, setChError] = useState<string | null>(null);
  const [confirmDel, setConfirmDel] = useState<string | null>(null);

  useEffect(() => {
    if (spacesState.spaces.length === 0) {
      setSelectedSpaceId('');
      return;
    }
    if (!selectedSpaceId || !spacesState.spaces.some((s) => s.id === selectedSpaceId)) {
      setSelectedSpaceId(spacesState.spaces[0]!.id);
    }
  }, [spacesState.spaces, selectedSpaceId]);

  useEffect(() => {
    userEpochRef.current += 1;
    previewSeqRef.current += 1;
    previewAbortRef.current?.abort();
    setQuery('');
    setNewSpaceName('');
    setCreatingSpace(false);
    setPageTitle('');
    setPageBody('');
    setPageBusy(false);
    setPageError(null);
    setPreviewKey(null);
    setPreviewError(null);
    setPreviewLoading(false);
    setSelectedSpaceId('');
    setSavingOutputId(null);
    setSavedOutputIds({});
    setOutputActionError(null);
    setNewChannel('');
    setChBusy(false);
    setChError(null);
    setConfirmDel(null);
  }, [userId]);

  useEffect(() => () => {
    userEpochRef.current += 1;
    previewSeqRef.current += 1;
    previewAbortRef.current?.abort();
  }, []);

  const pageIndexes = useMemo(() => buildPageIndexes(spacesState.pages), [spacesState.pages]);
  const backlinkIndex = useMemo(() => buildBacklinkIndex(spacesState.pages, pageIndexes), [spacesState.pages, pageIndexes]);

  const previewPage: MakePageEntry | null = useMemo(() => {
    if (!previewKey) return null;
    return pageIndexes.byKey.get(pageKey(previewKey.spaceId, previewKey.pageId)) ?? null;
  }, [previewKey, pageIndexes]);

  const openPreview = async (entry: MakePageEntry) => {
    const seq = ++previewSeqRef.current;
    previewAbortRef.current?.abort();
    setPreviewKey({ spaceId: entry.spaceId, pageId: entry.id });
    setPreviewError(null);
    if (entry.content !== undefined) {
      previewAbortRef.current = null;
      setPreviewLoading(false);
      return;
    }
    const ac = new AbortController();
    previewAbortRef.current = ac;
    setPreviewLoading(true);
    try {
      await spacesState.loadPageContent(entry.spaceId, entry.id, ac.signal);
    } catch {
      if (ac.signal.aborted || seq !== previewSeqRef.current) return;
      setPreviewError(t('shell.make.pageLoadError'));
    } finally {
      if (!ac.signal.aborted && seq === previewSeqRef.current) {
        setPreviewLoading(false);
      }
    }
  };

  const handleCreateSpace = async (e: FormEvent) => {
    e.preventDefault();
    const clean = newSpaceName.trim();
    if (!clean || creatingSpace) return;
    const epoch = userEpochRef.current;
    setCreatingSpace(true);
    setPageError(null);
    try {
      const created = await spacesState.createNewSpace(clean);
      if (epoch !== userEpochRef.current) return;
      setSelectedSpaceId(created.id);
      setNewSpaceName('');
    } catch {
      if (epoch === userEpochRef.current) setPageError(t('shell.make.spaceCreateError'));
    } finally {
      if (epoch === userEpochRef.current) setCreatingSpace(false);
    }
  };

  const handleCreatePage = async (e: FormEvent) => {
    e.preventDefault();
    const title = pageTitle.trim();
    if (!selectedSpaceId || !title || pageBusy) return;
    const epoch = userEpochRef.current;
    setPageBusy(true);
    setPageError(null);
    try {
      const created = await spacesState.createNewPage(selectedSpaceId, title, pageBody.trim());
      if (epoch !== userEpochRef.current) return;
      setPageTitle('');
      setPageBody('');
      previewSeqRef.current += 1;
      previewAbortRef.current?.abort();
      setPreviewError(null);
      setPreviewLoading(false);
      setPreviewKey({ spaceId: created.spaceId, pageId: created.id });
    } catch {
      if (epoch === userEpochRef.current) setPageError(t('shell.make.pageCreateError'));
    } finally {
      if (epoch === userEpochRef.current) setPageBusy(false);
    }
  };

  const handleSaveOutputToSpace = async (output: MakeOutputItem) => {
    if (!selectedSpaceId || savingOutputId) return;
    const epoch = userEpochRef.current;
    setSavingOutputId(output.id);
    setOutputActionError(null);
    try {
      const created = await spacesState.createNewPage(selectedSpaceId, output.title, formatOutputMarkdown(output));
      if (epoch !== userEpochRef.current) return;
      setSavedOutputIds((prev) => ({ ...prev, [output.id]: { spaceId: created.spaceId, pageId: created.id } }));
      previewSeqRef.current += 1;
      previewAbortRef.current?.abort();
      setPreviewError(null);
      setPreviewLoading(false);
      setPreviewKey({ spaceId: created.spaceId, pageId: created.id });
    } catch {
      if (epoch === userEpochRef.current) setOutputActionError(t('shell.make.pageCreateError'));
    } finally {
      if (epoch === userEpochRef.current) setSavingOutputId(null);
    }
  };

  const createChannel = async () => {
    const name = newChannel.trim();
    if (!isValidChannelName(name)) return;
    const epoch = userEpochRef.current;
    setChBusy(true);
    setChError(null);
    try {
      await createAgentChannel(name);
      if (epoch !== userEpochRef.current) return;
      setNewChannel('');
    } catch {
      if (epoch === userEpochRef.current) setChError(t('shell.make.channelsCreateError'));
    } finally {
      if (epoch === userEpochRef.current) setChBusy(false);
    }
  };

  const removeChannel = async (id: string) => {
    const epoch = userEpochRef.current;
    setChBusy(true);
    setChError(null);
    try {
      await deleteAgentChannel(id);
      if (epoch !== userEpochRef.current) return;
      setConfirmDel(null);
    } catch {
      if (epoch === userEpochRef.current) setChError(t('shell.make.channelsDeleteError'));
    } finally {
      if (epoch === userEpochRef.current) setChBusy(false);
    }
  };
  const visibleChError = chError ?? (chLoadError ? t('shell.make.channelsLoadError') : null);

  const starters = useMemo(() => {
    const all: { id: string; surface: SurfaceId; title: string; desc: string; icon: typeof MessageSquare; run: () => void }[] = [
      { id: 'chat', surface: 'chat', title: t('shell.make.starter.chatTitle'), desc: t('shell.make.starter.chatDesc'), icon: MessageSquare, run: () => go('chat') },
      { id: 'project', surface: 'projects', title: t('shell.make.starter.projectTitle'), desc: t('shell.make.starter.projectDesc'), icon: FolderKanban, run: () => go('projects') },
      { id: 'diary', surface: 'diary', title: t('shell.make.starter.diaryTitle'), desc: t('shell.make.starter.diaryDesc'), icon: BookOpen, run: () => go('diary') },
      { id: 'tasks', surface: 'agents', title: t('shell.make.starter.tasksTitle'), desc: t('shell.make.starter.tasksDesc'), icon: ListChecks, run: () => go('agents', 'tasks') },
      { id: 'spaces', surface: 'spaces', title: t('shell.make.starter.spacesTitle'), desc: t('shell.make.starter.spacesDesc'), icon: LayoutGrid, run: () => go('spaces') },
      { id: 'assistants', surface: 'assistants', title: t('shell.make.starter.assistantsTitle'), desc: t('shell.make.starter.assistantsDesc'), icon: Users, run: () => go('assistants') },
    ];
    return all.filter((item) => surfaceVisible(item.surface, facts));
  }, [t, facts]);

  const needle = searchText(query.trim());
  const visibleStarters = starters.filter((s) => !needle || searchText(s.title).includes(needle) || searchText(s.desc).includes(needle));
  const visiblePages = spacesState.pages.filter(
    (p) => !needle || searchText(p.title).includes(needle) || searchText(p.spaceName).includes(needle),
  );
  const visibleOutputs = outputsState.outputs.filter(
    (o) => !needle
      || searchText(o.title).includes(needle)
      || searchText(o.body).includes(needle)
      || o.points.some((pt) => searchText(pt).includes(needle)),
  );
  const visibleSandbox = liveCodeTasks.filter(
    (task) => !needle || searchText(task.title ?? '').includes(needle) || searchText(task.projectName ?? '').includes(needle),
  );

  const previewLinks = useMemo(
    () => (previewPage?.content ? extractWikiLinks(previewPage.content) : []),
    [previewPage?.content],
  );
  const previewBacklinks = previewPage ? (backlinkIndex.get(pageKey(previewPage.spaceId, previewPage.id)) ?? []) : [];
  const showAgentOutputs = agentsAvailable && outputsState.allowed;
  const showOutputsSection = showAgentOutputs || visibleSandbox.length > 0;
  const locale = activeLocale();

  return (
    <SurfaceLayout title={t('shell.make.title')} ownHeading>
      <Column width="page" className="py-8">
        <div data-surface="make" className="flex flex-col gap-7">
          <header className="flex flex-col gap-2">
            <h1 className="font-display text-display">{t('shell.make.title')}</h1>
            <p className="text-sm text-fg-muted">{t('shell.make.lede')}</p>
          </header>

          <label className="flex h-control items-center gap-2 rounded-md bg-field px-3 focus-within:ring-2 focus-within:ring-brand">
            <Search className="size-4 shrink-0 text-fg-muted" aria-hidden />
            <Input
              data-make-search=""
              value={query}
              onChange={(e) => setQuery(e.target.value)}
              placeholder={t('shell.make.searchPlaceholder')}
              aria-label={t('shell.make.searchPlaceholder')}
              className="h-auto bg-transparent px-0 focus-visible:ring-0"
            />
          </label>

          {/* 1. Real Pages & Spaces studio (with live [[wikilinks]] & backlinks, zero mock Vault) */}
          {facts.spacesAvailable && (
            <section data-make-pages="" className="flex flex-col gap-3" aria-label={t('shell.make.pagesTitle')}>
              <div className="flex flex-wrap items-center justify-between gap-2">
                <h2 className="text-sm font-medium text-fg-muted">{t('shell.make.pagesTitle')}</h2>
                <button
                  type="button"
                  onClick={() => go('spaces')}
                  className="inline-flex min-h-7 phone:min-h-touch items-center gap-1 rounded-md px-2 text-xs text-fg-muted hover:bg-hover hover:text-fg"
                >
                  <span>{t('shell.make.openSpaces')}</span>
                  <ArrowUpRight className="size-3.5" aria-hidden />
                </button>
              </div>

              {spacesState.error && (
                <div role="alert" data-make-pages-error="" className="flex items-center justify-between gap-2 rounded-lg bg-danger/10 px-4 py-3 text-xs text-danger">
                  <span>{t('shell.make.pagesLoadError')}</span>
                  <Button type="button" size="sm" variant="ghost" onClick={() => void spacesState.reload()}>
                    <RotateCw className="size-3.5" aria-hidden /> {t('common.tryAgain')}
                  </Button>
                </div>
              )}

              {!spacesState.error && spacesState.spaces.length === 0 && !spacesState.loading ? (
                <form
                  data-make-space-form=""
                  onSubmit={(e) => void handleCreateSpace(e)}
                  className="flex flex-wrap items-center gap-2 rounded-xl bg-surface p-4"
                >
                  <FolderPlus className="size-4 shrink-0 text-brand" aria-hidden />
                  <Input
                    data-make-space-name=""
                    maxLength={80}
                    value={newSpaceName}
                    onChange={(e) => setNewSpaceName(e.target.value)}
                    placeholder={t('shell.make.spacePlaceholder')}
                    aria-label={t('shell.make.spacePlaceholder')}
                    className="min-w-48 flex-1"
                  />
                  <button type="submit" data-make-space-create="" disabled={creatingSpace || !newSpaceName.trim()} className="btn sm ink phone:min-h-touch">
                    {t('shell.make.spaceCreate')}
                  </button>
                </form>
              ) : spacesState.spaces.length > 0 && (
                <form
                  data-make-page-form=""
                  onSubmit={(e) => void handleCreatePage(e)}
                  className="flex flex-col gap-2.5 rounded-xl bg-surface p-4"
                >
                  <div className="flex flex-wrap items-center gap-2">
                    <FilePlus2 className="size-4 shrink-0 text-brand" aria-hidden />
                    <select
                      data-make-space-select=""
                      aria-label={t('shell.make.spacePickerLabel')}
                      value={selectedSpaceId}
                      onChange={(e) => setSelectedSpaceId(e.target.value)}
                      className="h-control phone:min-h-touch max-w-full min-w-0 rounded-md bg-field px-2.5 text-xs text-fg outline-none focus:ring-2 focus:ring-brand"
                    >
                      {spacesState.spaces.map((sp) => (
                        <option key={sp.id} value={sp.id}>{sp.name}</option>
                      ))}
                    </select>
                    <Input
                      data-make-page-title=""
                      maxLength={120}
                      value={pageTitle}
                      onChange={(e) => setPageTitle(e.target.value)}
                      placeholder={t('shell.make.pageTitlePlaceholder')}
                      aria-label={t('shell.make.pageTitlePlaceholder')}
                      className="min-w-40 flex-1"
                    />
                    <button
                      type="submit"
                      data-make-page-create=""
                      disabled={pageBusy || !selectedSpaceId || !pageTitle.trim()}
                      className="btn sm ink phone:min-h-touch"
                    >
                      {t('shell.make.pageCreate')}
                    </button>
                  </div>
                  <textarea
                    rows={2}
                    data-make-page-body=""
                    value={pageBody}
                    onChange={(e) => setPageBody(e.target.value)}
                    placeholder={t('shell.make.pageBodyPlaceholder')}
                    aria-label={t('shell.make.pageBodyPlaceholder')}
                    className="w-full resize-none rounded-md bg-field px-3 py-2 text-xs text-fg outline-none focus:ring-2 focus:ring-brand placeholder:text-fg-muted"
                  />
                </form>
              )}

              {pageError && <p role="alert" data-make-page-error="" className="text-xs text-danger">{pageError}</p>}

              {previewPage && (
                <article data-make-page-preview={previewPage.id} className="flex min-w-0 flex-col gap-3 rounded-xl bg-surface p-4">
                  <header className="flex flex-wrap items-center gap-2">
                    <FileText className="size-4 shrink-0 text-brand" aria-hidden />
                    <h3 className="min-w-0 flex-1 truncate text-sm font-semibold text-fg">{previewPage.title}</h3>
                    <Badge variant="outline" className="max-w-40 truncate">{previewPage.spaceName}</Badge>
                    <button
                      type="button"
                      data-make-open-editor=""
                      onClick={() => goPath('spaces', previewPage.spaceId, previewPage.id)}
                      className="btn sm ink phone:min-h-touch"
                    >
                      {t('shell.make.editPage')}
                    </button>
                    <Button
                      type="button"
                      variant="ghost"
                      size="icon-sm"
                      aria-label={t('common.close')}
                      onClick={() => {
                        previewSeqRef.current += 1;
                        previewAbortRef.current?.abort();
                        setPreviewKey(null);
                        setPreviewError(null);
                        setPreviewLoading(false);
                      }}
                    >
                      <X className="size-3.5" aria-hidden />
                    </Button>
                  </header>

                  {previewLoading ? (
                    <p role="status" className="text-xs text-fg-muted">{t('shell.make.pageLoading')}</p>
                  ) : previewError ? (
                    <div role="alert" data-make-preview-error="" className="flex flex-wrap items-center justify-between gap-2 rounded-lg bg-danger/10 px-3.5 py-2.5 text-xs text-danger">
                      <span>{previewError}</span>
                      <Button type="button" size="sm" variant="ghost" onClick={() => void openPreview(previewPage)}>
                        <RotateCw className="size-3.5" aria-hidden /> {t('common.tryAgain')}
                      </Button>
                    </div>
                  ) : previewPage.content?.trim() ? (
                    <div className="min-w-0 break-words overflow-x-auto rounded-lg bg-elevated px-3.5 py-3 text-sm text-fg">
                      <MarkdownPreview
                        text={previewPage.content}
                        wikiLink={({ target }) => {
                          const dest = resolveWikiLinkTarget(target, spacesState.pages, previewPage.spaceId, pageIndexes);
                          return dest ? () => { void openPreview(dest); } : undefined;
                        }}
                      />
                    </div>
                  ) : (
                    <p className="text-xs text-fg-muted">{t('shell.make.pageEmptyBody')}</p>
                  )}

                  {previewLinks.length > 0 && (
                    <div data-make-wikilinks="" className="flex min-w-0 flex-wrap items-center gap-1.5 text-xs">
                      <span className="inline-flex items-center gap-1 text-fg-subtle">
                        <Link2 className="size-3.5" aria-hidden />
                        {t('shell.make.linksLabel')}:
                      </span>
                      {previewLinks.map((target) => {
                        const resolved = resolveWikiLinkTarget(target, spacesState.pages, previewPage.spaceId, pageIndexes);
                        return resolved ? (
                          <button
                            key={target}
                            type="button"
                            data-make-wikilink={resolved.id}
                            onClick={() => void openPreview(resolved)}
                            className="inline-flex max-w-full min-w-0 min-h-7 phone:min-h-touch items-center gap-1 rounded-full bg-elevated px-2.5 py-0.5 text-xs font-medium text-brand hover:bg-hover"
                          >
                            <span className="truncate">{resolved.title}</span>
                          </button>
                        ) : (
                          <span key={target} className="inline-flex max-w-full min-w-0 rounded-full bg-elevated px-2.5 py-0.5 text-xs text-fg-muted">
                            <span className="truncate">{target}</span>
                          </span>
                        );
                      })}
                    </div>
                  )}

                  {previewBacklinks.length > 0 && (
                    <div data-make-backlinks="" className="flex min-w-0 flex-wrap items-center gap-1.5 text-xs">
                      <span className="text-fg-subtle">{t('shell.make.backlinksLabel')}:</span>
                      {previewBacklinks.map((ref) => {
                        const targetEntry = pageIndexes.byKey.get(pageKey(ref.spaceId, ref.pageId));
                        return (
                          <button
                            key={pageKey(ref.spaceId, ref.pageId)}
                            type="button"
                            data-make-backlink={ref.pageId}
                            onClick={() => { if (targetEntry) void openPreview(targetEntry); else goPath('spaces', ref.spaceId, ref.pageId); }}
                            className="inline-flex max-w-full min-w-0 min-h-7 phone:min-h-touch items-center gap-1 rounded-full bg-elevated px-2.5 py-0.5 text-xs font-medium text-fg hover:bg-hover"
                          >
                            <span className="truncate">{ref.title}</span>
                          </button>
                        );
                      })}
                    </div>
                  )}
                </article>
              )}

              {spacesState.backlinksPartial && spacesState.pages.length > 0 && (
                <p data-make-backlinks-partial="" className="text-xs text-fg-subtle">
                  {t('shell.make.backlinksPartial')}
                </p>
              )}

              {spacesState.loading && spacesState.pages.length === 0 ? (
                <p role="status" className="rounded-lg bg-surface p-4 text-xs text-fg-muted">{t('shell.make.pageLoading')}</p>
              ) : visiblePages.length === 0 ? (
                <p data-make-pages-empty="" className="rounded-lg bg-surface p-4 text-sm text-fg-subtle">
                  {needle ? t('shell.make.noMatch') : spacesState.spaces.length === 0 ? t('shell.make.spacesEmpty') : t('shell.make.pagesEmpty')}
                </p>
              ) : (
                <div className="grid grid-cols-1 gap-2.5 sm:grid-cols-2">
                  {visiblePages.map((pg) => {
                    const blCount = (backlinkIndex.get(pageKey(pg.spaceId, pg.id)) ?? []).length;
                    const isSelected = previewPage?.id === pg.id && previewPage?.spaceId === pg.spaceId;
                    return (
                      <button
                        key={pageKey(pg.spaceId, pg.id)}
                        type="button"
                        data-make-page-card={pg.id}
                        aria-pressed={isSelected}
                        onClick={() => void openPreview(pg)}
                        className={`flex min-h-touch min-w-0 w-full flex-col gap-1.5 overflow-hidden rounded-lg p-3.5 text-left transition-colors duration-instant focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-brand ${isSelected ? 'bg-selected' : 'bg-surface hover:bg-hover'}`}
                      >
                        <div className="flex min-w-0 w-full items-center gap-2">
                          <FileText className="size-4 shrink-0 text-brand" strokeWidth={1.75} aria-hidden />
                          <span className="min-w-0 flex-1 truncate text-sm font-medium text-fg">{pg.title}</span>
                          <span className="max-w-32 shrink-0 truncate text-xs text-fg-subtle">{pg.spaceName}</span>
                        </div>
                        <div className="flex flex-wrap items-center gap-2 text-xs text-fg-muted">
                          <span>{relativeTime(pg.updatedAt, locale)}</span>
                          <span>·</span>
                          <span className="tabular-nums">{bytesText(pg.bytes)}</span>
                          {blCount > 0 && (
                            <>
                              <span>·</span>
                              <span data-make-backlink-count={pg.id} className="text-brand">
                                {t.plural('shell.make.backlinkCount', blCount)}
                              </span>
                            </>
                          )}
                        </div>
                      </button>
                    );
                  })}
                </div>
              )}
            </section>
          )}

          {/* 2. Real Agent Outputs & Code Sandbox artifacts */}
          {showOutputsSection && (
            <section data-make-outputs="" className="flex flex-col gap-3" aria-label={t('shell.make.outputsTitle')}>
              <div className="flex flex-wrap items-center justify-between gap-2">
                <h2 className="text-sm font-medium text-fg-muted">{t('shell.make.outputsTitle')}</h2>
                {showAgentOutputs && (
                  <button
                    type="button"
                    data-make-open-tasks=""
                    onClick={() => go('agents', 'tasks')}
                    className="inline-flex min-h-7 phone:min-h-touch items-center gap-1 rounded-md px-2 text-xs text-fg-muted hover:bg-hover hover:text-fg"
                  >
                    <span>{t('shell.make.starter.tasksTitle')}</span>
                    <ArrowUpRight className="size-3.5" aria-hidden />
                  </button>
                )}
              </div>

              {showAgentOutputs && outputsState.error && (
                <div role="alert" className="flex items-center justify-between gap-2 rounded-lg bg-danger/10 px-4 py-3 text-xs text-danger">
                  <span>{t('shell.make.outputsLoadError')}</span>
                  <Button type="button" size="sm" variant="ghost" onClick={() => void outputsState.reload()}>
                    <RotateCw className="size-3.5" aria-hidden /> {t('common.tryAgain')}
                  </Button>
                </div>
              )}
              {outputActionError && <p role="alert" className="text-xs text-danger">{outputActionError}</p>}

              {visibleSandbox.length > 0 && (
                <div data-make-sandbox="" className="flex flex-col gap-2">
                  <h3 className="text-xs font-medium text-fg-subtle">{t('shell.make.sandboxTitle')}</h3>
                  <ul className="flex flex-col gap-2">
                    {visibleSandbox.map((task) => (
                      <li key={task.id} data-make-sandbox-row={task.id} className="flex min-w-0 flex-wrap items-center gap-3 overflow-hidden rounded-lg bg-surface px-3.5 py-2.5 text-sm">
                        <Code2 className="size-4 shrink-0 text-brand" aria-hidden />
                        <div className="min-w-0 flex-1">
                          <p className="truncate font-medium text-fg">{task.title || task.projectName || t('shell.make.sandboxTitle')}</p>
                          {task.projectName && <p className="truncate text-xs text-fg-muted">{task.projectName}</p>}
                        </div>
                        <Badge variant={task.status === 'waiting_approval' ? 'warning' : 'outline'}>
                          {task.status === 'waiting_approval'
                            ? t('shell.make.sandboxWaiting')
                            : task.status === 'running'
                              ? t('shell.make.sandboxRunning')
                              : t('shell.make.sandboxQueued')}
                        </Badge>
                        {task.projectId && (
                          <button
                            type="button"
                            onClick={() => goPath('projects', task.projectId)}
                            className="inline-flex min-h-7 phone:min-h-touch items-center gap-1 rounded-md px-2 text-xs text-brand hover:bg-hover"
                          >
                            <span>{t('shell.make.openSandbox')}</span>
                            <ArrowUpRight className="size-3.5" aria-hidden />
                          </button>
                        )}
                      </li>
                    ))}
                  </ul>
                </div>
              )}

              {showAgentOutputs && !outputsState.error && visibleOutputs.length === 0 && visibleSandbox.length === 0 && !outputsState.loading ? (
                <p data-make-outputs-empty="" className="rounded-lg bg-surface p-4 text-sm text-fg-subtle">
                  {needle ? t('shell.make.noMatch') : t('shell.make.outputsEmpty')}
                </p>
              ) : showAgentOutputs && visibleOutputs.length > 0 && (
                <div className="grid grid-cols-1 gap-2.5 sm:grid-cols-2">
                  {visibleOutputs.map((out) => (
                    <article key={out.id} data-make-output-card={out.id} className="flex min-w-0 flex-col gap-2 overflow-hidden rounded-lg bg-surface p-4">
                      <header className="flex items-start gap-2">
                        <Sparkles className="mt-0.5 size-4 shrink-0 text-brand" aria-hidden />
                        <div className="min-w-0 flex-1">
                          <h3 className="truncate text-sm font-medium text-fg">{out.title}</h3>
                          {out.createdAt > 0 && (
                            <p className="text-xs text-fg-subtle">{relativeTime(out.createdAt, locale)}</p>
                          )}
                        </div>
                      </header>
                      {out.points.length > 0 ? (
                        <ul className="list-disc space-y-1 pl-4 text-xs text-fg-muted">
                          {out.points.slice(0, 2).map((pt, i) => (
                            <li key={`${i}-${pt}`} className="line-clamp-2">{pt}</li>
                          ))}
                        </ul>
                      ) : out.body ? (
                        <p className="line-clamp-3 text-xs text-fg-muted">{out.body}</p>
                      ) : null}
                      <div className="mt-auto flex flex-wrap items-center gap-2 pt-1">
                        {out.runId && (
                          <button
                            type="button"
                            data-make-output-open={out.id}
                            onClick={() => goPath('agents', 'tasks', out.runId!)}
                            className="inline-flex min-h-7 phone:min-h-touch items-center gap-1 rounded-md px-2 text-xs text-brand hover:bg-hover"
                          >
                            <span>{t('shell.make.inspectOutput')}</span>
                            <ArrowUpRight className="size-3.5" aria-hidden />
                          </button>
                        )}
                        <button
                          type="button"
                          data-make-output-download={out.id}
                          onClick={() => downloadMarkdown(out.title, formatOutputMarkdown(out))}
                          className="inline-flex min-h-7 phone:min-h-touch items-center gap-1 rounded-md px-2 text-xs text-fg-muted hover:bg-hover hover:text-fg"
                        >
                          <Download className="size-3.5" aria-hidden />
                          <span>{t('shell.make.downloadOutput')}</span>
                        </button>
                        {facts.spacesAvailable && selectedSpaceId && (
                          <button
                            type="button"
                            data-make-save-output={out.id}
                            disabled={savingOutputId !== null}
                            onClick={() => void handleSaveOutputToSpace(out)}
                            className="ml-auto inline-flex min-h-7 phone:min-h-touch items-center gap-1 rounded-md bg-elevated px-2.5 text-xs font-medium text-fg hover:bg-hover disabled:opacity-50"
                          >
                            <FilePlus2 className="size-3.5" aria-hidden />
                            <span>{savedOutputIds[out.id] ? t('shell.make.savedToSpace') : t('shell.make.saveToSpace')}</span>
                          </button>
                        )}
                      </div>
                    </article>
                  ))}
                </div>
              )}
            </section>
          )}

          {/* 3. Quick starters (gated by surfaceVisible) */}
          <section className="flex flex-col gap-3" aria-label={t('shell.make.getStarted')}>
            <h2 className="text-sm font-medium text-fg-muted">{t('shell.make.getStarted')}</h2>
            {visibleStarters.length === 0 ? (
              <p className="rounded-lg bg-surface p-4 text-sm text-fg-subtle">{t('shell.make.noMatch')}</p>
            ) : (
              <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
                {visibleStarters.map((s) => {
                  const Icon = s.icon;
                  return (
                    <button
                      key={s.id}
                      type="button"
                      data-make-card={s.id}
                      onClick={s.run}
                      className="flex min-h-touch flex-col gap-1.5 rounded-lg bg-surface p-4 text-left transition-colors duration-instant hover:bg-hover focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-brand"
                    >
                      <span className="flex items-center gap-2 text-sm font-medium text-fg">
                        <Icon className="size-4 shrink-0 text-brand" strokeWidth={1.75} aria-hidden />
                        <span className="truncate">{s.title}</span>
                      </span>
                      <span className="text-xs text-fg-muted">{s.desc}</span>
                    </button>
                  );
                })}
              </div>
            )}
          </section>

          {(projects.length > 0 || chats.length > 0) && (
            <p className="text-xs text-fg-subtle">{t('shell.make.workspaceCounts', { chats: t.plural('shell.make.chatCount', chats.length), projects: t.plural('shell.make.projectCount', projects.length) })}</p>
          )}

          {/* 4. Shared Agents #Channels (synced with Left Rail via CHANNELS_CHANGED) */}
          {chAllowed && (
            <section data-make-channels="" className="flex flex-col gap-3" aria-label={t('shell.make.channelsTitle')}>
              <h2 className="text-sm font-medium text-fg-muted">{t('shell.make.channelsTitle')}</h2>
              <form
                className="flex flex-wrap items-center gap-2"
                onSubmit={(e) => {
                  e.preventDefault();
                  void createChannel();
                }}
              >
                <Input
                  data-channel-input=""
                  maxLength={40}
                  value={newChannel}
                  onChange={(e) => setNewChannel(e.target.value)}
                  placeholder={t('shell.make.channelsPlaceholder')}
                  aria-label={t('shell.make.channelsPlaceholder')}
                  className="min-w-48 flex-1"
                />
                <button type="submit" data-channel-create="" disabled={chBusy || !isValidChannelName(newChannel)} className="btn sm phone:min-h-touch">
                  {t('shell.make.channelsCreate')}
                </button>
              </form>
              {visibleChError && (
                <p role="alert" data-channel-error="" className="text-xs text-danger">{visibleChError}</p>
              )}
              {channels.length === 0 ? (
                <p data-channels-empty="" className="rounded-lg bg-surface p-4 text-sm text-fg-subtle">{t('shell.make.channelsEmpty')}</p>
              ) : (
                <ul data-channels-list="" className="flex flex-col gap-2">
                  {channels.map((ch) => (
                    <li key={ch.id} data-channel-item={ch.id} className="flex items-center justify-between gap-2 rounded-lg bg-surface px-3 py-2 text-sm">
                      <button
                        type="button"
                        onClick={() => goPath('agents', 'channels', ch.name)}
                        className="min-w-0 flex-1 truncate text-left font-medium text-fg hover:text-brand phone:min-h-touch"
                      >
                        #{ch.name}
                      </button>
                      {confirmDel === ch.id ? (
                        <span className="flex items-center gap-2">
                          <button type="button" data-channel-confirm-delete={ch.id} disabled={chBusy} onClick={() => void removeChannel(ch.id)} className="btn sm danger phone:min-h-touch">
                            {t('shell.make.channelsConfirmDelete')}
                          </button>
                          <button type="button" onClick={() => setConfirmDel(null)} className="btn sm ghost phone:min-h-touch">
                            {t('shell.make.channelsCancel')}
                          </button>
                        </span>
                      ) : (
                        <button type="button" data-channel-delete={ch.id} onClick={() => setConfirmDel(ch.id)} className="btn sm ghost phone:min-h-touch">
                          {t('shell.make.channelsDelete')}
                        </button>
                      )}
                    </li>
                  ))}
                </ul>
              )}
            </section>
          )}
        </div>
      </Column>
    </SurfaceLayout>
  );
}
