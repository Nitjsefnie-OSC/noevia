import { useEffect, useRef, useState } from 'react';
import { plainError } from '../lib/errors';
import { Button } from '../components/ui/button';
import { Input } from '../components/ui/input';
import { Dialog, DialogContent, DialogDescription, DialogHeader, DialogTitle } from '../components/ui/dialog';
import {
  AlertDialog, AlertDialogAction, AlertDialogCancel, AlertDialogContent, AlertDialogDescription, AlertDialogFooter, AlertDialogHeader, AlertDialogTitle,
} from '../components/ui/alert-dialog';
import { applyZip, exportWorkspace, previewZip, type ZipPreview } from '../data/diary-api';
import { saveBlob } from '../lib/download';
import { filesText } from '../lib/diary-storage-model';
import { sizeText } from '../lib/upload-words';
import { tPlural, useT } from '../i18n';
import '../i18n/diary';

const isPreview = (v: unknown): v is ZipPreview => !!v && typeof v === 'object' && typeof (v as ZipPreview).fingerprint === 'string';

/**
 * Export the whole Diary as a ZIP, and import such a ZIP into a NEW folder under Imports (app-managed storage). An import
 * is looked at first (what it would add, and any clash), and it never touches a file that is already there.
 */
export function DiaryTransfer({ open, onOpenChange, managed, onImported }: { open: boolean; onOpenChange: (open: boolean) => void; managed: boolean; onImported: () => void }) {
  const t = useT();
  const [exporting, setExporting] = useState(false);
  const [exportStatus, setExportStatus] = useState('');
  const [exportError, setExportError] = useState('');
  const [file, setFile] = useState<File | null>(null);
  const [name, setName] = useState('');
  const [preview, setPreview] = useState<ZipPreview | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState('');
  const [status, setStatus] = useState('');
  const [ask, setAsk] = useState(false);
  const live = useRef(true);
  useEffect(() => { live.current = true; return () => { live.current = false; }; }, []);
  const reset = () => { setPreview(null); setError(''); setStatus(''); };

  const download = async () => {
    setExporting(true); setExportError(''); setExportStatus(t('diary.tf.reading'));
    try {
      const blob = await exportWorkspace();
      saveBlob(blob, 'noevia-diary.zip');
      if (live.current) setExportStatus(t('diary.tf.ready'));
    } catch (e) { if (live.current) { setExportStatus(''); setExportError(plainError(e, t('diary.tf.exportFailed'))); } }
    finally { if (live.current) setExporting(false); }
  };

  const look = async () => {
    if (!file || !name.trim()) return;
    setBusy(true); setError(''); setStatus(t('diary.tf.uploading'));
    try {
      const p = await previewZip(file, name.trim());
      if (!live.current) return;
      if (isPreview(p)) { setPreview(p); setStatus(t('diary.tf.willAdd')); }
      else { setStatus(t('diary.tf.already', { destination: p.destination })); onImported(); }
    } catch (e) { if (live.current) { setStatus(''); setError(plainError(e, t('diary.tf.checkFailed'))); } }
    finally { if (live.current) setBusy(false); }
  };
  const apply = async () => {
    if (!file || !preview) return;
    setBusy(true); setError(''); setStatus(t('diary.tf.importing'));
    try {
      const r = await applyZip(file, name.trim(), preview.fingerprint);
      if (!live.current) return;
      setPreview(null); setFile(null); setName('');
      setStatus(t('diary.tf.imported', { files: filesText(r.fileCount), destination: r.destination }));
      onImported();
    } catch (e) { if (live.current) { setStatus(''); setError(plainError(e, t('diary.tf.importFailed'))); } }
    finally { if (live.current) setBusy(false); }
  };

  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent>
        <DialogHeader>
          <DialogTitle>{t('diary.tf.title')}</DialogTitle>
          <DialogDescription>{t('diary.tf.desc')}</DialogDescription>
        </DialogHeader>
        <div className="flex flex-col gap-6 text-sm">
          <section aria-label={t('diary.tf.exportAria')} className="flex flex-col items-start gap-2">
            <h3 className="font-medium text-fg">{t('diary.tf.exportTitle')}</h3>
            <p className="text-fg-muted">{t('diary.tf.exportIntro')}</p>
            <Button size="sm" variant="outline" disabled={exporting} onClick={() => void download()}>{exporting ? t('diary.tf.preparing') : t('diary.tf.download')}</Button>
            {exportStatus && <p role="status" className="text-fg-muted">{exportStatus}</p>}
            {exportError && <p role="alert" className="text-danger">{exportError}</p>}
          </section>

          <section aria-label={t('diary.tf.importAria')} className="flex flex-col items-start gap-2">
            <h3 className="font-medium text-fg">{t('diary.tf.importTitle')}</h3>
            {!managed ? <p className="text-fg-muted">{t('diary.tf.notManaged')}</p> : (
              <>
                <p className="text-fg-muted">{t('diary.tf.importIntro')}</p>
                <label htmlFor="diary-zip" className="text-fg">{t('diary.tf.zipFile')}</label>
                <input id="diary-zip" type="file" accept=".zip,application/zip" disabled={busy} className="max-w-full text-fg-muted" onChange={(e) => { setFile(e.target.files?.[0] ?? null); reset(); }} />
                <label htmlFor="diary-zip-name" className="text-fg">{t('diary.tf.folderName')}</label>
                <Input id="diary-zip-name" value={name} maxLength={100} disabled={busy} onChange={(e) => { setName(e.target.value); reset(); }} />
                <Button size="sm" variant="outline" disabled={busy || !file || !name.trim()} onClick={() => void look()}>{busy && !preview ? t('diary.tf.checking') : t('diary.tf.checkZip')}</Button>
                {status && <p role="status" className="text-fg-muted">{status}</p>}
                {error && <p role="alert" className="text-danger">{error}</p>}
                {preview && (
                  <div className="flex w-full flex-col gap-2 rounded-md p-3 bg-field">
                    <p className="text-fg"><strong>{preview.destination}</strong><br />{t('diary.tf.counts', { files: filesText(preview.fileCount), folders: tPlural('diary.tf.folders', preview.directories.length), size: sizeText(preview.bytes) })}</p>
                    {preview.duplicates.length > 0 && <p className="text-fg-muted">{tPlural('diary.tf.dupes', preview.duplicates.length)}</p>}
                    {preview.conflicts.length > 0 && <p role="alert" className="text-danger">{t('diary.tf.taken')}</p>}
                    <details className="text-fg-muted">
                      <summary className="cursor-pointer text-fg">{t('diary.st.seeFiles')}</summary>
                      <ul className="mt-2 max-h-40 list-none overflow-y-auto break-all text-xs">
                        {preview.directories.slice(0, 100).map((p) => <li key={`${p}/`}>{p}/</li>)}
                        {preview.files.slice(0, 200).map((p) => <li key={p}>{p}</li>)}
                        {preview.files.length > 200 && <li>{t('diary.st.andMore', { count: preview.files.length - 200 })}</li>}
                      </ul>
                    </details>
                    <Button size="sm" disabled={busy || preview.conflicts.length > 0} onClick={() => setAsk(true)}>{t('diary.tf.importBtn')}</Button>
                  </div>
                )}
              </>
            )}
          </section>
        </div>
      </DialogContent>
      <AlertDialog open={ask} onOpenChange={(o) => { if (!o) setAsk(false); }}>
        <AlertDialogContent>
          <AlertDialogHeader>
            <AlertDialogTitle>{t('diary.tf.askTitle', { destination: preview?.destination ?? '' })}</AlertDialogTitle>
            <AlertDialogDescription>{preview ? tPlural('diary.tf.askBody', preview.fileCount) : ''}</AlertDialogDescription>
          </AlertDialogHeader>
          <AlertDialogFooter>
            <AlertDialogCancel>{t('diary.st.notNow')}</AlertDialogCancel>
            <AlertDialogAction onClick={() => { setAsk(false); void apply(); }}>{t('diary.tf.import')}</AlertDialogAction>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>
    </Dialog>
  );
}
