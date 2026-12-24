import { useCallback, useEffect, useRef, useState, type ComponentProps, type ReactNode } from 'react';
import { Check, Copy } from 'lucide-react';
import { Button, buttonVariants } from '../components/ui/button';
import { Input } from '../components/ui/input';
import { Switch } from '../components/ui/switch';
import { Textarea } from '../components/ui/textarea';
import {
  AlertDialog, AlertDialogAction, AlertDialogCancel, AlertDialogContent, AlertDialogDescription,
  AlertDialogFooter, AlertDialogHeader, AlertDialogTitle,
} from '../components/ui/alert-dialog';
import '../i18n/common';
import '../i18n/account';
import { useT } from '../i18n';
import { formatDateTime, formatDay } from '../i18n/format';
import {
  createAppPassword, enableSharing, fetchSharing, fetchUsername, listAppPasswords, listDevices, nativeAppsOn, revokeAppPassword, revokeDevice,
  type AppPassword, type Scope, type SignedInDevice, type Sharing,
} from '../data/devices-api';
import {
  NAME_MAX, appRevokeFailed, appsFailed, connectFailed, createFailed, deviceHints, listFailed, revokeFailed, scopeChoices, sharingFailed,
  connectState, needsCleartextOk, passwordFacts, sentence, willTurnOnSharing,
} from '../lib/devices-model';
import { Choice, Section } from './SettingsPanes';
import { go } from './routes';
import { Later, lazyNamed } from './lazy';

const DiaryAccess = lazyNamed(() => import('../surfaces/DiaryShare'), 'DiaryAccess');

// B11 app passwords and "Connect a device", B10 signed-in native apps: Settings > Devices, for every account.
// An app password lets one device or app (Obsidian, a files app, a phone) reach your Diary files without your main password;
// it cannot sign in to Noevia itself. A password is shown once, in this page's memory only: it is never written to the browser's
// storage, never logged, and gone when it is dismissed or the page closes. The native-app list is asked for only while the server
// says native apps are on (as in classic), so nothing about it is requested otherwise.

const when = (ms: number) => formatDateTime(ms);
const day = (ms: number) => formatDay(ms);
const note = 'text-xs text-fg-subtle';

/** One value to copy: a label, the value in a box that can be selected, and a Copy button that says whether it worked. */
export function SecretRow({ label, value }: { label: string; value: string }) {
  const t = useT();
  const [state, setState] = useState<'idle' | 'done' | 'failed'>('idle');
  const copy = async () => { try { await navigator.clipboard.writeText(value); setState('done'); } catch { setState('failed'); } };
  return (
    <div className="flex min-w-0 flex-col gap-1.5 rounded-lg bg-surface p-3">
      <span className="text-xs text-fg-muted">{label}</span>
      <Textarea readOnly rows={1} value={value} aria-label={label} spellCheck={false} autoComplete="off" onFocus={(e) => e.currentTarget.select()} className="min-h-0 min-w-0 break-all font-mono text-sm" />
      <span className="flex flex-wrap items-center gap-2">
        <Button size="sm" variant="outline" data-secret-copy="" aria-label={t('account.devices.copyLabel', { label })} onClick={() => void copy()}>{state === 'done' ? <Check className="text-success" /> : <Copy />}{state === 'done' ? t('common.copied') : t('common.copy')}</Button>
        {state === 'failed' && <span role="alert" className="text-xs text-danger">{t('account.devices.copyFailed')}</span>}
      </span>
    </div>
  );
}

const Danger = ({ children, ...p }: ComponentProps<typeof Button>) => <Button variant="outline" size="sm" className="shrink-0 text-danger hover:bg-hover bg-danger/10" {...p}>{children}</Button>;

/** A confirm that names the consequence. */
export function Confirm({ open, title, body, action, onConfirm, onClose }: { open: boolean; title: string; body: ReactNode; action: string; onConfirm: () => void; onClose: () => void }) {
  const t = useT();
  return (
    <AlertDialog open={open} onOpenChange={(o) => { if (!o) onClose(); }}>
      <AlertDialogContent>
        <AlertDialogHeader>
          <AlertDialogTitle className="break-words">{title}</AlertDialogTitle>
          <AlertDialogDescription>{body}</AlertDialogDescription>
        </AlertDialogHeader>
        <AlertDialogFooter>
          <AlertDialogCancel>{t('common.cancel')}</AlertDialogCancel>
          <AlertDialogAction className={buttonVariants({ variant: 'destructive' })} onClick={onConfirm}>{action}</AlertDialogAction>
        </AlertDialogFooter>
      </AlertDialogContent>
    </AlertDialog>
  );
}

// ---------- Connect a device ----------

interface Made { url: string; username: string; password: string }

/** What the server says about sharing files with devices, read once for this page and shared by the two parts that need it. */
function useSharing() {
  const [sharing, setSharing] = useState<Sharing | null>(null);
  const [loadError, setLoadError] = useState('');
  const live = useRef(true);
  const load = useCallback(async () => {
    setLoadError('');
    try { const s = await fetchSharing(); if (live.current) setSharing(s); }
    catch { if (live.current) setLoadError(sharingFailed()); }
  }, []);
  useEffect(() => { live.current = true; void load(); return () => { live.current = false; }; }, [load]);
  return { sharing, setSharing, loadError, load };
}
type SharingState = ReturnType<typeof useSharing>;

function ConnectDevice({ share, onMade }: { share: SharingState; onMade: () => void }) {
  const t = useT();
  const { sharing, setSharing, loadError, load } = share;
  const [name, setName] = useState('');
  const [ack, setAck] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState('');
  const [made, setMade] = useState<Made | null>(null);
  const live = useRef(true);
  useEffect(() => { live.current = true; return () => { live.current = false; }; }, []);

  const state = connectState(sharing);
  const scope = sharing?.endpointScope;
  const turnsOn = !!sharing && willTurnOnSharing(sharing);
  const needsAck = !!sharing && needsCleartextOk(sharing);

  const connect = async () => {
    if (!sharing || !scope || busy) return;
    setBusy(true); setError('');
    try {
      let current = sharing;
      // Same two steps as classic: turn sharing on at the server's own reach when it is off, then make the password at that reach.
      if (turnsOn) { current = await enableSharing(scope, ack); if (live.current) setSharing(current); }
      const password = await createAppPassword(name.trim(), scope);
      const username = await fetchUsername(current.url);
      if (!live.current) return;
      setMade({ url: current.url, username, password: password.password });
      setName(''); setAck(false);
      onMade();
    } catch (e) { if (live.current) setError(sentence(e, connectFailed())); }
    finally { if (live.current) setBusy(false); }
  };

  return (
    <Section title={t('account.devices.connectTitle')} hint={t('account.devices.connectHint')}>
      {made ? (
        <section aria-label={t('account.devices.connectEnter')} className="flex flex-col gap-3 rounded-lg p-3 bg-brand/10">
          <p role="status" className="text-sm text-warning">{t('account.devices.shownOnce')}</p>
          <SecretRow label={t('account.devices.address')} value={made.url} />
          <SecretRow label={t('account.devices.username')} value={made.username} />
          <SecretRow label={t('account.devices.appPassword')} value={made.password} />
          <div className="flex flex-col gap-1">
            <h4 className="text-xs font-medium text-fg-muted">{t('account.devices.onDevice')}</h4>
            <ul className={`${note} flex list-disc flex-col gap-0.5 pl-4`}>{deviceHints().map((h) => <li key={h}>{h}</li>)}</ul>
          </div>
          <Button variant="brand" className="self-start" onClick={() => setMade(null)}>{t('account.devices.doneCopied')}</Button>
        </section>
      ) : (
        <>
          {state === 'loading' && !loadError && <p role="status" className={note}>{t('account.devices.checking')}</p>}
          {loadError && (
            <div className="flex flex-wrap items-center gap-2">
              <p role="alert" className="text-xs text-danger">{loadError}</p>
              <Button size="sm" variant="secondary" onClick={() => void load()}>{t('common.tryAgain')}</Button>
            </div>
          )}
          {state === 'not-offered' && <p className={note}>{t('account.devices.notOffered')}</p>}
          {state === 'not-eligible' && <p className={note}>{t('account.devices.notEligible')}</p>}
          {state === 'ready' && sharing && (
            <form className="flex flex-col gap-3" onSubmit={(e) => { e.preventDefault(); void connect(); }}>
              <p className="text-sm text-fg-muted">{t('account.devices.giveName')}</p>
              {turnsOn && scope && <p role="status" className={note}>{t('account.devices.turnsOn', { reach: scope === 'lan' ? t('account.devices.reachLan') : t('account.devices.reachPublic') })}</p>}
              {needsAck && (
                <label className="flex items-start gap-3 text-sm">
                  <Switch aria-label={t('account.devices.ackLabel')} checked={ack} disabled={busy} onCheckedChange={setAck} />
                  <span className="text-fg-muted">{t('account.devices.ack')}</span>
                </label>
              )}
              <label className="flex flex-col gap-1.5 text-sm">
                <span className="text-xs text-fg-muted">{t('account.devices.deviceName')}</span>
                <Input value={name} maxLength={NAME_MAX} placeholder={t('account.devices.deviceNameExample')} disabled={busy} onChange={(e) => setName(e.target.value)} />
              </label>
              {error && <p role="alert" className="text-sm text-danger">{error}</p>}
              <Button type="submit" variant="brand" className="self-start" disabled={busy || !name.trim() || (needsAck && !ack)}>{busy ? t('account.devices.connecting') : t('account.devices.connectButton')}</Button>
            </form>
          )}
        </>
      )}
    </Section>
  );
}

// ---------- App passwords ----------

function AppPasswords({ reload, address }: { reload: number; address: string }) {
  const t = useT();
  const [items, setItems] = useState<AppPassword[] | null>(null);
  const [loadError, setLoadError] = useState('');
  const [name, setName] = useState('');
  const [scope, setScope] = useState<Scope>('lan');
  const [secret, setSecret] = useState<{ id: string; name: string; password: string } | null>(null);
  const [busy, setBusy] = useState(false);
  const [message, setMessage] = useState<{ ok: boolean; text: string } | null>(null);
  const [confirm, setConfirm] = useState<AppPassword | null>(null);
  const live = useRef(true);
  const asked = useRef(0);
  const busyNow = useRef(false);

  const load = useCallback(async () => {
    const mine = ++asked.current;
    try { const list = await listAppPasswords(); if (live.current && mine === asked.current) { setItems(list); setLoadError(''); } }
    catch { if (live.current && mine === asked.current) setLoadError(listFailed()); }
  }, []);
  useEffect(() => { live.current = true; return () => { live.current = false; }; }, []);
  useEffect(() => { void load(); }, [load, reload]);

  const make = async () => {
    if (busyNow.current || !name.trim()) return;
    busyNow.current = true; setBusy(true); setMessage(null);
    try {
      const made = await createAppPassword(name.trim(), scope);
      if (live.current) { setSecret({ id: made.id, name: name.trim(), password: made.password }); setName(''); }
      await load();
    } catch (e) { if (live.current) setMessage({ ok: false, text: sentence(e, createFailed()) }); }
    finally { busyNow.current = false; if (live.current) setBusy(false); }
  };

  const revoke = async (item: AppPassword) => {
    if (busyNow.current) return;
    busyNow.current = true; setBusy(true); setMessage(null);
    try {
      await revokeAppPassword(item.id);
      if (live.current) { if (secret?.id === item.id) setSecret(null); setMessage({ ok: true, text: t('account.devices.revoked', { name: item.name }) }); }
      await load();
    } catch (e) { if (live.current) setMessage({ ok: false, text: sentence(e, revokeFailed()) }); }
    finally { busyNow.current = false; if (live.current) setBusy(false); }
  };

  return (
    <Section title={t('account.devices.appPasswordsTitle')} hint={t('account.devices.appPasswordsHint')}>
      <p className="text-sm text-fg-muted">{t('account.devices.appPasswordsBody')}</p>
      {loadError && (
        <div className="flex flex-wrap items-center gap-2">
          <p role="alert" className="text-xs text-danger">{loadError}</p>
          <Button size="sm" variant="secondary" onClick={() => void load()}>{t('common.tryAgain')}</Button>
        </div>
      )}
      {!items && !loadError && <p role="status" className={note}>{t('account.devices.loadingPasswords')}</p>}
      {items?.length === 0 && <p className={note}>{t('account.devices.noPasswords')}</p>}
      <ul aria-label={t('account.devices.appPasswordsTitle')} className="flex flex-col gap-2">
        {(items ?? []).map((p) => (
          <li key={p.id} className="flex min-w-0 flex-wrap items-center gap-x-3 gap-y-2 rounded-lg bg-surface p-3">
            <span className="flex min-w-0 flex-1 basis-48 flex-col">
              <span className="truncate text-sm text-fg" title={p.name}>{p.name}</span>
              <span className={`${note} break-words`}>{passwordFacts(p, p.lastUsedAt ? when : day)}</span>
            </span>
            <Danger disabled={busy} aria-label={t('account.devices.revokeLabel', { name: p.name })} onClick={() => setConfirm(p)}>{t('account.devices.revoke')}</Danger>
          </li>
        ))}
      </ul>

      {secret && (
        <section aria-label={t('account.devices.newPassword')} className="flex flex-col gap-3 rounded-lg p-3 bg-brand/10">
          <p role="status" className="text-sm text-warning">{t('account.devices.saveNow')}</p>
          <SecretRow label={t('account.devices.passwordFor', { name: secret.name })} value={secret.password} />
          {address && <SecretRow label={t('account.devices.address')} value={address} />}
          <p className={note}>{address ? t('account.devices.usernameNote') : t('account.devices.usernameNoteNoAddress')}</p>
          <Button variant="brand" className="self-start" onClick={() => setSecret(null)}>{t('account.devices.savedIt')}</Button>
        </section>
      )}

      <form className="flex flex-col gap-3 rounded-lg bg-surface p-3" onSubmit={(e) => { e.preventDefault(); void make(); }}>
        <h4 className="text-sm text-fg">{t('account.devices.makeTitle')}</h4>
        <label className="flex flex-col gap-1.5 text-sm">
          <span className="text-xs text-fg-muted">{t('account.devices.deviceName')}</span>
          <Input value={name} maxLength={NAME_MAX} placeholder={t('account.devices.passwordNameExample')} disabled={busy || !!secret} onChange={(e) => setName(e.target.value)} />
        </label>
        <Choice label={t('account.devices.whereUsed')} options={scopeChoices()} value={scope} onChange={setScope} disabled={busy || !!secret} />
        <p className={note}>{scope === 'lan' ? t('account.devices.lanOnly') : t('account.devices.anywhere')}</p>
        <Button type="submit" variant="outline" className="self-start" disabled={busy || !!secret || !name.trim()}>{busy ? t('account.devices.working') : t('account.devices.makeButton')}</Button>
        {secret && <p className={note}>{t('account.devices.saveFirst')}</p>}
      </form>

      {message && <p role={message.ok ? 'status' : 'alert'} className={message.ok ? 'text-xs text-fg-muted' : 'text-xs text-danger'}>{message.text}</p>}

      <Confirm
        open={!!confirm}
        title={t('account.devices.revokeTitle', { name: confirm?.name ?? '' })}
        body={t('account.devices.revokeBody')}
        action={t('account.devices.revoke')}
        onClose={() => setConfirm(null)}
        onConfirm={() => { const c = confirm; setConfirm(null); if (c) void revoke(c); }} />
    </Section>
  );
}

// ---------- Signed-in apps (native clients) ----------

function NativeApps() {
  const t = useT();
  const [on, setOn] = useState<boolean | null>(null);
  const [devices, setDevices] = useState<SignedInDevice[] | null>(null);
  const [error, setError] = useState('');
  const [message, setMessage] = useState('');
  const [busy, setBusy] = useState('');
  const [confirm, setConfirm] = useState<SignedInDevice | null>(null);
  const live = useRef(true);

  const load = useCallback(async () => {
    try { const list = await listDevices(); if (live.current) { setDevices(list); setError(''); } }
    catch { if (live.current) setError(appsFailed()); }
  }, []);
  useEffect(() => {
    live.current = true;
    // Zero native-app requests unless the server says native apps are on.
    void nativeAppsOn().then((flag) => { if (!live.current) return; setOn(flag); if (flag) void load(); });
    return () => { live.current = false; };
  }, [load]);

  const revoke = async (d: SignedInDevice) => {
    if (busy) return;
    setBusy(d.id); setError(''); setMessage('');
    try { await revokeDevice(d.id); if (live.current) setMessage(t('account.devices.appSignedOut', { name: d.clientName })); await load(); }
    catch { if (live.current) setError(appRevokeFailed()); }
    finally { if (live.current) setBusy(''); }
  };

  if (!on) return null;
  return (
    <Section title={t('account.devices.appsTitle')} hint={t('account.devices.appsHint')}>
      {!devices && !error && <p role="status" className={note}>{t('account.devices.loadingApps')}</p>}
      {devices?.length === 0 && <p className={note}>{t('account.devices.noApps')}</p>}
      <ul aria-label={t('account.devices.appsTitle')} className="flex flex-col gap-2">
        {(devices ?? []).map((d) => (
          <li key={d.id} className="flex min-w-0 flex-wrap items-center gap-x-3 gap-y-2 rounded-lg bg-surface p-3">
            <span className="flex min-w-0 flex-1 basis-48 flex-col">
              <span className="truncate text-sm text-fg" title={d.clientName}>{d.clientName}</span>
              <span className={`${note} break-words`}>{t('account.devices.appFacts', { used: when(d.lastUsedAt), since: when(d.createdAt) })}{d.ip ? ` · ${d.ip}` : ''}</span>
            </span>
            <Danger disabled={!!busy} aria-label={t('account.devices.signOutLabel', { name: d.clientName })} onClick={() => setConfirm(d)}>{busy === d.id ? t('account.devices.signingOut') : t('common.signOut')}</Danger>
          </li>
        ))}
      </ul>
      {message && <p role="status" className="text-xs text-fg-muted">{message}</p>}
      {error && (
        <div className="flex flex-wrap items-center gap-2">
          <p role="alert" className="text-xs text-danger">{error}</p>
          <Button size="sm" variant="secondary" onClick={() => void load()}>{t('common.tryAgain')}</Button>
        </div>
      )}
      <Confirm
        open={!!confirm}
        title={t('account.devices.signOutTitle', { name: confirm?.clientName ?? '' })}
        body={t('account.devices.signOutBody')}
        action={t('common.signOut')}
        onClose={() => setConfirm(null)}
        onConfirm={() => { const c = confirm; setConfirm(null); if (c) void revoke(c); }} />
    </Section>
  );
}

/** Settings > Devices: for every account. Members send no administrator request from here. */
export function DevicesPane() {
  const t = useT();
  const [tick, setTick] = useState(0);
  const share = useSharing();
  return (
    <>
      <ConnectDevice share={share} onMade={() => setTick((n) => n + 1)} />
      {share.sharing && share.sharing.available && share.sharing.eligible && (
        <p className={`${note} flex flex-wrap items-center gap-2`}>
          {share.sharing.scope === 'off' ? t('account.devices.sharingOff') : t('account.devices.sharingOn')}
          <Button size="sm" variant="ghost" onClick={() => { go('diary', 'sharing'); }}>{t('account.devices.openSharing')}</Button>
        </p>
      )}
      <AppPasswords reload={tick} address={share.sharing && share.sharing.available && share.sharing.scope !== 'off' ? share.sharing.url : ''} />
      <Later><DiaryAccess /></Later>
      <NativeApps />
    </>
  );
}

