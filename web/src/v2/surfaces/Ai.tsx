import { useCallback, useContext, useEffect, useMemo, useState } from 'react';
import {
  Bot,
  Cloud,
  Cpu,
  Globe,
  KeyRound,
  Plug,
  Plus,
  Radar,
  RefreshCw,
  Server,
  Sparkles,
  type LucideIcon,
} from 'lucide-react';
import { fetchMachines, type MachinesView } from '../../shared/machines-api';
import {
  discoverProviders,
  fetchProviderDrivers,
  fetchProviderStatus,
  fetchProviders,
  isForbiddenOrNotFoundError,
  isNotFoundError,
  setProviderEnabled,
  type DiscoveredProvider,
  type ProviderDriver,
  type ProviderStatusEntry,
} from '../../shared/providers-api';
import type { Provider } from '../../shared/types';
import { Button } from '../components/ui/button';
import { ScrollArea } from '../components/ui/scroll-area';
import { useFeature } from '../data/features';
import { SessionContext } from '../data/session';
import { useT } from '../i18n';
import '../i18n/common';
import '../i18n/engine';
import { plainError } from '../lib/errors';
import { machineDisplayName, mergeDuplicateMachines } from '../lib/machines-view';
import {
  buildDiscoveredBaseUrl,
  formatCheckedRelative,
  formatDiscoveredAddress,
  formatProviderVersion,
  getProviderStatusSummary,
  resolveDriverMeta,
  resolveProviderMachineName,
  resolveScopeHosts,
} from '../lib/provider-status';
import { cn } from '../lib/utils';
import { Column, SurfaceLayout } from '../shell/SurfaceLayout';
import { useLibraryAvailable } from '../data/ai-availability';
import { go, useSubroute } from '../shell/routes';
import { AddProviderDialog, type AddProviderPrefill } from './AddProviderDialog';
import { AiModels } from './AiModels';
import { useCliProviders } from './CliProviders';
import { cliStatusLine } from '../lib/cli-provider-status';
import { openSettingsPage } from '../shell/settings-nav';
import type { CliName } from '../../shared/cli-providers-api';
import type { V2Key } from '../i18n';
import { accentDotClass, ProviderDetail } from './ProviderDetail';
import { SlotEditor, useSlotsAvailable } from './SlotEditor';

const DRIVER_ICONS: Record<string, LucideIcon> = {
  cpu: Cpu,
  cloud: Cloud,
  bot: Bot,
  sparkles: Sparkles,
  server: Server,
  key: KeyRound,
  globe: Globe,
  plug: Plug,
  chatgpt: Sparkles,
  gemini: Sparkles,
  anthropic: Cloud,
  openai: Cloud,
  openrouter: Cloud,
};

// L31: on a phone the four tabs fit a 390 px screen (px-2.5) instead of clipping the last one at the edge.
const TAB = 'inline-flex h-8 shrink-0 items-center justify-center whitespace-nowrap rounded-full px-3 text-sm outline-none focus-visible:ring-2 focus-visible:ring-ring max-md:px-2.5 max-md:text-xs';
const TAB_ON = 'bg-selected font-medium text-fg';
const TAB_OFF = 'text-fg-muted transition-colors duration-fast hover:text-fg';

function DriverIcon({ icon, className }: { icon: string; className?: string }) {
  const Icon = DRIVER_ICONS[icon.toLowerCase()] ?? Plug;
  return <Icon className={className} strokeWidth={1.75} aria-hidden />;
}

function StatusDotIndicator({ dot }: { dot: 'warning' | 'error' | null }) {
  if (!dot) return null;
  return (
    <span
      aria-hidden
      data-status-dot={dot}
      className={cn(
        'size-2 shrink-0 rounded-full',
        dot === 'error' ? 'bg-danger' : 'bg-warning',
      )}
    />
  );
}

export function AiSurface({ embedded = false, sub: heldSub }: { embedded?: boolean; sub?: string } = {}) {
  const t = useT();
  const session = useContext(SessionContext);
  const isAdmin = session ? session.user.role === 'admin' : false;
  const aiPane = useFeature('aiPane');
  const aiProviders = useFeature('aiProviders');
  const liveOn = useFeature('engineView').on;
  const catalogOn = useFeature('modelCatalog').on;
  const libraryAvailable = useLibraryAvailable();

  const [providers, setProviders] = useState<Provider[] | null>(null);
  const [drivers, setDrivers] = useState<ProviderDriver[]>([]);
  const [statusById, setStatusById] = useState<Record<string, ProviderStatusEntry>>({});
  const [machines, setMachines] = useState<MachinesView | null>(null);
  const [selectedId, setSelectedId] = useState<string | null>(null);
  const [loadingStatus, setLoadingStatus] = useState(true);
  const [refreshing, setRefreshing] = useState(false);
  const [hiddenBy404, setHiddenBy404] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [statusError, setStatusError] = useState<string | null>(null);
  const [now, setNow] = useState(() => Date.now());
  const [togglingId, setTogglingId] = useState<string | null>(null);
  const [toggleError, setToggleError] = useState<string | null>(null);
  const [wizardOpen, setWizardOpen] = useState(false);
  const [wizardPrefill, setWizardPrefill] = useState<AddProviderPrefill | null>(null);
  const [discovering, setDiscovering] = useState(false);
  const [discoverHidden, setDiscoverHidden] = useState(false);
  const [discovered, setDiscovered] = useState<DiscoveredProvider[] | null>(null);
  const [discoverError, setDiscoverError] = useState<string | null>(null);
  const [deviceId, setDeviceId] = useState<string | null>(null);

  // Members get the same pane read-only (T3 "Limited permissions"); only an administrator adds, edits or discovers.
  const enabled = aiPane.on && aiProviders.on;
  // "Who answers what" opens the slot editor here when the server has the slots routes; otherwise the tab keeps its old link.
  const slotsOn = useSlotsAvailable(enabled);
  const urlSub = useSubroute();
  // Inside the Settings dialog the tab is named by the address fragment, which the page around this one has read.
  const sub = heldSub ?? urlSub;
  // While the first read is out, #/ai/who shows neither tab's content, so a direct link does not flash the providers list.
  const showWho = slotsOn !== false && sub === 'who';
  // S5: the Models tab lives here (#/ai/models), no longer a link out to the Engine page.
  const showModels = !showWho && sub === 'models';
  const cli = useCliProviders(enabled);

  useEffect(() => {
    if (!enabled) return;
    let live = true;
    setLoadingStatus(true);
    setHiddenBy404(false);
    setStatusError(null);

    fetchProviders()
      .then((res) => {
        if (!live) return;
        const rows = res.providers ?? [];
        setProviders(rows);
        setSelectedId((cur) => (cur && rows.some((r) => r.id === cur) ? cur : (rows[0]?.id ?? null)));
        setError(null);
      })
      .catch((err: unknown) => {
        if (live) setError(plainError(err, t('ai.providers.loadFailed')));
      });

    fetchProviderDrivers()
      .then((res) => {
        if (live) setDrivers(res.drivers ?? []);
      })
      .catch((err: unknown) => {
        if (live && isNotFoundError(err)) setHiddenBy404(true);
      });

    fetchProviderStatus()
      .then((res) => {
        if (!live) return;
        const map: Record<string, ProviderStatusEntry> = {};
        for (const entry of res.providers ?? []) map[entry.id] = entry;
        setStatusById(map);
        setStatusError(null);
        setNow(Date.now());
        setLoadingStatus(false);
      })
      .catch((err: unknown) => {
        if (!live) return;
        if (isNotFoundError(err)) {
          setHiddenBy404(true);
        } else {
          setStatusError(plainError(err, t('ai.providers.statusLoadFailed')));
        }
        setLoadingStatus(false);
      });

    return () => {
      live = false;
    };
  }, [enabled]); // eslint-disable-line react-hooks/exhaustive-deps

  // #4035: /api/models/machines is administrator-only; never trigger 403s for members.
  useEffect(() => {
    if (!enabled || !isAdmin) {
      setMachines(null);
      return;
    }
    let live = true;
    fetchMachines()
      .then((v) => {
        if (live) setMachines(v);
      })
      .catch(() => undefined);
    return () => {
      live = false;
    };
  }, [enabled, isAdmin]);

  useEffect(() => {
    if (!enabled) return;
    const id = setInterval(() => {
      setNow(Date.now());
    }, 30_000);
    return () => clearInterval(id);
  }, [enabled]);

  const refreshStatus = useCallback(async () => {
    if (!enabled || refreshing) return;
    setRefreshing(true);
    try {
      const res = await fetchProviderStatus({ refresh: true });
      const map: Record<string, ProviderStatusEntry> = {};
      for (const entry of res.providers ?? []) map[entry.id] = entry;
      setStatusById(map);
      setStatusError(null);
      setNow(Date.now());
    } catch (err: unknown) {
      if (isNotFoundError(err)) {
        setHiddenBy404(true);
      } else {
        setStatusError(plainError(err, t('ai.providers.statusLoadFailed')));
      }
    } finally {
      setRefreshing(false);
    }
  }, [enabled, refreshing, t]);

  const latestCheckedAt = useMemo(() => {
    const entries = Object.values(statusById);
    if (entries.length === 0) return null;
    return entries.reduce((max, e) => (e.checkedAt > max ? e.checkedAt : max), entries[0]!.checkedAt);
  }, [statusById]);

  const reloadProvidersAndStatus = useCallback(async (selectId?: string) => {
    const [provRes, statRes] = await Promise.all([
      fetchProviders(),
      fetchProviderStatus({ refresh: true }).catch(() => null),
    ]);
    const nextRows = provRes.providers ?? [];
    setProviders(nextRows);
    if (selectId) {
      setSelectedId(selectId);
      setDeviceId(null);
    } else {
      setSelectedId((cur) => (cur && nextRows.some((r) => r.id === cur) ? cur : (nextRows[0]?.id ?? null)));
    }
    if (statRes) {
      const map: Record<string, ProviderStatusEntry> = {};
      for (const entry of statRes.providers ?? []) map[entry.id] = entry;
      setStatusById(map);
      setStatusError(null);
      setNow(Date.now());
    }
  }, []);

  const handleToggleEnabled = useCallback(async (provider: Provider, nextEnabled: boolean) => {
    if (!isAdmin || togglingId) return;
    setTogglingId(provider.id);
    setToggleError(null);
    try {
      await setProviderEnabled(provider.id, nextEnabled);
      await reloadProvidersAndStatus(provider.id);
    } catch (err: unknown) {
      setToggleError(plainError(err, t('ai.providers.toggleFailed')));
    } finally {
      setTogglingId(null);
    }
  }, [isAdmin, togglingId, reloadProvidersAndStatus, t]);

  const handleDiscover = useCallback(async () => {
    if (!isAdmin || discovering) return;
    setDiscovering(true);
    setDiscoverError(null);
    try {
      const results = await discoverProviders();
      setDiscovered(Array.isArray(results) ? results : []);
    } catch (err: unknown) {
      if (isForbiddenOrNotFoundError(err)) {
        setDiscoverHidden(true);
        setDiscovered(null);
      } else {
        setDiscoverError(plainError(err, t('ai.providers.discover.failed')));
      }
    } finally {
      setDiscovering(false);
    }
  }, [isAdmin, discovering, t]);

  const openAddWizard = useCallback((prefill: AddProviderPrefill | null = null) => {
    setWizardPrefill(prefill);
    setWizardOpen(true);
  }, []);

  // The providers routes are missing (or switched off) on this server, but the model folder can still be read: the page is then the Library alone, with a quiet note that
  // providers are not set up here. The Library, On <machine> and Available tabs of the Models view work without them.
  if (!enabled || hiddenBy404) {
    if (!libraryAvailable) return null;
    const libraryOnly = (
      <>
        <header className="flex flex-col gap-2">
          {!embedded && <h1 className="font-display text-display">{t('ai.tab.models')}</h1>}
          <p data-providers-off className="max-w-prose text-sm text-fg-muted">{t('ai.libraryOnly.note')}</p>
        </header>
        <AiModels admin={isAdmin} catalogOn={catalogOn} machine={null} />
      </>
    );
    if (embedded) return <div data-ai-embedded="" className="flex min-w-0 flex-col gap-6">{libraryOnly}</div>;
    return (
      <SurfaceLayout title={t('ai.tab.models')}>
        <Column width="page" className="flex flex-col gap-6 py-10">
          {libraryOnly}
        </Column>
      </SurfaceLayout>
    );
  }

  const { webHost, engineHost } = resolveScopeHosts(machines);
  const allRows = providers ?? [];
  const machineOf = (p: Provider) => resolveProviderMachineName(p, resolveDriverMeta(p, drivers).id, machines);
  // T3 device tabs: one tab per named machine when there is more than one; each provider sits under the machine it runs on
  // (a cloud provider under the web host), a provider with no known machine under the engine host.
  const devices = [...new Set([engineHost, webHost, ...allRows.map(machineOf)].filter((n): n is string => !!n))];
  const homeDevice = engineHost ?? webHost ?? devices[0] ?? null;
  // A tab the person picked wins; otherwise the tab follows the selected provider (a new one, or the first read's pick).
  const selectedRow = allRows.find((p) => p.id === selectedId);
  const device = devices.length > 1
    ? (deviceId && devices.includes(deviceId) ? deviceId : selectedRow ? (machineOf(selectedRow) ?? homeDevice) : homeDevice)
    : null;
  const rows = device ? allRows.filter((p) => (machineOf(p) ?? homeDevice) === device) : allRows;
  const selectedProvider = rows.find((p) => p.id === selectedId) ?? rows[0] ?? null;
  // Without the machines list (a member, or a read that failed) a provider only carries a machine id: show no name rather than an id.
  const scopeMachine = machines ? device ?? (selectedProvider ? machineOf(selectedProvider) : null) ?? homeDevice : null;
  const selectedStatus = selectedProvider ? statusById[selectedProvider.id] : undefined;
  const selectedDriver = selectedProvider ? resolveDriverMeta(selectedProvider, drivers) : null;
  const selectedSummary = selectedProvider
    ? getProviderStatusSummary(selectedProvider, selectedStatus, loadingStatus, Boolean(statusError))
    : null;
  const cliShortKey: Record<CliName, V2Key> = {
    claude: 'ai.accounts.short.claude',
    agy: 'ai.accounts.short.agy',
    codex: 'ai.accounts.short.codex',
    freebuff: 'ai.accounts.short.freebuff',
  };
  const subCliRows = cli.providers.filter((p) => p.cli !== 'freebuff');
  const cliSummaryText = cli.loading
    ? t('common.loading')
    : subCliRows.length > 0
      ? subCliRows
          .map((p) => {
            const line = cliStatusLine(p);
            const given = cli.gives.of(p);
            const statusWord = given?.verdict === 'none' ? t('ai.cli.gives.noneShort') : p.state === 'unknown' && p.checkedAt == null ? t('ai.cli.status.notChecked') : t(line.key, line.params);
            return t('ai.accounts.item', { provider: t(cliShortKey[p.cli]), status: statusWord });
          })
          .join(' · ')
      : t('ai.accounts.noneSignedIn');
  const selectedMachineName =
    machines && selectedProvider && selectedDriver
      ? resolveProviderMachineName(selectedProvider, selectedDriver.id, machines)
      : null;

  const body = (
    <>
        <header className="flex flex-col gap-2">
          {!embedded && <h1 className="font-display text-display">{t('ai.page.title')}</h1>}
          {scopeMachine ? (
            <p data-scope-sentence className="flex flex-wrap items-center gap-x-1.5 gap-y-1 text-sm text-fg-muted">
              <span>{t('ai.page.scopeFor')}</span>
              <span className="rounded-md bg-field px-1.5 py-0.5 text-fg">{t('ai.page.allProjects')}</span>
              <span>{t('ai.page.scopeOn')}</span>
              <span data-scope-machine className="rounded-md bg-field px-1.5 py-0.5 font-medium text-fg">{scopeMachine}</span>
            </p>
          ) : (
            <p className="max-w-prose text-sm text-fg-muted">{t('ai.page.scopeFallback')}</p>
          )}
        </header>

        <nav aria-label={t('ai.page.navAria')} className="flex flex-wrap items-center gap-4">
          <span data-ai-pill-tabs="" className="inline-flex w-fit max-w-full items-center gap-1 rounded-full bg-surface p-1 max-md:w-full max-md:flex-wrap max-md:gap-0.5 max-md:rounded-xl">
            <button
              type="button"
              data-ai-tab="providers"
              aria-current={showWho || showModels ? undefined : 'page'}
              onClick={() => go('ai')}
              className={cn(TAB, showWho || showModels ? TAB_OFF : TAB_ON)}
            >
              {t('ai.tab.providers')}
            </button>
            <button
              type="button"
              data-ai-tab="models"
              aria-current={showModels ? 'page' : undefined}
              onClick={() => go('ai', 'models')}
              className={cn(TAB, showModels ? TAB_ON : TAB_OFF)}
            >
              {embedded ? t('ai.tab.library') : t('ai.tab.models')}
            </button>
            <button
              type="button"
              data-ai-tab="who"
              aria-current={showWho ? 'page' : undefined}
              onClick={() => (slotsOn ? go('ai', 'who') : go('engine', 'roles'))}
              className={cn(TAB, showWho ? TAB_ON : TAB_OFF)}
            >
              {t('ai.tab.whoAnswers')}
            </button>
            {liveOn && (
              <button
                type="button"
                data-ai-tab="live"
                onClick={() => go('engine', 'live')}
                className={cn(TAB, TAB_OFF)}
              >
                {t('ai.tab.live')}
              </button>
            )}
          </span>
        </nav>

        {showWho ? slotsOn && <SlotEditor admin={isAdmin} /> : showModels ? <AiModels admin={isAdmin} catalogOn={catalogOn} machine={machines ? engineHost : null} /> : (
        <section aria-labelledby="ai-providers-heading" className="flex flex-col gap-3">
          <div className="flex flex-wrap items-center justify-between gap-2">
            <h2 id="ai-providers-heading" className="text-sm font-medium text-fg">
              {t('ai.providers.title')}
            </h2>
            <div className="flex flex-wrap items-center gap-2 text-xs text-fg-subtle">
              <span data-providers-checked>
                {refreshing
                  ? t('ai.providers.refreshing')
                  : latestCheckedAt !== null
                    ? formatCheckedRelative(latestCheckedAt, now, t)
                    : loadingStatus
                      ? t('ai.providers.status.checking')
                      : t('ai.providers.checkedUnavailable')}
              </span>
              <Button
                type="button"
                size="icon-sm"
                variant="ghost"
                disabled={refreshing}
                aria-busy={refreshing}
                aria-label={t('ai.providers.refresh')}
                onClick={() => void refreshStatus()}
              >
                <RefreshCw className={cn('size-3.5', refreshing && 'motion-safe:animate-spin')} />
              </Button>
              {isAdmin && !discoverHidden && (
                <Button
                  type="button"
                  size="sm"
                  variant="secondary"
                  disabled={discovering}
                  aria-busy={discovering}
                  data-discover-btn
                  onClick={() => void handleDiscover()}
                >
                  <Radar className={cn('size-3.5', discovering && 'motion-safe:animate-spin')} />
                  <span>{t(discovering ? 'ai.providers.discover.busy' : 'ai.providers.discover.button')}</span>
                </Button>
              )}
              {isAdmin && (
                <Button
                  type="button"
                  size="sm"
                  data-add-provider-btn
                  onClick={() => openAddWizard(null)}
                >
                  <Plus className="size-3.5" />
                  <span>{t('ai.providers.addButton')}</span>
                </Button>
              )}
            </div>
          </div>

          {discoverError && (
            <p role="alert" data-discover-error className="text-sm text-danger">
              {discoverError}
            </p>
          )}

          {discovered !== null && !discoverHidden && (
            <div data-discover-results className="flex flex-col gap-2 rounded-lg bg-surface p-3">
              <h3 className="text-xs font-medium text-fg-subtle">{t('ai.providers.discover.title')}</h3>
              {discovered.length === 0 ? (
                <p data-discover-empty className="text-sm text-fg-muted">
                  {t('ai.providers.discover.empty')}
                </p>
              ) : (
                <ul className="divide-y divide-border rounded-md bg-field">
                  {discovered.map((item, idx) => {
                    const merged = machines ? mergeDuplicateMachines(machines) : null;
                    const machineObj = merged?.machines.find((m) => m.id === (merged.idMap[item.machineId] ?? item.machineId));
                    const machineLabel = machineObj
                      ? machineDisplayName(machineObj, merged?.services ?? [], item.machineId)
                      : item.machineId;
                    const driverLabel = drivers.find((d) => d.id === item.driverGuess)?.label ?? item.driverGuess;
                    const cleanAddr = formatDiscoveredAddress(item.address, item.port);
                    const countText = item.models.length === 1
                      ? t('ai.providers.discover.modelCountOne')
                      : t('ai.providers.discover.modelCount', { count: item.models.length });
                    return (
                      <li
                        key={`${item.machineId}-${item.port}-${idx}`}
                        data-discover-item={idx}
                        className="flex flex-wrap items-center justify-between gap-3 px-3 py-2.5 text-sm"
                      >
                        <div className="flex min-w-0 flex-col gap-0.5">
                          <div className="flex flex-wrap items-center gap-x-2 gap-y-0.5">
                            <span className="font-medium text-fg">{machineLabel}</span>
                            <span className="text-xs text-fg-subtle">{driverLabel}</span>
                            <span className="text-xs tabular-nums text-fg-muted">{countText}</span>
                          </div>
                          <code className="text-xs text-fg-muted">{cleanAddr}</code>
                        </div>
                        <Button
                          type="button"
                          size="sm"
                          variant="secondary"
                          data-discover-add={idx}
                          onClick={() =>
                            openAddWizard({
                              driverId: item.driverGuess,
                              baseUrl: buildDiscoveredBaseUrl(item.address, item.port),
                              machineId: item.machineId,
                              label: driverLabel,
                            })
                          }
                        >
                          {t('ai.providers.discover.add')}
                        </Button>
                      </li>
                    );
                  })}
                </ul>
              )}
            </div>
          )}

          {error && (
            <p role="alert" className="text-sm text-danger">
              {error}
            </p>
          )}

          {cli.visible && (
            <div
              data-ai-accounts-link=""
              className="flex flex-col gap-3 rounded-xl bg-surface p-4 sm:flex-row sm:items-center sm:justify-between"
            >
              <div className="flex min-w-0 flex-col gap-1">
                <span className="text-sm font-medium text-fg">{t('ai.accounts.title')}</span>
                {cli.error ? (
                  <p role="alert" data-cli-load-error="" className="text-xs text-danger">
                    {t('ai.cli.loadFailed')}
                  </p>
                ) : (
                  <p data-ai-accounts-summary="" className="text-xs text-fg-muted">
                    {cliSummaryText}
                  </p>
                )}
              </div>
              <Button
                type="button"
                size="sm"
                variant="secondary"
                data-ai-accounts-manage=""
                className="shrink-0 self-start sm:self-center max-md:min-h-touch"
                onClick={() => openSettingsPage('accounts-ai')}
              >
                {t('ai.accounts.manage')}
              </Button>
            </div>
          )}

          {statusError && (
            <div
              role="alert"
              data-status-error
              className="flex flex-wrap items-center justify-between gap-2 rounded-lg bg-surface px-3 py-2 text-sm text-danger"
            >
              <span>{statusError}</span>
              <Button
                type="button"
                size="sm"
                variant="secondary"
                disabled={refreshing}
                onClick={() => void refreshStatus()}
              >
                {t('ai.providers.retry')}
              </Button>
            </div>
          )}

          {device && (
            <div className="flex min-w-0 items-center gap-2">
              <span id="ai-devices-label" className="shrink-0 text-xs text-fg-subtle">{t('ai.page.devicesAria')}</span>
              <div role="group" aria-labelledby="ai-devices-label" className="flex w-fit max-w-full items-center gap-1 overflow-x-auto rounded-full bg-surface p-1">
                {devices.map((name) => (
                  <button key={name} type="button" data-device-tab={name} aria-pressed={device === name}
                    onClick={() => { setDeviceId(name); setSelectedId(null); setToggleError(null); }}
                    className={cn(TAB, device === name ? TAB_ON : TAB_OFF)}>
                    {name}
                  </button>
                ))}
              </div>
            </div>
          )}

          <div className="ai-providers-container">
            <div className="ai-providers-grid overflow-hidden rounded-lg bg-surface">
              <div className="ai-providers-list border-b border-border bg-field">
                <ScrollArea className="ai-providers-scroll">
                  <div className="divide-y divide-border">
                    {rows.map((provider) => {
                      const driver = resolveDriverMeta(provider, drivers);
                      const status = statusById[provider.id];
                      const summary = getProviderStatusSummary(provider, status, loadingStatus, Boolean(statusError));
                      const version = formatProviderVersion(status?.version);
                      const selected = selectedProvider?.id === provider.id;
                      return (
                        <button
                          key={provider.id}
                          type="button"
                          data-provider-row={provider.id}
                          aria-label={t('ai.providers.selectAria', { provider: provider.label })}
                          aria-pressed={selected}
                          onClick={() => {
                            setSelectedId(provider.id);
                            setToggleError(null);
                          }}
                          className={cn(
                            'flex w-full cursor-pointer items-start gap-3 px-3 py-3 text-left transition-colors duration-instant outline-none hover:bg-hover focus-visible:bg-hover',
                            selected && 'bg-selected',
                          )}
                        >
                          <DriverIcon icon={driver.icon} className="mt-0.5 size-4 shrink-0 text-fg-muted" />
                          <span className="min-w-0 flex-1">
                            <span className="flex min-w-0 flex-wrap items-baseline gap-x-2 gap-y-0.5">
                              {accentDotClass(provider.accentColor) && <span aria-hidden data-provider-accent-dot className={cn('size-2 shrink-0 self-center rounded-full', accentDotClass(provider.accentColor))} />}
                              <span className="truncate text-sm font-medium text-fg">{provider.label}</span>
                              <span className="truncate text-xs text-fg-subtle">{driver.label}</span>
                              {version && (
                                <code className="shrink-0 text-xs text-fg-subtle">{version}</code>
                              )}
                            </span>
                            <span className="mt-1 flex items-center gap-1.5 text-xs text-fg-muted">
                              <StatusDotIndicator dot={summary.dot} />
                              <span className="line-clamp-2">{t(summary.headlineKey)}</span>
                            </span>
                          </span>
                        </button>
                      );
                    })}
                  </div>
                </ScrollArea>
              </div>

              <div data-provider-detail className="ai-providers-detail min-w-0">
                {selectedProvider && selectedDriver && selectedSummary ? (
                  <ScrollArea className="ai-providers-detail-scroll">
                    {toggleError && (
                      <p role="alert" data-provider-toggle-error className="px-4 pt-4 text-sm text-danger sm:px-6">
                        {toggleError}
                      </p>
                    )}
                    <ProviderDetail
                      provider={selectedProvider}
                      status={selectedStatus}
                      summary={selectedSummary}
                      driver={selectedDriver}
                      machineName={selectedMachineName}
                      admin={isAdmin}
                      toggling={togglingId === selectedProvider.id}
                      onToggle={(checked) => void handleToggleEnabled(selectedProvider, checked)}
                      onSaved={() => reloadProvidersAndStatus(selectedProvider.id)}
                      onDeleted={() => reloadProvidersAndStatus()}
                      icon={<DriverIcon icon={selectedDriver.icon} className="size-5 shrink-0 text-fg-muted" />}
                    />
                  </ScrollArea>
                ) : (
                  <div className="p-6 text-sm text-fg-muted">{t('ai.providers.empty')}</div>
                )}
              </div>
            </div>
          </div>
        </section>
        )}
    </>
  );

  const wizard = (
    <AddProviderDialog
      open={wizardOpen}
      onOpenChange={setWizardOpen}
      drivers={drivers}
      machines={machines}
      prefill={wizardPrefill}
      onCreated={async (created) => {
        await reloadProvidersAndStatus(created?.id);
      }}
      renderDriverIcon={(icon, className) => <DriverIcon icon={icon} className={className} />}
    />
  );

  // #3990: when embedded inside Models & connections, do not render a nested SurfaceLayout / second top bar.
  if (embedded) {
    return (
      <div data-ai-embedded="" className="flex min-w-0 flex-col gap-6">
        {body}
        {wizard}
      </div>
    );
  }

  return (
    <SurfaceLayout title={t('ai.page.title')}>
      <Column width="page" className="flex flex-col gap-6 py-10">
        {body}
      </Column>
      {wizard}
    </SurfaceLayout>
  );
}
