import { useEffect, useMemo, useRef, useState } from 'react';
import { cn } from '../lib/utils';
import { Badge } from '../components/ui/badge';
import { Card, CardHeader, CardTitle } from '../components/ui/card';
import { StatusDot, type DotState } from '../components/StatusDot';
import { Sparkline } from '../components/Sparkline';
import { fetchAutoRoles, fetchInstalledModels, fetchStats } from '../../shared/api';
import { fetchMachines, type Machine, type MachineService } from '../../shared/machines-api';
import { isAppServer, machineDisplayName, machineTitleTipKey, mergeDuplicateMachines } from '../lib/machines-view';
import { fetchAssignments } from '../../shared/models/assignments';
import { formatBinaryUnit } from '../../shared/number-format';
import { isResident } from '../../shared/model-residency';
import type { InstalledModel } from '../../shared/types';
import { fetchBudget } from '../data/engine-admin';
import { usePolled } from '../data/poll';
import { fetchDevices } from '../data/engine-devices';
import { fetchPlacement } from '../data/engine-placement';
import { placementFor, type PlacementReading } from '../data/engine-placement-parse';
import { ageUnit, ENGINE_IDS, heldByDevice, machinesById, readingAge, serverMachine, type DeviceMachine, type ModelActivity } from '../data/engine-devices-parse';
import { EngineNow } from './EngineNow';
import { EngineAnimation } from './EngineAnimation';
import { DeviceSection, ServerCard } from './EngineDevices';
import { ModelLayers } from './LayerStrip';
import {
  buildCards, memoryBar, parseStats, pushReading, segmentWidths, sparkReady, summariseReadings,
  type ChipId, type LiveAssigned, type LiveCard, type LiveHealth, type LiveModel, type LiveRoles, type MemoryBar, type SparkPoint, type StatsReading,
} from '../data/engine-live-parse';
import { activeLocale, useT } from '../i18n';
import { formatCount, formatFixed, formatSizeGB } from '../i18n/format';
import '../i18n/engine';
import '../i18n/common';

/** GiB with one decimal only when there is one ("24 GiB", "19.7 GiB"). */
const gib = (n: number) => formatBinaryUnit(n, 'GiB', activeLocale(), { max: 1 });

import { LIVE_INTERVALS, type LiveIntervals } from '../data/engine-live-intervals';
export { LIVE_INTERVALS, type LiveIntervals };
/** This section watches the devices closely (2 s, and a hidden tab asks nothing); the AI page's status block keeps the slower shared pace. */
const NOW_INTERVALS: LiveIntervals = { ...LIVE_INTERVALS, devices: 2000 };
/** A reading whose time has not moved for this many polls (plus a little slack) is no longer current: nothing animates on it. */
const LIVE_POLLS = 3;
const LIVE_SLACK_MS = 2000;
/** The speed line keeps the last five minutes of readings. */
const SPARK_MINUTES = 5;
const SPARK_WINDOW_MS = SPARK_MINUTES * 60_000;
/** Two readings further apart than this many polls (a failed read, a hidden tab) are not joined by a line. */
const SPARK_GAP_POLLS = 2.5;
/** The line waits until the readings span this many polls (20 s at the usual pace): a few readings hugging the edge of a five-minute chart are a blip. */
const SPARK_MIN_POLLS = 10;

const CHIP_KEY = {
  fast: 'engine.role.fast', smart: 'engine.role.smart', code: 'engine.role.code', creative: 'engine.role.creative', vision: 'engine.role.vision',
  embedding: 'engine.live.chip.embedding', reranker: 'engine.live.chip.reranker', decision: 'engine.live.chip.decision', system: 'engine.live.chip.system',
} as const satisfies Record<ChipId, string>;
const HEALTH_KEY = { up: 'engine.live.mach.up', down: 'engine.live.mach.down', unreachable: 'engine.live.mach.unreachable', idle: 'engine.live.mach.idle' } as const;
const AGE_KEY = { s: 'engine.dev.age.s', min: 'engine.dev.age.min', h: 'engine.dev.age.h' } as const;
const HEALTH_DOT: Record<LiveHealth, DotState> = { up: 'running', idle: 'idle', down: 'disconnected', unreachable: 'busy', unknown: 'idle' };

/** A status the server did not give is "not measured", said in words (the tooltip says why) and never a zero. `tip` words a different reason. */
function NotMeasured({ tip }: { tip?: string }) {
  const t = useT();
  return <span title={tip ?? t('engine.live.notMeasuredTip')} className="text-fg-muted">{t('engine.live.notMeasured')}</span>;
}

/** What a screen reader is told about the engine: nothing until its state CHANGES (running to stopped or back), then that change, and the same words stay
 *  until the next change. A live region that spoke on every poll would never stop; the numbers on screen change often and are read on request. The
 *  first reading is not a change (the page already shows it). The caller words the announcement at render time, so a language arriving late reads right. */
function useStateChange(up: boolean | null): 'up' | 'down' | '' {
  const [said, setSaid] = useState<'up' | 'down' | ''>('');
  const seen = useRef<boolean | null>(null);
  useEffect(() => {
    if (up == null) return;
    if (seen.current != null && seen.current !== up) setSaid(up ? 'up' : 'down');
    seen.current = up;
  }, [up]);
  return said;
}

/** The time now, moved on every `ms`: it only drives the "updated n s ago" words. Nothing announces it (it sits in no live region), and closing the section stops it. */
function useNow(ms: number): number {
  const [now, setNow] = useState(() => Date.now());
  useEffect(() => {
    const id = setInterval(() => setNow(Date.now()), ms);
    return () => clearInterval(id);
  }, [ms]);
  return now;
}

function Tile({ label, children }: { label: string; children: React.ReactNode }) {
  return (
    <div className="die flex min-w-0 flex-col gap-1">
      <dt className="text-xs text-fg-muted">{label}</dt>
      <dd className="flex min-w-0 flex-col gap-1 text-lg font-heading tabular-nums">{children}</dd>
    </div>
  );
}

function Summary({ stats, failed, series, budgetGib, intervals }: { stats: StatsReading | null; failed: boolean; series: SparkPoint[]; budgetGib: number | null; intervals: LiveIntervals }) {
  const t = useT();
  const spark = summariseReadings(series);
  const tok = (n: number) => t('engine.tune.tokS', { n: formatFixed(n, 1) });
  const minutes = String(SPARK_MINUTES);
  // A few readings are no line: until there are enough the tile says it is collecting them (no blip, no lowest/highest from one or two numbers).
  const minSpanMs = intervals.stats * SPARK_MIN_POLLS;
  const drawn = sparkReady(series, undefined, minSpanMs);
  const sparkLabel = spark && spark.latest != null
    ? t('engine.live.spark', { minutes, now: tok(spark.latest), min: tok(spark.min), max: tok(spark.max) })
    : t('engine.live.sparkCollecting');
  // Until the first answer a tile says it is reading; after a failed first answer it says "not measured". A field the server left empty is "not measured" too.
  const missing = failed ? <span className="text-base font-medium"><NotMeasured /></span> : <span className="text-sm font-normal text-fg-muted">{t('engine.tel.reading')}</span>;
  const empty = <span className="text-base font-medium"><NotMeasured /></span>;
  return (
    <dl className="grid grid-cols-2 gap-3 lg:grid-cols-4">
      <Tile label={t('engine.live.health')}>
        {stats ? <span className="flex items-center gap-2 text-base font-medium"><span aria-hidden className="flex"><StatusDot state={stats.up ? 'running' : 'disconnected'} /></span>{stats.up ? t('engine.live.up') : t('engine.live.down')}</span> : missing}
      </Tile>
      <Tile label={t('engine.live.speed')}>
        <span className="tps-fig">{!stats ? missing : stats.tokPerSec != null ? tok(stats.tokPerSec) : stats.up ? <span className="text-base font-medium text-fg-muted">{t('engine.tel.idle')}</span> : empty}</span>
        <Sparkline points={series} windowMs={SPARK_WINDOW_MS} gapMs={intervals.stats * SPARK_GAP_POLLS} minSpanMs={minSpanMs} label={sparkLabel} collecting={t('engine.live.sparkCollecting')} />
        {spark && drawn && <span className="text-xs font-normal text-fg-muted">{t('engine.live.sparkRange', { min: tok(spark.min), max: tok(spark.max) })}</span>}
      </Tile>
      <Tile label={t('engine.live.requests')}>
        <span className="text-xl">{!stats ? missing : stats.requests != null ? t.plural('engine.tel.requests', stats.requests) : empty}</span>
        <span className="flex flex-wrap gap-x-1 text-xs font-normal text-fg-muted"><span>{t('engine.live.waiting')}:</span><NotMeasured tip={t('engine.live.waitingTip')} /></span>
      </Tile>
      <Tile label={t('engine.live.memory')}>
        <span className="text-xl">{!stats ? missing : stats.vramGib != null ? (budgetGib != null ? t('engine.live.of', { used: gib(stats.vramGib), budget: gib(budgetGib) }) : gib(stats.vramGib)) : empty}</span>
      </Tile>
    </dl>
  );
}

/** One stacked bar for the memory of the machine this server runs on: model files (an estimate from their size), the engine's other use (measured use minus
 *  those files, so also an estimate), the rest of the budget free. The words under it carry every number; the drawing is never the only key. */
function MemoryBarView({ bar, machine }: { bar: MemoryBar; machine: string }) {
  const t = useT();
  const widths = segmentWidths(bar);
  const estimate = t('engine.live.estimate');
  const items: { id: string; label: string; value: string; kind?: string; swatch?: string }[] = [
    { id: 'files', label: t('engine.live.mem.files'), value: gib(bar.filesGib), kind: estimate, swatch: 'rounded-none bg-seg-model' },
    { id: 'other', label: t('engine.live.mem.rest'), value: bar.otherGib != null ? gib(bar.otherGib) : t('engine.live.notMeasured'), kind: bar.otherGib != null ? estimate : undefined, swatch: 'rounded-full bg-seg-kv' },
    ...(bar.budgetGib != null ? [
      { id: 'free', label: t('engine.live.mem.free'), value: gib(Math.max(0, bar.totalGib - bar.filesGib - (bar.otherGib ?? 0))), kind: estimate },
      { id: 'budget', label: t('engine.live.mem.budget'), value: gib(bar.budgetGib) },
    ] : []),
  ];
  const say = (i: (typeof items)[number]) => (i.kind ? t('engine.live.mem.itemKind', { label: i.label, value: i.value, kind: i.kind }) : t('engine.live.mem.item', { label: i.label, value: i.value }));
  return (
    <div className="flex flex-col gap-2">
      <div role="img" aria-label={t('engine.live.mem.aria', { machine, items: items.map(say).join('; ') })} className="flex h-2.5 w-full gap-0.5 overflow-hidden rounded-full bg-seg-track">
        {widths.files > 0 && <span data-seg="files" className="h-full bg-seg-model" style={{ width: `${widths.files}%` }} />}
        {widths.other > 0 && <span data-seg="other" className="h-full bg-seg-kv" style={{ width: `${widths.other}%` }} />}
      </div>
      <ul className="flex flex-col gap-1 text-xs text-fg-muted sm:flex-row sm:flex-wrap sm:gap-x-4">
        {items.map((i) => (
          <li key={i.id} data-legend={i.id} className="flex items-center gap-1.5">
            {i.swatch && <span aria-hidden data-swatch={i.id} className={cn('size-2.5 shrink-0', i.swatch)} />}
            <span>{say(i)}</span>
          </li>
        ))}
      </ul>
    </div>
  );
}

function MachineCard({ card, machine = null, services = [], bar, statsUp, devices, stale, placement, activity, live, ownsAliases = false }: { /** This card is the one that rows sent as `local`, `engine` or without a machine id belong to. */ ownsAliases?: boolean; activity: ModelActivity[] | null; live: boolean; card: LiveCard; machine?: Machine | null; services?: readonly MachineService[]; /** What the server says about where each resident model's layers run (administrators only; null when it says nothing). */ placement: PlacementReading | null; /** The device readings are older than the stale limit. */ stale: boolean; bar: MemoryBar | null; /** What the engine's own reading says (null: not read). */ statsUp: boolean | null; /** What the server listed under this machine's id (null: nothing to show). */ devices: DeviceMachine | null }) {
  const t = useT();
  const name = machine
    ? machineDisplayName(machine, services, t('engine.mach.primaryHost'))
    : machineDisplayName({ id: card.id, builtIn: card.builtIn, name: card.name, address: null }, [], t('engine.mach.primaryHost'));
  // The engine host has no health from the machines route when the reader is not an administrator (the server refuses it): its state
  // is the engine's own reading, the same one the Engine tile above shows, so a card never says "Not measured" beside a "Running" tile.
  const own = card.isEngine && card.health === 'unknown' && statsUp != null;
  // The server's own name for each device of this machine: the layer strip names devices from the data, and shows a device's id when the server named none.
  const deviceNames = useMemo(() => Object.fromEntries((devices?.devices ?? []).filter((d) => d.name).map((d) => [d.id, d.name as string])), [devices]);
  const dot: DotState = own ? (statsUp ? 'running' : 'disconnected') : HEALTH_DOT[card.health];
  const tipKey = machineTitleTipKey(machine ?? card);
  return (
    <Card data-machine={card.id}>
      <CardHeader>
        <CardTitle title={tipKey ? t(tipKey) : undefined}>{name}</CardTitle>
        <span className="flex items-center gap-1.5 text-xs text-fg-muted">
          <span aria-hidden className="flex"><StatusDot state={dot} /></span>
          {own ? (statsUp ? t('engine.live.up') : t('engine.live.down')) : card.health === 'unknown' ? <NotMeasured /> : t(HEALTH_KEY[card.health])}
        </span>
      </CardHeader>
      <section className="flex flex-col gap-1.5">
        <h3 className="text-xs font-medium text-fg-muted">{t('engine.live.mem.title')}</h3>
        {card.isEngine
          ? (bar ? <MemoryBarView bar={bar} machine={name} /> : <p className="text-xs text-fg-muted"><NotMeasured /></p>)
          : <p className="text-xs text-fg-muted">{t('engine.live.mem.none')}</p>}
      </section>
      {devices && <DeviceSection machine={devices} name={name} stale={stale} live={live} held={heldByDevice(placement?.models ?? [], activity, ownsAliases ? [devices.id, card.id, ...ENGINE_IDS, null] : [devices.id, card.id])} />}
      <section className="flex flex-col gap-1.5">
        <h3 className="text-xs font-medium text-fg-muted">{t('engine.models')}</h3>
        {card.entries.length === 0 ? <p className="text-xs text-fg-muted">{t('engine.live.noModels')}</p> : (
          <ul className="flex flex-col gap-1.5">
            {card.entries.map((e) => (
              <li key={e.name} data-model={e.name} className="flex min-w-0 flex-col gap-1 rounded-lg bg-field px-3 py-2">
                <span className="flex min-w-0 items-baseline justify-between gap-2">
                  <span className="truncate text-sm font-medium text-fg" title={e.name}>{e.name}</span>
                  {e.resident === false && <span className="shrink-0 text-xs text-fg-muted">{t('engine.live.notLoaded')}</span>}
                  {e.sizeGB != null && e.resident !== false && <span className="shrink-0 text-xs tabular-nums text-fg-muted">{formatSizeGB(e.sizeGB)}</span>}
                </span>
                {e.chips.length > 0 && (
                  <ul aria-label={t('engine.col.roles')} className="flex flex-wrap gap-1">
                    {e.chips.map((c) => <li key={c}><Badge data-chip={c} variant="default">{t(CHIP_KEY[c])}</Badge></li>)}
                  </ul>
                )}
                {(() => {
                  // Only a model the server gave a trustworthy per-layer list for gets a strip: without one nothing is shown (never drawn from a guess).
                  const p = placementFor(placement, card.id, e.name) ?? (ownsAliases ? placementFor(placement, 'local', e.name) ?? placementFor(placement, null, e.name) : null);
                  return p?.layers ? <ModelLayers model={e.name} layers={p.layers} names={deviceNames} source={p.source} layersSource={p.layersSource} /> : null;
                })()}
              </li>
            ))}
          </ul>
        )}
      </section>
    </Card>
  );
}

/** A machine card shows the devices the server listed under that machine's id. The computer this app runs on has its own card, so it is never repeated on another. */
const deviceFor = (m: DeviceMachine | undefined): DeviceMachine | null => (m && m.kind !== 'server' ? m : null);
/** The reads, one function each for the life of the page (usePolled reads them through a ref, so an inline arrow would also work; these are stable on purpose). */
const loadMachines = () => fetchMachines({ health: true });
const loadRoles = () => fetchAutoRoles().then((r) => r.roles);
const keepTrying = { keepRetrying: true } as const;
const notAsked = { enabled: false } as const;

const asLiveModels = (models: readonly InstalledModel[] | null): LiveModel[] => (models ?? []).filter((m) => !m.missingFile).map((m) => ({ name: m.name, sizeGB: m.sizeGB, resident: isResident(m), system: m.system === true }));
/** The one engine reading no card claims by id, for the card that may take it. An administrator's list says which card an id was merged into. A member's page has
 *  no list, so the guess is allowed only when it cannot be wrong: exactly one unclaimed engine reading and exactly one engine card. */
export function engineAliasFor<M extends { id: string }>({ isAdmin, engines, engineCardCount, cardId, idMap }: { isAdmin: boolean; engines: M[]; engineCardCount: number; cardId: string; idMap?: Record<string, string> }): M | undefined {
  if (isAdmin) return engines.find((m) => idMap?.[m.id] === cardId);
  return engines.length === 1 && engineCardCount === 1 ? engines[0] : undefined;
}

/** The Live section of the Engine page (behind the `engineView` switch): how the engine and each machine are doing right now, from routes the
 *  server already has. It only reads. Each card has its own reading, so one route failing leaves the others as they are. */
export function EngineLive({ isAdmin, models: pageModels, intervals = NOW_INTERVALS }: { isAdmin: boolean; /** The page's own list: what shows until this section's first reading arrives. */ models: InstalledModel[] | null; intervals?: LiveIntervals }) {
  const t = useT();
  // The model list is read again at the machines' pace (it follows an idle unload or a load made elsewhere): what is loaded decides the Free and
  // Other-in-use figures, so a list read once would go stale. A hidden tab asks nothing and closing the section stops it (usePolled).
  const list = usePolled(fetchInstalledModels, intervals.machines, () => true, keepTrying);
  const models = list.data ?? pageModels;
  const stats = usePolled(fetchStats, intervals.stats, () => true, keepTrying);
  // Only an administrator reads the machines (the server refuses anyone else); a member's page asks nothing here and shows this server's own card.
  const machines = usePolled(loadMachines, intervals.machines, () => true, isAdmin ? keepTrying : notAsked);
  const budget = usePolled(fetchBudget, intervals.slow, () => false);
  const roles = usePolled(loadRoles, intervals.slow, () => true, keepTrying);
  const assignments = usePolled(fetchAssignments, intervals.slow, () => true, keepTrying);
  // Device readings: a 404 (the server's switch is off, or the route is not there yet) is "not available": one request, nothing new on screen, no error and no retry.
  const devices = usePolled(fetchDevices, intervals.devices ?? 2000, (a) => a.available, keepTrying);
  // Model placement (administrators only; the server refuses anyone else, and a refusal stops the poll for good). A 404 is "not available": one request, nothing
  // on screen, no retry. Only the per-layer list in it is used here (the layer strip), and only when the server sent one.
  const placement = usePolled(fetchPlacement, intervals.placement ?? LIVE_INTERVALS.placement ?? 10_000, (a) => a.available, isAdmin ? keepTrying : notAsked);
  const placementReading = isAdmin && placement.data?.available ? placement.data.reading : null;

  const reading = useMemo(() => parseStats(stats.data), [stats.data]);
  // Each answer adds a reading with the time it was taken. A failed read or a tick skipped while the tab was hidden adds nothing, so the time between
  // two readings is the gap in the line (see sparkRuns).
  const [series, setSeries] = useState<SparkPoint[]>([]);
  useEffect(() => { if (reading) setSeries((s) => pushReading(s, Date.now(), reading.tokPerSec, SPARK_WINDOW_MS)); }, [reading]);

  const installed = useMemo(() => asLiveModels(models), [models]);
  const assigned = useMemo<LiveAssigned>(() => {
    const out: LiveAssigned = {};
    for (const s of assignments.data?.services ?? []) {
      if ((s.id === 'embedding' || s.id === 'reranker' || s.id === 'decision' || s.id === 'sensitivity') && typeof s.model === 'string' && s.model && s.state !== 'off' && s.state !== 'missing') out[s.id] = s.model;
    }
    return out;
  }, [assignments.data]);
  const liveRoles: LiveRoles | null = roles.data ?? null;

  const rawView = machines.data;
  const view = useMemo(() => (rawView ? mergeDuplicateMachines(rawView) : null), [rawView]);
  const cards = useMemo(() => buildCards({
    machines: view ? view.machines.map((m) => ({ id: m.id, builtIn: m.builtIn, kind: m.kind, engineHost: m.engineHost, roles: m.roles, name: m.name })) : [{ id: 'local', builtIn: true, name: null }],
    services: view ? view.services.map((s) => ({ id: s.id, machine: s.host ?? s.machine, model: s.model })) : [],
    health: view?.health?.machines ?? null, roles: liveRoles, assigned, installed,
  }), [view, liveRoles, assigned, installed]);
  const serverEntry = view?.machines.find((m) => isAppServer(m) && m.id !== 'local') ?? null;
  const serverHostName = serverEntry ? machineDisplayName(serverEntry, view?.services ?? [], '') || null : null;
  const bar = useMemo(() => memoryBar({ resident: installed.filter((m) => m.resident), vramGib: reading?.vramGib ?? null, budgetGib: budget.data?.budgetGib ?? null }), [installed, reading, budget.data]);

  const deviceReading = devices.data?.available ? devices.data.reading : null;
  const byMachine = useMemo(() => machinesById(deviceReading), [deviceReading]);
  const server = useMemo(() => serverMachine(deviceReading), [deviceReading]);
  const deviceNote = devices.error !== '' && devices.data?.available !== false ? (deviceReading ? t('engine.dev.stale') : t('engine.dev.failed')) : '';
  const now = useNow(intervals.age ?? LIVE_INTERVALS.age ?? 5000);
  const age = deviceReading ? readingAge(deviceReading.measuredAt, now) : null;
  const stale = age?.stale === true;
  const ageUnits = age ? ageUnit(age.seconds) : null;
  // "Current" is judged by when the server's reading time last MOVED, by this device's clock, so a clock that differs from the server's does not matter.
  const stamp = deviceReading ? deviceReading.measuredAt ?? deviceReading : null;
  const [movedAt, setMovedAt] = useState(0);
  useEffect(() => { if (stamp != null) setMovedAt(Date.now()); }, [stamp]);
  const live = deviceReading != null && devices.error === '' && !stale && Date.now() - movedAt < LIVE_POLLS * (intervals.devices ?? 2000) + LIVE_SLACK_MS;
  const activity = deviceReading?.activity ?? null;
  const failedStats = stats.error !== '' && !reading;
  const machinesFailed = isAdmin && machines.error !== '' && !view;
  // Machine cards need the list: an administrator's page makes none until it is in (a member's page has no list and shows this server's own card).
  const machineCards = !(isAdmin && !view) && !(view && view.machines.length === 0);
  const change = useStateChange(reading ? reading.up : null);
  const announced = change === 'up' ? t('engine.live.srUp') : change === 'down' ? t('engine.live.srDown') : '';

  return (
    <div role="region" aria-label={t('engine.live.regionAria')} data-engine-live className="inf flex flex-col gap-4">
      <div className="inf-head"><h2>{t('engine.live.heading')}</h2><span className="where">{isAdmin ? t('engine.live.lede') : t('engine.live.memberNote')}</span></div>
      <p role="status" aria-live="polite" className="sr-only">{announced}</p>
      <Summary stats={reading} failed={failedStats} series={series} budgetGib={budget.data?.budgetGib ?? null} intervals={intervals} />
      {failedStats && <p role="alert" className="rounded-lg bg-danger/10 p-3 text-sm text-danger">{stats.error}</p>}
      {stats.error !== '' && reading && <p className="text-xs text-fg-muted">{t('engine.live.stale')}</p>}
      {/* The same live readings twice: as words and bars on the left, as the animation beside them (wide screens; below that it follows). */}
      <div className="inf-grid lg:items-start">
        <EngineNow available={devices.data ? devices.data.available : null} loading={devices.error === ''} activity={activity} live={live} placementMissing={isAdmin && placement.data?.available === false} />
        <EngineAnimation available={devices.data ? devices.data.available : null} reading={deviceReading} live={live} className="rounded-lg bg-surface p-3" />
      </div>
      <section aria-labelledby="v2-live-machines" className="flex flex-col gap-3">
        <h2 id="v2-live-machines" className="sec-label"><b>{t('engine.live.machines')}</b>{cards.length > 0 && <span> · {cards.length}</span>}</h2>
        {deviceNote && <p data-devices-note className="text-xs text-fg-muted">{deviceNote}</p>}
        {age && ageUnits && (
          <p className="flex flex-wrap items-baseline gap-x-2 text-xs text-fg-muted">
            <span data-devices-age>{t(AGE_KEY[ageUnits.unit], { n: formatCount(ageUnits.n, activeLocale(), 0) })}</span>
            {stale && <span data-devices-stale className="font-medium text-fg">{t('engine.dev.staleReading')}</span>}
          </p>
        )}
        {/* The server card comes from the devices route alone, so it never waits for the machines list or hides when that list fails: the part that is
            missing says so in one plain line, and the machine cards (which need the list) come in when it does. */}
        {machinesFailed
          ? <p data-machines-note role="alert" className="rounded-lg bg-surface p-3 text-sm text-fg-muted">{t('engine.live.machinesFailed')}</p>
          : view && view.machines.length === 0 ? <p data-machines-note className="text-sm text-fg-muted">{t('engine.live.machinesNone')}</p>
          : (isAdmin && !view) ? <p data-machines-note className="px-1 py-2 text-sm text-fg-muted">{t('engine.mach.reading')}</p>
          : null}
        {(server || machineCards) && (
          <div className="grid grid-cols-1 gap-3 md:grid-cols-2">
            {server && <ServerCard machine={server} stale={stale} hostName={serverHostName} live={live} held={heldByDevice(placementReading?.models ?? [], activity, [server.id])} />}
            {machineCards && cards.map((c) => {
              const machine = view?.machines.find((m) => m.id === c.id) ?? null;
              // The server may name the engine after a merged machine. An administrator's list says which card that id was merged into; a member's page has
              // no list, so its one generic card takes the one engine reading no card claims by id. An id nothing confirms is not guessed onto a card.
              const engines = (deviceReading?.machines ?? []).filter((m) => m.kind === 'engine' && !cards.some((x) => x.id === m.id));
              // `local` and `engine` name one machine, so one card takes them: the one `local` was merged into, else the only engine card.
              const engineCards = cards.filter((x) => x.isEngine);
              const alias = engineAliasFor({ isAdmin, engines, engineCardCount: engineCards.length, cardId: c.id, idMap: view?.idMap });
              const ownsAliases = c.isEngine && (view?.idMap.local ? view.idMap.local === c.id : engineCards.length === 1 || c.id === 'local');
              const dev = byMachine.get(c.id) ?? (ownsAliases ? ENGINE_IDS.map((id) => byMachine.get(id)).find(Boolean) : undefined) ?? (c.isEngine ? alias : undefined);
              return <MachineCard key={c.id} ownsAliases={ownsAliases} card={c} machine={machine} services={view?.services} bar={c.isEngine ? bar : null} statsUp={reading ? reading.up : null} devices={deviceFor(dev)} stale={stale} placement={placementReading} activity={activity} live={live} />;
            })}
          </div>
        )}
      </section>
    </div>
  );
}
