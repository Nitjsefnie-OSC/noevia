import { useContext, useEffect, useId, useState, type KeyboardEvent } from 'react';
import { Check, ChevronDown } from 'lucide-react';
import { cn } from '../lib/utils';
import { useIsMobile } from '../lib/use-mobile';
import { Popover, PopoverContent, PopoverTrigger } from './ui/popover';
import { Drawer, DrawerContent, DrawerDescription, DrawerTitle, DrawerTrigger } from './ui/drawer';
import { apiFetch, fetchAutoRoles, fetchInstalledModels, fetchProviders, fetchReasoningSettings, saveProjectConfig } from '../../shared/api';
import { fetchMachines } from '../../shared/machines-api';
import { fetchProviderStatus } from '../../shared/providers-api';
import { cloudGroups, cloudModelName, isCloudModel, type CloudGroup } from '../lib/cloud-models';
import { useAiAvailable } from '../data/ai-availability';
import { invalidateReasoningSettings } from '../../shared/model-reads';
import { isChatModelRow } from '../../shared/model-kind';
import { displayNamer, modelDisplayName } from '../../shared/model-display-name';
import type { InstalledModel, Project, Provider } from '../../shared/types';
import { plainError } from '../lib/errors';
import { engineHostName } from '../lib/machines-view';
import { PICK_WORDS, activeProviderId, cliName, contextChoiceOffered, isCliSource, machineModels, modelSource, providerPatch } from '../lib/model-pick';
import { AUTO_CHOICE, chipName, modelChoice, roleChoice, type ChatModelChoice } from '../lib/chat-model-choice';
import { AccountModels, ContextChoice, HostedModel, MachineModelRows, ProviderChoice } from './ModelSources';
import { MODEL_SEARCH_MIN, ModelBadges, ModelSearch, TierGroups, useParamsText } from './ModelTierRows';
import { SessionContext } from '../data/session';
import { useWorkspace } from '../data/workspace';
import { go } from '../shell/routes';
import '../i18n/chat';
import { useT, type V2Key } from '../i18n';
import { formatCount, formatSizeGB } from '../i18n/format';

// Phase 2: the real model list (GET /api/models/installed, chat models only) and effort.
// A project chat picks its project's model and effort (POST /api/projects/:id/config, the legacy
// model popup's save). A free chat follows the account's routing default and the deployment's
// effort default (Settings → Engine), so its list says what will answer instead of offering a
// choice the server would ignore. #223: where the server honours a model per chat (the `perChatModel` feature), a free chat is given `chatModel`
// and its list is live: Auto and the installed chat models, saved on the chat itself and sent with each message. A project chat gets the same list as a
// "This chat" section above the project's own controls, which stay but are labelled "Project default" (what is saved to the project, for every chat in it).

const EFFORTS = [
  { id: 'default', label: 'chat.model.effort.auto', hint: 'chat.model.effort.autoHint' },
  { id: 'low', label: 'chat.model.effort.low', hint: 'chat.model.effort.lowHint' },
  { id: 'high', label: 'chat.model.effort.high', hint: 'chat.model.effort.highHint' },
] as const satisfies readonly { id: string; label: V2Key; hint: V2Key }[];
type Effort = (typeof EFFORTS)[number]['id'];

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

/** "Loaded · 35B · 3B active · 17.1 GB · 128K context", or "Installed" when nothing more is known: the facts one model row shows. */
function modelFacts(m: InstalledModel, t: ReturnType<typeof useT>, params: string | null = null): string {
  return [m.loaded ? t('chat.model.loaded') : null, params, m.sizeGB ? formatSizeGB(m.sizeGB) : null, m.maxContext ? t('chat.model.context', { size: formatCount(Math.round(m.maxContext / 1024), t.locale, 0) }) : null].filter(Boolean).join(' · ') || t('chat.model.installed');
}

/** #223: one chat's own choice. One menu of radio items: Auto, then every installed chat model. Arrow keys move between rows, Enter or Space picks one,
 *  the checked row is the one Tab reaches (Auto when nothing is checked). A free chat with no choice reads as Auto; a project chat with none (`inherits`) ticks
 *  nothing, because what answers is its project's setting, and offers `onClear` to go back to it. Rows are at least 44 px tall. */
/** The role rows the picker offers, in this order, each only when the role holds a model that is installed. */
export const PICKER_ROLES = ['fast', 'smart', 'code', 'creative'] as const;
const ROLE_LABEL = { fast: 'chat.model.role.fast', smart: 'chat.model.role.smart', code: 'chat.model.role.code', creative: 'chat.model.role.creative' } as const satisfies Record<(typeof PICKER_ROLES)[number], V2Key>;
export function roleRows(roles: object | null | undefined, models: InstalledModel[] | null): { id: (typeof PICKER_ROLES)[number]; model: string }[] {
  if (!roles || !models) return [];
  const held = roles as Partial<Record<string, unknown>>;
  return PICKER_ROLES.flatMap((id) => { const model = held[id]; return typeof model === 'string' && model !== '' && models.some((m) => m.name === model) ? [{ id, model }] : []; });
}

function ChatModelRows({ models, roles = null, cloud = [], choice, inherits = false, projectName, query = '', onChoose, onClear }: { models: InstalledModel[] | null; /** The roles and the model each holds (GET /api/auto-roles): their rows come first. */ roles?: object | null; /** Connected cloud models (the providers pane's rows): drawn as a Cloud group after the local models. */ cloud?: CloudGroup[]; choice: ChatModelChoice | null; inherits?: boolean; projectName?: string; query?: string; onChoose: (choice: ChatModelChoice) => void; onClear?: () => void }) {
  const t = useT();
  const paramsOf = useParamsText();
  const labelFor = displayNamer(models?.map((m) => m.name) ?? []);
  const chosen = choice?.routing === 'manual' ? choice.model : null;
  const chosenRole = choice?.routing === 'manual' ? choice.role ?? null : null;
  const checkedAuto = choice ? chosen === null : !inherits;
  const roleList = roleRows(roles, models).filter((r) => !query.trim() || `${t(ROLE_LABEL[r.id])} ${r.model} ${labelFor(r.model)}`.toLowerCase().includes(query.trim().toLowerCase()));
  // A role row is checked only for a role pick whose model is still the one that role holds; a plain pick of the same model ticks its model row.
  const roleOn = (r: { id: string; model: string }) => chosenRole === r.id && chosen === r.model;
  // Tab stops at one row: the checked one, or Auto when the chat names a model that is not in the list (nothing is checked then).
  const stopRole = roleList.find(roleOn)?.id ?? null;
  const cloudOn = chosen !== null && isCloudModel(chosen);
  const cloudList = cloud.map((g) => ({ ...g, models: g.models.filter((m) => !query.trim() || `${m.name} ${g.label}`.toLowerCase().includes(query.trim().toLowerCase())) })).filter((g) => g.models.length > 0);
  const stop = stopRole === null && chosen !== null && (models?.some((m) => m.name === chosen) || (cloudOn && cloud.some((g) => g.models.some((m) => m.id === chosen)))) ? chosen : null;
  const onKeyDown = (e: KeyboardEvent<HTMLDivElement>) => {
    const keys = ['ArrowDown', 'ArrowUp', 'Home', 'End'];
    if (!keys.includes(e.key)) return;
    const items = Array.from(e.currentTarget.querySelectorAll<HTMLElement>('[role="menuitemradio"], [role="menuitem"]'));
    const at = items.indexOf(document.activeElement as HTMLElement);
    if (!items.length) return;
    e.preventDefault();
    const next = e.key === 'Home' ? 0 : e.key === 'End' ? items.length - 1 : e.key === 'ArrowDown' ? (at + 1) % items.length : (at <= 0 ? items.length - 1 : at - 1);
    items[next].focus();
  };
  const row = 'flex min-h-11 w-full items-start gap-3 rounded-md px-2 py-2 text-left hover:bg-hover focus-visible:bg-hover';
  return (
    <div role="menu" aria-label={t('chat.model.title')} data-model-list onKeyDown={onKeyDown} className="flex flex-col">
      <button type="button" role="menuitemradio" aria-checked={checkedAuto && stopRole === null} tabIndex={stop === null && stopRole === null ? 0 : -1} onClick={() => onChoose(AUTO_CHOICE)} className={row}>
        <span className="flex-1">
          <span className="block text-sm text-fg">{t('chat.model.auto')}</span>
          <span className="block text-xs text-fg-muted">{t('chat.model.autoHint')}</span>
        </span>
        {checkedAuto && <Check aria-hidden className="mt-0.5 size-4 text-brand" />}
      </button>
      {roleList.length > 0 && (
        <div role="group" aria-label={t('chat.model.roles')} data-model-roles className="flex flex-col">
          <p aria-hidden className="px-2 pt-2 text-xs font-medium text-fg-muted">{t('chat.model.roles')}</p>
          {roleList.map((r) => (
            <button key={r.id} type="button" role="menuitemradio" data-model-role={r.id} aria-checked={roleOn(r)} tabIndex={stopRole === r.id ? 0 : -1} onClick={() => onChoose(roleChoice(r.id, r.model))} className={row}>
              <span className="min-w-0 flex-1">
                <span className="block text-sm text-fg">{t(ROLE_LABEL[r.id])}</span>
                <span className="block truncate text-xs text-fg-muted">{labelFor(r.model)}</span>
              </span>
              {roleOn(r) && <Check aria-hidden className="mt-0.5 size-4 text-brand" />}
            </button>
          ))}
        </div>
      )}
      {models && (
        <TierGroups models={models} nameOf={labelFor} query={query} selected={chosen} renderRow={(item) => {
          const m = item.model;
          return (
            <button key={m.name} type="button" role="menuitemradio" aria-checked={chosen === m.name && !(chosenRole && roleList.some(roleOn))} tabIndex={stop === m.name ? 0 : -1} onClick={() => onChoose(modelChoice(m.name))} className={row}>
              <span className="min-w-0 flex-1">
                <span className="block truncate text-sm text-fg">{labelFor(m.name)}</span>
                <span className="block text-xs text-fg-muted">{modelFacts(m, t, paramsOf(m.name))}</span>
                <ModelBadges item={item} />
              </span>
              {chosen === m.name && !(chosenRole && roleList.some(roleOn)) && <Check aria-hidden className="mt-0.5 size-4 text-brand" />}
            </button>
          );
        }} />
      )}
      {cloudList.length > 0 && (
        <div role="group" aria-label={t('chat.model.cloud')} data-model-cloud className="flex flex-col">
          <p aria-hidden className="px-2 pt-2 text-xs font-medium text-fg-muted">{t('chat.model.cloud')}</p>
          <p data-cloud-note className="px-2 pb-1 text-xs text-fg-subtle">{t('chat.model.cloudNote')}</p>
          {cloudList.flatMap((g) => g.models.map((m) => (
            <button key={m.id} type="button" role="menuitemradio" data-model-cloud-row={m.id} aria-checked={chosen === m.id} tabIndex={stop === m.id ? 0 : -1} onClick={() => onChoose(modelChoice(m.id))} className={row}>
              <span className="min-w-0 flex-1">
                <span className="block truncate text-sm text-fg">{m.name}</span>
                <span className="block truncate text-xs text-fg-muted">{g.label}</span>
              </span>
              {chosen === m.id && <Check aria-hidden className="mt-0.5 size-4 text-brand" />}
            </button>
          )))}
        </div>
      )}
      {onClear && choice && (
        <button type="button" role="menuitem" tabIndex={-1} onClick={onClear} className={cn(row, 'items-center border-t border-border rounded-t-none text-sm text-fg-muted hover:text-fg')}>
          {t('chat.model.useProject', { name: projectName ?? t('chat.model.auto') })}
        </button>
      )}
    </div>
  );
}

function PickerList({ project, chatModel, onDone }: { project: Project | null; chatModel?: ChatModelProp; onDone: () => void }) {
  const t = useT();
  const perChat = !project && !!chatModel;
  // A project chat with its own choice available (#223 PR B): a "This chat" section on top, the project's controls below it as "Project default".
  const override = !!project && !!chatModel;
  const sectionId = useId();
  const { models, failed: modelsFailed } = useChatModels();
  const { refresh } = useWorkspace();
  const [effort, setEffort] = useState<{ value: Effort; admin: boolean } | null>(null);
  const [effortFailed, setEffortFailed] = useState(false);
  const [error, setError] = useState('');
  const [query, setQuery] = useState('');
  const paramsOf = useParamsText();
  // A project chat can also run on a cloud service, on another machine, or with the long-context profile (C13): asked for only here, when the list is open.
  const [providers, setProviders] = useState<Provider[]>([]);
  const [roles, setRoles] = useState<Awaited<ReturnType<typeof fetchAutoRoles>> | null>(null);
  const [engineHost, setEngineHost] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const aiPane = useAiAvailable();
  const [cloud, setCloud] = useState<CloudGroup[]>([]);
  const isAdmin = useContext(SessionContext)?.user.role === 'admin';
  // A free chat's Cloud group: only where the providers pane answers (the same probe that shows the AI page); a read that fails shows no group.
  useEffect(() => {
    if (project || !perChat || !aiPane) return;
    let live = true;
    Promise.all([fetchProviders(), fetchProviderStatus()]).then(([p, s]) => { if (live) setCloud(cloudGroups(p.providers, s.providers)); }).catch(() => undefined);
    return () => { live = false; };
  }, [project, perChat, aiPane]);
  useEffect(() => {
    if (project || !perChat) return;
    let live = true;
    // A free chat's own list: the role rows come from the same read (shared and cached for a short while with every other reader).
    fetchAutoRoles().then((r) => { if (live) setRoles(r); }).catch(() => undefined);
    return () => { live = false; };
  }, [project, perChat]);
  useEffect(() => {
    if (!project) return;
    let live = true;
    fetchProviders().then((r) => { if (live) setProviders(r.providers ?? []); }).catch(() => undefined);
    fetchAutoRoles().then((r) => { if (live) setRoles(r); }).catch(() => undefined);
    if (isAdmin) fetchMachines().then((v) => { if (live) setEngineHost(engineHostName(v)); }).catch(() => undefined);
    return () => { live = false; };
  }, [project?.id, isAdmin]);
  useEffect(() => {
    let live = true;
    fetchReasoningSettings(project?.id ?? null).then((s) => {
      if (!live) return;
      const value = (project ? project.reasoningEffort ?? 'default' : s.default) as Effort;
      setEffort({ value: EFFORTS.some((e) => e.id === value) ? value : 'default', admin: s.admin });
    }).catch(() => { if (live) setEffortFailed(true); });
    return () => { live = false; };
  }, [project]);
  const auto = perChat ? chatModel.choice?.routing !== 'manual' : !project || project.routing !== 'manual';

  /** One change at a time, saved through the project's own settings (the fields classic's model popup writes); closes the list when `close`. */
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

  // The project's own controls: what is saved to the project. In a project chat with its own choice they sit under "Project default".
  const controls = (
    <>
      {!project && (perChat
        ? <>
            <h3 className="px-2 pt-1 text-xs font-semibold text-fg">{t('chat.model.sectionThisChat')}</h3>
            <p className="px-2 pb-2 text-xs text-fg-muted">{t('chat.model.thisChat')}</p>
          </>
        : <p className="px-2 pt-1 pb-2 text-xs text-fg-subtle">{t('chat.model.freeChats')}</p>)}
      {project && <ProviderChoice providers={providers} value={providerId} busy={busy} engineHost={engineHost} onPick={(id) => void save(providerPatch(providers, id, source), false)} />}
      {project && isCliSource(source) && <p data-cli-note={source} className="px-2 pb-2 text-xs text-fg-muted">{source === 'codex' ? t('chat.model.codexNote') : t('chat.model.claudeNote')}</p>}
      {!perChat && <button type="button" disabled={!project || busy} onClick={() => void pickModel(null)} className="flex items-start gap-3 rounded-md px-2 py-2 text-left hover:bg-hover disabled:hover:bg-transparent">
        <span className="flex-1">
          <span className="block text-sm text-fg">{t('chat.model.auto')}</span>
          <span className="block text-xs text-fg-subtle">{t('chat.model.autoHint')}</span>
        </span>
        {auto && <Check className="mt-0.5 size-4 text-brand" />}
      </button>}
      {project && source === 'chatgpt' && <AccountModels key={providerId} project={project} busy={busy} onPick={(m) => void save({ routing: 'manual', model: m }, true)} />}
      {project && source === 'hosted' && <HostedModel key={providerId} project={project} busy={busy} onSet={(m) => void save({ routing: 'manual', model: m }, true)} />}
      {source === 'local' && models === null && !modelsFailed && <span className="px-2 py-2 text-xs text-fg-subtle">{t('chat.model.loading')}</span>}
      {source === 'local' && modelsFailed && <p role="alert" className="px-2 py-1 text-xs text-danger">{t('chat.model.loadError')}</p>}
      {perChat && <ChatModelRows models={models} roles={roles?.roles ?? null} cloud={cloud} choice={chatModel.choice} query={query} onChoose={(c) => { chatModel.onChoose(c); onDone(); }} />}
      {!perChat && source === 'local' && models && (
        <TierGroups models={models} nameOf={labelFor} query={query} selected={!auto ? project?.model ?? null : null} renderRow={(item) => {
          const m = item.model;
          return (
            <button key={m.name} type="button" disabled={!project || busy} onClick={() => void pickModel(m.name)} className="flex items-start gap-3 rounded-md px-2 py-2 text-left hover:bg-hover disabled:hover:bg-transparent">
              <span className="min-w-0 flex-1">
                <span className="block truncate text-sm text-fg">{labelFor(m.name)}</span>
                <span className="block text-xs text-fg-subtle">{modelFacts(m, t, paramsOf(m.name))}</span>
                <ModelBadges item={item} />
              </span>
              {!auto && project?.model === m.name && <Check className="mt-0.5 size-4 text-brand" />}
            </button>
          );
        }} />
      )}
      {project && source === 'local' && <MachineModelRows rows={otherMachines} project={project} busy={busy} onPick={(m) => void save({ routing: 'manual', model: m }, true)} />}
      {project && offerContext && <ContextChoice project={project} auto={auto} busy={busy} onPick={(v) => void save({ contextProfile: v }, false)} />}
      {!isCliSource(source) && <>
        <div className="my-1 h-px bg-border" />
        {project
          ? <div className="px-2 pt-1 pb-1 text-xs text-fg-subtle">{t('chat.model.effort')}</div>
          : <>
              {/* #4069: the model above is this chat's; effort here is the default for all of them. */}
              <h3 className="px-2 pt-1 text-xs font-semibold text-fg">{t('chat.model.sectionEveryChat')}</h3>
              <p className="px-2 pb-1 text-xs text-fg-muted">{t('chat.model.effortDefault')}</p>
              {effort && !effort.admin && <p className="px-2 pb-1 text-xs text-fg-muted">{t('chat.model.effortAdminOnly')}</p>}
            </>}
        {EFFORTS.map((e) => (
          <button key={e.id} type="button" disabled={!canEffort} onClick={() => void pickEffort(e.id)} className="flex h-row items-center gap-2 rounded-md px-2 text-left text-sm hover:bg-hover disabled:text-fg-subtle disabled:hover:bg-transparent">
            <span className="flex-1">{t(e.label)} <span className="text-xs text-fg-subtle">· {t(e.hint)}</span></span>
            {effort?.value === e.id && <Check className="size-4 text-brand" />}
          </button>
        ))}
        {effortFailed && <p role="alert" className="px-2 py-1 text-xs text-danger">{t('chat.model.effortLoadError')}</p>}
      </>}
      {error && <p role="alert" className="px-2 py-1 text-xs text-danger">{error}</p>}
      <div className="my-1 h-px bg-border" />
      <button type="button" onClick={() => { onDone(); go('engine'); }} className="flex h-row items-center rounded-md px-2 text-sm text-fg-muted hover:bg-hover hover:text-fg">{t('chat.model.moreInEngine')}</button>
    </>
  );

  return (
    <div className="flex flex-col">
      {(perChat || override || source === 'local') && (models?.length ?? 0) >= MODEL_SEARCH_MIN && <ModelSearch value={query} onChange={setQuery} />}
      {override && (
        <section aria-labelledby={`${sectionId}-chat`} className="flex flex-col">
          <h3 id={`${sectionId}-chat`} className="px-2 pt-1 text-xs font-semibold text-fg">{t('chat.model.sectionThisChat')}</h3>
          <p className="px-2 pb-1 text-xs text-fg-muted">{t('chat.model.thisChat')}</p>
          {source !== 'local' && models === null && !modelsFailed && <span className="px-2 py-2 text-xs text-fg-muted">{t('chat.model.loading')}</span>}
          {source !== 'local' && modelsFailed && <p role="alert" className="px-2 py-1 text-xs text-danger">{t('chat.model.loadError')}</p>}
          <ChatModelRows models={models} choice={chatModel.choice} inherits projectName={projectName} query={query} onChoose={(c) => { chatModel.onChoose(c); onDone(); }} onClear={chatModel.onClear && (() => { chatModel.onClear?.(); onDone(); })} />
          <div className="my-2 h-px bg-border" />
        </section>
      )}
      {override ? (
        <div role="group" aria-labelledby={`${sectionId}-project`} className="flex flex-col">
          <h3 id={`${sectionId}-project`} className="px-2 text-xs font-semibold text-fg">{t('chat.model.sectionProject')}</h3>
          <p className="px-2 pb-1 text-xs text-fg-muted">{t('chat.model.sectionProjectHint')}</p>
          {controls}
        </div>
      ) : controls}
    </div>
  );
}

/** C3: one list for model + effort. Popover on desktop, bottom sheet on mobile. */
export function ModelPicker({ project = null, chatModel, className }: { project?: Project | null; /** The chat's own choice (#223); without it a free chat follows the routing default and a project chat the project's setting. */ chatModel?: ChatModelProp; className?: string }) {
  const t = useT();
  const isMobile = useIsMobile();
  const [open, setOpen] = useState(false);
  const perChat = !project && !!chatModel;
  // #223: a model the chat holds that is no longer installed is answered with Auto by the server, so the chip reads Auto (not a name that cannot answer).
  const held = chatModel?.choice ?? null;
  const [installedNames, setInstalledNames] = useState<string[] | null>(null);
  const heldModel = held?.routing === 'manual' ? held.model : '';
  useEffect(() => {
    if (!heldModel) return;
    let live = true;
    // Every installed row counts (a model hidden from the list because it cannot answer a chat is still installed: it keeps its name); a failed read changes nothing.
    fetchInstalledModels().then((rows) => { if (live) setInstalledNames(rows.map((m) => m.name)); }).catch(() => undefined);
    return () => { live = false; };
  }, [heldModel]);
  const heldGone = !!heldModel && !isCloudModel(heldModel) && installedNames !== null && !installedNames.includes(heldModel);
  const shown = heldGone ? { routing: 'auto' as const } : held;
  // A project chat that holds its own choice shows it, flagged as "this chat"; one that holds none shows what its project resolves to, as before.
  const own = !!project && !!shown;
  const onCli = own ? null : cliName(project?.provider);
  const name = perChat || own ? chipName(shown, t('chat.model.auto'), (m) => (isCloudModel(m) ? cloudModelName(m) : modelDisplayName(m)))
    : onCli ? onCli : project && project.routing === 'manual' && project.model ? modelDisplayName(project.model) : t('chat.model.auto');
  const effort = onCli ? '' : project?.reasoningEffort === 'low' ? t('chat.model.effort.low') : project?.reasoningEffort === 'high' ? t('chat.model.effort.high') : '';
  const label = own ? (effort ? t('chat.model.ariaThisChatEffort', { name, effort }) : t('chat.model.ariaThisChat', { name }))
    : effort ? t('chat.model.ariaEffort', { name, effort }) : t('chat.model.aria', { name });
  const trigger = (
    <button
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
  const list = <PickerList project={project} chatModel={chatModel} onDone={() => setOpen(false)} />;
  if (isMobile) {
    return (
      <Drawer open={open} onOpenChange={setOpen}>
        <DrawerTrigger asChild>{trigger}</DrawerTrigger>
        <DrawerContent>
          <DrawerTitle>{t('chat.model.title')}</DrawerTitle>
          <DrawerDescription>{t('chat.model.drawerHint')}</DrawerDescription>
          <div className="overflow-y-auto px-2 pb-4">{open && list}</div>
        </DrawerContent>
      </Drawer>
    );
  }
  return (
    <Popover open={open} onOpenChange={setOpen}>
      <PopoverTrigger asChild>{trigger}</PopoverTrigger>
      <PopoverContent align="end" className="w-80">{open && list}</PopoverContent>
    </Popover>
  );
}
