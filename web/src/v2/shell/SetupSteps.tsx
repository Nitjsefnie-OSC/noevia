import { useCallback, useEffect, useRef, useState, type ReactNode } from 'react';
import { KeyRound, Monitor, Moon, Sun } from 'lucide-react';
import { putRoutingDefault, saveStorage, updateFeatures } from '../../shared/api';
import { connectProvider, ProviderKept } from './ProvidersSection';
import { Button } from '../components/ui/button';
import { SecretInput } from '../components/SecretInput';
import { Input } from '../components/ui/input';
import { Switch } from '../components/ui/switch';
import { cn } from '../lib/utils';
import { plainError } from '../lib/errors';
import { passkeyIpNote, type PasskeySupport } from '../lib/get-in-model';
import { providerPresets } from '../lib/setup-model';
import '../i18n/common';
import '../i18n/account';
import '../i18n/setup';
import '../i18n/auth';
import { useT } from '../i18n';
import { addPasskey } from '../data/passkeys';
import { connectDrive, disconnectDrive, fetchBackupStatus, type BackupStatus } from '../data/backup-api';
import type { ThemeChoice } from './theme';
import { DriveSection, RecoveryKey, type Working } from './BackupsPane';
import { Field } from './GetIn';
import { useVisibleInterval } from '../lib/poll';

// The five optional steps of the setup wizard (B3/B4), each a small card of its own. They are classic's SetupWizard steps
// (provider, diary, backup, prefs, passkey) on the same requests; the wording is for a first-time owner. Nothing here keeps
// a secret beyond the box it was typed in: an API key is sent once and cleared.

const hint = 'text-xs text-fg-subtle';
export const ErrorLine = ({ children }: { children: ReactNode }) => <p role="alert" className="text-sm text-danger">{children}</p>;

/** Skip and continue buttons share one row that wraps on a phone. */
const Actions = ({ children }: { children: ReactNode }) => <div className="flex flex-wrap gap-2">{children}</div>;

// ---------- AI service ----------

export function ProviderStep({ onDone, onSkip }: { onDone: () => void; onSkip: () => void }) {
  const t = useT();
  const presets = providerPresets();
  const [preset, setPreset] = useState('custom');
  const [label, setLabel] = useState('');
  const [baseUrl, setBaseUrl] = useState('');
  const [apiKey, setApiKey] = useState('');
  const [model, setModel] = useState('');
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState('');
  const pick = (id: string) => {
    const p = presets.find((x) => x.id === id);
    if (!p) return;
    setPreset(id); setLabel(id === 'custom' ? '' : p.label); setBaseUrl(p.url); setError('');
  };
  const connect = async () => {
    if (!label.trim() || !baseUrl.trim() || busy) return;
    setBusy(true); setError('');
    try {
      // Kept first, then tested by the saved row's own id, and taken out again if the test fails.
      await connectProvider({ label, baseUrl, apiKey, model, context: '', shared: false });
      setApiKey('');
      onDone();
    } catch (e) {
      setError(e instanceof ProviderKept ? t('account.conn.provFail.kept') : plainError(e, t('account.conn.provFail.connect')));
    } finally { setBusy(false); }
  };
  return (
    <div className="flex flex-col gap-4">
      <p className="text-sm text-fg-muted">{t('setup.provider.intro')}</p>
      <label className="flex flex-col gap-1.5 text-sm">
        <span className="text-fg-muted">{t('account.prov.kind')}</span>
        <select aria-label={t('account.prov.kind')} value={preset} onChange={(e) => pick(e.target.value)} className="min-h-touch w-full rounded-md bg-field px-2 text-sm text-fg outline-none focus-visible:ring-2 focus-visible:ring-brand">
          {presets.map((p) => <option key={p.id} value={p.id}>{p.label}</option>)}
        </select>
      </label>
      <Field label={t('account.prov.name')} hint={t('account.prov.nameHint')}><Input value={label} maxLength={80} onChange={(e) => setLabel(e.target.value)} /></Field>
      <Field label={t('account.prov.url')} hint={t('account.prov.urlHint')}><Input value={baseUrl} autoCapitalize="none" autoCorrect="off" spellCheck={false} onChange={(e) => { setBaseUrl(e.target.value); setError(''); }} /></Field>
      <Field label={t('account.prov.key')} hint={t('account.prov.keyHint')}><SecretInput value={apiKey} onChange={(e) => setApiKey(e.target.value)} /></Field>
      <Field label={t('account.prov.model')} hint={t('account.prov.modelHint')}><Input value={model} onChange={(e) => setModel(e.target.value)} /></Field>
      {error && <ErrorLine>{error}</ErrorLine>}
      <Actions>
        <Button variant="brand" disabled={!label.trim() || !baseUrl.trim() || busy} onClick={() => void connect()}>{busy ? t('account.devices.connecting') : t('account.prov.connect')}</Button>
        <Button variant="outline" disabled={busy} onClick={onSkip}>{t('setup.skip')}</Button>
      </Actions>
      <p className={hint}>{t('setup.provider.later')}</p>
    </div>
  );
}

// ---------- Diary ----------

export function DiaryStep({ enabled, onEnabled, onDone, member }: { enabled: boolean; onEnabled: (v: boolean) => void; onDone: () => void; member: boolean }) {
  const t = useT();
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState('');
  const [stored, setStored] = useState(false);
  const toggle = async (v: boolean) => {
    if (busy) return;
    setBusy(true); setError('');
    try { const saved = await updateFeatures(v); onEnabled(saved.diaryEnabled); }
    catch { setError(t('setup.diary.saveFailed')); }
    finally { setBusy(false); }
  };
  const keepHere = async () => {
    setBusy(true); setError('');
    try { await saveStorage({ kind: 'local', baseUrl: '', username: '', corpusRoot: '', secret: '' }); setStored(true); }
    catch (e) { setError(plainError(e, t('setup.diary.setupFailed'))); }
    finally { setBusy(false); }
  };
  return (
    <div className="flex flex-col gap-4" aria-busy={busy}>
      {member && <p className="text-sm text-fg-muted">{t('setup.diary.member')}</p>}
      <label className="flex items-start gap-3 text-sm">
        <Switch aria-label={t('setup.diary.turnOn')} checked={enabled} disabled={busy} onCheckedChange={(v) => void toggle(v)} />
        <span className="flex flex-col">
          <span className="text-fg">{t('setup.diary.turnOn')}</span>
          <span className={hint}>{t('setup.diary.turnOnHint')}</span>
        </span>
      </label>
      {enabled ? (
        <div className="flex flex-col gap-2 rounded-lg bg-surface p-3">
          <p className="text-sm text-fg">{t('setup.diary.where')}</p>
          {stored
            ? <p role="status" className="text-sm text-success">{t('setup.diary.stored')}</p>
            : <Button variant="outline" className="self-start" disabled={busy} onClick={() => void keepHere()}>{busy ? t('common.saving') : t('setup.diary.keepHere')}</Button>}
          <p className={hint}>{t('setup.diary.elsewhere')}</p>
        </div>
      ) : <p className="text-sm text-fg-muted">{t('setup.diary.off')}</p>}
      {error && <ErrorLine>{error}</ErrorLine>}
      <Actions>
        <Button variant="brand" disabled={busy} onClick={onDone}>{t('common.continue')}</Button>
        {enabled && !stored && <Button variant="outline" disabled={busy} onClick={onDone}>{t('setup.skip')}</Button>}
      </Actions>
    </div>
  );
}

// ---------- Backups ----------

/** Reads whether this server offers a Google Drive copy of backups; null when it does not or the read is refused (classic's rule: backups on and Google sign-in available). */
export async function readBackupOffer(): Promise<BackupStatus | null> {
  try { const s = await fetchBackupStatus(); return s.enabled && s.google?.configured ? s : null; } catch { return null; }
}

export function BackupStep({ offer, reload, onDone }: { offer: BackupStatus; reload: () => Promise<unknown>; onDone: () => void }) {
  const t = useT();
  const [working, setWorking] = useState<Working>('');
  const [error, setError] = useState('');
  const g = offer.google;
  const pending = g?.state === 'pending';
  // While Google waits for the person to approve the code, look again every few seconds.
  useVisibleInterval(pending, reload, 3000);
  const run = async (kind: Exclude<Working, ''>, action: () => Promise<unknown>, failed: string) => {
    if (working) return;
    setWorking(kind); setError('');
    try { await action(); } catch (e) { setError(plainError(e, failed)); }
    finally { setWorking(''); void reload(); }
  };
  const connected = g?.state === 'connected';
  return (
    <div className="flex flex-col gap-4">
      <p className="text-sm text-fg-muted">{t('setup.backup.intro')}</p>
      {connected
        ? <p role="status" className="text-sm text-success">{g?.email ? t('setup.backup.connectedAs', { email: g.email }) : t('setup.backup.connected')}</p>
        : g && <DriveSection google={g} working={working} locked={!!working} reload={async () => { await reload(); }}
            onConnect={() => void run('connect', connectDrive, t('account.backups.driveUnreachable'))}
            onCancel={() => void run('cancel', disconnectDrive, t('account.backups.cancelFailed'))}
            onCopy={() => undefined} onDisconnect={() => undefined} />}
      {offer.ready && <RecoveryKey />}
      {error && <ErrorLine>{error}</ErrorLine>}
      <Actions>
        {connected ? <Button variant="brand" onClick={onDone}>{t('common.continue')}</Button> : <Button variant="outline" onClick={onDone}>{t('setup.skip')}</Button>}
      </Actions>
    </div>
  );
}

// ---------- Look and behaviour ----------

export function PrefsStep({ theme, setTheme, member, onDone }: { theme: ThemeChoice; setTheme: (t: ThemeChoice) => void; member: boolean; onDone: () => void }) {
  const t = useT();
  const [auto, setAuto] = useState(true);
  const [busy, setBusy] = useState(false);
  const save = async () => {
    setBusy(true);
    // Best effort, like classic: this can be changed later under Settings > Engine, so a failure must not block the way forward.
    try { await putRoutingDefault(auto ? 'auto' : 'manual'); } catch { /* changeable later */ }
    setBusy(false);
    onDone();
  };
  return (
    <div className="flex flex-col gap-4">
      <p className="text-sm text-fg-muted">{t('setup.prefs.intro')}</p>
      <div role="radiogroup" aria-label={t('setup.prefs.theme')} className="grid grid-cols-3 gap-2">
        {([['system', t('setup.prefs.system'), Monitor], ['light', t('setup.prefs.light'), Sun], ['dark', t('setup.prefs.dark'), Moon]] as const).map(([id, text, Icon]) => (
          <button key={id} type="button" role="radio" aria-checked={theme === id} onClick={() => setTheme(id)}
            className={cn('flex min-w-0 flex-col items-center gap-1.5 rounded-lg p-3 text-center text-sm hover:bg-hover bg-surface', theme === id && 'ring-2 ring-brand')}>
            <Icon className="size-5 text-fg-muted" strokeWidth={1.75} />
            <span className="min-w-0 break-words">{text}</span>
          </button>
        ))}
      </div>
      <label className="flex items-start gap-3 text-sm">
        <Switch aria-label={t('setup.prefs.pickModel')} checked={auto} onCheckedChange={setAuto} />
        <span className="flex flex-col">
          <span className="text-fg">{t('setup.prefs.pickModelLabel')}</span>
          <span className={hint}>{t('setup.prefs.pickModelHint')}{member ? '' : ` ${t('setup.prefs.changeEngine')}`}</span>
        </span>
      </label>
      <Actions>
        <Button variant="brand" disabled={busy} onClick={() => void save()}>{busy ? t('common.saving') : t('setup.prefs.saveContinue')}</Button>
        <Button variant="outline" disabled={busy} onClick={onDone}>{t('setup.skip')}</Button>
      </Actions>
    </div>
  );
}

// ---------- Passkey ----------

/** The passkey step and the "Secure your account" screen share this body: create one, or set it up later. */
/** `add` is the passkey ceremony (a test hands in a stand-in, since a device prompt cannot run without a real browser and authenticator). */
export function PasskeyChoice({ support, onCreated, onLater, laterLabel, busyOverride, add = () => addPasskey('Primary passkey') }: { support: PasskeySupport; onCreated: () => void; onLater: () => void; laterLabel?: string; busyOverride?: boolean; add?: () => Promise<void> }) {
  const t = useT();
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState('');
  const live = useRef(true);
  useEffect(() => { live.current = true; return () => { live.current = false; }; }, []);
  const create = useCallback(async () => {
    setBusy(true); setError('');
    try { await add(); if (live.current) onCreated(); }
    catch (e) { if (live.current) setError(e instanceof Error && e.message ? e.message : t('setup.passkey.failed')); }
    finally { if (live.current) setBusy(false); }
  }, [onCreated, add]);
  const locked = busy || !!busyOverride;
  return (
    <div className="flex flex-col gap-4">
      <p className="text-sm text-fg-muted">{t('setup.passkey.intro')}</p>
      {support === 'ip-address' && <p className={hint}>{passkeyIpNote()}</p>}
      {support === 'no-browser' && <p className={hint}>{t('setup.passkey.noBrowser')}</p>}
      {error && <ErrorLine>{error}</ErrorLine>}
      <Actions>
        {support === 'ok' && <Button variant="brand" disabled={locked} onClick={() => void create()}><KeyRound />{busy ? t('auth.waitingDevice') : t('setup.passkey.create')}</Button>}
        <Button variant="outline" disabled={locked} onClick={onLater}>{laterLabel ?? t('setup.passkey.later')}</Button>
      </Actions>
      <p className={hint}>{t('setup.passkey.manage')}</p>
    </div>
  );
}
