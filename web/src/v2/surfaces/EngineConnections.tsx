import { useCallback, useEffect, useRef, useState, type ReactNode } from 'react';
import { ExternalLink, Plus, Trash2 } from 'lucide-react';
import { Button, buttonVariants } from '../components/ui/button';
import { Badge } from '../components/ui/badge';
import { SecretInput } from '../components/SecretInput';
import { Input } from '../components/ui/input';
import {
  AlertDialog, AlertDialogAction, AlertDialogCancel, AlertDialogContent, AlertDialogDescription,
  AlertDialogFooter, AlertDialogHeader, AlertDialogTitle,
} from '../components/ui/alert-dialog';
import { StatusDot } from '../components/StatusDot';
import { cn } from '../lib/utils';
import { plainError } from '../lib/errors';
import { cancelProviderAuth, deleteProvider, fetchProviders, fetchRoutingMode, pollProviderAuth, startProviderAuth, testProvider, updateProvider, type RoutingModeSettings } from '../../shared/api';
import { fetchMachines, machineAction, type MachineServiceId, type MachinesView } from '../../shared/machines-api';
import type { InstalledModel, Provider } from '../../shared/types';
import type { AutoRoles } from '../../shared/api';
import { ACCOUNT_PRESETS, accountProvider, canEditProvider, otherProviders, rolesServedBy, type AccountPreset, type AccountProvider } from '../lib/provider-accounts';
import { parseContextInput, providerFailure, providerProblem } from '../lib/connections-model';
import { connectProvider, ProviderKept, ProvidersSection } from '../shell/ProvidersSection';
import { SlotEditor } from './SlotEditor';
import { Subscriptions } from './EngineSubscriptions';
import { ChatGptCard } from '../shell/ChatGptSection';
import { MachineRemoteControls, MachineTuneRunningBanner, TUNABLE_MACHINE_SERVICES, useRemoteMachineTune } from './EngineMachineControls';
import { useFeature } from '../data/features';
import { useChatGptAccountModels } from '../data/chatgpt-models';
import { isEngineHost, machineDisplayName, machineTitleTipKey, mergeDuplicateMachines, serviceHostLabel, servicesOnMachine } from '../lib/machines-view';
import { useT, type V2Key } from '../i18n';
import { formatCount } from '../i18n/format';
import '../i18n/engine';
import '../i18n/account';
import '../i18n/common';

// "Connections": everything outside this server's own models that can answer — a card grid of cloud AI accounts
// (connection state, sign-in / disconnect, and assigned roles), other OpenAI-compatible services and engine
// addresses, the machines that run parts of the work, and one table of who answers each role. Keys go to the
// server once and are never shown again or kept in the browser. Members see and change only their own services;
// machines and the role table are for administrators (the server refuses everyone else).

const ROLE_KEY = { fast: 'engine.role.fast', smart: 'engine.role.smart', vision: 'engine.role.vision', code: 'engine.role.code', creative: 'engine.role.creative' } as const;
const SERVICE_KEY: Record<MachineServiceId, V2Key> = {
  chatFast: 'engine.svc.chatFast', chatSmart: 'engine.svc.chatSmart', chatCode: 'engine.svc.chatCode', chatCreative: 'engine.svc.chatCreative', vision: 'engine.svc.vision', decision: 'engine.svc.decision',
  sensitivity: 'engine.svc.sensitivity', embedding: 'engine.svc.embedding', reranker: 'engine.svc.reranker', ocr: 'engine.svc.ocr', documents: 'engine.svc.documents',
};
const CHAT_SERVICE: Partial<Record<MachineServiceId, keyof AutoRoles>> = { chatFast: 'fast', chatSmart: 'smart', chatCode: 'code', chatCreative: 'creative', vision: 'vision' };
const note = 'text-xs text-fg-subtle';
const AUTH_POLL_INTERVAL_MS = 1500;

// ---------- One cloud account ----------

function AccountCard({ preset, provider, admin, routing, onChanged }: { preset: AccountPreset; provider: AccountProvider | null; admin: boolean; routing: RoutingModeSettings | null; onChanged: () => void }) {
  const t = useT();
  const [form, setForm] = useState(false);
  const [key, setKey] = useState('');
  const [model, setModel] = useState('');
  const [context, setContext] = useState('');
  const [shared, setShared] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState('');
  const [status, setStatus] = useState('');
  const [confirmOff, setConfirmOff] = useState(false);
  const [authWaiting, setAuthWaiting] = useState(false);
  const [authBusy, setAuthBusy] = useState(false);
  const authFlowRef = useRef<string | null>(null);
  const pollTimerRef = useRef<ReturnType<typeof setInterval> | null>(null);
  const pollInFlightRef = useRef(false);
  const mountedRef = useRef(true);
  const connected = !!provider;
  const canBrowserSignIn = preset.id === 'openrouter';
  const editable = !provider || canEditProvider(provider, admin);
  const serves = provider ? rolesServedBy(provider.id, routing?.mode && routing.mode !== 'local' ? routing.cloud : null) : [];
  const titleId = `v2-acct-${preset.id}`;

  const stopPolling = useCallback(() => {
    if (pollTimerRef.current !== null) {
      clearInterval(pollTimerRef.current);
      pollTimerRef.current = null;
    }
    pollInFlightRef.current = false;
    authFlowRef.current = null;
  }, []);

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
      stopPolling();
    };
  }, [stopPolling]);

  const startBrowserSignIn = async () => {
    if (!canBrowserSignIn || busy || authBusy || authWaiting) return;
    setAuthBusy(true); setError(''); setStatus('');
    try {
      const started = await startProviderAuth('openrouter');
      if (!mountedRef.current) return;
      if (started.interaction.type !== 'browser' || !started.interaction.url) {
        setError(t('engine.acct.authFailed', { name: preset.name }));
        return;
      }
      const flowId = started.flowId;
      authFlowRef.current = flowId;
      setAuthWaiting(true);
      window.open(started.interaction.url, '_blank', 'noopener,noreferrer');
      pollTimerRef.current = setInterval(() => {
        if (pollInFlightRef.current || authFlowRef.current !== flowId) return;
        pollInFlightRef.current = true;
        void pollProviderAuth('openrouter', flowId).then((res) => {
          if (!mountedRef.current || authFlowRef.current !== flowId) return;
          if (res.state === 'waiting') return;
          stopPolling();
          setAuthWaiting(false);
          if (res.state === 'connected') {
            setStatus(t('engine.acct.connected', { name: preset.name }));
            onChanged();
          } else if (res.state === 'expired') {
            setError(t('engine.acct.authExpired', { name: preset.name }));
          } else {
            setError(t('engine.acct.authFailed', { name: preset.name }));
          }
        }).catch((e: unknown) => {
          if (!mountedRef.current || authFlowRef.current !== flowId) return;
          stopPolling();
          setAuthWaiting(false);
          setError(plainError(e, t('engine.acct.authFailed', { name: preset.name })));
        }).finally(() => {
          pollInFlightRef.current = false;
        });
      }, AUTH_POLL_INTERVAL_MS);
    } catch (e) {
      if (!mountedRef.current) return;
      stopPolling();
      setAuthWaiting(false);
      setError(plainError(e, t('engine.acct.authFailed', { name: preset.name })));
    } finally {
      if (mountedRef.current) setAuthBusy(false);
    }
  };

  const cancelBrowserSignIn = async () => {
    const flowId = authFlowRef.current;
    stopPolling();
    setAuthWaiting(false);
    setError('');
    if (flowId) {
      try { await cancelProviderAuth('openrouter', flowId); } catch { /* flow may already have ended */ }
    }
  };

  const identityLine = provider
    ? [
        provider.account?.label
          ? (provider.account.org
            ? t('engine.acct.signedInAsOrg', { label: provider.account.label, org: provider.account.org })
            : t('engine.acct.signedInAs', { label: provider.account.label }))
          : (provider.apiKeyMasked ? t('engine.acct.withKey', { key: provider.apiKeyMasked }) : t('engine.acct.withKeySaved')),
        provider.shared ? t('account.prov.sharedWith') : '',
      ].filter(Boolean).join(' · ')
    : '';
  const open = () => {
    // A connected account opens with what it has now (the old Settings editor let these be changed too); a new one starts empty.
    setModel(provider?.defaultModel ?? ''); setContext(provider?.contextTokens ? String(provider.contextTokens) : '');
    setKey(''); setForm(true); setError(''); setStatus('');
  };

  const save = async () => {
    if (busy) return;
    const apiKey = key.trim();
    if (!provider && !apiKey) { setError(t('engine.acct.needKey')); return; }
    const problem = providerProblem({ label: provider?.label ?? preset.name, baseUrl: provider?.baseUrl ?? preset.baseUrl, apiKey, defaultModel: model, contextTokens: context }, provider ?? undefined);
    if (problem) { setError(problem); return; }
    const ctx = parseContextInput(context);
    const contextTokens = ctx === 'invalid' ? null : ctx;
    setBusy(true); setError(''); setStatus('');
    try {
      if (provider) {
        // Only a new key can break the connection, so only then is it tested again; an empty key box keeps the saved key.
        if (apiKey) await testProvider({ baseUrl: provider.baseUrl, apiKey, providerId: provider.id, kind: preset.id });
        await updateProvider(provider.id, { label: provider.label, baseUrl: provider.baseUrl, ...(apiKey ? { apiKey } : {}), defaultModel: model.trim(), contextTokens, kind: preset.id });
        setStatus(t('account.prov.saved', { name: preset.name }));
      } else {
        // Kept first, then tested by the saved row's own id (the server tests a typed public address for nobody and a member's unsaved address for no one), and taken out again if the test fails.
        await connectProvider({ label: preset.name, baseUrl: preset.baseUrl, apiKey, model, context, shared: admin && shared, kind: preset.id });
        setStatus(t('engine.acct.connected', { name: preset.name }));
      }
      setKey(''); setModel(''); setContext(''); setForm(false);
      onChanged();
    } catch (e) {
      if (e instanceof ProviderKept) { setError(providerFailure('kept')); onChanged(); }
      else setError(plainError(e, provider ? providerFailure('save') : providerFailure('connect')));
    }
    finally { setBusy(false); }
  };
  const disconnect = async () => {
    if (!provider || busy) return;
    setBusy(true); setError(''); setStatus('');
    try { await deleteProvider(provider.id); setStatus(t('engine.acct.disconnected', { name: preset.name })); onChanged(); }
    catch { setError(providerFailure('remove')); }
    finally { setBusy(false); setConfirmOff(false); }
  };

  return (
    <li aria-labelledby={titleId} data-account={preset.id} className="flex min-w-0 flex-col gap-2 px-3 py-2">
      <div className={cn('flex min-w-0 flex-wrap gap-x-3 gap-y-1', connected ? 'items-start' : 'items-center')}>
        <StatusDot state={connected ? 'connected' : 'disconnected'} className={connected ? 'mt-1.5' : undefined} />
        <div className="flex min-w-0 flex-1 basis-40 flex-col gap-0.5">
          <span className="flex flex-wrap items-center gap-2">
            <h3 id={titleId} className="text-sm font-medium text-fg">{preset.name}</h3>
            <Badge variant={connected ? 'success' : 'outline'}>{connected ? t('account.conn.badgeConnected') : t('account.conn.badgeDisconnected')}</Badge>
          </span>
          {connected && <span className={cn(note, 'break-words')}>{identityLine}</span>}
          {connected && (provider!.defaultModel || provider!.contextTokens) && (
            <span className={cn(note, 'break-words')}>{[provider!.defaultModel ? t('engine.acct.model', { model: provider!.defaultModel }) : '', provider!.contextTokens ? t('engine.acct.context', { n: formatCount(provider!.contextTokens, undefined, 0) }) : ''].filter(Boolean).join(' · ')}</span>
          )}
          {connected && <span className={note}>{serves.length ? t('engine.acct.serves', { roles: serves.map((s) => `${t(ROLE_KEY[s.role])} (${s.model})`).join(', ') }) : t('engine.acct.servesNone')}</span>}
        </div>
        {!form && !authWaiting && (
          <div className="flex flex-wrap items-center gap-1 max-sm:w-full max-sm:pl-5">
            {!connected && editable && canBrowserSignIn && <Button size="sm" variant="secondary" className="phone:min-h-touch" disabled={busy || authBusy} aria-label={t('engine.acct.browserSignInName', { name: preset.name })} onClick={() => { void startBrowserSignIn(); }}>{t('engine.acct.browserSignIn', { name: preset.name })}</Button>}
            {editable && <Button size="sm" variant={connected || canBrowserSignIn ? 'outline' : 'secondary'} className="phone:min-h-touch" disabled={busy || authBusy} aria-label={t(connected ? 'engine.acct.editName' : 'engine.acct.signInName', { name: preset.name })} onClick={open}>{connected ? t('engine.acct.edit') : t('engine.acct.signIn')}</Button>}
            {connected && editable && <Button size="sm" variant="ghost" className="phone:min-h-touch" disabled={busy} aria-label={t('engine.acct.disconnectName', { name: preset.name })} onClick={() => setConfirmOff(true)}>{t('account.backups.disconnect')}</Button>}
            {connected && !editable && <span className={note}>{t('engine.acct.sharedByAdmin')}</span>}
            <a className={cn(buttonVariants({ variant: 'link', size: 'sm' }), 'px-1 phone:min-h-touch')} href={preset.keyPage} target="_blank" rel="noopener noreferrer">{t('engine.acct.getKey')} <ExternalLink aria-hidden /></a>
          </div>
        )}
      </div>
      {form && (
        <form className="flex flex-col gap-2" aria-label={t(connected ? 'engine.acct.editName' : 'engine.acct.formAria', { name: preset.name })} onSubmit={(e) => { e.preventDefault(); void save(); }}>
          <label className="flex min-w-0 flex-col gap-1 text-xs text-fg-muted">
            {t('engine.acct.keyLabel', { name: preset.name })}
            {/* Not a password the browser or a password manager should offer to save or fill: it is a key for another service. */}
            <SecretInput placeholder={connected ? provider!.apiKeyMasked ?? preset.keyPlaceholder : preset.keyPlaceholder} value={key} onChange={(e) => { setKey(e.target.value); setError(''); }} autoFocus />
            <span className={note}>{connected ? t('account.storage.keepSaved') : t('engine.acct.keyNote')}</span>
          </label>
          <label className="flex min-w-0 flex-col gap-1 text-xs text-fg-muted">
            {t('account.prov.model')}
            <Input value={model} autoCapitalize="none" autoCorrect="off" spellCheck={false} onChange={(e) => setModel(e.target.value)} />
          </label>
          <label className="flex min-w-0 flex-col gap-1 text-xs text-fg-muted">
            {t('account.prov.context')}
            <Input inputMode="numeric" value={context} onChange={(e) => { setContext(e.target.value); setError(''); }} />
            <span className={note}>{t('account.prov.contextHint')}</span>
          </label>
          {admin && !connected && (
            <label className="flex items-start gap-2 text-xs text-fg-muted"><input type="checkbox" className="mt-0.5" checked={shared} onChange={(e) => setShared(e.target.checked)} /><span>{t('account.prov.share')}</span></label>
          )}
          <div className="flex flex-wrap gap-2">
            <Button type="submit" size="sm" variant="brand" disabled={busy || (!connected && !key.trim())}>{busy ? (connected ? t('common.saving') : t('account.devices.connecting')) : connected ? t('account.prov.saveChanges') : t('engine.acct.connect')}</Button>
            <Button type="button" size="sm" variant="ghost" disabled={busy} onClick={() => { setForm(false); setKey(''); setError(''); }}>{t('common.cancel')}</Button>
          </div>
        </form>
      )}
      {authWaiting && (
        <div role="status" className="flex flex-wrap items-center gap-2 text-xs text-fg-muted">
          <span>{t('engine.acct.authWaiting', { name: preset.name })}</span>
          <Button type="button" size="sm" variant="ghost" className="phone:min-h-touch" onClick={() => { void cancelBrowserSignIn(); }}>{t('common.cancel')}</Button>
        </div>
      )}
      {error && <p role="alert" className="text-xs text-danger">{error}</p>}
      {status && <p role="status" className="text-xs text-fg-muted">{status}</p>}
      <AlertDialog open={confirmOff} onOpenChange={(o) => { if (!busy) setConfirmOff(o); }}>
        <AlertDialogContent>
          <AlertDialogHeader>
            <AlertDialogTitle>{t('engine.acct.disconnectTitle', { name: preset.name })}</AlertDialogTitle>
            <AlertDialogDescription>{provider?.shared ? t('account.prov.removeBodyShared') : t('account.prov.removeBody')}</AlertDialogDescription>
          </AlertDialogHeader>
          <AlertDialogFooter>
            <AlertDialogCancel disabled={busy}>{t('account.conn.keepConnected')}</AlertDialogCancel>
            <AlertDialogAction className={buttonVariants({ variant: 'destructive' })} disabled={busy} onClick={(e) => { e.preventDefault(); void disconnect(); }}>{t('account.backups.disconnect')}</AlertDialogAction>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>
    </li>
  );
}

/** The ChatGPT plan sign-in (OpenAI's device-code flow for third-party apps), listed with the other subscriptions. Administrators, server switch on. */
function ChatGptAccount() {
  const t = useT();
  return (
    <li aria-labelledby="v2-acct-chatgpt" data-account="chatgpt" className="flex min-w-0 flex-col gap-2 rounded-lg bg-field p-3">
      <h3 id="v2-acct-chatgpt" className="text-sm font-medium text-fg">{t('engine.acct.gptTitle')}</h3>
      <p className={note}>{t('engine.acct.gptNote')}</p>
      <ChatGptCard />
    </li>
  );
}

function Accounts({ admin, providers, routing, error, onRetry, onChanged }: { admin: boolean; providers: Provider[] | null; routing: RoutingModeSettings | null; error: string; onRetry: () => void; onChanged: () => void }) {
  const t = useT();
  return (
    <section data-engine-section="keys" aria-labelledby="v2-conn-accounts" className="flex scroll-mt-14 flex-col gap-3 border-t border-border pt-6">
      <div>
        <h2 id="v2-conn-accounts" className="text-base font-semibold text-fg">{t('engine.conn.accounts')}</h2>
        <p className={note}>{t('engine.conn.accountsHint')}</p>
      </div>
      {error && <p role="alert" className="text-xs text-danger">{error} <Button size="sm" variant="ghost" onClick={onRetry}>{t('common.tryAgain')}</Button></p>}
      {!error && !providers && <p className={note}>{t('common.loading')}</p>}
      {providers && (
        <ul className="divide-y divide-border rounded-lg bg-field">
          {ACCOUNT_PRESETS.map((p) => <AccountCard key={p.id} preset={p} provider={accountProvider(p, providers, admin)} admin={admin} routing={routing} onChanged={onChanged} />)}
        </ul>
      )}
    </section>
  );
}

// ---------- Machines ----------

function MachinesPanel({ onChanged, onFailed }: { onChanged: (v: MachinesView) => void; onFailed?: (failed: boolean) => void }) {
  const t = useT();
  const [view, setView] = useState<MachinesView | null>(null);
  const [error, setError] = useState('');
  const [adding, setAdding] = useState(false);
  const [name, setName] = useState('');
  const [address, setAddress] = useState('');
  const [busy, setBusy] = useState(false);
  const [status, setStatus] = useState<{ ok: boolean; text: string } | null>(null);
  const [removing, setRemoving] = useState<{ id: string; name: string } | null>(null);
  const load = useCallback(() => {
    fetchMachines({ health: true }).then((v) => { setView(v); setError(''); onFailed?.(false); onChanged(v); }).catch((e: unknown) => { setError(plainError(e, t('engine.mach.failed'))); onFailed?.(true); });
  }, []); // eslint-disable-line react-hooks/exhaustive-deps
  useEffect(() => { load(); }, [load]);
  const merged = view ? mergeDuplicateMachines(view) : null;
  const hasRemoteTunable = !!merged && merged.machines.some(
    (m) => !m.builtIn && servicesOnMachine(m, merged.services, merged.idMap).some((sv) => TUNABLE_MACHINE_SERVICES.includes(sv.id)),
  );
  const remoteTune = useRemoteMachineTune(load, hasRemoteTunable);
  const add = async () => {
    if (busy || !name.trim() || !address.trim()) return;
    setBusy(true); setStatus(null);
    try {
      const v = await machineAction({ action: 'add', name: name.trim(), address: address.trim() });
      setView(v); onChanged(v); setAdding(false); setName(''); setAddress('');
      setStatus({ ok: true, text: t('engine.mach.added', { name: name.trim() }) });
    } catch (e) { setStatus({ ok: false, text: plainError(e, t('engine.mach.addFailed')) }); } finally { setBusy(false); }
  };
  const remove = async () => {
    const m = removing;
    if (!m || busy) return;
    setBusy(true); setStatus(null);
    try { const v = await machineAction({ action: 'remove', id: m.id }); setView(v); onChanged(v); setStatus({ ok: true, text: t('engine.mach.removed', { name: m.name }) }); }
    catch (e) { setStatus({ ok: false, text: plainError(e, t('engine.mach.removeFailed')) }); } finally { setBusy(false); setRemoving(null); }
  };
  const health = (id: string) => merged?.health?.machines?.[id];
  return (
    <section aria-labelledby="v2-conn-machines" className="flex flex-col gap-3">
      <div>
        <h3 id="v2-conn-machines" className="text-sm font-medium text-fg">{t('engine.conn.machines')}</h3>
        <p className={note}>{t('engine.conn.machinesHint')}</p>
      </div>
      {error && !view && <p role="alert" className="text-xs text-danger">{error} <Button size="sm" variant="ghost" onClick={load}>{t('common.tryAgain')}</Button></p>}
      {!error && !view && <p className={note}>{t('engine.mach.reading')}</p>}
      {remoteTune.running && remoteTune.tune && (
        <MachineTuneRunningBanner
          tune={remoteTune.tune}
          busy={remoteTune.busy}
          stopping={remoteTune.stopping}
          connectionLost={remoteTune.connectionLost}
          onAbort={() => void remoteTune.abort()}
        />
      )}
      {remoteTune.error && <p role="alert" className="text-xs text-danger">{remoteTune.error}</p>}
      {merged && (
        <div className="@container">
        <ul className="grid gap-2 md:@lg:grid-cols-2">
          {merged.machines.map((m) => {
            const here = servicesOnMachine(m, merged.services, merged.idMap);
            const h = health(m.id);
            const label = machineDisplayName(m, merged.services, t('engine.mach.primaryHost'));
            const tipKey = machineTitleTipKey(m);
            return (
              <li key={m.id} className="flex min-w-0 flex-col gap-2 rounded-lg bg-field p-3">
                <div className="flex min-w-0 items-start gap-2">
                  <StatusDot state={h === 'up' ? 'connected' : h === 'down' || h === 'unreachable' ? 'busy' : 'idle'} className="mt-1.5" />
                  <span className="flex min-w-0 flex-1 flex-col">
                    <span className="text-sm font-medium text-fg" title={tipKey ? t(tipKey) : undefined}>{label}</span>
                    {m.address && <span className="break-all font-mono text-xs text-fg-subtle">{m.address}</span>}
                    {h && h !== 'idle' && <span className={note}>{h === 'up' ? t('engine.mach.up') : t('engine.mach.down')}</span>}
                  </span>
                  {!m.builtIn && <Button size="icon-sm" variant="ghost" aria-label={t('engine.mach.removeName', { name: label })} onClick={() => setRemoving({ id: m.id, name: label })}><Trash2 /></Button>}
                </div>
                {/* Which jobs run here. The models are named once, in the table at the top of the page. */}
                {here.length === 0 ? <span className={note}>{t('engine.mach.nothing')}</span> : (
                  <p data-machine-jobs="" className="text-xs text-fg-muted">
                    {here.map((sv, i) => <span key={sv.id} title={sv.model ?? undefined}>{i > 0 && ' · '}{t(SERVICE_KEY[sv.id] ?? 'engine.svc.chatFast')}</span>)}
                  </p>
                )}
                {!m.builtIn && (
                  <MachineRemoteControls
                    machine={m}
                    label={label}
                    services={here}
                    measured={merged.health?.measured}
                    tune={remoteTune.tune}
                    tuneRunning={remoteTune.running}
                    tuneBusy={remoteTune.busy}
                    onStartTune={remoteTune.start}
                  />
                )}
              </li>
            );
          })}
        </ul>
        </div>
      )}
      {adding ? (
        <form className="flex flex-col gap-2 rounded-lg bg-field p-3" aria-label={t('engine.mach.add')} onSubmit={(e) => { e.preventDefault(); void add(); }}>
          <label className="flex min-w-0 flex-col gap-1 text-xs text-fg-muted">{t('engine.mach.name')}<Input value={name} maxLength={60} onChange={(e) => setName(e.target.value)} autoFocus /></label>
          <label className="flex min-w-0 flex-col gap-1 text-xs text-fg-muted">{t('engine.mach.address')}<Input value={address} placeholder="10.0.0.5" autoCapitalize="none" autoCorrect="off" spellCheck={false} onChange={(e) => setAddress(e.target.value)} /><span className={note}>{t('engine.mach.addressHint')}</span></label>
          <div className="flex flex-wrap gap-2">
            <Button type="submit" size="sm" variant="brand" disabled={busy || !name.trim() || !address.trim()}>{busy ? t('common.saving') : t('engine.mach.addButton')}</Button>
            <Button type="button" size="sm" variant="ghost" disabled={busy} onClick={() => setAdding(false)}>{t('common.cancel')}</Button>
          </div>
        </form>
      ) : view && <Button variant="secondary" className="self-start" onClick={() => { setAdding(true); setStatus(null); }}><Plus /> {t('engine.mach.add')}</Button>}
      {status && <p role={status.ok ? 'status' : 'alert'} className={cn('text-xs', status.ok ? 'text-fg-muted' : 'text-danger')}>{status.text}</p>}
      <AlertDialog open={!!removing} onOpenChange={(o) => { if (!o && !busy) setRemoving(null); }}>
        <AlertDialogContent>
          <AlertDialogHeader>
            <AlertDialogTitle>{t('engine.mach.removeTitle', { name: removing?.name ?? '' })}</AlertDialogTitle>
            <AlertDialogDescription>{t('engine.mach.removeBody')}</AlertDialogDescription>
          </AlertDialogHeader>
          <AlertDialogFooter>
            <AlertDialogCancel disabled={busy}>{t('account.prov.keepIt')}</AlertDialogCancel>
            <AlertDialogAction className={buttonVariants({ variant: 'destructive' })} disabled={busy} onClick={(e) => { e.preventDefault(); void remove(); }}>{t('common.remove')}</AlertDialogAction>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>
    </section>
  );
}

// ---------- Who answers what ----------

const CLOUD_ROLE: Partial<Record<MachineServiceId, 'fast' | 'smart' | 'code'>> = { chatFast: 'fast', chatSmart: 'smart', chatCode: 'code' };

/** Each job, the model that does it and where it runs. A chat role that cloud routing sends to an account (Cloud or Hybrid mode, the
 *  administrator's own routing, Settings > Privacy) is answered there, flags models not offered on the connected account, and shows the
 *  local fallback under every cloud row; a local model the list does not have is marked. */
function WhoAnswers({ machines, roles, models, routing, providers, failed, onChange }: { machines: MachinesView | null; roles: AutoRoles | null; models: InstalledModel[] | null; routing: RoutingModeSettings | null; providers: Provider[] | null; failed: boolean; onChange?: () => void }) {
  const t = useT();
  const cloudOn = !!routing && routing.enabled !== false && (routing.mode === 'cloud' || routing.mode === 'hybrid') && !!routing.cloud?.providerId;
  const cloudProvider = cloudOn ? providers?.find((p) => p.id === routing!.cloud!.providerId) ?? null : null;
  const cloudIsChatGpt = cloudOn && (cloudProvider?.kind === 'chatgpt-oauth' || routing!.cloud!.providerId === 'chatgpt-oauth');
  const { models: accountModels } = useChatGptAccountModels(cloudIsChatGpt);
  // The list arrives with the machines' health check. Hold its place so the page does not jump; the Machines part below reports a failure.
  if (!machines) return failed ? null : <p className={cn(note, 'min-h-24')}>{t('engine.mach.reading')}</p>;
  const merged = mergeDuplicateMachines(machines);
  const cloudName = cloudOn ? cloudProvider?.label ?? t('engine.who.cloudAccount') : '';
  const localMachineOf = (sv: MachinesView['services'][number]) => serviceHostLabel(sv, merged, t('engine.mach.primaryHost'));
  const isEngineLocal = (sv: MachinesView['services'][number]) => {
    const id = merged.idMap[sv.host ?? sv.machine] ?? (sv.host ?? sv.machine);
    const m = merged.machines.find((x) => x.id === id);
    return id === 'local' || (m ? isEngineHost(m) : false);
  };
  const rows = merged.services.filter((sv) => sv.enabled !== false).map((sv) => {
    const role = CHAT_SERVICE[sv.id];
    const localModel = sv.model ?? (role && roles ? roles[role] : undefined) ?? null;
    const localWhere = localMachineOf(sv);
    const cloudRole = CLOUD_ROLE[sv.id];
    const cloudModel = cloudOn && cloudRole ? routing!.cloud![cloudRole] : '';
    if (cloudModel) {
      const notOffered = cloudIsChatGpt && accountModels !== null && !accountModels.includes(cloudModel);
      return {
        id: sv.id,
        model: cloudModel,
        where: t(routing!.mode === 'cloud' ? 'engine.who.cloud' : 'engine.who.hybrid', { name: cloudName }),
        cloud: true,
        missing: false,
        notOffered,
        fallback: t('engine.who.cloudFallback', { model: localModel ?? t('engine.who.auto'), machine: localWhere }),
      };
    }
    return {
      id: sv.id,
      model: localModel,
      where: localWhere,
      cloud: false,
      missing: !!role && !!localModel && !!models && isEngineLocal(sv) && !models.some((m) => m.name === localModel && !m.missingFile),
      notOffered: false,
      fallback: null as string | null,
    };
  });
  return (
    <section aria-labelledby="v2-conn-who" className="flex flex-col gap-3">
      <div className="flex items-start justify-between gap-3">
        <div className="min-w-0">
          <h2 id="v2-conn-who" className="text-base font-semibold text-fg">{t('engine.conn.who')}</h2>
          <p className={note}>{t('engine.conn.whoHint')}</p>
          {rows.some((r) => r.cloud) && <p className={note}>{t('engine.who.routingNote')}</p>}
        </div>
        {onChange && <Button size="sm" variant="outline" className="shrink-0 phone:min-h-touch" data-roles-change="" onClick={onChange}>{t('engine.who.change')}</Button>}
      </div>
      {rows.length === 0 && <p data-roles-empty="" className="rounded-lg bg-field px-3 py-3 text-sm text-fg-muted">{t('engine.who.none')}</p>}
      {rows.length > 0 && (
        <div className="overflow-x-auto rounded-lg bg-field" role="region" aria-label={t('engine.conn.who')} tabIndex={0}>
          <table role="table" className="w-full text-sm">
            <thead role="rowgroup" className="text-left text-xs text-fg-subtle max-sm:sr-only">
              <tr role="row" className="border-b border-border">
                <th role="columnheader" scope="col" className="px-3 py-2 font-normal">{t('engine.who.job')}</th>
                <th role="columnheader" scope="col" className="px-3 py-2 font-normal">{t('engine.who.model')}</th>
                <th role="columnheader" scope="col" className="px-3 py-2 font-normal">{t('engine.who.where')}</th>
              </tr>
            </thead>
            <tbody role="rowgroup">
              {/* On a phone each job is a small stack (job, model, where) instead of three squeezed columns. */}
              {rows.map((r) => (
                <tr role="row" key={r.id} data-service={r.id} className="border-b border-border last:border-b-0 max-sm:flex max-sm:flex-col max-sm:py-2">
                  <td role="cell" className="whitespace-nowrap px-3 py-2 align-top text-fg-muted max-sm:py-0 max-sm:text-xs">{t(SERVICE_KEY[r.id] ?? 'engine.svc.chatFast')}</td>
                  <td role="cell" className="max-w-64 px-3 py-2 align-top text-xs text-fg max-sm:max-w-full max-sm:py-0.5">
                    <span className="flex min-w-0 flex-col gap-1">
                      <span className="flex min-w-0 flex-wrap items-center gap-x-2 gap-y-1">
                        <span className="truncate font-mono" title={r.model ?? ''}>{r.model ?? <span className="font-sans text-fg-subtle">{t('engine.who.auto')}</span>}</span>
                        {r.missing && <Badge variant="warning">{t('engine.who.missing')}</Badge>}
                        {r.notOffered && <Badge variant="warning">{t('engine.who.notOffered')}</Badge>}
                      </span>
                      {r.fallback && <span className="text-xs text-fg-subtle">{r.fallback}</span>}
                    </span>
                  </td>
                  <td role="cell" className="px-3 py-2 align-top text-fg-muted max-sm:py-0 max-sm:text-xs max-sm:text-fg-subtle">{r.where}</td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      )}
    </section>
  );
}

/** Everything on the Models page about what answers: the jobs first, then (`children`, this server's own models), then the accounts,
 *  other engines and machines. One read of providers, routing and machines feeds all of them. */
export function Connections({ isAdmin, models, roles, onMachines, onChangeRoles, addRequest = 0, children }: { isAdmin: boolean; models: InstalledModel[] | null; roles: AutoRoles | null; onMachines?: (v: MachinesView) => void; onChangeRoles?: () => void; addRequest?: number; children?: ReactNode }) {
  const t = useT();
  const gpt = useFeature('chatgptOAuth');
  // One way per provider: where accounts sign in through their own program, ChatGPT does too (its card names the old connection).
  const signIns = useFeature('cliSignIn');
  const [machinesFailed, setMachinesFailed] = useState(false);
  // One read of the saved providers and the routing for the account cards and the role table; the services list below reads its own and
  // re-reads when either side changes, so a provider moving between a card and the list shows in both.
  const [tick, setTick] = useState(0);
  const [providers, setProviders] = useState<Provider[] | null>(null);
  const [routing, setRouting] = useState<RoutingModeSettings | null>(null);
  const [error, setError] = useState('');
  const [machines, setMachines] = useState<MachinesView | null>(null);
  useEffect(() => {
    let live = true;
    fetchProviders().then((v) => { if (live) { setProviders(v.providers); setError(''); } }).catch(() => { if (live) setError(providerFailure('load')); });
    fetchRoutingMode().then((r) => { if (live) setRouting(r); }).catch(() => undefined);
    return () => { live = false; };
  }, [tick]);
  const reload = () => setTick((n) => n + 1);
  return (
    <div className="flex flex-col gap-8 max-sm:gap-6">
      {/* Members see who answers each kind of work (slots, read only); nothing when the server has no slots. */}
      <div data-engine-section="roles" className="scroll-mt-14 empty:hidden">
        {isAdmin ? <WhoAnswers machines={machines} roles={roles} models={models} routing={routing} providers={providers} failed={machinesFailed} onChange={onChangeRoles} /> : <SlotEditor admin={false} />}
      </div>
      {children}
      <div data-engine-section="connections" className="flex scroll-mt-14 flex-col gap-8 max-sm:gap-6">
        <Subscriptions extra={isAdmin && gpt.on && signIns.known && !signIns.on ? <ul><ChatGptAccount /></ul> : undefined} />
        <Accounts admin={isAdmin} providers={providers} routing={routing} error={error} onRetry={reload} onChanged={reload} />
        <div data-engine-section="machines" className="flex scroll-mt-14 flex-col gap-6 border-t border-border pt-6">
          <ProvidersSection
            title={t('engine.conn.otherTitle')}
            hint={t('engine.conn.otherHint')}
            addLabel={t('engine.conn.addOther')}
            only={(rows) => otherProviders(rows, isAdmin)}
            external={{ providers, error, onRetry: reload }}
            reloadKey={tick}
            addRequest={addRequest}
            onChanged={reload}
          />
          {isAdmin && <MachinesPanel onFailed={setMachinesFailed} onChanged={(v) => { setMachines(v); onMachines?.(v); }} />}
        </div>
      </div>
    </div>
  );
}
