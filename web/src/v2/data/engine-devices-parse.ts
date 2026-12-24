// The Engine page's device readings, as plain functions (no imports, same style as engine-live-parse.ts): what GET /api/engine/devices says, turned into what
// the screen draws. Honesty rules: a number the server did not send, or sent as null, is `null` (shown as "Not measured"), never 0 and never guessed. A field the
// server left out altogether is absent from `readouts` (a member's reduced answer carries no gauges, so none are drawn). Memory that a graphics device shares
// with the computer's RAM is flagged (`usesRam`) and is never added to the RAM figure. Nothing here looks at a device's name.

export type DeviceKind = 'igpu' | 'gpu' | 'ram' | 'cpu' | 'ssd' | 'other';
const KINDS: readonly DeviceKind[] = ['igpu', 'gpu', 'ram', 'cpu', 'ssd', 'other'];

export type ReadoutId = 'util' | 'temp' | 'power' | 'clock';
/** A gauge the server named: a number, or null when it could not measure it. A gauge the server did not name at all is not a key here. */
export type DeviceReadouts = Partial<Record<ReadoutId, number | null>>;

export interface DeviceReading {
  id: string;
  kind: DeviceKind;
  /** The server's own name for the device (hardware names are data, never words of this app). Null when it sent none. */
  name: string | null;
  memTotalBytes: number | null;
  memUsedBytes: number | null;
  /** The device's memory is part of the computer's RAM (`sharesMemoryWith: "ram"`). */
  usesRam: boolean;
  /** What the power figure covers, as the server says it ("package" = the whole chip). Null when not given. */
  powerScope: string | null;
  /** Whether the engine runs models on this device (`inference: true|false`); null when the server does not say. A device's name never decides it. */
  inference: boolean | null;
  readouts: DeviceReadouts;
}

export type MachineKind = 'server' | 'engine' | 'other';
export type MachineSource = 'local' | 'agent' | 'none' | 'unknown';
export interface DeviceMachine {
  id: string;
  /** The server's name for the machine; the screen words the server's own card itself. */
  name: string | null;
  kind: MachineKind;
  source: MachineSource;
  reason: string | null;
  devices: DeviceReading[];
}
/** What a model is doing at the moment of the reading, as the server says it (never inferred here from speeds or counts). */
/** `unknown`: the server could not tell what the model is doing (or said something this build does not know). */
export type ActivityState = 'idle' | 'busy' | 'loading' | 'unknown';
/** One slot of a loaded model (it holds one conversation). Null: the engine has not said. `accepted` of `drafted` tokens were kept over the last `replies` replies. */
export interface SlotReading { id: number; working: boolean | null; used: number | null; size: number | null; accepted: number | null; drafted: number | null; replies: number | null }
export interface ModelActivity { model: string; machineId: string | null; state: ActivityState; tokensPerSecond: number | null; /** Only there when the server sent a slots list. */ slots?: SlotReading[]; /** The slots draw on one context together. */ sharedContext?: boolean }
export interface DevicesReading {
  measuredAt: string | null;
  machines: DeviceMachine[];
  /** Null when the server sent no `activity` list at all: it does not say, which is not the same as nothing running. */
  activity: ModelActivity[] | null;
}

const finite = (v: unknown): v is number => typeof v === 'number' && Number.isFinite(v);
const nonNegative = (v: unknown): number | null => (finite(v) && v >= 0 ? v : null);
const anyNumber = (v: unknown): number | null => (finite(v) ? v : null);
/** A percentage of 0 to 100: a figure above 100 reads 100 (it can only be a rounding or a reader slip), a negative or non-finite one is not measured. */
const percent = (v: unknown): number | null => (finite(v) && v >= 0 ? Math.min(100, v) : null);
const text = (v: unknown): string | null => (typeof v === 'string' && v.trim() ? v : null);
const has = (o: Record<string, unknown>, k: string) => Object.prototype.hasOwnProperty.call(o, k);

function parseDevice(raw: unknown, index: number): DeviceReading | null {
  if (!raw || typeof raw !== 'object') return null;
  const d = raw as Record<string, unknown>;
  const kind = (KINDS as readonly unknown[]).includes(d.kind) ? (d.kind as DeviceKind) : 'other';
  const readouts: DeviceReadouts = {};
  if (has(d, 'utilPct')) readouts.util = percent(d.utilPct);
  if (has(d, 'tempC')) readouts.temp = anyNumber(d.tempC);
  if (has(d, 'powerW')) readouts.power = nonNegative(d.powerW);
  if (has(d, 'clockMhz')) readouts.clock = nonNegative(d.clockMhz);
  return {
    id: text(d.id) ?? `device-${index}`,
    kind,
    name: text(d.name),
    memTotalBytes: nonNegative(d.memTotalBytes),
    memUsedBytes: nonNegative(d.memUsedBytes),
    usesRam: d.sharesMemoryWith === 'ram',
    powerScope: text(d.powerScope),
    inference: typeof d.inference === 'boolean' ? d.inference : null,
    readouts,
  };
}

function parseMachine(raw: unknown): DeviceMachine | null {
  if (!raw || typeof raw !== 'object') return null;
  const m = raw as Record<string, unknown>;
  const id = text(m.machineId);
  if (!id) return null;
  const kind: MachineKind = m.kind === 'server' ? 'server' : m.kind === 'engine' ? 'engine' : 'other';
  const source: MachineSource = m.source === 'local' || m.source === 'agent' || m.source === 'none' ? m.source : 'unknown';
  const devices = (Array.isArray(m.devices) ? m.devices : []).map(parseDevice).filter((d): d is DeviceReading => d !== null);
  return { id, name: text(m.name), kind, source, reason: text(m.reason), devices };
}

function parseSlot(raw: unknown): SlotReading | null {
  if (!raw || typeof raw !== 'object') return null;
  const s = raw as Record<string, unknown>;
  const id = nonNegative(s.id);
  if (id === null || !Number.isInteger(id)) return null;
  const accepted = nonNegative(s.draftAccepted), drafted = nonNegative(s.draftGenerated);
  const counted = accepted !== null && drafted !== null && accepted <= drafted;
  return { id, working: typeof s.working === 'boolean' ? s.working : null, used: nonNegative(s.contextUsed), size: nonNegative(s.contextSize), accepted: counted ? accepted : null, drafted: counted ? drafted : null, replies: nonNegative(s.draftReplies) };
}

function parseActivity(raw: unknown): ModelActivity | null {
  if (!raw || typeof raw !== 'object') return null;
  const a = raw as Record<string, unknown>;
  const model = text(a.model);
  const state: ActivityState = a.state === 'idle' || a.state === 'busy' || a.state === 'loading' ? a.state : 'unknown';
  if (!model) return null;
  const slots = Array.isArray(a.slots) ? a.slots.map(parseSlot).filter((s): s is SlotReading => s !== null) : null;
  return { model, machineId: text(a.machineId), state, tokensPerSecond: nonNegative(a.tokensPerSecond), ...(slots ? { slots, sharedContext: a.sharedContext === true } : {}) };
}

/** Null when the answer is not the devices shape at all (no `machines` list). Anything extra the server adds is ignored. */
export function parseDevices(raw: unknown): DevicesReading | null {
  if (!raw || typeof raw !== 'object') return null;
  const r = raw as Record<string, unknown>;
  if (!Array.isArray(r.machines)) return null;
  const activity = Array.isArray(r.activity) ? r.activity.map(parseActivity).filter((a): a is ModelActivity => a !== null) : null;
  return { measuredAt: text(r.measuredAt), machines: r.machines.map(parseMachine).filter((m): m is DeviceMachine => m !== null), activity };
}

/** What a machine's card says about its devices:
 *  - `devices`: there are readings to draw;
 *  - `noReadings`: the server has no reader for this machine yet (`source: "none"`, usually `reason: "noExporter"`): said as one plain sentence;
 *  - `empty`: a machine that is read but lists no devices. */
export type MachineState = 'devices' | 'noReadings' | 'empty';
export function machineState(m: DeviceMachine): MachineState {
  if (m.devices.length > 0) return 'devices';
  return m.source === 'none' || m.reason === 'noExporter' ? 'noReadings' : 'empty';
}

/** How full a memory is, in percent (0 to 100), or null when it cannot be told (a total or a use the server did not measure, or a total of 0). */
export function fillPercent(used: number | null, total: number | null): number | null {
  if (used == null || total == null || !(total > 0)) return null;
  return Math.max(0, Math.min(100, (used / total) * 100));
}

/** What a memory line says. `barPct` is for the drawing only (0 to 100: a bar is never wider than its track). `ratioPct` is the real used/total as measured
 *  and can pass 100. `disagree` is true when the use is larger than the total: the two figures cannot both be right, so the words say so instead of a capped
 *  number. Null when either figure was not measured or the total is 0. */
export interface MemoryFigure { barPct: number; ratioPct: number; disagree: boolean }
export function memoryFigure(used: number | null, total: number | null): MemoryFigure | null {
  if (used == null || total == null || !(total > 0)) return null;
  const ratioPct = (used / total) * 100;
  return { barPct: Math.max(0, Math.min(100, ratioPct)), ratioPct, disagree: used > total };
}

/** Whether a device has a memory line to draw: graphics and RAM always do (an unmeasured one says so); a processor or other device only when it sent numbers. */
export function hasMemoryLine(d: DeviceReading): boolean {
  return d.kind === 'igpu' || d.kind === 'gpu' || d.kind === 'ram' || d.memTotalBytes != null || d.memUsedBytes != null;
}

/** A reading older than this many seconds is stale: the server polls about every 10 s, so 30 s is about three missed polls. */
export const STALE_AFTER_SECONDS = 30;
export interface ReadingAge { seconds: number; stale: boolean }
/** How old the reading is at `nowMs`, from the server's `measuredAt` (ISO-8601). Null when there is no time or it cannot be read: the screen then says nothing
 *  about age and does not mark the reading stale (no guessing). A time ahead of this clock reads as just now. */
export function readingAge(measuredAt: string | null, nowMs: number): ReadingAge | null {
  if (measuredAt == null) return null;
  const at = Date.parse(measuredAt);
  if (!Number.isFinite(at) || !Number.isFinite(nowMs)) return null;
  const elapsed = Math.max(0, (nowMs - at) / 1000);
  return { seconds: Math.floor(elapsed), stale: elapsed > STALE_AFTER_SECONDS };
}
/** An age in the unit a person reads it in: seconds under a minute, minutes under an hour, then hours, rounded down. */
export function ageUnit(seconds: number): { unit: 's' | 'min' | 'h'; n: number } {
  const s = Math.max(0, Math.floor(seconds));
  return s < 60 ? { unit: 's', n: s } : s < 3600 ? { unit: 'min', n: Math.floor(s / 60) } : { unit: 'h', n: Math.floor(s / 3600) };
}

/** The readout order on the screen. */
export const READOUT_ORDER: readonly ReadoutId[] = ['util', 'temp', 'power', 'clock'];

/** Indexes a reading's machines by id (a later one with the same id does not replace the first). */
export function machinesById(reading: DevicesReading | null): Map<string, DeviceMachine> {
  const out = new Map<string, DeviceMachine>();
  for (const m of reading?.machines ?? []) if (!out.has(m.id)) out.set(m.id, m);
  return out;
}

/** The machine that is the computer this app runs on (the server marks it with kind "server"), when the answer has one. */
export function serverMachine(reading: DevicesReading | null): DeviceMachine | null {
  return reading?.machines.find((m) => m.kind === 'server') ?? null;
}

/** A model a device holds some of, and what it is doing. `bytes` is its part on this device (weights, context and working memory), null when none of
 *  the three was measured. `state` is null when the server did not say. */
export interface Held { model: string; bytes: number | null; state: ActivityState | null }
interface PlacedModel { model: string; machineId: string | null; parts: readonly { deviceId: string; weightsBytes: number | null; kvBytes: number | null; computeBytes: number | null }[] }
/** What each device of one machine holds, from the placement reading joined with the activity list. `machineIds` are the ids this machine goes by. A row the server
 *  sent without a machine id (null) belongs to the engine's machine alone, so only the engine's card lists null: device ids repeat between machines. */
export function heldByDevice(placed: readonly PlacedModel[], activity: readonly ModelActivity[] | null, machineIds: readonly (string | null)[]): Map<string, Held[]> {
  const here = (id: string | null) => machineIds.includes(id);
  const out = new Map<string, Held[]>();
  for (const m of placed) {
    if (!here(m.machineId)) continue;
    const state = activity?.find((a) => a.model === m.model && here(a.machineId))?.state ?? null;
    for (const part of m.parts) {
      const sizes = [part.weightsBytes, part.kvBytes, part.computeBytes].filter((n): n is number => n != null);
      const list = out.get(part.deviceId) ?? [];
      list.push({ model: m.model, bytes: sizes.length ? sizes.reduce((a, b) => a + b, 0) : null, state });
      out.set(part.deviceId, list);
    }
  }
  return out;
}
export const isWorking = (state: ActivityState | null): boolean => state === 'busy';
/** The ids the engine's machine goes by besides its card's own: this server's built-in entry, or `engine` when the host is configured. */
export const ENGINE_IDS = ['local', 'engine'] as const;
