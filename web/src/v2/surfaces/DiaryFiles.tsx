import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { ChevronDown, ChevronRight, FileText, Folder, SlidersHorizontal } from 'lucide-react';
import { plainError } from '../lib/errors';
import { cn } from '../lib/utils';
import { Button } from '../components/ui/button';
import { Input } from '../components/ui/input';
import {
  AlertDialog, AlertDialogAction, AlertDialogCancel, AlertDialogContent, AlertDialogDescription, AlertDialogFooter, AlertDialogHeader, AlertDialogTitle,
} from '../components/ui/alert-dialog';
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from '../components/ui/dialog';
import { invalidateFileListings, listFiles, readFile, writeFile } from '../../shared/diary-workspace';
import { searchMarkdownFolder, type FileSearchFilters, type FileSearchReport } from '../../shared/diary-file-search';
import { fillTemplate } from '../../shared/diary-markdown';
import { saveFailure } from '../lib/diary-model';
import { checkNewPath, fileSaveFailure, folderOf, newFileText, sortRows, type FileRow } from '../lib/diary-files-model';
import type { StorageHealth } from './DiaryStorage';
import { Later, lazyNamed } from '../shell/lazy';

// The file editor is fetched when a file is first opened.
const DiaryFileEditor = lazyNamed(() => import('./DiaryFileEditor'), 'DiaryFileEditor');
import { DiaryTrash } from './DiaryTrash';
import { DiaryTransfer } from './DiaryTransfer';
import { useT } from '../i18n';
import '../i18n/diary';
import '../i18n/common';

type Dir = { phase: 'loading' | 'ready' | 'error'; rows: FileRow[]; error: string };
const CHUNK = 100;

/**
 * The Diary as Markdown files: a tree of folders and files (each folder is read only when it is opened, and long folders show a
 * hundred at a time), an editor for the open file, Trash with Restore, and Import and Export. The folders are read again when
 * the tab comes back into view or the window gets focus, and after anything that changes a file. Nothing polls.
 */
export function DiaryFiles({ userId, storage, active }: { userId: string; storage: StorageHealth; active: boolean }) {
  const t = useT();
  const [dirs, setDirs] = useState<Record<string, Dir>>({});
  const [expanded, setExpanded] = useState<string[]>([]);
  const [shown, setShown] = useState<Record<string, number>>({});
  const [open, setOpen] = useState<string | null>(null);
  const [folder, setFolder] = useState('');
  const [filter, setFilter] = useState('');
  const [filters, setFilters] = useState<FileSearchFilters>({});
  const [filtersOpen, setFiltersOpen] = useState(false);
  const filterButton = useRef<HTMLButtonElement>(null);
  const filterCount = [filters.from, filters.to, filters.tag?.trim()].filter(Boolean).length;
  const reversed = !!(filters.from && filters.to && filters.from > filters.to);
  const query = filter.trim();
  const canSearch = !reversed && (query.length >= 2 || (!query && filterCount > 0));
  const [contentSearch, setContentSearch] = useState<{ phase: 'idle' | 'searching' | 'done' | 'error'; report: FileSearchReport | null; error: string }>({ phase: 'idle', report: null, error: '' });
  const searchAbort = useRef<AbortController | null>(null);
  useEffect(() => () => { searchAbort.current?.abort(); }, []);
  useEffect(() => {
    searchAbort.current?.abort();
    searchAbort.current = null;
    setContentSearch({ phase: 'idle', report: null, error: '' });
  }, [filter, filters, active]);
  const [notice, setNotice] = useState('');
  const [newOpen, setNewOpen] = useState(false);
  const [trashOpen, setTrashOpen] = useState(false);
  const [transferOpen, setTransferOpen] = useState(false);
  const [leaveFor, setLeaveFor] = useState<{ to: string | null } | null>(null);
  const dirty = useRef(false);
  const expandedRef = useRef(expanded); expandedRef.current = expanded;
  const live = useRef(true);
  useEffect(() => { live.current = true; return () => { live.current = false; }; }, []);

  const status = storage.health.state === 'ok' || storage.health.state === 'slow' ? storage.health.status : null;
  const managed = status?.mode === 'managed';

  const loadDir = useCallback(async (path: string) => {
    setDirs((d) => ({ ...d, [path]: { phase: 'loading', rows: d[path]?.rows ?? [], error: '' } }));
    try {
      const r = await listFiles(path);
      if (live.current) setDirs((d) => ({ ...d, [path]: { phase: 'ready', rows: sortRows(r.files), error: '' } }));
    } catch (e) {
      if (live.current) setDirs((d) => ({ ...d, [path]: { phase: 'error', rows: d[path]?.rows ?? [], error: plainError(e, t('diary.fi.readFolderFailed')) } }));
    }
  }, [t]);
  /** Reads the root and every folder that is open again, past the shared cache. */
  const reload = useCallback(() => {
    invalidateFileListings();
    void loadDir('');
    for (const d of expandedRef.current) void loadDir(d);
  }, [loadDir]);

  // Read when the tab is opened and each time it comes back into view; the window's focus does the same while it is the open tab.
  useEffect(() => {
    if (!active) return;
    reload();
    const onWake = () => { if (document.visibilityState !== 'hidden') reload(); };
    window.addEventListener('focus', onWake);
    document.addEventListener('visibilitychange', onWake);
    return () => { window.removeEventListener('focus', onWake); document.removeEventListener('visibilitychange', onWake); };
  }, [active, reload]);

  const toggle = (path: string) => {
    setFolder(path);
    if (expanded.includes(path)) { setExpanded(expanded.filter((p) => p !== path)); return; }
    setExpanded([...expanded, path]);
    if (!dirs[path] || dirs[path].phase === 'error') void loadDir(path);
  };
  const reveal = (path: string) => {
    // Opens every folder above a path, so the file shows in the tree.
    const parts = folderOf(path).split('/').filter(Boolean);
    const above = parts.map((_, i) => parts.slice(0, i + 1).join('/'));
    setExpanded((cur) => [...new Set([...cur, ...above])]);
    for (const d of above) if (!dirs[d]) void loadDir(d);
    setFolder(folderOf(path));
  };

  const goTo = (to: string | null) => {
    if (to === open) return;
    if (dirty.current) { setLeaveFor({ to }); return; }
    setNotice(''); setOpen(to);
    if (to) reveal(to);
  };

  const known = useMemo(() => [...new Set(Object.values(dirs).flatMap((d) => d.rows.filter((r) => !r.isDir).map((r) => r.path)).concat(open ? [open] : []))], [dirs, open]);
  const listing = Object.values(dirs).some((d) => d.phase === 'loading');

  // ── The tree ─────────────────────────────────────────────────────────────────────────────────
  const needle = filter.normalize('NFC').trim().toLocaleLowerCase();
  const matches = needle ? known.filter((p) => p.normalize('NFC').toLocaleLowerCase().includes(needle)).sort((a, b) => a.localeCompare(b)).slice(0, 100) : [];

  // A plain function, not a component: a component made here would be a new one on every render and lose the keyboard focus.
  const branch = (dir: string, depth: number) => {
    const d = dirs[dir];
    if (!d || (d.phase === 'loading' && d.rows.length === 0)) return <li key="reading" role="status" className="px-2 py-1 text-xs text-fg-subtle" style={{ paddingLeft: `${depth * 0.75 + 0.5}rem` }}>{t('diary.fi.reading')}</li>;
    const limit = shown[dir] ?? CHUNK;
    return (
      <>
        {d.phase === 'error' && (
          <li role="alert" className="flex flex-col items-start gap-1 px-2 py-1 text-xs text-danger" style={{ paddingLeft: `${depth * 0.75 + 0.5}rem` }}>
            <span>{d.error}</span>
            <Button size="sm" variant="outline" onClick={() => void loadDir(dir)}>{t('common.tryAgain')}</Button>
          </li>
        )}
        {d.phase === 'ready' && d.rows.length === 0 && <li className="px-2 py-1 text-xs text-fg-subtle" style={{ paddingLeft: `${depth * 0.75 + 0.5}rem` }}>{dir ? t('diary.fi.folderEmpty') : t('diary.fi.noFiles')}</li>}
        {d.rows.slice(0, limit).map((r) => {
          const isOpenFolder = r.isDir && expanded.includes(r.path);
          return (
            <li key={r.path}>
              <button
                type="button"
                title={r.path}
                aria-expanded={r.isDir ? isOpenFolder : undefined}
                aria-current={!r.isDir && r.path === open ? 'page' : undefined}
                onClick={() => (r.isDir ? toggle(r.path) : goTo(r.path))}
                className={cn('flex h-9 w-full items-center gap-1.5 rounded-md pr-2 text-left text-sm transition-colors duration-instant hover:bg-hover', r.isDir || r.path !== open ? 'text-fg-muted' : 'bg-selected font-medium text-fg')}
                style={{ paddingLeft: `${depth * 0.75 + 0.5}rem` }}
              >
                {r.isDir ? (isOpenFolder ? <ChevronDown className="size-4 shrink-0" aria-hidden /> : <ChevronRight className="size-4 shrink-0" aria-hidden />) : <FileText className="size-4 shrink-0" aria-hidden />}
                {r.isDir && <Folder className="size-4 shrink-0" aria-hidden />}
                <bdi className="truncate">{r.name}</bdi>
              </button>
              {isOpenFolder && <ul className="list-none">{branch(r.path, depth + 1)}</ul>}
            </li>
          );
        })}
        {d.rows.length > limit && (
          <li><Button size="sm" variant="ghost" onClick={() => setShown((s) => ({ ...s, [dir]: limit + CHUNK }))} style={{ marginLeft: `${depth * 0.75 + 0.5}rem` }}>{t('diary.fi.showMore', { count: Math.min(CHUNK, d.rows.length - limit), rest: d.rows.length - limit })}</Button></li>
        )}
      </>
    );
  };

  const runContentSearch = async () => {
    if (!canSearch) return;
    searchAbort.current?.abort();
    const ac = new AbortController();
    searchAbort.current = ac;
    setContentSearch({ phase: 'searching', report: null, error: '' });
    try {
      const report = await searchMarkdownFolder({
        path: '', query, kind: 'text', filters, signal: ac.signal,
        list: (path) => listFiles(path, ac.signal), read: (path) => readFile(path, ac.signal),
      });
      if (live.current && !ac.signal.aborted) setContentSearch({ phase: 'done', report, error: '' });
    } catch (e) {
      if (live.current && !ac.signal.aborted) setContentSearch({ phase: 'error', report: null, error: plainError(e, t('diary.fi.readFolderFailed')) });
    }
  };
  const stopContentSearch = () => {
    searchAbort.current?.abort();
    searchAbort.current = null;
    setContentSearch({ phase: 'idle', report: null, error: '' });
  };
  const root = dirs[''];
  return (
    <div className="flex flex-col gap-4 md:flex-row md:gap-6">
      <nav aria-label={t('diary.fi.navAria')} className={cn('flex min-w-0 flex-col gap-3 md:w-72 md:shrink-0', open && 'max-md:hidden')}>
        <div className="flex flex-wrap gap-2">
          <Button size="sm" onClick={() => setNewOpen(true)}>{t('diary.fi.newFile')}</Button>
          <Button size="sm" variant="outline" onClick={reload}>{t('diary.fi.refresh')}</Button>
          <Button size="sm" variant="outline" onClick={() => setTrashOpen(true)}>{t('diary.fi.trash')}</Button>
          <Button size="sm" variant="outline" onClick={() => setTransferOpen(true)}>{t('diary.fi.importExport')}</Button>
        </div>
        <form className="flex min-w-0 flex-col gap-2" onSubmit={(e) => { e.preventDefault(); void runContentSearch(); }}>
          <label htmlFor="diary-file-filter" className="sr-only">{t('diary.fi.find')}</label>
          <div className="flex items-center gap-2">
            <Input id="diary-file-filter" type="search" className="min-h-touch min-w-0" placeholder={t('diary.fi.find')} value={filter} onChange={(e) => setFilter(e.target.value)} />
            <Button type="button" ref={filterButton} data-diary-filters="" variant={filterCount ? 'secondary' : 'ghost'} size="icon"
              className="min-h-touch min-w-touch" aria-expanded={filtersOpen} aria-controls="diary-file-filters"
              aria-label={t('diary.fi.filters')} onClick={() => setFiltersOpen(!filtersOpen)}>
              <SlidersHorizontal aria-hidden />
              {filterCount > 0 && <span className="text-xs text-brand">{filterCount}</span>}
            </Button>
          </div>
          <div id="diary-file-filters" hidden={!filtersOpen}>
            <div className="flex min-w-0 flex-col gap-2 rounded-lg bg-surface p-3">
              <label className="flex min-w-0 flex-col gap-1 text-xs text-fg-muted">
                {t('diary.fi.hashtag')}
                <Input id="diary-file-tag" className="min-h-touch min-w-0 text-fg" placeholder="#" autoComplete="off" spellCheck={false} maxLength={81}
                  value={filters.tag ?? ''} onChange={(e) => setFilters({ ...filters, tag: e.target.value })} />
              </label>
              <p id="diary-date-hint" className="text-xs text-fg-subtle">{t('diary.fi.dateHint')}</p>
              {(['from', 'to'] as const).map((key) => (
                <label key={key} className="flex min-w-0 flex-wrap items-center justify-between gap-1 text-xs text-fg-muted">
                  {key === 'from' ? t('diary.fi.fromDate') : t('diary.fi.throughDate')}
                  <Input id={`diary-file-${key}`} type="date" className="min-h-touch w-40 min-w-0 max-w-full px-2 text-fg"
                    aria-describedby="diary-date-hint" aria-invalid={reversed} min={key === 'to' ? filters.from : undefined}
                    value={filters[key] ?? ''} onChange={(e) => setFilters({ ...filters, [key]: e.target.value })} />
                </label>
              ))}
              {filterCount > 0 && (
                <Button type="button" variant="ghost" size="sm" data-diary-clear-filters="" className="min-h-touch"
                  onClick={() => { setFilters({}); filterButton.current?.focus(); }}>{t('diary.fi.clearFilters')}</Button>
              )}
            </div>
          </div>
          {reversed && <p role="alert" className="text-xs text-danger">{t('diary.fi.dateOrder')}</p>}
          {(query.length >= 2 || filterCount > 0) && (
            <div className="flex flex-wrap items-center gap-2">
              {contentSearch.phase === 'searching' ? (
                <Button type="button" size="sm" variant="ghost" className="min-h-touch" onClick={stopContentSearch}>{t('diary.fi.stopSearch')}</Button>
              ) : (
                <Button type="submit" size="sm" variant="secondary" data-diary-content-search="" className="min-h-touch" disabled={!canSearch}>{t('diary.fi.searchContents')}</Button>
              )}
              {contentSearch.phase === 'searching' && <span role="status" className="text-xs text-fg-subtle">{t('diary.fi.searchingContents')}</span>}
            </div>
          )}
        </form>
        {contentSearch.phase === 'error' && <p role="alert" className="text-xs text-danger">{contentSearch.error}</p>}
        {contentSearch.phase === 'done' && contentSearch.report && (
          <div data-diary-content-results="" aria-live="polite" className="flex flex-col gap-1 rounded-md bg-surface p-2">
            {contentSearch.report.results.length === 0 ? (
              <p className="text-xs text-fg-subtle">{t('diary.fi.noContentMatch')}</p>
            ) : (
              <ul aria-label={t('diary.fi.contentResultsAria')} className="flex max-h-60 list-none flex-col gap-0.5 overflow-y-auto">
                {contentSearch.report.results.map((hit) => (
                  <li key={hit.path}>
                    <button type="button" data-diary-content-hit={hit.path} onClick={() => goTo(hit.path)} className={cn('flex min-h-touch w-full flex-col items-start rounded-md px-2 py-1 text-left text-xs hover:bg-hover', hit.path === open ? 'bg-selected' : 'text-fg-muted')}>
                      <span className="font-medium text-fg">{hit.path}</span>
                      <span className="line-clamp-2 break-words text-fg-subtle">{hit.snippet}</span>
                    </button>
                  </li>
                ))}
              </ul>
            )}
            {contentSearch.report.partial && <p className="text-xs text-fg-subtle">{t('diary.fi.contentPartial')}</p>}
          </div>
        )}
        {notice && <p role="status" className="text-sm text-fg-muted">{notice}</p>}
        {needle ? (
          <ul className="flex max-h-96 list-none flex-col overflow-y-auto md:max-h-120" aria-label={t('diary.fi.matching')}>
            {matches.length === 0 && <li className="px-2 py-1 text-xs text-fg-subtle">{t('diary.fi.noMatch')}{listing ? ` ${t('diary.fi.stillReading')}` : ''}</li>}
            {matches.map((p) => (
              <li key={p}>
                <button type="button" title={p} onClick={() => goTo(p)} className={cn('flex min-h-9 w-full flex-col items-start justify-center rounded-md px-2 py-1 text-left text-sm hover:bg-hover', p === open ? 'bg-selected' : 'text-fg-muted')}>
                  <span className="text-fg">{p.split('/').pop()}</span>
                  {folderOf(p) && <span className="text-xs text-fg-subtle">{folderOf(p)}</span>}
                </button>
              </li>
            ))}
          </ul>
        ) : (
          <ul className="flex max-h-96 list-none flex-col overflow-y-auto md:max-h-120" aria-label={t('diary.fi.foldersAndFiles')}>
            {branch('', 0)}
          </ul>
        )}
        {root?.phase === 'ready' && <p className="text-xs text-fg-subtle">{t('diary.fi.foldersRead')}</p>}
      </nav>

      <div className={cn('min-w-0 flex-1', open ? '' : 'max-md:hidden')}>
        {open ? (
          <Later><DiaryFileEditor
            key={open}
            userId={userId}
            path={open}
            known={known}
            listing={listing}
            managed={managed}
            onOpen={goTo}
            onDirty={(v) => { dirty.current = v; }}
            onSaved={reload}
            onGone={(p) => { dirty.current = false; setNotice(t('diary.fi.movedToTrash', { path: p })); setOpen(null); reload(); }}
            onMoved={(from, to) => { dirty.current = false; setNotice(t('diary.fi.renamed', { to, from })); setOpen(to); reveal(to); reload(); }}
            onBack={() => goTo(null)}
          /></Later>
        ) : (
          <div className="hidden flex-col gap-2 rounded-lg p-6 text-sm text-fg-subtle md:flex bg-surface">
            <p className="text-fg-muted">{t('diary.fi.pick')}</p>
            <p>{t('diary.fi.dailyEntries')}</p>
          </div>
        )}
      </div>

      <NewFileDialog open={newOpen} onOpenChange={setNewOpen} folder={folder} onCreated={(p) => { reload(); goTo(p); }} />
      <DiaryTrash open={trashOpen} onOpenChange={setTrashOpen} managed={managed} onRestored={reload} />
      <DiaryTransfer open={transferOpen} onOpenChange={setTransferOpen} managed={managed} onImported={reload} />

      <AlertDialog open={leaveFor !== null} onOpenChange={(o) => { if (!o) setLeaveFor(null); }}>
        <AlertDialogContent>
          <AlertDialogHeader>
            <AlertDialogTitle>{t('diary.fi.leaveTitle')}</AlertDialogTitle>
            <AlertDialogDescription>{t('diary.fi.leaveBody')}</AlertDialogDescription>
          </AlertDialogHeader>
          <AlertDialogFooter>
            <AlertDialogCancel>{t('diary.ed.keepEditing')}</AlertDialogCancel>
            <AlertDialogAction onClick={() => { const to = leaveFor?.to ?? null; setLeaveFor(null); dirty.current = false; setNotice(''); setOpen(to); if (to) reveal(to); }}>{t('diary.fi.leaveForNow')}</AlertDialogAction>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>
    </div>
  );
}

/** Makes a new Markdown file at a typed name, inside the folder that was last opened (a slash in the name makes more folders). */
function NewFileDialog({ open, onOpenChange, folder, onCreated }: { open: boolean; onOpenChange: (open: boolean) => void; folder: string; onCreated: (path: string) => void }) {
  const t = useT();
  const [name, setName] = useState('');
  const [error, setError] = useState('');
  const [busy, setBusy] = useState(false);
  const [templates, setTemplates] = useState<{ name: string; path: string }[]>([]);
  const [templatePath, setTemplatePath] = useState('');
  useEffect(() => {
    if (!open) return;
    setName(''); setError(''); setTemplatePath('');
    let active = true;
    listFiles('Templates').then((r) => {
      if (!active) return;
      setTemplates((r.files || []).filter((f) => !f.isDir && f.path.toLowerCase().endsWith('.md')).map((f) => ({ name: f.name, path: f.path })));
    }).catch(() => { if (active) setTemplates([]); });
    return () => { active = false; };
  }, [open]);
  const check = checkNewPath(folder, name);
  const create = async () => {
    if (!check.ok) { setError(check.message); return; }
    setBusy(true); setError('');
    try {
      // Never writes over a file that is already there.
      const there = await readFile(check.path);
      if (there.content !== null) { setError(t('diary.fi.exists')); return; }
      let content = newFileText(check.path);
      if (templatePath) {
        const tpl = await readFile(templatePath);
        if (tpl.content !== null) {
          const title = (check.path.split('/').pop() || check.path).replace(/\.md$/i, '');
          content = fillTemplate(tpl.content, { title });
        }
      }
      await writeFile({ path: check.path, content, version: null });
      onOpenChange(false);
      onCreated(check.path);
    } catch (e) {
      { const f = fileSaveFailure(saveFailure(e)); setError(f.bare ?? f.message); }
    } finally { setBusy(false); }
  };
  return (
    <Dialog open={open} onOpenChange={(o) => { if (!busy) onOpenChange(o); }}>
      <DialogContent>
        <DialogHeader>
          <DialogTitle>{t('diary.fi.newFile')}</DialogTitle>
          <DialogDescription>{folder ? `${t('diary.fi.newDescIn', { folder })} ` : ''}{t('diary.fi.newDesc')}</DialogDescription>
        </DialogHeader>
        <form className="flex flex-col gap-3" onSubmit={(e) => { e.preventDefault(); void create(); }}>
          <label htmlFor="diary-new-name" className="text-sm text-fg">{t('diary.fi.name')}</label>
          <Input id="diary-new-name" value={name} onChange={(e) => { setName(e.target.value); setError(''); }} disabled={busy} placeholder={t('diary.fi.namePlaceholder')} autoFocus />
          {templates.length > 0 && (
            <label className="flex flex-col gap-1 text-sm text-fg">
              {t('diary.fi.template')}
              <select
                data-diary-template-select=""
                value={templatePath}
                disabled={busy}
                onChange={(e) => setTemplatePath(e.target.value)}
                className="h-control phone:min-h-touch rounded-md bg-field px-3 text-sm text-fg focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-brand"
              >
                <option value="">{t('diary.fi.templateBlank')}</option>
                {templates.map((tpl) => <option key={tpl.path} value={tpl.path}>{tpl.name.replace(/\.md$/i, '')}</option>)}
              </select>
            </label>
          )}
          {check.ok && name.trim() && <p className="text-sm text-fg-muted">{t('diary.fi.willSaveAs', { path: check.path })}</p>}
          {!check.ok && name.trim() && <p className="text-sm text-fg-muted">{check.message}</p>}
          {error && <p role="alert" className="text-sm text-danger">{error}</p>}
          <DialogFooter>
            <Button type="button" variant="ghost" disabled={busy} onClick={() => onOpenChange(false)}>{t('common.cancel')}</Button>
            <Button type="submit" disabled={busy || !check.ok}>{busy ? t('diary.fi.making') : t('diary.fi.makeFile')}</Button>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  );
}
