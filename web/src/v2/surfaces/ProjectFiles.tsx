import { useEffect, useRef, useState, type DragEvent, type RefObject } from 'react';
import { ArrowLeft, Download, FileText, Folder, FolderPlus, FolderUp, HardDrive, Image as ImageIcon, RefreshCw, Upload, X } from 'lucide-react';
import { cn } from '../lib/utils';
import { plainError } from '../lib/errors';
import { uploadLimitsNote, deleteCopy, fileRows, folderLimitsNote, skipText, type FileRow } from '../lib/projects-model';
import { realUploadApi, useProjectUploads, type UploadApi } from '../data/project-uploads';
import { Button } from '../components/ui/button';
import { Badge } from '../components/ui/badge';
import { Card, CardHeader, CardTitle } from '../components/ui/card';
import { Dialog, DialogContent, DialogHeader, DialogTitle } from '../components/ui/dialog';
import {
  AlertDialog, AlertDialogAction, AlertDialogCancel, AlertDialogContent, AlertDialogDescription, AlertDialogFooter, AlertDialogHeader, AlertDialogTitle,
} from '../components/ui/alert-dialog';
import { useWorkspace } from '../data/workspace';
import { deleteProjectFile, deleteProjectImage, fetchStorage, listStorageFiles, saveProjectConfig, syncProjectSources, type StorageBrowseEntry, type StorageConnection } from '../../shared/api';
import { filesAfterRemoval } from '../../shared/project-files';
import { dragHasFiles, fromDrop, fromInput } from '../../shared/folder-import';
import type { Project } from '../../shared/types';
import '../i18n/common';
import '../i18n/account';
import { useHashParts } from '../shell/routes';
import '../i18n/projects';
import { useT } from '../i18n';

import { FilePreview, canPreview } from '../components/FilePreview';
import { NewFolderControl } from '../components/NewFolderControl';
import { StorageFilePicker } from '../components/StorageFilePicker';
import { stripUnsafeNameChars } from '../lib/storage-picker-model';

export { UploadList } from '../components/UploadList';
import { UploadList } from '../components/UploadList';

function FileLine({ row, onAsk, onView, busy, skill }: { row: FileRow; onAsk: (r: FileRow) => void; onView: (r: FileRow) => void; busy: boolean; skill?: boolean }) {
  const t = useT();
  const Icon = row.kind === 'image' ? ImageIcon : FileText;
  // A hidden word, not an aria-label: the button's name keeps the file's status.
  const words = (prefix?: string) => (
    <>
      {prefix && <span className="sr-only">{prefix} </span>}
      {/* Whole, over more lines if need be: two files can differ in the last letters only ("notes (2).txt"). */}
      <bdi className="wrap-anywhere" title={row.name} data-file-name="">{row.name}</bdi>
      <span className="truncate text-xs text-fg-subtle">{skill && !row.unreadable ? t('projects.files.skillFile') : row.status}</span>
    </>
  );
  return (
    <li className="flex items-center gap-2 border-t border-border py-2 text-sm first:border-t-0">
      {row.imageSrc
        ? <img src={row.imageSrc} alt="" loading="lazy" className="size-8 shrink-0 rounded-sm object-cover bg-field" />
        : <Icon className="size-4 shrink-0 text-fg-subtle" strokeWidth={1.75} />}
      {canPreview(row)
        ? <button type="button" data-file-preview="" onClick={() => onView(row)} className="relative flex min-w-0 flex-1 flex-col justify-center rounded-sm text-left hover:bg-hover phone:min-h-touch">{words(t('projects.files.previewPrefix'))}</button>
        : <span className="flex min-w-0 flex-1 flex-col">{words()}</span>}
      {row.originalHref && <Button asChild variant="ghost" size="icon-sm"><a href={row.originalHref} download aria-label={t('projects.files.download', { label: row.label })}><Download /></a></Button>}
      {row.action !== 'none'
        ? <Button variant="ghost" size="sm" disabled={busy} aria-label={t(row.action === 'delete' ? 'projects.files.deleteLabel' : 'projects.files.removeLabel', { label: row.label })} onClick={() => onAsk(row)}>{row.action === 'delete' ? t('common.delete') : t('common.remove')}</Button>
        : <span className="text-xs text-fg-subtle">{t('projects.files.linked')}</span>}
    </li>
  );
}

/** The project's files: add (button or drop), see what was read, and delete behind a confirm. */
export function FilesCard({ project, api = realUploadApi, skillFiles = [] }: { project: Project; api?: UploadApi; skillFiles?: readonly string[] }) {
  const t = useT();
  const { refresh } = useWorkspace();
  const uploads = useProjectUploads(project, refresh, api);
  const input = useRef<HTMLInputElement>(null);
  const folderInput = useRef<HTMLInputElement>(null);
  const [over, setOver] = useState(false);
  const [asking, setAsking] = useState<FileRow | null>(null);
  const [removing, setRemoving] = useState(false);
  const [viewing, setViewing] = useState<FileRow | null>(null);
  const [pickingStorage, setPickingStorage] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const { rows, readable, unreadable } = fileRows(project);
  const normal = rows.filter((r) => !r.unreadable);
  const kept = rows.filter((r) => r.unreadable);
  // `#/projects/<id>/file/<name>` (the search box) is this page with that file open; closing it leaves the page itself.
  const [at, section, name] = useHashParts();
  const asked = at === project.id && section === 'file' ? name ?? '' : null;
  const linked = asked === null ? null : rows.find((r) => r.kind === 'file' && r.path === asked) ?? null;
  const card = useRef<HTMLDivElement>(null);
  const plainAddress = () => { window.location.replace(`#/projects/${encodeURIComponent(project.id)}`); };
  useEffect(() => {
    if (asked === null || (linked && canPreview(linked))) return;
    // Nothing of it can be shown (it holds no text, or it is gone): the project's files are.
    card.current?.scrollIntoView({ block: 'start' });
    plainAddress();
  }, [asked, linked]); // eslint-disable-line react-hooks/exhaustive-deps -- plainAddress only reads the project

  const onDrop = (e: DragEvent<HTMLDivElement>) => {
    if (!dragHasFiles(e)) return;
    e.preventDefault(); setOver(false);
    if (uploads.busy) return;
    // A dropped folder is walked (every subfolder); loose files go in as they are.
    const hasFolder = Array.from(e.dataTransfer.items || []).some((item) => (item as DataTransferItem & { webkitGetAsEntry?: () => { isDirectory: boolean } | null }).webkitGetAsEntry?.()?.isDirectory);
    if (!hasFolder) { void uploads.addFiles(Array.from(e.dataTransfer.files)); return; }
    void fromDrop(e.dataTransfer.items).then(({ files, skipped }) => uploads.addFolder(files, skipped));
  };
  const confirmRemove = async () => {
    const row = asking;
    if (!row) return;
    setRemoving(true); setError(null);
    try {
      if (row.kind === 'image') await deleteProjectImage(project.id, row.path);
      else if (row.action === 'delete') await deleteProjectFile(project.id, row.path);
      else await saveProjectConfig(project.id, { files: filesAfterRemoval(project.files, row.path) });
      await refresh();
    } catch (e) { setError(plainError(e, t(row.action === 'delete' ? 'projects.files.deleteFailed' : 'projects.files.removeFailed', { label: row.label }))); }
    finally { setRemoving(false); setAsking(null); }
  };
  const copy = asking ? deleteCopy(asking) : null;

  return (
    <Card
      ref={card}
      data-drop={over || undefined}
      className={cn(over && 'bg-hover ring-2 ring-brand')}
      onDragOver={(e) => { if (!dragHasFiles(e)) return; e.preventDefault(); e.dataTransfer.dropEffect = uploads.busy ? 'none' : 'copy'; if (!over) setOver(true); }}
      onDragLeave={(e) => { if (!e.currentTarget.contains(e.relatedTarget as Node | null)) setOver(false); }}
      onDrop={onDrop}
    >
      <CardHeader className="flex-wrap">
        <CardTitle>{t('projects.files.title')}</CardTitle>
        <span className="flex flex-wrap items-center gap-2">
          {readable > 0 && <Badge variant="outline">{readable}</Badge>}
          <Button size="sm" variant="secondary" className="phone:min-h-touch" disabled={uploads.busy} onClick={() => input.current?.click()}><Upload /> {uploads.busy ? t('projects.files.addingBtn') : t('projects.files.add')}</Button>
          <Button size="sm" variant="secondary" className="phone:min-h-touch" disabled={uploads.busy} onClick={() => folderInput.current?.click()}><FolderUp /> {t('projects.files.addFolder')}</Button>
          <Button size="sm" variant="secondary" className="phone:min-h-touch" data-storage-file-pick="" disabled={uploads.busy} onClick={() => setPickingStorage(true)}><HardDrive /> {t('projects.storageCopy.openBtn')}</Button>
        </span>
      </CardHeader>
      <input ref={input} type="file" multiple hidden aria-label={t('projects.files.chooseFiles')} onChange={(e) => { const chosen = Array.from(e.target.files || []); e.target.value = ''; void uploads.addFiles(chosen); }} />
      <input ref={(el) => { folderInput.current = el; if (el) { el.setAttribute('webkitdirectory', ''); el.setAttribute('directory', ''); } }} type="file" multiple hidden aria-label={t('projects.files.chooseFolder')}
        onChange={(e) => { const items = fromInput(e.target.files); e.target.value = ''; void uploads.addFolder(items); }} />
      <p className="text-xs text-fg-subtle">{over ? t('projects.files.drop') : `${t('projects.files.dropHint')} ${uploadLimitsNote()}`}</p>
      <p className="text-xs text-fg-subtle">{folderLimitsNote(uploads.folder?.limits)}</p>
      <UploadList rows={uploads.rows} onClear={uploads.clear} />
      {uploads.folderError && <p role="alert" className="text-sm text-danger">{uploads.folderError}</p>}
      {uploads.folder && !uploads.busy && (
        <div className="flex flex-col gap-1 rounded-md px-3 py-2 text-sm bg-field" role="status" aria-label={t('projects.files.folderResult')}>
          <span>{uploads.folderNote}</span>
          {uploads.folder.skipped.length > 0 && (
            <details>
              <summary className="cursor-pointer text-xs text-fg-muted">{t('projects.files.leftOut', { count: uploads.folder.skipped.length })}</summary>
              <ul className="flex flex-col gap-1 pt-1">
                {uploads.folder.skipped.map((s, i) => (
                  <li key={`${s.path}-${i}`} className="flex flex-col text-xs">
                    <span className="break-words">{s.count ? `${s.path} (${t.plural('projects.files.fileCount', s.count)})` : s.path}</span>
                    <span className="text-fg-subtle">{skipText(s, uploads.folder?.limits)}</span>
                  </li>
                ))}
              </ul>
            </details>
          )}
        </div>
      )}
      {error && <p role="alert" className="text-sm text-danger">{error}</p>}
      {rows.length === 0 && uploads.rows.length === 0 && !uploads.folder && <span className="text-sm text-fg-subtle">{t('projects.files.none')}</span>}
      {normal.length > 0 && <ul aria-label={t('projects.files.projectFiles')} className="flex flex-col">{normal.map((r) => <FileLine key={r.key} row={r} busy={removing} onAsk={setAsking} onView={setViewing} skill={skillFiles.includes(r.path)} />)}</ul>}
      {kept.length > 0 && (
        <div className="flex flex-col gap-1">
          <span className="text-xs font-medium text-fg-muted">{t('projects.files.keptUnread', { count: unreadable })}</span>
          <p className="text-xs text-fg-subtle">{t('projects.files.keptUnreadHint')}</p>
          <ul aria-label={t('projects.files.unreadableList')} className="flex flex-col">{kept.map((r) => <FileLine key={r.key} row={r} busy={removing} onAsk={setAsking} onView={setViewing} />)}</ul>
        </div>
      )}
      <LinkedFoldersSection project={project} onChanged={refresh} />
      <StorageFilePicker open={pickingStorage} project={project} uploadFile={api.upload} onOpenChange={setPickingStorage} onCopied={refresh} />
      <FilePreview projectId={project.id} row={viewing ?? (linked && canPreview(linked) ? linked : null)} onClose={() => { setViewing(null); if (asked !== null) plainAddress(); }} />
      <AlertDialog open={!!asking} onOpenChange={(o) => { if (!o && !removing) setAsking(null); }}>
        <AlertDialogContent>
          <AlertDialogHeader><AlertDialogTitle>{copy?.title}</AlertDialogTitle><AlertDialogDescription>{copy?.body}</AlertDialogDescription></AlertDialogHeader>
          <AlertDialogFooter>
            <AlertDialogCancel>{t('common.cancel')}</AlertDialogCancel>
            <AlertDialogAction onClick={(e) => { e.preventDefault(); void confirmRemove(); }}>{copy?.button}</AlertDialogAction>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>
    </Card>
  );
}


const MAX_LINKED_FOLDERS = 10;

/** D6: view, browse/link, remove, and refresh storage folders linked to this project (POST /api/projects/:id/config sourceFolders + GET /api/integrations/storage/files + POST .../sources/sync). */
function LinkedFoldersSection({ project, onChanged }: { project: Project; onChanged: () => Promise<void> }) {
  const t = useT();
  const folders = project.sourceFolders ?? [];
  const [busy, setBusy] = useState(false);
  const [syncing, setSyncing] = useState(false);
  const [err, setErr] = useState<string | null>(null);
  const [pickerOpen, setPickerOpen] = useState(false);
  const [browsePath, setBrowsePath] = useState('');
  const [entries, setEntries] = useState<StorageBrowseEntry[]>([]);
  const [loadingBrowse, setLoadingBrowse] = useState(false);
  const [browseErr, setBrowseErr] = useState<string | null>(null);
  const [storageKind, setStorageKind] = useState<StorageConnection['kind'] | null>(null);
  const [folderNote, setFolderNote] = useState('');

  const loadFolder = async (nextPath: string, keepNote = false) => {
    setLoadingBrowse(true);
    setBrowseErr(null);
    if (!keepNote) setFolderNote('');
    setBrowsePath(nextPath);
    try {
      const res = await listStorageFiles(nextPath);
      setEntries((res.entries || []).filter((e) => e.isDir));
    } catch (e) {
      setEntries([]);
      setBrowseErr(plainError(e, t('projects.files.linkedBrowseFailed')));
    } finally {
      setLoadingBrowse(false);
    }
  };

  const openPicker = () => {
    setPickerOpen(true);
    setFolderNote('');
    setStorageKind(null);
    void fetchStorage().then((c) => setStorageKind(c.kind)).catch(() => setStorageKind(null));
    void loadFolder('');
  };

  const linkFolder = async (folderPath: string) => {
    const clean = folderPath.trim().replace(/^\/+|\/+$/g, '');
    if (!clean || folders.includes(clean) || folders.length >= MAX_LINKED_FOLDERS || busy) return;
    setBusy(true);
    setErr(null);
    try {
      const next = [...folders, clean].slice(0, MAX_LINKED_FOLDERS);
      await saveProjectConfig(project.id, { sourceFolders: next });
      await syncProjectSources(project.id, { storageRetry: true }).catch(() => undefined);
      await onChanged();
      setPickerOpen(false);
    } catch (e) {
      setErr(plainError(e, t('projects.files.linkedSaveFailed')));
    } finally {
      setBusy(false);
    }
  };

  const removeFolder = async (folderPath: string) => {
    if (busy) return;
    setBusy(true);
    setErr(null);
    try {
      const next = folders.filter((f) => f !== folderPath);
      await saveProjectConfig(project.id, { sourceFolders: next });
      await onChanged();
    } catch (e) {
      setErr(plainError(e, t('projects.files.linkedSaveFailed')));
    } finally {
      setBusy(false);
    }
  };

  const refreshFromStorage = async () => {
    if (syncing || folders.length === 0) return;
    setSyncing(true);
    setErr(null);
    try {
      await syncProjectSources(project.id, { storageRetry: true });
      await onChanged();
    } catch (e) {
      setErr(plainError(e, t('projects.files.linkedSyncFailed')));
    } finally {
      setSyncing(false);
    }
  };

  const parentPath = browsePath.includes('/') ? browsePath.slice(0, browsePath.lastIndexOf('/')) : '';

  return (
    <div data-project-linked-folders className="flex flex-col gap-2 border-t border-border pt-3">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <span className="text-xs font-medium text-fg-muted">{t('projects.files.linkedTitle')}</span>
        <div className="flex flex-wrap items-center gap-1.5">
          {folders.length > 0 && (
            <Button variant="ghost" size="sm" data-linked-folder-sync disabled={syncing || busy} onClick={() => void refreshFromStorage()}>
              <RefreshCw className={cn('size-3.5', syncing && 'motion-safe:animate-spin')} strokeWidth={1.75} />
              {syncing ? t('projects.files.linkedSyncing') : t('projects.files.linkedRefresh')}
            </Button>
          )}
          <Button variant="ghost" size="sm" data-linked-folder-add disabled={busy || folders.length >= MAX_LINKED_FOLDERS} onClick={openPicker}>
            <FolderPlus className="size-3.5" strokeWidth={1.75} />
            {t('projects.files.linkedAdd')}
          </Button>
        </div>
      </div>
      {err && <p role="alert" className="text-xs text-danger">{err}</p>}
      {folders.length > 0 ? (
        <ul className="flex flex-col gap-1">
          {folders.map((f) => (
            <li key={f} className="flex items-center justify-between gap-2 rounded-md bg-field/60 px-2.5 py-1.5 text-sm">
              <span className="flex min-w-0 items-center gap-2">
                <Folder className="size-4 shrink-0 text-fg-subtle" strokeWidth={1.75} />
                <span className="truncate">{f}</span>
              </span>
              <Button
                variant="ghost"
                size="sm"
                data-linked-folder-remove={f}
                aria-label={t('projects.files.linkedRemoveAria', { folder: f })}
                disabled={busy}
                onClick={() => void removeFolder(f)}
              >
                <X className="size-3.5" strokeWidth={1.75} />
              </Button>
            </li>
          ))}
        </ul>
      ) : (
        <p className="text-xs text-fg-subtle">{t('projects.files.linkedEmpty')}</p>
      )}
      <Dialog open={pickerOpen} onOpenChange={(o) => { if (!busy) setPickerOpen(o); }}>
        <DialogContent className="max-w-md" onEscapeKeyDown={(e) => { if ((e.target as HTMLElement | null)?.closest('[data-new-folder-form]')) e.preventDefault(); }}>
          <DialogHeader>
            <DialogTitle>{t('projects.files.linkedPickerTitle')}</DialogTitle>
          </DialogHeader>
          <div className="flex min-w-0 flex-col gap-3">
            <div className="flex flex-wrap items-center justify-between gap-2 text-xs text-fg-subtle">
              <bdi className="min-w-0 flex-1 wrap-anywhere">{browsePath || '/'}</bdi>
              <div className="flex flex-wrap items-center gap-1.5">
                {browsePath && (
                  <Button variant="ghost" size="sm" className="phone:min-h-touch" onClick={() => void loadFolder(parentPath)} disabled={loadingBrowse}>
                    <ArrowLeft className="size-3.5" strokeWidth={1.75} />
                    {t('projects.files.linkedUp')}
                  </Button>
                )}
                {browsePath && !folders.includes(browsePath) && (
                  <Button size="sm" className="phone:min-h-touch" data-browse-link={browsePath} disabled={busy} onClick={() => void linkFolder(browsePath)}>
                    {t('projects.files.linkedUseThis')}
                  </Button>
                )}
              </div>
            </div>
            {loadingBrowse && <p className="text-xs text-fg-subtle">{t('projects.files.linkedLoading')}</p>}
            {browseErr && <p role="alert" className="text-xs text-danger">{browseErr}</p>}
            {!loadingBrowse && !browseErr && entries.length === 0 && (
              <p className="text-xs text-fg-subtle">{t('projects.files.linkedNoSubfolders')}</p>
            )}
            {!loadingBrowse && entries.length > 0 && (
              <ul className="flex max-h-64 flex-col gap-1 overflow-y-auto">
                {entries.map((entry) => {
                  const already = folders.includes(entry.path);
                  return (
                    <li key={entry.path} className="flex min-w-0 items-center justify-between gap-2 rounded-md px-2 py-1 hover:bg-hover">
                      <button type="button" onClick={() => void loadFolder(entry.path)} className="flex min-h-touch min-w-0 flex-1 items-center gap-2 text-left text-sm">
                        <Folder className="size-4 shrink-0 text-fg-subtle" strokeWidth={1.75} />
                        <span className="min-w-0 flex-1 text-left wrap-anywhere"><bdi>{stripUnsafeNameChars(entry.name) || entry.name}</bdi></span>
                      </button>
                      <Button variant="ghost" size="sm" className="shrink-0 phone:min-h-touch" data-browse-link={entry.path} disabled={busy || already} onClick={() => void linkFolder(entry.path)}>
                        {already ? t('projects.files.linkedAlready') : t('projects.files.linkedSelect')}
                      </Button>
                    </li>
                  );
                })}
              </ul>
            )}
            {!loadingBrowse && !browseErr && (storageKind === 'webdav' || storageKind === 'nextcloud') && (
              <div className="flex flex-col gap-2 border-t border-border pt-2">
                <NewFolderControl
                  parentPath={browsePath}
                  disabled={busy}
                  onCreated={async ({ name, existed }) => {
                    setFolderNote(t(existed ? 'account.storage.newFolderExisted' : 'account.storage.newFolderCreated', { name }));
                    await loadFolder(browsePath, true);
                  }}
                />
                {folderNote && <p role="status" data-new-folder-status="" className="text-xs text-fg-muted wrap-anywhere"><bdi>{folderNote}</bdi></p>}
              </div>
            )}
          </div>
        </DialogContent>
      </Dialog>
    </div>
  );
}

/** The composer's "Add files" for a chat that belongs to a project: the files go into the project, with the same
 *  progress and limits as the Files card. Renders the hidden picker and the progress lines; the menu item clicks the picker. */
export function ProjectUploadStrip({ project, inputRef, api = realUploadApi }: { project: Project; inputRef: RefObject<HTMLInputElement | null>; api?: UploadApi }) {
  const t = useT();
  const { refresh } = useWorkspace();
  const uploads = useProjectUploads(project, refresh, api);
  return (
    <>
      <input ref={inputRef} type="file" multiple hidden aria-label={t('projects.files.chooseToProject')} onChange={(e) => { const chosen = Array.from(e.target.files || []); e.target.value = ''; void uploads.addFiles(chosen); }} />
      <UploadList rows={uploads.rows} onClear={uploads.clear} />
    </>
  );
}
