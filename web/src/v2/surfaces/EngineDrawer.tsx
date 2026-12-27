import { useCallback, useContext, useEffect, useMemo, useRef, useState } from 'react';
import { Cpu, Plus, SlidersHorizontal, X } from 'lucide-react';
import { cn } from '../lib/utils';
import { Button } from '../components/ui/button';
import { Badge } from '../components/ui/badge';
import { Progress } from '../components/ui/progress';
import { Sheet, SheetClose, SheetContent, SheetDescription, SheetTitle } from '../components/ui/sheet';
import { Drawer, DrawerClose, DrawerContent, DrawerDescription, DrawerTitle } from '../components/ui/drawer';
import { StatusDot } from '../components/StatusDot';
import { EngineAnimation } from './EngineAnimation';
import { EngineModelEstimate } from './EngineModelEstimate';
import { EngineSlots } from './EngineSlots';
import { modelErrorText } from './EngineAdmin';
import { useDevicesStream } from '../data/engine-devices-stream';
import { engineGpus, engineMachine, engineRam } from '../data/engine-health';
import { useEngineStatsState } from '../data/engine-status';
import { fetchPlacement } from '../data/engine-placement';
import type { PlacementReading } from '../data/engine-placement-parse';
import { fetchModelsDir } from '../data/engine-api';
import { loadOrUnload } from '../data/engine-admin';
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
  if (n >= 1_000_000) return `${(n / 1_000_000).toFixed(1)}M`;
  if (n >= 1_000) return `${Math.round(n / 1_000)}K`;
  return String(n);
}

/**
 * Right-side Engine drawer (bottom sheet on phone), opened from the single top-right Engine pill
 * on every page without navigating away. Holds:
 *  1. Live hardware/inference animation + real GPU/VRAM, CPU/RAM, storage, tok/s and context metrics.
 *  2. Quick model settings: routing for new chats (Auto vs Manual), honest role pickers
 *     (Everyday model = fast, Complex model = smart), per-model Load/Unload list for installed
 *     local chat models, and reasoning effort.
 *  3. Sticky bottom "Model settings" CTA that opens the full Models & connections page (#/engine).
 */
export function EngineDrawer({ open, onOpenChange }: { open: boolean; onOpenChange: (open: boolean) => void }) {
  const t = useT();
  const locale = activeLocale();
  const { isMobile } = useShell();
  const session = useContext(SessionContext);
  const isAdmin = session?.user.role === 'admin';

  // Live hardware stream & stats poll strictly while the drawer is open (no background polling
  // and no extra fetch fired when closing).
  const devices = useDevicesStream(open);
  const { stats } = useEngineStatsState(4000, open);

  // Quick-settings & model/storage state loaded when opened.
  const [models, setModels] = useState<InstalledModel[] | null>(null);
  const [rolesReply, setRolesReply] = useState<RolesReply | null>(null);
  const [fastModel, setFastModel] = useState<string>('');
  const [smartModel, setSmartModel] = useState<string>('');
  const [routing, setRouting] = useState<'auto' | 'manual' | null>(null);
  const [effort, setEffort] = useState<{ value: Effort; admin: boolean } | null>(null);
  const [modelsDir, setModelsDir] = useState<{ path: string | null; free: number | null } | null>(null);
  const [engineHost, setEngineHost] = useState<string | null>(null);
  const [placement, setPlacement] = useState<PlacementReading | null>(null);

  const [loadError, setLoadError] = useState(false);
  const [opBusy, setOpBusy] = useState<string | null>(null);
  const [notice, setNotice] = useState<{ ok: boolean; text: string } | null>(null);
  const [inUsePrompt, setInUsePrompt] = useState<{ name: string; canForce: boolean } | null>(null);

  // Generation guard prevents stale responses from overwriting newer state across close/mutate/reopen cycles.
  const refreshGen = useRef(0);

  const refreshQuick = useCallback(async () => {
    const gen = ++refreshGen.current;
    setLoadError(false);
    let coreFailed = false;
    const noteCoreFailure = () => {
      if (gen !== refreshGen.current) return;
      coreFailed = true;
      setLoadError(true);
    };
    await Promise.allSettled([
      fetchInstalledModels()
        .then((rows) => { if (gen === refreshGen.current) setModels(rows); })
        .catch(noteCoreFailure),
      fetchAutoRoles()
        .then((raw) => {
          if (gen !== refreshGen.current) return;
          const parsed = parseRolesReply(raw);
          setRolesReply(parsed);
          setFastModel(parsed.roles.fast || '');
          setSmartModel(parsed.roles.smart || '');
        })
        .catch(noteCoreFailure),
      fetchRoutingDefault()
        .then((r) => { if (gen === refreshGen.current) setRouting(r.routing); })
        .catch(noteCoreFailure),
      fetchReasoningSettings()
        .then((ef) => {
          if (gen !== refreshGen.current) return;
          const d = ef.default;
          setEffort({ value: d === 'low' || d === 'high' ? d : 'default', admin: ef.admin });
        })
        .catch(() => undefined),
      ...(isAdmin ? [
        fetchModelsDir().then((d) => { if (gen === refreshGen.current) setModelsDir(d); }),
        fetchMachines().then((v) => { if (gen === refreshGen.current) setEngineHost(engineHostName(v)); }),
        fetchPlacement().then((p) => { if (gen === refreshGen.current && p.available) setPlacement(p.reading); }),
      ] : []),
    ]);
    if (gen === refreshGen.current && !coreFailed) setLoadError(false);
  }, [isAdmin]); // eslint-disable-line react-hooks/exhaustive-deps

  useEffect(() => {
    if (!open) {
      refreshGen.current += 1;
      return;
    }
    setNotice(null);
    setInUsePrompt(null);
    void refreshQuick();
    return () => { refreshGen.current += 1; };
  }, [open, refreshQuick]);

  useModelsChanged(useCallback(() => {
    if (open) void refreshQuick();
  }, [open, refreshQuick]));

  // Local chat models installed on this host (excludes missing files and models served elsewhere).
  const chatModels = useMemo(
    () => (models ?? []).filter((m) => !m.missingFile && !m.servedElsewhere && isChatModelRow(m)),
    [models],
  );
  const loadedChatModels = useMemo(() => chatModels.filter((m) => isResident(m)), [chatModels]);

  // Real telemetry computed consistently with EngineAnimation:
  // - Prefer gpuGroups.inference (falling back to gpuGroups.other only when inference is empty).
  // - Sum VRAM used/total only across GPUs that report both, so denominators are never inflated.
  // - Keep host CPU distinct from container CPU fallback ("Engine CPU") so cards never contradict
  //   EngineAnimation's "Processor: Not measured".
  const telemetry = useMemo(() => {
    const engine = engineMachine(devices.reading, null);
    const gpuGroups = engine ? engineGpus(engine) : { inference: [], other: [], marked: false };
    const activeGpus = gpuGroups.inference.length > 0 ? gpuGroups.inference : gpuGroups.other;
    const cpuDev = engine?.devices.find((d) => d.kind === 'cpu') ?? null;
    const ramDev = engine ? engineRam(engine) : null;

    const gpuUtils = activeGpus.map((g) => g.readouts.util).filter((n): n is number => n != null);
    const gpuPct = gpuUtils.length ? Math.max(...gpuUtils) : (stats?.gpuPercent ?? null);

    // Combined VRAM used / total only across active GPUs that report both fields.
    const pairedGpus = activeGpus.filter((g) => g.memUsedBytes != null && g.memTotalBytes != null);
    let deviceVramUsed: number | null = null;
    let deviceVramTotal: number | null = null;
    if (pairedGpus.length > 0) {
      deviceVramUsed = pairedGpus.reduce((acc, g) => acc + (g.memUsedBytes ?? 0), 0);
      deviceVramTotal = pairedGpus.reduce((acc, g) => acc + (g.memTotalBytes ?? 0), 0);
    } else {
      const usedOnly = activeGpus.map((g) => g.memUsedBytes).filter((n): n is number => n != null);
      if (usedOnly.length > 0) deviceVramUsed = usedOnly.reduce((a, b) => a + b, 0);
    }

    let placementGpuBytes: number | null = null;
    if (placement) {
      let sum = 0;
      let any = false;
      for (const m of placement.models) {
        for (const part of m.parts) {
          if (!/^gpu/i.test(part.deviceId)) continue;
          const b = (part.weightsBytes ?? 0) + (part.kvBytes ?? 0) + (part.computeBytes ?? 0);
          if (b > 0) { sum += b; any = true; }
        }
      }
      if (any) placementGpuBytes = sum;
    }
    // Draw headline VRAM and per-GPU breakdown from ONE single source snapshot so a 1-GPU
    // headline never sits above a stale 2-GPU breakdown from another endpoint.
    const GIB = 1024 ** 3;
    const deviceTotalOnly = activeGpus.map((g) => g.memTotalBytes).filter((n): n is number => n != null && n > 0);
    const statsHasVram = stats != null && (stats.vramGb != null || (stats.vramTotalGb != null && stats.vramTotalGb > 0) || (stats.gpus != null && stats.gpus.length > 0));
    let vramUsedBytes: number | null = null;
    let vramTotalBytes: number | null = null;
    let perGpuVram: { id: string; usedBytes: number | null; totalBytes: number | null }[] = [];
    if (pairedGpus.length > 0 || deviceVramUsed != null) {
      vramUsedBytes = deviceVramUsed;
      vramTotalBytes = pairedGpus.length > 0 ? deviceVramTotal : null;
      if (activeGpus.length > 1) {
        perGpuVram = activeGpus.map((g) => ({ id: g.id, usedBytes: g.memUsedBytes, totalBytes: g.memTotalBytes }));
      }
    } else if (statsHasVram) {
      vramUsedBytes = stats.vramGb != null ? stats.vramGb * GIB : null;
      vramTotalBytes = stats.vramTotalGb != null && stats.vramTotalGb > 0 ? stats.vramTotalGb * GIB : null;
      if (stats.gpus && stats.gpus.length > 1) {
        perGpuVram = stats.gpus.map((g) => ({
          id: g.id,
          usedBytes: g.vramUsedGb != null ? g.vramUsedGb * GIB : null,
          totalBytes: g.vramTotalGb != null && g.vramTotalGb > 0 ? g.vramTotalGb * GIB : null,
        }));
      }
    } else if (deviceTotalOnly.length > 0) {
      vramUsedBytes = null;
      vramTotalBytes = deviceTotalOnly.reduce((a, b) => a + b, 0);
      if (activeGpus.length > 1) {
        perGpuVram = activeGpus.map((g) => ({ id: g.id, usedBytes: g.memUsedBytes, totalBytes: g.memTotalBytes }));
      }
    } else {
      vramUsedBytes = placementGpuBytes;
      vramTotalBytes = null;
      perGpuVram = [];
    }
    const vramPct = vramUsedBytes != null && vramTotalBytes != null && vramTotalBytes > 0
      ? Math.min(100, Math.max(0, (vramUsedBytes / vramTotalBytes) * 100))
      : null;

    const deviceCpuPct = cpuDev?.readouts.util ?? null;
    const cpuPct = deviceCpuPct ?? stats?.cpuPercent ?? null;
    const cpuIsEngineFallback = deviceCpuPct == null && stats?.cpuPercent != null;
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
      perGpuVram,
      cpuPct,
      cpuIsEngineFallback,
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

  const handleRouting = async (next: 'auto' | 'manual') => {
    if (routing == null || opBusy || next === routing) return;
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

  // Updates either the Everyday ("fast") or Complex ("smart") auto-routing role via buildRolesBody,
  // backfilling the paired required role only when unset, and mirroring Engine.tsx's judgePicker
  // guard so remote-machine optional roles are never silently cleared.
  const handlePickRole = async (role: 'fast' | 'smart', name: string) => {
    if (!rolesReply || !models || !name || opBusy !== null) return;
    const prevFast = fastModel;
    const prevSmart = smartModel;
    const nextDraft = {
      ...rolesReply.roles,
      [role]: name,
      ...(role === 'smart' && !rolesReply.roles.fast ? { fast: name } : {}),
      ...(role === 'fast' && !rolesReply.roles.smart ? { smart: name } : {}),
    };
    setFastModel(nextDraft.fast);
    setSmartModel(nextDraft.smart);
    setNotice(null);
    setOpBusy(`role:${role}`);
    try {
      const plan = buildRolesBody(nextDraft, rolesReply, models);
      const hasMachineBlock = [...plan.cleared, ...plan.unresolved].some((r) => plan.reasons[r] === 'machine');
      if (hasMachineBlock) {
        setFastModel(prevFast);
        setSmartModel(prevSmart);
        setNotice({ ok: false, text: t('engine.drawer.roleMachineBlocked') });
        return;
      }
      if (plan.unresolved.length > 0 || plan.body[role] !== name) {
        setFastModel(prevFast);
        setSmartModel(prevSmart);
        setNotice({ ok: false, text: t('engine.row.roleFailed') });
        return;
      }
      await setAutoRoles(plan.body);
      invalidateModelReads();
      // notifyModelsChanged triggers our own useModelsChanged -> refreshQuick once (avoiding double fetch).
      notifyModelsChanged();
      setNotice({ ok: true, text: t('engine.drawer.saved') });
    } catch (e) {
      setFastModel(prevFast);
      setSmartModel(prevSmart);
      setNotice({ ok: false, text: plainError(e, t('engine.row.roleFailed')) });
    } finally {
      setOpBusy(null);
    }
  };

  const handleLoadToggle = async (verb: 'load' | 'unload', name: string, force = false) => {
    if (!isAdmin || opBusy) return;
    setOpBusy(`${verb}:${name}`);
    setNotice(null);
    setInUsePrompt(null);
    try {
      const res = await loadOrUnload(verb, name, force);
      if (res.kind === 'in-use') {
        setInUsePrompt({ name, canForce: res.canForce });
        return;
      }
      invalidateModelReads();
      // notifyModelsChanged triggers our own useModelsChanged -> refreshQuick once (avoiding double fetch).
      notifyModelsChanged();
      setNotice({ ok: true, text: t('engine.drawer.saved') });
    } catch (e) {
      setNotice({ ok: false, text: modelErrorText(e, t('engine.drawer.saveFailed'), name) });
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

  const openAddService = () => {
    onOpenChange(false);
    go('engine', 'add-service');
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
      : telemetry.vramTotalBytes != null
        ? `${t('engine.live.notMeasured')} · ${formatBinaryBytes(telemetry.vramTotalBytes, locale)}`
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

  const slotModels = (devices.reading?.activity ?? []).filter((m) => m.slots?.length);
  const contextText = telemetry.activeTokens != null && telemetry.maxContext != null
    ? t('engine.drawer.contextUsed', { used: compactTokens(telemetry.activeTokens), max: compactTokens(telemetry.maxContext) })
    : telemetry.maxContext != null
      ? t('engine.drawer.contextMax', { max: compactTokens(telemetry.maxContext) })
      : t('engine.live.notMeasured');

  const pickerReady = rolesReply != null && models != null;
  const renderRolePicker = (role: 'fast' | 'smart', label: string, val: string) => {
    const inOptions = val !== '' && chatModels.some((m) => m.name === val);
    return (
      <label className="flex flex-col gap-1 text-xs text-fg-muted">
        <span className="font-medium text-fg">{label}</span>
        <select
          data-drawer-role-picker={role}
          value={val}
          disabled={!pickerReady || opBusy !== null}
          onChange={(e) => void handlePickRole(role, e.target.value)}
          className="min-h-touch w-full rounded-md bg-field px-2.5 text-sm text-fg outline-none focus-visible:ring-2 focus-visible:ring-brand disabled:opacity-50"
        >
          {!inOptions && (
            <option value={val} disabled>
              {val ? modelDisplayName(val) : (pickerReady ? '—' : t('common.loading'))}
            </option>
          )}
          {chatModels.map((m) => (
            <option key={m.name} value={m.name}>
              {modelDisplayName(m.name)}{isResident(m) ? ` · ${t('engine.st.loaded')}` : ''}
            </option>
          ))}
        </select>
      </label>
    );
  };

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
        {isMobile ? (
          <DrawerClose type="button" className="icon-btn" data-engine-drawer-close="" aria-label={t('common.close')} onClick={() => onOpenChange(false)}>
            <X className="i" strokeWidth={1.75} />
          </DrawerClose>
        ) : (
          <SheetClose className="icon-btn" data-engine-drawer-close="" aria-label={t('common.close')}>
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
              <div className="flex flex-wrap items-baseline justify-between gap-x-1.5 pt-0.5 text-xs" data-metric="vram">
                <span className="text-fg-subtle">{t('engine.drawer.vram')}</span>
                <span className="font-mono tabular-nums text-fg-muted">{vramText}</span>
              </div>
              {telemetry.vramPct != null && <Progress value={telemetry.vramPct} aria-label={t('engine.drawer.vram')} />}
              {telemetry.perGpuVram.length > 1 && (
                <div className="flex flex-col gap-0.5 pt-0.5" data-metric="vram-per-gpu">
                  {telemetry.perGpuVram.map((g) => {
                    const val = g.usedBytes != null && g.totalBytes != null
                      ? `${formatBinaryBytes(g.usedBytes, locale)} / ${formatBinaryBytes(g.totalBytes, locale)}`
                      : g.usedBytes != null
                        ? formatBinaryBytes(g.usedBytes, locale)
                        : g.totalBytes != null
                          ? `${t('engine.live.notMeasured')} · ${formatBinaryBytes(g.totalBytes, locale)}`
                          : t('engine.live.notMeasured');
                    return (
                      <div key={g.id} className="flex flex-wrap items-baseline justify-between gap-x-1.5 font-mono text-xs tabular-nums text-fg-subtle">
                        <span>{g.id.toUpperCase()}</span>
                        <span>{val}</span>
                      </div>
                    );
                  })}
                </div>
              )}
            </div>

            <div className="flex flex-col gap-1 rounded-lg bg-bg p-2.5">
              <div className="flex items-baseline justify-between gap-2 text-xs">
                <span className="font-medium text-fg" data-metric-label="cpu">
                  {telemetry.cpuIsEngineFallback ? t('engine.drawer.engineCpu') : t('engine.anim.cpu')}
                </span>
                <span className="font-mono tabular-nums text-fg-muted" data-metric="cpu">
                  {telemetry.cpuPct != null ? `${Math.round(telemetry.cpuPct)}%` : t('engine.live.notMeasured')}
                </span>
              </div>
              {telemetry.cpuPct != null && <Progress value={Math.min(100, Math.max(0, telemetry.cpuPct))} aria-label={telemetry.cpuIsEngineFallback ? t('engine.drawer.engineCpu') : t('engine.anim.cpu')} />}
              <span className="truncate font-mono text-xs tabular-nums text-fg-subtle" data-metric="ram">
                {t('engine.anim.ram')}: {ramText}
              </span>
            </div>

            <div className="flex flex-col gap-1 rounded-lg bg-bg p-2.5">
              <div className="flex items-baseline justify-between gap-2 text-xs">
                <span className="font-medium text-fg">{t('engine.drawer.throughput')}</span>
                <span className="font-mono tabular-nums text-fg-muted" data-metric="toks">
                  {telemetry.tokPerSec != null ? t('engine.tune.tokS', { n: formatFixed(telemetry.tokPerSec, 1) }) : t('engine.tel.idle')}
                </span>
              </div>
              {/* The slots below say it for each conversation; one figure for the whole engine beside them would contradict them. */}
              {slotModels.length === 0 && <span className="truncate font-mono text-xs tabular-nums text-fg-subtle" data-metric="context">
                {t('engine.drawer.context')}: {contextText}
              </span>}
              {slotModels.length === 0 && telemetry.contextPct != null && <Progress value={telemetry.contextPct} aria-label={t('engine.drawer.context')} />}
            </div>

            <div className="flex flex-col gap-1 rounded-lg bg-bg p-2.5">
              <div className="flex items-baseline justify-between gap-2 text-xs">
                <span className="font-medium text-fg">{t('engine.drawer.storage')}</span>
                <span className="font-mono tabular-nums text-fg-muted" data-metric="loaded-count">
                  {models != null ? `${formatCount(loadedChatModels.length)} ${t('engine.st.loaded')}` : '—'}
                </span>
              </div>
              <span className="truncate font-mono text-xs tabular-nums text-fg-subtle" data-metric="storage">
                {storageParts.length ? storageParts.join(' · ') : t('engine.live.notMeasured')}
              </span>
              {telemetry.ttft != null && (
                <span className="truncate font-mono text-xs tabular-nums text-fg-subtle">
                  {t('engine.tel.firstToken', { s: formatFixed(telemetry.ttft, 1) })}
                </span>
              )}
            </div>
          </div>

          {slotModels.map((m) => (
            <div key={`${m.machineId ?? ''}:${m.model}`} data-drawer-slots="" className="flex min-w-0 flex-col gap-2 rounded-lg bg-bg p-2.5">
              <span className="truncate text-xs font-medium text-fg" title={m.model}>{modelDisplayName(m.model)}</span>
              <EngineSlots activity={m} />
            </div>
          ))}
        </section>

        {/* 2. Quick model settings */}
        <section data-engine-drawer-quick="" className="flex flex-col gap-4 border-t border-border pt-4">
          <h2 className="text-xs font-semibold uppercase tracking-wide text-fg-subtle">{t('engine.drawer.quickSettings')}</h2>

          {loadError && (
            <p role="alert" data-drawer-load-error="" className="rounded-md bg-danger/10 px-2.5 py-2 text-xs text-danger">
              {t('engine.drawer.loadFailed')}
            </p>
          )}

          {/* Default routing for new chats: Auto vs Manual (disabled until loaded) */}
          <div className="flex flex-col gap-1.5">
            <div className="flex items-center justify-between gap-2">
              <span className="text-sm text-fg">{t('engine.drawer.routing')}</span>
              <div role="group" aria-label={t('engine.drawer.routing')} data-drawer-routing="" className="inline-flex rounded-lg bg-bg p-0.5 text-xs">
                <button
                  type="button"
                  data-routing-option="auto"
                  aria-pressed={routing === 'auto'}
                  disabled={routing == null || opBusy !== null}
                  onClick={() => void handleRouting('auto')}
                  className={cn(
                    'rounded-md px-2.5 py-1 transition-colors duration-instant focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring disabled:opacity-50',
                    routing === 'auto' ? 'bg-selected font-medium text-fg' : 'text-fg-muted hover:text-fg',
                  )}
                >
                  {t('engine.drawer.routeAuto')}
                </button>
                <button
                  type="button"
                  data-routing-option="manual"
                  aria-pressed={routing === 'manual'}
                  disabled={routing == null || opBusy !== null}
                  onClick={() => void handleRouting('manual')}
                  className={cn(
                    'rounded-md px-2.5 py-1 transition-colors duration-instant focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring disabled:opacity-50',
                    routing === 'manual' ? 'bg-selected font-medium text-fg' : 'text-fg-muted hover:text-fg',
                  )}
                >
                  {t('engine.drawer.routePin')}
                </button>
              </div>
            </div>
            {routing === 'manual' && (
              <p data-drawer-manual-hint="" className="text-xs text-fg-muted">
                {t('engine.drawer.manualHint')}
              </p>
            )}
          </div>

          {/* Honest Auto-routing role pickers: Everyday model (fast) + Complex model (smart) */}
          {chatModels.length > 0 ? (
            <div className="grid grid-cols-1 gap-2.5 sm:grid-cols-2" data-drawer-role-pickers="">
              {renderRolePicker('fast', t('engine.drawer.everydayModel'), fastModel)}
              {renderRolePicker('smart', t('engine.drawer.complexModel'), smartModel)}
            </div>
          ) : !loadError ? (
            <span className="text-xs text-fg-subtle">{models == null ? t('common.loading') : t('engine.drawer.noChatModels')}</span>
          ) : null}

          {/* Installed local models with independent per-model Load / Unload (sidecarProtected hidden) */}
          {chatModels.length > 0 && (
            <div className="flex flex-col gap-2">
              <span className="text-xs font-medium text-fg-muted">{t('engine.drawer.modelsList')}</span>
              <ul data-drawer-models-list="" className="flex flex-col gap-1.5">
                {chatModels.map((m) => {
                  const resident = isResident(m);
                  const canLoadUnload = isAdmin && !m.sidecarProtected;
                  const rowBusyLoad = opBusy === `load:${m.name}`;
                  const rowBusyUnload = opBusy === `unload:${m.name}`;
                  return (
                    <li key={m.name} data-drawer-model-row={m.name} className="flex flex-col gap-2 rounded-lg bg-bg px-2.5 py-2">
                      <div className="flex min-w-0 items-center gap-2">
                        <StatusDot state={resident ? 'running' : 'idle'} />
                        <div className="min-w-0 flex-1">
                          <div className="truncate text-xs font-medium text-fg" title={m.name}>{modelDisplayName(m.name)}</div>
                          <div className="text-xs tabular-nums text-fg-subtle">
                            {resident ? t('engine.drawer.loadedBadge') : t('engine.drawer.readyBadge')}
                            {m.sizeGB != null ? ` · ${formatSizeGB(m.sizeGB)}` : ''}
                          </div>
                        </div>
                        {canLoadUnload ? (
                          <Button
                            size="sm"
                            variant={resident ? 'outline' : 'secondary'}
                            data-drawer-load-toggle={resident ? 'unload' : 'load'}
                            data-drawer-model-action={m.name}
                            disabled={opBusy !== null}
                            onClick={() => void handleLoadToggle(resident ? 'unload' : 'load', m.name)}
                          >
                            {rowBusyLoad ? t('engine.drawer.loading')
                              : rowBusyUnload ? t('engine.drawer.unloading')
                              : resident ? t('engine.drawer.unload') : t('engine.drawer.load')}
                          </Button>
                        ) : (
                          <Badge variant={resident ? 'default' : 'outline'} className="shrink-0 text-xs">
                            {resident ? t('engine.drawer.loadedBadge') : t('engine.drawer.readyBadge')}
                          </Badge>
                        )}
                      </div>
                      {isAdmin && <EngineModelEstimate model={m.name} compact />}
                      {inUsePrompt && inUsePrompt.name === m.name && (
                        <div role="alert" className="flex flex-col gap-2 rounded-md bg-danger/10 p-2 text-xs text-fg">
                          <p>{t('engine.drawer.inUse')}</p>
                          {inUsePrompt.canForce && (
                            <Button
                              size="sm"
                              variant="destructive"
                              data-drawer-force-unload=""
                              disabled={opBusy !== null}
                              className="self-start"
                              onClick={() => void handleLoadToggle('unload', inUsePrompt.name, true)}
                            >
                              {t('engine.drawer.forceUnload')}
                            </Button>
                          )}
                        </div>
                      )}
                    </li>
                  );
                })}
              </ul>
            </div>
          )}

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

      {/* 3. Sticky bottom CTAs -> direct Add a model service or full Models & connections page */}
      <div className="flex shrink-0 flex-col gap-2 border-t border-border bg-surface p-3 min-[460px]:flex-row [@media(pointer:coarse)_and_(orientation:landscape)]:py-2">
        <Button
          type="button"
          variant="secondary"
          className="w-full min-[460px]:flex-1 phone:min-h-touch [@media(pointer:coarse)]:min-h-touch"
          data-engine-drawer-add-service=""
          onClick={openAddService}
        >
          <Plus className="mr-2 size-4" strokeWidth={1.75} aria-hidden />
          {t('engine.drawer.addService')}
        </Button>
        <Button
          type="button"
          className="w-full min-[460px]:flex-1 phone:min-h-touch [@media(pointer:coarse)]:min-h-touch"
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
        <DrawerContent className="flex max-h-sheet flex-col p-0">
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
