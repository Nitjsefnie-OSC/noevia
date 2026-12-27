// Settings > Providers & Models (S4b): one two-pane page. Left: every place an answer can come from (the local engine, each subscription
// sign-in, each saved AI service, each added machine, the coding agents) with its status and, where the server has one, its on/off switch,
// and "Add provider" at the end. Right: the chosen one in full: status, name, account, setup, change, sign out, remove.
// Every control the old Accounts & AI cards and the separate provider lists had is here, behind the same requests. A switch only turns a
// provider off for new chats: it never signs out, never removes a key and never deletes a machine (server rule, S4a).
import { useCallback, useEffect, useRef, useState, type ReactNode } from 'react';
import { Bot, Cpu, Plug, Plus, RefreshCw, Server } from 'lucide-react';
import { fetchProviders, testProvider } from '../../shared/api';
import { fetchProviderStatus, setProviderEnabled, type ProviderStatusEntry } from '../../shared/providers-api';
import { setCliProviderEnabled, type CliName, type CliProvider } from '../../shared/cli-providers-api';
import { fetchMachines, machineAction, type Machine, type MachinesView } from '../../shared/machines-api';
import { isSignInRow } from '../../shared/slots-api';
import type { Provider } from '../../shared/types';
import { Button } from '../components/ui/button';
import { ScrollArea } from '../components/ui/scroll-area';
import { Switch } from '../components/ui/switch';
import { useFeature } from '../data/features';
import { useSession } from '../data/session';
import { useT } from '../i18n';
import '../i18n/account';
import '../i18n/common';
import '../i18n/engine';
import '../i18n/settings';
import { beforeSignIn, cliStatusLine } from '../lib/cli-provider-status';
import { givesLine } from '../lib/sign-in-gives';
import { machineName } from '../lib/engine-machines';
import { plainError } from '../lib/errors';
import { cn } from '../lib/utils';
import { CliProviderCards, ProviderMark, useCliProviders, useCliWords } from '../surfaces/CliProviders';
import { LocalEngineCard } from './AccountsAiPane';
import { AgentProvidersCard } from './AgentProvidersCard';
import { PlanUsageCard, usePlanUsage } from './PlanUsage';
import { go } from './routes';
import { AddProviderWizard } from './AddProviderWizard';
import { ApiProviderDetail, resolveProviderReachability, type LiveReachability } from './ProvidersSection';
import { SettingCard, SettingRow } from './settings-ui';

type Sel = 'local' | 'agents' | 'add' | `cli:${CliName}` | `api:${string}` | `machine:${string}`;
type Dot = 'ok' | 'warn' | 'err' | 'idle';

const SWITCHABLE_CLI: readonly CliName[] = ['claude', 'agy', 'codex'];
const SHORT_KEY: Record<CliName, 'ai.accounts.short.claude' | 'ai.accounts.short.agy' | 'ai.accounts.short.codex' | 'ai.accounts.short.freebuff'> = {
  claude: 'ai.accounts.short.claude', agy: 'ai.accounts.short.agy', codex: 'ai.accounts.short.codex', freebuff: 'ai.accounts.short.freebuff',
};
const DOT_CLASS: Record<Dot, string> = { ok: 'bg-success', warn: 'bg-warning', err: 'bg-danger', idle: 'bg-fg-subtle' };
/** The server never lets these be switched: the web host, the built-in engine and the local entry. */
const FIXED_MACHINE = new Set(['local', 'web', 'engine']);
const CHAT_SERVICES = new Set(['chatFast', 'chatSmart', 'chatCode', 'chatCreative', 'vision']);
const isSwitchableMachine = (m: Machine) => !m.builtIn && m.kind !== 'server' && !FIXED_MACHINE.has(m.id);

function Mark({ children, on }: { children: ReactNode; on?: boolean }) {
  return (
    <span aria-hidden className={cn('flex size-10 shrink-0 items-center justify-center rounded-lg select-none', on ? 'bg-selected text-fg' : 'bg-field text-fg-muted')}>
      {children}
    </span>
  );
}

function Group({ title, children }: { title: string; children: ReactNode }) {
  return (
    <div role="group" aria-label={title} className="flex flex-col">
      <h3 className="px-3 pb-1 pt-3 text-xs font-medium text-fg-muted">{title}</h3>
      <div role="list" aria-label={title} className="flex flex-col">{children}</div>
    </div>
  );
}

function ListRow({ id, selected, onSelect, mark, title, sub, dot, status, toggle, attr }: {
  id: string; selected: boolean; onSelect: () => void; mark: ReactNode; title: string; sub?: string; dot: Dot; status: string;
  toggle?: ReactNode; attr?: Record<string, string>;
}) {
  return (
    <div role="listitem" data-pm-row={id} {...attr} className={cn('flex items-center gap-2 pr-3 transition-colors duration-instant', selected ? 'bg-selected' : 'hover:bg-hover')}>
      <button
        type="button"
        aria-pressed={selected}
        onClick={onSelect}
        className="flex min-h-touch min-w-0 flex-1 cursor-pointer items-center gap-3 px-3 py-2.5 text-left outline-none focus-visible:bg-hover focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-brand"
      >
        {mark}
        <span className="min-w-0 flex-1">
          <span className="flex min-w-0 items-baseline gap-x-2">
            <span data-pm-title="" className="truncate text-sm font-medium text-fg">{title}</span>
            {sub && <span className="hidden min-w-0 truncate text-xs text-fg-muted @sm:inline">{sub}</span>}
          </span>
          <span className="mt-0.5 flex items-start gap-1.5 text-xs text-fg-muted">
            {/* The dot stays with the first line: beside a switch in the narrow list the status takes two. */}
            <span aria-hidden data-status-dot={dot} className={cn('mt-1 size-2 shrink-0 rounded-full', DOT_CLASS[dot])} />
            <span data-pm-status="" className="min-w-0 break-words">{status}</span>
          </span>
        </span>
      </button>
      {toggle}
    </div>
  );
}

export function ProvidersModelsPane({ targetSection = null, targetNonce = 0 }: { targetSection?: string | null; targetNonce?: number }) {
  const t = useT();
  const isAdmin = useSession().user.role === 'admin';
  const aiProviders = useFeature('aiProviders').on;
  const cli = useCliProviders(true);
  const words = useCliWords();
  const [rows, setRows] = useState<Provider[] | null>(null);
  const [rowsFailed, setRowsFailed] = useState(false);
  const [serverStatus, setServerStatus] = useState<Map<string, ProviderStatusEntry>>(() => new Map());
  const [liveReach, setLiveReach] = useState<Record<string, LiveReachability>>({});
  const [machines, setMachines] = useState<MachinesView | null>(null);
  const [readyAgents, setReadyAgents] = useState<number | null>(null);
  const [sel, setSel] = useState<Sel | null>(null);
  const [busy, setBusy] = useState<ReadonlySet<string>>(new Set());
  const [signInFor, setSignInFor] = useState<CliName | null>(null);
  const [problem, setProblem] = useState<{ id: string; name: string; text: string } | null>(null);
  const [checking, setChecking] = useState(false);
  const [machinesFailed, setMachinesFailed] = useState(false);
  const [tick, setTick] = useState(0);
  const usage = usePlanUsage(tick);
  const detailRef = useRef<HTMLDivElement>(null);
  const gridRef = useRef<HTMLDivElement>(null);
  const cliRef = useRef<CliProvider[]>([]);
  cliRef.current = cli.providers;
  const handledLink = useRef('');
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

  const loadRows = useCallback(async () => {
    try {
      const data = (await fetchProviders()).providers ?? [];
      if (!mountedRef.current) return;
      setRows(data);
      setRowsFailed(false);
    } catch {
      if (mountedRef.current) setRowsFailed(true);
    }
  }, []);
  const loadStatus = useCallback(async (refresh = false) => {
    if (!aiProviders) return;
    const seq = ++statusSeqRef.current;
    const probeSnapshot = new Map(probeSeqRef.current);
    try {
      const res = await fetchProviderStatus(refresh ? { refresh: true } : undefined);
      if (!mountedRef.current || statusSeqRef.current !== seq) return;
      const next = new Map<string, ProviderStatusEntry>();
      for (const entry of res.providers ?? []) next.set(entry.id, entry);
      setServerStatus(next);
      if (refresh) {
        // Clear older liveReach entries that were not updated by a newer in-flight probe while refreshing.
        setLiveReach((prev) => {
          let changed = false;
          const kept: Record<string, LiveReachability> = {};
          for (const [id, entry] of Object.entries(prev)) {
            if (entry.state === 'checking' || probeSeqRef.current.get(id) !== probeSnapshot.get(id)) {
              kept[id] = entry;
            } else {
              changed = true;
            }
          }
          return changed ? kept : prev;
        });
      }
    } catch {
      if (!mountedRef.current || statusSeqRef.current !== seq) return;
      if (refresh) setServerStatus(new Map());
    }
  }, [aiProviders]);
  const loadMachines = useCallback(async () => {
    if (!isAdmin) return;
    try {
      const data = await fetchMachines({ health: true });
      if (!mountedRef.current) return;
      setMachines(data);
      setMachinesFailed(false);
    } catch {
      if (mountedRef.current) setMachinesFailed(true);
    }
  }, [isAdmin]);
  useEffect(() => { void loadRows(); void loadStatus(); void loadMachines(); }, [loadRows, loadStatus, loadMachines]);

  const recheck = async () => {
    setChecking(true);
    setTick((n) => n + 1);
    try { await Promise.all([cli.reload(), loadRows(), loadStatus(true), loadMachines()]); } finally { if (mountedRef.current) setChecking(false); }
  };

  const checkService = async (p: Provider) => {
    if (!p.baseUrl) return;
    const seq = bumpProbeSeq(p.id);
    setLiveReach((prev) => ({ ...prev, [p.id]: { state: 'checking', checkedAt: Date.now() } }));
    try {
      const probe = await testProvider({ baseUrl: p.baseUrl, providerId: p.id });
      if (!mountedRef.current || probeSeqRef.current.get(p.id) !== seq) return;
      const models = Array.isArray(probe?.models) ? probe.models : [];
      setLiveReach((prev) => ({ ...prev, [p.id]: { state: 'reachable', modelCount: models.length, checkedAt: Date.now() } }));
    } catch (err) {
      if (!mountedRef.current || probeSeqRef.current.get(p.id) !== seq) return;
      setLiveReach((prev) => ({ ...prev, [p.id]: { state: 'unreachable', error: plainError(err, t('account.prov.reach.unreachable')), checkedAt: Date.now() } }));
    }
  };

  // The old section links (#/settings/api-providers, #/settings/agent-providers) land on the matching row: the coding agents, or the
  // first saved service (Add provider when there is none yet).
  const [pendingLink, setPendingLink] = useState<'agent-providers' | 'api-providers' | null>(null);
  useEffect(() => {
    if (targetSection !== 'agent-providers' && targetSection !== 'api-providers') return;
    const key = `${targetSection}:${targetNonce}`;
    if (handledLink.current === key) return;
    handledLink.current = key;
    setPendingLink(targetSection);
  }, [targetSection, targetNonce]);
  useEffect(() => {
    if (!pendingLink) return;
    if (pendingLink === 'agent-providers') { setSel('agents'); setPendingLink(null); return; }
    if (rows === null) return;
    const first = rows.find((p) => !isSignInRow(p) && !p.isDefault);
    setSel(first ? `api:${first.id}` : 'add');
    setPendingLink(null);
  }, [pendingLink, rows]);

  const signIns = cli.providers.filter((p) => SWITCHABLE_CLI.includes(p.cli));
  const otherTools = cli.providers.filter((p) => !SWITCHABLE_CLI.includes(p.cli));
  const services = (rows ?? []).filter((p) => !isSignInRow(p) && !p.isDefault);
  const addedMachines = (machines?.machines ?? []).filter(isSwitchableMachine);
  const firstCli = signIns.find((p) => p.state === 'signed_in') ?? signIns[0];
  const effective: Sel = sel ?? (firstCli ? `cli:${firstCli.cli}` : 'local');

  // Picking a row only moves the selection. When the two panes are stacked (a narrow window) the details sit below the list, so they
  // are brought up to the top of the page; on a wide window both panes are always in view and nothing scrolls.
  const choose = (next: Sel) => {
    setSel(next);
    const grid = gridRef.current;
    if (grid && typeof getComputedStyle === 'function' && getComputedStyle(grid).display !== 'grid') {
      requestAnimationFrame(() => detailRef.current?.scrollIntoView?.({ block: 'start' }));
    }
  };

  // Several switches can be in flight at once, so "busy" is a set; a failure is shown in the banner above the list (whichever row is
  // selected) until that same row is switched again or succeeds.
  const working = (id: string, on: boolean) => setBusy((prev) => { const next = new Set(prev); if (on) next.add(id); else next.delete(id); return next; });
  const clearProblem = (id: string) => setProblem((p) => (p && p.id === id ? null : p));
  const toggleFail = (id: string, name: string, err: unknown) => setProblem({ id, name, text: plainError(err, t('settings.pm.toggleFailed')) });

  const switchCli = async (p: CliProvider, enabled: boolean) => {
    const id = `cli:${p.cli}`;
    working(id, true); clearProblem(id);
    try {
      const now = await setCliProviderEnabled(p.cli, enabled);
      cli.update({ ...(cliRef.current.find((x) => x.cli === p.cli) ?? p), enabled: now });
    } catch (err) { toggleFail(id, t(SHORT_KEY[p.cli]), err); }
    finally { working(id, false); }
  };
  const switchService = async (p: Provider, enabled: boolean) => {
    const id = `api:${p.id}`;
    working(id, true); clearProblem(id);
    try {
      const saved = await setProviderEnabled(p.id, enabled);
      if (saved && saved.id === p.id) setRows((prev) => (prev ? prev.map((r) => (r.id === p.id ? { ...r, ...saved } : r)) : prev));
      else await loadRows();
    } catch (err) { toggleFail(id, p.label, err); }
    finally { working(id, false); }
  };
  const switchMachine = async (m: Machine, enabled: boolean) => {
    const id = `machine:${m.id}`;
    working(id, true); clearProblem(id);
    try { setMachines(await machineAction({ action: 'enable', id: m.id, enabled })); }
    catch (err) { toggleFail(id, machineName(m), err); }
    finally { working(id, false); }
  };

  const sw = (id: string, name: string, checked: boolean, onChange: (v: boolean) => void) => (
    <Switch
      data-pm-switch={id}
      // The switch is 24px tall; the pseudo-element makes its touch target 48px without moving anything.
      className="relative before:absolute before:-inset-y-3 before:inset-x-0"
      checked={checked}
      disabled={busy.has(id)}
      aria-label={t('settings.pm.toggleAria', { provider: name })}
      onCheckedChange={onChange}
    />
  );

  const cliStatus = (p: CliProvider): { dot: Dot; text: string } => {
    if (!p.enabled && !beforeSignIn(p)) return { dot: 'idle', text: t('common.off') };
    const given = cli.gives.of(p);
    if (given) return { dot: given.verdict === 'gives' ? 'ok' : given.verdict === 'none' ? 'warn' : 'idle', text: givesLine(t, given) };
    if (p.state === 'signed_in' && p.email) return { dot: 'idle', text: t('ai.cli.status.signedInAs', { email: p.email }) };
    if (p.state === 'unknown' && p.checkedAt == null) return { dot: 'idle', text: t('ai.cli.status.notChecked') };
    const line = cliStatusLine(p);
    return { dot: line.dot === 'error' ? 'err' : line.dot === 'warning' ? 'warn' : 'idle', text: t(line.key, line.params) };
  };
  const machineStatus = (m: Machine): { dot: Dot; text: string } => {
    if (m.enabled === false) return { dot: 'idle', text: t('common.off') };
    const h = machines?.health?.machines[m.id];
    if (h === 'up' || h === 'idle') return { dot: 'ok', text: t('settings.prov.localUp') };
    if (h === 'down' || h === 'unreachable') return { dot: 'err', text: t('settings.prov.localDown') };
    return { dot: 'idle', text: t('settings.pm.machineSub') };
  };

  const selCli = effective.startsWith('cli:') ? cli.providers.find((p) => `cli:${p.cli}` === effective) : undefined;
  const selService = effective.startsWith('api:') ? services.find((p) => `api:${p.id}` === effective) : undefined;
  const selMachine = effective.startsWith('machine:') ? addedMachines.find((m) => `machine:${m.id}` === effective) : undefined;

  const heading = (title: string, sub?: string) => (
    <header className="flex flex-col gap-0.5">
      <h2 className="text-base font-medium text-fg">{title}</h2>
      {sub && <p className="text-sm text-fg-muted">{sub}</p>}
    </header>
  );

  let detail: ReactNode;
  if (effective === 'local') {
    detail = <div className="flex flex-col gap-4">{heading(t('settings.prov.localEngine'), t('settings.prov.localVia'))}<LocalEngineCard view={machines} failed={machinesFailed} hideManage /></div>;
  } else if (effective === 'agents') {
    detail = null; // drawn below, always, so the list can say how many are ready
  } else if (effective === 'add') {
    detail = (
      <AddProviderWizard
        allowShared={isAdmin}
        cliProviders={cli.providers}
        signInsOn={cli.visible}
        onCancel={() => setSel(null)}
        onConnected={(created) => { bumpProbeSeq(created.id); setLiveReach((prev) => ({ ...prev, [created.id]: { state: 'reachable', checkedAt: Date.now() } })); setRows((prev) => [...(prev ?? []).filter((r) => r.id !== created.id), created]); setSel(`api:${created.id}`); void loadRows(); void loadStatus(true); }}
        onLeftBehind={() => void loadRows()}
        onSignIn={(next) => { setSel(`cli:${next}`); if (cli.providers.find((p) => p.cli === next)?.state !== 'signed_in') setSignInFor(next); }}
      />
    );
  } else if (selCli) {
    const signedIn = !beforeSignIn(selCli);
    const switchable = signedIn && SWITCHABLE_CLI.includes(selCli.cli);
    detail = (
      <div data-pm-detail={effective} className="flex min-w-0 flex-col gap-4">
        <CliProviderCards only={selCli.cli} providers={cli.providers} gives={cli.gives} onProvider={cli.update} reload={cli.reload} onGone={() => cli.hide()} triggerSignIn={signInFor} onTriggerHandled={() => setSignInFor(null)} />
        {switchable && (
          <SettingCard>
            <SettingRow label={t('settings.pm.useInChat')} hint={t('settings.pm.useInChatHint')}>
              {sw(`cli:${selCli.cli}`, words.title(selCli), selCli.enabled, (v) => void switchCli(selCli, v))}
            </SettingRow>
          </SettingCard>
        )}
        {signedIn && <PlanUsageCard usage={usage} cli={selCli.cli} />}
        <SettingCard title={t('settings.pm.setup')}>
          <SettingRow label={t('settings.prov.runtime')} hint={t('settings.prov.runtimeHint')}>
            <span className="text-sm text-fg-muted">{selCli.installed ? [t('settings.prov.installed'), selCli.version].filter(Boolean).join(' · ') : t('settings.prov.notInstalled')}</span>
          </SettingRow>
        </SettingCard>
      </div>
    );
  } else if (selService) {
    detail = (
      <div data-pm-detail={effective} className="flex min-w-0 flex-col gap-4">
        {heading(selService.label, selService.defaultModel)}
        <ApiProviderDetail
          key={selService.id}
          provider={selService}
          reachability={resolveProviderReachability(selService, liveReach[selService.id], serverStatus.get(selService.id), t)}
          onCheck={selService.baseUrl ? () => void checkService(selService) : undefined}
          checking={liveReach[selService.id]?.state === 'checking'}
          onSavedProbe={(id, probeModels) => {
            bumpProbeSeq(id);
            if (probeModels !== undefined) {
              setLiveReach((prev) => ({ ...prev, [id]: { state: 'reachable', modelCount: probeModels.length, checkedAt: Date.now() } }));
            } else {
              setLiveReach((prev) => {
                if (!(id in prev)) return prev;
                const next = { ...prev };
                delete next[id];
                return next;
              });
            }
          }}
          onChanged={() => { void loadRows(); void loadStatus(true); }}
          onRemoved={() => { setSel((cur) => (cur === `api:${selService.id}` ? null : cur)); void loadRows(); }}
          useInChat={aiProviders && !selService.managed && (!selService.shared || isAdmin)
            ? sw(`api:${selService.id}`, selService.label, selService.enabled !== false, (v) => void switchService(selService, v))
            : undefined}
        />
      </div>
    );
  } else if (selMachine) {
    const st = machineStatus(selMachine);
    detail = (
      <div data-pm-detail={effective} className="flex min-w-0 flex-col gap-4">
        {heading(machineName(selMachine), t('settings.pm.machineSub'))}
        <SettingCard>
          <SettingRow label={t('settings.prov.status')}><span className="text-sm text-fg-muted">{st.text}</span></SettingRow>
          {selMachine.address && <SettingRow label={t('settings.pm.address')}><span className="min-w-0 break-all text-right text-sm text-fg-muted">{selMachine.address}</span></SettingRow>}
          <SettingRow label={t('settings.pm.useForModels')} hint={t('settings.pm.useForModelsHint')}>
            {sw(`machine:${selMachine.id}`, machineName(selMachine), selMachine.enabled !== false, (v) => void switchMachine(selMachine, v))}
          </SettingRow>
        </SettingCard>
        {selMachine.enabled === false && selMachine.services.some((id) => CHAT_SERVICES.has(id)) && (
          <p data-pm-machine-off-note="" className="text-xs text-fg-muted">{t('settings.pm.machineOffNote')}</p>
        )}
        <Button size="sm" variant="outline" className="self-start max-md:min-h-touch" onClick={() => go('engine', 'machines')}>{t('settings.pm.manageMachine')}</Button>
      </div>
    );
  } else {
    detail = <p className="p-2 text-sm text-fg-muted">{t('settings.pm.pickOne')}</p>;
  }

  return (
    <div data-accounts-ai-pane="" data-settings-section="providers" data-providers-models="" className="flex min-w-0 flex-col gap-3">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <p className="min-w-0 text-sm text-fg-muted">{t('settings.prov.hint')}</p>
        <Button size="sm" variant="ghost" disabled={checking} onClick={() => void recheck()} aria-label={t('settings.prov.recheck')}>
          <RefreshCw strokeWidth={1.75} className={cn(checking && 'motion-safe:animate-spin')} /> {t('settings.prov.recheck')}
        </Button>
      </div>
      {(cli.error || rowsFailed || machinesFailed) && <p role="status" data-pm-load-failed="" className="text-sm text-warning">{t('settings.prov.loadFailed')}</p>}
      {problem && (
        <p role="alert" data-pm-error="" className="rounded-lg bg-surface px-3 py-2 text-sm text-danger">
          <span className="font-medium">{problem.name}</span> {problem.text}
        </p>
      )}
      <div className="ai-providers-container">
        <div ref={gridRef} className="ai-providers-grid overflow-hidden rounded-lg bg-surface">
          <div className="ai-providers-list border-b border-border bg-field">
            <ScrollArea className="ai-providers-scroll @container min-w-0">
              <div aria-label={t('settings.prov.listAria')} role="group" className="flex flex-col pb-1">
                <div role="list" aria-label={t('settings.prov.localEngine')} className="flex flex-col">
                  <ListRow
                    id="local"
                    selected={effective === 'local'}
                    onSelect={() => choose('local')}
                    mark={<Mark on><Cpu strokeWidth={1.75} className="size-4" /></Mark>}
                    title={t('settings.prov.localEngine')}
                    dot="idle"
                    status={t('settings.prov.localVia')}
                  />
                </div>
                {cli.visible && (signIns.length > 0 || otherTools.length > 0) && (
                  <Group title={t('settings.pm.groupSignIns')}>
                    {signIns.map((p) => {
                      const st = cliStatus(p);
                      return (
                        <ListRow
                          key={p.cli}
                          id={`cli:${p.cli}`}
                          attr={{ 'data-cli-row-link': p.cli }}
                          selected={effective === `cli:${p.cli}`}
                          onSelect={() => choose(`cli:${p.cli}`)}
                          mark={<ProviderMark cli={p.cli} signedIn={p.state === 'signed_in' && p.enabled} />}
                          title={t(SHORT_KEY[p.cli])}
                          sub={words.via(p)}
                          dot={st.dot}
                          status={st.text}
                          toggle={beforeSignIn(p) ? undefined : sw(`cli:${p.cli}`, t(SHORT_KEY[p.cli]), p.enabled, (v) => void switchCli(p, v))}
                        />
                      );
                    })}
                    {otherTools.map((p) => (
                      <ListRow
                        key={p.cli}
                        id={`cli:${p.cli}`}
                        selected={effective === `cli:${p.cli}`}
                        onSelect={() => choose(`cli:${p.cli}`)}
                        mark={<ProviderMark cli={p.cli} signedIn={p.state === 'signed_in'} />}
                        title={t(SHORT_KEY[p.cli])}
                        sub={words.via(p)}
                        dot={cliStatus(p).dot}
                        status={cliStatus(p).text}
                      />
                    ))}
                  </Group>
                )}
                {services.length > 0 && (
                  <Group title={t('settings.pm.groupServices')}>
                    {services.map((p) => {
                      const off = p.enabled === false;
                      const canSwitch = aiProviders && !p.managed && (!p.shared || isAdmin);
                      const reach = resolveProviderReachability(p, liveReach[p.id], serverStatus.get(p.id), t);
                      const rowDot: Dot = reach.state === 'reachable' ? 'ok' : reach.state === 'unreachable' ? 'err' : reach.state === 'attention' ? 'warn' : 'idle';
                      return (
                        <ListRow
                          key={p.id}
                          id={`api:${p.id}`}
                          selected={effective === `api:${p.id}`}
                          onSelect={() => choose(`api:${p.id}`)}
                          mark={<Mark on={!off}><Plug strokeWidth={1.75} className="size-4" /></Mark>}
                          title={p.label}
                          sub={p.defaultModel}
                          dot={rowDot}
                          status={reach.state === 'reachable' ? t('account.prov.reach.reachable') : reach.label}
                          toggle={canSwitch ? sw(`api:${p.id}`, p.label, !off, (v) => void switchService(p, v)) : undefined}
                        />
                      );
                    })}
                  </Group>
                )}
                {addedMachines.length > 0 && (
                  <Group title={t('settings.pm.groupMachines')}>
                    {addedMachines.map((m) => {
                      const st = machineStatus(m);
                      return (
                        <ListRow
                          key={m.id}
                          id={`machine:${m.id}`}
                          selected={effective === `machine:${m.id}`}
                          onSelect={() => choose(`machine:${m.id}`)}
                          mark={<Mark on={m.enabled !== false}><Server strokeWidth={1.75} className="size-4" /></Mark>}
                          title={machineName(m)}
                          dot={st.dot}
                          status={st.text}
                          toggle={sw(`machine:${m.id}`, machineName(m), m.enabled !== false, (v) => void switchMachine(m, v))}
                        />
                      );
                    })}
                  </Group>
                )}
                <Group title={t('settings.prov.agents.title')}>
                  <ListRow
                    id="agents"
                    selected={effective === 'agents'}
                    onSelect={() => choose('agents')}
                    mark={<Mark><Bot strokeWidth={1.75} className="size-4" /></Mark>}
                    title={t('settings.prov.agents.title')}
                    dot="idle"
                    status={readyAgents === null ? t('settings.accountsAi.agentsDefault') : readyAgents === 0 ? t('settings.accountsAi.agentsNone') : t.plural('settings.accountsAi.agentsReady', readyAgents)}
                  />
                </Group>
              </div>
            </ScrollArea>
            <div className="border-t border-border">
              <button
                type="button"
                data-add-service=""
                data-pm-row="add"
                aria-pressed={effective === 'add'}
                onClick={() => choose('add')}
                className={cn('flex min-h-touch w-full cursor-pointer items-center gap-3 px-3 py-2.5 text-left text-sm font-medium text-fg outline-none transition-colors duration-instant hover:bg-hover focus-visible:bg-hover focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-brand', effective === 'add' && 'bg-selected')}
              >
                <Mark><Plus strokeWidth={1.75} className="size-4" /></Mark>
                {t('ai.providers.addButton')}
                </button>
            </div>
          </div>
          <div ref={detailRef} data-provider-detail="" className="ai-providers-detail min-w-0">
            <ScrollArea className="ai-providers-detail-scroll">
              <div className="min-w-0 p-4">
                {detail}
                <div hidden={effective !== 'agents'}><AgentProvidersCard refresh={tick} onReady={setReadyAgents} /></div>
                {/* The plans the agents work with, also of an account that isn't signed in here. */}
                {effective === 'agents' && <div className="mt-4"><PlanUsageCard usage={usage} /></div>}
              </div>
            </ScrollArea>
          </div>
        </div>
      </div>
    </div>
  );
}
