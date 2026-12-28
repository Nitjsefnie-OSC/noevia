import { useCallback, useContext, useEffect, useId, useRef, useState } from 'react';
import { plainError } from '../lib/errors';
import { Activity, ChevronDown, ChevronRight, Plus, TriangleAlert, X } from 'lucide-react';
import { cn } from '../lib/utils';
import { Button, buttonVariants } from '../components/ui/button';
import { Badge } from '../components/ui/badge';
import { go, useSubroute } from '../shell/routes';
import { Card, CardHeader, CardTitle } from '../components/ui/card';
import { Progress } from '../components/ui/progress';
import {
  AlertDialog, AlertDialogAction, AlertDialogCancel, AlertDialogContent, AlertDialogDescription,
  AlertDialogFooter, AlertDialogHeader, AlertDialogTitle,
} from '../components/ui/alert-dialog';
import { StatusDot } from '../components/StatusDot';
import { Column, SurfaceLayout } from '../shell/SurfaceLayout';
import { fetchAutoRoles, fetchInstalledModels, fetchUsage, setAutoRoles, fetchModelCapabilities, type ModelCapabilities } from '../../shared/api';
import { invalidateModelReads } from '../../shared/model-reads';
import { ShellContext } from '../shell/shell-context';
import { buildRolesBody, offeredForRole, parseRolesReply, type RoleId, type RolesPlan, type RolesReply } from '../lib/auto-roles';
import { fetchMachines, type MachineServiceId, type MachinesView } from '../../shared/machines-api';
import type { InstalledModel, UsageSummary } from '../../shared/types';
import type { AutoRoles } from '../../shared/api';
import { isPending, isResident, isSleeping } from '../../shared/model-residency';
import { drafterTargetOf, helperKindOf, isChatKindRow, isChatModelRow } from '../../shared/model-kind';
import { engineHostName, machineDisplayName, machineTitleTipKey, mergeDuplicateMachines, servicesOnMachine } from '../lib/machines-view';
import { t, useT, type V2Key } from '../i18n';
import { formatFixed, formatSizeGB } from '../i18n/format';
import '../i18n/engine';
import '../i18n/common';
import { notifyModelsChanged, useModelsChanged } from '../../shared/models-changed';
import { CleanUpMissing, MemoryAndIdle, ModelAdminControls, type Notice } from './EngineAdmin';
import { GetModel } from './EngineGet';
import { ModelsHome } from './ModelsHome';
import { openSettingsPage } from '../shell/settings-nav';
import { useModelsHome } from '../data/models-home';
import { Connections } from './EngineConnections';
import { AiSurface } from './Ai';
import { useNavFacts } from '../shell/nav-facts';
import { surfaceVisible } from '../lib/unfinished-model';
import { SessionContext } from '../data/session';
import { cancelDownloadJob, HandTunedError, fetchDownloadJobs, type DownloadJob } from '../data/engine-api';
import { downloadErrorKey } from '../data/download-errors';
import { createDownloadWatcher, reconcileDownloads } from '../data/download-setup';
import { DOWNLOADS_CHANGED, fetchTuneQueue, notifyDownloadsChanged, startQueuedTune } from '../data/model-catalog';
import { useMayTune } from '../data/tune-guard';
import { compactCount, usageGrid } from '../data/usage-grid';
import { EngineAutoTune } from './EngineAutoTune';
import { EngineCalibration } from './EngineCalibration';
import { EngineModelEstimate } from './EngineModelEstimate';
import { useEngineStatsState } from '../data/engine-status';
import { fetchDevices } from '../data/engine-devices';
import type { DevicesReading } from '../data/engine-devices-parse';
import { engineGpus, engineMachine } from '../data/engine-health';
import { usePolled } from '../data/poll';
import { AgentsUsageTodayCard } from './AgentsUsageCard';
import { useFeature } from '../data/features';
import { holdInView } from '../lib/hold-in-view';
import { scrollPaneTo } from '../lib/scroll-pane';
import { useSlotsAvailable } from './SlotEditor';
import { Later, lazyNamed } from '../shell/lazy';

/** The Live section is its own chunk (fetched the first time it is opened, and never while the `engineView` switch is off). */
const EngineLive = lazyNamed(() => import('./EngineLive'), 'EngineLive');

type EngineModel = InstalledModel;
const gb = (v: number | null) => (v == null ? '—' : formatSizeGB(v));
/** Whether a model row represents a failed load or load problem (e.g. engine_unsupported, projector_mismatch, router exit_code != 0, or failed flag) while its file exists. */
const hasLoadProblem = (m: EngineModel): boolean => typeof m.loadProblem === 'string' && m.loadProblem.trim().length > 0;
const isModelLoadFailed = (m: EngineModel): boolean => !m.missingFile && (
  m.failed === true
  || m.status === 'failed'
  || hasLoadProblem(m)
  || (typeof m.exitCode === 'number' && m.exitCode !== 0)
  || (typeof m.exit_code === 'number' && m.exit_code !== 0)
);
const failedReasonText = (m: EngineModel, tr: ReturnType<typeof useT>): string => {
  if (typeof m.loadProblemReason === 'string' && m.loadProblemReason.trim()) return m.loadProblemReason.trim();
  const problem = typeof m.loadProblem === 'string' ? m.loadProblem.trim() : '';
  if (problem === 'engine_unsupported') return tr('engine.st.loadProblemUnsupported');
  if (problem === 'projector_mismatch') return tr('engine.st.loadProblemProjector');
  if (typeof m.failedReason === 'string' && m.failedReason.trim()) return m.failedReason.trim();
  if (typeof m.error === 'string' && m.error.trim()) return m.error.trim();
  const code = typeof m.exitCode === 'number' && m.exitCode !== 0 ? m.exitCode : (typeof m.exit_code === 'number' && m.exit_code !== 0 ? m.exit_code : null);
  return code != null ? tr('engine.st.failedReasonExit', { code: String(code) }) : tr('engine.st.failedReasonGeneric');
};
const helperBadgeText = (m: EngineModel, tr: ReturnType<typeof useT>): string => {
  switch (helperKindOf(m)) {
    case 'drafter': {
      const target = drafterTargetOf(m);
      return target ? tr('engine.helper.speedsUp', { target }) : tr('engine.helper.drafter');
    }
    case 'embedding': return tr('engine.helper.embedding');
    case 'reranker': return tr('engine.helper.reranker');
    case 'decision':
    case 'system': return tr('engine.helper.decision');
    case 'projector': return tr('engine.helper.projector');
    case 'control': return tr('engine.helper.control');
    default: return tr('engine.helper.generic');
  }
};
/** The state of an installed model, in one word. */
const modelState = (m: EngineModel, failedWord: 'engine.st.failed' | 'engine.st.failedLoad'): string => (m.missingFile ? t('engine.st.notFound') : isModelLoadFailed(m) ? t(failedWord) : isPending(m) ? t('engine.st.pending') : isSleeping(m) ? t('engine.st.asleep') : m.loaded ? t('engine.st.loaded') : t('engine.st.ready'));
const ctxLabel = (v: number | null) => (v == null ? '—' : v >= 1024 ? `${Math.round(v / 1024)}K` : String(v));

type ModelGroup = 'loaded' | 'ready' | 'pending' | 'failed' | 'notFound';
const groupOf = (m: EngineModel): ModelGroup => (
  m.missingFile ? 'notFound' : isModelLoadFailed(m) ? 'failed' : isPending(m) ? 'pending' : m.servable === false ? 'failed' : isResident(m) ? 'loaded' : 'ready'
);
const CHAT_ROLES = ['fast', 'smart', 'vision', 'code', 'creative'] as const;
type ChatRole = (typeof CHAT_ROLES)[number];
const ROLE_KEY = { fast: 'engine.role.fast', smart: 'engine.role.smart', vision: 'engine.role.vision', code: 'engine.role.code', creative: 'engine.role.creative' } as const;
/** The chat roles (Fast, Smart, …) that name this model in auto-routing. */
const rolesOf = (roles: AutoRoles | null, name: string): ChatRole[] => (roles ? CHAT_ROLES.filter((r) => roles[r] === name) : []);
const dotFor = (m: EngineModel) => (m.missingFile ? 'disconnected' as const : isModelLoadFailed(m) ? 'busy' as const : isResident(m) ? 'running' as const : 'idle' as const);

/** What "Use it for" would do: the same whole-body plan as Settings > Models & routing (lib/auto-roles.ts). The server refuses the WHOLE save when any
 *  other role names a model it does not list, so the other roles are judged first and the person is told BEFORE pressing Set role, never after:
 *  a Fast or Smart that cannot be sent, or an optional role another machine serves, blocks it with the way to the page that fixes it (only a model installed
 *  here can be saved, and clearing a role the person set up for another machine is not this button's call); an optional role whose model is gone is
 *  reset to Automatic, and the note under the picker says so first. */
interface PickerLists { reply: RolesReply; rows: InstalledModel[] }
interface PickerVerdict { plan: RolesPlan; block: string | null; toSettings: boolean; warn: string | null }
function judgePicker(lists: PickerLists, role: ChatRole, modelName: string, t: ReturnType<typeof useT>): PickerVerdict {
  const plan = buildRolesBody({ ...lists.reply.roles, [role]: modelName }, lists.reply, lists.rows);
  const names = (rs: RoleId[]) => rs.map((r) => t(ROLE_KEY[r])).join(', ');
  const machine = plan.cleared.filter((r) => plan.reasons[r] === 'machine');
  const gone = plan.cleared.filter((r) => plan.reasons[r] === 'gone');
  const notChat = plan.cleared.filter((r) => plan.reasons[r] === 'notChat');
  // The model itself cannot hold the role any more (it left the list since the page loaded): nothing to fix elsewhere.
  if (plan.body[role] !== modelName) return { plan, block: t('engine.row.roleFailed'), toSettings: false, warn: null };
  if (plan.unresolved.length) {
    const onlyNotChat = plan.unresolved.every((r) => plan.reasons[r] === 'notChat');
    return { plan, block: t(onlyNotChat ? 'engine.row.roleFixFirstChat' : 'engine.row.roleFixFirst', { roles: names(plan.unresolved) }), toSettings: true, warn: null };
  }
  if (machine.length) return { plan, block: t('engine.row.roleMachineFirst', { roles: names(machine) }), toSettings: true, warn: null };
  const warn = [gone.length ? t('engine.row.roleWillResetGone', { roles: names(gone) }) : '', notChat.length ? t('engine.row.roleWillResetNotChat', { roles: names(notChat) }) : ''].filter(Boolean).join(' ');
  return { plan, block: null, toSettings: false, warn: warn || null };
}

/** "Use it for": point one chat role at this model. Administrators only. */
function RolePicker({ model, roles, onSaved }: { model: EngineModel; roles: AutoRoles | null; onSaved: () => void }) {
  const t = useT();
  const openSettings = useContext(ShellContext)?.openSettings;
  const [role, setRole] = useState<ChatRole>('smart');
  const [busy, setBusy] = useState(false);
  const [note, setNote] = useState<Notice | null>(null);
  const messageId = useId();
  // The lists the warning is judged on: read when the row opens (and again whenever the roles change), and fresh again at Set role.
  const [lists, setLists] = useState<PickerLists | null>(null);
  useEffect(() => {
    let live = true;
    Promise.all([fetchAutoRoles(), fetchInstalledModels()]).then(([raw, rows]) => { if (live) setLists({ reply: parseRolesReply(raw), rows }); }).catch(() => undefined);
    return () => { live = false; };
  }, [roles]);
  if (!roles) return null;
  const held = rolesOf(roles, model.name);
  const verdict = lists ? judgePicker(lists, role, model.name, t) : null;
  const message = verdict?.block ?? verdict?.warn ?? null;
  const unavailable = busy || held.includes(role) || !!verdict?.block;
  const save = async () => {
    if (busy) return;
    setBusy(true); setNote(null);
    try {
      // Read both lists fresh: what this page showed may be older than the server's view (a model removed, a role moved to another machine).
      invalidateModelReads();
      const [raw, rows] = await Promise.all([fetchAutoRoles(), fetchInstalledModels()]);
      const fresh = { reply: parseRolesReply(raw), rows };
      const now = judgePicker(fresh, role, model.name, t);
      // Nothing is sent while a role needs fixing, or while the fresh lists add a reset the person has not been shown yet: the note under the picker says it, then they press again.
      if (now.block || (now.warn && now.warn !== verdict?.warn)) { setLists(fresh); return; }
      await setAutoRoles(now.plan.body);
      const resetOf = (why: 'gone' | 'notChat') => now.plan.cleared.filter((r) => now.plan.reasons[r] === why).map((r) => t(ROLE_KEY[r])).join(', ');
      const reset = [resetOf('gone') && t('engine.row.roleReset', { roles: resetOf('gone') }), resetOf('notChat') && t('engine.row.roleResetNotChat', { roles: resetOf('notChat') })].filter(Boolean).map((x) => ` ${x}`).join('');
      setLists({ reply: { ...fresh.reply, roles: now.plan.body, missing: {}, machine: {} }, rows });
      setNote({ ok: true, text: `${t('engine.row.roleSaved', { name: model.name, role: t(ROLE_KEY[role]) })}${reset}` });
      onSaved();
    } catch (e) { setNote({ ok: false, text: plainError(e, t('engine.row.roleFailed')) }); } finally { setBusy(false); }
  };
  return (
    <div className="flex flex-col gap-1.5">
      <div className="flex flex-wrap items-end gap-2">
        <label className="flex min-w-0 flex-col gap-1 text-xs text-fg-muted">
          {t('engine.row.useFor')}
          <select value={role} disabled={busy} onChange={(e) => { setRole(e.target.value as ChatRole); setNote(null); }}
            className="min-h-touch w-full max-w-xs rounded-md bg-field px-2 text-sm text-fg outline-none focus-visible:ring-2 focus-visible:ring-brand">
            {CHAT_ROLES.map((r) => <option key={r} value={r}>{t(ROLE_KEY[r])}{roles[r] && roles[r] !== model.name ? ` · ${t('engine.row.nowModel', { model: roles[r]! })}` : ''}</option>)}
          </select>
        </label>
        {/* aria-disabled, not disabled: a disabled button that has focus drops it to the page (the person pressed it, or the reason appeared under it).
            aria-disabled keeps it focusable and announced as dimmed, with the same look, and the reason is linked with aria-describedby. */}
        <Button variant="outline" aria-disabled={unavailable || undefined} aria-describedby={message ? messageId : undefined}
          className="aria-disabled:pointer-events-none aria-disabled:opacity-50" onClick={() => { if (!unavailable) void save(); }}>
          {busy ? t('common.saving') : t('engine.row.setRole')}
        </Button>
      </div>
      {(verdict?.block || verdict?.warn) && (
        <div className="flex min-w-0 items-start gap-2 text-xs text-fg">
          <TriangleAlert aria-hidden className={cn('mt-0.5 size-4 shrink-0', verdict.block ? 'text-danger' : 'text-fg-muted')} strokeWidth={2} />
          <p id={messageId} role={verdict.block ? 'alert' : 'status'} className="min-w-0 break-words">{verdict.block ?? verdict.warn}</p>
        </div>
      )}
      {verdict?.block && verdict.toSettings && openSettings && <Button variant="outline" size="sm" className="min-h-touch self-start" onClick={() => openSettings('Engine')}>{t('engine.row.openRoles')}</Button>}
      {note && <p role={note.ok ? 'status' : 'alert'} className={cn('text-xs', note.ok ? 'text-fg-muted' : 'text-danger')}>{note.text}</p>}
    </div>
  );
}

function ModelRow({ model, roles, admin, open, helper = false, onToggle, onChanged, onNotice }: {
  model: EngineModel; roles: AutoRoles | null; admin: boolean; open: boolean; helper?: boolean; onToggle: () => void; onChanged: () => void; onNotice: (n: Notice) => void;
}) {
  const t = useT();
  const held = helper ? [] : rolesOf(roles, model.name);
  const panel = `v2-model-${model.name.replace(/[^A-Za-z0-9_-]/g, '_')}`;
  const loadFailed = isModelLoadFailed(model);
  const meta = model.missingFile && model.sizeGB == null ? t('engine.st.notFound') : [gb(model.sizeGB), model.maxContext != null ? t('engine.row.context', { n: ctxLabel(model.maxContext) }) : null].filter(Boolean).join(' · ');
  const canHold = !helper && offeredForRole(model); // a chat model by the server's rule (not a helper, system, embedding or reranking model) whose file is here and that this engine runs
  return (
    <li data-model={model.name} data-helper={helper ? 'true' : undefined} className={cn(loadFailed && 'bg-danger/10')}>
      <button type="button" aria-expanded={open} aria-controls={open ? panel : undefined} onClick={onToggle}
        className="lrow outline-none transition-colors duration-fast hover:bg-hover focus-visible:ring-2 focus-visible:ring-ring">
        {!helper && <StatusDot state={dotFor(model)} />}
        <span className="flex min-w-0 flex-1 flex-col gap-0.5">
          <span className="t truncate" title={model.name}>{model.name}</span>
          <span className="m flex min-w-0 flex-wrap items-center gap-x-2 gap-y-1">
            <span className="tabular-nums">{meta}</span>
            {helper && <Badge variant="outline">{helperBadgeText(model, t)}</Badge>}
            {held.map((r) => <Badge key={r} variant="default">{t(ROLE_KEY[r])}</Badge>)}
            {!helper && model.suggested && <Badge variant="outline">{t('engine.suggested')}</Badge>}
            {loadFailed && <Badge variant="warning">{t('engine.st.failedLoadTitle')}</Badge>}
          </span>
          {loadFailed && <span className="text-xs text-danger">{failedReasonText(model, t)}</span>}
        </span>
        {!model.missingFile && !helper && !loadFailed && <span className="hidden shrink-0 text-xs text-fg-muted sm:inline">{modelState(model, 'engine.st.failed')}</span>}
        <ChevronDown aria-hidden className={cn('size-4 shrink-0 text-fg-subtle transition-transform duration-fast', open && 'rotate-180')} />
      </button>
      {open && (
        <div id={panel} className="@container flex min-w-0 flex-col gap-3 border-t border-border px-3 pb-3 pt-3">
          <dl className="grid grid-cols-2 gap-x-4 gap-y-2 text-xs sm:@md:grid-cols-4">
            <div><dt className="text-fg-subtle">{t('engine.col.status')}</dt><dd className={cn('text-fg', loadFailed && 'text-danger')}>{loadFailed ? t('engine.st.failedLoadTitle') : modelState(model, 'engine.st.failedLoad')}</dd></div>
            <div><dt className="text-fg-subtle">{t('engine.col.size')}</dt><dd className="tabular-nums text-fg">{gb(model.sizeGB)}</dd></div>
            <div><dt className="text-fg-subtle">{t('engine.col.context')}</dt><dd className="tabular-nums text-fg">{model.maxContext != null ? t('engine.row.tokens', { n: ctxLabel(model.maxContext) }) : '—'}</dd></div>
            <div><dt className="text-fg-subtle">{t('engine.col.roles')}</dt><dd className="text-fg">{helper ? helperBadgeText(model, t) : held.length ? held.map((r) => t(ROLE_KEY[r])).join(', ') : t('engine.row.noRole')}</dd></div>
          </dl>
          {loadFailed && <p role="alert" className="text-xs text-danger">{failedReasonText(model, t)}</p>}
          {model.labels.length > 0 && <p className="text-xs text-fg-subtle">{t('engine.row.reported', { labels: model.labels.join(', ') })}</p>}
          {admin && <ModelAdminControls model={model} onChanged={onChanged} onNotice={onNotice} />}
          {admin && canHold && <EngineModelEstimate model={model.name} />}
          {admin && canHold && <RolePicker model={model} roles={roles} onSaved={() => { notifyModelsChanged(); onChanged(); }} />}
        </div>
      )}
    </li>
  );
}

/** The models on this server, split into Chat models (loaded now / ready), collapsed Helper models, and entries whose file the app cannot find. */
export function Models({ models, error, roles, admin, onChanged, onNotice }: { models: InstalledModel[] | null; error: string | null; roles: AutoRoles | null; admin: boolean; onChanged: () => void; onNotice: (n: Notice) => void }) {
  const t = useT();
  const [open, setOpen] = useState<string | null>(null);
  const [showHelpers, setShowHelpers] = useState(false);
  const [showMissing, setShowMissing] = useState(false);
  if (error) return <p role="alert" className="rounded-lg px-3 py-4 text-sm text-danger bg-danger/10">{error}</p>;
  if (!models) return <p className="px-1 py-4 text-sm text-fg-subtle">{t('engine.loadingModels')}</p>;
  if (models.length === 0) return <p className="px-1 py-4 text-sm text-fg-subtle">{admin ? t('engine.grp.emptyAdmin') : t('engine.noModels')}</p>;
  const chatModels = models.filter((m) => !m.missingFile && isChatKindRow(m));
  const helpers = models.filter((m) => !m.missingFile && !isChatKindRow(m));
  const missing = models.filter((m) => m.missingFile);
  const by = (g: Exclude<ModelGroup, 'notFound'>) => chatModels.filter((m) => groupOf(m) === g);
  const row = (m: EngineModel, helper = false) => <ModelRow key={m.name} model={m} roles={roles} admin={admin} open={open === m.name} helper={helper} onToggle={() => setOpen(open === m.name ? null : m.name)} onChanged={onChanged} onNotice={onNotice} />;
  const group = (g: Exclude<ModelGroup, 'notFound'>, title: string, empty: string) => {
    const list = by(g);
    return (
      <section aria-labelledby={`v2-models-${g}`} className="flex flex-col gap-2">
        <h3 id={`v2-models-${g}`} tabIndex={-1} className="flex items-baseline gap-2 text-sm font-medium text-fg outline-none">{title}<span className="text-xs font-normal tabular-nums text-fg-subtle">{list.length}</span></h3>
        {list.length === 0 ? <p className="text-xs text-fg-subtle">{empty}</p> : <ul className="list">{list.map((m) => row(m, false))}</ul>}
      </section>
    );
  };
  return (
    <div role="region" aria-label={t('engine.installed')} className="flex flex-col gap-6">
      <section aria-labelledby="v2-models-chat" className="flex flex-col gap-4">
        <h2 id="v2-models-chat" className="flex items-baseline gap-2 text-base font-medium text-fg">{t('engine.grp.chat')}<span className="text-xs font-normal tabular-nums text-fg-subtle">{chatModels.length}</span></h2>
        {group('loaded', t('engine.grp.loaded'), t('engine.grp.loadedEmpty'))}
        {(by('ready').length > 0 || (chatModels.length > 0 && by('loaded').length === chatModels.length)) && group('ready', t('engine.grp.ready'), t('engine.grp.readyEmpty'))}
        {by('pending').length > 0 && (
          <section aria-labelledby="v2-models-pending" className="flex flex-col gap-2">
            <h3 id="v2-models-pending" tabIndex={-1} className="flex items-baseline gap-2 text-sm font-medium text-fg outline-none">{t('engine.st.pending')}<span className="text-xs font-normal tabular-nums text-fg-subtle">{by('pending').length}</span></h3>
            <p className="text-xs text-fg-subtle">{t('engine.grp.pendingExplain')}</p>
            <ul className="list">{by('pending').map((m) => row(m, false))}</ul>
          </section>
        )}
        {by('failed').length > 0 && (
          <section aria-labelledby="v2-models-failed" className="flex flex-col gap-2">
            <h3 id="v2-models-failed" tabIndex={-1} className="flex items-baseline gap-2 text-sm font-medium text-danger outline-none">{t('engine.st.failedLoadTitle')}<span className="text-xs font-normal tabular-nums text-fg-subtle">{by('failed').length}</span></h3>
            <ul className="list">{by('failed').map((m) => row(m, false))}</ul>
          </section>
        )}
      </section>
      {helpers.length > 0 && (
        <section aria-labelledby="v2-models-helpers" className="flex flex-col gap-2">
          <h2 id="v2-models-helpers" className="text-sm font-medium text-fg">
            <button type="button" aria-expanded={showHelpers} aria-controls="v2-models-helpers-list" onClick={() => setShowHelpers(!showHelpers)}
              className="-mx-1 flex min-h-touch items-center gap-2 rounded-md px-1 text-left outline-none hover:text-fg focus-visible:ring-2 focus-visible:ring-ring">
              <ChevronRight aria-hidden className={cn('size-4 text-fg-subtle transition-transform duration-fast', showHelpers && 'rotate-90')} />
              {t('engine.grp.helpers')}<span className="text-xs font-normal tabular-nums text-fg-subtle">{helpers.length}</span>
            </button>
          </h2>
          <p className="text-xs text-fg-subtle">{t('engine.grp.helpersExplain')}</p>
          <div id="v2-models-helpers-list" hidden={!showHelpers}>
            {showHelpers && <ul className="list">{helpers.map((m) => row(m, true))}</ul>}
          </div>
        </section>
      )}
      {missing.length > 0 && (
        <section aria-labelledby="v2-models-notFound" className="flex flex-col gap-2">
          <h2 id="v2-models-notFound" className="text-sm font-medium text-fg">
            <button type="button" aria-expanded={showMissing} aria-controls="v2-models-notFound-list" onClick={() => setShowMissing(!showMissing)}
              className="-mx-1 flex min-h-touch items-center gap-2 rounded-md px-1 text-left outline-none hover:text-fg focus-visible:ring-2 focus-visible:ring-ring">
              <ChevronRight aria-hidden className={cn('size-4 text-fg-subtle transition-transform duration-fast', showMissing && 'rotate-90')} />
              {t('engine.grp.notFound')}<span className="text-xs font-normal tabular-nums text-fg-subtle">{missing.length}</span>
            </button>
          </h2>
          <p className="text-xs text-fg-subtle">{t('engine.nf.explain')}</p>
          <div id="v2-models-notFound-list" hidden={!showMissing} className="flex flex-col gap-2">
            {showMissing && (
              <>
                {admin && <CleanUpMissing models={models} onChanged={onChanged} onNotice={onNotice} />}
                <ul className="flex flex-col gap-1.5">{missing.map((m) => row(m, false))}</ul>
              </>
            )}
          </div>
        </section>
      )}
    </div>
  );
}

const HEAT = ['bg-selected', 'bg-brand/25', 'bg-brand/50', 'bg-brand/75', 'bg-brand'];

/* ── The tabs: the server's own numbers, an honest empty state when there is nothing. ── */

const jobStatus = (status: string): string => (status === 'queued' ? t('engine.job.queued') : status === 'done' ? t('engine.job.done') : status === 'canceled' || status === 'cancelled' ? t('engine.job.cancelled') : status);

function RealDownloads({ onFinished, refreshKey = 0, now = false }: { onFinished?: () => void; refreshKey?: number; now?: boolean }) {
  const t = useT();
  const { data: jobs, error, status, reload } = usePolled(fetchDownloadJobs, 3000, (v) => v.some((j) => j.status === 'queued' || j.status === 'downloading'));
  const [failure, setFailure] = useState('');
  const [cancelling, setCancelling] = useState<string | null>(null);
  const [asking, setAsking] = useState<DownloadJob | null>(null);
  const [setUp, setSetUp] = useState<Notice | null>(null);
  // A new download was queued or updated elsewhere: read the list again (the page keeps this list mounted, so what it is watching and its messages stay).
  const firstKey = useRef(refreshKey);
  useEffect(() => { if (refreshKey !== firstKey.current) reload(); }, [refreshKey]); // eslint-disable-line react-hooks/exhaustive-deps
  useEffect(() => {
    window.addEventListener(DOWNLOADS_CHANGED, reload);
    return () => window.removeEventListener(DOWNLOADS_CHANGED, reload);
  }, []); // eslint-disable-line react-hooks/exhaustive-deps
  // Shared server-driven reconciler (download-setup.ts), identical to DownloadsTray.
  const watcher = useRef(createDownloadWatcher());
  useEffect(() => {
    if (!jobs) return;
    reconcileDownloads(jobs, watcher.current, {
      onNotice: (n) => setSetUp({ ok: n.ok, text: t(n.key, { name: n.name }) }),
      onChanged: () => { notifyDownloadsChanged(); notifyModelsChanged(); onFinished?.(); },
    });
  }, [jobs]); // eslint-disable-line react-hooks/exhaustive-deps
  // `now`: what was over when the page opened is no news; everything else is, also one that failed before it was ever seen running.
  const over = useRef<Set<string> | null>(null);
  if (error && !jobs) return <p role="alert" className="rounded-lg bg-surface px-3 py-4 text-sm text-fg-muted">{error}</p>;
  if (!jobs) return now ? null : <p className="px-1 py-4 text-sm text-fg-subtle">{t('engine.dl.reading')}</p>;
  const running = (j: DownloadJob) => j.status === 'queued' || j.status === 'downloading';
  over.current ??= new Set(jobs.filter((j) => !running(j)).map((j) => j.id));
  const shown = [...jobs.filter(running), ...jobs.filter((j) => !running(j) && (!now || !over.current!.has(j.id))).slice(0, 5)];
  if (now && !shown.length && !setUp && !error) return null;
  const pollStopped = status === 401 || status === 403;
  const cancel = (id: string) => { if (cancelling) return; setFailure(''); setCancelling(id); void cancelDownloadJob(id).then(reload).catch((e: unknown) => setFailure(plainError(e, t('engine.dl.cancelFailed')))).finally(() => { setCancelling(null); setAsking(null); }); };
  const jobName = (j: DownloadJob) => j.filename || j.repo;
  return (
    <div data-engine-downloads="" className={cn('flex flex-col gap-4', now && 'rounded-lg bg-surface p-4')}>
      <h2 className="text-sm font-medium">{t('engine.dl.title')}</h2>
      {shown.length === 0 && <p className="text-sm text-fg-subtle">{t('engine.dl.none')}</p>}
      {error && <p role="alert" data-dl-poll-error className="text-sm text-danger">{t(pollStopped ? 'ai.dl.pollStopped' : 'ai.dl.pollLost')}</p>}
      {setUp && <p role={setUp.ok ? 'status' : 'alert'} className={cn('text-sm', setUp.ok ? 'text-fg-muted' : 'text-danger')}>{setUp.text}</p>}
      {failure && <p role="alert" className="text-sm text-danger">{failure}</p>}
      {shown.map((j) => (
        <div key={j.id} className="flex flex-col gap-1.5">
          <div className="flex items-center gap-2 text-sm">
            <span className="flex-1 truncate" title={j.repo}>{jobName(j)}</span>
            <span className={cn('text-xs', j.status === 'error' ? 'text-danger' : 'text-fg-subtle')}>
              {j.status === 'downloading' ? `${Math.round(j.pct)}%${j.etaH ? ` · ${j.etaH}` : ''}` : j.status === 'error' ? t(downloadErrorKey(j.error)) : jobStatus(j.status)}
            </span>
            {running(j) && <Button size="icon-sm" variant="ghost" disabled={cancelling !== null} aria-label={t('engine.dl.cancelName', { name: jobName(j) })} onClick={() => { setFailure(''); setAsking(j); }}><X /></Button>}
          </div>
          {j.status === 'downloading' && <Progress value={j.pct} aria-label={t('engine.dl.progressName', { name: j.filename })} />}
        </div>
      ))}
      <AlertDialog open={!!asking} onOpenChange={(o) => { if (!o && !cancelling) setAsking(null); }}>
        <AlertDialogContent>
          <AlertDialogHeader>
            <AlertDialogTitle className="break-words">{t('engine.dl.cancelTitle', { name: asking ? jobName(asking) : '' })}</AlertDialogTitle>
            <AlertDialogDescription>{t('engine.dl.cancelBody')}</AlertDialogDescription>
          </AlertDialogHeader>
          <AlertDialogFooter>
            <AlertDialogCancel disabled={cancelling !== null}>{t('engine.dl.keepGoing')}</AlertDialogCancel>
            <AlertDialogAction className={buttonVariants({ variant: 'destructive' })} disabled={cancelling !== null} onClick={(e) => { e.preventDefault(); if (asking) cancel(asking.id); }}>{cancelling ? t('engine.dl.cancelling') : t('engine.dl.cancelConfirm')}</AlertDialogAction>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>
    </div>
  );
}

function RealAutoTune({ model }: { model: string }) {
  return <EngineAutoTune model={model} />;
}

/** The auto-tunes waiting for the owner's OK. A server without the queue route (404) says so; nothing here starts a run by itself. */
function TuneQueue() {
  const t = useT();
  const { data, error, reload } = usePolled(async () => ({ items: await fetchTuneQueue() }), 5000, (v) => !!v.items?.some((q) => q.state === 'running'));
  const [busy, setBusy] = useState<string | null>(null);
  const [failure, setFailure] = useState('');
  const { may, answered } = useMayTune(!!data?.items?.some((q) => q.state === 'waiting'));
  const start = (id: string, model: string) => {
    if (busy) return;
    setBusy(id); setFailure('');
    startQueuedTune(id, model).then(reload).catch((e: unknown) => setFailure(e instanceof HandTunedError ? t('engine.tune.handsOff') : plainError(e, t('ai.tune.startFailed')))).finally(() => setBusy(null));
  };
  const items = data?.items ?? null;
  return (
    <section data-tune-queue aria-labelledby="v2-tune-queue" className="flex flex-col gap-2">
      <h2 id="v2-tune-queue" className="text-sm font-medium text-fg">{t('engine.tune.queueTitle')}</h2>
      {error && !data ? <p role="alert" className="text-sm text-fg-muted">{t('engine.tune.queueFailed')}</p>
        : !data ? <p className="text-sm text-fg-subtle">{t('engine.tune.reading')}</p>
          : items === null ? <p data-tune-queue-unavailable className="text-sm text-fg-subtle">{t('engine.tune.queueNotAvailable')}</p>
            : items.length === 0 ? <p className="text-sm text-fg-subtle">{t('engine.tune.queueNone')}</p>
              : (
                <ul className="flex flex-col gap-1.5">
                  {items.map((q) => (
                    <li key={q.id} data-queued-tune={q.id} className="flex flex-wrap items-center justify-between gap-2 rounded-lg bg-field px-3 py-2">
                      <span className="flex min-w-0 flex-col">
                        <span className="truncate text-sm text-fg" title={q.repo}>{q.model || q.file}</span>
                        <span className="text-xs text-fg-muted">{t(`ai.tune.${q.state}` as 'ai.tune.waiting')}</span>
                      </span>
                      {q.state === 'waiting' && answered && !may([q.model]) && <span data-queued-hands-off className="text-xs text-fg-subtle">{t('engine.tune.handsOff')}</span>}
                      {q.state === 'waiting' && may([q.model]) && (
                        <span className="flex flex-wrap items-center gap-2">
                          <span className="text-xs text-fg-subtle">{t('ai.tune.startNote')}</span>
                          <Button size="sm" className="min-h-touch" disabled={busy !== null} onClick={() => start(q.id, q.model)}>{t('ai.tune.start')}</Button>
                        </span>
                      )}
                    </li>
                  ))}
                </ul>
              )}
      {failure && <p role="alert" className="text-sm text-danger">{failure}</p>}
    </section>
  );
}

const SERVICE_KEY = {
  chatFast: 'engine.svc.chatFast', chatSmart: 'engine.svc.chatSmart', chatCode: 'engine.svc.chatCode', chatCreative: 'engine.svc.chatCreative', vision: 'engine.svc.vision', decision: 'engine.svc.decision',
  sensitivity: 'engine.svc.sensitivity', embedding: 'engine.svc.embedding', reranker: 'engine.svc.reranker', ocr: 'engine.svc.ocr', documents: 'engine.svc.documents',
} as const satisfies Record<MachineServiceId, string>;
const serviceLabel = (id: string): string => (id in SERVICE_KEY ? t(SERVICE_KEY[id as MachineServiceId]) : id);

function RealMachines() {
  const t = useT();
  const { data, error } = usePolled<MachinesView>(() => fetchMachines(), 60_000, () => false);
  if (error && !data) return <p role="alert" className="rounded-lg px-3 py-4 text-sm text-fg-muted bg-surface">{error}</p>;
  if (!data) return <p className="px-1 py-4 text-sm text-fg-subtle">{t('engine.mach.reading')}</p>;
  const merged = mergeDuplicateMachines(data);
  if (merged.machines.length === 0) return <p className="text-sm text-fg-subtle">{t('engine.mach.none')}</p>;
  return (
    <div className="flex flex-col gap-3">
      <div className="grid gap-3 md:grid-cols-2">
        {merged.machines.map((m) => {
          const here = servicesOnMachine(m, merged.services, merged.idMap);
          const label = machineDisplayName(m, merged.services, t('engine.mach.primaryHost'));
          const tipKey = machineTitleTipKey(m);
          return (
            <Card key={m.id}>
              <CardHeader><CardTitle title={tipKey ? t(tipKey) : undefined}>{label}</CardTitle></CardHeader>
              {m.address && <span className="text-xs text-fg-subtle">{m.address}</span>}
              <div className="flex flex-col gap-1 pt-1">
                {here.length === 0 && <span className="text-sm text-fg-subtle">{t('engine.mach.nothing')}</span>}
                {here.map((sv) => (
                  <span key={sv.id} className="flex items-center justify-between gap-2 text-sm">
                    <span className="text-fg-muted">{serviceLabel(sv.id)}</span>
                    {sv.model && <span className="truncate font-mono text-xs text-fg-subtle">{sv.model}</span>}
                  </span>
                ))}
              </div>
            </Card>
          );
        })}
      </div>
    </div>
  );
}

const HOUR_H = ['h-1', 'h-2', 'h-4', 'h-6', 'h-8'] as const;
const formatHour = (h: number) => `${String(Math.max(0, Math.min(23, Math.floor(h)))).padStart(2, '0')}:00`;

function UsageBody({ aggregate }: { aggregate: boolean }) {
  const t = useT();
  const { data, error } = usePolled<UsageSummary>(() => (aggregate ? fetchUsage(true) : fetchUsage()), 60_000, () => false);
  if (error && !data) return <p role="alert" className="rounded-lg px-3 py-4 text-sm text-fg-muted bg-surface">{error}</p>;
  if (!data) return <p className="px-1 py-4 text-sm text-fg-subtle">{t('engine.use.reading')}</p>;
  const tiles = [
    { label: t('engine.use.replies'), value: compactCount(data.allTime.replies) },
    { label: t('engine.use.tokens'), value: compactCount(data.allTime.output) },
    { label: t('engine.use.activeDays'), value: String(data.activeDays) },
    { label: t('engine.use.currentStreak'), value: t.plural('engine.use.days', data.currentStreak) },
    { label: t('engine.use.streak'), value: t.plural('engine.use.days', data.longestStreak) },
    { label: t('engine.use.last7'), value: t('engine.use.repliesCount', { count: compactCount(data.last7.replies) }) },
    { label: t('engine.use.last30'), value: t('engine.use.repliesCount', { count: compactCount(data.last30.replies) }) },
    ...(data.peakHour ? [{ label: t('engine.use.peakHour'), value: `${formatHour(data.peakHour.hour)} · ${compactCount(data.peakHour.replies)}` }] : []),
    ...(data.models[0] ? [{ label: t('engine.use.mostUsed'), value: data.models[0].name }] : []),
  ];
  const grid = usageGrid(data.days, 20);
  const maxHour = Math.max(0, ...data.hours);
  return (
    <Card>
      {aggregate && data.aggregate && (
        <p className="text-xs text-fg-subtle" data-usage-aggregate-note>
          {t.plural('engine.use.accountsCount', data.aggregate.accounts)}
          {data.aggregate.unreadableAccounts > 0 ? ` · ${t.plural('engine.use.unreadableAccounts', data.aggregate.unreadableAccounts)}` : ''}
        </p>
      )}
      <div className="@container">
      <div className="grid grid-cols-2 gap-4 md:@lg:grid-cols-4">
        {tiles.map((tile) => (
          <div key={tile.label} className="min-w-0">
            <div className="text-xs text-fg-subtle">{tile.label}</div>
            <div className="truncate text-lg font-heading tabular-nums">{tile.value}</div>
          </div>
        ))}
      </div>
      </div>
      {data.allTime.replies === 0 && <p className="text-sm text-fg-subtle">{t('engine.use.noReplies')}</p>}
      <div className="flex flex-col gap-2 border-t border-border pt-4">
        <div className="flex items-center justify-between gap-2 text-xs text-fg-subtle">
          <span>{t('engine.use.activity')}</span>
          <span className="flex items-center gap-1">
            <span>{t('engine.use.less')}</span>
            {HEAT.map((cls, i) => <span key={i} aria-hidden className={cn('size-2.5 rounded-sm', cls)} />)}
            <span>{t('engine.use.more')}</span>
          </span>
        </div>
        <div className="flex gap-1 overflow-x-auto" role="img" aria-label={t('engine.use.gridAria')}>
          {grid[0].map((_, w) => (
            <div key={w} className="flex flex-col gap-1">
              {grid.map((row, d) => <span key={d} className={cn('size-3 rounded-sm', row[w] < 0 ? 'bg-transparent' : HEAT[row[w]])} />)}
            </div>
          ))}
        </div>
      </div>
      {maxHour > 0 && (
        <div className="flex flex-col gap-2 border-t border-border pt-4" data-usage-hours>
          <div className="flex items-center justify-between gap-2 text-xs text-fg-subtle">
            <span>{t('engine.use.byHour')}</span>
            <span>{data.timeZone}</span>
          </div>
          <div className="grid grid-cols-24 items-end gap-1 h-9" role="img" aria-label={t('engine.use.byHourAria')}>
            {data.hours.slice(0, 24).map((n, h) => {
              const lvl = n <= 0 ? 0 : Math.min(4, Math.max(1, Math.ceil((n / maxHour) * 4)));
              return <span key={h} title={`${formatHour(h)} · ${n}`} className={cn('w-full rounded-sm', HOUR_H[lvl], HEAT[lvl])} />;
            })}
          </div>
          <div className="flex justify-between text-xs text-fg-subtle tabular-nums">
            <span>00:00</span><span>06:00</span><span>12:00</span><span>18:00</span><span>23:00</span>
          </div>
        </div>
      )}
      {data.models.length > 0 && (
        <div className="flex flex-col gap-2 border-t border-border pt-4" data-usage-models>
          <h3 className="text-xs font-medium text-fg-subtle">{t('engine.use.modelsTitle')}</h3>
          <ul className="flex flex-col divide-y divide-border">
            {data.models.map((m) => (
              <li key={m.name} className="flex flex-wrap items-center justify-between gap-2 py-2 text-sm">
                <span className="min-w-0 truncate font-medium text-fg">{m.name}</span>
                <span className="flex flex-wrap items-center gap-3 text-xs text-fg-subtle tabular-nums">
                  <span>{t('engine.use.repliesCount', { count: compactCount(m.replies) })}</span>
                  <span>{t('engine.use.tokensInOut', { input: compactCount(m.input), output: compactCount(m.output) })}</span>
                </span>
              </li>
            ))}
          </ul>
        </div>
      )}
      {data.tools.length > 0 && (
        <div className="flex flex-col gap-2 border-t border-border pt-4" data-usage-tools>
          <h3 className="text-xs font-medium text-fg-subtle">{t('engine.use.toolsTitle')}</h3>
          <ul className="flex flex-wrap gap-2">
            {data.tools.map((tool) => (
              <li key={tool.name} className="flex items-center gap-1.5 rounded-full bg-field px-2.5 py-1 text-xs text-fg-muted tabular-nums">
                <span className="truncate">{tool.name}</span>
                <span className="text-fg-subtle">{compactCount(tool.calls)}</span>
              </li>
            ))}
          </ul>
        </div>
      )}
    </Card>
  );
}

function RealUsage({ isAdmin = false }: { isAdmin?: boolean }) {
  const t = useT();
  const [aggregate, setAggregate] = useState(false);
  const activeAggregate = isAdmin && aggregate;
  return (
    <div className="flex flex-col gap-3">
      {isAdmin && (
        <div className="flex items-center gap-2" role="group" aria-label={t('engine.use.scopeAria')}>
          <Button variant={!activeAggregate ? 'default' : 'ghost'} size="sm" data-usage-scope="mine" aria-pressed={!activeAggregate} onClick={() => setAggregate(false)}>
            {t('engine.use.scopeMine')}
          </Button>
          <Button variant={activeAggregate ? 'default' : 'ghost'} size="sm" data-usage-scope="all" aria-pressed={activeAggregate} onClick={() => setAggregate(true)}>
            {t('engine.use.scopeAll')}
          </Button>
        </div>
      )}
      {!activeAggregate && <AgentsUsageTodayCard />}
      <UsageBody key={activeAggregate ? 'all' : 'mine'} aggregate={activeAggregate} />
    </div>
  );
}

/** `now`: only what runs, or ran while this page was open, and nothing at all when there is none. */
export function Downloads({ onFinished, refreshKey, now }: { onFinished?: () => void; refreshKey?: number; now?: boolean } = {}) { return <RealDownloads onFinished={onFinished} refreshKey={refreshKey} now={now} />; }
export function AutoTune({ model }: { model: string }) { return <RealAutoTune key={model} model={model} />; }

/** The models an auto-tune can be for: chat models with a file here that the engine runs itself (not helper, embedding, reranking or system ones). */
export const tunableModels = (models: readonly InstalledModel[] | null): InstalledModel[] => (models ?? []).filter((m) => !m.missingFile && !m.servedElsewhere && !m.sidecarProtected && isChatModelRow(m));

/** Auto-tune for one chosen model (the classic page tuned the selected model): Smart's model first, else the first chat model. */
function AutoTunePicker({ models, roles }: { models: InstalledModel[] | null; roles: AutoRoles | null }) {
  const t = useT();
  const list = tunableModels(models);
  const fallback = (roles?.smart && list.some((m) => m.name === roles.smart) ? roles.smart : list[0]?.name) ?? '';
  const [picked, setPicked] = useState<string | null>(null);
  const model = picked && list.some((m) => m.name === picked) ? picked : fallback;
  if (!models) return <p className="px-1 py-4 text-sm text-fg-subtle">{t('engine.loadingModels')}</p>;
  if (list.length === 0) return <p className="px-1 py-4 text-sm text-fg-subtle">{t('engine.tune.noChatModels')}</p>;
  return (
    <div className="flex flex-col gap-4">
      <label className="flex min-w-0 flex-col gap-1 text-xs text-fg-muted">
        {t('engine.tune.modelLabel')}
        <select value={model} onChange={(e) => setPicked(e.target.value)}
          className="min-h-touch w-full max-w-sm rounded-md bg-field px-2 text-sm text-fg outline-none focus-visible:ring-2 focus-visible:ring-brand">
          {list.map((m) => <option key={m.name} value={m.name}>{m.name}</option>)}
        </select>
      </label>
      <AutoTune model={model} />
      <EngineCalibration model={model} />
    </div>
  );
}
export function Machines() { return <RealMachines />; }
export function Usage({ isAdmin = false }: { isAdmin?: boolean } = {}) { return <RealUsage isAdmin={isAdmin} />; }

/** The live engine strip, from GET /api/stats (with /api/engine/devices fallback for GPU hosts whose /api/v1/backends omits GPU util):
 *  host name + up or down, tokens per second, GPU load, VRAM and engine process memory, plus a Live view trigger. */
function TelemetryStrip({
  engineHost, liveOn, isAdmin, onOpenLive, onOpenFullLive,
}: { engineHost: string | null; liveOn: boolean; isAdmin: boolean; onOpenLive?: () => void; onOpenFullLive?: () => void }) {
  const t = useT();
  const { stats, failed } = useEngineStatsState(15_000);
  // Only read /api/engine/devices when engineView is enabled for admins and /api/stats omitted GPU load;
  // re-reads on the same cadence as stats so GPU% never stays stale.
  const [devicesReading, setDevicesReading] = useState<DevicesReading | null>(null);
  const needDeviceGpu = liveOn && isAdmin && stats != null && stats.gpuPercent == null;
  useEffect(() => {
    if (!needDeviceGpu) return;
    let live = true;
    fetchDevices()
      .then((res) => { if (live && res.available) setDevicesReading(res.reading); })
      .catch(() => undefined);
    return () => { live = false; };
  }, [needDeviceGpu, stats]);
  const deviceGpuPct = (() => {
    const m = engineMachine(devicesReading, null);
    if (!m) return null;
    const g = engineGpus(m);
    const active = g.inference.length > 0 ? g.inference : g.other;
    const utils = active.map((d) => d.readouts.util).filter((n): n is number => n != null);
    return utils.length ? Math.max(...utils) : null;
  })();
  if (!stats) return failed
    ? <p role="alert" className="rounded-lg bg-danger/10 p-3 text-sm text-danger">{t('engine.tel.failed')}</p>
    : <p className="rounded-lg bg-surface p-3 text-sm text-fg-subtle">{t('engine.tel.reading')}</p>;
  const gpuPct = stats.gpuPercent ?? deviceGpuPct;
  const cell = (label: string, value: string, pct: number | null, tip?: string) => (
    <div className="flex flex-col justify-center gap-1.5">
      <span className={cn('flex gap-x-3 text-xs tabular-nums', pct == null ? 'flex-col gap-y-1' : 'justify-between')}>
        <span className="font-medium text-fg">{label}</span>
        <span title={tip} className="font-mono text-fg-muted">{value.split(' · ').map((v, i) => <span key={i} className="whitespace-nowrap">{i ? ' · ' : ''}{v}</span>)}</span>
      </span>
      {pct != null && <Progress value={Math.min(100, Math.max(0, pct))} aria-label={label} />}
    </div>
  );
  const statusHeadline = stats.up
    ? (engineHost ? t('engine.tel.hostUp', { host: engineHost }) : t('engine.tel.up'))
    : (engineHost ? t('engine.tel.hostDown', { host: engineHost }) : t('engine.tel.down'));
  const noReadings = gpuPct == null && stats.vramGb == null && stats.memoryGb == null;
  return (
    <div className="@container">
    <div className="grid gap-3 rounded-lg bg-surface p-3 md:@xl:grid-cols-telemetry">
      <div className="flex flex-col justify-center gap-0.5">
        <span className="flex items-center gap-1.5 text-sm font-medium">
          <StatusDot state={stats.up ? 'running' : 'disconnected'} /> {statusHeadline}
          {(stats.tokensPerSecond != null || stats.up) && (
            <Badge variant="outline" className="ml-auto font-mono text-xs tabular-nums">
              {stats.tokensPerSecond != null ? t('engine.tune.tokS', { n: formatFixed(stats.tokensPerSecond, 1) }) : t('engine.tel.idle')}
            </Badge>
          )}
        </span>
        <div className="flex flex-wrap items-center gap-x-2 gap-y-1">
          <span className="text-xs text-fg-subtle">{stats.requestCount != null ? t.plural('engine.tel.requests', stats.requestCount) : t('engine.tel.live')}{stats.timeToFirstToken != null ? ` · ${t('engine.tel.firstToken', { s: formatFixed(stats.timeToFirstToken, 1) })}` : ''}</span>
          {onOpenLive && (
            <button
              type="button"
              data-engine-open-live=""
              onClick={onOpenLive}
              className="inline-flex items-center gap-1 text-xs font-medium text-fg-muted underline-offset-2 hover:text-fg hover:underline focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
            >
              <Activity className="size-3" strokeWidth={1.75} aria-hidden />
              {t('engine.unified.openLive')}
            </button>
          )}
          {onOpenFullLive && (
            <button
              type="button"
              data-engine-open-full-live=""
              onClick={onOpenFullLive}
              className="inline-flex items-center gap-1 text-xs font-medium text-fg-muted underline-offset-2 hover:text-fg hover:underline focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
            >
              {t('engine.unified.fullLive')}
            </button>
          )}
        </div>
      </div>
      {noReadings
        ? <p className="flex items-center text-xs text-fg-subtle md:@xl:col-span-2">{t('engine.tel.noReadings')}</p>
        : gpuPct != null
          ? cell(t('engine.tel.gpu'), `${Math.round(gpuPct)}%`, gpuPct)
          : cell(t('engine.tel.gpu'), t('engine.tel.gpuNotMeasured'), null, t('engine.tel.gpuNotMeasuredTip'))}
      {!noReadings && cell(t('engine.tel.memory'), stats.vramGb != null || stats.memoryGb != null ? [stats.vramGb != null ? `VRAM ${formatSizeGB(stats.vramGb)}` : null, stats.memoryGb != null ? `RAM ${formatSizeGB(stats.memoryGb)}` : null].filter(Boolean).join(' · ') : '—', null)}
    </div>
    </div>
  );
}

/** Legacy deep-link aliases kept working on the unified page: #/engine/downloads opens Get a model. */
const ALIASES: Record<string, string> = { downloads: 'get' };
/** The deep links that are plain parts of the page. The older "connections" link is about accounts, so it lands on the API keys. */
export const SECTION_FOR: Record<string, string> = { models: 'models', roles: 'roles', connections: 'keys', machines: 'machines' };
/** Which tab of Provider details an address names: `#ai-models` the model library, `#ai-who` and `#who` the routing slots, anything else (`#models`, `#get`, none) the providers. */
export function providerPart(section: string): string {
  const ai = /^ai(-|$)/.test(section) ? section.slice(3) : null;
  return ai ?? (section === 'who' ? 'who' : '');
}
/** Members see the models (read only), their own cloud accounts and their usage; everything else stays with administrators. */
export const MEMBER_ENGINE_TABS = ['models', 'live', 'connections', 'usage'];

function CapabilitiesCard() {
  const t = useT();
  const [caps, setCaps] = useState<ModelCapabilities | null>(null);
  useEffect(() => {
    let live = true;
    fetchModelCapabilities()
      .then((c) => { if (live && c && typeof c.kind === 'string') setCaps(c); })
      .catch(() => { /* quiet when route absent */ });
    return () => { live = false; };
  }, []);
  if (!caps) return null;
  const kindLabel = caps.kind === 'llamacpp' ? 'llama.cpp' : caps.kind === 'lemonade' ? 'Lemonade' : t('engine.caps.kindNone');
  const rows: { id: string; label: string; on: boolean }[] = [
    { id: 'load', label: t('engine.caps.loadUnload'), on: !!(caps.load && caps.unload) },
    { id: 'download', label: t('engine.caps.download'), on: !!caps.download },
    { id: 'deleteCached', label: t('engine.caps.deleteCached'), on: !!caps.deleteCached },
    { id: 'routing', label: t('engine.caps.routing'), on: !!caps.routing },
    { id: 'presets', label: t('engine.caps.presets'), on: !!caps.presets },
    { id: 'autotune', label: t('engine.caps.autotune'), on: !!caps.autotune },
    { id: 'modelManagement', label: t('engine.caps.modelManagement'), on: !!caps.modelManagement },
  ];
  return (
    <details data-engine-capabilities="" className="group rounded-lg bg-surface">
      <summary className="flex min-h-touch cursor-pointer list-none items-center justify-between gap-3 px-4 py-3 text-sm font-medium text-fg hover:bg-hover focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring [&::-webkit-details-marker]:hidden">
        <span>{t('engine.caps.title')}</span>
        <span className="flex items-center gap-3 text-xs font-normal text-fg-subtle">
          {t('engine.caps.backend', { kind: kindLabel })}
          <ChevronRight className="size-4 shrink-0 text-fg-muted group-open:rotate-90" aria-hidden />
        </span>
      </summary>
      <dl className="grid grid-cols-1 gap-x-6 gap-y-2 border-t border-border px-4 py-3 sm:grid-cols-2">
        {rows.map((r) => (
          <div key={r.id} data-cap={r.id} data-supported={String(r.on)} className="flex items-center justify-between gap-2 text-xs">
            <dt className="text-fg-muted">{r.label}</dt>
            <dd className={r.on ? 'font-medium text-fg' : 'text-fg-subtle'}>{r.on ? t('engine.caps.yes') : t('engine.caps.no')}</dd>
          </div>
        ))}
      </dl>
    </details>
  );
}

/** The page's parts, one tap away. Scrolls inside the page: the address bar keeps its own deep links. */
function JumpNav({ admin, defaults, onOpenGet }: { admin: boolean; defaults: boolean; onOpenGet?: () => void }) {
  const t = useT();
  const items: [string, V2Key][] = [
    ...(defaults ? [['defaults', 'settings.engine.routingTitle'] as [string, V2Key]] : []),
    ...(admin ? [['roles', 'engine.jump.roles'] as [string, V2Key]] : []),
    ['models', 'engine.jump.models'],
    // In the Settings dialog, getting a model is one chip: it opens the Get a model panel and brings it into view.
    ...(admin && defaults && onOpenGet ? [['get', 'engine.tab.get'] as [string, V2Key]] : []),
    ['subscriptions', 'engine.jump.subs'],
    ['keys', 'engine.jump.keys'],
    ['machines', 'engine.jump.services'],
    ['advanced', 'engine.jump.more'],
  ];
  const jump = (id: string) => {
    if (id === 'get') { onOpenGet?.(); return; }
    const calm = window.matchMedia?.('(prefers-reduced-motion: reduce)').matches;
    const section = document.querySelector<HTMLElement>(`[data-engine-section="${id}"]`);
    if (!section) return;
    scrollPaneTo(section, calm ? 'auto' : 'smooth');
    section.tabIndex = -1;
    section.focus({ preventScroll: true });
  };
  return (
    // In the Settings dialog the chips wrap onto a second row, so none is cut off at the edge; the full page (and a phone) scrolls one row.
    <nav data-engine-jump="" aria-label={t('engine.jump.aria')} className={cn('run-stick sticky z-sticky -mx-2 -my-2 flex gap-1 bg-bg px-2 py-2', defaults ? 'flex-wrap' : 'overflow-x-auto')}>
      {items.map(([id, key]) => (
        <button key={id} type="button" data-jump={id} onClick={() => jump(id)} className="min-h-8 shrink-0 rounded-full bg-surface px-3 text-xs font-medium text-fg-muted transition-colors duration-instant hover:bg-hover hover:text-fg focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring phone:min-h-touch">
          {t(key)}
        </button>
      ))}
    </nav>
  );
}

/** Calm collapsible disclosure row used on the unified Models & connections page so secondary capabilities stay one click away without 8 sub-tabs. */
function UnifiedDisclosure({
  id, title, open, onToggle, children,
}: { id: string; title: string; open: boolean; onToggle: () => void; children: React.ReactNode }) {
  const panelId = `v2-engine-panel-${id}`;
  return (
    <div data-engine-disclosure={id} className="scroll-mt-14 rounded-lg bg-surface">
      <button
        type="button"
        data-engine-toggle={id}
        aria-expanded={open}
        aria-controls={open ? panelId : undefined}
        onClick={onToggle}
        className="flex min-h-touch w-full items-center justify-between gap-3 px-4 py-3 text-left text-sm font-medium text-fg transition-colors duration-instant hover:bg-hover focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
      >
        <span>{title}</span>
        {open ? <ChevronDown className="size-4 shrink-0 text-fg-muted" aria-hidden /> : <ChevronRight className="size-4 shrink-0 text-fg-muted" aria-hidden />}
      </button>
      {open && (
        <div id={panelId} className="border-t border-border px-4 py-4">
          {children}
        </div>
      )}
    </div>
  );
}

/** In the Settings dialog: the part the address asks for (its fragment) and what goes above the server's sections. */
export interface EngineEmbed { section: string; lead: React.ReactNode }

/** The Models page: its home (every kind of model, four things to do), or, where the address names a part, everything with that part in view. A server that
 *  doesn't say what its services use has no home: then it is everything, as before. */
export function EngineSurface(props: { defaultTab?: string; embedded?: EngineEmbed } = {}) {
  const t = useT();
  const session = useContext(SessionContext);
  const sub = useSubroute();
  const part = props.defaultTab || (props.embedded ? props.embedded.section : sub);
  const wanted = session?.user.role === 'admin' && !part;
  const { home, reload } = useModelsHome(wanted);
  const liveOn = useFeature('engineView').on;
  useModelsChanged(reload);
  const alone = session?.user.role === 'admin' && !props.defaultTab && (part === 'add' || part === 'free') ? part : null;
  if (!alone && (!wanted || home.state === 'absent' || home.state === 'failed')) return <EngineEverything {...props} />;
  const body = alone ? <EngineAlone key={alone} part={alone} />
    : home.state !== 'ready' ? <p role="status" className="text-sm text-fg-subtle">{t('engine.loadingModels')}</p>
    : <ModelsHome facts={home} onAgain={reload} onLive={liveOn ? () => go('engine', 'live') : undefined} onAdd={() => go('engine', 'add')} onFree={() => go('engine', 'free')} onAll={() => go('engine', 'all')} onCloud={() => openSettingsPage('accounts-ai')} />;
  return props.embedded ? body : <SurfaceLayout title={t('engine.page.title')}><Column width="page" className="py-10 max-sm:py-4">{body}</Column></SurfaceLayout>;
}

/** One thing to do from the Models page, on a page of its own: the search with what it finds, or the models here with what can be removed. The long page holds both too. */
function EngineAlone({ part }: { part: 'add' | 'free' }) {
  const t = useT();
  const [models, setModels] = useState<InstalledModel[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [roles, setRoles] = useState<AutoRoles | null>(null);
  const [notice, setNotice] = useState<Notice | null>(null);
  const [queued, setQueued] = useState(0);
  const top = useRef<HTMLDivElement>(null);
  // What he has just started stands above the results, and the results may be long.
  useEffect(() => { if (queued) top.current?.scrollIntoView({ block: 'start' }); }, [queued]);
  const [host, setHost] = useState<string | null>(null);
  const asked = useRef(0);
  const refresh = useCallback(() => {
    if (part !== 'free') return;
    const mine = ++asked.current;
    fetchInstalledModels().then((rows) => { if (mine === asked.current) { setModels(rows); setError(null); } }).catch((e: unknown) => { if (mine === asked.current) setModels((was) => { if (!was) setError(plainError(e, t('engine.listFailed'))); return was; }); });
    fetchAutoRoles().then((r) => { if (mine === asked.current) setRoles(r.roles); }).catch(() => undefined);
  }, [part]); // eslint-disable-line react-hooks/exhaustive-deps
  useEffect(() => { refresh(); return () => { asked.current += 1; }; }, [refresh]);
  useModelsChanged(refresh);
  useEffect(() => {
    let live = true;
    if (part === 'add') fetchMachines().then((v) => { if (live) setHost(engineHostName(v)); }).catch(() => undefined);
    return () => { live = false; };
  }, [part]);
  return (
    <div ref={top} data-engine-alone={part} className="flex scroll-mt-14 flex-col gap-6">
      <Button variant="link" data-engine-home="" className="h-auto self-start px-0 text-xs phone:min-h-touch" onClick={() => go('engine')}>{t('engine.home.back')}</Button>
      {part === 'add' ? <><Downloads refreshKey={queued} now /><GetModel machine={host} onQueued={() => setQueued((n) => n + 1)} /></> : (
        <>
          <div className="flex flex-col gap-1"><h2 className="text-base font-semibold text-fg">{t('engine.home.free')}</h2><p className="text-xs text-fg-subtle">{t('engine.home.freeSays')}</p></div>
          {notice && <p id="v2-engine-notice" tabIndex={-1} role={notice.ok ? 'status' : 'alert'} className={cn('break-words text-sm outline-none', notice.ok ? 'text-fg-muted' : 'text-danger')}>{notice.text}</p>}
          <Models models={models} error={error} roles={roles} admin onChanged={refresh} onNotice={setNotice} />
        </>
      )}
    </div>
  );
}

function EngineEverything({ defaultTab: routeTab, embedded }: { defaultTab?: string; embedded?: EngineEmbed } = {}) {
  const t = useT();
  const [models, setModels] = useState<InstalledModel[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [roles, setRoles] = useState<AutoRoles | null>(null);
  const [notice, setNotice] = useState<Notice | null>(null);
  const [queuedCount, setQueuedCount] = useState(0);
  const [engineHost, setEngineHost] = useState<string | null>(null);
  const urlSub = useSubroute();
  // `ai`, `ai-models` and `ai-who` are what `#/ai`, `#/ai/models` and `#/ai/who` were.
  const aiPart = embedded && /^ai(-|$)/.test(embedded.section) ? embedded.section.slice(3) : null;
  const defaultTab = aiPart !== null ? 'ai' : routeTab;
  const raw = embedded ? (aiPart ?? embedded.section) : urlSub;
  const sub = ALIASES[raw] ?? raw;
  const session = useContext(SessionContext);
  const shell = useContext(ShellContext);
  const isAdmin = session ? session.user.role === 'admin' : false;
  const liveOn = useFeature('engineView').on;
  const navFacts = useNavFacts();
  const aiOn = isAdmin || surfaceVisible('ai', navFacts);

  // Target section from deep link (e.g. #/engine/get, #/engine/ai, #/engine/autotune, #/engine/memory, #/engine/usage, #/engine/live).
  // When defaultTab is set (e.g. #/ai/models or #/ai/who where sub belongs to AiSurface), defaultTab wins.
  const KNOWN_SECTIONS = ['models', 'live', 'get', 'roles', 'connections', 'machines', 'add-service', 'ai', 'who', 'autotune', 'memory', 'usage'];
  const initialFocus = defaultTab || (KNOWN_SECTIONS.includes(sub) ? sub : '');
  const showLiveView = initialFocus === 'live' && liveOn;

  const [getOpen, setGetOpen] = useState(() => isAdmin && initialFocus === 'get');
  const [addServiceReq, setAddServiceReq] = useState(() => (initialFocus === 'add-service' ? 1 : 0));
  const handledInitialAddRef = useRef(initialFocus === 'add-service');
  // #/engine/who is the routing slot editor, which lives inside the provider details disclosure.
  const [aiOpen, setAiOpen] = useState(() => aiOn && (initialFocus === 'ai' || initialFocus === 'who'));
  const [tuneOpen, setTuneOpen] = useState(() => isAdmin && initialFocus === 'autotune');
  const [memoryOpen, setMemoryOpen] = useState(() => isAdmin && initialFocus === 'memory');
  const [usageOpen, setUsageOpen] = useState(() => initialFocus === 'usage');

  // When a deep link opens or changes, expand the matching section and scroll it into view.
  useEffect(() => {
    const target = defaultTab || (KNOWN_SECTIONS.includes(sub) ? sub : '');
    if (!target || typeof document === 'undefined') return undefined;
    if (target === 'add-service') {
      if (handledInitialAddRef.current) {
        handledInitialAddRef.current = false;
        return undefined;
      }
      setAddServiceReq((n) => n + 1);
      return undefined;
    }
    const ai = (target === 'ai' || target === 'who') && aiOn;
    if (target === 'get' && isAdmin) setGetOpen(true);
    else if (ai) setAiOpen(true);
    else if (target === 'autotune' && isAdmin) setTuneOpen(true);
    else if (target === 'memory' && isAdmin) setMemoryOpen(true);
    else if (target === 'usage') setUsageOpen(true);
    const selector = SECTION_FOR[target]
      ? `[data-engine-section="${SECTION_FOR[target]}"]`
      : target === 'get' && isAdmin
        ? '[data-engine-section="models"]'
        : ai
          ? '[data-engine-disclosure="ai"]'
          : (target === 'autotune' && isAdmin) || (target === 'memory' && isAdmin) || target === 'usage'
            ? `[data-engine-disclosure="${target}"]`
            : null;
    return selector ? holdInView(selector, '[data-engine-unified]') : undefined;
  }, [sub, defaultTab, isAdmin, aiOn]);

  // Read the list (again) after a load, unload, delete, role change or clean-up. A failed re-read keeps the list that is on screen.
  const asked = useRef(0);
  const haveList = useRef(false);
  const refresh = useCallback(() => {
    const mine = ++asked.current;
    fetchInstalledModels().then((rows) => {
      if (mine !== asked.current) return;
      haveList.current = true; setModels(rows); setError(null);
    }).catch((e: unknown) => { if (mine === asked.current && !haveList.current) setError(plainError(e, t('engine.listFailed'))); });
    if (isAdmin) fetchAutoRoles().then((r) => { if (mine === asked.current) setRoles(r.roles); }).catch(() => undefined);
  }, [isAdmin]); // eslint-disable-line react-hooks/exhaustive-deps
  useEffect(() => { refresh(); return () => { asked.current += 1; }; }, [refresh]);
  const handleMachines = useCallback((v: MachinesView) => { setEngineHost(engineHostName(v)); }, []);
  useModelsChanged(refresh);

  // The slot editor is the only thing that changes routing from here, so the button exists only where the server has slots.
  const aiPaneOn = useFeature('aiPane').on;
  const aiProvidersOn = useFeature('aiProviders').on;
  const slotsOn = useSlotsAvailable(isAdmin && aiPaneOn && aiProvidersOn);
  const changeRoles = slotsOn ? () => {
    if (raw !== 'who') { go('engine', 'who'); return; }
    // Already on #/engine/who: no hashchange will follow, so open the editor and bring it back into view here.
    setAiOpen(true);
    holdInView('[data-engine-disclosure="ai"]', '[data-engine-unified]');
  } : undefined;

  // The "Get a model" chip: the address names the part (its deep link opens the panel). When it already does, no hashchange
  // follows (the panel may have been hidden since), so open the panel and bring it into view here.
  const openGet = embedded && isAdmin ? () => {
    if (sub !== 'get') { go('engine', 'get'); return; }
    setGetOpen(true);
    holdInView('[data-engine-section="models"]', '[data-engine-unified]');
  } : undefined;

  const counts = models ? { loaded: models.filter((m) => !m.missingFile && isResident(m)).length, all: models.filter((m) => !m.missingFile).length } : null;
  // Inside the Settings dialog the live view opens in the page: the side drawer would be a second dialog on top.
  const drawer = embedded ? undefined : shell?.setEngineDrawerOpen;
  const openLive = liveOn
    ? (drawer ? () => drawer(true) : () => go('engine', 'live'))
    : undefined;
  const openFullLive = liveOn && drawer ? () => go('engine', 'live') : undefined;

  const headed = embedded === undefined;
  const isMember = isAdmin === false;
  const countsOnly = counts !== null || isMember;
  const body = (
        <div data-engine-unified="" className="flex flex-col gap-8 max-sm:gap-6">
        {/* The Settings page has its own heading, so only what it does not say is repeated there. */}
        {isAdmin && !defaultTab && raw && !showLiveView && <Button variant="link" data-engine-home="" className="h-auto self-start px-0 text-xs phone:min-h-touch" onClick={() => go('engine')}>{t('engine.home.back')}</Button>}
        <header className="flex flex-wrap items-start justify-between gap-3">
          {(countsOnly || headed) && (
            <div className="flex min-w-0 flex-1 flex-col gap-2">
              {headed && <h1 className="display h1">{t('engine.page.title')}</h1>}
              {(headed || isMember) && <p className="lede">{isAdmin ? t('engine.page.lede') : t('engine.memberNote')}</p>}
              {counts && <p className="text-xs tabular-nums text-fg-subtle">{t('engine.page.counts', { loaded: String(counts.loaded), all: String(counts.all) })}</p>}
            </div>
          )}
          {!showLiveView && (
            <Button
              type="button"
              size="sm"
              variant="secondary"
              data-engine-add-service=""
              className="shrink-0 phone:min-h-touch [@media(pointer:coarse)]:min-h-touch"
              onClick={() => setAddServiceReq((n) => n + 1)}
            >
              <Plus className="mr-1.5 size-3.5" strokeWidth={1.75} aria-hidden />
              {t('engine.page.addService')}
            </Button>
          )}
        </header>

        {!showLiveView && <TelemetryStrip engineHost={engineHost} liveOn={liveOn} isAdmin={isAdmin} onOpenLive={openLive} onOpenFullLive={openFullLive} />}

        {showLiveView ? (
          <div className="flex flex-col gap-4">
            <Button variant="link" className="h-auto self-start px-0 text-xs" onClick={() => go('engine')}>{t('engine.page.back')}</Button>
            <Later><EngineLive isAdmin={isAdmin} models={models} /></Later>
          </div>
        ) : (
          <>
            <JumpNav admin={isAdmin} defaults={!!embedded} onOpenGet={openGet} />
            {embedded && <section data-engine-section="defaults" className="flex scroll-mt-14 flex-col gap-6">{embedded.lead}</section>}
            {/* Jobs, this server's models, then subscriptions, API keys, other engines and machines. */}
            <Connections isAdmin={isAdmin} models={models} roles={roles} onMachines={handleMachines} onChangeRoles={aiOn ? changeRoles : undefined} addRequest={addServiceReq}>
              <section data-engine-section="models" aria-labelledby="v2-engine-models-h" className="flex scroll-mt-14 flex-col gap-4 border-t border-border pt-6">
                <div className="flex flex-wrap items-center justify-between gap-2">
                  <h2 id="v2-engine-models-h" className="text-base font-semibold text-fg">{t('engine.unified.modelsHeading')}</h2>
                  {isAdmin && (
                    <Button
                      type="button"
                      size="sm"
                      variant={getOpen ? 'secondary' : 'outline'}
                      data-engine-toggle="get"
                      aria-expanded={getOpen}
                      onClick={() => setGetOpen((v) => !v)}
                    >
                      <Plus className="mr-1.5 size-3.5" strokeWidth={1.75} aria-hidden />
                      {getOpen ? t('engine.unified.getModelHide') : t('engine.tab.get')}
                    </Button>
                  )}
                </div>

                {isAdmin && getOpen && (
                  <div data-engine-get-panel="" className="flex flex-col gap-6 rounded-lg bg-surface p-4">
                    <GetModel machine={engineHost} onQueued={() => setQueuedCount((n) => n + 1)} />
                    <Downloads refreshKey={queuedCount} onFinished={refresh} />
                  </div>
                )}

                {isAdmin && notice && <p id="v2-engine-notice" tabIndex={-1} role={notice.ok ? 'status' : 'alert'} className={cn('break-words text-sm outline-none', notice.ok ? 'text-fg-muted' : 'text-danger')}>{notice.text}</p>}
                {isAdmin && <p className="text-xs text-fg-subtle">{t('engine.selectHint2')}</p>}
                <Models models={models} error={error} roles={roles} admin={isAdmin} onChanged={refresh} onNotice={setNotice} />
              </section>
            </Connections>

            {/* 3. Tuning, Memory & Usage (collapsed by default, one click to expand) */}
            <section data-engine-section="advanced" aria-labelledby="v2-engine-adv-h" className="flex scroll-mt-14 flex-col gap-3 border-t border-border pt-6">
              <h2 id="v2-engine-adv-h" className="text-base font-semibold text-fg">{t('engine.unified.advancedHeading')}</h2>
              {isAdmin && (
                <UnifiedDisclosure
                  id="autotune"
                  title={t('engine.tab.autotune')}
                  open={tuneOpen}
                  onToggle={() => setTuneOpen((v) => !v)}
                >
                  <div className="flex flex-col gap-8">
                    <AutoTunePicker models={models} roles={roles} />
                    <TuneQueue />
                  </div>
                </UnifiedDisclosure>
              )}
              {isAdmin && (
                <UnifiedDisclosure
                  id="memory"
                  title={t('engine.tab.memory')}
                  open={memoryOpen}
                  onToggle={() => setMemoryOpen((v) => !v)}
                >
                  <MemoryAndIdle onChanged={refresh} />
                </UnifiedDisclosure>
              )}
              <UnifiedDisclosure
                id="usage"
                title={t('engine.tab.usage')}
                open={usageOpen}
                onToggle={() => setUsageOpen((v) => !v)}
              >
                <Usage isAdmin={isAdmin} />
              </UnifiedDisclosure>
              {aiOn && (
                <UnifiedDisclosure
                  id="ai"
                  title={t('engine.unified.aiProviders')}
                  open={aiOpen}
                  onToggle={() => setAiOpen((v) => !v)}
                >
                  <div data-engine-ai-tab=""><AiSurface embedded sub={embedded ? providerPart(embedded.section) : undefined} /></div>
                </UnifiedDisclosure>
              )}
              <CapabilitiesCard />
            </section>
          </>
        )}
        </div>
  );

  if (embedded) return body;
  return (
    <SurfaceLayout title={t('engine.page.title')}>
      <Column width="page" className="py-10 max-sm:py-4">{body}</Column>
    </SurfaceLayout>
  );
}
