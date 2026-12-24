import { useCallback, useContext, useEffect, useRef, useState } from 'react';
import { plainError } from '../lib/errors';
import { Button } from '../components/ui/button';
import { Input } from '../components/ui/input';
import { Switch } from '../components/ui/switch';
import { ShellContext } from '../shell/shell-context';
import { Confirm, SecretRow } from '../shell/DevicesPane';
import { disableSharing, enableSharing, fetchSharing, type Sharing } from '../data/devices-api';
import { createConnector, listConnectors, revokeConnector, type Connector, type MadeConnector } from '../data/diary-api';
import { sharingFailed, connectState, needsCleartextOk } from '../lib/devices-model';
import { formatDay } from '../i18n/format';
import { useSharingHidden } from '../data/diary-sharing';
import { useSession } from '../data/session';
import { useT } from '../i18n';
import '../i18n/diary';
import '../i18n/common';

const note = 'text-xs text-fg-subtle';
const day = (ms: number) => formatDay(ms);

/**
 * Sharing your Diary files with other apps (Obsidian, a files app) and the Diary connectors. Sharing on and off lives here in
 * the Diary (Settings > Devices can turn it on while connecting a device, but nothing there turns it off). A credential a connector
 * makes is shown once, in this page's memory only: never stored in the browser, never logged, gone when dismissed or the page closes.
 */
export function DiaryShare() {
  return (
    <div className="flex flex-col gap-8">
      <SharingSection />
      <ConnectorsSection />
    </div>
  );
}

/**
 * Settings > Devices, unless the Diary is on this server for sure and has its own Sharing entry (data/diary-sharing.ts): the connectors, which work wherever
 * the Diary is kept, and file sharing if it is still switched on from before. What has access is always in view and can be taken away. With the Diary switched
 * off for the account there is no Diary menu, so this is the only place: it lists what is left, wherever the Diary is kept, and adds nothing.
 */
export function DiaryAccess() {
  const t = useT();
  const off = useSession().user.diaryEnabled === false;
  const hidden = useSharingHidden();
  const here = off || hidden === true || hidden === null;
  const [on, setOn] = useState(false);
  useEffect(() => {
    if (!here) return;
    let live = true;
    // A failed read shows the section, which says so itself, rather than nothing.
    fetchSharing().then((s) => { if (live) setOn(s.scope !== 'off'); }).catch(() => { if (live) setOn(true); });
    return () => { live = false; };
  }, [here]);
  if (!here) return null;
  return <div data-diary-access="" className="flex flex-col gap-8 empty:hidden">{on && <SharingSection inDevices />}<ConnectorsSection title={t('diary.sh.connAria')} leftOnly={off} /></div>;
}

/** `inDevices`: drawn on Settings > Devices itself, so it points up the page instead of to it. */
function SharingSection({ inDevices }: { inDevices?: boolean }) {
  const t = useT();
  const shell = useContext(ShellContext);
  const [sharing, setSharing] = useState<Sharing | null>(null);
  const [loadError, setLoadError] = useState('');
  const [ack, setAck] = useState(false);
  const [busy, setBusy] = useState(false);
  const [message, setMessage] = useState<{ ok: boolean; text: string } | null>(null);
  const [askOff, setAskOff] = useState(false);
  const live = useRef(true);
  useEffect(() => { live.current = true; return () => { live.current = false; }; }, []);

  const load = useCallback(async () => {
    setLoadError('');
    try { const s = await fetchSharing(); if (live.current) setSharing(s); }
    catch { if (live.current) setLoadError(sharingFailed()); }
  }, []);
  // Read when the tab opens and again when the window comes back into view: sharing can be switched on in Settings meanwhile.
  useEffect(() => {
    void load();
    const onWake = () => { if (document.visibilityState !== 'hidden') void load(); };
    window.addEventListener('focus', onWake);
    return () => window.removeEventListener('focus', onWake);
  }, [load]);

  const state = connectState(sharing);
  const on = !!sharing && sharing.scope !== 'off';
  const scope = sharing?.endpointScope;
  const needsAck = !!sharing && !on && needsCleartextOk(sharing);
  const where = (s: Sharing['scope']) => (s === 'lan' ? t('diary.sh.where.lan') : s === 'public' ? t('diary.sh.where.public') : t('diary.sh.where.off'));

  const turnOn = async () => {
    if (!sharing || !scope || busy) return;
    setBusy(true); setMessage(null);
    try {
      const s = await enableSharing(scope, ack);
      if (live.current) { setSharing(s); setAck(false); setMessage({ ok: true, text: t('diary.sh.isOn', { where: where(s.scope) }) }); }
    } catch (e) { if (live.current) setMessage({ ok: false, text: plainError(e, t('diary.sh.onFailed')) }); }
    finally { if (live.current) setBusy(false); }
  };
  const turnOff = async () => {
    setBusy(true); setMessage(null);
    try {
      const s = await disableSharing();
      if (live.current) { setSharing(s); setMessage({ ok: true, text: t('diary.sh.isOff') }); }
    } catch (e) { if (live.current) setMessage({ ok: false, text: plainError(e, t('diary.sh.offFailed')) }); }
    finally { if (live.current) setBusy(false); }
  };

  return (
    <section aria-label={t('diary.sh.aria')} className="flex flex-col gap-3">
      <h2 className="text-sm font-medium text-fg">{t('diary.sh.title')}</h2>
      <p className="text-sm text-fg-muted">{t('diary.sh.intro')}</p>
      {loadError && (
        <div className="flex flex-wrap items-center gap-2">
          <p role="alert" className="text-sm text-danger">{loadError}</p>
          <Button size="sm" variant="secondary" onClick={() => void load()}>{t('common.tryAgain')}</Button>
        </div>
      )}
      {!sharing && !loadError && <p role="status" className="text-sm text-fg-subtle">{t('diary.sh.checking')}</p>}
      {sharing && (
        <>
          <label className="flex items-start gap-3 text-sm">
            <Switch
              aria-label={t('diary.sh.switchAria')}
              checked={on}
              disabled={busy || (!on && state !== 'ready') || (needsAck && !ack)}
              onCheckedChange={(v) => { if (v) void turnOn(); else setAskOff(true); }}
            />
            <span className="flex flex-col gap-0.5">
              <span className="text-fg">{on ? t('diary.sh.onLabel', { where: where(sharing.scope) }) : t('diary.sh.offLabel')}</span>
              <span className="text-xs text-fg-muted">{on ? t('diary.sh.onHint') : t('diary.sh.offHint')}</span>
            </span>
          </label>
          {needsAck && state === 'ready' && (
            <label className="flex items-start gap-3 text-sm">
              <Switch aria-label={t('diary.sh.ackAria')} checked={ack} disabled={busy} onCheckedChange={setAck} />
              <span className="text-fg-muted">{t('diary.sh.ackText')}</span>
            </label>
          )}
          {!on && state === 'not-offered' && <p className={note}>{t('diary.sh.notOffered')}</p>}
          {!on && state === 'not-eligible' && <p className={note}>{t('diary.sh.notEligible')}</p>}
          {on && sharing.url && (
            <>
              <SecretRow label={t('diary.sh.address')} value={sharing.url} />
              <p className={note}>{t('diary.sh.signIn')} {inDevices ? t('diary.sh.makeHere') : shell ? t('diary.sh.makeOne') : ''}</p>
              {shell && !inDevices && <Button size="sm" variant="outline" className="self-start" onClick={() => shell.openSettings('Devices')}>{t('diary.sh.openDevicesMake')}</Button>}
            </>
          )}
          {!on && state === 'ready' && inDevices && <p className={note}>{t('diary.sh.alsoUseHere')}</p>}
          {!on && state === 'ready' && shell && !inDevices && (
            <>
              <p className={note}>{t('diary.sh.alsoUse')}</p>
              <Button size="sm" variant="ghost" className="self-start" onClick={() => shell.openSettings('Devices')}>{t('diary.sh.openDevices')}</Button>
            </>
          )}
        </>
      )}
      {message && <p role={message.ok ? 'status' : 'alert'} className={message.ok ? 'text-sm text-fg-muted' : 'text-sm text-danger'}>{message.text}</p>}

      <Confirm
        open={askOff}
        title={t('diary.sh.offTitle')}
        body={t('diary.sh.offBody')}
        action={t('diary.sh.offAction')}
        onConfirm={() => { setAskOff(false); void turnOff(); }}
        onClose={() => setAskOff(false)}
      />
    </section>
  );
}

/** `title` where the page around it is not the Diary's. `leftOnly`: only what still has access, with Revoke; nothing to add, and nothing at all when there is none. */
function ConnectorsSection({ title, leftOnly }: { title?: string; leftOnly?: boolean }) {
  const t = useT();
  const [items, setItems] = useState<Connector[] | null>(null);
  const [loadError, setLoadError] = useState('');
  const [name, setName] = useState('');
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState('');
  const [made, setMade] = useState<(MadeConnector & { name: string }) | null>(null);
  const [asking, setAsking] = useState<Connector | null>(null);
  // Once something was listed the section stays, so taking the last one away ends with "No app is connected" and not with a gap.
  const listed = useRef(false);
  if (items?.length) listed.current = true;
  const live = useRef(true);
  useEffect(() => { live.current = true; return () => { live.current = false; }; }, []);

  const load = useCallback(async () => {
    setLoadError('');
    try { const l = await listConnectors(); if (live.current) setItems(l); }
    catch { if (live.current) setLoadError(t('diary.sh.listFailed')); }
  }, []);
  useEffect(() => { void load(); }, [load]);

  const create = async () => {
    const n = name.trim();
    if (busy || !n) return;
    setBusy(true); setError('');
    try {
      const c = await createConnector(n);
      if (!live.current) return;
      setMade({ ...c, name: n }); setName('');
      await load();
    } catch (e) { if (live.current) setError(plainError(e, t('diary.sh.makeFailed'))); }
    finally { if (live.current) setBusy(false); }
  };
  const revoke = async (c: Connector) => {
    setBusy(true); setError('');
    try {
      await revokeConnector(c.id);
      if (live.current && made?.id === c.id) setMade(null);
      await load();
    } catch (e) { if (live.current) setError(plainError(e, t('diary.sh.revokeFailed'))); }
    finally { if (live.current) setBusy(false); }
  };

  if (leftOnly && !listed.current && !loadError) return null;
  return (
    <section aria-label={t('diary.sh.connAria')} className="flex flex-col gap-3 border-t border-border pt-6">
      <h2 className="text-sm font-medium text-fg">{title ?? t('diary.sh.connTitle')}</h2>
      <p className="text-sm text-fg-muted">{t('diary.sh.connIntro')}</p>
      {loadError && (
        <div className="flex flex-wrap items-center gap-2">
          <p role="alert" className="text-sm text-danger">{loadError}</p>
          <Button size="sm" variant="secondary" onClick={() => void load()}>{t('common.tryAgain')}</Button>
        </div>
      )}
      {items === null && !loadError && <p role="status" className="text-sm text-fg-subtle">{t('diary.sh.loadingConn')}</p>}
      {items && items.length === 0 && <p className="text-sm text-fg-subtle">{t('diary.sh.noApp')}</p>}
      {leftOnly && !!items?.length && <p data-diary-off="" className="text-sm text-fg">{t('diary.sh.connOff')}</p>}
      {items && items.length > 0 && (
        <ul aria-label={t('diary.sh.connTitle')} className="flex list-none flex-col">
          {items.map((c) => (
            <li key={c.id} className="flex items-center gap-2 border-t border-border py-2 text-sm first:border-t-0">
              <span className="flex min-w-0 flex-1 flex-col"><span className="break-words text-fg">{c.name}</span><span className={note}>{t('diary.sh.added', { date: day(c.createdAt) })}</span></span>
              <Button variant="outline" size="sm" className="shrink-0 text-danger hover:bg-hover bg-danger/10" disabled={busy} aria-label={t('diary.sh.revokeName', { name: c.name })} onClick={() => setAsking(c)}>{t('diary.sh.revoke')}</Button>
            </li>
          ))}
        </ul>
      )}

      {!leftOnly && (
        <form className="flex flex-wrap items-center gap-2" onSubmit={(e) => { e.preventDefault(); void create(); }}>
          <label htmlFor="diary-connector-name" className="sr-only">{t('diary.sh.nameIt')}</label>
          <Input id="diary-connector-name" className="min-w-0 flex-1" value={name} maxLength={80} disabled={busy} placeholder={t('diary.sh.namePlaceholder')} onChange={(e) => setName(e.target.value)} />
          <Button type="submit" variant="outline" disabled={busy || !name.trim()}>{busy ? t('diary.sh.working') : t('diary.sh.addConn')}</Button>
        </form>
      )}

      {made && (
        <section aria-label={t('diary.sh.newAria')} className="flex flex-col gap-3 rounded-lg p-3 bg-brand/10">
          <p role="status" className="text-sm text-warning">{t('diary.sh.copyNow')}</p>
          <SecretRow label={t('diary.sh.addressFor', { name: made.name })} value={made.url} />
          <SecretRow label={t('diary.sh.credentialFor', { name: made.name })} value={made.token} />
          <Button size="sm" variant="secondary" className="self-start" onClick={() => setMade(null)}>{t('common.done')}</Button>
        </section>
      )}
      {error && <p role="alert" className="text-sm text-danger">{error}</p>}

      <Confirm
        open={asking !== null}
        title={asking ? t('diary.sh.revokeTitle', { name: asking.name }) : ''}
        body={t('diary.sh.revokeBody')}
        action={t('diary.sh.revoke')}
        onConfirm={() => { const c = asking; setAsking(null); if (c) void revoke(c); }}
        onClose={() => setAsking(null)}
      />
    </section>
  );
}
