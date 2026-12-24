import { useCallback, useContext, useEffect, useRef, useState } from 'react';
import { AlertTriangle } from 'lucide-react';
import { plainError } from '../lib/errors';
import { cn } from '../lib/utils';
import { diaryStorageChanged, useDiaryStorageChanged } from '../data/diary-sharing';
import { useSession } from '../data/session';
import { Button } from '../components/ui/button';
import {
  AlertDialog, AlertDialogAction, AlertDialogCancel, AlertDialogContent, AlertDialogDescription, AlertDialogFooter, AlertDialogHeader, AlertDialogTitle,
} from '../components/ui/alert-dialog';
import { commitStorageImport, fetchStorageKind, fetchStorageStatus, previewStorageImport } from '../data/diary-api';
import {
  backupLine, filesText, healthOf, importConsequence, showsImportOffer, storageNotice,
  type Health, type ImportPreview,
} from '../lib/diary-storage-model';
import { sizeText } from '../lib/upload-words';
import { storagePollDelayMs } from '../../shared/diary-storage-poll';
import { ShellContext } from '../shell/shell-context';
import { formatDateTime } from '../i18n/format';
import { useT } from '../i18n';
import '../i18n/diary';

/**
 * Watches whether the Diary's storage answers (GET /api/diary/storage-status). It reads once when the Diary opens, again when
 * the tab comes back into view or gets focus, and after `revision` changes (a save). It keeps reading only while a backup is
 * pending or failed, or while the read itself keeps failing, and then with a growing wait (classic's own rules, reused from
 * src/diary-storage-poll.ts). A hidden tab reads nothing, and leaving the Diary stops it.
 */
export function useStorageHealth(revision: number) {
  const [health, setHealth] = useState<Health>({ state: 'checking' });
  const [kind, setKind] = useState<string | null>(null);
  const [kick, setKick] = useState(0);
  const checkNow = useCallback(() => setKick((n) => n + 1), []);
  useEffect(() => {
    let stopped = false, running = false, failures = 0;
    let timer: ReturnType<typeof setTimeout> | null = null;
    let current: Health = { state: 'checking' };
    const visible = () => document.visibilityState !== 'hidden';
    const delay = () => {
      const status = current.state === 'ok' || current.state === 'slow' ? current.status : null;
      return storagePollDelayMs(status, visible(), failures);
    };
    const reschedule = () => {
      if (timer) { clearTimeout(timer); timer = null; }
      const ms = delay();
      if (ms !== null && !stopped) timer = setTimeout(() => void poll(), ms);
    };
    async function poll() {
      if (running || stopped) return;
      running = true;
      const t0 = Date.now();
      try {
        const status = await fetchStorageStatus();
        failures = 0;
        current = healthOf(status, Date.now() - t0);
      } catch { failures += 1; current = healthOf(null, 0); }
      finally { running = false; }
      if (!stopped) { setHealth(current); reschedule(); }
    }
    const onWake = () => { if (!stopped && visible()) void poll(); else reschedule(); };
    void poll();
    window.addEventListener('focus', onWake);
    document.addEventListener('visibilitychange', onWake);
    return () => {
      stopped = true;
      if (timer) clearTimeout(timer);
      window.removeEventListener('focus', onWake);
      document.removeEventListener('visibilitychange', onWake);
    };
  }, [revision, kick]);
  useEffect(() => {
    let live = true;
    void fetchStorageKind().then((k) => { if (live) setKind(k); });
    return () => { live = false; };
  }, [revision, kick]);
  return { health, kind, checkNow };
}
export type StorageHealth = ReturnType<typeof useStorageHealth>;

/** The warning over the Diary: shown only when the storage is down, slow, or its backup is failing. */
export function StorageBanner({ storage, inSettings }: { storage: StorageHealth; inSettings?: boolean }) {
  const t = useT();
  const openSettings = useContext(ShellContext)?.openSettings;
  const n = storageNotice(storage.health);
  if (!n) return null;
  return (
    <div role="alert" className={cn('flex flex-col gap-2 rounded-md px-3 py-3 text-sm bg-field', n.tone === 'danger' ? 'text-fg bg-danger/10' : 'bg-surface text-fg')}>
      <p className="flex items-start gap-2 font-medium"><AlertTriangle className={cn('mt-0.5 size-4 shrink-0', n.tone === 'danger' ? 'text-danger' : 'text-fg-muted')} aria-hidden />{n.title}</p>
      <p className="text-fg-muted">{n.body}</p>
      <p className="text-fg-muted">{n.hint}</p>
      <div className="flex flex-wrap gap-2">
        <Button size="sm" variant="outline" onClick={storage.checkNow}>{t('diary.st.checkAgain')}</Button>
        {openSettings && !inSettings && <Button size="sm" variant="ghost" onClick={() => openSettings('Integrations')}>{t('diary.st.openSettings')}</Button>}
      </div>
    </div>
  );
}

/** One line pointing at the copy offer, shown over the Diary while it applies. */
export function ImportOfferNote({ storage, onOpen }: { storage: StorageHealth; onOpen: () => void }) {
  const t = useT();
  const status = storage.health.state === 'ok' || storage.health.state === 'slow' ? storage.health.status : null;
  if (!showsImportOffer(status?.mode, storage.kind)) return null;
  return (
    <div role="note" className="flex flex-wrap items-center gap-2 rounded-md bg-surface px-3 py-2 text-sm text-fg-muted">
      <span className="flex-1">{t('diary.st.offerNote')}</span>
      <Button size="sm" variant="outline" onClick={onOpen}>{t('diary.st.lookCopy')}</Button>
    </div>
  );
}

/** Where the Diary is kept, its backup, and (for an old Diary on the server's own disk) the copy into Noevia's storage. */
export function StorageCard({ storage, onCopied }: { storage: StorageHealth; onCopied: () => void }) {
  const t = useT();
  const [preview, setPreview] = useState<ImportPreview | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState('');
  const [done, setDone] = useState('');
  const [ask, setAsk] = useState(false);
  const live = useRef(true);
  useEffect(() => { live.current = true; return () => { live.current = false; }; }, []);
  const status = storage.health.state === 'ok' || storage.health.state === 'slow' ? storage.health.status : null;
  const offer = showsImportOffer(status?.mode, storage.kind);

  const look = async () => {
    setBusy(true); setError(''); setDone('');
    try { const p = await previewStorageImport(); if (live.current) setPreview(p); }
    catch (e) { if (live.current) setError(plainError(e, t('diary.st.lookFailed'))); }
    finally { if (live.current) setBusy(false); }
  };
  const copy = async () => {
    if (!preview) return;
    setBusy(true); setError('');
    try {
      await commitStorageImport(preview.fingerprint);
      if (!live.current) return;
      setDone(t('diary.st.copied', { files: filesText(preview.fileCount) }));
      setPreview(null);
      storage.checkNow(); onCopied();
    } catch (e) { if (live.current) setError(plainError(e, t('diary.st.copyFailed'))); }
    finally { if (live.current) setBusy(false); }
  };

  return (
    <section aria-label={t('diary.st.whereKept')} className="flex flex-col gap-3 rounded-lg bg-surface p-4 text-sm">
      <h2 className="text-sm font-medium text-fg">{t('diary.st.whereKept')}</h2>
      {storage.health.state === 'checking' && <p role="status" className="text-fg-subtle">{t('diary.st.checking')}</p>}
      {storage.health.state === 'down' && <p className="text-fg-muted">{t('diary.st.couldNotCheck')}</p>}
      {status?.mode === 'managed' && (
        <>
          <p className="text-fg">{t('diary.st.ownStorage')}</p>
          <p role="status" className="text-fg-muted">{backupLine(status)}</p>
          {status.lastBackedUp && <p className="text-fg-subtle">{t('diary.st.lastBackedUp', { when: formatDateTime(status.lastBackedUp * 1000) })}</p>}
        </>
      )}
      {status?.mode === 'legacy' && (
        <>
          <p className="text-fg">{storage.kind === 'local' ? t('diary.st.stillOriginalHere') : t('diary.st.stillOriginal')}</p>
          {!offer && <p className="text-fg-muted">{t('diary.st.connected')}</p>}
        </>
      )}
      {done && <p role="status" className="text-fg">{done}</p>}

      {offer && !preview && (
        <div className="flex flex-col items-start gap-2">
          <p className="text-fg-muted">{t('diary.st.copyHint')}</p>
          <Button size="sm" variant="outline" disabled={busy} onClick={() => void look()}>{busy ? t('diary.st.checkingFiles') : t('diary.st.lookFiles')}</Button>
        </div>
      )}
      {offer && preview && (
        <div className="flex flex-col gap-2">
          <p className="text-fg">{t('diary.st.ready', { files: filesText(preview.fileCount), size: sizeText(preview.bytes) })}</p>
          <details className="text-fg-muted">
            <summary className="cursor-pointer text-fg">{t('diary.st.seeFiles')}</summary>
            <ul className="mt-2 max-h-48 list-none overflow-y-auto break-all text-xs">
              {preview.files.slice(0, 200).map((f) => <li key={f.path}>{f.path}</li>)}
              {preview.files.length > 200 && <li>{t('diary.st.andMore', { count: preview.files.length - 200 })}</li>}
            </ul>
          </details>
          <div className="flex flex-wrap gap-2">
            <Button size="sm" disabled={busy} onClick={() => setAsk(true)}>{t('diary.st.copyUse')}</Button>
            <Button size="sm" variant="ghost" disabled={busy} onClick={() => setPreview(null)}>{t('diary.st.notNow')}</Button>
          </div>
        </div>
      )}
      {error && <p role="alert" className="text-danger">{error}</p>}

      <AlertDialog open={ask} onOpenChange={(o) => { if (!o) setAsk(false); }}>
        <AlertDialogContent>
          <AlertDialogHeader>
            <AlertDialogTitle>{t('diary.st.askTitle')}</AlertDialogTitle>
            <AlertDialogDescription>{preview ? importConsequence(preview) : ''}</AlertDialogDescription>
          </AlertDialogHeader>
          <AlertDialogFooter>
            <AlertDialogCancel>{t('diary.st.notNow')}</AlertDialogCancel>
            <AlertDialogAction onClick={() => { setAsk(false); void copy(); }}>{t('diary.st.copySwitch')}</AlertDialogAction>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>
    </section>
  );
}

/** Settings > Integrations, under Storage: where the Diary is kept, its backup, its warnings and the copy offer. Nothing for an account without a Diary. */
export function DiaryKept() {
  return useSession().user.diaryEnabled === false ? null : <Kept />;
}
function Kept() {
  const [revision, setRevision] = useState(0);
  useDiaryStorageChanged(useCallback(() => setRevision((n) => n + 1), []));
  const storage = useStorageHealth(revision);
  return <div data-diary-kept="" className="flex flex-col gap-3"><StorageBanner storage={storage} inSettings /><StorageCard storage={storage} onCopied={diaryStorageChanged} /></div>;
}
