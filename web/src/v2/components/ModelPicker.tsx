import { useContext, useEffect, useMemo, useRef, useState, type KeyboardEvent } from 'react';
import { AlertCircle, ArrowRight, Bot, Check, ChevronDown, Cloud, Cpu, Eye, Globe, KeyRound, Plug, Plus, Search, Server, Sparkles, Star, type LucideIcon } from 'lucide-react';
import { cn } from '../lib/utils';
import { useIsMobile } from '../lib/use-mobile';
import { Popover, PopoverAnchor, PopoverContent, PopoverTrigger } from './ui/popover';
import { Drawer, DrawerContent, DrawerDescription, DrawerTitle, DrawerTrigger } from './ui/drawer';
import { apiFetch, fetchAutoRoles, fetchInstalledModels, fetchProviders, fetchReasoningSettings, saveProjectConfig } from '../../shared/api';
import { fetchMachines } from '../../shared/machines-api';
import { fetchProviderStatus, type ProviderStatusEntry } from '../../shared/providers-api';
import { fetchCliProviders, type CliProvider } from '../../shared/cli-providers-api';
import { choiceMatchesCloudEntry, cloudChipName, cloudChoiceFor, cloudGroups, isCloudModel, type CloudGroup, type CloudModelEntry } from '../lib/cloud-models';
import { useAiAvailable } from '../data/ai-availability';
import { invalidateReasoningSettings } from '../../shared/model-reads';
import { isChatModelRow } from '../../shared/model-kind';
import { displayNamer, modelDisplayName } from '../../shared/model-display-name';
import type { InstalledModel, Project, Provider } from '../../shared/types';
import { plainError } from '../lib/errors';
import { engineHostName } from '../lib/machines-view';
import { CODEX_CLI, PICK_WORDS, activeProviderId, cliName, contextChoiceOffered, isCliSource, isKnownCliRowId, machineModels, modelSource, providerPatch, type ModelSource } from '../lib/model-pick';
import { AUTO_CHOICE, chipName, isExternalSource, modelChoice, roleChoice, sourceChoice, type ChatModelChoice } from '../lib/chat-model-choice';
import { groupModels, matchesQuery, tierModel } from '../lib/model-tiers';
import {
  buildRailProviders,
  collectUnavailableModels,
  isLocalProviderRow,
  modelSupportsEffort,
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
import { openSettingsPage } from '../shell/settings-nav';
import '../i18n/chat';
import { useT, type V2Key } from '../i18n';
import { formatCount, formatSizeGB } from '../i18n/format';

// Flat 3-column chat model picker on desktop/tablet (icon rail, single searchable model list,
// contextual thinking-level column) and stacked bottom sheet on mobile. In project chats a compact
// scope toggle ("This chat" / "Set as project default") controls where a pick saves — no stacked
// duplicate menus and no nested provider dropdown.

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

function ProviderMark({ icon, className }: { icon: string; className?: string }) {
  if (icon === 'local') return <NoeviaMark className={cn('size-4 shrink-0 text-fg-muted', className)} />;
  const Icon = MARK_ICONS[icon.toLowerCase()] ?? Cloud;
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
      .then((rows) => { if (live) setState({ models: rows.filter((m) => !m.system && !m.failed && !m.missingFile && isChatModelRow(m)), failed: false }); })
      .catch(() => { if (live) setState({ models: [], failed: true }); });
    return () => { live = false; };
  }, []);
  return state;
}

function useInstalledCatalog(): { models: InstalledModel[] | null; allInstalled: InstalledModel[] | null; failed: boolean } {
  const [state, setState] = useState<{ models: InstalledModel[] | null; allInstalled: InstalledModel[] | null; failed: boolean }>({ models: null, allInstalled: null, failed: false });
  useEffect(() => {
    let live = true;
    fetchInstalledModels()
      .then((rows) => {
        if (live) {
          setState({
            models: rows.filter((m) => !m.system && !m.failed && !m.missingFile && isChatModelRow(m)),
            allInstalled: rows,
            failed: false,
          });
        }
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
  return (
    <button
      type="button"
      role={inMenu ? 'menuitemcheckbox' : undefined}
      aria-checked={inMenu ? starred : undefined}
      aria-pressed={inMenu ? undefined : starred}
      tabIndex={-1}
      data-tap={isMobile ? undefined : 'own'}
      data-star-toggle={id}
      data-starred={starred ? 'true' : 'false'}
      aria-label={t(starred ? 'chat.model.starRemove' : 'chat.model.starAdd', { name })}
      title={t(starred ? 'chat.model.starRemove' : 'chat.model.starAdd', { name })}
      onClick={(e) => { e.stopPropagation(); onToggle(id); }}
      onKeyDown={(e) => {
        if (e.key === 'ArrowLeft') {
          const row = e.currentTarget.closest('[data-model-row-group]')?.querySelector<HTMLElement>('[role="menuitemradio"], [data-model-row]');
          if (row) { e.preventDefault(); e.stopPropagation(); row.focus(); }
        }
      }}
      className={cn(
        'model-picker-star inline-flex shrink-0 items-center justify-center rounded-sm text-fg-subtle transition-opacity duration-instant hover:text-fg focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring',
        isMobile
          ? cn('size-11 opacity-100', starred && 'text-brand')
          : cn(
            'h-6 overflow-hidden focus-visible:w-6 focus-visible:opacity-100',
            starred ? 'w-6 opacity-100 text-brand' : 'w-0 opacity-0 group-hover:w-6 group-hover:opacity-100 group-focus-within:w-6 group-focus-within:opacity-100',
          ),
      )}
    >
      <Star aria-hidden className={cn(isMobile ? 'size-4' : 'size-3.5', starred && 'fill-current')} />
    </button>
  );
}

function UnavailableRows({ items }: { items: readonly UnavailableModelItem[] }) {
  const t = useT();
  if (!items.length) return null;
  return (
    <div data-model-unavailable-group className="mt-1 flex flex-col border-t border-border pt-1">
      <p className="px-2 pb-0.5 text-xs font-medium text-fg-subtle">{t('chat.model.unavailable')}</p>
      {items.map((item) => (
        <div
          key={item.id}
          role="note"
          data-model-unavailable={item.id}
          title={`${item.name} — ${item.reason}`}
          className="flex min-w-0 items-center gap-2 rounded-md px-2 py-1 text-left opacity-70"
        >
          <ProviderMark icon={item.icon} className="opacity-70" />
          <span className="min-w-0 flex-1">
            <span className="block truncate text-sm text-fg-muted">{item.name}</span>
            <span className="flex items-center gap-1 truncate text-xs text-fg-subtle">
              <AlertCircle aria-hidden className="size-3 shrink-0" />
              <span className="truncate">{item.reason}</span>
            </span>
          </span>
        </div>
      ))}
    </div>
  );
}

function PickerList({ project, chatModel, isMobile, onDone }: { project: Project | null; chatModel?: ChatModelProp; isMobile: boolean; onDone: () => void }) {
  const t = useT();
  const perChat = !project && !!chatModel;
  const canToggleScope = !!project && !!chatModel;
  const readOnlyFree = !project && !chatModel;
  const [scope, setScope] = useState<'chat' | 'project'>(chatModel ? 'chat' : 'project');
  const effectiveScope: 'chat' | 'project' = canToggleScope ? scope : chatModel ? 'chat' : 'project';
  const useMenuRoles = effectiveScope === 'chat' && !!chatModel;

  const searchRef = useRef<HTMLInputElement>(null);
  const { models, allInstalled, failed: modelsFailed } = useInstalledCatalog();
  const { refresh } = useWorkspace();
  const [effort, setEffort] = useState<{ value: Effort; mode: string; admin: boolean } | null>(null);
  const [effortFailed, setEffortFailed] = useState(false);
  const [error, setError] = useState('');
  const [query, setQuery] = useState('');
  const [railFilter, setRailFilter] = useState<RailFilter>('all');
  const [favorites, setFavorites] = useState<string[]>(() => readFavoriteModels());
  const paramsOf = useParamsText();
  const [providers, setProviders] = useState<Provider[]>([]);
  const [providerStatus, setProviderStatus] = useState<ProviderStatusEntry[]>([]);
  const [cliProviders, setCliProviders] = useState<CliProvider[]>([]);
  const [roles, setRoles] = useState<Awaited<ReturnType<typeof fetchAutoRoles>> | null>(null);
  const [engineHost, setEngineHost] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const aiPane = useAiAvailable();
  const isAdmin = useContext(SessionContext)?.user.role === 'admin';

  // Autofocus search on desktop only so mobile does not pop the software keyboard over the sheet.
  useEffect(() => {
    if (!isMobile) searchRef.current?.focus();
  }, [isMobile]);

  useEffect(() => {
    let live = true;
    const needProviders = !!project || aiPane;
    const needStatus = aiPane && !readOnlyFree;
    const needCli = aiPane;
    if (needProviders || needStatus || needCli) {
      Promise.all([
        needProviders ? fetchProviders().catch(() => ({ providers: [] as Provider[] })) : Promise.resolve({ providers: [] as Provider[] }),
        needStatus ? fetchProviderStatus().catch(() => ({ providers: [] as ProviderStatusEntry[] })) : Promise.resolve({ providers: [] as ProviderStatusEntry[] }),
        needCli ? fetchCliProviders().catch(() => [] as CliProvider[]) : Promise.resolve([] as CliProvider[]),
      ]).then(([p, st, cli]) => {
        if (!live) return;
        setProviders(p.providers ?? []);
        setProviderStatus(st.providers ?? []);
        setCliProviders(cli);
      }).catch(() => undefined);
    }
    if (!readOnlyFree) {
      fetchAutoRoles().then((r) => { if (live) setRoles(r); }).catch(() => undefined);
      if (project && isAdmin) fetchMachines().then((r) => { if (live) setEngineHost(engineHostName(r)); }).catch(() => undefined);
    }
    return () => { live = false; };
  }, [readOnlyFree, project, aiPane, isAdmin]);

  useEffect(() => {
    let live = true;
    setEffortFailed(false);
    fetchReasoningSettings(project?.id ?? null)
      .then((s) => {
        if (!live) return;
        const raw = (project ? (project.reasoningEffort ?? 'default') : s.default) as Effort;
        setEffort({
          value: EFFORTS.some((e) => e.id === raw) ? raw : 'default',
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

  const providerId = activeProviderId(project, providers);
  const localProviderId = providers.find((p) => p.isDefault)?.id || providers.find((p) => isLocalProviderRow(p))?.id || 'default';
  const projectSource = modelSource(providers.find((p) => p.id === providerId));
  const projectAuto = !project || project.routing !== 'manual';
  const answering = [roles?.roles?.fast, roles?.roles?.smart, roles?.roles?.code];
  const offerContext = !!project && !!models && contextChoiceOffered({ source: projectSource, auto: projectAuto, project, roles: answering, installed: models });
  const otherMachines = machineModels(roles?.machineModels);

  const activeChoice = chatModel?.choice ?? null;

  const pickEffort = async (value: Effort) => {
    setError('');
    try {
      if (project && effectiveScope === 'chat' && chatModel) {
        // #4074: in "This chat" scope, write per-chat effort without mutating project defaults.
        let next: ChatModelChoice;
        if (activeChoice) {
          next = { ...activeChoice, effort: value };
        } else if (projectSource === 'local' && project.routing === 'manual' && project.model) {
          next = { routing: 'manual', model: project.model, effort: value };
        } else {
          const projProv = providers.find((x) => x.id === providerId);
          const projStatus = providerStatus.find((st) => st.id === providerId);
          const projChatSource = projProv?.chatSource || projStatus?.chatSource;
          if (projChatSource && project.routing === 'manual' && project.model) {
            next = sourceChoice(projChatSource, project.model, value);
          } else {
            next = { routing: 'auto', effort: value };
          }
        }
        chatModel.onChoose(next);
        onDone();
        return;
      }
      if (project) {
        await saveProjectConfig(project.id, { reasoningEffort: value === 'default' ? null : value });
        await refresh();
      } else {
        const r = await apiFetch('/api/reasoning-settings', { method: 'PUT', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify({ default: value }) });
        if (!r.ok) throw new Error(t('chat.model.effortAdminOnly'));
      }
      invalidateReasoningSettings();
      setEffort((e) => (e ? { ...e, value } : e));
      onDone();
    } catch (e) { setError(e instanceof Error ? e.message : t('chat.model.effortFailed')); }
  };

  const canEffort = (!!project && (effectiveScope === 'project' || !!chatModel)) || !!effort?.admin;
  const labelFor = useMemo(() => displayNamer(models?.map((m) => m.name) ?? []), [models]);
  const projectName = (isCliSource(projectSource) ? cliName(project?.provider) : null) ?? (project && project.routing === 'manual' && project.model ? labelFor(project.model) : t('chat.model.auto'));

  const handleToggleFavorite = (id: string) => {
    setFavorites((prev) => {
      const next = toggleFavoriteModel(prev, id);
      writeFavoriteModels(next);
      return next;
    });
  };

  const includeCloud = effectiveScope === 'project' ? !!project : aiPane;
  const cloud = useMemo(
    () => (includeCloud ? cloudGroups(providers, providerStatus, { projectDefault: effectiveScope === 'project' }) : []),
    [includeCloud, providers, providerStatus, effectiveScope],
  );

  const railProviders: RailProviderEntry[] = useMemo(() => buildRailProviders({
    localModels: models,
    machineModels: otherMachines,
    providers,
    providerStatus,
    cliProviders: effectiveScope === 'project' ? [] : cliProviders,
    cloud,
    includeCloud,
    includeHosted: effectiveScope === 'project',
    engineHost,
    localLabel: t('chat.model.railLocal'),
  }), [models, otherMachines, providers, providerStatus, cliProviders, cloud, includeCloud, effectiveScope, engineHost, t]);

  const unavailable = useMemo(() => collectUnavailableModels({
    allInstalled,
    providers,
    providerStatus,
    cliProviders: effectiveScope === 'project' ? [] : cliProviders,
    includeCloud,
    projectDefault: effectiveScope === 'project',
    localLabel: engineHost?.trim() || t('chat.model.railLocal'),
    labels: {
      failed: t('chat.model.unavailableFailed'),
      missing: t('chat.model.unavailableMissing'),
      notServable: t('chat.model.unavailableNotServable'),
      providerUnavailable: t('chat.model.unavailableProvider'),
      projectOnly: t('chat.model.projectChatsOnly'),
    },
  }), [allInstalled, providers, providerStatus, cliProviders, includeCloud, effectiveScope, engineHost, t]);

  // Active model/source for contextual effort column: in project scope follow the project's model, not the per-chat override.
  const activeSelectedId = useMemo(() => {
    if (effectiveScope === 'chat') {
      if (perChat) return activeChoice?.routing === 'manual' ? activeChoice.model : null;
      if (activeChoice) return activeChoice.routing === 'manual' ? activeChoice.model : null;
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
  const displayedEffortValue: Effort = project
    ? (effectiveScope === 'chat'
      ? (activeChoice?.effort ? validEffort(activeChoice.effort) : projectEffortValue)
      : projectEffortValue)
    : (effort?.value ?? 'default');
  const activeEffortOption = EFFORTS.find((e) => e.id === displayedEffortValue) ?? EFFORTS[0];
  const effortHeaderValue = t(activeEffortOption.label);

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
  const showSignInRow = unsignedIds.length > 0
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

  // Signed-in account providers (such as ChatGPT OAuth) whose models load lazily via AccountModels when focused:
  // surface a matching jump row when the person searches for that provider name from the All view.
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

  // Special provider-scoped inline panels (ChatGPT OAuth account models or hosted manual model ID input)
  // shown when filtered to that provider in project-default scope, or when already on that provider on project home.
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
        void save(providerPatch(providers, group.providerId, projectSource), true);
      } else {
        void save({ provider: group.providerId, routing: 'manual', model: entry.wireModel }, true);
      }
    }
  };

  const isCloudEntryChecked = (group: CloudGroup, entry: CloudModelEntry): boolean => {
    if (effectiveScope === 'chat') return choiceMatchesCloudEntry(activeChoice, entry);
    if (!project) return false;
    if (group.subscription) return project.provider === group.providerId;
    return project.provider === group.providerId && project.routing === 'manual' && project.model === entry.wireModel;
  };

  // Ordered shortcut map (Alt+1…Alt+9) built from the exact same flat visible list — zero drift or off-by-one.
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
    if (e.key === 'ArrowRight' && active) {
      const star = active.closest('[data-model-row-group]')?.querySelector<HTMLElement>('[data-star-toggle]');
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
    const keys = ['ArrowDown', 'ArrowUp', 'Home', 'End'];
    if (!keys.includes(e.key)) return;
    const selector = useMenuRoles ? '[role="menuitemradio"], [role="menuitem"]' : '[data-model-row], [data-subscription-signin], [data-account-search], [data-machine-model]';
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

  const openManageProviders = () => {
    onDone();
    openSettingsPage('accounts-ai');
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

  const rowBtn = cn(
    'model-picker-row-btn flex min-w-0 flex-1 items-center gap-2 rounded-md px-2 text-left outline-none focus-visible:bg-hover focus-visible:ring-2 focus-visible:ring-ring disabled:opacity-60',
    isMobile ? 'min-h-11 py-2' : 'min-h-8 py-1',
  );
  const rowWrap = 'group flex items-center gap-0.5 rounded-md hover:bg-hover focus-within:bg-hover';

  const showOtherMachines = !!project && effectiveScope === 'project' && (railFilter === 'all' || railFilter === 'local') && otherMachinesVisible.length > 0;

  const nothingMatched = !showAuto
    && !showSignInRow
    && accountSearchMatches.length === 0
    && roleList.length === 0
    && subCloudList.length === 0
    && localVisible.length === 0
    && apiCloudList.length === 0
    && !showAccountPanel
    && !showHostedPanel
    && !showOtherMachines
    && unavailableVisible.length === 0;

  const searchBox = (
    <div className="model-picker-search">
      <Search aria-hidden className="size-3.5 shrink-0 text-fg-subtle" />
      <input
        ref={searchRef}
        type="search"
        value={query}
        onChange={(e) => setQuery(e.target.value)}
        onKeyDown={(e) => {
          if (e.key === 'ArrowDown') {
            const first = e.currentTarget.closest('[data-model-picker-center]')?.querySelector<HTMLElement>('[role="menuitemradio"], [role="menuitem"], [data-model-row], [data-subscription-signin], [data-account-search], [data-machine-model]');
            if (first) { e.preventDefault(); first.focus(); }
          } else if (e.key === 'Enter' && query.trim()) {
            const first = e.currentTarget.closest('[data-model-picker-center]')?.querySelector<HTMLElement>('[role="menuitemradio"]:not([disabled]), [role="menuitem"]:not([disabled]), [data-model-row]:not([disabled]), [data-subscription-signin]:not([disabled]), [data-account-search]:not([disabled]), [data-machine-model]:not([disabled])');
            if (first) { e.preventDefault(); first.click(); }
          }
        }}
        aria-label={t('chat.model.search')}
        placeholder={t('chat.model.searchPlaceholder')}
        className={isMobile ? 'min-h-11' : undefined}
      />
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

  const scopeBar = canToggleScope ? (
    <div data-picker-scope className="model-picker-scope-bar">
      <div role="radiogroup" aria-label={t('chat.model.scopeAria')} onKeyDown={handleScopeKeyDown} className="model-picker-scope">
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
    </div>
  ) : null;

  const renderCloudRow = (g: CloudGroup, m: CloudModelEntry) => {
    const prov = providers.find((p) => p.id === g.providerId);
    const icon = providerIconKey(prov);
    const checked = isCloudEntryChecked(g, m);
    const hint = shortcutMap.get(m.id);
    const isFav = favorites.includes(m.id);
    const subNote = g.subscription === 'claude'
      ? t('chat.model.claudeNote')
      : g.subscription === 'codex'
        ? t('chat.model.codexNote')
        : g.subscription
          ? t('chat.model.cliNote', { account: m.name })
          : null;
    return (
      <div key={m.id} role={useMenuRoles ? 'none' : undefined} data-model-row-group className={rowWrap}>
        <button
          type="button"
          role={useMenuRoles ? 'menuitemradio' : undefined}
          data-model-row={!useMenuRoles ? '' : undefined}
          data-model-cloud-row={m.id}
          data-subscription-row={g.subscription ? g.providerId : undefined}
          data-fav-id={m.id}
          aria-checked={useMenuRoles ? checked : undefined}
          aria-pressed={!useMenuRoles ? checked : undefined}
          tabIndex={useMenuRoles ? (stop === m.id || firstFallbackId === m.id ? 0 : -1) : undefined}
          disabled={readOnlyFree || busy}
          onClick={() => selectCloud(g, m)}
          title={subNote ? `${m.name} — ${subNote}` : `${m.name} — ${g.label}`}
          className={rowBtn}
        >
          <ProviderMark icon={icon} />
          <span className="min-w-0 flex-1 leading-tight">
            <span className="block truncate text-sm leading-tight text-fg">{m.name}</span>
            {subNote && <span data-cli-note={g.subscription} className="block truncate text-xs leading-tight text-fg-subtle">{subNote}</span>}
          </span>
          {!g.subscription && <span className="max-w-24 shrink-0 truncate text-xs text-fg-subtle">{g.label}</span>}
          {checked && <Check data-model-check aria-hidden className="size-3.5 shrink-0 text-brand" />}
          {!isMobile && hint !== undefined && <kbd aria-hidden data-shortcut-hint={hint} className="model-picker-kbd">Alt+{hint}</kbd>}
        </button>
        <StarToggle id={m.id} name={m.name} starred={isFav} isMobile={isMobile} inMenu={useMenuRoles} onToggle={handleToggleFavorite} />
      </div>
    );
  };

  const centerBody = (
    <div data-model-picker-list-scroll className="flex min-h-0 flex-1 flex-col overflow-y-auto px-1.5 pt-1.5 pb-2">
      {perChat && (
        <div className="flex flex-wrap items-baseline gap-x-1.5 px-2 pb-1">
          <h3 className="text-xs font-semibold text-fg">{t('chat.model.sectionThisChat')}</h3>
          <p className="text-xs text-fg-subtle">{t('chat.model.thisChat')}</p>
        </div>
      )}
      {readOnlyFree && <p className="px-2 pb-1 text-xs text-fg-subtle">{t('chat.model.freeChats')}</p>}

      {models === null && !modelsFailed && <span className="px-2 py-2 text-xs text-fg-subtle">{t('chat.model.loading')}</span>}
      {modelsFailed && <p role="alert" className="px-2 py-1 text-xs text-danger">{t('chat.model.loadError')}</p>}

      <div
        role={useMenuRoles ? 'menu' : undefined}
        aria-label={useMenuRoles ? t('chat.model.title') : undefined}
        data-model-list
        onKeyDown={handleListKeyDown}
        className="flex flex-col gap-0.5"
      >
        {showAuto && (
          <div role={useMenuRoles ? 'none' : undefined} data-model-row-group className={rowWrap}>
            <button
              type="button"
              role={useMenuRoles ? 'menuitemradio' : undefined}
              data-model-row={!useMenuRoles ? '' : undefined}
              aria-checked={useMenuRoles ? (checkedAuto && stopRole === null) : undefined}
              aria-pressed={!useMenuRoles ? checkedAuto : undefined}
              tabIndex={useMenuRoles ? (autoHasTabStop ? 0 : -1) : undefined}
              disabled={readOnlyFree || busy}
              onClick={selectAuto}
              title={`${t('chat.model.auto')} — ${t('chat.model.autoHint')}`}
              className={rowBtn}
            >
              <Sparkles aria-hidden strokeWidth={1.75} className="size-4 shrink-0 text-fg-muted" />
              <span className="min-w-0 flex-1 leading-tight">
                <span className="block truncate text-sm leading-tight text-fg">{t('chat.model.auto')}</span>
                <span className="block truncate text-xs leading-tight text-fg-subtle">{t('chat.model.autoHint')}</span>
              </span>
              {checkedAuto && stopRole === null && <Check data-model-check aria-hidden className="size-3.5 shrink-0 text-brand" />}
            </button>
          </div>
        )}

        {showSignInRow && (
          <div role={useMenuRoles ? 'none' : undefined} data-model-row-group className={cn(rowWrap, isMobile ? 'my-1' : 'my-0.5')}>
            <button
              type="button"
              role={useMenuRoles ? 'menuitem' : undefined}
              data-subscription-signin=""
              tabIndex={useMenuRoles ? (autoHasTabStop && !showAuto && firstFallbackId === null ? 0 : -1) : undefined}
              onClick={openSignInProviders}
              title={`${signInTitle} — ${t('chat.model.signInAction')}`}
              className={cn(rowBtn, 'model-picker-signin-row', isMobile ? 'py-1.5' : 'py-1')}
            >
              <Sparkles aria-hidden strokeWidth={1.75} className="size-4 shrink-0 text-brand" />
              <span className="min-w-0 flex-1 line-clamp-2 text-xs leading-snug font-medium text-fg">{signInTitle}</span>
              <span className="model-picker-signin-cta inline-flex shrink-0 items-center gap-1 rounded-sm border border-border bg-popover px-1.5 py-0.5 text-xs font-semibold text-fg">
                <span>{t('chat.model.signInAction')}</span>
                <ArrowRight aria-hidden className="size-3 shrink-0 text-brand" />
              </span>
            </button>
          </div>
        )}

        {accountSearchMatches.map((p) => (
          <div key={`acct-${p.id}`} role={useMenuRoles ? 'none' : undefined} data-model-row-group className={rowWrap}>
            <button
              type="button"
              role={useMenuRoles ? 'menuitem' : undefined}
              data-account-search={p.id}
              tabIndex={useMenuRoles ? -1 : undefined}
              onClick={() => { setRailFilter(p.id); setQuery(''); }}
              title={`${p.label} — ${t('chat.model.showProviderModels')}`}
              className={rowBtn}
            >
              <ProviderMark icon={providerIconKey(p)} />
              <span className="min-w-0 flex-1 truncate text-sm text-fg">{p.label}</span>
              <span className="inline-flex shrink-0 items-center gap-1 text-xs font-medium text-brand">
                <span>{t('chat.model.showProviderModels')}</span>
                <ArrowRight aria-hidden className="size-3 shrink-0" />
              </span>
            </button>
          </div>
        ))}

        {subCloudList.length > 0 && (
          <div role="group" aria-label={t('chat.model.subscriptions')} data-model-subscriptions className="flex flex-col gap-0.5 pt-0.5">
            {subCloudList.flatMap((g) => g.models.map((m) => renderCloudRow(g, m)))}
          </div>
        )}

        {roleList.length > 0 && (
          <div role="group" aria-label={t('chat.model.roles')} data-model-roles className="flex flex-col gap-0.5 pt-1">
            <p role="none" aria-hidden className="sticky top-0 bg-popover px-2 py-0.5 text-xs font-medium text-fg-subtle">{t('chat.model.roles')}</p>
            {roleList.map((r) => (
              <div key={r.id} role={useMenuRoles ? 'none' : undefined} data-model-row-group className={rowWrap}>
                <button
                  type="button"
                  role={useMenuRoles ? 'menuitemradio' : undefined}
                  data-model-role={r.id}
                  aria-checked={useMenuRoles ? roleOn(r) : undefined}
                  tabIndex={useMenuRoles ? (stopRole === r.id ? 0 : -1) : undefined}
                  onClick={() => { chatModel?.onChoose(roleChoice(r.id, r.model)); onDone(); }}
                  title={`${t(ROLE_LABEL[r.id])} — ${labelFor(r.model)}`}
                  className={rowBtn}
                >
                  <ProviderMark icon="local" />
                  <span className="min-w-0 flex-1 leading-tight">
                    <span className="block truncate text-sm leading-tight text-fg">{t(ROLE_LABEL[r.id])}</span>
                    <span className="block truncate text-xs leading-tight text-fg-subtle">{labelFor(r.model)}</span>
                  </span>
                  {roleOn(r) && <Check data-model-check aria-hidden className="size-3.5 shrink-0 text-brand" />}
                </button>
              </div>
            ))}
          </div>
        )}

        {localVisible.map((m) => {
          const label = labelFor(m.name);
          const tiered = tierModel(m);
          const hasVision = tiered.badges.includes('vision');
          const facts = modelFacts(m, t, paramsOf(m.name));
          const checked = chosenLocalOrLegacy === m.name && !(chosenRole && roleList.some(roleOn));
          const hint = shortcutMap.get(m.name);
          const isFav = favorites.includes(m.name);
          return (
            <div key={m.name} role={useMenuRoles ? 'none' : undefined} data-model-row-group className={rowWrap}>
              <button
                type="button"
                role={useMenuRoles ? 'menuitemradio' : undefined}
                data-model-row={!useMenuRoles ? '' : undefined}
                data-fav-id={m.name}
                aria-checked={useMenuRoles ? checked : undefined}
                aria-pressed={!useMenuRoles ? checked : undefined}
                tabIndex={useMenuRoles ? (stop === m.name || firstFallbackId === m.name ? 0 : -1) : undefined}
                disabled={readOnlyFree || busy}
                onClick={() => selectLocal(m.name)}
                title={`${label} — ${facts}${hasVision ? ` · ${t('chat.model.badge.vision')}` : ''}`}
                className={rowBtn}
              >
                <ProviderMark icon="local" />
                <span className="min-w-0 flex-1">
                  <span className="block truncate text-sm text-fg">{label}</span>
                </span>
                {m.loaded && <span className="inline-flex shrink-0 items-center" title={t('chat.model.loaded')}><span aria-hidden className="size-1.5 rounded-full bg-success" /><span className="sr-only">{t('chat.model.loaded')}</span></span>}
                {hasVision && <Eye aria-hidden className="size-3.5 shrink-0 text-fg-subtle" />}
                {m.sizeGB ? <span className="shrink-0 text-xs tabular-nums text-fg-subtle">{formatSizeGB(m.sizeGB)}</span> : null}
                {checked && <Check data-model-check aria-hidden className="size-3.5 shrink-0 text-brand" />}
                {!isMobile && hint !== undefined && <kbd aria-hidden data-shortcut-hint={hint} className="model-picker-kbd">Alt+{hint}</kbd>}
              </button>
              <StarToggle id={m.name} name={label} starred={isFav} isMobile={isMobile} inMenu={useMenuRoles} onToggle={handleToggleFavorite} />
            </div>
          );
        })}

        {apiCloudList.length > 0 && (
          <div role="group" aria-label={t('chat.model.cloud')} data-model-cloud className="flex flex-col gap-0.5 pt-1">
            <p role="none" aria-hidden className="px-2 text-xs font-medium text-fg-subtle">{t('chat.model.cloud')}</p>
            <p role="none" data-cloud-note className="px-2 pb-0.5 text-xs text-fg-subtle">{t('chat.model.cloudNote')}</p>
            {apiCloudList.flatMap((g) => g.models.map((m) => renderCloudRow(g, m)))}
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
                'model-picker-row-btn mt-1 flex w-full items-center rounded-md border-t border-border px-2 text-left text-sm text-fg-muted hover:bg-hover hover:text-fg focus-visible:bg-hover',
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
        <div role="status" className="flex flex-col items-start gap-1.5 px-2 py-3 text-xs text-fg-muted">
          <span>{railFilter === 'favorites' && !q ? t('chat.model.favoritesEmpty') : t('chat.model.noMatch')}</span>
          {railFilter !== 'all' && (
            <button type="button" onClick={() => setRailFilter('all')} className={cn('model-picker-show-all text-xs font-medium text-brand hover:underline', isMobile && 'inline-flex min-h-11 items-center')}>
              {t('chat.model.showAll')}
            </button>
          )}
        </div>
      )}

      <UnavailableRows items={unavailableVisible} />

      {error && <p role="alert" className="px-2 py-1 text-xs text-danger">{error}</p>}
    </div>
  );

  const effortColumn = showEffort ? (
    <div data-effort-column className={isMobile ? 'shrink-0 border-t border-border px-3 py-2' : 'model-picker-effort'}>
      <div className={isMobile ? 'flex items-baseline justify-between gap-2 pb-1' : 'model-picker-effort-head'}>
        <span className="shrink-0 whitespace-nowrap text-xs font-medium text-fg-muted">{t('chat.model.thinkingLevel')}</span>
        <span className="shrink-0 whitespace-nowrap text-right text-xs text-fg-subtle">{effortHeaderValue}</span>
      </div>
      <div className={cn('flex flex-col gap-1', isMobile ? '' : 'p-2')}>
        {project ? (
          <div className="px-1 pb-0.5">
            {project.name && <p className="truncate text-xs font-semibold text-fg" title={project.name}>{project.name}</p>}
            <p className="text-xs leading-snug text-fg-subtle">
              {canToggleScope
                ? `${effectiveScope === 'chat' ? t('chat.model.sectionThisChat') : t('chat.model.sectionProject')} · ${t('chat.model.effort')}`
                : t('chat.model.effort')}
            </p>
          </div>
        ) : (
          <div className="px-1 pb-0.5">
            <h3 className="text-xs font-semibold text-fg">{t('chat.model.sectionEveryChat')}</h3>
            <p className="text-xs leading-snug text-fg-subtle">{t('chat.model.effortDefault')}</p>
            {effort && !effort.admin && <p className="pt-0.5 text-xs text-fg-muted">{t('chat.model.effortAdminOnly')}</p>}
          </div>
        )}
        <div className={isMobile ? 'grid grid-cols-3 gap-1' : 'flex flex-col gap-0.5'}>
          {EFFORTS.map((e) => {
            const active = displayedEffortValue === e.id;
            return (
              <button
                key={e.id}
                type="button"
                data-effort-option={e.id}
                aria-pressed={active}
                disabled={!canEffort}
                title={t(e.hint)}
                onClick={() => void pickEffort(e.id)}
                className={cn(
                  'model-picker-effort-btn flex items-center justify-between gap-1.5 rounded-md px-2 text-left text-sm outline-none focus-visible:ring-2 focus-visible:ring-ring disabled:text-fg-subtle disabled:opacity-60',
                  isMobile ? 'min-h-11 justify-center px-1.5 text-center' : 'min-h-8 py-1',
                  active ? 'bg-selected font-medium text-fg' : 'text-fg-muted hover:bg-hover hover:text-fg disabled:hover:bg-transparent',
                )}
              >
                <span className="truncate">{t(e.label)}</span>
                {active && <Check aria-hidden className="size-3.5 shrink-0 text-brand" />}
              </button>
            );
          })}
        </div>
        {effortFailed && <p role="alert" className="px-1 py-1 text-xs text-danger">{t('chat.model.effortLoadError')}</p>}
      </div>
    </div>
  ) : null;

  if (isMobile) {
    return (
      <div onKeyDown={handleContainerKeyDown} className="flex min-h-0 flex-1 flex-col overflow-hidden">
        <div role="toolbar" aria-label={t('chat.model.railAria')} data-provider-rail className="model-picker-chips">
          <button
            type="button"
            data-rail-item="all"
            aria-pressed={railFilter === 'all'}
            onClick={() => setRailFilter('all')}
            className={cn('inline-flex min-h-11 shrink-0 items-center gap-1 rounded-full px-3.5 text-xs font-medium', railFilter === 'all' ? 'bg-selected text-fg' : 'bg-field text-fg-muted')}
          >
            {t('chat.model.railAll')}
          </button>
          <button
            type="button"
            data-rail-item="favorites"
            aria-pressed={railFilter === 'favorites'}
            aria-label={t('chat.model.favorites')}
            onClick={() => toggleRail('favorites')}
            className={cn('inline-flex min-h-11 shrink-0 items-center gap-1 rounded-full px-3.5 text-xs font-medium', railFilter === 'favorites' ? 'bg-selected text-fg' : 'bg-field text-fg-muted')}
          >
            <Star aria-hidden className={cn('size-3.5', railFilter === 'favorites' && 'fill-current')} />
            <span>{t('chat.model.favorites')}</span>
          </button>
          {railProviders.map((entry) => {
            const selected = railFilter === entry.id;
            return (
              <button
                key={entry.id}
                type="button"
                data-rail-item={entry.id}
                aria-pressed={selected}
                onClick={() => toggleRail(entry.id)}
                className={cn('inline-flex min-h-11 shrink-0 items-center gap-1.5 rounded-full px-3.5 text-xs font-medium', selected ? 'bg-selected text-fg' : 'bg-field text-fg-muted')}
              >
                <ProviderMark icon={entry.icon} className="size-3.5" />
                <span className="max-w-28 truncate">{entry.label}</span>
              </button>
            );
          })}
          <button
            type="button"
            data-rail-add
            aria-label={t('chat.model.railAdd')}
            title={t('chat.model.railAdd')}
            onClick={openManageProviders}
            className="inline-flex size-11 shrink-0 items-center justify-center rounded-full bg-field text-fg-muted hover:text-fg"
          >
            <Plus aria-hidden className="size-4" />
          </button>
        </div>
        <div className="model-picker-mobile-scroll">
          <div data-model-picker-center className="flex min-h-0 flex-1 flex-col overflow-hidden">
            {searchBox}
            {scopeBar}
            {centerBody}
          </div>
          {effortColumn}
        </div>
      </div>
    );
  }

  return (
    <div onKeyDown={handleContainerKeyDown} data-no-effort={!showEffort ? 'true' : undefined} className="model-picker-grid">
      <div role="toolbar" aria-label={t('chat.model.railAria')} data-provider-rail className="model-picker-rail">
        <button
          type="button"
          data-rail-item="favorites"
          aria-pressed={railFilter === 'favorites'}
          aria-label={t('chat.model.favorites')}
          title={t('chat.model.favorites')}
          onClick={() => toggleRail('favorites')}
          className="model-picker-rail-btn"
        >
          <Star aria-hidden className={cn('size-4', railFilter === 'favorites' && 'fill-current')} />
        </button>
        <div aria-hidden className="my-1 h-px w-6 shrink-0 bg-border" />
        <div className="model-picker-rail-list">
          {railProviders.map((entry) => (
            <button
              key={entry.id}
              type="button"
              data-rail-item={entry.id}
              aria-pressed={railFilter === entry.id}
              aria-label={entry.label}
              title={entry.reason ? `${entry.label} — ${entry.reason}` : entry.label}
              onClick={() => toggleRail(entry.id)}
              className="model-picker-rail-btn"
            >
              {entry.kind === 'local'
                ? <NoeviaMark className="size-4" />
                : <span aria-hidden className="model-picker-monogram">{monogramFor(entry.label)}</span>}
            </button>
          ))}
        </div>
        <div className="model-picker-rail-foot">
          <button
            type="button"
            data-rail-add
            aria-label={t('chat.model.railAdd')}
            title={t('chat.model.railAdd')}
            onClick={openManageProviders}
            className="model-picker-rail-btn"
          >
            <Plus aria-hidden className="size-4" />
          </button>
        </div>
      </div>
      <div data-model-picker-center className="model-picker-center">
        {searchBox}
        {scopeBar}
        {centerBody}
      </div>
      {effortColumn}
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
          ? (cliName(shown.model) ?? cliName(shown.source.slice('cli:'.length)))
          : cliName(legacyCliRow))
      : null)
    : (project?.provider && isKnownCliRowId(project.provider) ? cliName(project.provider) : null);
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
      <Drawer open={open} onOpenChange={setOpen}>
        <DrawerTrigger asChild>{trigger}</DrawerTrigger>
        <DrawerContent data-model-picker="mobile" className="model-picker-sheet">
          <DrawerTitle className="model-picker-sheet-title">{t('chat.model.title')}</DrawerTitle>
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
      const topPad = Math.max(64, topChromeBottom() + 8);
      setTopClearance(topPad);
      const above = r.top - topPad - 8;
      const below = window.innerHeight - r.bottom - 20;
      setPreferredSide(above < 280 && below > above ? 'bottom' : 'top');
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
