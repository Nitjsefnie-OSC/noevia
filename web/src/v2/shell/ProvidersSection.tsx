import { useContext, useEffect, useRef, useState } from 'react';
import { scrollPaneTo } from '../lib/scroll-pane';
import { Check, Loader2, Pencil, Plus, RefreshCw, TriangleAlert, Trash2 } from 'lucide-react';
import { createProvider, deleteProvider, fetchProviders, testProvider, updateProvider } from '../../shared/api';
import type { Provider } from '../../shared/types';
import { plainError } from '../lib/errors';
import { cn } from '../lib/utils';
import { Button, buttonVariants } from '../components/ui/button';
import { SecretInput } from '../components/SecretInput';
import { Input } from '../components/ui/input';
import {
  AlertDialog, AlertDialogAction, AlertDialogCancel, AlertDialogContent, AlertDialogDescription,
  AlertDialogFooter, AlertDialogHeader, AlertDialogTitle,
} from '../components/ui/alert-dialog';
import { SessionContext } from '../data/session';
import { providerPresets } from '../lib/setup-model';
import { providerFailure, isNvidiaHost, parseContextInput, providerProblem } from '../lib/connections-model';
import '../i18n/common';
import '../i18n/account';
import '../i18n/settings';
import { useT } from '../i18n';
import { Row, Section, SettingCard, SettingRow } from './settings-ui';
import { isSignInRow } from '../../shared/slots-api';

// G12 AI services (providers): the OpenAI-compatible services this server can send chats to. Same requests as classic's
// ProviderForm.tsx and the providers card (POST /api/providers/test, then POST /api/providers; PUT /api/providers/:id to change one;
// DELETE to remove one). A key is typed into a password box, sent once and cleared; it is never shown again (only a masked hint the
// server sends back) and never stored in the browser. An administrator may share a service with every member; a member sees and
// changes only their own. The server stays the authority: a member's change to a shared service is refused there.

const note = 'text-xs text-fg-subtle';
const Field = ({ label, hint, children }: { label: string; hint?: string; children: React.ReactNode }) => (
  <label className="flex min-w-0 flex-col gap-1.5 text-sm"><span className="text-xs text-fg-muted">{label}</span>{children}{hint && <span className={note}>{hint}</span>}</label>
);

/**
 * Keep the service, then prove the connection by the saved row's own id, and take the row away again if the proof fails. The server tests
 * a typed public address for nobody (400) and any address with no row for a member (403), but it tests a saved row's own address, so the
 * test has to come second. A row that could not be saved is refused before anything is tested (a member's address must be approved).
 * Shared by the add form and the Add provider steps.
 */
export async function connectProvider({ label, baseUrl, apiKey, model, context, shared }: { label: string; baseUrl: string; apiKey: string; model: string; context: string; shared: boolean }): Promise<Provider> {
  const ctx = parseContextInput(context);
  const url = baseUrl.trim();
  const key = apiKey.trim();
  const created = await createProvider({ label: label.trim(), baseUrl: url, apiKey: key || undefined, defaultModel: model.trim() || undefined, shared, ...(ctx && ctx !== 'invalid' ? { contextTokens: ctx } : {}) });
  try {
    await testProvider({ baseUrl: url, apiKey: key || undefined, providerId: created.id });
  } catch (e) {
    // A service that does not answer is not left in the list. If it cannot be taken away either, it stays saved: say so, and the caller
    // reloads the list so the row shows (to remove by hand) and a second try cannot quietly make a duplicate.
    let gone = true;
    await deleteProvider(created.id).catch(() => { gone = false; });
    throw gone ? e : new ProviderKept(created);
  }
  return created;
}

/** A service was saved, its test failed, and taking it out again failed too: it is still in the list. */
export class ProviderKept extends Error {
  constructor(readonly provider: Provider) { super(providerFailure('kept')); this.name = 'ProviderKept'; }
}

export function ProviderForm({ provider, allowShared, onSaved, onCancel, onLeftBehind }: { provider?: Provider; allowShared: boolean; onSaved: (p: Provider) => void; onCancel: () => void; /** A new service was saved, failed its test and could not be taken out again: reload the list so it shows. */ onLeftBehind?: () => void }) {
  const t = useT();
  const presets = providerPresets();
  const editing = !!provider;
  const [label, setLabel] = useState(provider?.label ?? '');
  const [baseUrl, setBaseUrl] = useState(provider?.baseUrl ?? '');
  const [apiKey, setApiKey] = useState('');
  const [model, setModel] = useState(provider?.defaultModel ?? '');
  const [context, setContext] = useState(provider?.contextTokens ? String(provider.contextTokens) : '');
  const [shared, setShared] = useState(false);
  const [preset, setPreset] = useState('custom');
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState('');
  const pick = (id: string) => {
    const p = presets.find((x) => x.id === id);
    if (!p) return;
    setPreset(id); setLabel(id === 'custom' ? '' : p.label); setBaseUrl(p.url); setError('');
  };
  const submit = async () => {
    if (busy) return;
    const draft = { label, baseUrl, apiKey, defaultModel: model, contextTokens: context };
    const problem = providerProblem(draft, provider);
    if (problem) { setError(problem); return; }
    const ctx = parseContextInput(context);
    const url = baseUrl.trim();
    const key = apiKey.trim();
    setBusy(true); setError('');
    try {
      if (provider) {
        // Only a new address or a new key can break the connection, so only then is it tested again.
        if (url.replace(/\/+$/, '') !== provider.baseUrl || key) await testProvider({ baseUrl: url, apiKey: key || undefined, providerId: provider.id });
        const saved = await updateProvider(provider.id, { label: label.trim(), baseUrl: url, ...(key ? { apiKey: key } : {}), defaultModel: model.trim(), contextTokens: ctx === 'invalid' ? null : ctx });
        setApiKey('');
        onSaved(saved);
      } else {
        const created = await connectProvider({ label, baseUrl, apiKey, model, context, shared: allowShared && shared });
        setApiKey('');
        onSaved(created);
      }
    } catch (e) {
      if (e instanceof ProviderKept) { setError(providerFailure('kept')); onLeftBehind?.(); }
      else setError(plainError(e, editing ? providerFailure('save') : providerFailure('connect')));
    }
    finally { setBusy(false); }
  };
  return (
    <form className="flex flex-col gap-3 rounded-lg bg-surface p-3" onSubmit={(e) => { e.preventDefault(); void submit(); }} aria-label={editing ? t('account.prov.change', { name: provider.label }) : t('account.prov.add')}>
      {!editing && (
        <label className="flex flex-col gap-1.5 text-sm">
          <span className="text-xs text-fg-muted">{t('account.prov.kind')}</span>
          <select aria-label={t('account.prov.kind')} value={preset} onChange={(e) => pick(e.target.value)} className="min-h-touch w-full rounded-md bg-field px-2 text-sm text-fg outline-none focus-visible:ring-2 focus-visible:ring-brand">
            {presets.map((p) => <option key={p.id} value={p.id}>{p.label}</option>)}
          </select>
        </label>
      )}
      <Field label={t('account.prov.name')} hint={t('account.prov.nameHint')}><Input value={label} maxLength={80} onChange={(e) => setLabel(e.target.value)} autoFocus /></Field>
      <Field label={t('account.prov.url')} hint={t('account.prov.urlHint')}><Input value={baseUrl} autoCapitalize="none" autoCorrect="off" spellCheck={false} onChange={(e) => { setBaseUrl(e.target.value); setError(''); }} /></Field>
      <Field label={t('account.prov.key')} hint={editing && provider?.apiKeyMasked ? t('account.storage.keepSaved') : t('account.prov.keyHint')}>
        <SecretInput value={apiKey} onChange={(e) => setApiKey(e.target.value)} />
      </Field>
      <Field label={t('account.prov.model')} hint={t('account.prov.modelHint')}><Input value={model} onChange={(e) => setModel(e.target.value)} /></Field>
      <Field label={t('account.prov.context')} hint={t('account.prov.contextHint')}><Input inputMode="numeric" value={context} onChange={(e) => { setContext(e.target.value); setError(''); }} /></Field>
      {isNvidiaHost(baseUrl) && <p className={note}>{t('account.prov.nvidia')}</p>}
      {allowShared && !editing && (
        <label className="flex items-start gap-2 text-sm"><input type="checkbox" className="mt-1" checked={shared} onChange={(e) => setShared(e.target.checked)} /><span>{t('account.prov.share')}<span className="block text-xs text-fg-subtle">{t('account.prov.shareHint')}</span></span></label>
      )}
      {error && <p role="alert" className="text-xs text-danger">{error}</p>}
      <div className="flex flex-wrap gap-2">
        <Button type="submit" variant="brand" disabled={busy || !label.trim() || !baseUrl.trim()}>{busy ? (editing ? t('common.saving') : t('account.devices.connecting')) : editing ? t('account.prov.saveChanges') : t('account.prov.connect')}</Button>
        <Button type="button" variant="ghost" disabled={busy} onClick={onCancel}>{t('common.cancel')}</Button>
      </div>
    </form>
  );
}

type Reach = 'checking' | 'ok' | 'down';

/** Whether a saved service's address answered: in words (never by colour alone), with a button to ask again. */
function ReachChip({ state, name, onCheck }: { state: Reach | undefined; name: string; onCheck: () => void }) {
  const t = useT();
  if (!state) return null;
  const words = state === 'checking' ? t('account.prov.checking') : state === 'ok' ? t('account.prov.reachable') : t('account.prov.unreachable');
  return (
    <span data-reach={state} className="flex shrink-0 items-center gap-1">
      <span role="status" className={cn('inline-flex items-center gap-1 text-xs', state === 'down' ? 'text-danger' : 'text-fg-muted')}>
        {state === 'checking' ? <Loader2 className="size-3.5 animate-spin" aria-hidden /> : state === 'ok' ? <Check className="size-3.5" aria-hidden /> : <TriangleAlert className="size-3.5" aria-hidden />}
        {words}
      </span>
      {state !== 'checking' && <Button size="icon-sm" variant="ghost" className="[@media(pointer:coarse)]:size-11" data-reach-check="" aria-label={t('account.prov.checkAgainName', { name })} title={t('account.prov.checkAgain')} onClick={onCheck}><RefreshCw /></Button>}
    </span>
  );
}

/** Settings > Integrations > AI services: list, add, change and remove. */
export function ProvidersSection({ onChanged, title, hint, addLabel, only, reloadKey = 0, external, addRequest = 0, onAddHandled, checkReachability = false }: {
  onChanged?: () => void;
  /** Models & connections shows this list under its own heading, without the providers its account cards already show. */
  title?: string; hint?: string; addLabel?: string; only?: (rows: Provider[]) => Provider[]; reloadKey?: number;
  /** When the parent already fetched /api/providers (Connections), reuse that snapshot instead of issuing a second read. */
  external?: { providers: Provider[] | null; error: string; onRetry: () => void };
  /** Counts up each time a control elsewhere on the page asks for the add form: it opens and is brought into view. */
  addRequest?: number;
  /** The form opened for that ask. */
  onAddHandled?: () => void;
  /** Each saved service says whether its address answers (checked once as the list shows, again on request). */
  checkReachability?: boolean;
}) {
  const t = useT();
  const isAdmin = useContext(SessionContext)?.user.role === 'admin';
  const [ownProviders, setOwnProviders] = useState<Provider[] | null>(null);
  const [ownError, setOwnError] = useState('');
  const [adding, setAdding] = useState(false);
  const [editing, setEditing] = useState<string | null>(null);
  const [removing, setRemoving] = useState<Provider | null>(null);
  const [status, setStatus] = useState('');
  const [tick, setTick] = useState(0);
  const addBox = useRef<HTMLDivElement>(null);
  useEffect(() => {
    if (!addRequest) return;
    setAdding(true);
    // After the form is drawn: show it from the top and put the cursor in its first field.
    const frame = requestAnimationFrame(() => {
      if (addBox.current) scrollPaneTo(addBox.current);
      addBox.current?.querySelector<HTMLElement>('input, select')?.focus({ preventScroll: true });
      onAddHandled?.();
    });
    return () => cancelAnimationFrame(frame);
  }, [addRequest]); // eslint-disable-line react-hooks/exhaustive-deps
  const managedExternally = external !== undefined;
  useEffect(() => {
    if (managedExternally) return;
    let live = true;
    fetchProviders().then((v) => { if (live) { setOwnProviders(v.providers); setOwnError(''); } }).catch(() => { if (live) setOwnError(providerFailure('load')); });
    return () => { live = false; };
  }, [tick, reloadKey, managedExternally]);
  const providers = managedExternally ? external.providers : ownProviders;
  const error = managedExternally ? external.error : ownError;
  const refresh = () => { if (managedExternally) external.onRetry(); else setTick((n) => n + 1); };
  // A subscription sign-in (ChatGPT, Claude, Codex) is its own card and never a saved provider; the server is the authority on who may
  // change a shared row, this only hides the button.
  const all = (providers ?? []).filter((p) => !isSignInRow(p));
  const rows = only ? only(all) : all;
  const canEdit = (p: Provider) => !p.isDefault && !p.managed && (!p.shared || isAdmin);
  // Whether each saved service's address answers: asked once for each service (and each address it is changed to) as the list shows, one
  // at a time so a list of unreachable addresses is not a burst of requests, and again when the person asks.
  const [reach, setReach] = useState<Record<string, Reach>>({});
  const asked = useRef(new Set<string>());
  const check = async (p: Provider) => {
    asked.current.add(`${p.id}|${p.baseUrl}`);
    setReach((r) => ({ ...r, [p.id]: 'checking' }));
    try { await testProvider({ baseUrl: p.baseUrl, providerId: p.id }); setReach((r) => ({ ...r, [p.id]: 'ok' })); }
    catch { setReach((r) => ({ ...r, [p.id]: 'down' })); }
  };
  useEffect(() => {
    if (!checkReachability || !providers) return;
    const todo = rows.filter((p) => !asked.current.has(`${p.id}|${p.baseUrl}`));
    if (todo.length === 0) return;
    let live = true;
    void (async () => { for (const p of todo) { if (!live) return; await check(p); } })();
    return () => { live = false; };
  }, [checkReachability, providers]); // eslint-disable-line react-hooks/exhaustive-deps
  const remove = async (p: Provider) => {
    setStatus('');
    try { await deleteProvider(p.id); setStatus(t('account.prov.removed', { name: p.label })); onChanged?.(); refresh(); }
    catch { setStatus(providerFailure('remove')); }
  };
  return (
    <Section title={title ?? t('account.prov.title')} hint={hint ?? t('account.prov.hint')}>
      {error && <p role="alert" className="text-xs text-danger">{error} <Button size="sm" variant="ghost" onClick={refresh}>{t('common.tryAgain')}</Button></p>}
      {!error && !providers && <p className={note}>{t('common.loading')}</p>}
      {providers && rows.length === 0 && !only && <p className={note}>{t('account.prov.onlyLocal')}</p>}
      {rows.map((p) => (
        <div key={p.id} className="flex flex-col gap-2">
          <Row wrap={checkReachability} label={p.label} hint={[isAdmin ? p.baseUrl : '', p.apiKeyMasked ? t('account.prov.keyMasked', { key: p.apiKeyMasked }) : '', p.shared ? t('account.prov.sharedWith') : ''].filter(Boolean).join(' · ') || undefined}>
            {p.defaultModel && <span className="hidden min-w-0 max-w-40 truncate text-xs text-fg-subtle sm:inline">{p.defaultModel}</span>}
            {checkReachability && <ReachChip state={reach[p.id]} name={p.label} onCheck={() => void check(p)} />}
            {canEdit(p) && <Button size="icon-sm" variant="ghost" aria-label={t('account.prov.change', { name: p.label })} aria-expanded={editing === p.id} onClick={() => setEditing(editing === p.id ? null : p.id)}><Pencil /></Button>}
            {canEdit(p) && <Button size="icon-sm" variant="ghost" aria-label={t('account.prov.removeLabel', { name: p.label })} onClick={() => setRemoving(p)}><Trash2 /></Button>}
          </Row>
          {editing === p.id && <ProviderForm key={p.id} provider={p} allowShared={false} onCancel={() => setEditing(null)} onSaved={() => { setEditing(null); setStatus(t('account.prov.saved', { name: p.label })); onChanged?.(); refresh(); }} />}
        </div>
      ))}
      {adding
        ? <div ref={addBox} className="scroll-mt-4"><ProviderForm allowShared={isAdmin} onCancel={() => setAdding(false)} onSaved={(created) => { setAdding(false); setStatus(t('account.prov.connected', { name: created.label })); onChanged?.(); refresh(); }} onLeftBehind={() => { onChanged?.(); refresh(); }} /></div>
        : <Button variant="secondary" className="self-start" onClick={() => setAdding(true)}><Plus /> {addLabel ?? t('account.prov.add')}</Button>}
      {status && <p role="status" className="text-xs text-fg-muted">{status}</p>}
      <AlertDialog open={!!removing} onOpenChange={(o) => { if (!o) setRemoving(null); }}>
        <AlertDialogContent>
          <AlertDialogHeader>
            <AlertDialogTitle>{t('account.admin.removeTitle', { name: removing?.label ?? '' })}</AlertDialogTitle>
            <AlertDialogDescription>{removing?.shared ? t('account.prov.removeBodyShared') : t('account.prov.removeBody')}</AlertDialogDescription>
          </AlertDialogHeader>
          <AlertDialogFooter>
            <AlertDialogCancel>{t('account.prov.keepIt')}</AlertDialogCancel>
            <AlertDialogAction className={buttonVariants({ variant: 'destructive' })} onClick={() => { const p = removing; setRemoving(null); if (p) void remove(p); }}>{t('common.remove')}</AlertDialogAction>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>
    </Section>
  );
}

/** The Providers page's detail pane for one saved AI service: what it is, change it, remove it. Same requests and the same server-side
 *  authority as the list above (PUT / DELETE /api/providers/:id). The on/off switch is on the list row and, when this person may use it, also passed in as `useInChat`. */
export function ApiProviderDetail({ provider, onChanged, onRemoved, useInChat }: { provider: Provider; onChanged: () => void; onRemoved: () => void; /** The on/off switch, when this person may switch the service. */ useInChat?: React.ReactNode }) {
  const t = useT();
  const isAdmin = useContext(SessionContext)?.user.role === 'admin';
  const [editing, setEditing] = useState(false);
  const [removing, setRemoving] = useState(false);
  const [status, setStatus] = useState('');
  const canEdit = !provider.isDefault && !provider.managed && (!provider.shared || isAdmin);
  const address = isAdmin ? provider.baseUrl : undefined;
  const remove = async () => {
    setStatus('');
    try { await deleteProvider(provider.id); onRemoved(); }
    catch { setStatus(providerFailure('remove')); }
  };
  return (
    <div data-api-provider-detail={provider.id} className="flex min-w-0 flex-col gap-4">
      <SettingCard>
        <SettingRow label={t('settings.prov.status')}>
          <span className="text-sm text-fg-muted">{provider.enabled === false ? t('common.off') : t('settings.pm.connected')}</span>
        </SettingRow>
        <SettingRow label={t('settings.pm.name')}><span className="min-w-0 truncate text-sm text-fg-muted">{provider.label}</span></SettingRow>
        {address && <SettingRow label={t('settings.pm.address')}><span className="min-w-0 break-all text-right text-sm text-fg-muted">{address}</span></SettingRow>}
        {provider.apiKeyMasked && <SettingRow label={t('settings.pm.key')}><span className="text-sm text-fg-muted">{provider.apiKeyMasked}</span></SettingRow>}
        {provider.defaultModel && <SettingRow label={t('settings.pm.model')}><span className="min-w-0 truncate text-sm text-fg-muted">{provider.defaultModel}</span></SettingRow>}
        {provider.shared && <SettingRow label={t('settings.pm.sharing')}><span className="text-sm text-fg-muted">{t('account.prov.sharedWith')}</span></SettingRow>}
        {useInChat && <SettingRow label={t('settings.pm.useInChat')} hint={t('settings.pm.useInChatServiceHint')}>{useInChat}</SettingRow>}
      </SettingCard>
      {canEdit && !editing && (
        <div className="flex flex-wrap gap-2">
          <Button size="sm" variant="secondary" data-api-provider-edit="" className="max-md:min-h-touch" aria-label={t('account.prov.change', { name: provider.label })} onClick={() => setEditing(true)}><Pencil /> {t('common.edit')}</Button>
          <Button size="sm" variant="ghost" data-api-provider-remove="" className="max-md:min-h-touch" aria-label={t('account.prov.removeLabel', { name: provider.label })} onClick={() => setRemoving(true)}><Trash2 /> {t('common.remove')}</Button>
        </div>
      )}
      {editing && <ProviderForm key={provider.id} provider={provider} allowShared={false} onCancel={() => setEditing(false)} onSaved={() => { setEditing(false); setStatus(t('account.prov.saved', { name: provider.label })); onChanged(); }} />}
      {status && <p role="status" className="text-xs text-fg-muted">{status}</p>}
      <AlertDialog open={removing} onOpenChange={(o) => { if (!o) setRemoving(false); }}>
        <AlertDialogContent>
          <AlertDialogHeader>
            <AlertDialogTitle>{t('account.admin.removeTitle', { name: provider.label })}</AlertDialogTitle>
            <AlertDialogDescription>{provider.shared ? t('account.prov.removeBodyShared') : t('account.prov.removeBody')}</AlertDialogDescription>
          </AlertDialogHeader>
          <AlertDialogFooter>
            <AlertDialogCancel>{t('account.prov.keepIt')}</AlertDialogCancel>
            <AlertDialogAction className={buttonVariants({ variant: 'destructive' })} onClick={() => { setRemoving(false); void remove(); }}>{t('common.remove')}</AlertDialogAction>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>
    </div>
  );
}
