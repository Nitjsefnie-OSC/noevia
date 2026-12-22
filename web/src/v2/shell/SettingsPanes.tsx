import { useContext, useEffect, useState } from 'react';
import { LogOut } from 'lucide-react';
import { cn } from '../lib/utils';
import { plainError } from '../lib/errors';
import { Button } from '../components/ui/button';
import { Input } from '../components/ui/input';
import { Switch } from '../components/ui/switch';
import { Row, Section, Choice } from './settings-ui';
import { MfaSection } from './MfaSection';
import { NovieDiarySwitch } from './NovieDiarySwitch';
export { StorageSection } from './StorageSection';
import { AutoRolesEditor } from './AutoRolesEditor';
import '../i18n/engine';
import {
  apiFetch, fetchFramingPreferences, fetchInstalledModels, fetchProfile, fetchProviders,
  fetchReasoningSettings, fetchRoutingDefault, fetchRoutingMode, fetchVaultMirrorPreferences, putRoutingDefault, revokeSession,
  removePasskey, renamePasskey, saveFramingPreferences, saveRoutingMode, saveVaultMirrorPreferences, updateFeatures, updateProfile,
  type FramingPreferences, type PasskeyInfo, type RoutingModeSettings, type SessionInfo,
} from '../../shared/api';
import { invalidateReasoningSettings } from '../../shared/model-reads';
import { modelDisplayName } from '../../shared/model-display-name';
import type { InstalledModel, Provider } from '../../shared/types';
import { SessionContext, useSession } from '../data/session';
import { useChatGptAccountModels } from '../data/chatgpt-models';
import { addPasskey } from '../data/passkeys';
import { cleanPasskeyName, currentPasskeySupport, defaultPasskeyName, passkeyIpNote, PASSKEY_NAME_MAX } from '../lib/get-in-model';
import { useUnfinishedSetting } from '../lib/unfinished';
import { LOCALE_OPTIONS, NOTIFICATION_EVENTS, applyPreferencesLocally, savePreferences, useAccountPreferences, type NotificationEvent } from '../../shared/user-preferences';
import '../i18n/common';
import '../i18n/auth';
import '../i18n/settings';
import '../i18n/shell';
import { t as tNow, useT, type V2Key } from '../i18n';
import { formatDateTime } from '../i18n/format';
import { relativeTime } from '../../shared/spaces-format';
import { notificationsEnabled, setNotificationsEnabled } from '../../shared/notify';

// Settings pages on the live endpoints. Connections (storage sign-in, Google Drive) are built here in v2 (ConnectorsSection,
// StorageSection). ChatGPT and AI services live on Models & connections (surfaces/EngineConnections.tsx); Integrations links there.

/** The sentence a failure carries for the person: the server's own wording (#863) when it sent one, else the message. */
function userFacingMessage(e: unknown): string | undefined {
  if (!(e instanceof Error)) return undefined;
  const own = (e as Error & { userMessage?: unknown }).userMessage;
  return plainError(typeof own === 'string' && own ? new Error(own) : e, '');
}

/** A long-lived account can hold hundreds of sign-ins (#231): the list opens with this device and the 5 most recent others, and each "Show more" adds 20. */
const OTHERS_FIRST = 5;
const OTHERS_STEP = 20;

export { Section, Row, Choice } from './settings-ui';

function useLoad<T>(load: () => Promise<T>, deps: unknown[] = []): [T | null, (v: T) => void, string] {
  const [value, setValue] = useState<T | null>(null);
  const [error, setError] = useState('');
  useEffect(() => {
    let live = true;
    load().then((v) => { if (live) { setValue(v); setError(''); } }).catch(() => { if (live) setError(tNow('settings.loadFailed')); });
    return () => { live = false; };
  }, deps);
  return [value, setValue, error];
}

/** Shown in place of a control whose settings failed to load, so no false default is presented as the real value. */
function LoadFailed() {
  const t = useT();
  return <p className="text-xs text-danger">{t('settings.loadFailed')}</p>;
}

const when = (ms: number) => formatDateTime(ms);

/** #231: this device first (only when the server flags it with `current: true`; any other value counts as not current), then the rest, most recently used first. */
function splitSessions(sessions: SessionInfo[]): { thisDevice: SessionInfo | null; others: SessionInfo[] } {
  const index = sessions.findIndex((s) => s.current === true);
  const rest = sessions.filter((_, i) => i !== index);
  const stamp = (s: SessionInfo) => (typeof s.lastSeenAt === 'number' ? s.lastSeenAt : 0) || (typeof s.createdAt === 'number' ? s.createdAt : 0);
  return { thisDevice: index >= 0 ? sessions[index] : null, others: rest.sort((a, b) => stamp(b) - stamp(a)) };
}

/** One signed-in device: rows wrap on a phone, and the button keeps a 44 px touch target there. */
function DeviceRow({ label, seen, action, actionLabel, onAction }: { label: string; seen: string; action: string; actionLabel: string; onAction: () => void }) {
  return (
    <li className="flex min-h-touch flex-wrap items-center gap-3 rounded-lg bg-surface p-3">
      <span className="flex min-w-0 flex-1 basis-40 flex-col">
        <span className="break-words text-sm text-fg">{label}</span>
        <span className="break-words text-xs text-fg-muted">{seen}</span>
      </span>
      <Button size="sm" variant="ghost" className="max-md:min-h-touch" aria-label={actionLabel} onClick={onAction}>{action}</Button>
    </li>
  );
}

/** Send key and notifications: the account's choices (shared with the classic UI) plus this device's permission. */
export function PreferencesSection({ act, part }: { act: (fn: () => Promise<unknown>, done: string | (() => string)) => Promise<boolean>; part: 'send' | 'notify' }) {
  const t = useT();
  const prefs = useAccountPreferences();
  const supported = typeof window !== 'undefined' && 'Notification' in window;
  const [permission, setPermission] = useState<string>(supported ? Notification.permission : 'unsupported');
  const [device, setDevice] = useState(() => supported && Notification.permission === 'granted' && notificationsEnabled());
  const turnDevice = async (on: boolean) => {
    if (!on) { setNotificationsEnabled(false); setDevice(false); return; }
    const result = Notification.permission === 'granted' ? 'granted' : await Notification.requestPermission();
    setPermission(result);
    if (result === 'granted') { setNotificationsEnabled(true); setDevice(true); }
  };
  if (part === 'send') {
    return (
      <Section title={t('settings.chat.sendTitle')} hint={t('settings.prefs.hint')}>
      <Row label={t('settings.prefs.sendWith')} isDefault={prefs.sendKey === 'enter'} onReset={() => void act(() => savePreferences({ sendKey: 'enter' }), t('settings.prefs.sendSaved'))} hint={prefs.sendKey === 'enter' ? t('settings.prefs.sendEnter') : t('settings.prefs.sendMod')}>
        <span role="radiogroup" aria-label={t('settings.prefs.sendWith')} className="inline-flex rounded-md p-0.5 text-sm bg-field">
          {([['enter', 'Enter'], ['mod-enter', '⌘/Ctrl+Enter']] as const).map(([id, label]) => (
            <button key={id} type="button" role="radio" aria-checked={prefs.sendKey === id} onClick={() => void act(() => savePreferences({ sendKey: id }), t('settings.prefs.sendSaved'))}
              className={cn('h-7 rounded-sm px-2.5', prefs.sendKey === id ? 'bg-selected text-fg' : 'text-fg-muted hover:text-fg')}>{label}</button>
          ))}
        </span>
      </Row>
      </Section>
    );
  }
  return (
    <Section title={t('settings.general.notifyTitle')} hint={t('settings.prefs.hint')}>
      <Row label={t('settings.prefs.notifyDevice')} hint={permission === 'denied' ? t('settings.prefs.notifyBlocked') : permission === 'unsupported' ? t('settings.prefs.notifyUnsupported') : t('settings.prefs.notifyBackground')}>
        <Switch aria-label={t('settings.prefs.notifyDevice')} checked={device} disabled={!supported || permission === 'denied'} onCheckedChange={(v) => void turnDevice(v)} />
      </Row>
      {NOTIFICATION_EVENTS.map((ev) => (
        <Row key={ev.id} label={t(`settings.prefs.${ev.id}` as V2Key)} isDefault={prefs.notifications[ev.id as NotificationEvent]} onReset={() => void act(() => savePreferences({ notifications: { [ev.id]: true } }), t('settings.prefs.notifySaved'))} hint={t(`settings.prefs.${ev.id}Hint` as V2Key)}>
          <Switch aria-label={t(`settings.prefs.${ev.id}` as V2Key)} checked={prefs.notifications[ev.id as NotificationEvent]} onCheckedChange={(v) => void act(() => savePreferences({ notifications: { [ev.id]: v } }), t('settings.prefs.notifySaved'))} />
        </Row>
      ))}
    </Section>
  );
}

/** The interface language and the format of dates and numbers: the account's `locale` preference (shared with the classic UI). It applies the moment it is picked, and
 *  is saved to the account; a save that fails puts the previous language back. */
export function LanguageSection({ act }: { act: (fn: () => Promise<unknown>, done: string | (() => string)) => Promise<boolean> }) {
  const t = useT();
  const prefs = useAccountPreferences();
  const choose = (locale: string) => {
    if (locale === prefs.locale) return;
    const undo = applyPreferencesLocally({ locale });
    // The confirmation is worded when the save returns, so it is in the language just chosen.
    void act(() => savePreferences({ locale }), () => tNow('settings.language.saved')).then((ok) => { if (!ok) undo(); });
  };
  return (
    <Section title={t('settings.language.title')} hint={t('settings.language.hint')}>
      <Row label={t('settings.language.label')} isDefault={prefs.locale === 'system'} onReset={() => choose('system')}>
        <select aria-label={t('settings.language.label')} value={prefs.locale} onChange={(e) => choose(e.currentTarget.value)}
          className="min-h-touch max-w-full rounded-md bg-field px-2 text-sm text-fg outline-none focus-visible:ring-2 focus-visible:ring-brand">
          {LOCALE_OPTIONS.map(([id, label]) => <option key={id} value={id}>{id === 'system' ? t('settings.language.system') : label}</option>)}
        </select>
      </Row>
    </Section>
  );
}

/** Passkeys: list, add (named, with the device prompt), rename and remove. */
export function PasskeysSection({ passkeys, act }: { passkeys: PasskeyInfo[]; act: (fn: () => Promise<unknown>, done: string | (() => string)) => Promise<boolean> }) {
  const t = useT();
  const [naming, setNaming] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [renamingId, setRenamingId] = useState<string | null>(null);
  const [renameValue, setRenameValue] = useState('');
  const [renamingBusy, setRenamingBusy] = useState(false);
  const [support] = useState(currentPasskeySupport);
  const add = async () => {
    if (naming === null) return;
    setBusy(true);
    try { if (await act(() => addPasskey(cleanPasskeyName(naming, passkeys.length)), t('settings.passkeys.added'))) setNaming(null); }
    finally { setBusy(false); }
  };
  const saveRename = async (k: PasskeyInfo) => {
    const next = renameValue.trim();
    if (!next || next === (k.name || '').trim()) return;
    setRenamingBusy(true);
    try { if (await act(() => renamePasskey(k.id, next), t('settings.passkeys.renamed'))) setRenamingId(null); }
    finally { setRenamingBusy(false); }
  };
  return (
    <Section title={t('settings.passkeys.title')} hint={t('settings.passkeys.hint')}>
      {passkeys.length === 0 && <p className="text-xs text-fg-subtle">{t('settings.passkeys.none')}</p>}
      {passkeys.map((k) => {
        const hint = k.lastUsedAt
          ? t('settings.passkeys.lastUsed', { base: k.backedUp ? t('settings.passkeys.synced') : t('settings.passkeys.deviceOnly'), when: when(k.lastUsedAt) })
          : k.backedUp ? t('settings.passkeys.synced') : t('settings.passkeys.deviceOnly');
        if (renamingId === k.id) {
          const trimmed = renameValue.trim();
          const unchanged = !trimmed || trimmed === (k.name || '').trim();
          return (
            <form key={k.id} data-passkey-rename-form={k.id} className="flex flex-col gap-2 rounded-lg bg-surface p-3" onSubmit={(e) => { e.preventDefault(); void saveRename(k); }}>
              <Input
                value={renameValue}
                maxLength={PASSKEY_NAME_MAX}
                aria-label={t('settings.passkeys.renameLabel')}
                disabled={renamingBusy}
                onChange={(e) => setRenameValue(e.target.value)}
                onKeyDown={(e) => { if (e.key === 'Escape' && !renamingBusy) { e.preventDefault(); setRenamingId(null); } }}
                autoFocus
              />
              <span className="flex flex-wrap gap-2">
                <Button type="submit" size="sm" variant="brand" className="max-md:min-h-touch" disabled={renamingBusy || unchanged}>{t('common.save')}</Button>
                <Button type="button" size="sm" variant="ghost" className="max-md:min-h-touch" disabled={renamingBusy} onClick={() => setRenamingId(null)}>{t('common.cancel')}</Button>
              </span>
            </form>
          );
        }
        return (
          <Row key={k.id} label={k.name || t('settings.passkeys.unnamed')} hint={hint}>
            <span className="flex shrink-0 items-center gap-1">
              <Button size="sm" variant="ghost" className="max-md:min-h-touch" data-passkey-rename={k.id} onClick={() => { setNaming(null); setRenamingId(k.id); setRenameValue(k.name || ''); }}>{t('settings.passkeys.rename')}</Button>
              <Button size="sm" variant="ghost" className="max-md:min-h-touch" data-passkey-remove={k.id} onClick={() => void act(() => removePasskey(k.id), t('settings.passkeys.removed'))}>{t('common.remove')}</Button>
            </span>
          </Row>
        );
      })}
      {support !== 'ok' && <p className="text-xs text-fg-subtle">{support === 'ip-address' ? passkeyIpNote() : t('settings.passkeys.unsupported')}</p>}
      {support === 'ok' && naming === null && <Button variant="secondary" className="self-start" onClick={() => { setRenamingId(null); setNaming(defaultPasskeyName(passkeys.length)); }}>{t('settings.passkeys.add')}</Button>}
      {support === 'ok' && naming !== null && (
        <form className="flex flex-col gap-3 rounded-lg bg-surface p-3" onSubmit={(e) => { e.preventDefault(); void add(); }}>
          <label className="flex flex-col gap-1.5 text-sm">
            <span className="text-xs text-fg-muted">{t('settings.passkeys.nameLabel')}</span>
            <Input value={naming} maxLength={PASSKEY_NAME_MAX} onChange={(e) => setNaming(e.target.value)} autoFocus />
            <span className="text-xs text-fg-subtle">{t('settings.passkeys.nameHint')}</span>
          </label>
          <span className="flex gap-2">
            <Button type="submit" variant="brand" disabled={busy}>{busy ? t('auth.waitingDevice') : t('settings.passkeys.addButton')}</Button>
            <Button type="button" variant="ghost" disabled={busy} onClick={() => setNaming(null)}>{t('common.cancel')}</Button>
          </span>
        </form>
      )}
    </Section>
  );
}

export function AccountPane() {
  const t = useT();
  const { user, signOut, setDiaryEnabled } = useSession();
  const [tick, setTick] = useState(0);
  const [profile, , error] = useLoad(fetchProfile, [tick]);
  const [name, setName] = useState(user.displayName);
  // The status is kept as words or as a function that words it: a confirmation worded at render time follows a language whose words arrive a moment later.
  const [status, setStatus] = useState<string | (() => string)>('');
  const [othersShown, setOthersShown] = useState(OTHERS_FIRST);
  const act = async (fn: () => Promise<unknown>, done: string | (() => string)) => {
    setStatus('');
    try { await fn(); setStatus(() => done); setTick((n) => n + 1); return true; } catch (e) { setStatus(userFacingMessage(e) || t('common.didNotSave')); return false; }
  };
  const { thisDevice, others } = splitSessions(profile?.sessions ?? []);
  const total = others.length + (thisDevice ? 1 : 0);
  const shownCount = Math.min(othersShown, others.length) + (thisDevice ? 1 : 0);
  const passkeys: PasskeyInfo[] = profile?.passkeys ?? [];
  const diary = profile?.user.diaryEnabled ?? user.diaryEnabled;
  return (
    <>
      <Section title={t('settings.account.profile')} hint={t(user.role === 'admin' ? 'settings.account.signedInAdmin' : 'settings.account.signedInAs', { username: user.username })}>
        <label className="flex flex-col gap-1.5 text-sm">
          <span className="text-xs text-fg-muted">{t('settings.account.displayName')}</span>
          <span className="flex gap-2">
            <Input value={name} onChange={(e) => setName(e.target.value)} maxLength={80} />
            <Button variant="secondary" disabled={!name.trim() || name === (profile?.user.displayName ?? user.displayName)} onClick={() => void act(() => updateProfile(name.trim()), t('settings.account.nameSaved'))}>{t('common.save')}</Button>
          </span>
        </label>
        <Row label={t('settings.account.diary')} hint={t('settings.account.diaryHint')}>
          <Switch aria-label={t('settings.account.diary')} checked={diary} onCheckedChange={(v) => void act(async () => { const saved = await updateFeatures(v); setDiaryEnabled(saved.diaryEnabled); }, v ? t('settings.account.diaryOn') : t('settings.account.diaryOff'))} />
        </Row>
        {diary && <NovieDiarySwitch admin={user.role === 'admin'} />}
      </Section>
      <PasskeysSection passkeys={passkeys} act={act} />
      <MfaSection username={user.username} onStatus={(message) => setStatus(message)} />
      <Section title={t('settings.devices.title')}>
        <ul className="flex flex-col gap-3">
          {thisDevice && (
            <DeviceRow key={thisDevice.id} label={t('settings.devices.thisDevice')} seen={t('settings.devices.lastSeen', { when: relativeTime(thisDevice.lastSeenAt, t.locale) })}
              action={t('common.signOut')} actionLabel={t('settings.devices.signOutNamed', { device: t('settings.devices.thisDevice') })}
              onAction={() => void signOut().catch(() => window.alert(t('shell.signOutFailed')))} />
          )}
          {others.slice(0, othersShown).map((s) => {
            const name = (s.userAgent || t('settings.devices.another')).slice(0, 60);
            return <DeviceRow key={s.id} label={name} seen={t('settings.devices.lastSeen', { when: relativeTime(s.lastSeenAt, t.locale) })}
              action={t('common.signOut')} actionLabel={t('settings.devices.signOutNamed', { device: name })}
              onAction={() => void act(() => revokeSession(s.id), t('settings.devices.signedOut'))} />;
          })}
        </ul>
        {others.length > OTHERS_FIRST && (
          <>
            <p role="status" aria-live="polite" aria-atomic="true" className="text-xs text-fg-muted">{t('settings.devices.count', { total, shown: shownCount })}</p>
            <div className="flex flex-wrap gap-2">
              {othersShown < others.length && <Button size="sm" variant="ghost" className="max-md:min-h-touch" onClick={() => setOthersShown((n) => n + OTHERS_STEP)}>{t('settings.devices.showMore')}</Button>}
              {othersShown > OTHERS_FIRST && <Button size="sm" variant="ghost" className="max-md:min-h-touch" onClick={() => setOthersShown(OTHERS_FIRST)}>{t('settings.devices.showFewer')}</Button>}
            </div>
          </>
        )}
      </Section>
      {(status || error) && <p role="status" className="text-xs text-fg-muted">{(typeof status === 'function' ? status() : status) || error}</p>}
      <Button variant="secondary" className="self-start" onClick={() => void signOut().catch(() => window.alert(t('shell.signOutFailed')))}><LogOut /> {t('common.signOut')}</Button>
    </>
  );
}

export { ConnectorsSection } from './ConnectorsSection';

export function PrivacyPane({ onOpenData }: { onOpenData?: () => void } = {}) {
  const t = useT();
  const session = useContext(SessionContext);
  const isAdmin = session ? session.user.role === 'admin' : false;
  const [routing, setRouting, routingError] = useLoad<RoutingModeSettings>(fetchRoutingMode);
  const [framing, setFraming, framingError] = useLoad<FramingPreferences>(fetchFramingPreferences);
  const [mirror, setMirror, mirrorError] = useLoad(fetchVaultMirrorPreferences);
  const [providers, setProviders] = useState<Provider[] | null>(null);
  const [status, setStatus] = useState('');
  const fail = (e: unknown) => setStatus(plainError(e, t('common.didNotSave')));
  const mode = (routing?.storedMode ?? routing?.mode ?? 'local') as 'local' | 'cloud' | 'hybrid';
  const allowed = routing?.allowed ?? ['local'];
  const cloudProviderId = isAdmin && routing?.enabled && (mode === 'cloud' || mode === 'hybrid') ? routing.cloud?.providerId ?? '' : '';
  useEffect(() => {
    if (!isAdmin || !cloudProviderId) { setProviders(null); return; }
    let live = true;
    fetchProviders().then((v) => { if (live) setProviders(v.providers ?? []); }).catch(() => { if (live) setProviders([]); });
    return () => { live = false; };
  }, [isAdmin, cloudProviderId]);
  const cloudIsChatGpt = isAdmin && !!cloudProviderId && (cloudProviderId === 'chatgpt-oauth' || providers?.some((p) => p.id === cloudProviderId && p.kind === 'chatgpt-oauth') === true);
  const { models: offeredModels } = useChatGptAccountModels(cloudIsChatGpt);
  const unofferedCloud = cloudIsChatGpt && offeredModels !== null && routing?.cloud
    ? (['fast', 'smart', 'code'] as const)
      .map((role) => ({ role, model: routing.cloud![role] }))
      .filter((entry) => !!entry.model && !offeredModels.includes(entry.model))
    : [];
  const saveRouting = (patch: Partial<Pick<RoutingModeSettings, 'mode' | 'whenSensitive'>>) => {
    if (!routing?.cloud && (patch.mode ?? mode) !== 'local') { setStatus(t('settings.privacy.needCloud')); return; }
    void saveRoutingMode({ mode: patch.mode ?? mode, whenSensitive: patch.whenSensitive ?? routing?.whenSensitive ?? 'ask', cloud: routing?.cloud ?? { providerId: '', fast: '', smart: '', code: '' } })
      .then((r) => { setRouting(r); setStatus(t('settings.saved')); }).catch(fail);
  };
  const modeLabels = { local: t('settings.privacy.modeLocal'), hybrid: t('settings.privacy.modeHybrid'), cloud: t('settings.privacy.modeCloud') };
  const roleNames = { fast: t('engine.role.fast'), smart: t('engine.role.smart'), code: t('engine.role.code') };
  return (
    <>
      <Section title={t('settings.privacy.whereTitle')} hint={t('settings.privacy.whereHint')}>
        {routing?.enabled === false && <p className="text-xs text-fg-subtle">{t('settings.privacy.cloudOff')}</p>}
        {routingError && <LoadFailed />}
        {routing?.enabled && (
          <>
            <Choice label={t('settings.privacy.routing')} value={mode} onChange={(v) => saveRouting({ mode: v })}
              options={([['local', modeLabels.local], ['hybrid', modeLabels.hybrid], ['cloud', modeLabels.cloud]] as const).filter(([id]) => allowed.includes(id))} />
            <Choice label={t('settings.privacy.sensitive')} value={routing.whenSensitive ?? 'ask'} onChange={(v) => saveRouting({ whenSensitive: v })}
              options={[['ask', t('settings.privacy.sensitiveAsk')], ['local', t('settings.privacy.sensitiveLocal')]] as const} />
            {unofferedCloud.length > 0 && (
              <div role="alert" className="flex flex-col gap-1 rounded-md bg-warning/10 p-3 text-xs text-warning">
                {unofferedCloud.map((entry) => (
                  <p key={entry.role}>
                    <strong className="font-medium">{roleNames[entry.role]}</strong>{' '}
                    <span className="font-mono">{entry.model}</span>: {t('engine.who.notOffered')}
                  </p>
                ))}
              </div>
            )}
          </>
        )}
      </Section>
      <Section title={t('settings.privacy.organising')}>
        {framingError || mirrorError ? <LoadFailed /> : null}
        {!framingError && (
          <>
            <Row label={t('settings.privacy.acceptTags')} hint={t('settings.privacy.acceptTagsHint')}>
              <Switch aria-label={t('settings.privacy.acceptTags')} checked={!!framing?.autoAccept} disabled={!framing}
                onCheckedChange={(v) => void saveFramingPreferences({ autoAccept: v }).then((r) => setFraming(r)).catch(fail)} />
            </Row>
            <Row label={t('settings.privacy.keepThinking')} hint={t('settings.privacy.keepThinkingHint')}>
              <Switch aria-label={t('settings.privacy.keepThinking')} checked={!!framing?.keepReasoningTraces} disabled={!framing}
                onCheckedChange={(v) => void saveFramingPreferences({ keepReasoningTraces: v }).then((r) => setFraming(r)).catch(fail)} />
            </Row>
          </>
        )}
        {!mirrorError && mirror && (mirror.available || mirror.enabled) && (
          <Row label={t('settings.privacy.mirror')} hint={!mirror.available ? t('settings.privacy.mirrorNeeds') : t('settings.privacy.mirrorHint')}>
            <Switch aria-label={t('settings.privacy.mirror')} checked={!!mirror.enabled} disabled={!mirror.available}
              onCheckedChange={(v) => void saveVaultMirrorPreferences({ enabled: v }).then((r) => setMirror(r)).catch(fail)} />
          </Row>
        )}
      </Section>
      {/* No heading of its own: "Your data" is the section below. */}
      <div className="flex flex-col gap-2">
        <p className="text-xs text-fg-subtle">{t('settings.privacy.dataHint')}</p>
        {onOpenData && <Button variant="secondary" className="self-start" onClick={onOpenData}>{t('settings.privacy.openData')}</Button>}
      </div>
      {status && <p role="status" className="text-xs text-fg-muted">{status}</p>}
    </>
  );
}

export function EnginePane() {
  const t = useT();
  const { user } = useSession();
  const admin = user.role === 'admin';
  const [routing, setRouting, routingError] = useLoad(fetchRoutingDefault);
  const [reasoning, setReasoning, reasoningError] = useLoad(() => fetchReasoningSettings(null));
  const [sampling, setSampling, samplingError] = useLoad<{ enabled: boolean; admin: boolean }>(() => apiFetch('/api/sampling-settings').then((r) => { if (!r.ok) throw new Error('unavailable'); return r.json(); }));
  const [tick, setTick] = useState(0);
  const [models, , modelsError] = useLoad<InstalledModel[]>(fetchInstalledModels, [tick]);
  const [status, setStatus] = useState('');
  const fail = (e: unknown) => setStatus(plainError(e, t('common.didNotSave')));
  const put = async (url: string, body: unknown) => {
    const r = await apiFetch(url, { method: 'PUT', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(body) });
    if (!r.ok) throw new Error(((await r.json().catch(() => ({}))) as { error?: string }).error || t('common.didNotSave'));
  };
  const mtpModels = (models ?? []).filter((m) => m.loaded && m.mtp?.supported);
  return (
    <>
      <Section title={t('settings.engine.routingTitle')} hint={t('settings.engine.routingHint')}>
        {routingError ? <LoadFailed /> : (
          <Choice label={t('settings.engine.newChats')} value={routing?.routing ?? 'auto'} disabled={!routing}
            onChange={(v) => void putRoutingDefault(v).then((r) => { setRouting({ routing: r.routing }); setStatus(t('settings.saved')); }).catch(fail)}
            options={[['auto', t('settings.engine.routeAuto')], ['manual', t('settings.engine.routeManual')]] as const} />
        )}
      </Section>
      <AutoRolesEditor />
      <Section title={t('settings.engine.thinking')} hint={admin ? t('settings.engine.thinkingHint') : t('settings.engine.thinkingMember')}>
        {reasoningError ? <LoadFailed /> : (
          <>
            <Choice label={t('settings.engine.effort')} value={(reasoning?.default ?? 'default') as 'default' | 'low' | 'high'} disabled={!reasoning?.admin}
              onChange={(v) => void put('/api/reasoning-settings', { default: v }).then(() => { invalidateReasoningSettings(); setReasoning({ ...reasoning!, default: v }); setStatus(t('settings.saved')); }).catch(fail)}
              options={[['default', t('settings.engine.effortAuto')], ['low', t('settings.engine.effortLow')], ['high', t('settings.engine.effortHigh')]] as const} />
            <div className="flex flex-col gap-1">
              <Choice label={t('settings.engine.maxEffort')} value={(reasoning?.maxEffort ?? 'high') as 'low' | 'default' | 'high'} disabled={!reasoning?.admin}
                onChange={(v) => void put('/api/reasoning-settings', { maxEffort: v }).then(() => { invalidateReasoningSettings(); setReasoning({ ...reasoning!, maxEffort: v }); setStatus(t('settings.saved')); }).catch(fail)}
                options={[['low', t('settings.engine.effortLow')], ['default', t('settings.engine.effortAuto')], ['high', t('settings.engine.effortHigh')]] as const} />
              <p className="text-xs text-fg-subtle">{t('settings.engine.maxEffortHint')}</p>
            </div>
          </>
        )}
      </Section>
      <Section title={t('settings.engine.sampling')}>
        {samplingError ? <LoadFailed /> : (
          <Row label={t('settings.engine.samplingLabel')} hint={t('settings.engine.samplingHint')}>
            <Switch aria-label={t('settings.engine.samplingLabel')} checked={!!sampling?.enabled} disabled={!sampling?.admin}
              onCheckedChange={(v) => void put('/api/sampling-settings', { enabled: v }).then(() => { setSampling({ ...sampling!, enabled: v }); setStatus(t('settings.saved')); }).catch(fail)} />
          </Row>
        )}
      </Section>
      <Section title={t('settings.engine.mtpTitle')} hint={t('settings.engine.mtpHint')}>
        {modelsError ? <LoadFailed /> : mtpModels.length === 0 && <p className="text-xs text-fg-subtle">{t('settings.engine.mtpNone')}</p>}
        {mtpModels.map((m) => (
          <Row key={m.name} label={modelDisplayName(m.name)} hint={m.mtp?.reason || undefined}>
            <Switch aria-label={t('settings.engine.mtpFor', { model: modelDisplayName(m.name) })} checked={!!m.mtp?.enabled} disabled={!admin}
              onCheckedChange={(v) => void apiFetch('/api/models/load', { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify({ name: m.name, mtp: v }) })
                .then((r) => { if (!r.ok) throw new Error(t('settings.engine.reloadFailed')); setStatus(v ? t('settings.engine.mtpOn') : t('settings.engine.mtpOff')); setTick((n) => n + 1); }).catch(fail)} />
          </Row>
        ))}
      </Section>
      {status && <p role="status" className="text-xs text-fg-muted">{status}</p>}
    </>
  );
}

/** Advanced: the one switch that brings back the parts that are not connected yet (administrators only; off by default). */
export function AdvancedPane() {
  const [on, setOn] = useUnfinishedSetting();
  return (
    <Section title="Unfinished features (this browser only)" hint="For testing the parts of Noevia that are not connected yet. Saved in this browser only: it changes nothing on the server and nothing for anyone else. The server's own feature switches are under Features.">
      <Row label="Show unfinished features in this browser" hint="Shows features that work but are still in beta: the Stream and Console layouts and the Run panel on Agents, and Diary for an account that has it off. Off keeps only the finished ones.">
        <Switch aria-label="Show unfinished features in this browser" checked={on} onCheckedChange={setOn} />
      </Row>
    </Section>
  );
}
