import { useContext, useEffect, useRef, useState } from 'react';
import { cancelNextcloud, fetchStorage, findStorageSpace, pollNextcloud, releaseFormerFolder, saveStorage, startNextcloud, testStorage, type FormerFolder, type StorageConnection, type StorageSaveResult } from '../../shared/api';
import { AlertDialog, AlertDialogCancel, AlertDialogContent, AlertDialogDescription, AlertDialogFooter, AlertDialogHeader, AlertDialogTitle } from '../components/ui/alert-dialog';
import { Button } from '../components/ui/button';
import { webUrl } from '../lib/safe-url';
import { Input } from '../components/ui/input';
import { SessionContext } from '../data/session';
import '../i18n/common';
import '../i18n/account';
import { t as tNow, useT } from '../i18n';
import { storageKinds, canStartSignIn, keepsSavedSecret, leadsElsewhere, losesDiaryFolder, looksLikeNextcloud, nextcloudProblem, nextcloudSignInAddress, savedNote, storageKindName, storageMissing, storageProblem } from '../lib/connections-model';
import { Row, Section } from './settings-ui';
import { StorageFolder } from './StorageFolder';
import { DEFAULT_DIARY_FOLDER } from '../../shared/legacy-wire-names';

// G9 Storage: where project files and the Diary live, and the sign-in that keeps them reachable. The same connection serves both, so
// signing in again here repairs both. Same requests as classic's StoragePicker.tsx (GET and PUT /api/integrations/storage, its /test,
// and the Nextcloud sign-in under /api/integrations/storage/nextcloud/{start,poll,cancel}); the secret typed into a box (an app
// password or an S3 key) is sent once and cleared, never kept; and the Nextcloud sign-in is held in this page's memory only, so a
// reload starts it over rather than leaving a half-finished sign-in in the browser. The folder has its own picker (StorageFolder.tsx); the
// address, username and password sit behind "Change connection", because they rarely change.

export const NEXTCLOUD_POLL_MS = 2000;
const note = 'text-xs text-fg-subtle';
const Field = ({ label, hint, children }: { label: string; hint?: string; children: React.ReactNode }) => (
  <label className="flex min-w-0 flex-col gap-1.5 text-sm"><span className="text-xs text-fg-muted">{label}</span>{children}{hint && <span className={note}>{hint}</span>}</label>
);
interface Flow { flowId: string; loginUrl: string; expiresAt: number }

function StorageEditor({ onSaved, pollMs }: { onSaved: (c: StorageConnection) => void; pollMs: number }) {
  const t = useT();
  const [value, setValue] = useState<StorageConnection | null>(null);
  const [loaded, setLoaded] = useState<StorageConnection | null>(null);
  const [loadFailed, setLoadFailed] = useState(false);
  const [attempt, setAttempt] = useState(0);
  const [secret, setSecret] = useState('');
  const [server, setServer] = useState('');
  const [flow, setFlow] = useState<Flow | null>(null);
  const [starting, setStarting] = useState(false);
  const [popupBlocked, setPopupBlocked] = useState(false);
  const [busy, setBusy] = useState(false);
  const [finding, setFinding] = useState(false);
  const [found, setFound] = useState<{ ok: boolean; text: string } | null>(null);
  const latest = useRef({ value, secret });
  latest.current = { value, secret };
  const [message, setMessage] = useState('');
  const [problem, setProblem] = useState('');
  const inFlight = useRef<Promise<unknown> | null>(null);
  const corpus = useRef('');
  corpus.current = value?.corpusRoot ?? '';
  const onSavedRef = useRef(onSaved);
  onSavedRef.current = onSaved;

  useEffect(() => {
    let live = true;
    setLoadFailed(false);
    fetchStorage().then((v) => { if (live) { setValue(v); setLoaded(v); setServer(nextcloudSignInAddress(v.baseUrl)); } }).catch(() => { if (live) setLoadFailed(true); });
    return () => { live = false; };
  }, [attempt]);

  const patch = (next: Partial<StorageConnection>) => setValue((v) => (v ? { ...v, ...next } : v));
  // A refused name or password is no longer the one in the box once it is typed over.
  const retyped = () => setFound((f) => (f?.ok ? f : null));
  const switchKind = (kind: StorageConnection['kind']) => {
    if (kind === 'nextcloud' && !server && value) setServer(nextcloudSignInAddress(value.baseUrl));
    setProblem(''); setMessage(''); setFound(null); patch({ kind });
  };

  // The sign-in tab is opened inside the click, before any await: opened after the server answers, Safari and Brave block it.
  const signIn = async () => {
    setProblem(''); setMessage(''); setPopupBlocked(false);
    const popup = window.open('', '_blank');
    setStarting(true);
    try {
      const started = await startNextcloud(server.trim());
      // Only a web address is ever opened (a home Nextcloud is often plain http); anything else closes the tab and fails plainly.
      if (!webUrl(started.loginUrl)) { popup?.close(); setProblem(tNow('account.link.refused')); return; }
      if (popup && !popup.closed) { popup.opener = null; popup.location.href = started.loginUrl; } else setPopupBlocked(true);
      setFlow({ flowId: started.flowId, loginUrl: started.loginUrl, expiresAt: started.expiresAt });
    } catch (e) { popup?.close(); setProblem(nextcloudProblem(e)); } finally { setStarting(false); }
  };
  // Cancel ends the sign-in on the server too. A poll already on its way may have saved just before, so the saved connection is read again afterwards.
  const cancel = () => {
    const current = flow;
    setFlow(null); setPopupBlocked(false); setMessage('');
    if (!current) return;
    const pending = inFlight.current;
    void cancelNextcloud(current.flowId).catch(() => { /* it expires on its own */ }).then(async () => {
      if (!pending) return;
      const raced = (await pending.catch(() => null)) as { pending?: boolean } | null;
      if (!raced || raced.pending) return;
      const latest = await fetchStorage().catch(() => null);
      if (!latest || latest.kind !== 'nextcloud' || !latest.secretConfigured) return;
      setValue(latest); setLoaded(latest); setServer(nextcloudSignInAddress(latest.baseUrl));
      setMessage(tNow('account.storage.signedInAs', { username: latest.username }));
      onSavedRef.current(latest);
    });
  };
  // While a sign-in is open, ask whether Nextcloud has handed over its app password. One request at a time; it stops on success, a real error or expiry.
  useEffect(() => {
    if (!flow) return;
    let live = true;
    let timer = 0;
    const tick = async () => {
      if (!live) return;
      if (flow.expiresAt <= Date.now()) { setFlow(null); setProblem(nextcloudProblem({ code: 'nextcloudFlowExpired' })); return; }
      try {
        const request = pollNextcloud(flow.flowId, corpus.current);
        inFlight.current = request;
        const result = await request.finally(() => { if (inFlight.current === request) inFlight.current = null; });
        if (!live) return;
        if (result.pending) { timer = window.setTimeout(() => void tick(), pollMs); return; }
        setFlow(null); setPopupBlocked(false);
        const { pending: _p, warning: _w, warningCode: _c, status: _s, reason: _r, retryAfter: _a, ...saved } = result;
        setValue(saved); setLoaded(saved); setServer(nextcloudSignInAddress(saved.baseUrl)); setSecret('');
        setMessage(savedNote(result as StorageSaveResult, tNow('account.storage.signedInAs', { username: saved.username })));
        onSavedRef.current(saved);
      } catch (e) { if (!live) return; setFlow(null); setPopupBlocked(false); setProblem(nextcloudProblem(e)); }
    };
    timer = window.setTimeout(() => void tick(), pollMs);
    return () => { live = false; window.clearTimeout(timer); };
  }, [flow, pollMs]);

  if (loadFailed) return <div role="alert" className="flex flex-col gap-2"><p className="text-xs text-danger">{t('account.storage.loadFailed')}</p><Button size="sm" variant="outline" className="self-start" onClick={() => setAttempt((n) => n + 1)}>{t('common.tryAgain')}</Button></div>;
  if (!value) return <p role="status" className={note}>{t('common.loading')}</p>;

  const waiting = !!flow;
  const kind = value.kind;
  const loadedKind = loaded?.kind ?? null;
  const keeps = keepsSavedSecret(value, loaded);
  // A folder already chosen is changed in the folder list; here it is asked for only while setting up another kind of storage.
  const askFolder = kind !== loadedKind || !loaded?.corpusRoot;
  const signedIn = kind === 'nextcloud' && loadedKind === 'nextcloud' && !!value.secretConfigured && !value.secretNeedsReauth;
  // Said here before anything is sent; the server applies the same rule.
  const missing = () => { const m = storageMissing(value, secret, loaded); setFound(null); setMessage(''); setProblem(m ?? ''); return !!m; };
  const save = async () => {
    if (missing()) return;
    setBusy(true);
    try {
      const saved = await saveStorage({ ...value, corpusRoot: value.corpusRoot === loaded?.corpusRoot ? value.corpusRoot : value.corpusRoot.trim(), secret });
      setValue(saved); setLoaded(saved); setSecret('');
      setMessage(savedNote(saved, t('account.storage.saved')));
      onSavedRef.current(saved);
    } catch (e) { setProblem(storageProblem(e, 'save')); } finally { setBusy(false); }
  };
  const test = async () => {
    if (missing()) return;
    setBusy(true);
    try { await testStorage({ ...value, secret, useSavedSecret: keeps && !secret }); setMessage(t('account.storage.works')); }
    catch (e) { setProblem(storageProblem(e, 'test')); } finally { setBusy(false); }
  };

  // Asked only when the button is pressed, with what Test would send. The answer fills the address field and nothing else; Save keeps it. When
  // what was asked about changed in the meantime (another address, name, password or kind), the answer is dropped.
  const find = async () => {
    if (missing()) return;
    const asked = value;
    const stale = () => { const now = latest.current; return !now.value || now.secret !== secret || (['kind', 'baseUrl', 'username'] as const).some((k) => now.value?.[k] !== asked[k]); };
    setFinding(true);
    try {
      const { webDavUrl } = await findStorageSpace({ ...asked, secret, useSavedSecret: keeps && !secret });
      if (stale()) return;
      if (!webUrl(webDavUrl)) throw new Error('no address in the answer');
      const same = webDavUrl.replace(/\/+$/, '') === asked.baseUrl.trim().replace(/\/+$/, '');
      if (!same) patch({ baseUrl: webDavUrl });
      setFound({ ok: true, text: t(same ? 'account.storage.findSame' : 'account.storage.findDone') });
    } catch (e) { if (!stale()) setFound({ ok: false, text: storageProblem(e, 'find') }); } finally { setFinding(false); }
  };

  return (
    <div className="flex flex-col gap-3 rounded-lg bg-surface p-3">
      <label className="flex flex-col gap-1.5 text-sm">
        <span className="text-xs text-fg-muted">{t('account.storage.where')}</span>
        <select aria-label={t('account.storage.where')} disabled={waiting} value={kind} onChange={(e) => switchKind(e.target.value as StorageConnection['kind'])}
          className="min-h-touch w-full rounded-md bg-field px-2 text-sm text-fg outline-none focus-visible:ring-2 focus-visible:ring-brand disabled:opacity-50">
          {storageKinds().map(([k, label]) => <option key={k} value={k}>{label}</option>)}
        </select>
      </label>
      {kind === 'local' && <p className={note}>{t('account.storage.localNote')}</p>}
      {kind === 'nextcloud' && (
        <>
          {signedIn && !waiting && <p className="text-xs text-success">{t('account.storage.signedInAs', { username: value.username })}</p>}
          {value.secretNeedsReauth && kind === loadedKind && !waiting && <p className="text-xs text-warning">{t('account.storage.reauth')}</p>}
          <Field label={t('account.storage.ncAddress')} hint={t('account.storage.ncAddressHint')}>
            <Input type="url" inputMode="url" autoComplete="url" placeholder="https://cloud.example.com" disabled={waiting} value={server} onChange={(e) => setServer(e.target.value)} />
          </Field>
          {askFolder && <Field label={t('account.storage.folder')} hint={t('account.storage.folderHint')}>
            <Input placeholder={DEFAULT_DIARY_FOLDER} disabled={waiting} value={value.corpusRoot} onChange={(e) => patch({ corpusRoot: e.target.value })} />
          </Field>}
          <div className="flex flex-wrap gap-2">
            {!waiting && <Button variant="brand" disabled={!canStartSignIn(server, waiting, starting)} onClick={() => void signIn()}>{starting ? t('account.storage.opening') : signedIn || value.secretNeedsReauth ? t('account.storage.signInAgain') : t('account.storage.signIn')}</Button>}
            {waiting && <Button variant="outline" onClick={cancel}>{t('account.storage.cancelSignIn')}</Button>}
          </div>
          {waiting && <p role="status" className="text-xs text-fg-muted">{popupBlocked ? t('account.storage.blocked') : t('account.storage.opened')} {t('account.storage.updates')} <a className="text-brand underline-offset-4 hover:underline" href={flow.loginUrl} target="_blank" rel="noopener noreferrer">{t('account.storage.openPage')}</a></p>}
          {!waiting && <p className={note}>{t('account.storage.preferPassword')} <button type="button" className="text-brand underline-offset-4 hover:underline" onClick={() => switchKind('webdav')}>{t('account.storage.useWebdav')}</button></p>}
        </>
      )}
      {(kind === 'webdav' || kind === 's3') && (
        <>
          <div className="flex flex-col gap-1.5">
            <div className="flex flex-wrap items-end gap-2">
              <div className="min-w-0 flex-1 basis-60"><Field label={kind === 's3' ? t('account.storage.endpoint') : t('account.storage.webdavAddress')}><Input value={value.baseUrl} autoCapitalize="none" spellCheck={false} onChange={(e) => { setFound(null); patch({ baseUrl: e.target.value }); }} /></Field></div>
              {kind === 'webdav' && <Button variant="outline" disabled={busy || finding} aria-describedby={found ? 'storage-find-note' : undefined} onClick={() => void find()}>{finding ? t('account.storage.finding') : t('account.storage.find')}</Button>}
            </div>
            {kind === 'webdav' && found && <p id="storage-find-note" role={found.ok ? 'status' : 'alert'} className={found.ok ? 'text-xs text-fg-muted' : 'text-xs text-danger'}>{found.text}</p>}
          </div>
          {kind === 'webdav' && looksLikeNextcloud(value.baseUrl) && <p className={note}>{t('account.storage.looksNextcloud')} <button type="button" className="text-brand underline-offset-4 hover:underline" onClick={() => switchKind('nextcloud')}>{t('account.storage.easier')}</button></p>}
          {kind === 's3' && <Field label={t('account.storage.bucket')}><Input value={value.bucket ?? ''} onChange={(e) => patch({ bucket: e.target.value })} /></Field>}
          {kind === 's3' && <Field label={t('account.storage.region')}><Input placeholder="us-east-1" value={value.region ?? ''} onChange={(e) => patch({ region: e.target.value.trim().toLowerCase() })} /></Field>}
          {askFolder && <Field label={kind === 's3' ? t('account.storage.bucketFolder') : t('account.storage.folder')}><Input value={value.corpusRoot} onChange={(e) => patch({ corpusRoot: e.target.value })} /></Field>}
          <Field label={kind === 's3' ? t('account.storage.accessKey') : t('account.devices.username')}><Input autoComplete="off" value={value.username} onChange={(e) => { retyped(); patch({ username: e.target.value }); }} /></Field>
          <Field label={kind === 's3' ? t('account.storage.secretKey') : t('account.devices.appPassword')} hint={keeps ? t('account.storage.keepSaved') : kind === loadedKind && loaded?.secretConfigured && !secret ? (problem ? undefined : t('account.conn.stNeedSecret')) : t('account.storage.sentOnce')}>
            <Input type="password" autoComplete="new-password" value={secret} onChange={(e) => { retyped(); setSecret(e.target.value); }} />
          </Field>
          {kind === loadedKind && value.secretNeedsReauth && <p className="text-xs text-warning">{t('account.storage.stopped')}</p>}
        </>
      )}
      {/* The one place where a Diary could seem to vanish: said before saving, not after. */}
      {leadsElsewhere(value, loaded, server) && !waiting && <p data-storage-elsewhere="" className="text-xs text-warning">{t('account.storage.elsewhere')}{kind === 'local' && loaded?.secretConfigured ? ` ${t('account.storage.forgets')}` : ''}</p>}
      {losesDiaryFolder(value, loaded) && <p data-storage-everywhere="" className="text-xs text-warning">{t('account.storage.everywhere')}</p>}
      {kind !== 'nextcloud' && (
        <div className="flex flex-wrap gap-2">
          <Button variant="brand" disabled={busy} onClick={() => void save()}>{busy ? t('account.devices.working') : t('common.save')}</Button>
          {kind !== 'local' && <Button variant="outline" disabled={busy} onClick={() => void test()}>{t('account.storage.test')}</Button>}
        </div>
      )}
      {problem && <p role="alert" className="text-xs text-danger">{problem}</p>}
      {message && <p role="status" className="text-xs text-fg-muted">{message}</p>}
    </div>
  );
}

/** Folders that were the Diary folder before (#4540). They stay as private as the Diary until the person says, one by one and asked again, that a
 *  folder is not. The server leaves out what the folder in use covers: that can't stop being private here. */
function FormerFolders({ storage, onChanged }: { storage: StorageConnection; onChanged: (c: StorageConnection) => void }) {
  const t = useT();
  const [asking, setAsking] = useState<FormerFolder | null>(null);
  const [open, setOpen] = useState(false);
  const [busy, setBusy] = useState(false);
  const [done, setDone] = useState('');
  const [problem, setProblem] = useState('');
  const folders = storage.formerFolders ?? [];
  const nameOf = (f: FormerFolder | null) => f?.name || t('account.storage.formerTop');
  const release = async () => {
    if (!asking) return;
    setBusy(true); setProblem('');
    try { onChanged(await releaseFormerFolder(asking.id)); setDone(t('account.storage.formerDone', { name: nameOf(asking) })); }
    catch { setProblem(t('account.storage.formerFailed')); } finally { setBusy(false); setOpen(false); }
  };
  if (!folders.length && !done) return null;
  return (
    <div data-storage-former="" className="flex flex-col gap-2">
      {!!folders.length && (
        <div>
          <p className="text-sm text-fg">{t('account.storage.formerTitle')}</p>
          <p className="text-xs text-fg-subtle">{t('account.storage.formerHint')}</p>
        </div>
      )}
      {folders.map((f) => (
        <Row key={f.id} label={nameOf(f)} hint={f.all ? t('account.storage.formerAll') : undefined}>
          <Button size="sm" variant="secondary" disabled={busy} aria-label={`${t('account.storage.formerRelease')}: ${nameOf(f)}`} onClick={() => { setDone(''); setProblem(''); setAsking(f); setOpen(true); }}>{t('account.storage.formerRelease')}</Button>
        </Row>
      ))}
      {done && <p role="status" className="text-xs text-fg-muted">{done}</p>}
      {problem && <p role="alert" className="text-xs text-danger">{problem}</p>}
      <AlertDialog open={open} onOpenChange={(o) => { if (!o && !busy) setOpen(false); }}>
        <AlertDialogContent>
          <AlertDialogHeader>
            <AlertDialogTitle>{t('account.storage.formerAsk', { name: nameOf(asking) })}</AlertDialogTitle>
            <AlertDialogDescription>{t('account.storage.formerAskHint')}</AlertDialogDescription>
          </AlertDialogHeader>
          <AlertDialogFooter>
            <AlertDialogCancel disabled={busy}>{t('common.cancel')}</AlertDialogCancel>
            <Button variant="destructive" disabled={busy} onClick={() => void release()}>{busy ? t('account.devices.working') : t('account.storage.formerRelease')}</Button>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>
    </div>
  );
}

/** Settings > Integrations > Storage. Shows where files live and which folder the Diary uses; both can be changed while the Diary is on. */
export function StorageSection({ pollMs = NEXTCLOUD_POLL_MS, onChanged }: { pollMs?: number; onChanged?: () => void }) {
  const t = useT();
  const user = useContext(SessionContext)?.user;
  const isAdmin = user?.role === 'admin';
  const [storage, setStorage] = useState<StorageConnection | null>(null);
  const [error, setError] = useState('');
  const [editing, setEditing] = useState<'connection' | 'folder' | null>(null);
  const [savedText, setSavedText] = useState('');
  const folderButton = useRef<HTMLButtonElement>(null);
  useEffect(() => {
    let live = true;
    fetchStorage().then((v) => { if (live) setStorage(v); }).catch(() => { if (live) setError(tNow('account.storage.couldNotLoad')); });
    return () => { live = false; };
  }, []);
  const diaryOn = user?.diaryEnabled !== false;
  const remote = !!storage && storage.kind !== 'local';
  const canPick = remote && diaryOn && !!storage.secretConfigured && !storage.secretNeedsReauth;
  const show = (what: 'connection' | 'folder' | null) => { setSavedText(''); setEditing(what); };
  const closeFolder = () => { setEditing(null); folderButton.current?.focus(); };
  return (
    <Section title={t('account.storage.title')} hint={t('account.storage.hint')}>
      <Row label={storage ? storageKindName(storage.kind) : error ? t('account.storage.notAvailable') : t('common.loading')}
        hint={storage ? (isAdmin && remote ? storage.baseUrl : '') || undefined : error || undefined}>
        {storage?.secretNeedsReauth && <span className="text-xs text-warning">{t('account.storage.signInAgain')}</span>}
      </Row>
      {remote && (
        <Row label={t('account.storage.folderTitle')} hint={storage.corpusRoot || t('account.storage.folderNone')}>
          {canPick && <Button ref={folderButton} variant="secondary" aria-expanded={editing === 'folder'} onClick={() => show(editing === 'folder' ? null : 'folder')}>{t('account.storage.folderChange')}</Button>}
        </Row>
      )}
      {canPick && editing === 'folder' && (
        <StorageFolder storage={storage} onCancel={closeFolder}
          onSaved={(saved) => { setStorage(saved); setSavedText(savedNote(saved, t('account.storage.folderSaved', { name: saved.corpusRoot || t('account.storage.folderTop') }), true)); closeFolder(); onChanged?.(); }} />
      )}
      {remote && <FormerFolders storage={storage} onChanged={(saved) => { setStorage(saved); setSavedText(''); }} />}
      {savedText && <p role="status" className="text-xs text-fg-muted">{savedText}</p>}
      {storage && diaryOn && editing !== 'connection' && <Button variant="secondary" className="self-start" onClick={() => show('connection')}>{storage.secretNeedsReauth ? t('account.storage.signInAgain') : remote ? t('account.storage.changeConnection') : t('account.storage.change')}</Button>}
      {storage && !diaryOn && <p className={note}>{t('account.storage.diaryOff')}</p>}
      {editing === 'connection' && (
        <>
          <StorageEditor pollMs={pollMs} onSaved={(c) => { setStorage(c); onChanged?.(); }} />
          <Button variant="ghost" size="sm" className="self-start" onClick={() => show(null)}>{t('common.done')}</Button>
        </>
      )}
    </Section>
  );
}
