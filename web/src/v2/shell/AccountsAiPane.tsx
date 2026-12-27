import { useCallback, useEffect, useState, type ReactNode } from 'react';
import { ChevronDown, ChevronRight, RefreshCw, Server } from 'lucide-react';
import { fetchInstalledModels, fetchProviders, fetchStorage } from '../../shared/api';
import type { CliName, CliProvider } from '../../shared/cli-providers-api';
import { fetchMachines, type MachinesView } from '../../shared/machines-api';
import type { Provider } from '../../shared/types';
import { Button } from '../components/ui/button';
import { listServiceTokens, type ServiceToken } from '../data/service-tokens-api';
import { useFeature } from '../data/features';
import type { ServerSwitches } from '../data/server-switches';
import { useSession } from '../data/session';
import { useT } from '../i18n';
import '../i18n/account';
import '../i18n/agents';
import '../i18n/common';
import '../i18n/engine';
import '../i18n/settings';
import '../i18n/shell';
import { formatClock } from '../i18n/format';
import { canStartSignIn } from '../lib/cli-provider-status';
import { engineMachines, machineName } from '../lib/engine-machines';
import { switchSection } from '../lib/feature-places';
import { isHermesAppToken } from '../lib/hermes-app-model';
import { cn } from '../lib/utils';
import { CliProviderCards, useCliProviders } from '../surfaces/CliProviders';
import { AgentProvidersCard } from './AgentProvidersCard';
import { ConnectorsSection } from './ConnectorsSection';
import { FeatureRows, FeatureRowsFailed } from './FeatureRows';
import { Later, lazyNamed } from './lazy';
import { MailCards, mailSummary, useMail } from './MailPane';
import { PlanUsageCard, usePlanUsage } from './PlanUsage';
import { ProvidersSection } from './ProvidersSection';
import { SettingCard, SettingRow } from './settings-ui';
import { StorageSection } from './StorageSection';
import { diaryStorageChanged } from '../data/diary-sharing';
import { useHermesApp } from './use-hermes-app';
import { isSignInRow } from '../../shared/slots-api';
import { useIsMobile } from '../lib/use-mobile';
import { go, useHashFragment } from './routes';

const AccountPane = lazyNamed(() => import('./SettingsPanes'), 'AccountPane');
const DiaryKept = lazyNamed(() => import('../surfaces/DiaryStorage'), 'DiaryKept');
const EnginePane = lazyNamed(() => import('./SettingsPanes'), 'EnginePane');
const EngineSurface = lazyNamed(() => import('../surfaces/Engine'), 'EngineSurface');
const ServiceTokensPane = lazyNamed(() => import('./ServiceTokensPane'), 'ServiceTokensPane');
const ProvidersModelsPane = lazyNamed(() => import('./ProvidersModelsPane'), 'ProvidersModelsPane');
const HermesAppCard = lazyNamed(() => import('./HermesAppCard'), 'HermesAppCard');

const PRIMARY_SIGNIN_CLIS: readonly {
  cli: CliName;
  key: 'ai.accounts.short.claude' | 'ai.accounts.short.agy' | 'ai.accounts.short.codex';
}[] = [
  { cli: 'claude', key: 'ai.accounts.short.claude' },
  { cli: 'agy', key: 'ai.accounts.short.agy' },
  { cli: 'codex', key: 'ai.accounts.short.codex' },
];

/** User-added, connected API providers for the summary line: not the built-in default or managed rows, not a subscription sign-in, not switched off. */
export const countUserApiProviders = (rows: readonly Provider[]): number =>
  rows.filter((p) => !isSignInRow(p) && !p.isDefault && !p.managed && p.enabled !== false).length;

function CollapsibleSection({
  id,
  title,
  summary,
  open,
  onToggle,
  action,
  children,
}: {
  id: string;
  title: string;
  summary: string;
  open: boolean;
  onToggle: () => void;
  /** A button on the section's own row, beside the toggle. */
  action?: ReactNode;
  children: ReactNode;
}) {
  return (
    <section
      data-settings-section={id}
      data-collapsible-section={id}
      className="overflow-hidden rounded-xl bg-surface"
    >
      <div className="flex items-center">
        <button
          type="button"
          data-section-toggle={id}
          aria-expanded={open}
          aria-controls={`settings-section-body-${id}`}
          onClick={onToggle}
          className="flex min-h-touch min-w-0 flex-1 items-center gap-3 px-4 py-3.5 text-left outline-none transition-colors duration-instant hover:bg-hover focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring"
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
        {action && <div className="shrink-0 pr-3">{action}</div>}
      </div>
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

/** Null while nothing is known: say "running" only when machine health reports up or idle. */
function engineUp(view: MachinesView | null): boolean | null {
  const states = engineMachines(view).map((m) => view?.health?.machines[m.id]);
  return !view || states.length === 0 ? null : states.some((s) => s === 'up' || s === 'idle');
}

export function LocalEngineCard({ view, failed, hideManage = false }: { view: MachinesView | null; failed: boolean; /** The Providers page has its own Add provider row. */ hideManage?: boolean }) {
  const t = useT();
  const isAdmin = useSession().user.role === 'admin';
  const engines = engineMachines(view);
  const localUp = engineUp(view);
  return (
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
      {failed && <p role="status" className="text-xs text-warning">{t('settings.env.loadFailed')}</p>}
      {!hideManage && (
        <Button size="sm" variant="outline" className="self-start" onClick={() => go('ai')}>
          {t('settings.prov.manage')}
        </Button>
      )}
    </div>
  );
}

/** Claude, Gemini and ChatGPT sign-ins: always open, one primary action per card. */
function SignInsSection({ checkedAt, onRecheck }: { checkedAt: number; onRecheck: () => Promise<unknown> }) {
  const t = useT();
  const cli = useCliProviders(true);
  const usage = usePlanUsage(checkedAt);
  const [triggerSignIn, setTriggerSignIn] = useState<CliName | null>(null);
  const [quickNote, setQuickNote] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  const recheck = async () => {
    setBusy(true);
    setQuickNote(null);
    await Promise.all([cli.reload(), onRecheck()]);
    setBusy(false);
  };

  const settled = !cli.loading;
  const anySignedIn = cli.providers.some((p) => p.state === 'signed_in');
  const showFirstRun = settled && cli.visible && !cli.error && !anySignedIn;

  const handleQuickSignIn = (name: CliName, label: string) => {
    const match: CliProvider | undefined = cli.providers.find((p) => p.cli === name);
    if (match && match.installed && (match.loginId || canStartSignIn(match))) {
      setQuickNote(null);
      setTriggerSignIn(name);
      return;
    }
    if (match?.state === 'checking') {
      setQuickNote(t('settings.accountsAi.quickChecking', { provider: label }));
    } else if (!match || !match.installed || match.state === 'not_installed') {
      setQuickNote(t('settings.accountsAi.quickNotInstalled', { provider: label }));
    } else {
      setQuickNote(t('settings.accountsAi.quickUnavailable', { provider: label }));
    }
    const card = document.querySelector(`[data-cli-card="${name}"]`);
    if (card && typeof card.scrollIntoView === 'function') card.scrollIntoView({ block: 'nearest' });
  };

  const seconds = Math.max(0, Math.round((Date.now() - checkedAt) / 1000));
  const when = seconds < 10 ? t('settings.prov.checkedNow') : t('settings.prov.checkedAt', { time: formatClock(checkedAt, t.locale) });

  return (
    <section data-settings-section="providers" className="flex flex-col gap-3.5">
      <div className="flex flex-wrap items-start justify-between gap-2">
        <div className="flex flex-col gap-0.5">
          <h2 className="text-base font-medium text-fg">{t('settings.accountsAi.signInsTitle')}</h2>
          <p className="text-sm text-fg-muted">{t('settings.prov.hint')}</p>
        </div>
        <div className="flex items-center gap-2 text-xs text-fg-subtle">
          <span data-checked="">{when}</span>
          <Button size="sm" variant="ghost" disabled={busy} onClick={() => void recheck()} aria-label={t('settings.prov.recheck')}>
            <RefreshCw strokeWidth={1.75} className={cn(busy && 'motion-safe:animate-spin')} /> {t('settings.prov.recheck')}
          </Button>
        </div>
      </div>

      {!settled && (
        <p role="status" data-accounts-signin-loading="" className="rounded-xl bg-surface px-4 py-3 text-sm text-fg-muted">
          {t('common.loading')}
        </p>
      )}

      {showFirstRun && (
        <div
          data-accounts-empty-banner=""
          className="flex flex-col gap-2 rounded-xl bg-surface px-4 py-2.5"
        >
          <div className="flex flex-wrap items-center justify-between gap-2">
            <p className="text-sm text-fg-muted">{t('settings.accountsAi.firstRun')}</p>
            <div className="flex flex-wrap items-center gap-1">
              {PRIMARY_SIGNIN_CLIS.map(({ cli: name, key }) => {
                const label = t(key);
                return (
                  <Button
                    key={name}
                    type="button"
                    size="sm"
                    variant="ghost"
                    data-quick-signin={name}
                    aria-label={t('settings.accountsAi.firstRunBtn', { provider: label })}
                    className="max-md:min-h-touch"
                    onClick={() => handleQuickSignIn(name, label)}
                  >
                    {label}
                  </Button>
                );
              })}
            </div>
          </div>
          {quickNote && (
            <p role="status" data-quick-signin-note="" className="text-xs text-fg-muted">
              {quickNote}
            </p>
          )}
        </div>
      )}

      {settled && cli.error && (
        <p role="status" className="text-sm text-warning">{t('settings.prov.loadFailed')}</p>
      )}

      {settled && cli.visible && (!cli.error || cli.providers.length > 0) ? (
        <CliProviderCards
          providers={cli.providers}
          gives={cli.gives}
          onProvider={cli.update}
          reload={cli.reload}
          onGone={() => cli.hide()}
          triggerSignIn={triggerSignIn}
          onTriggerHandled={() => setTriggerSignIn(null)}
        />
      ) : settled && !cli.visible ? (
        <p data-accounts-signin-disabled="" className="rounded-xl bg-surface px-4 py-3 text-sm text-fg-muted">
          {t('settings.accountsAi.noSignIns')}
        </p>
      ) : null}
      {settled && <PlanUsageCard usage={usage} />}
    </section>
  );
}

/** The sidebar's Providers page (S4b): one two-pane Providers & Models page. A phone keeps the Accounts & AI page below. */
export function ProvidersPagePane({ targetSection = null, targetNonce = 0 }: { targetSection?: string | null; targetNonce?: number }) {
  return <Later><ProvidersModelsPane targetSection={targetSection} targetNonce={targetNonce} /></Later>;
}

/** The sidebar's Engine page. */
export function EnginePagePane() {
  // The dialog's Models page. A phone layout reaches it only by narrowing an open dialog, and keeps what it opened with, so nothing typed is lost.
  const isMobile = useIsMobile();
  const [phone] = useState(isMobile);
  return phone ? <EnginePhonePane /> : <EngineModelsPane />;
}

/** Everything the full Engine page holds, with the person's own chat defaults on top. */
function EngineModelsPane() {
  const section = useHashFragment();
  return <Later><EngineSurface embedded={{ section, lead: <Later><EnginePane /></Later> }} /></Later>;
}

function EnginePhonePane() {
  const isAdmin = useSession().user.role === 'admin';
  const [view, setView] = useState<MachinesView | null>(null);
  const [failed, setFailed] = useState(false);
  useEffect(() => {
    if (!isAdmin) return;
    fetchMachines({ health: true })
      .then((v) => { setView(v); setFailed(false); })
      .catch(() => setFailed(true));
  }, [isAdmin]);
  return (
    <>
      <LocalEngineCard view={view} failed={failed} />
      <Later><EnginePane /></Later>
    </>
  );
}

/** The sidebar's Integrations page. */
export function IntegrationsPagePane() {
  return (
    <>
      <StorageSection onChanged={diaryStorageChanged} />
      <Later><DiaryKept /></Later>
      <ConnectorsSection />
    </>
  );
}

/** "Hermes phone app". The section's own row makes the token, so connecting is one button. */
function HermesAppSection({
  tokens,
  failed,
  onChanged,
  open,
  onToggle,
  onOpen,
}: {
  tokens: ServiceToken[] | null;
  failed: boolean;
  onChanged: () => void;
  open: boolean;
  onToggle: () => void;
  onOpen: () => void;
}) {
  const t = useT();
  const app = useHermesApp(tokens, onChanged);
  const count = tokens?.filter(isHermesAppToken).length ?? 0;
  return (
    <CollapsibleSection
      id="hermes-app"
      title={t('account.hermesApp.title')}
      summary={count ? t('account.hermesApp.summaryCount', { count: String(count) }) : t('account.hermesApp.summaryNone')}
      open={open}
      onToggle={onToggle}
      action={
        <Button
          size="sm"
          variant={app.created ? 'outline' : 'default'}
          data-hermes-app-create=""
          className="max-md:min-h-touch"
          disabled={!app.ready}
          onClick={() => {
            onOpen();
            void app.create();
          }}
        >
          {app.busy ? t('account.serviceTokens.creating') : t('account.hermesApp.create')}
        </Button>
      }
    >
      <Later><HermesAppCard tokens={tokens} failed={failed} app={app} /></Later>
    </CollapsibleSection>
  );
}

/** The sidebar's Devices page ends with the same section a phone has under Accounts & AI. */
export function HermesAppPagePane() {
  const isAdmin = useSession().user.role === 'admin';
  const on = useFeature('workspaceHermes').on;
  return isAdmin && on ? <HermesAppOnPage /> : null;
}

function HermesAppOnPage() {
  const [tokens, setTokens] = useState<ServiceToken[] | null>(null);
  const [failed, setFailed] = useState(false);
  const [open, setOpen] = useState(true);
  const load = useCallback(() => {
    void listServiceTokens()
      .then((list) => { setTokens(Array.isArray(list) ? list : []); setFailed(false); })
      .catch(() => setFailed(true));
  }, []);
  useEffect(() => { load(); }, [load]);
  return (
    <HermesAppSection
      tokens={tokens}
      failed={failed}
      onChanged={load}
      open={open}
      onToggle={() => setOpen((was) => !was)}
      onOpen={() => setOpen(true)}
    />
  );
}

/** "Mail" on a phone. Not there when the server has no mail for this person after all. */
function MailSection({ open, onToggle }: { open: boolean; onToggle: () => void }) {
  const t = useT();
  const mail = useMail(true);
  if (mail.read?.kind === 'hidden') return null;
  return (
    <CollapsibleSection id="mail" title={t('settingsPage.mail')} summary={mailSummary(t, mail.read)} open={open} onToggle={onToggle}>
      <MailCards mail={mail} plain />
    </CollapsibleSection>
  );
}

/** A phone's "Accounts & AI" page:
 *  - Always-expanded Claude / Gemini / ChatGPT sign-in cards at the top with distinct marks, one primary action per state, and a compact
 *    first-run bar (shown only once flags + providers have settled and no account is signed in).
 *  - Collapsible sub-sections with live one-line status summaries below: Local engine & models, API providers, Connectors & storage,
 *    Agent providers, Service tokens (admin-only), and Your Noevia account (last). */
export function AccountsAiPane({
  targetSection,
  targetNonce = 0,
  switches,
}: {
  targetSection?: string | null;
  targetNonce?: number;
  /** The server's switches, read once by Settings; those of the engine and of the providers sit inside their own section here. */
  switches?: ServerSwitches;
}) {
  const t = useT();
  const { user } = useSession();
  const isAdmin = user.role === 'admin';
  // The engine's switches are inside its section, which has to be open to go to them.
  const toOpen = targetSection === switchSection('Engine') ? 'engine' : targetSection;
  // Counted by the card once it has been opened: a closed section asks the server nothing.
  const [readyHarnesses, setReadyHarnesses] = useState<number | null>(null);

  const [checkedAt, setCheckedAt] = useState<number>(() => Date.now());

  // Lightweight live summaries for collapsible sub-sections.
  const [machinesView, setMachinesView] = useState<MachinesView | null>(null);
  const [machinesFailed, setMachinesFailed] = useState(false);
  const [modelCount, setModelCount] = useState<number | null>(null);
  const [apiProviderCount, setApiProviderCount] = useState<number | null>(null);
  const [storageConnected, setStorageConnected] = useState<boolean | null>(null);
  const [tokenCount, setTokenCount] = useState<number | null>(null);
  const [tokens, setTokens] = useState<ServiceToken[] | null>(null);
  const [tokensFailed, setTokensFailed] = useState(false);
  const hermesOn = useFeature('workspaceHermes').on;
  const mailOn = useFeature('mail').on;

  // Collapsible sub-sections open on click or explicit navigation / deep-link (never left open by search typing).
  const [openSections, setOpenSections] = useState<Record<string, boolean>>(() =>
    toOpen ? { [toOpen]: true } : {},
  );

  useEffect(() => {
    if (!toOpen) return;
    setOpenSections((prev) => (prev[toOpen] ? prev : { ...prev, [toOpen]: true }));
  }, [toOpen, targetNonce]);

  const toggleSection = (id: string) => {
    setOpenSections((prev) => ({ ...prev, [id]: !prev[id] }));
  };

  const loadSummaries = useCallback(async () => {
    const tasks: Promise<unknown>[] = [
      fetchInstalledModels()
        .then((list) => setModelCount(Array.isArray(list) ? list.length : 0))
        .catch(() => setModelCount(null)),
      fetchProviders()
        .then((res) => setApiProviderCount(Array.isArray(res?.providers) ? countUserApiProviders(res.providers) : 0))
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
          .then((list) => {
            setTokenCount(Array.isArray(list) ? list.length : 0);
            setTokens(Array.isArray(list) ? list : []);
            setTokensFailed(false);
          })
          .catch(() => { setTokenCount(null); setTokensFailed(true); }),
      );
    }
    await Promise.all(tasks);
  }, [isAdmin]);

  useEffect(() => { void loadSummaries(); }, [loadSummaries]);

  const refreshSummaries = () => void loadSummaries();
  // The Hermes section and the full key list show the same keys; a change in the first has the second read them again.
  const [keysChanged, setKeysChanged] = useState(0);

  const recheck = async () => {
    await loadSummaries();
    setCheckedAt(Date.now());
  };

  // Local engine summary: say "running" ONLY when machine health reports up/idle, and never say "running · 0 models".
  const localUp = engineUp(machinesView);

  const modelsText = modelCount !== null && modelCount > 0 ? t.plural('settings.accountsAi.models', modelCount) : null;
  const localSummary =
    localUp === true && modelsText
      ? t('settings.accountsAi.localRunning', { models: modelsText })
      : localUp === true
        ? t('settings.accountsAi.localRunningOnly')
        : localUp === false
          ? t('settings.accountsAi.localNotRunning')
          : t('settings.accountsAi.localUnknown');

  const apiSummary =
    apiProviderCount === null || apiProviderCount === 0
      ? t('settings.accountsAi.apiNone')
      : t.plural('settings.accountsAi.apiConnected', apiProviderCount);

  const connectorsSummary = storageConnected
    ? t('settings.accountsAi.connectorsConnected')
    : t('settings.accountsAi.connectorsDefault');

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
      <SignInsSection checkedAt={checkedAt} onRecheck={recheck} />
      {switches && <FeatureRows place="Providers" from={switches} />}

      {/* Collapsible sub-sections with live one-line status summaries */}
      <div className="flex flex-col gap-2.5">
        {mailOn && <MailSection open={Boolean(openSections.mail)} onToggle={() => toggleSection('mail')} />}

        <CollapsibleSection
          id="engine"
          title={t('settings.accountsAi.localEngineTitle')}
          summary={localSummary}
          open={Boolean(openSections.engine)}
          onToggle={() => toggleSection('engine')}
        >
          <LocalEngineCard view={machinesView} failed={machinesFailed} />
          <Later><EnginePane /></Later>
          {switches && <><FeatureRows place="Engine" from={switches} /><FeatureRowsFailed from={switches} /></>}
        </CollapsibleSection>

        <CollapsibleSection
          id="api-providers"
          title={t('settings.accountsAi.apiProvidersTitle')}
          summary={apiSummary}
          open={Boolean(openSections['api-providers'])}
          onToggle={() => toggleSection('api-providers')}
        >
          <ProvidersSection onChanged={refreshSummaries} />
        </CollapsibleSection>

        <CollapsibleSection
          id="integrations"
          title={t('settings.accountsAi.connectorsTitle')}
          summary={connectorsSummary}
          open={Boolean(openSections.integrations)}
          onToggle={() => toggleSection('integrations')}
        >
          <StorageSection onChanged={() => { refreshSummaries(); diaryStorageChanged(); }} />
          <Later><DiaryKept /></Later>
          <ConnectorsSection />
        </CollapsibleSection>

        <CollapsibleSection
          id="agent-providers"
          title={t('settings.accountsAi.agentProvidersTitle')}
          summary={agentProvidersSummary}
          open={Boolean(openSections['agent-providers'])}
          onToggle={() => toggleSection('agent-providers')}
        >
          <AgentProvidersCard refresh={checkedAt} onReady={setReadyHarnesses} />
        </CollapsibleSection>

        {isAdmin && hermesOn && (
          <HermesAppSection
            tokens={tokens}
            failed={tokensFailed}
            onChanged={() => { refreshSummaries(); setKeysChanged((n) => n + 1); }}
            open={Boolean(openSections['hermes-app'])}
            onToggle={() => toggleSection('hermes-app')}
            onOpen={() => setOpenSections((prev) => ({ ...prev, 'hermes-app': true }))}
          />
        )}

        {isAdmin && (
          <CollapsibleSection
            id="service-tokens"
            title={t('settings.accountsAi.serviceTokensTitle')}
            summary={tokensSummary}
            open={Boolean(openSections['service-tokens'])}
            onToggle={() => toggleSection('service-tokens')}
          >
            <Later><ServiceTokensPane onChanged={refreshSummaries} refresh={keysChanged} /></Later>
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
