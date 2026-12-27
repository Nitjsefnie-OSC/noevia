import { useEffect, useRef, useState } from 'react';
import { ArrowUp, Check, ChevronRight, FileText, Folder } from 'lucide-react';
import {
  fetchStorage, fetchWorkspace, listStorageFiles, readStorageFile, uploadProjectFile, WORKSPACE_KEY,
  type StorageBrowseEntry, type StorageConnection,
} from '../../shared/api';
import { invalidateCached } from '../../shared/request-cache';
import type { Project } from '../../shared/types';
import { Button } from './ui/button';
import { Dialog, DialogContent, DialogDescription, DialogHeader, DialogTitle } from './ui/dialog';
import { cn } from '../lib/utils';
import { storageProblem } from '../lib/connections-model';
import {
  copyStorageFilesToProject, isSupportedStorageFile, storageFileLengthHint, stripUnsafeNameChars,
  type CopyBatchResult, type PendingUnknownCheck, type ProjectSnapshot, type StoragePickItem, type StorageProjectUploader,
} from '../lib/storage-picker-model';
import { sizeText } from '../lib/upload-words';
import '../i18n/common';
import '../i18n/projects';
import { useT } from '../i18n';

/** Pick single text files from connected storage and copy them into a project.
 *  Read-only on storage: nothing in connected storage is overwritten or deleted.
 *  Adds files one by one via POST /api/projects/:id/upload so concurrent tabs' files are never overwritten or deleted. */
export function StorageFilePicker({
  open,
  project,
  uploadFile = uploadProjectFile,
  loadProject,
  onOpenChange,
  onCopied,
}: {
  open: boolean;
  project: Project;
  uploadFile?: StorageProjectUploader;
  loadProject?: () => Promise<ProjectSnapshot | null>;
  onOpenChange: (open: boolean) => void;
  onCopied: () => Promise<void>;
}) {
  const t = useT();
  const [storage, setStorage] = useState<StorageConnection | null>(null);
  const [storageLoading, setStorageLoading] = useState(false);
  const [storageError, setStorageError] = useState('');
  const [storageAttempt, setStorageAttempt] = useState(0);

  const [path, setPath] = useState('');
  const [entries, setEntries] = useState<StorageBrowseEntry[] | null>(null);
  const [browseError, setBrowseError] = useState('');
  const [browseAttempt, setBrowseAttempt] = useState(0);

  const [selected, setSelected] = useState<Map<string, StoragePickItem>>(() => new Map());
  const [pendingUnknown, setPendingUnknown] = useState<Map<string, PendingUnknownCheck>>(() => new Map());
  const [copying, setCopying] = useState(false);
  const [stopping, setStopping] = useState(false);
  const [progress, setProgress] = useState<{ index: number; total: number; name: string } | null>(null);
  const [result, setResult] = useState<CopyBatchResult | null>(null);
  const copyingRef = useRef(false);
  const abortRef = useRef<AbortController | null>(null);
  const mountedRef = useRef(true);
  const latestProject = useRef(project);
  latestProject.current = project;
  const heading = useRef<HTMLParagraphElement>(null);
  const [moved, setMoved] = useState(false);

  // Abort any in-flight multi-file copy when leaving the page (unmount).
  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
      abortRef.current?.abort();
    };
  }, []);

  // Reset browse and result state cleanly whenever the dialog opens.
  useEffect(() => {
    if (!open) return;
    setPath('');
    setMoved(false);
    setSelected(new Map());
    setPendingUnknown(new Map());
    setResult(null);
    setProgress(null);
    setStopping(false);
    setBrowseError('');
    setEntries(null);
  }, [open]);

  // Check connected storage status when opened (or retried).
  useEffect(() => {
    if (!open) return;
    let live = true;
    setStorageLoading(true);
    setStorageError('');
    fetchStorage()
      .then((conn) => { if (live) setStorage(conn); })
      .catch(() => { if (live) { setStorage(null); setStorageError(t('projects.storageCopy.storageLoadFailed')); } })
      .finally(() => { if (live) setStorageLoading(false); });
    return () => { live = false; };
  }, [open, storageAttempt, t]);

  const canBrowse = !!storage && storage.kind !== 'local' && !!storage.secretConfigured && !storage.secretNeedsReauth;

  // List folders and files for the current path whenever storage is ready.
  useEffect(() => {
    if (!open || !canBrowse) return;
    let live = true;
    setEntries(null);
    setBrowseError('');
    listStorageFiles(path)
      .then((res) => { if (live) setEntries(res.entries || []); })
      .catch((err) => { if (live) setBrowseError(storageProblem(err, 'browse')); });
    return () => { live = false; };
  }, [open, canBrowse, path, browseAttempt]);

  useEffect(() => {
    if (moved) heading.current?.focus();
  }, [path, moved]);

  const navigate = (nextPath: string) => {
    if (copying) return;
    setMoved(true);
    setPath(nextPath);
  };

  const toggle = (entry: StorageBrowseEntry) => {
    if (copying || !isSupportedStorageFile(entry)) return;
    setSelected((prev) => {
      const next = new Map(prev);
      if (next.has(entry.path)) next.delete(entry.path);
      else next.set(entry.path, { path: entry.path, name: entry.name });
      return next;
    });
  };

  const stopCopying = () => {
    if (!copyingRef.current) return;
    setStopping(true);
    abortRef.current?.abort();
  };

  const fetchFreshProject = async (): Promise<ProjectSnapshot | null> => {
    if (loadProject) return loadProject();
    invalidateCached(WORKSPACE_KEY);
    const ws = await fetchWorkspace();
    return ws.projects.find((p) => p.id === latestProject.current.id) ?? null;
  };

  const copySelected = async () => {
    if (copyingRef.current || selected.size === 0) return;
    copyingRef.current = true;
    const controller = new AbortController();
    abortRef.current = controller;
    setCopying(true);
    setStopping(false);
    setResult(null);
    const items = [...selected.values()];
    try {
      const outcome = await copyStorageFilesToProject({
        project: latestProject.current,
        selected: items,
        readFile: readStorageFile,
        uploadFile,
        loadProject: fetchFreshProject,
        pendingChecks: pendingUnknown,
        onProgress: (index, total, name) => {
          if (mountedRef.current) setProgress({ index, total, name });
        },
        signal: controller.signal,
      });
      if (mountedRef.current) {
        setResult(outcome);
        setPendingUnknown((prev) => {
          const next = new Map(prev);
          for (const c of outcome.copied) next.delete(c.path);
          for (const f of outcome.notCopied) next.delete(f.path);
          for (const u of outcome.unknown) next.set(u.path, u.pending);
          return next;
        });
        if (outcome.copied.length > 0) {
          const donePaths = new Set(outcome.copied.map((c) => c.path));
          setSelected((prev) => {
            const next = new Map(prev);
            for (const p of donePaths) next.delete(p);
            return next;
          });
        }
      }
      if (outcome.copied.length > 0 || outcome.unknown.length > 0) {
        await onCopied();
      }
    } finally {
      if (abortRef.current === controller) abortRef.current = null;
      copyingRef.current = false;
      if (mountedRef.current) {
        setCopying(false);
        setStopping(false);
        setProgress(null);
      }
    }
  };

  const segments = path ? path.split('/').filter(Boolean) : [];
  const parentPath = segments.length > 1 ? segments.slice(0, -1).join('/') : '';
  const dirs = (entries ?? []).filter((e) => e.isDir);
  const files = (entries ?? []).filter((e) => !e.isDir);
  const selectedCount = selected.size;
  const retryablePaths = new Set([
    ...(result?.notCopied.map((item) => item.path) ?? []),
    ...(result?.unknown.map((item) => item.path) ?? []),
  ]);
  const retryingPending = !copying && !!result && selectedCount > 0 && retryablePaths.size > 0
    && [...selected.keys()].every((p) => retryablePaths.has(p));

  return (
    <Dialog open={open} onOpenChange={(next) => { if (!copying) onOpenChange(next); }}>
      <DialogContent data-storage-file-picker="" className="max-w-lg">
        <DialogHeader>
          <DialogTitle>{t('projects.storageCopy.title')}</DialogTitle>
          <DialogDescription>{t('projects.storageCopy.hint')}</DialogDescription>
        </DialogHeader>

        <div className="flex min-w-0 flex-col gap-3">
          {storageLoading && (
            <p role="status" className="text-xs text-fg-subtle">{t('projects.storageCopy.checking')}</p>
          )}

          {!storageLoading && storageError && (
            <div role="alert" className="flex flex-col gap-2">
              <p className="text-xs text-danger">{storageError}</p>
              <Button type="button" variant="outline" size="sm" className="self-start phone:min-h-touch" onClick={() => setStorageAttempt((n) => n + 1)}>
                {t('common.tryAgain')}
              </Button>
            </div>
          )}

          {!storageLoading && !storageError && storage?.kind === 'local' && (
            <p data-storage-copy-local="" className="text-sm text-fg-muted">{t('projects.storageCopy.noExternal')}</p>
          )}

          {!storageLoading && !storageError && storage && storage.kind !== 'local' && !canBrowse && (
            <p data-storage-copy-reauth="" role="alert" className="text-sm text-warning">{t('projects.storageCopy.needsSignIn')}</p>
          )}

          {canBrowse && (
            <>
              <div className="flex min-w-0 flex-wrap items-center gap-1.5 rounded-md bg-field px-2.5 py-1.5">
                {path && (
                  <Button
                    type="button"
                    variant="ghost"
                    size="icon"
                    className="-ml-1 shrink-0 phone:min-h-touch phone:min-w-touch"
                    aria-label={t('projects.storageCopy.up')}
                    disabled={copying}
                    onClick={() => navigate(parentPath)}
                  >
                    <ArrowUp className="size-4" aria-hidden strokeWidth={1.75} />
                  </Button>
                )}
                <p
                  ref={heading}
                  tabIndex={-1}
                  data-storage-copy-path={path}
                  className="min-w-0 flex-1 text-xs text-fg-muted outline-none focus-visible:ring-2 focus-visible:ring-ring"
                >
                  {path ? (
                    <button
                      type="button"
                      disabled={copying}
                      onClick={() => navigate('')}
                      className="rounded-sm px-1 py-0.5 text-left text-brand hover:underline phone:min-h-touch"
                    >
                      {t('projects.storageCopy.root')}
                    </button>
                  ) : (
                    <span className="inline-block px-1 py-1 font-medium text-fg">{t('projects.storageCopy.root')}</span>
                  )}
                  {segments.map((seg, i) => {
                    const target = segments.slice(0, i + 1).join('/');
                    const last = i === segments.length - 1;
                    const safeSeg = stripUnsafeNameChars(seg) || seg;
                    return (
                      <span key={target} className="inline-flex max-w-full items-center">
                        <span aria-hidden className="px-0.5 text-fg-subtle">/</span>
                        {last ? (
                          <span className="max-w-full px-1 py-1 font-medium text-fg wrap-anywhere"><bdi>{safeSeg}</bdi></span>
                        ) : (
                          <button
                            type="button"
                            disabled={copying}
                            onClick={() => navigate(target)}
                            className="max-w-full rounded-sm px-1 py-0.5 text-left text-brand hover:underline wrap-anywhere phone:min-h-touch"
                          >
                            <bdi>{safeSeg}</bdi>
                          </button>
                        )}
                      </span>
                    );
                  })}
                </p>
              </div>

              {entries === null && !browseError && (
                <p role="status" className="text-xs text-fg-subtle">{t('projects.storageCopy.loading')}</p>
              )}

              {browseError && (
                <div role="alert" className="flex flex-col gap-2">
                  <p className="text-xs text-danger">{browseError}</p>
                  <Button type="button" variant="outline" size="sm" className="self-start phone:min-h-touch" onClick={() => setBrowseAttempt((n) => n + 1)}>
                    {t('common.tryAgain')}
                  </Button>
                </div>
              )}

              {entries !== null && !browseError && dirs.length === 0 && files.length === 0 && (
                <p role="status" className="text-xs text-fg-subtle">{t('projects.storageCopy.empty')}</p>
              )}

              {entries !== null && !browseError && (dirs.length > 0 || files.length > 0) && (
                <div className={cn('flex flex-col gap-1 overflow-y-auto pr-0.5', result ? 'max-h-36 sm:max-h-52' : 'max-h-56 sm:max-h-72')}>
                  {dirs.length > 0 && (
                    <ul aria-label={t('projects.storageCopy.foldersAria')} className="flex flex-col gap-0.5">
                      {dirs.map((dir) => (
                        <li key={dir.path}>
                          <button
                            type="button"
                            data-storage-copy-dir={dir.path}
                            disabled={copying}
                            onClick={() => navigate(dir.path)}
                            className="flex min-h-touch w-full min-w-0 items-center gap-2 rounded-md px-2 py-1.5 text-left text-sm text-fg outline-none hover:bg-hover focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring disabled:opacity-50"
                          >
                            <Folder className="size-4 shrink-0 text-fg-subtle" aria-hidden strokeWidth={1.75} />
                            <span className="min-w-0 flex-1 text-left wrap-anywhere"><bdi>{stripUnsafeNameChars(dir.name) || dir.name}</bdi></span>
                            <ChevronRight className="size-4 shrink-0 text-fg-subtle" aria-hidden strokeWidth={1.75} />
                          </button>
                        </li>
                      ))}
                    </ul>
                  )}

                  {files.length > 0 && (
                    <ul aria-label={t('projects.storageCopy.filesAria')} className="flex flex-col gap-0.5">
                      {files.map((file) => {
                        const supported = isSupportedStorageFile(file);
                        const checked = selected.has(file.path);
                        const lengthHint = supported ? storageFileLengthHint(file) : 'none';
                        const safeName = stripUnsafeNameChars(file.name) || file.name;
                        const lengthText = lengthHint === 'truncated'
                          ? t('projects.storageCopy.longFileHint')
                          : lengthHint === 'maybe'
                            ? t('projects.storageCopy.maybeLongFileHint')
                            : '';
                        return (
                          <li key={file.path}>
                            <button
                              type="button"
                              role="checkbox"
                              aria-checked={checked}
                              aria-disabled={!supported || copying}
                              disabled={!supported || copying}
                              data-storage-copy-file={file.path}
                              onClick={() => toggle(file)}
                              className={cn(
                                'flex min-h-touch w-full min-w-0 items-center gap-2.5 rounded-md px-2 py-1.5 text-left text-sm outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring',
                                supported ? 'text-fg hover:bg-hover' : 'text-fg-subtle opacity-70',
                                checked && 'bg-selected',
                              )}
                            >
                              <span
                                aria-hidden
                                className={cn(
                                  'flex size-4 shrink-0 items-center justify-center rounded-sm transition-colors duration-fast',
                                  supported
                                    ? (checked ? 'bg-brand text-brand-fg' : 'bg-selected')
                                    : 'bg-field opacity-45',
                                )}
                              >
                                {checked && <Check className="size-3" strokeWidth={2.5} />}
                              </span>
                              <FileText className="size-4 shrink-0 text-fg-subtle" aria-hidden strokeWidth={1.75} />
                              <span className="flex min-w-0 flex-1 flex-col text-left">
                                <span className="wrap-anywhere"><bdi>{safeName}</bdi></span>
                                <span className="flex flex-wrap items-center gap-x-1.5 text-xs text-fg-subtle">
                                  {supported ? (
                                    <>
                                      {file.size != null && <span>{sizeText(file.size)}</span>}
                                      {lengthText && (
                                        <span data-storage-copy-long={lengthHint} className="text-warning">
                                          {file.size != null ? `· ${lengthText}` : lengthText}
                                        </span>
                                      )}
                                    </>
                                  ) : (
                                    <span>{t('projects.storageCopy.textOnly')}</span>
                                  )}
                                </span>
                              </span>
                            </button>
                          </li>
                        );
                      })}
                    </ul>
                  )}
                </div>
              )}

              {copying && progress && (
                <p role="status" className="text-xs text-fg-muted wrap-anywhere">
                  {t('projects.storageCopy.copyingOne', {
                    current: progress.index + 1,
                    total: progress.total,
                    name: progress.name,
                  })}
                </p>
              )}

              {result && (
                <div
                  data-storage-copy-result=""
                  role={result.notCopied.length > 0 || result.unknown.length > 0 ? 'alert' : 'status'}
                  className="flex min-w-0 flex-col gap-2.5 rounded-lg bg-field p-3 text-xs"
                >
                  {result.stopped && (
                    <p data-storage-copy-stopped="" className="font-medium text-warning">
                      {t('projects.storageCopy.stoppedNote')}
                    </p>
                  )}
                  {result.copied.length > 0 && (
                    <div data-storage-copy-in="" className={cn('flex min-w-0 flex-col gap-1.5', result.stopped && 'border-t border-border pt-2')}>
                      <span className="font-medium text-fg">{t.plural('projects.storageCopy.copiedHeading', result.copied.length)}</span>
                      <ul className="flex flex-col gap-1.5">
                        {result.copied.map((item) => (
                          <li key={item.path} className="flex min-w-0 flex-col text-left text-fg-muted">
                            <span className="text-fg wrap-anywhere"><bdi>{item.savedName}</bdi></span>
                            {item.renamed && <span>{t('projects.storageCopy.renamedNote', { original: item.originalName })}</span>}
                            {item.truncated && <span className="text-warning">{t('projects.storageCopy.truncatedNote')}</span>}
                          </li>
                        ))}
                      </ul>
                    </div>
                  )}
                  {result.unknown.length > 0 && (
                    <div
                      data-storage-copy-unknown=""
                      className={cn('flex min-w-0 flex-col gap-1.5', (result.copied.length > 0 || result.stopped) && 'border-t border-border pt-2')}
                    >
                      <span className="font-medium text-warning">{t.plural('projects.storageCopy.unknownHeading', result.unknown.length)}</span>
                      <ul className="flex flex-col gap-1.5">
                        {result.unknown.map((item) => (
                          <li key={item.path} className="flex min-w-0 flex-col text-left text-fg-muted">
                            <span className="text-fg wrap-anywhere"><bdi>{item.originalName}</bdi></span>
                            <span className="text-warning wrap-anywhere">{item.reason}</span>
                          </li>
                        ))}
                      </ul>
                    </div>
                  )}
                  {result.notCopied.length > 0 && (
                    <div
                      data-storage-copy-failed=""
                      className={cn('flex min-w-0 flex-col gap-1.5', (result.copied.length > 0 || result.unknown.length > 0 || result.stopped) && 'border-t border-border pt-2')}
                    >
                      <span className="font-medium text-danger">{t.plural('projects.storageCopy.failedHeading', result.notCopied.length)}</span>
                      {result.batchError && (
                        <p data-storage-copy-batch-error="" className="text-danger wrap-anywhere">{result.batchError}</p>
                      )}
                      <ul className="flex flex-col gap-1.5">
                        {result.notCopied.map((item) => (
                          <li key={item.path} className="flex min-w-0 flex-col text-left text-fg-muted">
                            <span className="text-fg wrap-anywhere"><bdi>{item.originalName}</bdi></span>
                            {item.reason !== result.batchError && (
                              <span className="text-danger wrap-anywhere">{item.reason}</span>
                            )}
                          </li>
                        ))}
                      </ul>
                    </div>
                  )}
                </div>
              )}
            </>
          )}

          <div className="sticky -bottom-6 -mx-6 -mb-6 flex flex-wrap items-center justify-between gap-2 border-t border-border bg-popover px-6 pt-3 pb-5">
            <span className="text-xs text-fg-subtle">
              {selectedCount > 0 ? t.plural('projects.storageCopy.selectedCount', selectedCount) : ''}
            </span>
            <div className="flex flex-wrap items-center gap-2">
              {copying ? (
                <Button
                  type="button"
                  variant="outline"
                  size="sm"
                  className="phone:min-h-touch"
                  data-storage-copy-stop=""
                  disabled={stopping}
                  onClick={stopCopying}
                >
                  {stopping ? t('projects.storageCopy.stoppingBtn') : t('projects.storageCopy.stopBtn')}
                </Button>
              ) : (
                <Button
                  type="button"
                  variant="outline"
                  size="sm"
                  className="phone:min-h-touch"
                  data-storage-copy-close=""
                  onClick={() => onOpenChange(false)}
                >
                  {result ? t('common.done') : t('common.cancel')}
                </Button>
              )}
              {canBrowse && (
                <Button
                  type="button"
                  variant="brand"
                  size="sm"
                  className="phone:min-h-touch"
                  data-storage-copy-submit=""
                  disabled={copying || selectedCount === 0}
                  onClick={() => void copySelected()}
                >
                  {copying
                    ? t('projects.storageCopy.copyingBtn')
                    : retryingPending
                      ? t('common.tryAgain')
                      : selectedCount > 0
                        ? t.plural('projects.storageCopy.copyAction', selectedCount)
                        : t('projects.storageCopy.copyEmptyBtn')}
                </Button>
              )}
            </div>
          </div>
        </div>
      </DialogContent>
    </Dialog>
  );
}
