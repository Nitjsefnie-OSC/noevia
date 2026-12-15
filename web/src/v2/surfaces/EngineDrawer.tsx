import { useCallback, useContext, useEffect, useMemo, useState } from 'react';
import { Cpu, SlidersHorizontal, X } from 'lucide-react';
import { cn } from '../lib/utils';
import { Button } from '../components/ui/button';
import { Badge } from '../components/ui/badge';
import { Progress } from '../components/ui/progress';
import { Sheet, SheetClose, SheetContent, SheetDescription, SheetTitle } from '../components/ui/sheet';
import { Drawer, DrawerContent, DrawerDescription, DrawerTitle } from '../components/ui/drawer';
import { StatusDot } from '../components/StatusDot';
import { EngineAnimation } from './EngineAnimation';
import { useDevicesStream } from '../data/engine-devices-stream';
import { engineGpus, engineMachine, engineRam } from '../data/engine-health';
import { useEngineStatsState } from '../data/engine-status';
import { fetchPlacement } from '../data/engine-placement';
import type { PlacementReading } from '../data/engine-placement-parse';
import { fetchModelsDir } from '../data/engine-api';
import { loadOrUnload, ModelOpError } from '../data/engine-admin';
import {
  apiFetch, fetchAutoRoles, fetchInstalledModels, fetchReasoningSettings,
  fetchRoutingDefault, putRoutingDefault, setAutoRoles,
} from '../../shared/api';
import { fetchMachines } from '../../shared/machines-api';
import { engineHostName } from '../lib/machines-view';
import { invalidateModelReads, invalidateReasoningSettings } from '../../shared/model-reads';
import { notifyModelsChanged, useModelsChanged } from '../../shared/models-changed';
import { isChatModelRow } from '../../shared/model-kind';
import { isResident } from '../../shared/model-residency';
import { modelDisplayName } from '../../shared/model-display-name';
import { formatBinaryBytes } from '../../shared/number-format';
import type { InstalledModel } from '../../shared/types';
import { buildRolesBody, parseRolesReply, type RolesReply } from '../lib/auto-roles';
import { plainError } from '../lib/errors';
import { go } from '../shell/routes';
import { useShell } from '../shell/shell-context';
import { SessionContext } from '../data/session';
import { activeLocale, useT } from '../i18n';
import { formatCount, formatFixed, formatSizeGB } from '../i18n/format';
import '../i18n/engine';
import '../i18n/common';

type Effort = 'default' | 'low' | 'high';

function compactTokens(n: number): string {
  if (n >= 1_000_000) return `${formatFixed(n / 1_000_000, n % 1_000_000 === 0 ? 0 : 1)}M`;
  if (n >= 1024) return `${Math.round(n / 1024)}K`;
  return formatCount(n, activeLocale(), 0);
}

/** Right-side Engine drawer (bottom sheet on phone) opened by the top-right Engine pill on every page.
 *  Holds: (1) live hardware & inference animation with real GPU/VRAM, CPU, RAM, storage, tok/s & context,
 *  (2) quick model settings backed by real model APIs, and (3) a bottom "Model settings" button to #/engine. */
export function EngineDrawer({ open, onOpenChange }: { open: boolean; onOpenChange: (open: boolean) => void }) {
  const t = useT();
  const locale = activeLocale();
  const { isMobile } = useShell();
  const isAdmin = useContext(SessionContext)?.user.role === 'admin';

  // Live telemetry streams: poll only while the drawer is open.
  const devices = useDevicesStream(open);
  const { stats } = useEngineStatsState(open ? 4000 : 60_000);
  const [placement, setPlacement] = useState<PlacementReading | null>(null);
  const [modelsDir, setModelsDir] = useState<{ path: string | null; free: number | null } | null>(null);
  const [engineHost, setEngineHost] = useState<string | null>(null);

  // Quick model settings state
  const [models, setModels] = useState<InstalledModel[] | null>(null);
  const [rolesReply, setRolesReply] = useState<RolesReply | null>(null);
  const [routing, setRouting] = useState<'auto' | 'manual' | null>(null);
  const [effort, setEffort] = useState<{ value: Effort; admin: boolean } | null>(null);
  const [selectedModel, setSelectedModel] = useState<string>('');
  const [opBusy, setOpBusy] = useState<'load' | 'unload' | 'routing' | 'model' | 'effort' | null>(null);
  const [inUsePrompt, setInUsePrompt] = useState<{ name: string; canForce: boolean } | null>(null);
  const [notice, setNotice] = useState<{ ok: boolean; text: string } | null>(null);

  const refreshQuick = useCallback(async () => {
    const [mRes, rRes, rtRes, effRes] = await Promise.allSettled([
      fetchInstalledModels(),
      fetchAutoRoles(),
      fetchRoutingDefault(),
      fetchReasoningSettings(null),
    ]);
    const list = mRes.status === 'fulfilled' ? mRes.value : null;
    if (list) setModels(list);
    if (rRes.status === 'fulfilled') setRolesReply(parseRolesReply(rRes.value));
    if (rtRes.status === 'fulfilled') setRouting(rtRes.value.routing);
    if (effRes.status === 'fulfilled') {
      const v = effRes.value.default;
      setEffort({ value: v === 'low' || v === 'high' ? v : 'default', admin: effRes.value.admin });
    }
  }, []);

  const onModelsChanged = useCallback(() => { if (open) void refreshQuick(); }, [open, refreshQuick]);
  useModelsChanged(onModelsChanged);

  useEffect(() => {
    if (!open) return;
    let alive = true;
    setNotice(null);
    setInUsePrompt(null);
    void refreshQuick();
    if (isAdmin) {
      fetchModelsDir().then((d) => { if (alive) setModelsDir(d); }).catch(() => undefined);
      fetchMachines().then((v) => { if (alive) setEngineHost(engineHostName(v)); }).catch(() => undefined);
      fetchPlacement().then((p) => { if (alive && p.available) setPlacement(p.reading); }).catch(() => undefined);
    }
    return () => { alive = false; };
  }, [open, isAdmin, refreshQuick]);

  const chatModels = useMemo(
    () => (models ?? []).filter((m) => !m.system && !m.failed && !m.missingFile && isChatModelRow(m)),
    [models],
  );
  const loadedChatModels = useMemo(() => chatModels.filter((m) => isResident(m)), [chatModels]);

  // Keep selectedModel aligned with the active default role or first loaded chat model.
  useEffect(() => {
    if (!chatModels.length) { setSelectedModel(''); return; }
    if (selectedModel && chatModels.some((m) => m.name === selectedModel)) return;
    const roleDefault = rolesReply?.roles.fast || rolesReply?.roles.smart || '';
    const pick = (roleDefault && chatModels.some((m) => m.name === roleDefault) ? roleDefault : null)
      ?? loadedChatModels[0]?.name
      ?? chatModels[0].name;
    setSelectedModel(pick);
  }, [chatModels, loadedChatModels, rolesReply, selectedModel]);

  // Derive real hardware readings by merging /api/engine/devices, /api/engine/placement, and /api/stats.
  const telemetry = useMemo(() => {
    const machine = engineMachine(devices.reading, null);
    const gpuGroups = machine ? engineGpus(machine) : null;
    const gpus = gpuGroups ? [...gpuGroups.inference, ...gpuGroups.other] : [];
    const cpuDev = machine?.devices.find((d) => d.kind === 'cpu') ?? null;
    const ramDev = machine ? engineRam(machine) : null;

    const deviceGpuUtils = gpus.map((g) => g.readouts.util).filter((n): n is number => n != null);
    const gpuPct = deviceGpuUtils.length ? Math.max(...deviceGpuUtils) : (stats?.gpuPercent ?? null);

    // VRAM: prefer /api/engine/devices memUsedBytes/memTotalBytes; fall back to /api/stats vramGb or placement bytes.
    const gpuUsedList = gpus.map((g) => g.memUsedBytes).filter((n): n is number => n != null);
    const gpuTotalList = gpus.map((g) => g.memTotalBytes).filter((n): n is number => n != null);
    const deviceVramUsed = gpuUsedList.length ? gpuUsedList.reduce((a, b) => a + b, 0) : null;
    const deviceVramTotal = gpuTotalList.length ? gpuTotalList.reduce((a, b) => a + b, 0) : null;
    let placementGpuBytes: number | null = null;
    if (placement?.models.length) {
      let sum = 0;
      let any = false;
      for (const pm of placement.models) {
        for (const part of pm.parts) {
          if (!/^gpu/i.test(part.deviceId)) continue;
          const b = (part.weightsBytes ?? 0) + (part.kvBytes ?? 0) + (part.computeBytes ?? 0);
          if (b > 0) { sum += b; any = true; }
        }
      }
      if (any) placementGpuBytes = sum;
    }
    const vramUsedBytes = deviceVramUsed ?? (stats?.vramGb != null ? stats.vramGb * 1024 ** 3 : placementGpuBytes);
    const vramTotalBytes = deviceVramTotal;
    const vramPct = vramUsedBytes != null && vramTotalBytes != null && vramTotalBytes > 0
      ? Math.min(100, Math.max(0, (vramUsedBytes / vramTotalBytes) * 100))
      : null;

    const cpuPct = cpuDev?.readouts.util ?? stats?.cpuPercent ?? null;
    const ramUsedBytes = ramDev?.memUsedBytes ?? null;
    const ramTotalBytes = ramDev?.memTotalBytes ?? null;
    const ramPct = ramUsedBytes != null && ramTotalBytes != null && ramTotalBytes > 0
      ? Math.min(100, Math.max(0, (ramUsedBytes / ramTotalBytes) * 100))
      : null;

    const activity = devices.reading?.activity ?? [];
    const busyModels = activity.filter((a) => a.state === 'busy');
    const actSpeeds = activity.map((a) => a.tokensPerSecond).filter((n): n is number => n != null);
    const tokPerSec = actSpeeds.length ? Math.max(...actSpeeds) : (stats?.tokensPerSecond ?? null);

    const residentGb = (models ?? [])
      .filter((m) => isResident(m) && m.sizeGB != null)
      .reduce((acc, m) => acc + (m.sizeGB ?? 0), 0);

    const primaryLoaded = loadedChatModels[0] ?? null;
    const maxContext = primaryLoaded?.maxContext ?? null;
    const activeTokens = stats?.inputTokens != null || stats?.outputTokens != null
      ? (stats.inputTokens ?? 0) + (stats.outputTokens ?? 0)
      : null;
    const contextPct = activeTokens != null && maxContext != null && maxContext > 0
      ? Math.min(100, Math.max(0, (activeTokens / maxContext) * 100))
      : null;

    return {
      gpuPct,
      vramUsedBytes,
      vramTotalBytes,
      vramPct,
      cpuPct,
      ramUsedBytes,
      ramTotalBytes,
      ramPct,
      processRamGb: stats?.memoryGb ?? null,
      tokPerSec,
      ttft: stats?.timeToFirstToken ?? null,
      busyCount: busyModels.length,
      residentGb: residentGb > 0 ? residentGb : null,
      maxContext,
      activeTokens,
      contextPct,
    };
  }, [devices.reading, placement, stats, models, loadedChatModels]);

  const activeObj = chatModels.find((m) => m.name === selectedModel) ?? null;
  const activeLoaded = activeObj ? isResident(activeObj) : false;

  const handleRouting = async (next: 'auto' | 'manual') => {
    if (opBusy || next === routing) return;
    setOpBusy('routing');
    setNotice(null);
    try {
      const res = await putRoutingDefault(next);
      setRouting(res.routing);
      invalidateModelReads();
      setNotice({ ok: true, text: t('engine.drawer.saved') });
    } catch (e) {
      setNotice({ ok: false, text: plainError(e, t('engine.drawer.saveFailed')) });
    } finally {
      setOpBusy(null);
    }
  };

  const handlePickModel = async (name: string) => {
    setSelectedModel(name);
    setInUsePrompt(null);
    if (!rolesReply || !models) return;
    setOpBusy('model');
    setNotice(null);
    try {
      const nextDraft = { ...rolesReply.roles, fast: name, smart: name };
      const plan = buildRolesBody(nextDraft, rolesReply, models);
      if (plan.unresolved.length > 0) {
        setNotice({ ok: false, text: t('engine.row.roleFailed') });
        return;
      }
      await setAutoRoles(plan.body);
      invalidateModelReads();
      notifyModelsChanged();
      await refreshQuick();
      setNotice({ ok: true, text: t('engine.drawer.saved') });
    } catch (e) {
      setNotice({ ok: false, text: plainError(e, t('engine.row.roleFailed')) });
    } finally {
      setOpBusy(null);
    }
  };

  const handleLoadToggle = async (verb: 'load' | 'unload', name: string, force = false) => {
    if (!isAdmin || opBusy) return;
    setOpBusy(verb);
    setNotice(null);
    setInUsePrompt(null);
    try {
      const res = await loadOrUnload(verb, name, force);
      if (res.kind === 'in-use') {
        setInUsePrompt({ name, canForce: res.canForce });
        return;
      }
      invalidateModelReads();
      notifyModelsChanged();
      await refreshQuick();
      setNotice({ ok: true, text: t('engine.drawer.saved') });
    } catch (e) {
      const msg = e instanceof ModelOpError ? e.message : plainError(e, t('engine.drawer.saveFailed'));
      setNotice({ ok: false, text: msg });
    } finally {
      setOpBusy(null);
    }
  };

  const handleEffort = async (next: Effort) => {
    if (!effort?.admin || opBusy || next === effort.value) return;
    setOpBusy('effort');
    setNotice(null);
    try {
      const r = await apiFetch('/api/reasoning-settings', {
        method: 'PUT',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ default: next }),
      });
      if (!r.ok) throw new Error(t('engine.drawer.saveFailed'));
      invalidateReasoningSettings();
      setEffort({ ...effort, value: next });
      setNotice({ ok: true, text: t('engine.drawer.saved') });
    } catch (e) {
      setNotice({ ok: false, text: plainError(e, t('engine.drawer.saveFailed')) });
    } finally {
      setOpBusy(null);
    }
  };

  const openFullSettings = () => {
    onOpenChange(false);
    go('engine');
  };

  const statusHeadline = stats == null
    ? t('engine.tel.reading')
    : stats.up
      ? (engineHost ? t('engine.tel.hostUp', { host: engineHost }) : t('engine.tel.up'))
      : (engineHost ? t('engine.tel.hostDown', { host: engineHost }) : t('engine.tel.down'));

  const vramText = telemetry.vramUsedBytes != null && telemetry.vramTotalBytes != null
    ? `${formatBinaryBytes(telemetry.vramUsedBytes, locale)} / ${formatBinaryBytes(telemetry.vramTotalBytes, locale)}`
    : telemetry.vramUsedBytes != null
      ? formatBinaryBytes(telemetry.vramUsedBytes, locale)
      : t('engine.live.notMeasured');

  const ramText = telemetry.ramUsedBytes != null && telemetry.ramTotalBytes != null
    ? `${formatBinaryBytes(telemetry.ramUsedBytes, locale)} / ${formatBinaryBytes(telemetry.ramTotalBytes, locale)}`
    : telemetry.processRamGb != null
      ? formatSizeGB(telemetry.processRamGb)
      : t('engine.live.notMeasured');

  const storageParts = [
    telemetry.residentGb != null ? t('engine.drawer.residentSize', { size: formatSizeGB(telemetry.residentGb) }) : null,
    modelsDir?.free != null ? t('engine.drawer.storageFree', { free: formatBinaryBytes(modelsDir.free, locale) }) : null,
  ].filter(Boolean);

  const contextText = telemetry.activeTokens != null && telemetry.maxContext != null
    ? t('engine.drawer.contextUsed', { used: compactTokens(telemetry.activeTokens), max: compactTokens(telemetry.maxContext) })
    : telemetry.maxContext != null
      ? t('engine.drawer.contextMax', { max: compactTokens(telemetry.maxContext) })
      : t('engine.live.notMeasured');

  const inner = (
    <div id="v2-engine-drawer" data-engine-drawer="" className="flex min-h-0 flex-1 flex-col">
      <div className="flex items-center gap-2 border-b border-border px-4 py-3">
        <Cpu className="size-4 shrink-0 text-fg-muted" strokeWidth={1.75} aria-hidden />
        <div className="min-w-0 flex-1">
          <div className="flex items-center gap-2">
            <span className="text-sm font-semibold text-fg">{t('engine.drawer.title')}</span>
            <StatusDot state={stats?.up ? 'running' : stats ? 'disconnected' : 'idle'} />
            <span className="truncate text-xs text-fg-muted">{statusHeadline}</span>
          </div>
        </div>
        {telemetry.tokPerSec != null && (
          <Badge variant="outline" className="shrink-0 font-mono text-xs tabular-nums">
            {t('engine.tune.tokS', { n: formatFixed(telemetry.tokPerSec, 1) })}
          </Badge>
        )}
        {!isMobile && (
          <SheetClose className="icon-btn" aria-label={t('common.close')}>
            <X className="i" strokeWidth={1.75} />
          </SheetClose>
        )}
      </div>

      <div className="flex min-h-0 flex-1 flex-col gap-5 overflow-y-auto px-4 py-4">
        {/* 1. Live hardware & inference animation */}
        <section data-engine-drawer-live="" className="flex flex-col gap-3">
          <div className="rounded-lg bg-bg p-3">
            <EngineAnimation available={devices.available} reading={devices.reading} live={devices.live} />
          </div>

          <div className="grid grid-cols-2 gap-2" data-engine-drawer-metrics="">
            <div className="flex flex-col gap-1 rounded-lg bg-bg p-2.5">
              <div className="flex items-baseline justify-between gap-2 text-xs">
                <span className="font-medium text-fg">{t('engine.tel.gpu')}</span>
                <span className="font-mono tabular-nums text-fg-muted" data-metric="gpu">
                  {telemetry.gpuPct != null ? `${Math.round(telemetry.gpuPct)}%` : t('engine.live.notMeasured')}
                </span>
              </div>
              {telemetry.gpuPct != null && <Progress value={Math.min(100, Math.max(0, telemetry.gpuPct))} aria-label={t('engine.tel.gpu')} />}
              <span className="truncate font-mono text-xs tabular-nums text-fg-subtle" data-metric="vram">
                {t('engine.drawer.vram')}: {vramText}
              </span>
            </div>

            <div className="flex flex-col gap-1 rounded-lg bg-bg p-2.5">
              <div className="flex items-baseline justify-between gap-2 text-xs">
                <span className="font-medium text-fg">{t('engine.anim.cpu')}</span>
                <span className="font-mono tabular-nums text-fg-muted" data-metric="cpu">
                  {telemetry.cpuPct != null ? `${Math.round(telemetry.cpuPct)}%` : t('engine.live.notMeasured')}
                </span>
              </div>
              {telemetry.cpuPct != null && <Progress value={Math.min(100, Math.max(0, telemetry.cpuPct))} aria-label={t('engine.anim.cpu')} />}
              <span className="truncate font-mono text-xs tabular-nums text-fg-subtle" data-metric="ram">
                {t('engine.anim.ram')}: {ramText}
              </span>
            </div>

            <div className="flex flex-col gap-1 rounded-lg bg-bg p-2.5">
              <div className="flex items-baseline justify-between gap-2 text-xs">
                <span className="font-medium text-fg">{t('engine.drawer.throughput')}</span>
                <span className="font-mono tabular-nums text-fg-muted" data-metric="toks">
                  {telemetry.tokPerSec != null ? t('engine.tune.tokS', { n: formatFixed(telemetry.tokPerSec, 1) }) : t('engine.now.idle')}
                </span>
              </div>
              <span className="truncate font-mono text-xs tabular-nums text-fg-subtle" data-metric="context">
                {t('engine.drawer.context')}: {contextText}
              </span>
              {telemetry.contextPct != null && <Progress value={telemetry.contextPct} aria-label={t('engine.drawer.context')} />}
            </div>

            <div className="flex flex-col gap-1 rounded-lg bg-bg p-2.5">
              <span className="text-xs font-medium text-fg">{t('engine.drawer.storage')}</span>
              <span className="truncate font-mono text-xs tabular-nums text-fg-muted" data-metric="storage">
                {storageParts.length ? storageParts.join(' · ') : t('engine.live.notMeasured')}
              </span>
              {telemetry.ttft != null && (
                <span className="truncate text-xs tabular-nums text-fg-subtle">
                  {t('engine.tel.firstToken', { s: formatFixed(telemetry.ttft, 1) })}
                </span>
              )}
            </div>
          </div>
        </section>

        {/* 2. Quick model settings */}
        <section data-engine-drawer-quick-settings="" className="flex flex-col gap-3 border-t border-border pt-4">
          <h3 className="text-xs font-semibold uppercase tracking-wide text-fg-muted">{t('engine.drawer.quickSettings')}</h3>

          {/* Auto-route vs Pin */}
          <div className="flex items-center justify-between gap-2">
            <span className="text-sm text-fg">{t('engine.drawer.routing')}</span>
            <div role="group" aria-label={t('engine.drawer.routing')} data-drawer-routing="" className="inline-flex rounded-lg bg-bg p-0.5 text-xs">
              {([['auto', t('engine.drawer.routeAuto')], ['manual', t('engine.drawer.routePin')]] as const).map(([val, label]) => (
                <button
                  key={val}
                  type="button"
                  data-routing-option={val}
                  aria-pressed={routing === val}
                  disabled={routing == null || opBusy !== null}
                  onClick={() => void handleRouting(val)}
                  className={cn(
                    'rounded-md px-2.5 py-1 transition-colors duration-instant focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring',
                    routing === val ? 'bg-selected font-medium text-fg' : 'text-fg-muted hover:text-fg',
                  )}
                >
                  {label}
                </button>
              ))}
            </div>
          </div>

          {/* Active / default model picker + Load/Unload */}
          <div className="flex flex-col gap-2">
            <label className="flex flex-col gap-1 text-xs text-fg-muted">
              <span>{t('engine.drawer.activeModel')}</span>
              {chatModels.length > 0 ? (
                <select
                  data-drawer-model-picker=""
                  value={selectedModel}
                  disabled={opBusy !== null}
                  onChange={(e) => void handlePickModel(e.target.value)}
                  className="min-h-touch w-full rounded-md bg-field px-2.5 text-sm text-fg outline-none focus-visible:ring-2 focus-visible:ring-ring"
                >
                  {chatModels.map((m) => (
                    <option key={m.name} value={m.name}>
                      {modelDisplayName(m.name)}{isResident(m) ? ` (${t('engine.drawer.loadedBadge')})` : ''}{m.sizeGB != null ? ` · ${formatSizeGB(m.sizeGB)}` : ''}
                    </option>
                  ))}
                </select>
              ) : (
                <span className="text-xs text-fg-subtle">{models == null ? t('common.loading') : t('engine.drawer.noChatModels')}</span>
              )}
            </label>

            {activeObj && (
              <div className="flex items-center justify-between gap-2">
                <Badge variant={activeLoaded ? 'default' : 'outline'} className="text-xs">
                  {activeLoaded ? t('engine.drawer.loadedBadge') : t('engine.drawer.readyBadge')}
                </Badge>
                {isAdmin && (
                  <Button
                    size="sm"
                    variant={activeLoaded ? 'outline' : 'secondary'}
                    data-drawer-load-toggle={activeLoaded ? 'unload' : 'load'}
                    disabled={opBusy !== null}
                    onClick={() => void handleLoadToggle(activeLoaded ? 'unload' : 'load', activeObj.name)}
                  >
                    {opBusy === 'load' ? t('engine.drawer.loading')
                      : opBusy === 'unload' ? t('engine.drawer.unloading')
                      : activeLoaded ? t('engine.drawer.unload') : t('engine.drawer.load')}
                  </Button>
                )}
              </div>
            )}

            {inUsePrompt && (
              <div role="alert" className="flex flex-col gap-2 rounded-md bg-danger/10 p-2.5 text-xs text-fg">
                <p>{t('engine.drawer.inUse')}</p>
                {inUsePrompt.canForce && (
                  <Button size="sm" variant="destructive" className="self-start" onClick={() => void handleLoadToggle('unload', inUsePrompt.name, true)}>
                    {t('engine.drawer.forceUnload')}
                  </Button>
                )}
              </div>
            )}
          </div>

          {/* Reasoning effort */}
          <div className="flex items-center justify-between gap-2">
            <span className="text-sm text-fg">{t('engine.drawer.effort')}</span>
            <div role="group" aria-label={t('engine.drawer.effort')} data-drawer-effort="" className="inline-flex rounded-lg bg-bg p-0.5 text-xs">
              {([
                ['default', t('engine.drawer.effortAuto')],
                ['low', t('engine.drawer.effortLow')],
                ['high', t('engine.drawer.effortHigh')],
              ] as const).map(([val, label]) => (
                <button
                  key={val}
                  type="button"
                  data-effort-option={val}
                  aria-pressed={effort?.value === val}
                  disabled={!effort?.admin || opBusy !== null}
                  onClick={() => void handleEffort(val)}
                  className={cn(
                    'rounded-md px-2.5 py-1 transition-colors duration-instant focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring disabled:opacity-50',
                    effort?.value === val ? 'bg-selected font-medium text-fg' : 'text-fg-muted hover:text-fg',
                  )}
                >
                  {label}
                </button>
              ))}
            </div>
          </div>

          {!isAdmin && <p className="text-xs text-fg-subtle">{t('engine.drawer.adminOnly')}</p>}
          {notice && (
            <p role={notice.ok ? 'status' : 'alert'} className={cn('text-xs', notice.ok ? 'text-fg-muted' : 'text-danger')}>
              {notice.text}
            </p>
          )}
        </section>
      </div>

      {/* 3. Sticky bottom CTA -> full Models & connections page */}
      <div className="shrink-0 border-t border-border bg-surface p-3">
        <Button
          type="button"
          className="w-full"
          data-engine-drawer-settings=""
          onClick={openFullSettings}
        >
          <SlidersHorizontal className="mr-2 size-4" strokeWidth={1.75} aria-hidden />
          {t('engine.drawer.modelSettings')}
        </Button>
      </div>
    </div>
  );

  if (isMobile) {
    return (
      <Drawer open={open} onOpenChange={onOpenChange}>
        <DrawerContent className="flex max-h-dvh flex-col p-0">
          <DrawerTitle className="sr-only">{t('engine.drawer.title')}</DrawerTitle>
          <DrawerDescription className="sr-only">{t('engine.drawer.desc')}</DrawerDescription>
          {inner}
        </DrawerContent>
      </Drawer>
    );
  }

  return (
    <Sheet open={open} onOpenChange={onOpenChange}>
      <SheetContent side="right" close={false} className="w-full max-w-md border-l border-border p-0">
        <SheetTitle className="sr-only">{t('engine.drawer.title')}</SheetTitle>
        <SheetDescription className="sr-only">{t('engine.drawer.desc')}</SheetDescription>
        {inner}
      </SheetContent>
    </Sheet>
  );
}
