import { Fragment, useContext, useEffect, useMemo, useRef, useState, type KeyboardEvent, type ReactElement } from 'react';
import {AlertCircle, ArrowRight, Bot, Check, ChevronDown, ChevronsUpDown, Cloud, Cpu, Eye, Globe, KeyRound, Layers, Plug, Plus, Search, Server, Sparkles, Star, Terminal, X, type LucideIcon, Lock } from 'lucide-react';
import { cn } from '../lib/utils';
import { useIsMobile } from '../lib/use-mobile';
import { useKeyboardOpen } from '../lib/use-keyboard-open';
import { Popover, PopoverAnchor, PopoverContent, PopoverTrigger } from './ui/popover';
import { Tooltip, TooltipContent, TooltipProvider, TooltipTrigger } from './ui/tooltip';
import { Drawer, DrawerContent, DrawerDescription, DrawerTitle, DrawerTrigger } from './ui/drawer';
import { apiFetch, fetchAutoRoles, fetchInstalledModels, fetchProviders, fetchReasoningSettings, saveProjectConfig } from '../../shared/api';
import { fetchMachines } from '../../shared/machines-api';
import { fetchProviderStatus, isEndpointMissingError, type ProviderStatusEntry } from '../../shared/providers-api';
import { fetchCliProviders, type CliProvider } from '../../shared/cli-providers-api';
import { noneWords } from '../lib/sign-in-gives';
import { withoutOldChatGpt } from '../lib/old-chatgpt';
import { choiceMatchesCloudEntry, cloudChipName, cloudChoiceFor, cloudGroups, isCloudModel, type CloudGroup, type CloudModelEntry } from '../lib/cloud-models';
import { useFeature } from '../data/features';
import { useAiAvailable, useAiProbeSettled } from '../data/ai-availability';
import { invalidateReasoningSettings } from '../../shared/model-reads';
import { isChatModelRow } from '../../shared/model-kind';
import { displayNamer, modelDisplayName } from '../../shared/model-display-name';
import type { InstalledModel, Project, Provider } from '../../shared/types';
import { plainError } from '../lib/errors';
import { engineHostName } from '../lib/machines-view';
import { CODEX_CLI, PICK_WORDS, activeProviderId, cliName, cliProgram, contextChoiceOffered, isKnownCliRowId, programModelName, machineModels, modelSource, providerPatch, type ModelSource } from '../lib/model-pick';
import { AUTO_CHOICE, chipName, isExternalSource, modelChoice, roleChoice, sourceChoice, type ChatModelChoice } from '../lib/chat-model-choice';
import { groupModels, matchesQuery, tierModel } from '../lib/model-tiers';
import {
  buildRailProviders,
  clampEffort,
  collectUnavailableModels,
  effortAllowed,
  isLocalProviderRow,
  modelSupportsEffort,
  validEffortLevel,
  monogramFor,
  providerIconKey,
  readFavoriteModels,
  toggleFavoriteModel,
  unsignedSubscriptionIds,
  writeFavoriteModels,
  type RailFilter,
  type RailProviderEntry,
  type UnavailableModelItem,
} from '../lib/model-picker-state';
import { AccountModels, ContextChoice, HostedModel, MachineModelRows } from './ModelSources';
import { useParamsText } from './ModelTierRows';
import { NoeviaMark } from './NoeviaMark';
import { SessionContext } from '../data/session';
import { useWorkspace } from '../data/workspace';
import { go } from '../shell/routes';
import { openSettingsPage } from '../shell/settings-nav';
import '../i18n/chat';
import '../i18n/common';
import { useT, type V2Key } from '../i18n';
import { formatCount, formatSizeGB } from '../i18n/format';

// T3-faithful chat model picker: vertical left icon rail + clean single-line model list on both
// desktop (3-column popover with right Thinking level column) and mobile (2-column bottom sheet
// with docked Options card and thumb-zone bottom search pill).

const EFFORTS = [
  { id: 'default', label: 'chat.model.effort.auto', hint: 'chat.model.effort.autoHint' },
  { id: 'low', label: 'chat.model.effort.low', hint: 'chat.model.effort.lowHint' },
  { id: 'high', label: 'chat.model.effort.high', hint: 'chat.model.effort.highHint' },
] as const satisfies readonly { id: string; label: V2Key; hint: V2Key }[];
type Effort = (typeof EFFORTS)[number]['id'];

const MARK_ICONS: Record<string, LucideIcon> = {
  cpu: Cpu,
  cloud: Cloud,
  bot: Bot,
  sparkles: Sparkles,
  server: Server,
  key: KeyRound,
  globe: Globe,
  plug: Plug,
};

function ProviderMark({ icon, label, compact = false, className }: { icon: string; label?: string; compact?: boolean; className?: string }) {
  const key = icon.toLowerCase();
  if (key === 'local') return <NoeviaMark className={cn('size-4 shrink-0 text-fg-muted', className)} />;
  if (key === 'subscription') {
    const text = label ? monogramFor(label) : '';
    if (text && text !== '?') {
      return (
        <span aria-hidden className={cn('model-picker-monogram is-sub shrink-0', compact && 'is-compact', className)}>
          {text}
        </span>
      );
    }
    return <Terminal aria-hidden strokeWidth={1.75} className={cn('size-4 shrink-0 text-fg-muted', className)} />;
  }
  const Icon = MARK_ICONS[key] ?? Cloud;
  return <Icon aria-hidden strokeWidth={1.75} className={cn('size-4 shrink-0 text-fg-muted', className)} />;
}

/** The model choice of one chat (#223 + #4074): what it holds now, and how a pick is stored. A free chat with no choice reads as Auto;
 *  a project chat with none follows its project, so `onClear` gives the choice back to the project. */
export interface ChatModelProp { choice: ChatModelChoice | null; onChoose: (choice: ChatModelChoice) => void; onClear?: () => void }

export function useChatModels(): { models: InstalledModel[] | null; failed: boolean } {
  const [state, setState] = useState<{ models: InstalledModel[] | null; failed: boolean }>({ models: null, failed: false });
  useEffect(() => {
    let live = true;
    fetchInstalledModels()
      .then((rows) => { if (live) setState({ models: rows.filter((m) => !m.system && m.chatCapable !== false && isChatModelRow(m) && !m.failed && !m.missingFile), failed: false }); })
      .catch(() => { if (live) setState({ models: [], failed: true }); });
    return () => { live = false; };
  }, []);
  return state;
}

function useInstalledCatalog(): { models: InstalledModel[] | null; allInstalled: InstalledModel[] | null; failed: boolean } {
  const [state, setState] = useState<{ models: InstalledModel[] | null; allInstalled: InstalledModel[] | null; failed: boolean }>({
    models: null,
    allInstalled: null,
    failed: false,
  });
  useEffect(() => {
    let live = true;
    fetchInstalledModels()
      .then((rows) => {
        if (!live) return;
        const chatOnly = rows.filter((m) => !m.system && m.chatCapable !== false && isChatModelRow(m) && !m.failed && !m.missingFile);
        setState({ models: chatOnly, allInstalled: rows, failed: false });
      })
      .catch(() => { if (live) setState({ models: [], allInstalled: [], failed: true }); });
    return () => { live = false; };
  }, []);
  return state;
}

/** "Loaded · 35B · 3B active · 17.1 GB · 128K context", or "Installed" when nothing more is known: tooltip detail for a local model row. */
function modelFacts(m: InstalledModel, t: ReturnType<typeof useT>, params: string | null = null): string {
  return [m.loaded ? t('chat.model.loaded') : null, params, m.sizeGB ? formatSizeGB(m.sizeGB) : null, m.maxContext ? t('chat.model.context', { size: formatCount(Math.round(m.maxContext / 1024), t.locale, 0) }) : null].filter(Boolean).join(' · ') || t('chat.model.installed');
}

/** The role rows the picker offers, in this order, each only when the role holds a model that is installed. */
export const PICKER_ROLES = ['fast', 'smart', 'code', 'creative'] as const;
const ROLE_LABEL = { fast: 'chat.model.role.fast', smart: 'chat.model.role.smart', code: 'chat.model.role.code', creative: 'chat.model.role.creative' } as const satisfies Record<(typeof PICKER_ROLES)[number], V2Key>;
export function roleRows(roles: object | null | undefined, models: InstalledModel[] | null): { id: (typeof PICKER_ROLES)[number]; model: string }[] {
  if (!roles || !models) return [];
  const held = roles as Partial<Record<string, unknown>>;
  return PICKER_ROLES.flatMap((id) => { const model = held[id]; return typeof model === 'string' && model !== '' && models.some((m) => m.name === model) ? [{ id, model }] : []; });
}

interface ShortcutTarget {
  id: string;
  select: () => void;
}

function StarToggle({ id, name, starred, isMobile = false, inMenu = false, onToggle }: { id: string; name: string; starred: boolean; isMobile?: boolean; inMenu?: boolean; onToggle: (id: string) => void }) {
  const t = useT();
  const label = t(starred ? 'chat.model.starRemove' : 'chat.model.starAdd', { name });
  const classes = cn(
    'model-picker-star inline-flex shrink-0 items-center justify-center rounded-md text-fg-subtle transition-opacity duration-instant hover:text-fg focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring',
    isMobile
      ? cn('size-11 opacity-100', starred && 'text-fg')
      : cn(
        'h-6 overflow-hidden focus-visible:w-6 focus-visible:opacity-100',
        starred ? 'w-6 opacity-100 text-fg' : 'w-0 opacity-0 group-hover:w-6 group-hover:opacity-100 group-focus-within:w-6 group-focus-within:opacity-100',
      ),
  );
  // Inside role="listbox" (project-default / read-only scopes), keep the star non-interactive in the
  // accessibility tree so only valid role="option" elements live inside the listbox; S/F on the focused
  // option row and pointer clicks still toggle favourites.
  if (!inMenu) {
    return (
      <span
        aria-hidden="true"
        data-tap={isMobile ? undefined : 'own'}
        data-star-toggle={id}
        data-starred={starred ? 'true' : 'false'}
        title={label}
        onClick={(e) => { e.stopPropagation(); onToggle(id); }}
        className={cn(classes, 'cursor-pointer')}
      >
        <Star aria-hidden className={cn(isMobile ? 'size-4' : 'size-3.5', starred && 'fill-current')} />
      </span>
    );
  }
  return (
    <button
      type="button"
      role="menuitemcheckbox"
      aria-checked={starred}
      tabIndex={-1}
      data-tap={isMobile ? undefined : 'own'}
      data-star-toggle={id}
      data-starred={starred ? 'true' : 'false'}
      aria-label={label}
      title={label}
      onClick={(e) => { e.stopPropagation(); onToggle(id); }}
      onKeyDown={(e) => {
        if (e.key === 'ArrowLeft') {
          const row = e.currentTarget.closest('[data-model-row-group]')?.querySelector<HTMLElement>('[role="menuitemradio"], [data-model-row]');
          if (row) { e.preventDefault(); e.stopPropagation(); row.focus(); }
        }
      }}
      className={classes}
    >
      <Star aria-hidden className={cn(isMobile ? 'size-4' : 'size-3.5', starred && 'fill-current')} />
    </button>
  );
}

function UnavailableRows({ items }: { items: readonly UnavailableModelItem[] }) {
  const t = useT();
  if (!items.length) return null;
  return (
    <div data-model-unavailable-group className="model-picker-unavail-group mt-1 flex flex-col pt-1">
      <p className="px-2 pb-0.5 text-xs font-medium text-fg-subtle">{t('chat.model.unavailable')}</p>
      {items.map((item) => (
        <div
          key={item.id}
          role="note"
          data-model-unavailable={item.id}
          title={`${item.name} — ${item.reason}`}
          className="flex min-w-0 items-center gap-2 rounded-lg px-2 py-1 text-left opacity-70"
        >
          <ProviderMark icon={item.icon} label={cliName(item.providerId, item.providerLabel) ?? item.providerLabel} compact className="opacity-70" />
          <span className="min-w-0 flex-1">
            <span className="block truncate text-sm text-fg-muted">{item.name}</span>
            {/* An account's reason is a sentence with what helps: it is read in full, not cut. */}
            <span className={cn('flex gap-1 text-xs text-fg-subtle', item.id.startsWith('signin-none:') ? 'items-start' : 'items-center truncate')}>
              <AlertCircle aria-hidden className={cn('size-3 shrink-0', item.id.startsWith('signin-none:') && 'mt-0.5')} />
              <span className={item.id.startsWith('signin-none:') ? undefined : 'truncate'}>{item.reason}</span>
            </span>
          </span>
        </div>
      ))}
    </div>
  );
}

/** The full name for a screen reader. It always holds the word on the button, so saying that word presses it. */
export const addName = (short: string, full: string): string => (full.toLowerCase().includes(short.toLowerCase()) ? full : `${short}: ${full}`);

/** Whether `m` is what the project answers with on this account: a name it saved, else the account's standard model. */
function isProjectAccountModel(project: Project, g: CloudGroup, m: CloudModelEntry): boolean {
  if (project.provider !== g.providerId) return false;
  return m.wireModel === (project.routing === 'manual' && project.model ? project.model : g.providerId);
}

function PickerList({ project, chatModel, isMobile, onDone }: { project: Project | null; chatModel?: ChatModelProp; isMobile: boolean; onDone: () => void }) {
  const t = useT();
  const keyboardOpen = useKeyboardOpen();
  const session = useContext(SessionContext);
  const userId = session?.user.id ?? null;
  const isAdmin = session?.user.role === 'admin';
  const perChat = !project && !!chatModel;
  const canToggleScope = !!project && !!chatModel;
  const readOnlyFree = !project && !chatModel;
  const [scope, setScope] = useState<'chat' | 'project'>(chatModel ? 'chat' : 'project');
  // Expanded by default when editable so changing Thinking level on phone takes <=2 taps from the composer (#4202).
  const [mobileEffortExpanded, setMobileEffortExpanded] = useState(true);
  const effectiveScope: 'chat' | 'project' = canToggleScope ? scope : chatModel ? 'chat' : 'project';
  const useMenuRoles = effectiveScope === 'chat' && !!chatModel;

  const searchRef = useRef<HTMLInputElement>(null);
  const { models, allInstalled, failed: modelsFailed } = useInstalledCatalog();
  const { refresh } = useWorkspace();
  const [effort, setEffort] = useState<{ value: Effort; maxEffort: Effort; mode: string; admin: boolean } | null>(null);
  const [effortFailed, setEffortFailed] = useState(false);
  const [error, setError] = useState('');
  const [query, setQuery] = useState('');
  const [railFilter, setRailFilter] = useState<RailFilter>('all');
  const [favorites, setFavorites] = useState<string[]>(() => readFavoriteModels(userId));
  const paramsOf = useParamsText();
  const [listedProviders, setProviders] = useState<Provider[]>([]);
  const [providerStatus, setProviderStatus] = useState<ProviderStatusEntry[]>([]);
  const [cliProviders, setCliProviders] = useState<CliProvider[]>([]);
  /** null until the accounts' lists have been asked for and answered. */
  const [accounts, setAccounts] = useState<'read' | 'failed' | null>(null);
  const [accountsTry, setAccountsTry] = useState(0);
  const [roles, setRoles] = useState<Awaited<ReturnType<typeof fetchAutoRoles>> | null>(null);
  const [engineHost, setEngineHost] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const aiPane = useAiAvailable();
  const aiSettled = useAiProbeSettled();
  const signInsOn = useFeature('cliSignIn').on;

  useEffect(() => {
    setFavorites(readFavoriteModels(userId));
  }, [userId]);

  // Autofocus search on desktop only so mobile does not pop the software keyboard over the sheet.
  useEffect(() => {
    if (!isMobile) searchRef.current?.focus();
  }, [isMobile]);

  useEffect(() => {
    let live = true;
    const needProviders = !!project || aiPane;
    const needStatus = aiPane && !readOnlyFree;
    const needCli = aiPane;
    // A request that failed is said as that, never shown as an empty list. A route this server does not have is not a failure.
    let failed = false;
    const missed = <T,>(empty: T) => (e: unknown): T => { if (!isEndpointMissingError(e)) failed = true; return empty; };
    if (needProviders || needStatus || needCli) {
      Promise.all([
        needProviders ? fetchProviders().catch(missed({ providers: [] as Provider[] })) : Promise.resolve({ providers: [] as Provider[] }),
        needStatus ? fetchProviderStatus().catch(missed({ providers: [] as ProviderStatusEntry[] })) : Promise.resolve({ providers: [] as ProviderStatusEntry[] }),
        needCli ? fetchCliProviders().catch(missed([] as CliProvider[])) : Promise.resolve([] as CliProvider[]),
      ]).then(([p, st, cli]) => {
        if (!live) return;
        setProviders(p.providers ?? []);
        setProviderStatus(st.providers ?? []);
        setCliProviders(cli);
        setAccounts(failed ? 'failed' : needProviders ? 'read' : null);
      }).catch(() => undefined);
    }
    if (!readOnlyFree) {
      fetchAutoRoles().then((r) => { if (live) setRoles(r); }).catch(() => undefined);
      if (project && isAdmin) fetchMachines().then((r) => { if (live) setEngineHost(engineHostName(r)); }).catch(() => undefined);
    }
    return () => { live = false; };
  }, [readOnlyFree, project, aiPane, isAdmin, accountsTry]);

  useEffect(() => {
    let live = true;
    setEffortFailed(false);
    fetchReasoningSettings(project?.id ?? null)
      .then((s) => {
        if (!live) return;
        const raw = (project ? (project.reasoningEffort ?? 'default') : s.default) as Effort;
        const maxEffort = validEffortLevel(s.maxEffort ?? 'high');
        setEffort({
          value: EFFORTS.some((e) => e.id === raw) ? raw : 'default',
          maxEffort,
          mode: s.mode || 'real',
          admin: !!s.admin,
        });
      })
      .catch(() => { if (live) setEffortFailed(true); });
    return () => { live = false; };
  }, [project]);

  const save = async (patch: Parameters<typeof saveProjectConfig>[1], close: boolean) => {
    if (!project || busy) return;
    setError(''); setBusy(true);
    try {
      await saveProjectConfig(project.id, patch);
      await refresh();
      if (close) onDone();
    } catch (e) { setError(plainError(e, PICK_WORDS.failed)); } finally { setBusy(false); }
  };

  const activeChoice = chatModel?.choice ?? null;
  // One ChatGPT: the old connection stands on its card in Settings, and here only while this project or chat still uses it.
  const providers = useMemo(
    () => withoutOldChatGpt(listedProviders, { provider: project?.provider, source: activeChoice?.routing === 'manual' ? activeChoice.source : null, model: activeChoice?.routing === 'manual' ? activeChoice.model : null }),
    [listedProviders, project, activeChoice],
  );
  const providerId = activeProviderId(project, providers);
  const localProviderId = providers.find((p) => p.isDefault)?.id || providers.find((p) => isLocalProviderRow(p))?.id || 'default';
  const projectSource = modelSource(providers.find((p) => p.id === providerId));
  const projectAuto = !project || project.routing !== 'manual';
  const answering = [roles?.roles?.fast, roles?.roles?.smart, roles?.roles?.code];
  const offerContext = !!project && !!models && contextChoiceOffered({ source: projectSource, auto: projectAuto, project, roles: answering, installed: models });
  const otherMachines = machineModels(roles?.machineModels);


  const memberMaxEffort: Effort = effort && !effort.admin ? effort.maxEffort : 'high';
  const memberPlainPerChat = !project && Boolean(chatModel) && Boolean(effort && !effort.admin);

  const pickEffort = async (value: Effort) => {
    setError('');
    if (effort && !effort.admin && !effortAllowed(value, memberMaxEffort)) return;
    try {
      if (chatModel && ((project && effectiveScope === 'chat') || memberPlainPerChat)) {
        let next: ChatModelChoice;
        if (activeChoice) {
          next = { ...activeChoice, effort: value };
        } else if (project && projectSource === 'local' && project.routing === 'manual' && project.model) {
          next = { routing: 'manual', model: project.model, effort: value };
        } else if (project) {
          const projProv = providers.find((x) => x.id === providerId);
          const projSrc = projProv?.chatSource || providerStatus.find((s) => s.id === providerId)?.chatSource;
          if (projSrc && project.routing === 'manual' && project.model) {
            next = sourceChoice(projSrc, project.model, value);
          } else {
            next = { routing: 'auto', effort: value };
          }
        } else {
          next = { routing: 'auto', effort: value };
        }
        chatModel.onChoose(next);
        return;
      }
      if (project) {
        if (busy) return;
        setBusy(true);
        try {
          await saveProjectConfig(project.id, { reasoningEffort: value === 'default' ? null : value });
          await refresh();
        } finally {
          setBusy(false);
        }
        invalidateReasoningSettings();
        setEffort((cur) => (cur ? { ...cur, value } : { value, maxEffort: 'high', mode: 'real', admin: true }));
        return;
      }
      const r = await apiFetch('/api/reasoning-settings', {
        method: 'PUT',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ default: value }),
      });
      if (!r.ok) throw new Error(t('chat.model.effortAdminOnly'));
      invalidateReasoningSettings();
      setEffort((cur) => (cur ? { ...cur, value } : cur));
    } catch (e) { setError(e instanceof Error ? e.message : t('chat.model.effortFailed')); }
  };

  const handleToggleFavorite = (id: string) => {
    setFavorites((cur) => {
      const next = toggleFavoriteModel(cur, id);
      writeFavoriteModels(next, userId);
      return next;
    });
  };

  const labelFor = useMemo(() => displayNamer((models ?? []).map((m) => m.name)), [models]);

  const includeCloud = effectiveScope === 'project' ? !!project : (aiPane && !readOnlyFree);
  const projectDefaultScope = effectiveScope === 'project';
  const cloud = useMemo(
    () => (includeCloud ? cloudGroups(providers, providerStatus, { projectDefault: projectDefaultScope, accounts: cliProviders }) : []),
    [includeCloud, providers, providerStatus, projectDefaultScope, cliProviders],
  );

  const railProviders = useMemo<RailProviderEntry[]>(
    () => buildRailProviders({
      localModels: models,
      machineModels: project && projectDefaultScope ? otherMachines : [],
      providers,
      providerStatus,
      cliProviders,
      cloud,
      includeCloud,
      includeHosted: projectDefaultScope,
      engineHost,
      localLabel: t('chat.model.railLocal'),
      oldLabel: (name) => t('chat.model.oldConnection', { name }),
    }),
    [models, project, projectDefaultScope, otherMachines, providers, providerStatus, cliProviders, cloud, includeCloud, engineHost, t],
  );

  const unavailable = useMemo<UnavailableModelItem[]>(
    () => collectUnavailableModels({
      allInstalled,
      providers,
      providerStatus,
      cliProviders,
      includeCloud,
      projectDefault: projectDefaultScope,
      localLabel: engineHost?.trim() || t('chat.model.railLocal'),
      labels: {
        failed: t('chat.model.unavailableFailed'),
        missing: t('chat.model.unavailableMissing'),
        notServable: t('chat.model.unavailableNotServable'),
        providerUnavailable: t('chat.model.unavailableProvider'),
        projectOnly: t('chat.model.projectChatsOnly'),
        // Only from lists that were read: after a failed request nobody knows what an account gives.
        signInNone: accounts !== 'read' ? undefined : (p) => noneWords(t, p.uses?.chat?.ok === false ? p.uses.chat.reason : null),
      },
    }),
    [accounts, allInstalled, providers, providerStatus, cliProviders, includeCloud, projectDefaultScope, engineHost, t],
  );

  const canEffort = project ? !busy : Boolean(effort?.admin || memberPlainPerChat);
  // Little height left (keyboard up, or a phone on its side): the two options share one 44 px line, and the levels open only when asked for.
  const compactOptions = isMobile && (keyboardOpen || (typeof window !== 'undefined' && window.innerHeight <= 520));
  const [compactEffortExpanded, setCompactEffortExpanded] = useState(false);
  const mobileEffortOpen = canEffort && (compactOptions ? compactEffortExpanded : mobileEffortExpanded);
  const effortOptionDisabled = (id: Effort) => !canEffort || Boolean(effort && !effort.admin && !effortAllowed(id, memberMaxEffort));
  const showCapNote = Boolean(effort && !effort.admin && canEffort && memberMaxEffort !== 'high');
  const capLabel = t((EFFORTS.find((e) => e.id === memberMaxEffort) ?? EFFORTS[0]).label);

  const activeSelectedId = useMemo(() => {
    if (effectiveScope === 'chat') {
      if (activeChoice) return activeChoice.routing === 'manual' ? activeChoice.model : null;
      if (perChat) return null;
    }
    return project && project.routing === 'manual' && project.model ? project.model : null;
  }, [effectiveScope, perChat, activeChoice, project]);

  const activeChatSource = useMemo(() => {
    if (effectiveScope === 'chat' && activeChoice?.routing === 'manual' && activeChoice.source) return activeChoice.source;
    return null;
  }, [effectiveScope, activeChoice]);

  const activeModelSource: ModelSource = useMemo(() => {
    if (effectiveScope === 'chat') {
      if (activeChoice) {
        if (activeChoice.routing === 'manual') {
          if (activeChoice.source?.startsWith('cli:')) {
            const rowId = activeChoice.source.slice('cli:'.length);
            return modelSource(providers.find((x) => x.id === rowId) ?? { id: rowId, label: rowId, chatSource: activeChoice.source });
          }
          if (activeChoice.source?.startsWith('provider:')) {
            const rowId = activeChoice.source.slice('provider:'.length);
            return modelSource(providers.find((x) => x.id === rowId));
          }
          if (isCloudModel(activeChoice.model)) {
            const rest = activeChoice.model.slice('provider:'.length);
            const slash = rest.indexOf('/');
            const rowId = slash > 0 ? rest.slice(0, slash) : rest;
            return modelSource(providers.find((x) => x.id === rowId));
          }
        }
        return 'local';
      }
      if (perChat) return 'local';
    }
    return projectSource;
  }, [effectiveScope, perChat, activeChoice, providers, projectSource]);

  // The saved choice names an account this server does not list any more (removed, signed out): the choice stays as it is until another is made.
  const goneName = useMemo(() => {
    if (accounts !== 'read') return '';
    const choice = effectiveScope === 'chat' && activeChoice?.routing === 'manual' ? activeChoice : null;
    const rowId = choice
      ? choice.source?.replace(/^(cli|provider):/, '') ?? (isCloudModel(choice.model) ? choice.model.slice('provider:'.length).split('/')[0] : '')
      : effectiveScope === 'project' && project?.provider && project.provider !== 'lemonade' ? project.provider : '';
    if (!rowId || rowId === 'local') return '';
    if (listedProviders.some((p) => p.id === rowId)) {
      // The account is there, but its program does not list this name: the server refuses it.
      const model = choice ? choice.model : project?.routing === 'manual' ? project.model : null;
      const group = isKnownCliRowId(rowId) && (!choice || choice.source?.startsWith('cli:')) ? cloud.find((g) => g.providerId === rowId) : undefined;
      return model && group && !group.models.some((m) => m.wireModel === model) ? programModelName(model) : '';
    }
    return choice ? cloudChipName(choice.model, choice.source) : cliName(rowId) ?? project?.model ?? rowId;
  }, [accounts, effectiveScope, activeChoice, project, listedProviders, cloud]);

  // Why no account is offered in a chat, when it is the server that leaves them out as a whole.
  const accountsWhy = includeCloud || !signInsOn || accounts === 'failed' ? ''
    : readOnlyFree && aiPane ? (cliProviders.some((p) => p.state === 'signed_in' && p.cli !== 'freebuff') ? t('chat.model.accountsNoChoice') : '')
      : !aiPane && aiSettled ? t('chat.model.accountsOff') : '';

  const showEffort = useMemo(() => modelSupportsEffort({
    source: activeModelSource,
    selectedModelId: activeSelectedId,
    chatSource: activeChatSource,
    models,
    providers,
    activeProviderId: providerId,
    reasoningMode: effort?.mode ?? null,
  }), [activeModelSource, activeSelectedId, activeChatSource, models, providers, providerId, effort]);

  const validEffort = (raw: unknown): Effort => (EFFORTS.some((e) => e.id === raw) ? (raw as Effort) : 'default');
  const projectEffortValue = validEffort(project?.reasoningEffort ?? 'default');
  const rawDisplayedEffort: Effort = project
    ? (effectiveScope === 'chat'
      ? (activeChoice?.effort ? validEffort(activeChoice.effort) : projectEffortValue)
      : projectEffortValue)
    : memberPlainPerChat
      ? (activeChoice?.effort ? validEffort(activeChoice.effort) : (effort?.value ?? 'default'))
      : (effort?.value ?? 'default');
  const displayedEffortValue: Effort = effort && !effort.admin ? clampEffort(rawDisplayedEffort, memberMaxEffort) : rawDisplayedEffort;
  const activeEffortOption = EFFORTS.find((e) => e.id === displayedEffortValue) ?? EFFORTS[0];
  const effortHeaderValue = t(activeEffortOption.label);

  const activeModelShortLabel = useMemo(() => {
    if (activeSelectedId) {
      if (activeChatSource) return cloudChipName(activeSelectedId, activeChatSource);
      if (isCloudModel(activeSelectedId)) return cloudChipName(activeSelectedId);
      if (models?.some((m) => m.name === activeSelectedId)) return labelFor(activeSelectedId);
      return null;
    }
    if (project && project.routing === 'manual' && project.model && models?.some((m) => m.name === project.model)) {
      return labelFor(project.model);
    }
    return null;
  }, [activeSelectedId, activeChatSource, project, models, labelFor]);

  // Unified filtered flat list — single source of truth for rendering AND Alt+1..Alt+9 shortcuts.
  const q = query.trim().toLowerCase();
  const chosenLocalOrLegacy = effectiveScope === 'chat'
    ? (activeChoice?.routing === 'manual' && !activeChoice.source ? activeChoice.model : null)
    : (project && projectSource === 'local' && project.routing === 'manual' ? project.model ?? null : null);
  const chosenRole = effectiveScope === 'chat' && activeChoice?.routing === 'manual' && !activeChoice.source ? activeChoice.role ?? null : null;
  const checkedAuto = effectiveScope === 'chat'
    ? (activeChoice ? activeChoice.routing === 'auto' : !project)
    : (projectSource === 'local' && projectAuto);

  const showAuto = (railFilter === 'all' || railFilter === 'local')
    && (!q || t('chat.model.auto').toLowerCase().includes(q) || t('chat.model.autoHint').toLowerCase().includes(q));

  const roleList = useMemo(() => {
    if (effectiveScope !== 'chat' || !perChat) return [];
    if (railFilter !== 'all' && railFilter !== 'local') return [];
    return roleRows(roles?.roles ?? null, models).filter((r) => !q || `${t(ROLE_LABEL[r.id])} ${r.model} ${labelFor(r.model)}`.toLowerCase().includes(q));
  }, [effectiveScope, perChat, railFilter, roles, models, q, t, labelFor]);
  const roleOn = (r: { id: string; model: string }) => chosenRole === r.id && chosenLocalOrLegacy === r.model;
  const stopRole = roleList.find(roleOn)?.id ?? null;

  // #4137: compact sign-in row under Auto when at least one of the three subscription accounts is not signed in.
  const unsignedIds = useMemo(
    () => (includeCloud || aiPane ? unsignedSubscriptionIds({ providers, cliProviders }) : []),
    [includeCloud, aiPane, providers, cliProviders],
  );
  const signInTitle = useMemo(() => {
    const names = unsignedIds.map((id) => cliName(id) ?? id);
    if (names.length === 0) return '';
    const joined = names.length === 1
      ? names[0]
      : names.length === 2
        ? `${names[0]} ${t('chat.model.signInOr')} ${names[1]}`
        : `${names.slice(0, -1).join(', ')} ${t('chat.model.signInOr')} ${names[names.length - 1]}`;
    return t('chat.model.signInRow', { names: joined });
  }, [unsignedIds, t]);
  const signInHaystack = useMemo(() => {
    if (!unsignedIds.length) return '';
    const extra = unsignedIds.flatMap((id) => [
      id,
      cliName(id) ?? '',
      ...(id === CODEX_CLI ? ['chatgpt', 'codex'] : []),
    ]);
    return `${signInTitle} ${t('chat.model.signInAction')} ${extra.join(' ')}`.toLowerCase();
  }, [unsignedIds, signInTitle, t]);
  // While the accounts could not be read, nobody knows who is signed in: only "Try again" is offered.
  const showSignInRow = unsignedIds.length > 0 && accounts !== 'failed'
    && (railFilter === 'all' || (!!q && railFilter !== 'favorites'))
    && (!q || signInHaystack.includes(q));

  const localProviderHaystack = `${engineHost ?? ''} ${t('chat.model.railLocal')}`.toLowerCase();
  const localVisible = useMemo(() => {
    if (!models) return [];
    if (railFilter !== 'all' && railFilter !== 'local' && railFilter !== 'favorites') return [];
    const providerHit = !!q && localProviderHaystack.includes(q);
    return groupModels(models).flatMap((g) => g.rows.map((r) => r.model)).filter((m) => {
      if (railFilter === 'favorites' && !favorites.includes(m.name)) return false;
      const tiered = tierModel(m);
      if (tiered.tier === 'system' && !q && chosenLocalOrLegacy !== m.name) return false;
      return providerHit || matchesQuery(m, labelFor(m.name), query);
    });
  }, [models, railFilter, favorites, q, chosenLocalOrLegacy, labelFor, query, localProviderHaystack]);

  const cloudFiltered = useMemo(() => {
    if (railFilter === 'local') return [];
    return cloud
      .filter((g) => railFilter === 'all' || railFilter === 'favorites' || railFilter === g.providerId)
      .map((g) => ({
        ...g,
        models: g.models.filter((m) => {
          if (railFilter === 'favorites' && !favorites.includes(m.id)) return false;
          const hay = `${m.name} ${m.wireModel} ${g.label} ${g.providerId} ${cliName(g.providerId) ?? ''}`.toLowerCase();
          return !q || hay.includes(q);
        }),
      }))
      .filter((g) => g.models.length > 0);
  }, [cloud, railFilter, favorites, q]);

  const subCloudList = useMemo(() => cloudFiltered.filter((g) => !!g.subscription), [cloudFiltered]);
  const apiCloudList = useMemo(() => cloudFiltered.filter((g) => !g.subscription), [cloudFiltered]);

  const unavailableVisible = useMemo(() => {
    if (railFilter === 'favorites') return [];
    return unavailable.filter((u) => {
      if (railFilter !== 'all' && u.providerId !== railFilter) return false;
      const hay = `${u.name} ${u.providerLabel} ${u.providerId} ${cliName(u.providerId) ?? ''} ${u.reason}`.toLowerCase();
      return !q || hay.includes(q);
    });
  }, [unavailable, railFilter, q]);

  const otherMachinesVisible = useMemo(() => {
    if (!q) return otherMachines;
    return otherMachines.filter((m) => `${m.model} ${modelDisplayName(m.model)} ${m.machine.name} ${PICK_WORDS.machine}`.toLowerCase().includes(q));
  }, [otherMachines, q]);

  const accountSearchMatches = useMemo(() => {
    if (!q || railFilter !== 'all' || !includeCloud) return [];
    const inCloud = new Set(cloudFiltered.map((g) => g.providerId));
    const inUnavail = new Set(unavailableVisible.map((u) => u.providerId));
    return providers.filter((p) => {
      if (p.enabled === false || p.kind !== 'chatgpt-oauth') return false;
      if (inCloud.has(p.id) || inUnavail.has(p.id)) return false;
      const hasChatSrc = !!(p.chatSource || providerStatus.find((st) => st.id === p.id)?.chatSource);
      if (effectiveScope !== 'project' && !hasChatSrc) return false;
      return `${p.label} ${p.id} chatgpt`.toLowerCase().includes(q);
    });
  }, [q, railFilter, includeCloud, cloudFiltered, unavailableVisible, providers, providerStatus, effectiveScope]);

  const focusedProvider = useMemo(() => {
    if (railFilter !== 'all' && railFilter !== 'favorites' && railFilter !== 'local') {
      return providers.find((x) => x.id === railFilter && x.enabled !== false) ?? null;
    }
    if (!chatModel && project && projectSource !== 'local' && railFilter === 'all') {
      return providers.find((x) => x.id === providerId && x.enabled !== false) ?? null;
    }
    return null;
  }, [railFilter, providers, chatModel, project, projectSource, providerId]);
  const focusedProviderSource = focusedProvider ? modelSource(focusedProvider) : 'local';
  const focusedChatSource = focusedProvider?.chatSource || providerStatus.find((st) => st.id === focusedProvider?.id)?.chatSource;
  const showAccountPanel = !!focusedProvider && focusedProviderSource === 'chatgpt' && (effectiveScope === 'project' || !!focusedChatSource);
  const focusedHasListedModels = (providerStatus.find((s) => s.id === focusedProvider?.id)?.models ?? []).some((m) => m.kind === 'chat' && !m.failed);
  const showHostedPanel = !!focusedProvider && focusedProviderSource === 'hosted' && effectiveScope === 'project' && !focusedHasListedModels;

  // Selection actions unified by effectiveScope.
  const selectAuto = () => {
    if (readOnlyFree || busy) return;
    if (effectiveScope === 'chat' && chatModel) {
      chatModel.onChoose(AUTO_CHOICE);
      onDone();
      return;
    }
    if (project) {
      const patch = projectSource !== 'local'
        ? { provider: localProviderId, routing: 'auto' as const, model: null }
        : { routing: 'auto' as const, model: null };
      void save(patch, true);
    }
  };

  const selectLocal = (name: string) => {
    if (readOnlyFree || busy) return;
    if (effectiveScope === 'chat' && chatModel) {
      chatModel.onChoose(modelChoice(name));
      onDone();
      return;
    }
    if (project) {
      const patch = projectSource !== 'local'
        ? { provider: localProviderId, routing: 'manual' as const, model: name }
        : { routing: 'manual' as const, model: name };
      void save(patch, true);
    }
  };

  const selectCloud = (group: CloudGroup, entry: CloudModelEntry) => {
    if (readOnlyFree || busy) return;
    if (effectiveScope === 'chat' && chatModel) {
      chatModel.onChoose(cloudChoiceFor(entry));
      onDone();
      return;
    }
    if (project) {
      if (group.subscription) {
        void save(entry.wireModel === group.providerId ? providerPatch(providers, group.providerId, projectSource) : { provider: group.providerId, routing: 'manual', model: entry.wireModel }, true);
      } else {
        void save({ provider: group.providerId, routing: 'manual', model: entry.wireModel }, true);
      }
    }
  };

  const isCloudEntryChecked = (group: CloudGroup, entry: CloudModelEntry): boolean => {
    if (effectiveScope === 'chat') return choiceMatchesCloudEntry(activeChoice, entry);
    if (!project) return false;
    if (group.subscription) return isProjectAccountModel(project, group, entry);
    return project.provider === group.providerId && project.routing === 'manual' && project.model === entry.wireModel;
  };

  const { shortcutTargets, shortcutMap } = useMemo(() => {
    const targets: ShortcutTarget[] = [];
    if (!readOnlyFree) {
      for (const g of subCloudList) {
        for (const m of g.models) targets.push({ id: m.id, select: () => selectCloud(g, m) });
      }
      for (const m of localVisible) {
        targets.push({ id: m.name, select: () => selectLocal(m.name) });
      }
      for (const g of apiCloudList) {
        for (const m of g.models) targets.push({ id: m.id, select: () => selectCloud(g, m) });
      }
    }
    const map = new Map<string, number>();
    targets.slice(0, 9).forEach((item, idx) => map.set(item.id, idx + 1));
    return { shortcutTargets: targets.slice(0, 9), shortcutMap: map };
  }, [readOnlyFree, busy, onDone, subCloudList, localVisible, apiCloudList, effectiveScope, chatModel, project, projectSource, providers, localProviderId]);

  const handleContainerKeyDown = (e: KeyboardEvent<HTMLDivElement>) => {
    if (e.altKey && !e.metaKey && !e.ctrlKey && !e.shiftKey) {
      const dm = /^Digit([1-9])$/.exec(e.code) ?? /^([1-9])$/.exec(e.key);
      if (dm) {
        const target = shortcutTargets[Number(dm[1]) - 1];
        if (target) {
          e.preventDefault();
          target.select();
        }
      }
    }
  };

  const handleListKeyDown = (e: KeyboardEvent<HTMLDivElement>) => {
    const active = document.activeElement as HTMLElement | null;
    if (e.key === 'ArrowRight' && useMenuRoles && active) {
      const star = active.closest('[data-model-row-group]')?.querySelector<HTMLElement>('button[data-star-toggle]');
      if (star && star !== active) {
        e.preventDefault();
        star.focus();
        return;
      }
    }
    if (!e.metaKey && !e.ctrlKey && !e.altKey && (e.key === 's' || e.key === 'S' || e.key === 'f' || e.key === 'F')) {
      const favId = active?.getAttribute('data-fav-id');
      if (favId) {
        e.preventDefault();
        handleToggleFavorite(favId);
        return;
      }
    }
    if (e.key === 'Backspace' && !e.metaKey && !e.ctrlKey && !e.altKey) {
      if (searchRef.current) {
        e.preventDefault();
        setQuery((cur) => cur.slice(0, -1));
        searchRef.current.focus();
      }
      return;
    }
    if (e.key.length === 1 && e.key !== ' ' && !e.metaKey && !e.ctrlKey && !e.altKey) {
      if (searchRef.current) {
        e.preventDefault();
        setQuery((cur) => cur + e.key);
        searchRef.current.focus();
      }
      return;
    }
    const keys = ['ArrowDown', 'ArrowUp', 'Home', 'End'];
    if (!keys.includes(e.key)) return;
    const selector = useMenuRoles
      ? '[role="menuitemradio"], [role="menuitem"]'
      : '[role="option"], [data-model-row], [data-subscription-signin], [data-account-search], [data-machine-model]';
    const items = Array.from(e.currentTarget.querySelectorAll<HTMLElement>(selector));
    const rowEl = active?.closest('[data-model-row-group]')?.querySelector<HTMLElement>(selector) ?? active;
    const at = items.indexOf(rowEl as HTMLElement);
    if (!items.length) return;
    e.preventDefault();
    const next = e.key === 'Home' ? 0 : e.key === 'End' ? items.length - 1 : e.key === 'ArrowDown' ? (at + 1) % items.length : (at <= 0 ? items.length - 1 : at - 1);
    items[next].focus();
  };

  const toggleRail = (id: RailFilter) => {
    setRailFilter((cur) => (cur === id ? 'all' : id));
  };

  const openAddModelService = () => {
    onDone();
    go('engine', 'add-service');
  };

  const openSignInProviders = () => {
    onDone();
    openSettingsPage('Providers');
  };

  // Roving tabindex stop inside menu mode.
  const checkedCloudId = useMemo(() => {
    for (const g of cloudFiltered) {
      for (const m of g.models) {
        if (isCloudEntryChecked(g, m)) return m.id;
      }
    }
    return null;
  }, [cloudFiltered, effectiveScope, activeChoice, project]);

  const stop = stopRole === null
    ? (checkedCloudId ?? (chosenLocalOrLegacy && localVisible.some((m) => m.name === chosenLocalOrLegacy) ? chosenLocalOrLegacy : null))
    : null;
  const autoHasTabStop = stop === null && stopRole === null;
  const firstFallbackId = !showAuto && autoHasTabStop
    ? (subCloudList[0]?.models[0]?.id ?? localVisible[0]?.name ?? apiCloudList[0]?.models[0]?.id ?? null)
    : null;

  const hideRowIconOnMobile = isMobile && railFilter !== 'all' && railFilter !== 'favorites';
  const rowBtn = cn(
    'model-picker-row-btn flex min-w-0 flex-1 items-center gap-2.5 rounded-lg px-2.5 text-left outline-none focus-visible:ring-2 focus-visible:ring-ring disabled:opacity-60',
    isMobile ? 'min-h-11 py-2' : 'min-h-8.5 py-1 text-sm',
  );
  const rowWrap = cn(
    'model-picker-row-wrap group flex items-center gap-0.5',
    isMobile ? 'rounded-xl' : 'rounded-lg',
  );

  const projectName = project ? (projectSource !== 'local'
    ? (cliName(project.provider) ?? project.model ?? providers.find((p) => p.id === providerId)?.label ?? project.provider)
    : (project.routing === 'manual' && project.model ? labelFor(project.model) : t('chat.model.auto'))) : null;

  const showOtherMachines = !!project && effectiveScope === 'project' && (railFilter === 'all' || railFilter === 'local') && otherMachinesVisible.length > 0;
  const totalPickable = (showAuto ? 1 : 0) + (showSignInRow ? 1 : 0) + roleList.length + localVisible.length + subCloudList.length + apiCloudList.length + accountSearchMatches.length + (showOtherMachines ? otherMachinesVisible.length : 0);
  const nothingMatched = totalPickable === 0 && unavailableVisible.length === 0 && !showAccountPanel && !showHostedPanel && models !== null;

  const handleSearchKeyDown = (e: KeyboardEvent<HTMLInputElement>) => {
    const scopeRoot = e.currentTarget.closest('[data-model-picker-root]') ?? e.currentTarget.closest('[data-model-picker-center]');
    if (e.key === 'ArrowDown') {
      const first = scopeRoot?.querySelector<HTMLElement>('[role="menuitemradio"], [role="menuitem"], [role="option"], [data-model-row], [data-subscription-signin], [data-account-search], [data-machine-model]');
      if (first) { e.preventDefault(); first.focus(); }
    } else if (e.key === 'Enter' && query.trim()) {
      const first = scopeRoot?.querySelector<HTMLElement>('[role="menuitemradio"]:not([disabled]), [role="menuitem"]:not([disabled]), [role="option"]:not([disabled]), [data-model-row]:not([disabled]), [data-subscription-signin]:not([disabled]), [data-account-search]:not([disabled]), [data-machine-model]:not([disabled])');
      if (first) { e.preventDefault(); first.click(); }
    }
  };

  const desktopSearchBox = (
    <div className="model-picker-search">
      <Search aria-hidden className="size-3.5 shrink-0 text-fg-subtle" />
      <input
        ref={searchRef}
        type="search"
        value={query}
        onChange={(e) => setQuery(e.target.value)}
        onKeyDown={handleSearchKeyDown}
        aria-label={t('chat.model.search')}
        placeholder={t('chat.model.searchPlaceholder')}
      />
      {query && (
        <button
          type="button"
          aria-label={t('chat.model.showAll')}
          onClick={() => { setQuery(''); searchRef.current?.focus(); }}
          className="model-picker-search-clear inline-flex size-5 shrink-0 items-center justify-center rounded-sm text-fg-subtle hover:text-fg"
        >
          <X aria-hidden className="size-3" />
        </button>
      )}
    </div>
  );

  const mobileSearchPill = (
    <div className="model-picker-mobile-search-wrap">
      <div className="model-picker-mobile-search">
        <Search aria-hidden className="size-4.5 shrink-0 text-fg-subtle" />
        <input
          ref={searchRef}
          type="search"
          value={query}
          onChange={(e) => setQuery(e.target.value)}
          onFocus={(e) => {
            const drawer = e.currentTarget.closest('[data-slot="drawer-content"]');
            if (drawer) drawer.scrollTop = 0;
            const root = e.currentTarget.closest('[data-model-picker-root]');
            if (root) root.scrollTop = 0;
          }}
          onKeyDown={handleSearchKeyDown}
          aria-label={t('chat.model.search')}
          placeholder={t('chat.model.findPlaceholder')}
          className="model-picker-mobile-search-input min-h-11"
        />
        {query && (
          <button
            type="button"
            aria-label={t('chat.model.showAll')}
            onClick={() => { setQuery(''); searchRef.current?.focus(); }}
            className="inline-flex size-11 shrink-0 items-center justify-center rounded-full text-fg-subtle hover:text-fg"
          >
            <X aria-hidden className="size-4" />
          </button>
        )}
      </div>
    </div>
  );

  const handleScopeKeyDown = (e: KeyboardEvent<HTMLDivElement>) => {
    const nextScope: 'chat' | 'project' | null = e.key === 'Home'
      ? 'chat'
      : e.key === 'End'
        ? 'project'
        : (e.key === 'ArrowRight' || e.key === 'ArrowDown' || e.key === 'ArrowLeft' || e.key === 'ArrowUp')
          ? (scope === 'chat' ? 'project' : 'chat')
          : null;
    if (!nextScope) return;
    e.preventDefault();
    setScope(nextScope);
    const btn = e.currentTarget.querySelector<HTMLElement>(`[data-scope="${nextScope}"]`);
    btn?.focus();
  };

  const desktopScopeFooter = (
    <div data-picker-scope={canToggleScope ? '' : undefined} className="model-picker-footer gap-2">
      <button
        type="button"
        data-picker-add-service=""
        onClick={openAddModelService}
        className="inline-flex min-h-7 shrink-0 items-center gap-1 rounded-md px-2 text-xs font-medium text-fg-muted transition-colors duration-instant hover:bg-hover hover:text-fg focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring [@media(pointer:coarse)]:min-h-11"
      >
        <Plus aria-hidden className="size-3.5 shrink-0" />
        <span className="whitespace-nowrap">{t('chat.model.railAdd')}</span>
      </button>
      {canToggleScope && (
        <div role="radiogroup" aria-label={t('chat.model.scopeAria')} onKeyDown={handleScopeKeyDown} className="model-picker-scope min-w-0 flex-1 w-auto">
          <button
            type="button"
            role="radio"
            data-scope="chat"
            aria-checked={scope === 'chat'}
            tabIndex={scope === 'chat' ? 0 : -1}
            onClick={() => setScope('chat')}
            className={cn('model-picker-scope-btn', scope === 'chat' && 'is-active')}
          >
            {t('chat.model.sectionThisChat')}
          </button>
          <button
            type="button"
            role="radio"
            data-scope="project"
            aria-checked={scope === 'project'}
            tabIndex={scope === 'project' ? 0 : -1}
            onClick={() => setScope('project')}
            className={cn('model-picker-scope-btn', scope === 'project' && 'is-active')}
          >
            {t('chat.model.scopeProjectDefault')}
          </button>
        </div>
      )}
    </div>
  );

  const paneHeader = useMemo(() => {
    if (railFilter === 'favorites') return { icon: 'favorites', label: t('chat.model.favorites') };
    if (railFilter === 'all') return { icon: 'all', label: t('chat.model.allModels') };
    const entry = railProviders.find((e) => e.id === railFilter);
    if (entry) {
      const short = cliName(entry.id, entry.label) ?? entry.label;
      return { icon: entry.icon, label: short };
    }
    return { icon: 'all', label: t('chat.model.allModels') };
  }, [railFilter, railProviders, t]);

  const isLocalDefault = (name: string) => !!project && projectSource === 'local' && project.routing === 'manual' && project.model === name;
  const isCloudDefault = (g: CloudGroup, m: CloudModelEntry) => {
    if (!project) return false;
    if (g.subscription) return isProjectAccountModel(project, g, m);
    return project.provider === g.providerId && project.routing === 'manual' && project.model === m.wireModel;
  };

  const renderCloudRow = (g: CloudGroup, m: CloudModelEntry) => {
    const prov = providers.find((p) => p.id === g.providerId);
    const icon = providerIconKey(prov);
    const checked = isCloudEntryChecked(g, m);
    const showDefault = isCloudDefault(g, m);
    const hint = shortcutMap.get(m.id);
    const isFav = favorites.includes(m.id);
    const standard = m.wireModel === g.providerId;
    // Short on the account's first line; the whole sentence stands once above all of them (data-accounts-note).
    const subNote = g.subscription && standard ? t('chat.model.freshShort') : null;
    const markLabel = cliName(g.providerId, g.label) ?? g.label;
    // No model is named to the account's program then, so it answers with its standard one: said as a model, not as an account.
    const name = g.subscription && standard ? t('chat.model.standard', { name: m.name }) : m.name;
    return (
      <div key={m.id} role="none" data-model-row-group className={cn(rowWrap, checked && 'is-selected')}>
        <button
          type="button"
          role={useMenuRoles ? 'menuitemradio' : 'option'}
          data-model-row={!useMenuRoles ? '' : undefined}
          data-model-cloud-row={m.id}
          data-subscription-row={g.subscription ? g.providerId : undefined}
          data-fav-id={m.id}
          aria-checked={useMenuRoles ? checked : undefined}
          aria-selected={!useMenuRoles ? checked : undefined}
          tabIndex={useMenuRoles ? (stop === m.id || firstFallbackId === m.id ? 0 : -1) : undefined}
          disabled={readOnlyFree || busy}
          onClick={() => selectCloud(g, m)}
          title={g.subscription ? `${name} — ${t('chat.model.freshNote')}` : `${name} — ${g.label}`}
          className={rowBtn}
        >
          {!hideRowIconOnMobile && <ProviderMark icon={icon} label={markLabel} compact />}
          {subNote ? (
            <span className="flex min-w-0 flex-1 flex-col">
              <span className="break-words font-medium text-fg">{name}</span>
              <span data-cli-note={g.subscription} className="text-xs leading-tight text-fg-subtle">{subNote}</span>
            </span>
          ) : (
            <span className={cn('min-w-0', g.subscription ? 'break-words' : 'truncate')}><span className="font-medium text-fg">{m.name}</span></span>
          )}
          {showDefault && <span data-default-badge className="model-picker-default-badge"> {t('chat.model.defaultBadge')}</span>}
          {!subNote && <span aria-hidden className="min-w-0 flex-1" />}
          {!g.subscription && (railFilter === 'all' || railFilter === 'favorites') && <span className="max-w-24 shrink-0 truncate text-xs text-fg-subtle">{g.label}</span>}
          {checked && <Check data-model-check aria-hidden className={cn('shrink-0', isMobile ? 'size-4 text-fg' : 'size-3.5 text-brand')} />}
          {!isMobile && hint !== undefined && <kbd aria-hidden data-shortcut-hint={hint} className="model-picker-kbd">Alt+{hint}</kbd>}
        </button>
        <StarToggle id={m.id} name={name} starred={isFav} isMobile={isMobile} inMenu={useMenuRoles} onToggle={handleToggleFavorite} />
      </div>
    );
  };

  const centerBody = (
    <div data-model-picker-list-scroll className={cn('flex min-h-0 flex-1 flex-col overflow-y-auto', isMobile ? 'px-2 pt-1 pb-2' : 'px-1.5 pt-1.5 pb-2')}>
      {readOnlyFree && <p className="px-2.5 pb-1 text-xs text-fg-subtle">{t('chat.model.freeChats')}</p>}
      {modelsFailed && <p role="alert" className="px-2 py-1 text-xs text-danger">{t('chat.model.loadError')}</p>}
      {accounts === 'failed' && (
        <p role="alert" data-accounts-failed="" className="flex flex-wrap items-center gap-x-2 px-2 py-1 text-xs text-danger">
          {t('chat.model.accountsFailed')}
          <button type="button" onClick={() => setAccountsTry((n) => n + 1)} className={cn('text-xs font-medium text-brand hover:underline', isMobile && 'inline-flex min-h-11 items-center')}>{t('common.tryAgain')}</button>
        </p>
      )}
      {accountsWhy && <p role="note" data-accounts-why="" className="px-2.5 py-1 text-xs text-fg-muted">{accountsWhy}</p>}
      {goneName && <p role="status" data-model-gone="" className="px-2.5 py-1 text-xs text-fg-muted">{t('chat.model.gone', { name: goneName })}</p>}

      <div role={useMenuRoles ? 'menu' : 'listbox'} aria-label={t('chat.model.title')} onKeyDown={handleListKeyDown} className="flex flex-col gap-0.5">
        {showAuto && (
          <div role="none" data-model-row-group className={cn(rowWrap, checkedAuto && stopRole === null && 'is-selected')}>
            <button
              type="button"
              role={useMenuRoles ? 'menuitemradio' : 'option'}
              data-model-row={!useMenuRoles ? '' : undefined}
              aria-checked={useMenuRoles ? (checkedAuto && stopRole === null) : undefined}
              aria-selected={!useMenuRoles ? (checkedAuto && stopRole === null) : undefined}
              tabIndex={useMenuRoles ? (autoHasTabStop ? 0 : -1) : undefined}
              disabled={readOnlyFree || busy}
              onClick={selectAuto}
              title={t('chat.model.autoHint')}
              className={rowBtn}
            >
              {!hideRowIconOnMobile && <Sparkles aria-hidden strokeWidth={1.75} className="size-4 shrink-0 text-fg-muted" />}
              <span className="min-w-0 truncate"><span className="font-medium text-fg">{t('chat.model.auto')}</span></span>
              {(!project || (projectSource === 'local' && projectAuto)) && <span data-default-badge className="model-picker-default-badge"> {t('chat.model.defaultBadge')}</span>}
              <span aria-hidden className="min-w-0 flex-1" />
              {checkedAuto && stopRole === null && <Check data-model-check aria-hidden className={cn('shrink-0', isMobile ? 'size-4 text-fg' : 'size-3.5 text-brand')} />}
            </button>
          </div>
        )}

        {showSignInRow && (
          <div role="none" data-model-row-group className={cn(rowWrap, isMobile ? 'my-1' : 'my-0.5')}>
            <button
              type="button"
              role={useMenuRoles ? 'menuitem' : 'option'}
              aria-selected={!useMenuRoles ? false : undefined}
              data-subscription-signin=""
              tabIndex={useMenuRoles ? (autoHasTabStop && !showAuto && firstFallbackId === null ? 0 : -1) : undefined}
              onClick={openSignInProviders}
              title={`${signInTitle} — ${t('chat.model.signInAction')}`}
              className={cn(rowBtn, 'model-picker-signin-row', isMobile ? 'py-1.5' : 'py-1')}
            >
              <Sparkles aria-hidden strokeWidth={1.75} className="size-4 shrink-0 text-brand" />
              <span className="min-w-0 flex-1 line-clamp-2 text-xs leading-snug font-medium text-fg">{signInTitle}</span>
              <span className="model-picker-signin-cta inline-flex shrink-0 items-center gap-1 rounded-sm px-1.5 py-0.5 text-xs font-semibold text-fg">
                <span>{t('chat.model.signInAction')}</span>
                <ArrowRight aria-hidden className="size-3 shrink-0 text-brand" />
              </span>
            </button>
          </div>
        )}

        {roleList.length > 0 && (
          <div role="group" aria-label={t('chat.model.roles')} data-model-roles className="flex flex-col gap-0.5 pt-0.5">
            <span className="sr-only">{t('chat.model.roles')}</span>
            {roleList.map((r) => {
              const checked = roleOn(r);
              return (
                <div key={r.id} role="none" data-model-row-group className={cn(rowWrap, checked && 'is-selected')}>
                  <button
                    type="button"
                    role={useMenuRoles ? 'menuitemradio' : 'option'}
                    data-model-row={!useMenuRoles ? '' : undefined}
                    data-model-role={r.id}
                    aria-checked={useMenuRoles ? checked : undefined}
                    aria-selected={!useMenuRoles ? checked : undefined}
                    tabIndex={useMenuRoles ? (stopRole === r.id ? 0 : -1) : undefined}
                    disabled={readOnlyFree || busy}
                    onClick={() => { if (!chatModel) return; chatModel.onChoose(roleChoice(r.id, r.model)); onDone(); }}
                    title={`${t(ROLE_LABEL[r.id])} — ${labelFor(r.model)}`}
                    className={rowBtn}
                  >
                    {!hideRowIconOnMobile && <ProviderMark icon="local" />}
                    <span className="flex min-w-0 flex-1 items-baseline gap-2">
                      <span className="shrink-0 font-medium text-fg">{t(ROLE_LABEL[r.id])}</span>
                      <span className="min-w-0 flex-1 truncate text-xs text-fg-subtle">{labelFor(r.model)}</span>
                    </span>
                    {checked && <Check data-model-check aria-hidden className={cn('shrink-0', isMobile ? 'size-4 text-fg' : 'size-3.5 text-brand')} />}
                  </button>
                </div>
              );
            })}
          </div>
        )}

        {accountSearchMatches.map((p) => (
          <div key={p.id} role="none" data-model-row-group className={rowWrap}>
            <button
              type="button"
              role={useMenuRoles ? 'menuitem' : 'option'}
              aria-selected={!useMenuRoles ? false : undefined}
              data-account-search={p.id}
              tabIndex={useMenuRoles ? -1 : undefined}
              onClick={() => { setRailFilter(p.id); setQuery(''); }}
              title={`${p.label} — ${t('chat.model.showProviderModels')}`}
              className={rowBtn}
            >
              {!hideRowIconOnMobile && <ProviderMark icon={providerIconKey(p)} label={cliName(p.id, p.label) ?? p.label} compact />}
              <span className="min-w-0 flex-1 truncate font-medium text-fg">{p.label}</span>
              <span className="inline-flex shrink-0 items-center gap-1 text-xs font-medium text-brand">
                <span>{t('chat.model.showProviderModels')}</span>
                <ArrowRight aria-hidden className="size-3 shrink-0" />
              </span>
            </button>
          </div>
        ))}

        {subCloudList.length > 0 && (
          <div role="group" aria-label={t('chat.model.subscriptions')} data-model-subscriptions className="flex flex-col gap-0.5 pt-0.5">
            {/* What he has to know before he picks one: whole, never cut. */}
            <p role="none" data-accounts-note="" className="px-2.5 pt-1.5 pb-1 text-xs text-fg-muted">{t('chat.model.freshNote')}</p>
            {subCloudList.map((g) => {
              const first = g.models.findIndex((m) => m.wireModel !== g.providerId);
              return g.models.map((m, i) => (
                <Fragment key={m.id}>
                  {i === first && <p role="none" data-program-models={g.providerId} className="px-2.5 pt-1.5 pb-0.5 text-xs text-fg-subtle">{t('chat.model.programModels', { program: cliProgram(g.providerId) ?? g.label })}</p>}
                  {renderCloudRow(g, m)}
                </Fragment>
              ));
            })}
          </div>
        )}

        {localVisible.map((m) => {
          const checked = stopRole === null && chosenLocalOrLegacy === m.name;
          const showDefault = isLocalDefault(m.name);
          const label = labelFor(m.name);
          const facts = modelFacts(m, t, paramsOf(m.name));
          const hasVision = tierModel(m).badges.includes('vision');
          const hint = shortcutMap.get(m.name);
          const isFav = favorites.includes(m.name);
          return (
            <div key={m.name} role="none" data-model-row-group className={cn(rowWrap, checked && 'is-selected')}>
              <button
                type="button"
                role={useMenuRoles ? 'menuitemradio' : 'option'}
                data-model-row={!useMenuRoles ? '' : undefined}
                data-fav-id={m.name}
                aria-checked={useMenuRoles ? checked : undefined}
                aria-selected={!useMenuRoles ? checked : undefined}
                tabIndex={useMenuRoles ? (stop === m.name || firstFallbackId === m.name ? 0 : -1) : undefined}
                disabled={readOnlyFree || busy}
                onClick={() => selectLocal(m.name)}
                title={`${label} — ${facts}${hasVision ? ` · ${t('chat.model.badge.vision')}` : ''}`}
                className={rowBtn}
              >
                {!hideRowIconOnMobile && <ProviderMark icon="local" />}
                <span className="min-w-0 truncate"><span className="font-medium text-fg">{label}</span></span>
                {showDefault && <span data-default-badge className="model-picker-default-badge"> {t('chat.model.defaultBadge')}</span>}
                {m.loaded && <span className="inline-flex shrink-0 items-center" title={t('chat.model.loaded')}><span aria-hidden className="size-1.5 rounded-full bg-success" /><span className="sr-only">{t('chat.model.loaded')}</span></span>}
                <span aria-hidden className="min-w-0 flex-1" />
                {!isMobile && hasVision && <Eye aria-hidden className="size-3.5 shrink-0 text-fg-subtle" />}
                {!isMobile && m.sizeGB ? <span className="shrink-0 text-xs tabular-nums text-fg-subtle">{formatSizeGB(m.sizeGB)}</span> : null}
                {checked && <Check data-model-check aria-hidden className={cn('shrink-0', isMobile ? 'size-4 text-fg' : 'size-3.5 text-brand')} />}
                {!isMobile && hint !== undefined && <kbd aria-hidden data-shortcut-hint={hint} className="model-picker-kbd">Alt+{hint}</kbd>}
              </button>
              <StarToggle id={m.name} name={label} starred={isFav} isMobile={isMobile} inMenu={useMenuRoles} onToggle={handleToggleFavorite} />
            </div>
          );
        })}

        {apiCloudList.length > 0 && (
          <div role="group" aria-label={t('chat.model.cloud')} data-model-cloud className="flex flex-col gap-0.5 pt-1">
            {apiCloudList.flatMap((g) => g.models.map((m) => renderCloudRow(g, m)))}
            <p role="none" data-cloud-note className="px-2.5 pt-0.5 text-xs text-fg-subtle">{t('chat.model.cloudNote')}</p>
          </div>
        )}

        {canToggleScope && effectiveScope === 'chat' && chatModel?.onClear && activeChoice && (
          <div role="none" data-model-row-group>
            <button
              type="button"
              role="menuitem"
              tabIndex={-1}
              onClick={() => { chatModel.onClear?.(); onDone(); }}
              className={cn(
                'model-picker-row-btn model-picker-use-project mt-1 flex w-full items-center rounded-lg px-2.5 text-left text-sm text-fg-muted hover:bg-hover hover:text-fg focus-visible:bg-hover',
                isMobile ? 'min-h-11 py-2' : 'min-h-8 py-1.5',
              )}
            >
              {t('chat.model.useProject', { name: projectName ?? t('chat.model.auto') })}
            </button>
          </div>
        )}
      </div>

      {showAccountPanel && focusedProvider && (
        <AccountModels
          key={focusedProvider.id}
          project={project}
          selectedModel={effectiveScope === 'chat' ? (activeChoice?.routing === 'manual' ? activeChoice.model : null) : (project?.model ?? null)}
          busy={busy}
          onPick={(m) => {
            if (effectiveScope === 'chat' && chatModel && focusedChatSource) {
              chatModel.onChoose(sourceChoice(focusedChatSource, m));
              onDone();
            } else if (project) {
              void save({ provider: focusedProvider.id, routing: 'manual', model: m }, true);
            }
          }}
        />
      )}

      {showHostedPanel && focusedProvider && project && (
        <HostedModel
          key={focusedProvider.id}
          project={project}
          busy={busy}
          onSet={(m) => void save({ provider: focusedProvider.id, routing: 'manual', model: m }, true)}
        />
      )}

      {showOtherMachines && project && (
        <MachineModelRows
          rows={otherMachinesVisible}
          project={project}
          busy={busy}
          onPick={(m) => void save(projectSource !== 'local' ? { provider: localProviderId, routing: 'manual', model: m } : { routing: 'manual', model: m }, true)}
        />
      )}

      {project && effectiveScope === 'project' && offerContext && (railFilter === 'all' || railFilter === 'local') && (
        <ContextChoice project={project} auto={projectAuto} busy={busy} onPick={(v) => void save({ contextProfile: v }, false)} />
      )}

      {nothingMatched && (
        <div role="status" className="flex flex-col items-start gap-1.5 px-2.5 py-3 text-xs text-fg-muted">
          <span>{railFilter === 'favorites' && !q ? t('chat.model.favoritesEmpty') : t('chat.model.noMatch')}</span>
          {railFilter !== 'all' && (
            <button type="button" onClick={() => setRailFilter('all')} className={cn('model-picker-show-all text-xs font-medium text-brand hover:underline', isMobile && 'inline-flex min-h-11 items-center')}>
              {t('chat.model.showAll')}
            </button>
          )}
          {isMobile && !!q && (
            <button type="button" data-picker-add-service="" onClick={openAddModelService} className="inline-flex min-h-11 items-center text-xs font-medium text-brand hover:underline">
              {t('chat.model.railAdd')}
            </button>
          )}
        </div>
      )}

      <UnavailableRows items={unavailableVisible} />

      {error && <p role="alert" className="px-2.5 py-1 text-xs text-danger">{error}</p>}
    </div>
  );

  const desktopEffortColumn = showEffort ? (
    <div data-effort-column className="model-picker-effort">
      <div className="model-picker-effort-head">
        <span className="shrink-0 whitespace-nowrap text-xs font-medium text-fg-muted">{t('chat.model.thinkingLevel')}</span>
        <span className="min-w-0 truncate text-right text-xs text-fg-subtle" title={activeModelShortLabel ?? effortHeaderValue}>{activeModelShortLabel ?? effortHeaderValue}</span>
      </div>
      <div className="flex flex-col gap-0.5 p-2">
        {!project && (
          <div className="flex items-center px-1 pb-1">
            {memberPlainPerChat ? (
              <span data-this-chat-effort-tag className="model-picker-default-badge">{t('chat.model.sectionThisChat')}</span>
            ) : (
              <span data-every-chat-tag className="model-picker-default-badge">{t('chat.model.sectionEveryChat')}</span>
            )}
          </div>
        )}
        {EFFORTS.map((e) => {
          const active = displayedEffortValue === e.id;
          const optDisabled = effortOptionDisabled(e.id);
          return (
            <button
              key={e.id}
              type="button"
              data-effort-option={e.id}
              aria-pressed={active}
              disabled={optDisabled}
              aria-describedby={optDisabled && showCapNote ? 'model-picker-effort-cap-desktop' : undefined}
              title={optDisabled && showCapNote ? t('chat.model.effortCapped', { max: capLabel }) : t(e.hint)}
              onClick={() => void pickEffort(e.id)}
              className={cn(
                'model-picker-effort-btn flex min-h-9 items-center justify-between gap-1.5 rounded-lg px-2.5 py-1.5 text-left text-sm outline-none focus-visible:ring-2 focus-visible:ring-ring disabled:cursor-not-allowed disabled:text-fg-subtle disabled:opacity-60',
                active ? 'bg-selected font-medium text-fg' : 'text-fg-muted hover:bg-hover hover:text-fg disabled:hover:bg-transparent',
              )}
            >
              <span className="truncate">{t(e.label)}</span>
              {active ? <Check aria-hidden className="size-3.5 shrink-0 text-fg" /> : optDisabled && showCapNote ? <Lock aria-hidden className="size-3 shrink-0 text-fg-subtle" /> : null}
            </button>
          );
        })}
        {showCapNote && <p id="model-picker-effort-cap-desktop" data-effort-cap-note className="mt-1.5 rounded-md bg-field/60 px-2 py-1.5 text-xs leading-snug text-fg-subtle">{t('chat.model.effortCapped', { max: capLabel })}</p>}
        {!project && effort && !effort.admin && !chatModel && <p className="px-2 pt-1 text-xs text-fg-subtle">{t('chat.model.effortAdminOnly')}</p>}
        {effortFailed && <p role="alert" className="px-2 py-1 text-xs text-danger">{t('chat.model.effortLoadError')}</p>}
      </div>
    </div>
  ) : null;

  const wrapRailTip = (mobileRail: boolean, tip: string, btn: ReactElement) => {
    if (mobileRail) return btn;
    return (
      <Tooltip>
        <TooltipTrigger asChild>{btn}</TooltipTrigger>
        <TooltipContent side="left" sideOffset={8} data-rail-tooltip="" className="pointer-events-none">{tip}</TooltipContent>
      </Tooltip>
    );
  };

  const renderRailContent = (mobileRail: boolean) => {
    const inner = (
      <>
        {wrapRailTip(
          mobileRail,
          t('chat.model.favorites'),
          <button
            type="button"
            data-rail-item="favorites"
            aria-pressed={railFilter === 'favorites'}
            aria-label={t('chat.model.favorites')}
            onClick={() => toggleRail('favorites')}
            className={cn(mobileRail ? 'model-picker-mobile-rail-btn size-11' : 'model-picker-rail-btn')}
          >
            <Star aria-hidden className={cn(mobileRail ? 'size-5' : 'size-4', railFilter === 'favorites' && 'fill-current')} />
          </button>,
        )}
        <div className="model-picker-rail-list">
          {railProviders.map((entry) => {
            const selected = railFilter === entry.id;
            const shortName = cliName(entry.id, entry.label) ?? entry.label;
            const tip = entry.reason ? `${entry.label} — ${entry.reason}` : entry.label;
            const btn = (
              <button
                key={entry.id}
                type="button"
                data-rail-item={entry.id}
                aria-pressed={selected}
                aria-label={entry.label}
                onClick={() => toggleRail(entry.id)}
                className={cn(mobileRail ? 'model-picker-mobile-rail-btn size-11' : 'model-picker-rail-btn', entry.available ? undefined : 'opacity-65')}
              >
                {entry.kind === 'cloud' && entry.icon === 'cloud' ? (
                  <span aria-hidden className="model-picker-monogram">{monogramFor(shortName)}</span>
                ) : (
                  <ProviderMark icon={entry.icon} label={shortName} className={cn(mobileRail ? 'size-5' : 'size-4', selected && 'text-fg')} />
                )}
              </button>
            );
            return <span key={entry.id} className="inline-flex">{wrapRailTip(mobileRail, tip, btn)}</span>;
          })}
        </div>
        {/* One Add per size: the phone's is this +, a wider picker names it in its footer (#4127). */}
        {mobileRail && <div className="model-picker-mobile-rail-foot">
          {wrapRailTip(
            mobileRail,
            t('chat.model.railAdd'),
            <button
              type="button"
              data-rail-add
              aria-label={addName(t('chat.model.railAddShort'), t('chat.model.railAdd'))}
              onClick={openAddModelService}
              className="model-picker-mobile-rail-btn w-full min-h-11 flex-col gap-0.5"
            >
              <Plus aria-hidden className="size-5" />
              <span className="max-w-full truncate text-xs">{t('chat.model.railAddShort')}</span>
            </button>,
          )}
        </div>}
      </>
    );
    return mobileRail ? inner : <TooltipProvider delayDuration={150} disableHoverableContent>{inner}</TooltipProvider>;
  };

  if (isMobile) {
    const showMobileOptions = showEffort || canToggleScope;
    return (
      <div
        data-model-picker-root
        data-keyboard-open={compactOptions ? 'true' : undefined}
        onKeyDown={handleContainerKeyDown}
        className="model-picker-mobile-root flex min-h-0 flex-1 flex-col"
      >
        <div className="model-picker-mobile-main">
          <div role="toolbar" aria-label={t('chat.model.railAria')} data-provider-rail className="model-picker-mobile-rail">
            {renderRailContent(true)}
          </div>
          <div data-model-picker-center className="flex min-h-0 flex-1 flex-col overflow-hidden">
            <div data-mobile-pane-head className="model-picker-pane-head">
              {paneHeader.icon === 'favorites' ? (
                <Star aria-hidden className="size-3.5 shrink-0 fill-current text-fg-subtle" />
              ) : paneHeader.icon === 'all' ? (
                <Layers aria-hidden className="size-3.5 shrink-0 text-fg-subtle" />
              ) : (
                <ProviderMark icon={paneHeader.icon} label={paneHeader.label} compact className="size-3.5 text-fg-subtle" />
              )}
              <span className="min-w-0 flex-1 truncate">{paneHeader.label}</span>
              <button type="button" data-picker-close aria-label={t('common.close')} onClick={onDone} className="model-picker-close"><X aria-hidden className="size-4" /></button>
            </div>
            {centerBody}
            {showMobileOptions && (
              <div data-mobile-options data-compact={compactOptions ? '' : undefined} className="model-picker-options-wrap">
                <p className="model-picker-options-label">
                  <span>{t('chat.model.options')}</span>
                  {activeModelShortLabel && <span className="truncate text-fg-subtle"> · {activeModelShortLabel}</span>}
                </p>
                <div className="model-picker-options-card">
                  {showEffort && (
                    <div data-effort-column data-open={mobileEffortOpen ? '' : undefined} data-locked={canEffort ? undefined : ''} className="flex flex-col">
                      <button
                        type="button"
                        data-mobile-effort-trigger
                        aria-expanded={mobileEffortOpen}
                        disabled={!canEffort}
                        onClick={() => (compactOptions ? setCompactEffortExpanded : setMobileEffortExpanded)((v) => !v)}
                        className="model-picker-options-row min-h-11"
                      >
                        <span className="inline-flex min-w-0 items-center gap-1.5">
                          <span className="truncate text-sm font-medium text-fg">{t('chat.model.thinkingLevel')}</span>
                          {!project && (memberPlainPerChat ? (
                            <span data-this-chat-effort-tag className="model-picker-default-badge">{t('chat.model.sectionThisChat')}</span>
                          ) : (
                            <span data-every-chat-tag className="model-picker-default-badge">{t('chat.model.sectionEveryChat')}</span>
                          ))}
                        </span>
                        <span className="inline-flex items-center gap-1 text-sm text-fg-muted">
                          {!mobileEffortOpen && <span>{effortHeaderValue}</span>}
                          <ChevronsUpDown aria-hidden className="size-3.5 shrink-0 text-fg-subtle" />
                        </span>
                      </button>
                      {mobileEffortOpen && (
                        <div className="model-picker-options-effort-bar grid grid-cols-3 gap-1 px-2 pb-2">
                          {EFFORTS.map((e) => {
                            const active = displayedEffortValue === e.id;
                            const optDisabled = effortOptionDisabled(e.id);
                            return (
                              <button
                                key={e.id}
                                type="button"
                                data-effort-option={e.id}
                                aria-pressed={active}
                                disabled={optDisabled}
                                aria-describedby={optDisabled && showCapNote ? 'model-picker-effort-cap-mobile' : undefined}
                                title={optDisabled && showCapNote ? t('chat.model.effortCapped', { max: capLabel }) : undefined}
                                onClick={() => void pickEffort(e.id)}
                                className={cn(
                                  'model-picker-effort-btn flex min-h-11 items-center justify-center gap-1 rounded-lg px-2 text-sm outline-none focus-visible:ring-2 focus-visible:ring-ring disabled:cursor-not-allowed disabled:text-fg-subtle disabled:opacity-60',
                                  active ? 'bg-selected font-medium text-fg' : 'text-fg-muted hover:bg-hover hover:text-fg',
                                )}
                              >
                                <span className="truncate">{t(e.label)}</span>
                                {active ? <Check aria-hidden className="size-3.5 shrink-0 text-fg" /> : optDisabled && showCapNote ? <Lock aria-hidden className="size-3 shrink-0 text-fg-subtle" /> : null}
                              </button>
                            );
                          })}
                        </div>
                      )}
                      {showCapNote && <p id="model-picker-effort-cap-mobile" data-effort-cap-note className="model-picker-options-note px-3.5 pb-2 text-xs leading-snug text-fg-subtle">{t('chat.model.effortCapped', { max: capLabel })}</p>}
                      {!project && effort && !effort.admin && !chatModel && <p className="px-3.5 pb-2 text-xs text-fg-subtle">{t('chat.model.effortAdminOnly')}</p>}
                      {effortFailed && <p role="alert" className="px-3.5 pb-2 text-xs text-danger">{t('chat.model.effortLoadError')}</p>}
                    </div>
                  )}
                  {canToggleScope && (
                    <div data-picker-scope className={cn(showEffort && 'model-picker-options-row-sep')}>
                      <button
                        type="button"
                        data-mobile-scope-trigger
                        aria-pressed={scope === 'project'}
                        aria-label={`${t('chat.model.scope')}: ${scope === 'chat' ? t('chat.model.sectionThisChat') : t('chat.model.scopeProjectDefault')}`}
                        onClick={() => setScope((s) => (s === 'chat' ? 'project' : 'chat'))}
                        className="model-picker-options-row min-h-11"
                      >
                        <span className="text-sm font-medium text-fg">{t('chat.model.scope')}</span>
                        <span className="inline-flex items-center gap-1 text-sm text-fg-muted">
                          <span className="truncate">{scope === 'chat' ? t('chat.model.sectionThisChat') : t('chat.model.scopeProjectDefault')}</span>
                          <ChevronsUpDown aria-hidden className="size-3.5 shrink-0 text-fg-subtle" />
                        </span>
                      </button>
                    </div>
                  )}
                </div>
              </div>
            )}
          </div>
        </div>
        {mobileSearchPill}
      </div>
    );
  }

  return (
    <div data-model-picker-root onKeyDown={handleContainerKeyDown} className="model-picker-shell">
      <div data-no-effort={!showEffort ? 'true' : undefined} className="model-picker-grid">
        <div role="toolbar" aria-label={t('chat.model.railAria')} data-provider-rail className="model-picker-rail">
          {renderRailContent(false)}
        </div>
        <div data-model-picker-center className="model-picker-center">
          {desktopSearchBox}
          {centerBody}
        </div>
        {desktopEffortColumn}
      </div>
      {desktopScopeFooter}
    </div>
  );
}

/** Computes the bottom edge (px) of all visible top chrome bars so the desktop popover never overlaps them. */
function topChromeBottom(): number {
  if (typeof document === 'undefined') return 0;
  let maxBottom = 0;
  for (const el of document.querySelectorAll('.mode-header, header.top, [data-top-nav]')) {
    const b = el.getBoundingClientRect();
    if (b.height > 0 && b.width > 0 && b.top < 200 && b.bottom > maxBottom) maxBottom = b.bottom;
  }
  return Math.ceil(maxBottom);
}

/** Flat 3-column model & thinking-level picker on desktop/tablet, stacked bottom sheet on mobile. */
export function ModelPicker({ project = null, chatModel, className }: { project?: Project | null; /** The chat's own choice (#223 + #4074); without it a free chat follows the routing default and a project chat the project's setting. */ chatModel?: ChatModelProp; className?: string }) {
  const t = useT();
  const isMobile = useIsMobile();
  const [open, setOpen] = useState(false);
  const [preferredSide, setPreferredSide] = useState<'top' | 'bottom'>('top');
  const [topClearance, setTopClearance] = useState(64);
  const perChat = !project && !!chatModel;
  const held = chatModel?.choice ?? null;
  const [installedNames, setInstalledNames] = useState<string[] | null>(null);
  const heldModel = held?.routing === 'manual' ? held.model : '';
  const heldExternal = held?.routing === 'manual' && (isCloudModel(held.model) || isExternalSource(held.source));
  useEffect(() => {
    if (!heldModel || heldExternal) return;
    let live = true;
    fetchInstalledModels().then((rows) => { if (live) setInstalledNames(rows.map((m) => m.name)); }).catch(() => undefined);
    return () => { live = false; };
  }, [heldModel, heldExternal]);
  const heldGone = !!heldModel && !heldExternal && installedNames !== null && !installedNames.includes(heldModel);
  const shown = heldGone ? { routing: 'auto' as const } : held;
  const own = !!project && !!shown;
  const legacyCliRow = shown?.routing === 'manual' && !shown.source && isCloudModel(shown.model)
    ? (() => {
      const rest = shown.model.slice('provider:'.length);
      const slash = rest.indexOf('/');
      if (slash <= 0) return null;
      const rowId = rest.slice(0, slash);
      const modelName = rest.slice(slash + 1);
      return rowId === modelName && isKnownCliRowId(rowId) ? rowId : null;
    })()
    : null;
  const onCli = own || perChat
    ? (shown?.routing === 'manual'
      ? (shown.source?.startsWith('provider:')
        ? null
        : shown.source?.startsWith('cli:')
          ? cloudChipName(shown.model, shown.source)
          : cliName(legacyCliRow))
      : null)
    : (project?.provider && isKnownCliRowId(project.provider)
      ? (project.routing === 'manual' && project.model && project.model !== project.provider ? programModelName(project.model) : cliName(project.provider))
      : null);
  const name = perChat || own
    ? chipName(shown, t('chat.model.auto'), (m, src) => (isExternalSource(src) || isCloudModel(m) ? cloudChipName(m, src) : modelDisplayName(m)))
    : onCli ? onCli : project && project.routing === 'manual' && project.model ? modelDisplayName(project.model) : t('chat.model.auto');
  const chipEffortRaw = shown?.effort ?? project?.reasoningEffort;
  const effort = onCli ? '' : chipEffortRaw === 'low' ? t('chat.model.effort.low') : chipEffortRaw === 'high' ? t('chat.model.effort.high') : '';
  const label = own ? (effort ? t('chat.model.ariaThisChatEffort', { name, effort }) : t('chat.model.ariaThisChat', { name }))
    : effort ? t('chat.model.ariaEffort', { name, effort }) : t('chat.model.aria', { name });
  const triggerRef = useRef<HTMLButtonElement>(null);
  const anchorRef = useMemo(() => ({
    current: {
      getBoundingClientRect() {
        const btn = triggerRef.current;
        if (!btn) return { x: 0, y: 0, width: 0, height: 0, top: 0, right: 0, bottom: 0, left: 0, toJSON() { return this; } };
        const br = btn.getBoundingClientRect();
        const comp = btn.closest('.composer, [data-composer], form');
        if (!comp) return br;
        const cr = comp.getBoundingClientRect();
        return { x: br.left, y: cr.top, width: br.width, height: cr.height, top: cr.top, right: br.right, bottom: cr.bottom, left: br.left, toJSON() { return this; } };
      },
    },
  }), []);
  const trigger = (
    <button
      ref={triggerRef}
      type="button"
      aria-label={label}
      onMouseDown={(e) => e.preventDefault()}
      className={cn('chip-btn min-w-0 max-w-36 @lg:max-w-48', className)}
    >
      <span className="truncate">{name}</span>
      {own && <span className="shrink-0 rounded-sm bg-hover px-1 text-xs text-fg-muted">{t('chat.model.chipThisChat')}</span>}
      {effort && <span className="text-fg-subtle">{effort}</span>}
      <ChevronDown className="i s" />
    </button>
  );
  const list = <PickerList project={project} chatModel={chatModel} isMobile={isMobile} onDone={() => setOpen(false)} />;
  if (isMobile) {
    return (
      <Drawer open={open} onOpenChange={setOpen} repositionInputs={false}>
        <DrawerTrigger asChild>{trigger}</DrawerTrigger>
        <DrawerContent data-model-picker="mobile" className="model-picker-sheet">
          <DrawerTitle className="sr-only">{t('chat.model.title')}</DrawerTitle>
          <DrawerDescription>{t('chat.model.drawerHint')}</DrawerDescription>
          {open && list}
        </DrawerContent>
      </Drawer>
    );
  }
  const handleOpenChange = (next: boolean) => {
    if (next && triggerRef.current && typeof window !== 'undefined') {
      const comp = triggerRef.current.closest('.composer, [data-composer], form') ?? triggerRef.current;
      const r = comp.getBoundingClientRect();
      const topPad = Math.max(56, topChromeBottom() + 8);
      setTopClearance(topPad);
      const above = r.top - topPad - 8;
      const below = window.innerHeight - r.bottom - 16;
      setPreferredSide(above < 260 && below > above ? 'bottom' : 'top');
    }
    setOpen(next);
  };
  return (
    <Popover open={open} onOpenChange={handleOpenChange}>
      <PopoverAnchor virtualRef={anchorRef} />
      <PopoverTrigger asChild>{trigger}</PopoverTrigger>
      <PopoverContent side={preferredSide} align="end" sideOffset={8} collisionPadding={{ top: topClearance, bottom: 12, left: 12, right: 12 }} data-model-picker="desktop" className="model-picker-pop">
        {open && list}
      </PopoverContent>
    </Popover>
  );
}
