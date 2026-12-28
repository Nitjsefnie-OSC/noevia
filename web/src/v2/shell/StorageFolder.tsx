import { useEffect, useRef, useState } from 'react';
import { ArrowUp, ChevronRight, Folder } from 'lucide-react';
import { listStorageFiles, saveStorage, type StorageConnection, type StorageSaveResult } from '../../shared/api';
import { Button } from '../components/ui/button';
import { Input } from '../components/ui/input';
import { NewFolderControl } from '../components/NewFolderControl';
import '../i18n/common';
import '../i18n/account';
import { useT } from '../i18n';
import { folderNotThere, parentFolder, storageProblem } from '../lib/connections-model';
import { stripUnsafeNameChars } from '../lib/storage-picker-model';
import { DEFAULT_DIARY_FOLDER } from '../../shared/legacy-wire-names';

// Settings > Integrations > Storage: change the Diary folder by picking it. The list is the connected storage's own (GET /api/integrations/
// storage/files/<path>), one level at a time, folder names only. Saving sends the connection as it was loaded with the new folder and no
// password: the server keeps the saved one for the same connection. S3 has no list here, because the server lists a bucket from the saved
// folder down and never what lies beside it, so its folder is typed.

const tidy = (path: string) => path.trim().replace(/^\/+|\/+$/g, '');

export function StorageFolder({ storage, onSaved, onCancel }: { storage: StorageConnection; onSaved: (c: StorageSaveResult) => void; onCancel: () => void }) {
  const t = useT();
  const current = tidy(storage.corpusRoot);
  const canList = storage.kind !== 's3';
  const canCreateFolder = storage.kind === 'webdav' || storage.kind === 'nextcloud';
  const [typing, setTyping] = useState(!canList);
  const [typed, setTyped] = useState(storage.corpusRoot);
  const [path, setPath] = useState(() => parentFolder(current));
  // Until a folder was opened here, the one shown is only the place around the folder in use, so it is not offered yet.
  const [moved, setMoved] = useState(false);
  const [attempt, setAttempt] = useState(0);
  const [folders, setFolders] = useState<{ name: string; path: string }[] | null>(null);
  const [listProblem, setListProblem] = useState('');
  const [busy, setBusy] = useState(false);
  const [problem, setProblem] = useState('');
  const [folderNote, setFolderNote] = useState('');
  const [creatingFolder, setCreatingFolder] = useState(false);
  // A typed folder the storage does not have: said once, and a second Save uses it all the same (it may be made later).
  const [notThere, setNotThere] = useState('');
  const heading = useRef<HTMLParagraphElement>(null);

  useEffect(() => {
    if (typing) return;
    let live = true;
    setFolders(null); setListProblem('');
    listStorageFiles(path)
      .then((r) => { if (live) setFolders(r.entries.filter((e) => e.isDir).map(({ name, path: at }) => ({ name, path: at }))); })
      .catch((e) => { if (live) setListProblem(storageProblem(e, 'browse')); });
    return () => { live = false; };
  }, [path, attempt, typing]);

  // The button that was pressed goes away with its list, so the focus moves to the name of the folder now open.
  useEffect(() => { if (moved) heading.current?.focus(); }, [path, moved]);
  const open = (next: string) => { setMoved(true); setProblem(''); setFolderNote(''); setPath(next); };
  const save = async (folder: string) => {
    setProblem(''); setBusy(true);
    try { onSaved(await saveStorage({ ...storage, corpusRoot: folder })); }
    catch (e) { setProblem(storageProblem(e, 'folder')); setBusy(false); }
  };

  const saveTyped = async () => {
    const folder = tidy(typed);
    if (canList && notThere !== folder) {
      setProblem(''); setBusy(true);
      const gone = await listStorageFiles(folder).then(() => false, folderNotThere);
      if (gone) { setNotThere(folder); setBusy(false); return; }
    }
    await save(folder);
  };

  const here = path ? path.slice(path.lastIndexOf('/') + 1) : t('account.storage.folderTop');
  return (
    <div data-storage-folder="" className="flex flex-col gap-3 rounded-lg bg-surface p-3">
      <p className="text-xs text-fg-subtle">{t('account.storage.folderMoves')}</p>
      {typing ? (
        <label className="flex min-w-0 flex-col gap-1.5 text-sm">
          <span className="text-xs text-fg-muted">{storage.kind === 's3' ? t('account.storage.bucketFolder') : t('account.storage.folderTitle')}</span>
          <Input className="phone:min-h-touch" autoCapitalize="none" spellCheck={false} placeholder={DEFAULT_DIARY_FOLDER} value={typed} onChange={(e) => setTyped(e.target.value)} />
        </label>
      ) : (
        <>
          <div className="flex min-h-touch items-center">
            {path && <Button variant="ghost" size="icon" className="-ml-1 phone:min-h-touch phone:min-w-touch" aria-label={t('account.storage.folderUp')} disabled={busy} onClick={() => open(parentFolder(path))}><ArrowUp aria-hidden strokeWidth={1.75} /></Button>}
            <p ref={heading} tabIndex={-1} data-storage-open={path} className="min-w-0 flex-1 rounded-md px-2 py-1 text-sm font-medium text-fg outline-none focus-visible:ring-2 focus-visible:ring-ring">
              <bdi className="block truncate">{here}</bdi>
              {path.includes('/') && <bdi className="block truncate text-xs font-normal text-fg-subtle">{path}</bdi>}
            </p>
          </div>
          {!folders && !listProblem && <p role="status" className="text-xs text-fg-subtle">{t('account.storage.folderLoading')}</p>}
          {listProblem && <p role="alert" className="text-xs text-danger">{listProblem}</p>}
          {folders?.length === 0 && <p role="status" className="text-xs text-fg-subtle">{t('account.storage.folderEmpty')}</p>}
          {!!folders?.length && (
            <ul aria-label={t('account.storage.folderList', { name: here })} className="flex max-h-72 flex-col overflow-y-auto">
              {folders.map((f) => (
                <li key={f.path}>
                  <button type="button" disabled={busy} onClick={() => open(f.path)}
                    className="flex min-h-touch w-full min-w-0 items-center gap-2 rounded-md px-2 py-1 text-left text-sm text-fg outline-none hover:bg-hover focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring disabled:opacity-50">
                    <Folder aria-hidden className="size-4 shrink-0 text-fg-subtle" strokeWidth={1.75} />
                    <div className="min-w-0 flex-1">
                      <span className="block truncate"><bdi>{stripUnsafeNameChars(f.name) || f.name}</bdi></span>
                      {f.path === current && <span className="block truncate text-xs text-fg-subtle">{t('account.storage.folderInUse')}</span>}
                    </div>
                    <ChevronRight aria-hidden className="size-4 shrink-0 text-fg-subtle" strokeWidth={1.75} />
                  </button>
                </li>
              ))}
            </ul>
          )}
          {/* The top itself is never offered: a Diary spread over the whole storage could not be told apart from everything else in it. */}
          {(!path || !moved) && !!folders?.length && <p className="text-xs text-fg-subtle">{t('account.storage.folderOpenOne')}</p>}
          {folders !== null && !listProblem && canCreateFolder && (
            <NewFolderControl
              parentPath={path}
              disabled={busy}
              onOpenChange={setCreatingFolder}
              onCreated={({ name, existed }) => {
                setProblem('');
                setFolderNote(t(existed ? 'account.storage.newFolderExisted' : 'account.storage.newFolderCreated', { name }));
                setAttempt((n) => n + 1);
              }}
            />
          )}
          {folderNote && <p role="status" data-new-folder-status="" className="text-xs text-fg-muted wrap-anywhere"><bdi>{folderNote}</bdi></p>}
        </>
      )}
      {!creatingFolder && (
        <div className="flex flex-wrap gap-2">
          {typing
            ? <Button variant="brand" className="phone:min-h-touch" disabled={busy || tidy(typed) === current || !tidy(typed)} onClick={() => void saveTyped()}>{busy ? t('account.devices.working') : t('common.save')}</Button>
            : moved && path && folders && <Button variant="brand" className="max-w-full shrink phone:min-h-touch" disabled={busy || path === current} onClick={() => void save(path)}><bdi className="truncate">{busy ? t('account.devices.working') : path === current ? t('account.storage.folderInUse') : t('account.storage.folderUse', { name: here })}</bdi></Button>}
          {!typing && listProblem && <Button variant="outline" className="phone:min-h-touch" onClick={() => { heading.current?.focus(); setAttempt((n) => n + 1); }}>{t('common.tryAgain')}</Button>}
          <Button variant="outline" className="phone:min-h-touch" disabled={busy} onClick={onCancel}>{t('common.cancel')}</Button>
        </div>
      )}
      {typing && !problem && notThere && notThere === tidy(typed) && <p role="alert" className="text-xs text-warning">{t('account.storage.folderNotThere', { name: notThere })}</p>}
      {problem && <p role="alert" className="text-xs text-danger">{problem}</p>}
      {canList && <button type="button" disabled={busy} className="flex items-center self-start text-xs text-brand underline-offset-4 hover:underline phone:min-h-touch" onClick={() => { setProblem(''); setTyping(!typing); }}>{typing ? t('account.storage.folderPick') : t('account.storage.folderType')}</button>}
    </div>
  );
}
