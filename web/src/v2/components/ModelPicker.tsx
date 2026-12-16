import { useContext, useEffect, useId, useMemo, useRef, useState, type KeyboardEvent } from 'react';
import { AlertCircle, Bot, Check, ChevronDown, Cloud, Cpu, Eye, Globe, KeyRound, Plug, Plus, Search, Server, Sparkles, Star, type LucideIcon } from 'lucide-react';
import { cn } from '../lib/utils';
import { useIsMobile } from '../lib/use-mobile';
import { Popover, PopoverAnchor, PopoverContent, PopoverTrigger } from './ui/popover';
import { Drawer, DrawerContent, DrawerDescription, DrawerTitle, DrawerTrigger } from './ui/drawer';
import { apiFetch, fetchAutoRoles, fetchInstalledModels, fetchProviders, fetchReasoningSettings, saveProjectConfig } from '../../shared/api';
import { fetchMachines } from '../../shared/machines-api';
import { fetchProviderStatus, type ProviderStatusEntry } from '../../shared/providers-api';
import { fetchCliProviders, type CliProvider } from '../../shared/cli-providers-api';
import { cloudChipName, cloudGroups, isCloudModel, type CloudGroup } from '../lib/cloud-models';
import { useAiAvailable } from '../data/ai-availability';
import { invalidateReasoningSettings } from '../../shared/model-reads';
import { isChatModelRow } from '../../shared/model-kind';
import { displayNamer, modelDisplayName } from '../../shared/model-display-name';
import type { InstalledModel, Project, Provider } from '../../shared/types';
import { plainError } from '../lib/errors';
import { engineHostName } from '../lib/machines-view';
import { PICK_WORDS, activeProviderId, cliName, contextChoiceOffered, isCliSource, machineModels, modelSource, providerPatch, type ModelSource } from '../lib/model-pick';
import { AUTO_CHOICE, chipName, modelChoice, roleChoice, type ChatModelChoice } from '../lib/chat-model-choice';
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
  writeFavoriteModels,
  type RailFilter,
  type RailProviderEntry,
  type UnavailableModelItem,
} from '../lib/model-picker-state';
import { AccountModels, ContextChoice, HostedModel, MachineModelRows, ProviderChoice } from './ModelSources';
import { useParamsText } from './ModelTierRows';
import { NoeviaMark } from './NoeviaMark';
import { SessionContext } from '../data/session';
import { useWorkspace } from '../data/workspace';
import { openSettingsPage } from '../shell/settings-nav';
import '../i18n/chat';
import { useT, type V2Key } from '../i18n';
import { formatCount, formatSizeGB } from '../i18n/format';

// Compact 3-column chat model picker on desktop (icon rail, searchable single-line model list,
// contextual thinking-level column) and stacked bottom sheet on mobile. Preserves per-chat vs
// default scope, project provider/context controls, favourites, and unavailable model reasons.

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

/** The model choice of one chat (#223): what it holds now, and how a pick is stored. A free chat with no choice reads as Auto; a project chat with none follows its
 *  project, so nothing is ticked for it, and `onClear` (project chats) gives the choice back to the project. */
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

function ChatModelRows({
  models,
  roles = null,
  cloud = [],
  providers = [],
  unavailable = [],
  favorites,
  onToggleFavorite,
  railFilter,
  onClearFilter,
  choice,
  inherits = false,
  projectName,
  query = '',
  isMobile,
  shortcutMap,
  onChoose,
  onClear,
}: {
  models: InstalledModel[] | null;
  roles?: object | null;
  cloud?: CloudGroup[];
  providers?: Provider[];
  unavailable?: readonly UnavailableModelItem[];
  favorites: readonly string[];
  onToggleFavorite: (id: string) => void;
  railFilter: RailFilter;
  onClearFilter: () => void;
  choice: ChatModelChoice | null;
  inherits?: boolean;
  projectName?: string;
  query?: string;
  isMobile: boolean;
  shortcutMap: Map<string, number>;
  onChoose: (choice: ChatModelChoice) => void;
  onClear?: () => void;
}) {
  const t = useT();
  const paramsOf = useParamsText();
  const q = query.trim().toLowerCase();
  const labelFor = useMemo(() => displayNamer(models?.map((m) => m.name) ?? []), [models]);
  const chosen = choice?.routing === 'manual' ? choice.model : null;
  const chosenRole = choice?.routing === 'manual' ? choice.role ?? null : null;
  const checkedAuto = choice ? chosen === null : !inherits;

  const showAuto = (railFilter === 'all' || railFilter === 'local') && (!q || t('chat.model.auto').toLowerCase().includes(q) || t('chat.model.autoHint').toLowerCase().includes(q));
  const roleList = (railFilter === 'all' || railFilter === 'local')
    ? roleRows(roles, models).filter((r) => !q || `${t(ROLE_LABEL[r.id])} ${r.model} ${labelFor(r.model)}`.toLowerCase().includes(q))
    : [];
  const roleOn = (r: { id: string; model: string }) => chosenRole === r.id && chosen === r.model;
  const stopRole = roleList.find(roleOn)?.id ?? null;

  const localVisible = useMemo(() => {
    if (!models) return [];
    if (railFilter !== 'all' && railFilter !== 'local' && railFilter !== 'favorites') return [];
    return groupModels(models).flatMap((g) => g.rows.map((r) => r.model)).filter((m) => {
      if (railFilter === 'favorites' && !favorites.includes(m.name)) return false;
      const tiered = tierModel(m);
      if (tiered.tier === 'system' && !q && chosen !== m.name) return false;
      return matchesQuery(m, labelFor(m.name), query);
    });
  }, [models, railFilter, favorites, q, chosen, labelFor, query]);

  const cloudList = useMemo(() => {
    if (railFilter === 'local') return [];
    return cloud
      .filter((g) => railFilter === 'all' || railFilter === 'favorites' || railFilter === g.providerId)
      .map((g) => ({
        ...g,
        models: g.models.filter((m) => {
          if (railFilter === 'favorites' && !favorites.includes(m.id)) return false;
          return !q || `${m.name} ${g.label}`.toLowerCase().includes(q);
        }),
      }))
      .filter((g) => g.models.length > 0);
  }, [cloud, railFilter, favorites, q]);

  const unavailableVisible = useMemo(() => {
    if (railFilter === 'favorites') return [];
    return unavailable.filter((u) => {
      if (railFilter !== 'all' && u.providerId !== railFilter) return false;
      return !q || `${u.name} ${u.providerLabel} ${u.reason}`.toLowerCase().includes(q);
    });
  }, [unavailable, railFilter, q]);

  const cloudOn = chosen !== null && isCloudModel(chosen);
  const stop = stopRole === null && chosen !== null && (localVisible.some((m) => m.name === chosen) || (cloudOn && cloudList.some((g) => g.models.some((m) => m.id === chosen)))) ? chosen : null;
  const autoHasTabStop = stop === null && stopRole === null;

  const onKeyDown = (e: KeyboardEvent<HTMLDivElement>) => {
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
        onToggleFavorite(favId);
        return;
      }
    }
    const keys = ['ArrowDown', 'ArrowUp', 'Home', 'End'];
    if (!keys.includes(e.key)) return;
    const items = Array.from(e.currentTarget.querySelectorAll<HTMLElement>('[role="menuitemradio"], [role="menuitem"]'));
    const rowEl = active?.closest('[data-model-row-group]')?.querySelector<HTMLElement>('[role="menuitemradio"], [role="menuitem"]') ?? active;
    const at = items.indexOf(rowEl as HTMLElement);
    if (!items.length) return;
    e.preventDefault();
    const next = e.key === 'Home' ? 0 : e.key === 'End' ? items.length - 1 : e.key === 'ArrowDown' ? (at + 1) % items.length : (at <= 0 ? items.length - 1 : at - 1);
    items[next].focus();
  };

  const rowBtn = cn(
    'model-picker-row-btn flex min-w-0 flex-1 items-center gap-2 rounded-md px-2 text-left outline-none focus-visible:bg-hover focus-visible:ring-2 focus-visible:ring-ring',
    isMobile ? 'min-h-11 py-2' : 'min-h-8 py-1',
  );
  const rowWrap = 'group flex items-center gap-0.5 rounded-md hover:bg-hover focus-within:bg-hover';
  const nothingMatched = !showAuto && roleList.length === 0 && localVisible.length === 0 && cloudList.length === 0 && unavailableVisible.length === 0;
  const firstFallbackId = !showAuto && autoHasTabStop ? (localVisible[0]?.name ?? cloudList[0]?.models[0]?.id ?? null) : null;

  return (
    <>
    <div role="menu" aria-label={t('chat.model.title')} data-model-list onKeyDown={onKeyDown} className="flex flex-col gap-0.5">
      {showAuto && (
        <div role="none" data-model-row-group className={rowWrap}>
          <button
            type="button"
            role="menuitemradio"
            aria-checked={checkedAuto && stopRole === null}
            tabIndex={autoHasTabStop ? 0 : -1}
            onClick={() => onChoose(AUTO_CHOICE)}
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

      {roleList.length > 0 && (
        <div role="group" aria-label={t('chat.model.roles')} data-model-roles className="flex flex-col gap-0.5 pt-1">
          <p role="none" aria-hidden className="sticky top-0 bg-popover px-2 py-0.5 text-xs font-medium text-fg-subtle">{t('chat.model.roles')}</p>
          {roleList.map((r) => (
            <div key={r.id} role="none" data-model-row-group className={rowWrap}>
              <button
                type="button"
                role="menuitemradio"
                data-model-role={r.id}
                aria-checked={roleOn(r)}
                tabIndex={stopRole === r.id ? 0 : -1}
                onClick={() => onChoose(roleChoice(r.id, r.model))}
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
        const checked = chosen === m.name && !(chosenRole && roleList.some(roleOn));
        const hint = shortcutMap.get(m.name);
        const isFav = favorites.includes(m.name);
        return (
          <div key={m.name} role="none" data-model-row-group className={rowWrap}>
            <button
              type="button"
              role="menuitemradio"
              data-fav-id={m.name}
              aria-checked={checked}
              tabIndex={stop === m.name || firstFallbackId === m.name ? 0 : -1}
              onClick={() => onChoose(modelChoice(m.name))}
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
              {!isMobile && hint !== undefined && <kbd aria-hidden data-shortcut-hint={hint} className="model-picker-kbd">⌘{hint}</kbd>}
            </button>
            <StarToggle id={m.name} name={label} starred={isFav} isMobile={isMobile} inMenu onToggle={onToggleFavorite} />
          </div>
        );
      })}

      {cloudList.length > 0 && (
        <div role="group" aria-label={t('chat.model.cloud')} data-model-cloud className="flex flex-col gap-0.5 pt-1">
          <p role="none" aria-hidden className="px-2 text-xs font-medium text-fg-subtle">{t('chat.model.cloud')}</p>
          <p role="none" data-cloud-note className="px-2 pb-0.5 text-xs text-fg-subtle">{t('chat.model.cloudNote')}</p>
          {cloudList.some((g) => g.subscription === 'claude') && <p role="none" data-cli-note="claude" className="px-2 pb-0.5 text-xs text-fg-subtle">{t('chat.model.claudeNote')}</p>}
          {cloudList.some((g) => g.subscription === 'codex') && <p role="none" data-cli-note="codex" className="px-2 pb-0.5 text-xs text-fg-subtle">{t('chat.model.codexNote')}</p>}
          {cloudList.flatMap((g) => {
            const prov = providers.find((p) => p.id === g.providerId);
            const icon = providerIconKey(prov);
            return g.models.map((m) => {
              const checked = chosen === m.id;
              const hint = shortcutMap.get(m.id);
              const isFav = favorites.includes(m.id);
              return (
                <div key={m.id} role="none" data-model-row-group className={rowWrap}>
                  <button
                    type="button"
                    role="menuitemradio"
                    data-model-cloud-row={m.id}
                    data-fav-id={m.id}
                    aria-checked={checked}
                    tabIndex={stop === m.id || firstFallbackId === m.id ? 0 : -1}
                    onClick={() => onChoose(modelChoice(m.id))}
                    title={`${m.name} — ${g.label}`}
                    className={rowBtn}
                  >
                    <ProviderMark icon={icon} />
                    <span className="min-w-0 flex-1">
                      <span className="block truncate text-sm text-fg">{m.name}</span>
                    </span>
                    <span className="max-w-24 shrink-0 truncate text-xs text-fg-subtle">{g.label}</span>
                    {checked && <Check data-model-check aria-hidden className="size-3.5 shrink-0 text-brand" />}
                    {!isMobile && hint !== undefined && <kbd aria-hidden data-shortcut-hint={hint} className="model-picker-kbd">⌘{hint}</kbd>}
                  </button>
                  <StarToggle id={m.id} name={m.name} starred={isFav} isMobile={isMobile} inMenu onToggle={onToggleFavorite} />
                </div>
              );
            });
          })}
        </div>
      )}

      {onClear && choice && (
        <div role="none" data-model-row-group>
          <button
            type="button"
            role="menuitem"
            tabIndex={-1}
            onClick={onClear}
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

    {nothingMatched && (
      <div role="status" className="flex flex-col items-start gap-1.5 px-2 py-3 text-xs text-fg-muted">
        <span>{railFilter === 'favorites' && !q ? t('chat.model.favoritesEmpty') : t('chat.model.noMatch')}</span>
        {railFilter !== 'all' && (
          <button type="button" onClick={onClearFilter} className={cn('text-xs font-medium text-brand hover:underline', isMobile && 'inline-flex min-h-11 items-center')}>
            {t('chat.model.showAll')}
          </button>
        )}
      </div>
    )}

    <UnavailableRows items={unavailableVisible} />
    </>
  );
}

function PickerList({ project, chatModel, isMobile, onDone }: { project: Project | null; chatModel?: ChatModelProp; isMobile: boolean; onDone: () => void }) {
  const t = useT();
  const perChat = !project && !!chatModel;
  const override = !!project && !!chatModel;
  const sectionId = useId();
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
  const [cloud, setCloud] = useState<CloudGroup[]>([]);
  const isAdmin = useContext(SessionContext)?.user.role === 'admin';

  // Autofocus search on desktop only so mobile does not pop the software keyboard over the sheet.
  useEffect(() => {
    if (!isMobile) searchRef.current?.focus();
  }, [isMobile]);

  useEffect(() => {
    if (project || !perChat || !aiPane) return;
    let live = true;
    Promise.all([fetchProviders(), fetchProviderStatus(), fetchCliProviders().catch(() => [] as CliProvider[])])
      .then(([p, st, cli]) => {
        if (!live) return;
        const provRows = p.providers ?? [];
        const statusRows = st.providers ?? [];
        setProviders(provRows);
        setProviderStatus(statusRows);
        setCliProviders(cli);
        setCloud(cloudGroups(provRows, statusRows));
      })
      .catch(() => undefined);
    return () => { live = false; };
  }, [project, perChat, aiPane]);

  useEffect(() => {
    if (project || !perChat) return;
    let live = true;
    fetchAutoRoles().then((r) => { if (live) setRoles(r); }).catch(() => undefined);
    return () => { live = false; };
  }, [project, perChat]);

  useEffect(() => {
    if (!project) return;
    let live = true;
    Promise.all([
      fetchProviders().catch(() => ({ providers: [] as Provider[] })),
      aiPane ? fetchProviderStatus().catch(() => ({ providers: [] as ProviderStatusEntry[] })) : Promise.resolve({ providers: [] as ProviderStatusEntry[] }),
      aiPane ? fetchCliProviders().catch(() => [] as CliProvider[]) : Promise.resolve([] as CliProvider[]),
    ]).then(([p, st, cli]) => {
      if (!live) return;
      const provRows = p.providers ?? [];
      const statusRows = st.providers ?? [];
      setProviders(provRows);
      setProviderStatus(statusRows);
      setCliProviders(cli);
      if (override && aiPane) setCloud(cloudGroups(provRows, statusRows));
    }).catch(() => undefined);
    fetchAutoRoles().then((r) => { if (live) setRoles(r); }).catch(() => undefined);
    if (isAdmin) fetchMachines().then((r) => { if (live) setEngineHost(engineHostName(r)); }).catch(() => undefined);
    return () => { live = false; };
  }, [project, override, isAdmin, aiPane]);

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

  const auto = perChat ? chatModel.choice?.routing !== 'manual' : !project || project.routing !== 'manual';

  const save = async (patch: Parameters<typeof saveProjectConfig>[1], close: boolean) => {
    if (!project || busy) return;
    setError(''); setBusy(true);
    try {
      await saveProjectConfig(project.id, patch);
      await refresh();
      if (close) onDone();
    } catch (e) { setError(plainError(e, PICK_WORDS.failed)); } finally { setBusy(false); }
  };
  const pickModel = (model: string | null) => save(model ? { routing: 'manual', model } : { routing: 'auto', model: null }, true);
  const providerId = activeProviderId(project, providers);
  const source = modelSource(providers.find((p) => p.id === providerId));
  const answering = [roles?.roles?.fast, roles?.roles?.smart, roles?.roles?.code];
  const offerContext = !!project && !!models && contextChoiceOffered({ source, auto, project, roles: answering, installed: models });
  const otherMachines = machineModels(roles?.machineModels);

  const pickEffort = async (value: Effort) => {
    setError('');
    try {
      if (project) { await saveProjectConfig(project.id, { reasoningEffort: value === 'default' ? null : value }); await refresh(); }
      else {
        const r = await apiFetch('/api/reasoning-settings', { method: 'PUT', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify({ default: value }) });
        if (!r.ok) throw new Error(t('chat.model.effortAdminOnly'));
      }
      invalidateReasoningSettings();
      setEffort((e) => (e ? { ...e, value } : e));
      onDone();
    } catch (e) { setError(e instanceof Error ? e.message : t('chat.model.effortFailed')); }
  };

  const canEffort = !!project || !!effort?.admin;
  const labelFor = displayNamer(models?.map((m) => m.name) ?? []);
  const projectName = cliName(project?.provider) ?? (project && project.routing === 'manual' && project.model ? labelFor(project.model) : t('chat.model.auto'));

  const handleToggleFavorite = (id: string) => {
    setFavorites((prev) => {
      const next = toggleFavoriteModel(prev, id);
      writeFavoriteModels(next);
      return next;
    });
  };

  const includeCloud = perChat || override ? aiPane : !!project;
  const railProviders: RailProviderEntry[] = useMemo(() => buildRailProviders({
    localModels: models,
    machineModels: otherMachines,
    providers,
    providerStatus,
    cliProviders: project && !override ? [] : cliProviders,
    cloud,
    includeCloud,
    includeHosted: !!project && !override,
    engineHost,
    localLabel: t('chat.model.railLocal'),
  }), [models, otherMachines, providers, providerStatus, cliProviders, cloud, includeCloud, project, override, engineHost, t]);

  const unavailable = useMemo(() => collectUnavailableModels({
    allInstalled,
    providers,
    providerStatus,
    cliProviders,
    includeCloud: (perChat || override) && aiPane,
    localLabel: engineHost?.trim() || t('chat.model.railLocal'),
    labels: {
      failed: t('chat.model.unavailableFailed'),
      missing: t('chat.model.unavailableMissing'),
      notServable: t('chat.model.unavailableNotServable'),
      providerUnavailable: t('chat.model.unavailableProvider'),
      projectOnly: t('chat.model.projectChatsOnly'),
    },
  }), [allInstalled, providers, providerStatus, cliProviders, perChat, override, aiPane, engineHost, t]);

  const activeSelectedId = useMemo(() => {
    if (perChat) return chatModel.choice?.routing === 'manual' ? chatModel.choice.model : null;
    if (override && chatModel.choice) return chatModel.choice.routing === 'manual' ? chatModel.choice.model : null;
    return project && project.routing === 'manual' && project.model ? project.model : null;
  }, [perChat, override, chatModel, project]);

  const overrideSource: ModelSource = useMemo(() => {
    if (!override || !chatModel.choice) return source;
    if (chatModel.choice.routing === 'manual' && isCloudModel(chatModel.choice.model)) {
      const rest = chatModel.choice.model.slice('provider:'.length);
      const slash = rest.indexOf('/');
      const rowId = slash > 0 ? rest.slice(0, slash) : rest;
      return modelSource(providers.find((p) => p.id === rowId));
    }
    return 'local';
  }, [override, chatModel, source, providers]);

  const showEffort = useMemo(() => modelSupportsEffort({
    source: perChat ? 'local' : overrideSource,
    selectedModelId: activeSelectedId,
    models,
    providers,
    activeProviderId: providerId,
    reasoningMode: effort?.mode ?? null,
  }), [perChat, overrideSource, activeSelectedId, models, providers, providerId, effort]);

  const activeListed = !activeSelectedId || isCloudModel(activeSelectedId) || (models?.some((m) => m.name === activeSelectedId) ?? false);
  const activeModelShortName = !activeListed
    ? ''
    : activeSelectedId
      ? (isCloudModel(activeSelectedId) ? cloudChipName(activeSelectedId) : labelFor(activeSelectedId))
      : t('chat.model.auto');
  const effortScopeLabel = override ? (project?.name || t('chat.model.sectionProject')) : activeModelShortName;

  // Build ordered shortcut map (⌘1…⌘9) for visible selectable models in the center list.
  const { shortcutTargets, shortcutMap } = useMemo(() => {
    const targets: ShortcutTarget[] = [];
    const q = query.trim().toLowerCase();
    if (perChat || override) {
      if (models && (railFilter === 'all' || railFilter === 'local' || railFilter === 'favorites')) {
        for (const m of groupModels(models).flatMap((g) => g.rows.map((r) => r.model))) {
          if (railFilter === 'favorites' && !favorites.includes(m.name)) continue;
          const tiered = tierModel(m);
          if (tiered.tier === 'system' && !q && activeSelectedId !== m.name) continue;
          if (!matchesQuery(m, labelFor(m.name), query)) continue;
          targets.push({ id: m.name, select: () => { chatModel?.onChoose(modelChoice(m.name)); onDone(); } });
        }
      }
      if ((perChat || override) && railFilter !== 'local') {
        for (const g of cloud) {
          if (railFilter !== 'all' && railFilter !== 'favorites' && railFilter !== g.providerId) continue;
          for (const m of g.models) {
            if (railFilter === 'favorites' && !favorites.includes(m.id)) continue;
            if (q && !`${m.name} ${g.label}`.toLowerCase().includes(q)) continue;
            targets.push({ id: m.id, select: () => { chatModel?.onChoose(modelChoice(m.id)); onDone(); } });
          }
        }
      }
    } else if (project && source === 'local' && models) {
      for (const m of models) {
        if (railFilter === 'favorites' && !favorites.includes(m.name)) continue;
        const tiered = tierModel(m);
        if (tiered.tier === 'system' && !q && project.model !== m.name) continue;
        if (!matchesQuery(m, labelFor(m.name), query)) continue;
        targets.push({ id: m.name, select: () => void pickModel(m.name) });
      }
    }
    const map = new Map<string, number>();
    targets.slice(0, 9).forEach((item, idx) => map.set(item.id, idx + 1));
    return { shortcutTargets: targets.slice(0, 9), shortcutMap: map };
  }, [perChat, override, project, source, models, cloud, railFilter, favorites, query, activeSelectedId, labelFor, chatModel]);

  const handleContainerKeyDown = (e: KeyboardEvent<HTMLDivElement>) => {
    if ((e.metaKey || e.ctrlKey) && !e.altKey && !e.shiftKey && /^[1-9]$/.test(e.key)) {
      const target = shortcutTargets[Number(e.key) - 1];
      if (target) {
        e.preventDefault();
        target.select();
      }
    }
  };

  const localProviderId = providers.find((p) => p.isDefault)?.id || providers.find((p) => isLocalProviderRow(p))?.id || 'default';
  const activeProjectRailId = source === 'local' ? 'local' : providerId;
  const isRailSelected = (entryId: string) => (project && !override
    ? railFilter !== 'favorites' && activeProjectRailId === entryId
    : railFilter === entryId);

  const toggleRail = (id: RailFilter) => {
    if (project && !override) {
      if (id === 'favorites') {
        setRailFilter((cur) => (cur === 'favorites' ? 'all' : 'favorites'));
        return;
      }
      if (id === 'all') {
        setRailFilter('all');
        return;
      }
      if (id === 'local') {
        setRailFilter('all');
        if (source !== 'local') {
          void save(providerPatch(providers, localProviderId, source), false);
        }
        return;
      }
      const targetProv = providers.find((p) => p.id === id);
      if (targetProv) {
        setRailFilter('all');
        if (id !== providerId) {
          void save(providerPatch(providers, id, source), false);
        }
        return;
      }
    }
    setRailFilter((cur) => (cur === id ? 'all' : id));
  };

  const openManageProviders = () => {
    onDone();
    openSettingsPage('accounts-ai');
  };

  const filteredProjectLocal = useMemo(() => {
    if (!models) return [];
    const q = query.trim().toLowerCase();
    return models.filter((m) => {
      if (railFilter === 'favorites' && !favorites.includes(m.name)) return false;
      const tiered = tierModel(m);
      if (tiered.tier === 'system' && !q && project?.model !== m.name) return false;
      return matchesQuery(m, labelFor(m.name), query);
    });
  }, [models, railFilter, favorites, query, project, labelFor]);

  const projectLocalUnavailable = useMemo(() => {
    const q = query.trim().toLowerCase();
    return unavailable.filter((u) => u.providerId === 'local' && (!q || `${u.name} ${u.reason}`.toLowerCase().includes(q)));
  }, [unavailable, query]);

  const rowBtn = cn(
    'model-picker-row-btn flex min-w-0 flex-1 items-center gap-2 rounded-md px-2 text-left outline-none focus-visible:bg-hover disabled:opacity-60',
    isMobile ? 'min-h-11 py-2' : 'min-h-8 py-1',
  );

  const projectControls = (
    <div className="flex flex-col gap-0.5">
      {!project && !perChat && <p className="px-2 pb-1 text-xs text-fg-subtle">{t('chat.model.freeChats')}</p>}
      {project && <ProviderChoice providers={providers} value={providerId} busy={busy} engineHost={engineHost} onPick={(id) => void save(providerPatch(providers, id, source), false)} />}
      {project && isCliSource(source) && <p data-cli-note={source} className="px-2 pb-1.5 text-xs text-fg-muted">{source === 'codex' ? t('chat.model.codexNote') : t('chat.model.claudeNote')}</p>}
      {!perChat && (!query.trim() || t('chat.model.auto').toLowerCase().includes(query.trim().toLowerCase()) || t('chat.model.autoHint').toLowerCase().includes(query.trim().toLowerCase())) && (
        <button
          type="button"
          data-model-row
          disabled={!project || busy}
          onClick={() => void pickModel(null)}
          title={`${t('chat.model.auto')} — ${t('chat.model.autoHint')}`}
          className={cn(rowBtn, 'w-full hover:bg-hover disabled:hover:bg-transparent')}
        >
          <Sparkles aria-hidden strokeWidth={1.75} className="size-4 shrink-0 text-fg-muted" />
          <span className="min-w-0 flex-1">
            <span className="block truncate text-sm text-fg">{t('chat.model.auto')}</span>
            <span className="block truncate text-xs text-fg-subtle">{t('chat.model.autoHint')}</span>
          </span>
          {auto && <Check data-model-check aria-hidden className="size-3.5 shrink-0 text-brand" />}
        </button>
      )}
      {project && source === 'chatgpt' && <AccountModels key={providerId} project={project} busy={busy} onPick={(m) => void save({ routing: 'manual', model: m }, true)} />}
      {project && source === 'hosted' && <HostedModel key={providerId} project={project} busy={busy} onSet={(m) => void save({ routing: 'manual', model: m }, true)} />}
      {source === 'local' && models === null && !modelsFailed && <span className="px-2 py-2 text-xs text-fg-subtle">{t('chat.model.loading')}</span>}
      {source === 'local' && modelsFailed && <p role="alert" className="px-2 py-1 text-xs text-danger">{t('chat.model.loadError')}</p>}
      {!perChat && source === 'local' && models && filteredProjectLocal.map((m) => {
        const label = labelFor(m.name);
        const tiered = tierModel(m);
        const hasVision = tiered.badges.includes('vision');
        const facts = modelFacts(m, t, paramsOf(m.name));
        const checked = !auto && project?.model === m.name;
        const hint = override ? undefined : shortcutMap.get(m.name);
        const isFav = favorites.includes(m.name);
        return (
          <div
            key={m.name}
            data-model-row-group
            onKeyDown={(e) => {
              const active = document.activeElement as HTMLElement | null;
              if (e.key === 'ArrowRight' && active && !active.hasAttribute('data-star-toggle')) {
                const star = e.currentTarget.querySelector<HTMLElement>('[data-star-toggle]');
                if (star) { e.preventDefault(); star.focus(); }
              } else if (!e.metaKey && !e.ctrlKey && !e.altKey && (e.key === 's' || e.key === 'S' || e.key === 'f' || e.key === 'F')) {
                if (active?.getAttribute('data-fav-id') === m.name) {
                  e.preventDefault();
                  handleToggleFavorite(m.name);
                }
              }
            }}
            className="group flex items-center gap-0.5 rounded-md hover:bg-hover focus-within:bg-hover"
          >
            <button
              type="button"
              data-model-row
              data-fav-id={m.name}
              disabled={!project || busy}
              onClick={() => void pickModel(m.name)}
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
              {!isMobile && hint !== undefined && <kbd aria-hidden data-shortcut-hint={hint} className="model-picker-kbd">⌘{hint}</kbd>}
            </button>
            <StarToggle id={m.name} name={label} starred={isFav} isMobile={isMobile} onToggle={handleToggleFavorite} />
          </div>
        );
      })}
      {!perChat && source === 'local' && <UnavailableRows items={projectLocalUnavailable} />}
      {project && source === 'local' && <MachineModelRows rows={otherMachines} project={project} busy={busy} onPick={(m) => void save({ routing: 'manual', model: m }, true)} />}
      {project && offerContext && <ContextChoice project={project} auto={auto} busy={busy} onPick={(v) => void save({ contextProfile: v }, false)} />}
    </div>
  );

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
            const first = e.currentTarget.closest('[data-model-picker-center]')?.querySelector<HTMLElement>('[role="menuitemradio"], [role="menuitem"], [data-model-row]');
            if (first) { e.preventDefault(); first.focus(); }
          } else if (e.key === 'Enter' && query.trim()) {
            const first = e.currentTarget.closest('[data-model-picker-center]')?.querySelector<HTMLElement>('[role="menuitemradio"]:not([disabled]), [data-model-row]:not([disabled])');
            if (first) { e.preventDefault(); first.click(); }
          }
        }}
        aria-label={t('chat.model.search')}
        placeholder={t('chat.model.searchPlaceholder')}
        className={isMobile ? 'min-h-11' : undefined}
      />
    </div>
  );

  const centerBody = (
    <div data-model-picker-list-scroll className="flex min-h-0 flex-1 flex-col overflow-y-auto px-1.5 pt-1.5 pb-2">
      {perChat && (
        <>
          <div className="flex flex-wrap items-baseline gap-x-1.5 px-2 pb-1">
            <h3 className="text-xs font-semibold text-fg">{t('chat.model.sectionThisChat')}</h3>
            <p className="text-xs text-fg-subtle">{t('chat.model.thisChat')}</p>
          </div>
          {models === null && !modelsFailed && <span className="px-2 py-2 text-xs text-fg-subtle">{t('chat.model.loading')}</span>}
          {modelsFailed && <p role="alert" className="px-2 py-1 text-xs text-danger">{t('chat.model.loadError')}</p>}
          <ChatModelRows
            models={models}
            roles={roles?.roles ?? null}
            cloud={cloud}
            providers={providers}
            unavailable={unavailable}
            favorites={favorites}
            onToggleFavorite={handleToggleFavorite}
            railFilter={railFilter}
            onClearFilter={() => setRailFilter('all')}
            choice={chatModel.choice}
            query={query}
            isMobile={isMobile}
            shortcutMap={shortcutMap}
            onChoose={(c) => { chatModel.onChoose(c); onDone(); }}
          />
        </>
      )}

      {override && (
        <>
          <section aria-labelledby={`${sectionId}-chat`} className="flex flex-col">
            <h3 id={`${sectionId}-chat`} className="px-2 text-xs font-semibold text-fg">{t('chat.model.sectionThisChat')}</h3>
            <p className="px-2 pb-1 text-xs text-fg-muted">{t('chat.model.thisChat')}</p>
            {source !== 'local' && models === null && !modelsFailed && <span className="px-2 py-2 text-xs text-fg-muted">{t('chat.model.loading')}</span>}
            {source !== 'local' && modelsFailed && <p role="alert" className="px-2 py-1 text-xs text-danger">{t('chat.model.loadError')}</p>}
            <ChatModelRows
              models={models}
              cloud={cloud}
              providers={providers}
              unavailable={unavailable}
              favorites={favorites}
              onToggleFavorite={handleToggleFavorite}
              railFilter={railFilter}
              onClearFilter={() => setRailFilter('all')}
              choice={chatModel.choice}
              inherits
              projectName={projectName}
              query={query}
              isMobile={isMobile}
              shortcutMap={shortcutMap}
              onChoose={(c) => { chatModel.onChoose(c); onDone(); }}
              onClear={chatModel.onClear && (() => { chatModel.onClear?.(); onDone(); })}
            />
            <div className="my-2 h-px bg-border" />
          </section>
          <div role="group" aria-labelledby={`${sectionId}-project`} className="flex flex-col">
            <h3 id={`${sectionId}-project`} className="px-2 text-xs font-semibold text-fg">{t('chat.model.sectionProject')}</h3>
            <p className="px-2 pb-1 text-xs text-fg-muted">{t('chat.model.sectionProjectHint')}</p>
            {projectControls}
          </div>
        </>
      )}

      {!perChat && !override && projectControls}

      {error && <p role="alert" className="px-2 py-1 text-xs text-danger">{error}</p>}
    </div>
  );

  const effortColumn = showEffort ? (
    <div data-effort-column className={isMobile ? 'shrink-0 border-t border-border px-3 py-2' : 'model-picker-effort'}>
      <div className={isMobile ? 'flex items-baseline justify-between gap-2 pb-1' : 'model-picker-effort-head'}>
        <span className="text-xs font-medium text-fg-muted">{t('chat.model.thinkingLevel')}</span>
        <span className="max-w-24 truncate text-xs text-fg-subtle" title={effortScopeLabel}>{effortScopeLabel}</span>
      </div>
      <div className={cn('flex flex-col gap-1', isMobile ? '' : 'p-2')}>
        {project ? (
          <p className="px-1 text-xs text-fg-subtle">{override ? `${t('chat.model.sectionProject')} · ${t('chat.model.effort')}` : t('chat.model.effort')}</p>
        ) : (
          <div className="px-1 pb-0.5">
            <h3 className="text-xs font-semibold text-fg">{t('chat.model.sectionEveryChat')}</h3>
            <p className="text-xs leading-snug text-fg-subtle">{t('chat.model.effortDefault')}</p>
            {effort && !effort.admin && <p className="pt-0.5 text-xs text-fg-muted">{t('chat.model.effortAdminOnly')}</p>}
          </div>
        )}
        <div className={isMobile ? 'grid grid-cols-3 gap-1' : 'flex flex-col gap-0.5'}>
          {EFFORTS.map((e) => {
            const active = effort?.value === e.id;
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
          {!(project && !override) && (
            <button
              type="button"
              data-rail-item="all"
              aria-pressed={railFilter === 'all'}
              onClick={() => setRailFilter('all')}
              className={cn('inline-flex min-h-11 shrink-0 items-center gap-1 rounded-full px-3.5 text-xs font-medium', railFilter === 'all' ? 'bg-selected text-fg' : 'bg-field text-fg-muted')}
            >
              {t('chat.model.railAll')}
            </button>
          )}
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
            const selected = isRailSelected(entry.id);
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
              aria-pressed={isRailSelected(entry.id)}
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

/** Compact 3-column model & thinking-level picker on desktop, stacked bottom sheet on mobile. */
export function ModelPicker({ project = null, chatModel, className }: { project?: Project | null; /** The chat's own choice (#223); without it a free chat follows the routing default and a project chat the project's setting. */ chatModel?: ChatModelProp; className?: string }) {
  const t = useT();
  const isMobile = useIsMobile();
  const [open, setOpen] = useState(false);
  const [preferredSide, setPreferredSide] = useState<'top' | 'bottom'>('top');
  const [topClearance, setTopClearance] = useState(64);
  const perChat = !project && !!chatModel;
  const held = chatModel?.choice ?? null;
  const [installedNames, setInstalledNames] = useState<string[] | null>(null);
  const heldModel = held?.routing === 'manual' ? held.model : '';
  useEffect(() => {
    if (!heldModel) return;
    let live = true;
    fetchInstalledModels().then((rows) => { if (live) setInstalledNames(rows.map((m) => m.name)); }).catch(() => undefined);
    return () => { live = false; };
  }, [heldModel]);
  const heldGone = !!heldModel && !isCloudModel(heldModel) && installedNames !== null && !installedNames.includes(heldModel);
  const shown = heldGone ? { routing: 'auto' as const } : held;
  const own = !!project && !!shown;
  const onCli = own ? null : cliName(project?.provider);
  const name = perChat || own ? chipName(shown, t('chat.model.auto'), (m) => (isCloudModel(m) ? cloudChipName(m) : modelDisplayName(m)))
    : onCli ? onCli : project && project.routing === 'manual' && project.model ? modelDisplayName(project.model) : t('chat.model.auto');
  const effort = onCli ? '' : project?.reasoningEffort === 'low' ? t('chat.model.effort.low') : project?.reasoningEffort === 'high' ? t('chat.model.effort.high') : '';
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
