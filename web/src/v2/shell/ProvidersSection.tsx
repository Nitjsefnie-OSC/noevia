import { useCallback, useContext, useEffect, useRef, useState } from 'react';
import { scrollPaneTo } from '../lib/scroll-pane';
import { Pencil, Plus, RefreshCw, Trash2 } from 'lucide-react';
import { createProvider, deleteProvider, fetchProviders, testProvider, updateProvider } from '../../shared/api';
import { fetchProviderStatus, type ProviderStatusEntry } from '../../shared/providers-api';
import type { ApiProviderKind, Provider } from '../../shared/types';
import { plainError } from '../lib/errors';
import { getProviderStatusSummary } from '../lib/provider-status';
import { Badge } from '../components/ui/badge';
import { Button, buttonVariants } from '../components/ui/button';
import { SecretInput } from '../components/SecretInput';
import { StatusDot, type DotState } from '../components/StatusDot';
import { Input } from '../components/ui/input';
import {
  AlertDialog, AlertDialogAction, AlertDialogCancel, AlertDialogContent, AlertDialogDescription,
  AlertDialogFooter, AlertDialogHeader, AlertDialogTitle,
} from '../components/ui/alert-dialog';
import { useFeature } from '../data/features';
import { SessionContext } from '../data/session';
import { providerPresets } from '../lib/setup-model';
import { providerFailure, isNvidiaHost, parseContextInput, providerProblem } from '../lib/connections-model';
import { cn } from '../lib/utils';
import '../i18n/common';
import '../i18n/account';
import '../i18n/settings';
import { useT, type Translate } from '../i18n';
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
export interface ConnectProbeResult {
  provider: Provider;
  models: string[];
}

export interface LiveReachability {
  state: 'reachable' | 'unreachable' | 'checking';
  modelCount?: number;
  error?: string;
  checkedAt: number;
}

export interface ResolvedReachability {
  state: 'reachable' | 'unreachable' | 'attention' | 'off' | 'checking' | 'unknown';
  dot: DotState;
  badgeVariant: 'success' | 'destructive' | 'warning' | 'outline';
  label: string;
  detail: string | null;
}

/** Resolve honest reachability for a provider row from live probe results and server status cache (no fake Connected state). */
export function resolveProviderReachability(
  provider: Provider,
  live: LiveReachability | undefined,
  statusEntry: ProviderStatusEntry | undefined,
  t: Translate,
): ResolvedReachability {
  if (provider.enabled === false) {
    return { state: 'off', dot: 'disconnected', badgeVariant: 'outline', label: t('account.prov.reach.off'), detail: null };
  }
  if (live?.state === 'checking') {
    return { state: 'checking', dot: 'idle', badgeVariant: 'outline', label: t('account.prov.reach.checking'), detail: null };
  }
  // Prefer the fresher reading by checkedAt so a newer server status refresh is never shadowed by an older live probe.
  const useLive = !!live && (!statusEntry || live.checkedAt >= statusEntry.checkedAt);
  if (useLive && live.state === 'reachable') {
    const label = live.modelCount === 1
      ? t('account.prov.reach.reachableOne')
      : typeof live.modelCount === 'number' && live.modelCount > 1
        ? t('account.prov.reach.reachableModels', { n: String(live.modelCount) })
        : t('account.prov.reach.reachable');
    return { state: 'reachable', dot: 'connected', badgeVariant: 'success', label, detail: null };
  }
  if (useLive && live.state === 'unreachable') {
    return { state: 'unreachable', dot: 'error', badgeVariant: 'destructive', label: t('account.prov.reach.unreachable'), detail: live.error ?? null };
  }
  if (statusEntry) {
    const summary = getProviderStatusSummary(provider, statusEntry, false, false);
    if (summary.kind === 'disabled') {
      return { state: 'off', dot: 'disconnected', badgeVariant: 'outline', label: t('account.prov.reach.off'), detail: summary.detailText };
    }
    if (summary.kind === 'available' || summary.kind === 'authenticated') {
      const count = statusEntry.models.length;
      const label = count === 1
        ? t('account.prov.reach.reachableOne')
        : count > 1
          ? t('account.prov.reach.reachableModels', { n: String(count) })
          : t('account.prov.reach.reachable');
      return { state: 'reachable', dot: 'connected', badgeVariant: 'success', label, detail: null };
    }
    if (
      summary.kind === 'not-authenticated'
      || summary.kind === 'needs-attention'
      || summary.kind === 'not-approved'
      || summary.kind === 'invalid-url'
    ) {
      return { state: 'attention', dot: 'waiting', badgeVariant: 'warning', label: t('account.prov.reach.attention'), detail: summary.detailText };
    }
    return { state: 'unreachable', dot: 'error', badgeVariant: 'destructive', label: t('account.prov.reach.unreachable'), detail: summary.detailText };
  }
  return { state: 'unknown', dot: 'disconnected', badgeVariant: 'outline', label: t('account.prov.reach.notChecked'), detail: null };
}

/**
 * Keep the service, then prove the connection by the saved row's own id, returning the models answered by /v1/models.
 * If the proof fails, take the row away again (or throw ProviderKept if delete fails too).
 */
export async function connectProviderWithProbe({ label, baseUrl, apiKey, model, context, shared, kind }: { label: string; baseUrl: string; apiKey: string; model: string; context: string; shared: boolean; kind?: ApiProviderKind }): Promise<ConnectProbeResult> {
  const ctx = parseContextInput(context);
  const url = baseUrl.trim();
  const key = apiKey.trim();
  const created = await createProvider({ label: label.trim(), baseUrl: url, apiKey: key || undefined, defaultModel: model.trim() || undefined, shared, ...(ctx && ctx !== 'invalid' ? { contextTokens: ctx } : {}), ...(kind ? { kind } : {}) });
  try {
    const probe = await testProvider({ baseUrl: url, apiKey: key || undefined, providerId: created.id, ...(kind ? { kind } : {}) });
    return { provider: created, models: Array.isArray(probe?.models) ? probe.models : [] };
  } catch (e) {
    // A service that does not answer is not left in the list. If it cannot be taken away either, it stays saved: say so, and the caller
    // reloads the list so the row shows (to remove by hand) and a second try cannot quietly make a duplicate.
    let gone = true;
    await deleteProvider(created.id).catch(() => { gone = false; });
    throw gone ? e : new ProviderKept(created);
  }
}

/**
 * Keep the service, then prove the connection by the saved row's own id, and take the row away again if the proof fails. The server tests
 * a typed public address for nobody (400) and any address with no row for a member (403), but it tests a saved row's own address, so the
 * test has to come second. A row that could not be saved is refused before anything is tested (a member's address must be approved).
 * Shared by the add form and the Add provider steps.
 */
export async function connectProvider(args: { label: string; baseUrl: string; apiKey: string; model: string; context: string; shared: boolean; kind?: ApiProviderKind }): Promise<Provider> {
  const { provider } = await connectProviderWithProbe(args);
  return provider;
}

/** A service was saved, its test failed, and taking it out again failed too: it is still in the list. */
export class ProviderKept extends Error {
  constructor(readonly provider: Provider) { super(providerFailure('kept')); this.name = 'ProviderKept'; }
}

export function ProviderForm({ provider, allowShared, onSaved, onCancel, onLeftBehind }: { provider?: Provider; allowShared: boolean; onSaved: (p: Provider, probeModels?: string[]) => void; onCancel: () => void; /** A new service was saved, failed its test and could not be taken out again: reload the list so it shows. */ onLeftBehind?: (kept: Provider, err: string) => void }) {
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
        let probeModels: string[] | undefined;
        if (url.replace(/\/+$/, '') !== provider.baseUrl || key) {
          const probe = await testProvider({ baseUrl: url, apiKey: key || undefined, providerId: provider.id });
          probeModels = Array.isArray(probe?.models) ? probe.models : [];
        }
        const saved = await updateProvider(provider.id, { label: label.trim(), baseUrl: url, ...(key ? { apiKey: key } : {}), defaultModel: model.trim(), contextTokens: ctx === 'invalid' ? null : ctx });
        setApiKey('');
        onSaved(saved, probeModels);
      } else {
        const { provider: created, models } = await connectProviderWithProbe({ label, baseUrl, apiKey, model, context, shared: allowShared && shared });
        setApiKey('');
        onSaved(created, models);
      }
    } catch (e) {
      if (e instanceof ProviderKept) {
        const msg = providerFailure('kept');
        setError(msg);
        onLeftBehind?.(e.provider, msg);
      } else {
        setError(plainError(e, editing ? providerFailure('save') : providerFailure('connect')));
      }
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
      {!allowShared && !editing && <p className={note}>{t('account.prov.memberHint')}</p>}
      {error && <p role="alert" className="text-xs text-danger">{error}</p>}
      <div className="flex flex-wrap gap-2">
        <Button type="submit" variant="brand" disabled={busy || !label.trim() || !baseUrl.trim()}>{busy ? (editing ? t('common.saving') : t('account.devices.connecting')) : editing ? t('account.prov.saveChanges') : t('account.prov.connect')}</Button>
        <Button type="button" variant="ghost" disabled={busy} onClick={onCancel}>{t('common.cancel')}</Button>
      </div>
    </form>
  );
}

/** Settings > Integrations > AI services: list, add, change and remove. */
export function ProvidersSection({ onChanged, title, hint, addLabel, only, reloadKey = 0, external, addRequest = 0 }: {
  onChanged?: () => void;
  /** Models & connections shows this list under its own heading, without the providers its account cards already show. */
  title?: string; hint?: string; addLabel?: string; only?: (rows: Provider[]) => Provider[]; reloadKey?: number;
  /** When the parent already fetched /api/providers (Connections), reuse that snapshot instead of issuing a second read. */
  external?: { providers: Provider[] | null; error: string; onRetry: () => void };
  /** Counts up each time a control elsewhere on the page asks for the add form: it opens and is brought into view. */
  addRequest?: number;
}) {
  const t = useT();
  const isAdmin = useContext(SessionContext)?.user.role === 'admin';
  const aiProvidersOn = useFeature('aiProviders').on;
  const [ownProviders, setOwnProviders] = useState<Provider[] | null>(null);
  const [ownError, setOwnError] = useState('');
  const [adding, setAdding] = useState(false);
  const [editing, setEditing] = useState<string | null>(null);
  const [removing, setRemoving] = useState<Provider | null>(null);
  const [status, setStatus] = useState('');
  const [tick, setTick] = useState(0);
  const [serverStatus, setServerStatus] = useState<Map<string, ProviderStatusEntry>>(() => new Map());
  const [liveReach, setLiveReach] = useState<Record<string, LiveReachability>>({});
  const [highlightId, setHighlightId] = useState<string | null>(null);
  const addBox = useRef<HTMLDivElement>(null);
  const rowRefs = useRef<Map<string, HTMLDivElement>>(new Map());
  const settledAddRef = useRef(0);
  const mountedRef = useRef(true);
  const probeSeqRef = useRef<Map<string, number>>(new Map());
  const statusSeqRef = useRef(0);
  useEffect(() => {
    mountedRef.current = true;
    return () => { mountedRef.current = false; };
  }, []);
  const bumpProbeSeq = (id: string): number => {
    const next = (probeSeqRef.current.get(id) ?? 0) + 1;
    probeSeqRef.current.set(id, next);
    return next;
  };
  const focusAdd = useCallback(() => {
    const frame = requestAnimationFrame(() => {
      if (addBox.current) scrollPaneTo(addBox.current);
      addBox.current?.querySelector<HTMLElement>('input, select')?.focus({ preventScroll: true });
    });
    return () => cancelAnimationFrame(frame);
  }, []);
  useEffect(() => {
    if (!addRequest) return;
    setAdding(true);
    return focusAdd();
  }, [addRequest, focusAdd]);
  const managedExternally = external !== undefined;
  useEffect(() => {
    if (managedExternally) return;
    let live = true;
    fetchProviders().then((v) => { if (live) { setOwnProviders(v.providers); setOwnError(''); } }).catch(() => { if (live) setOwnError(providerFailure('load')); });
    return () => { live = false; };
  }, [tick, reloadKey, managedExternally]);
  useEffect(() => {
    if (!aiProvidersOn) return;
    const seq = ++statusSeqRef.current;
    let live = true;
    fetchProviderStatus().then((res) => {
      if (!live || !mountedRef.current || statusSeqRef.current !== seq) return;
      const next = new Map<string, ProviderStatusEntry>();
      for (const entry of res.providers ?? []) next.set(entry.id, entry);
      setServerStatus(next);
    }).catch(() => {
      if (!live || !mountedRef.current || statusSeqRef.current !== seq) return;
      setServerStatus(new Map());
    });
    return () => { live = false; };
  }, [aiProvidersOn, tick, reloadKey]);
  const providers = managedExternally ? external.providers : ownProviders;
  const error = managedExternally ? external.error : ownError;
  const refresh = () => { if (managedExternally) external.onRetry(); else setTick((n) => n + 1); };
  // Once the initial providers list finishes loading above, bring the requested add form back into view.
  useEffect(() => {
    if (!addRequest || !adding || !providers || settledAddRef.current === addRequest) return;
    settledAddRef.current = addRequest;
    return focusAdd();
  }, [addRequest, adding, providers, focusAdd]);
  useEffect(() => {
    if (!highlightId) return;
    const el = rowRefs.current.get(highlightId);
    if (!el) return;
    scrollPaneTo(el);
    const timer = window.setTimeout(() => setHighlightId((cur) => (cur === highlightId ? null : cur)), 2500);
    return () => window.clearTimeout(timer);
  }, [highlightId, providers]);
  // A subscription sign-in (ChatGPT, Claude, Codex) is its own card and never a saved provider; the server is the authority on who may
  // change a shared row, this only hides the button.
  const all = (providers ?? []).filter((p) => !isSignInRow(p));
  const rows = only ? only(all) : all;
  const canEdit = (p: Provider) => !p.isDefault && !p.managed && !p.external && (!p.shared || isAdmin);
  const checkRow = async (p: Provider) => {
    if (!p.baseUrl) return;
    const seq = bumpProbeSeq(p.id);
    setLiveReach((prev) => ({ ...prev, [p.id]: { state: 'checking', checkedAt: Date.now() } }));
    try {
      const probe = await testProvider({ baseUrl: p.baseUrl, providerId: p.id });
      if (!mountedRef.current || probeSeqRef.current.get(p.id) !== seq) return;
      const models = Array.isArray(probe?.models) ? probe.models : [];
      setLiveReach((prev) => ({ ...prev, [p.id]: { state: 'reachable', modelCount: models.length, checkedAt: Date.now() } }));
      setStatus(t('account.prov.connectedReachable', { name: p.label }));
    } catch (e) {
      if (!mountedRef.current || probeSeqRef.current.get(p.id) !== seq) return;
      const fallback = t('account.prov.reach.unreachable');
      const msg = plainError(e, fallback);
      setLiveReach((prev) => ({ ...prev, [p.id]: { state: 'unreachable', error: msg, checkedAt: Date.now() } }));
      setStatus(msg === fallback ? `${p.label}: ${fallback}` : `${p.label}: ${fallback} — ${msg}`);
    }
  };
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
      {rows.map((p) => {
        const reach = resolveProviderReachability(p, liveReach[p.id], serverStatus.get(p.id), t);
        const hintParts = [
          isAdmin ? p.baseUrl : '',
          p.apiKeyMasked ? t('account.prov.keyMasked', { key: p.apiKeyMasked }) : '',
          p.shared ? t('account.prov.sharedWith') : '',
          (reach.state === 'unreachable' || reach.state === 'attention') && reach.detail && reach.detail !== reach.label ? reach.detail : '',
        ].filter(Boolean);
        return (
          <div
            key={p.id}
            ref={(el) => { if (el) rowRefs.current.set(p.id, el); else rowRefs.current.delete(p.id); }}
            data-provider-row-item={p.id}
            data-provider-reachability={reach.state}
            className={cn('flex scroll-mt-20 flex-col gap-2 rounded-lg transition-colors duration-fast', highlightId === p.id && 'ring-2 ring-brand/60')}
          >
            <Row label={p.label} hint={hintParts.join(' · ') || undefined}>
              <div className="flex shrink-0 flex-wrap items-center justify-end gap-1.5">
                <Badge variant={reach.badgeVariant} data-provider-status-badge={p.id} title={reach.detail ?? undefined}>
                  <StatusDot state={reach.dot} className="size-1.5" />
                  <span>{reach.label}</span>
                </Badge>
                {p.defaultModel && <span className="hidden min-w-0 max-w-40 truncate text-xs text-fg-subtle sm:inline">{p.defaultModel}</span>}
                {canEdit(p) && p.baseUrl && (
                  <Button
                    type="button"
                    size="icon-sm"
                    variant="ghost"
                    data-provider-check={p.id}
                    className="[@media(pointer:coarse)]:min-h-touch [@media(pointer:coarse)]:min-w-touch"
                    aria-label={t('account.prov.reach.checkLabel', { name: p.label })}
                    disabled={reach.state === 'checking'}
                    onClick={() => void checkRow(p)}
                  >
                    <RefreshCw className={cn('size-3.5', reach.state === 'checking' && 'motion-safe:animate-spin')} />
                  </Button>
                )}
                {canEdit(p) && <Button size="icon-sm" variant="ghost" aria-label={t('account.prov.change', { name: p.label })} aria-expanded={editing === p.id} onClick={() => setEditing(editing === p.id ? null : p.id)}><Pencil /></Button>}
                {canEdit(p) && <Button size="icon-sm" variant="ghost" aria-label={t('account.prov.removeLabel', { name: p.label })} onClick={() => setRemoving(p)}><Trash2 /></Button>}
              </div>
            </Row>
            {editing === p.id && (
              <ProviderForm
                key={p.id}
                provider={p}
                allowShared={false}
                onCancel={() => setEditing(null)}
                onSaved={(saved, probeModels) => {
                  setEditing(null);
                  bumpProbeSeq(saved.id);
                  if (probeModels !== undefined) {
                    setLiveReach((prev) => ({ ...prev, [saved.id]: { state: 'reachable', modelCount: probeModels.length, checkedAt: Date.now() } }));
                  } else {
                    setLiveReach((prev) => {
                      if (!(saved.id in prev)) return prev;
                      const next = { ...prev };
                      delete next[saved.id];
                      return next;
                    });
                  }
                  setStatus(probeModels !== undefined ? t('account.prov.connectedReachable', { name: saved.label }) : t('account.prov.saved', { name: saved.label }));
                  onChanged?.();
                  refresh();
                }}
              />
            )}
          </div>
        );
      })}
      {adding
        ? (
          <div ref={addBox} data-add-service-form="" className="scroll-mt-24">
            <ProviderForm
              allowShared={isAdmin}
              onCancel={() => setAdding(false)}
              onSaved={(created, probeModels) => {
                setAdding(false);
                bumpProbeSeq(created.id);
                setLiveReach((prev) => ({ ...prev, [created.id]: { state: 'reachable', modelCount: probeModels?.length, checkedAt: Date.now() } }));
                setHighlightId(created.id);
                setStatus(t('account.prov.connectedReachable', { name: created.label }));
                onChanged?.();
                refresh();
              }}
              onLeftBehind={(kept, errMsg) => {
                bumpProbeSeq(kept.id);
                setLiveReach((prev) => ({ ...prev, [kept.id]: { state: 'unreachable', error: errMsg, checkedAt: Date.now() } }));
                setHighlightId(kept.id);
                onChanged?.();
                refresh();
              }}
            />
          </div>
        )
        : <Button variant="secondary" className="self-start" data-providers-add-btn="" onClick={() => { setAdding(true); focusAdd(); }}><Plus /> {addLabel ?? t('account.prov.add')}</Button>}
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
export function ApiProviderDetail({ provider, onChanged, onRemoved, useInChat, reachability, onCheck, checking = false, onSavedProbe }: {
  provider: Provider;
  onChanged: () => void;
  onRemoved: () => void;
  /** The on/off switch, when this person may switch the service. */
  useInChat?: React.ReactNode;
  reachability?: ResolvedReachability;
  onCheck?: () => void;
  checking?: boolean;
  /** Notifies parent when an inline edit re-probed (or did not re-probe) so stale liveReach can be updated or cleared. */
  onSavedProbe?: (id: string, probeModels?: string[]) => void;
}) {
  const t = useT();
  const isAdmin = useContext(SessionContext)?.user.role === 'admin';
  const [editing, setEditing] = useState(false);
  const [removing, setRemoving] = useState(false);
  const [status, setStatus] = useState('');
  const canEdit = !provider.isDefault && !provider.managed && !provider.external && (!provider.shared || isAdmin);
  const address = isAdmin ? provider.baseUrl : undefined;
  const remove = async () => {
    setStatus('');
    try { await deleteProvider(provider.id); onRemoved(); }
    catch { setStatus(providerFailure('remove')); }
  };
  const fallbackReach = resolveProviderReachability(provider, undefined, undefined, t);
  const reach = reachability ?? fallbackReach;
  const showDetail = (reach.state === 'unreachable' || reach.state === 'attention') && !!reach.detail && reach.detail !== reach.label;
  return (
    <div data-api-provider-detail={provider.id} data-provider-reachability={reach.state} className="flex min-w-0 flex-col gap-4">
      <SettingCard>
        <SettingRow label={t('settings.prov.status')} hint={showDetail ? reach.detail ?? undefined : undefined}>
          <div className="flex flex-wrap items-center justify-end gap-2">
            <Badge variant={reach.badgeVariant} data-api-provider-status-badge={provider.id} title={reach.detail ?? undefined}>
              <StatusDot state={reach.dot} className="size-1.5" />
              <span>{reach.label}</span>
            </Badge>
            {onCheck && canEdit && provider.baseUrl && (
              <Button type="button" size="sm" variant="ghost" data-api-provider-check="" disabled={checking || reach.state === 'checking'} onClick={onCheck}>
                <RefreshCw className={cn('mr-1 size-3.5', (checking || reach.state === 'checking') && 'motion-safe:animate-spin')} />
                {t('account.prov.reach.check')}
              </Button>
            )}
          </div>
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
      {editing && (
        <ProviderForm
          key={provider.id}
          provider={provider}
          allowShared={false}
          onCancel={() => setEditing(false)}
          onSaved={(saved, probeModels) => {
            setEditing(false);
            onSavedProbe?.(saved.id, probeModels);
            setStatus(probeModels !== undefined ? t('account.prov.connectedReachable', { name: saved.label }) : t('account.prov.saved', { name: saved.label }));
            onChanged();
          }}
        />
      )}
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
