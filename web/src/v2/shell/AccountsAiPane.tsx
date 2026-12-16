import { useCallback, useEffect, useState, type ReactNode } from 'react';
import { ChevronDown, ChevronRight, RefreshCw, Server } from 'lucide-react';
import { fetchInstalledModels, fetchProviders, fetchStorage } from '../../shared/api';
import type { CliName } from '../../shared/cli-providers-api';
import { fetchMachines, type MachinesView } from '../../shared/machines-api';
import { Button } from '../components/ui/button';
import { listServiceTokens } from '../data/service-tokens-api';
import { useSession } from '../data/session';
import { useT } from '../i18n';
import '../i18n/account';
import '../i18n/agents';
import '../i18n/common';
import '../i18n/engine';
import '../i18n/settings';
import { formatClock } from '../i18n/format';
import { cn } from '../lib/utils';
import { useHarnesses } from '../surfaces/AgentHarnesses';
import { CliProviderCards, useCliProviders } from '../surfaces/CliProviders';
import { AgentProvidersCard, harnessStatus } from './AgentProvidersCard';
import { ConnectorsSection } from './ConnectorsSection';
import { Later, lazyNamed } from './lazy';
import { engineMachines, machineName } from './ProvidersPane';
import { ProvidersSection } from './ProvidersSection';
import { SettingCard, SettingRow } from './settings-ui';
import { StorageSection } from './StorageSection';

const AccountPane = lazyNamed(() => import('./SettingsPanes'), 'AccountPane');
const EnginePane = lazyNamed(() => import('./SettingsPanes'), 'EnginePane');
const ServiceTokensPane = lazyNamed(() => import('./ServiceTokensPane'), 'ServiceTokensPane');

const PRIMARY_SIGNIN_CLIS: readonly {
  cli: CliName;
  key: 'ai.accounts.short.claude' | 'ai.accounts.short.agy' | 'ai.accounts.short.codex';
}[] = [
  { cli: 'claude', key: 'ai.accounts.short.claude' },
  { cli: 'agy', key: 'ai.accounts.short.agy' },
  { cli: 'codex', key: 'ai.accounts.short.codex' },
];

function CollapsibleSection({
  id,
  title,
  summary,
  open,
  onToggle,
  children,
}: {
  id: string;
  title: string;
  summary: string;
  open: boolean;
  onToggle: () => void;
  children: ReactNode;
}) {
  return (
    <section
      data-settings-section={id}
      data-collapsible-section={id}
      className="overflow-hidden rounded-xl bg-surface"
    >
      <button
        type="button"
        data-section-toggle={id}
        aria-expanded={open}
        aria-controls={`settings-section-body-${id}`}
        onClick={onToggle}
        className="flex min-h-touch w-full items-center gap-3 px-4 py-3.5 text-left outline-none transition-colors duration-instant hover:bg-hover focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring"
      >
        <span className="min-w-0 flex-1">
          <span className="block truncate text-sm font-medium text-fg">{title}</span>
          <span data-section-summary={id} className="mt-0.5 block truncate text-xs text-fg-muted">{summary}</span>
        </span>
        {open ? (
          <ChevronDown aria-hidden strokeWidth={1.75} className="size-4 shrink-0 text-fg-subtle" />
        ) : (
          <ChevronRight aria-hidden strokeWidth={1.75} className="size-4 shrink-0 text-fg-subtle" />
        )}
      </button>
      {open && (
        <div
          id={`settings-section-body-${id}`}
          data-section-body={id}
          className="flex flex-col gap-5 border-t border-border bg-field/40 px-4 py-4"
        >
          {children}
        </div>
      )}
    </section>
  );
}

/** Consolidated "Accounts & AI" settings landing page:
 *  - Always-expanded Claude / Gemini / ChatGPT sign-in cards at the top (logo, status, direct Sign in button) + first-run banner when none are signed in.
 *  - Collapsible sub-sections with live one-line status summaries below: Local engine & models, API providers, Connectors & storage,
 *    Agent providers, Service tokens (admin-only), and Your Noevia account (last). */
export function AccountsAiPane({ targetSection }: { targetSection?: string | null }) {
  const t = useT();
  const { user } = useSession();
  const isAdmin = user.role === 'admin';
  const cli = useCliProviders(true);
  const [harnessesState] = useHarnesses();

  const [triggerSignIn, setTriggerSignIn] = useState<CliName | null>(null);
  const [checkedAt, setCheckedAt] = useState<number>(() => Date.now());
  const [busy, setBusy] = useState(false);

  // Lightweight live summaries for collapsible sub-sections.
  const [machinesView, setMachinesView] = useState<MachinesView | null>(null);
  const [machinesFailed, setMachinesFailed] = useState(false);
  const [modelCount, setModelCount] = useState<number | null>(null);
  const [apiProviderCount, setApiProviderCount] = useState<number | null>(null);
  const [storageConnected, setStorageConnected] = useState<boolean | null>(null);
  const [tokenCount, setTokenCount] = useState<number | null>(null);

  // Collapsible sub-sections open on click or automatically on a deep link / search jump.
  const [openSections, setOpenSections] = useState<Record<string, boolean>>(() =>
    targetSection ? { [targetSection]: true } : {},
  );

  useEffect(() => {
    if (!targetSection) return;
    setOpenSections((prev) => (prev[targetSection] ? prev : { ...prev, [targetSection]: true }));
  }, [targetSection]);

  const toggleSection = (id: string) => {
    setOpenSections((prev) => ({ ...prev, [id]: !prev[id] }));
  };

  const loadSummaries = useCallback(async () => {
    const tasks: Promise<unknown>[] = [
      fetchInstalledModels()
        .then((list) => setModelCount(Array.isArray(list) ? list.length : 0))
        .catch(() => setModelCount(null)),
      fetchProviders()
        .then((res) => setApiProviderCount(Array.isArray(res?.providers) ? res.providers.length : 0))
        .catch(() => setApiProviderCount(null)),
      fetchStorage()
        .then((s) => setStorageConnected(Boolean(s && s.kind !== 'local' && s.baseUrl)))
        .catch(() => setStorageConnected(null)),
    ];
    if (isAdmin) {
      tasks.push(
        fetchMachines({ health: true })
          .then((v) => { setMachinesView(v); setMachinesFailed(false); })
          .catch(() => setMachinesFailed(true)),
        listServiceTokens()
          .then((list) => setTokenCount(Array.isArray(list) ? list.length : 0))
          .catch(() => setTokenCount(null)),
      );
    }
    await Promise.all(tasks);
  }, [isAdmin]);

  useEffect(() => { void loadSummaries(); }, [loadSummaries]);

  const recheck = async () => {
    setBusy(true);
    await Promise.all([cli.reload(), loadSummaries()]);
    setCheckedAt(Date.now());
    setBusy(false);
  };

  const anySignedIn = cli.providers.some((p) => p.state === 'signed_in');
  const showFirstRun = cli.visible && !cli.error && !anySignedIn;

  const seconds = Math.max(0, Math.round((Date.now() - checkedAt) / 1000));
  const when = seconds < 10 ? t('settings.prov.checkedNow') : t('settings.prov.checkedAt', { time: formatClock(checkedAt, t.locale) });

  // Build one-line live summaries for each collapsible header.
  const engines = engineMachines(machinesView);
  const engineStates = engines.map((m) => machinesView?.health?.machines[m.id]);
  const localUp = !machinesView || engineStates.length === 0 ? null : engineStates.some((s) => s === 'up' || s === 'idle');

  const modelsText = modelCount !== null ? t.plural('settings.accountsAi.models', modelCount) : null;
  const localSummary =
    localUp === true && modelsText
      ? t('settings.accountsAi.localRunning', { models: modelsText })
      : localUp === true
        ? t('settings.prov.localUp')
        : localUp === false
          ? t('settings.accountsAi.localDown')
          : modelsText
            ? t('settings.accountsAi.localRunning', { models: modelsText })
            : t('settings.accountsAi.localDefault');

  const apiSummary =
    apiProviderCount === null || apiProviderCount === 0
      ? t('settings.accountsAi.apiNone')
      : t.plural('settings.accountsAi.apiConnected', apiProviderCount);

  const connectorsSummary = storageConnected
    ? t('settings.accountsAi.connectorsConnected')
    : t('settings.accountsAi.connectorsDefault');

  const readyHarnesses = harnessesState.kind === 'ready'
    ? harnessesState.harnesses.filter((h) => harnessStatus(h).tone === 'ready').length
    : null;
  const agentProvidersSummary =
    readyHarnesses === null
      ? t('settings.accountsAi.agentsDefault')
      : readyHarnesses === 0
        ? t('settings.accountsAi.agentsNone')
        : t.plural('settings.accountsAi.agentsReady', readyHarnesses);

  const tokensSummary =
    tokenCount === null || tokenCount === 0
      ? t('settings.accountsAi.tokensNone')
      : t.plural('settings.accountsAi.tokensActive', tokenCount);

  const accountSummary = t('settings.accountsAi.accountSummary', { username: user.username });

  return (
    <div data-accounts-ai-pane="" className="flex flex-col gap-6">
      {/* Top: AI Subscription Sign-ins — ALWAYS expanded, prominent cards with direct Sign in buttons */}
      <section data-settings-section="providers" className="flex flex-col gap-4">
        <div className="flex flex-wrap items-start justify-between gap-2">
          <div className="flex flex-col gap-0.5">
            <h2 className="text-base font-medium text-fg">{t('settings.accountsAi.signInsTitle')}</h2>
            <p className="text-sm text-fg-muted">{t('settings.prov.hint')}</p>
          </div>
          <div className="flex items-center gap-2 text-xs text-fg-subtle">
            <span data-checked="">{when}</span>
            <Button size="sm" variant="ghost" disabled={busy} onClick={() => void recheck()} aria-label={t('settings.prov.recheck')}>
              <RefreshCw strokeWidth={1.75} className={cn(busy && 'animate-spin')} /> {t('settings.prov.recheck')}
            </Button>
          </div>
        </div>

        {showFirstRun && (
          <div
            data-accounts-empty-banner=""
            className="flex flex-col gap-3 rounded-xl bg-surface p-4"
          >
            <p className="text-sm font-medium text-fg">{t('settings.accountsAi.firstRun')}</p>
            <div className="flex flex-wrap gap-2">
              {PRIMARY_SIGNIN_CLIS.map(({ cli: name, key }) => {
                const label = t(key);
                const available = cli.providers.find((p) => p.cli === name);
                return (
                  <Button
                    key={name}
                    type="button"
                    size="sm"
                    variant="secondary"
                    data-quick-signin={name}
                    className="max-md:min-h-touch"
                    onClick={() => {
                      if (available) {
                        setTriggerSignIn(name);
                      } else {
                        const card = document.querySelector(`[data-cli-card="${name}"]`);
                        if (card && typeof card.scrollIntoView === 'function') card.scrollIntoView({ block: 'nearest' });
                      }
                    }}
                  >
                    {t('settings.accountsAi.firstRunBtn', { provider: label })}
                  </Button>
                );
              })}
            </div>
          </div>
        )}

        {cli.error && (
          <p role="status" className="text-sm text-warning">{t('settings.prov.loadFailed')}</p>
        )}

        {cli.visible && cli.providers.length > 0 ? (
          <CliProviderCards
            providers={cli.providers}
            onProvider={cli.update}
            reload={cli.reload}
            onGone={() => cli.hide()}
            triggerSignIn={triggerSignIn}
            onTriggerHandled={() => setTriggerSignIn(null)}
          />
        ) : !cli.visible ? (
          <p data-accounts-signin-disabled="" className="rounded-xl bg-surface px-4 py-3 text-sm text-fg-muted">
            {t('settings.accountsAi.noSignIns')}
          </p>
        ) : null}
      </section>

      {/* Collapsible sub-sections with live one-line status summaries */}
      <div className="flex flex-col gap-2.5">
        <CollapsibleSection
          id="engine"
          title={t('settings.accountsAi.localEngineTitle')}
          summary={localSummary}
          open={Boolean(openSections.engine)}
          onToggle={() => toggleSection('engine')}
        >
          <div className="flex flex-col gap-3">
            <SettingCard>
              <SettingRow label={t('settings.prov.status')}>
                <span className="inline-flex items-center gap-2 text-sm text-fg-muted">
                  <Server aria-hidden strokeWidth={1.75} className="size-4 text-fg-subtle" />
                  {localUp === null ? t('settings.prov.localVia') : localUp ? t('settings.prov.localUp') : t('settings.prov.localDown')}
                </span>
              </SettingRow>
              <SettingRow label={t('settings.prov.environment')} hint={t('settings.prov.environmentHint')}>
                <span className="text-right text-sm text-fg-muted">
                  {isAdmin ? (engines.length ? engines.map(machineName).join(', ') : t('settings.env.thisServer')) : t('settings.env.thisServer')}
                </span>
              </SettingRow>
            </SettingCard>
            {!isAdmin && <p data-provider-readonly="" className="text-xs text-fg-subtle">{t('settings.prov.adminNote')}</p>}
            {machinesFailed && <p role="status" className="text-xs text-warning">{t('settings.env.loadFailed')}</p>}
            <Button size="sm" variant="outline" className="self-start" onClick={() => { window.location.hash = '#/ai'; }}>
              {t('settings.prov.manage')}
            </Button>
          </div>
          <Later><EnginePane /></Later>
        </CollapsibleSection>

        <CollapsibleSection
          id="api-providers"
          title={t('settings.accountsAi.apiProvidersTitle')}
          summary={apiSummary}
          open={Boolean(openSections['api-providers'])}
          onToggle={() => toggleSection('api-providers')}
        >
          <ProvidersSection />
        </CollapsibleSection>

        <CollapsibleSection
          id="integrations"
          title={t('settings.accountsAi.connectorsTitle')}
          summary={connectorsSummary}
          open={Boolean(openSections.integrations)}
          onToggle={() => toggleSection('integrations')}
        >
          <StorageSection />
          <ConnectorsSection />
        </CollapsibleSection>

        <CollapsibleSection
          id="agent-providers"
          title={t('settings.accountsAi.agentProvidersTitle')}
          summary={agentProvidersSummary}
          open={Boolean(openSections['agent-providers'])}
          onToggle={() => toggleSection('agent-providers')}
        >
          <AgentProvidersCard refresh={checkedAt} />
        </CollapsibleSection>

        {isAdmin && (
          <CollapsibleSection
            id="service-tokens"
            title={t('settings.accountsAi.serviceTokensTitle')}
            summary={tokensSummary}
            open={Boolean(openSections['service-tokens'])}
            onToggle={() => toggleSection('service-tokens')}
          >
            <Later><ServiceTokensPane /></Later>
          </CollapsibleSection>
        )}

        <CollapsibleSection
          id="account"
          title={t('settings.accountsAi.accountTitle')}
          summary={accountSummary}
          open={Boolean(openSections.account)}
          onToggle={() => toggleSection('account')}
        >
          <Later><AccountPane /></Later>
        </CollapsibleSection>
      </div>
    </div>
  );
}
