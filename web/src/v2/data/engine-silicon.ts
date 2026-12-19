// What the live engine animation draws, as plain functions: one frame worked out from what GET /api/engine/devices says (the stream Engine Live already reads).
// Honesty: a figure the server did not send is null and is drawn as "not measured" (outline only, no fill), never as zero; nothing moves unless the server said a
// model is busy AND the reading is current. States follow the #3618 contract: idle / busy / unknown, and `none` when there is nothing to draw yet.
import type { DeviceReading, DevicesReading } from './engine-devices-parse';
import { engineGpus, engineMachine, engineRam } from './engine-health';

export type SiliconState = 'busy' | 'loading' | 'idle' | 'unknown' | 'none';

export interface SiliconGpu {
  id: string;
  name: string | null;
  /** 0..100, or null when the server did not measure it. */
  utilPct: number | null;
  /** Memory in use as a share of its size (0..1), or null when either figure is missing. */
  memFrac: number | null;
}
export interface SiliconFrame {
  state: SiliconState;
  /** Tokens per second of a reply that just finished (or is running), when the server said it. */
  tokensPerSecond: number | null;
  cpuPct: number | null;
  ramFrac: number | null;
  gpus: SiliconGpu[];
  /** The reading is current: only then may anything move. */
  live: boolean;
}

export const NO_FRAME: SiliconFrame = { state: 'none', tokensPerSecond: null, cpuPct: null, ramFrac: null, gpus: [], live: false };

const frac = (d: DeviceReading | null): number | null => (d && d.memTotalBytes != null && d.memTotalBytes > 0 && d.memUsedBytes != null ? Math.max(0, Math.min(1, d.memUsedBytes / d.memTotalBytes)) : null);

/** Four graphics cards at most: a bigger machine is drawn from its first four (the words under the picture are not limited). */
export const MAX_GPUS = 4;

export function siliconFrame(reading: DevicesReading | null, live: boolean, machineId: string | null = null): SiliconFrame {
  const m = engineMachine(reading, machineId);
  if (!reading || !m) return NO_FRAME;
  const mine = (reading.activity ?? []).filter((a) => a.machineId == null || a.machineId === m.id || a.machineId === 'local' || a.machineId === 'engine');
  // No activity list at all: the server does not say, which is "unknown", not "idle".
  const state: SiliconState = reading.activity == null || mine.length === 0 && reading.activity.length > 0 ? 'unknown'
    : mine.some((a) => a.state === 'busy') ? 'busy'
    : mine.some((a) => a.state === 'loading') ? 'loading'
    : mine.some((a) => a.state === 'unknown') ? 'unknown'
    : 'idle';
  const speeds = mine.map((a) => a.tokensPerSecond).filter((n): n is number => n != null);
  const cpu = m.devices.find((d) => d.kind === 'cpu');
  const ram = engineRam(m);
  return {
    state,
    tokensPerSecond: speeds.length ? Math.max(...speeds) : null,
    cpuPct: cpu?.readouts.util ?? null,
    ramFrac: frac(ram),
    gpus: engineGpus(m).inference.slice(0, MAX_GPUS).map((d) => ({ id: d.id, name: d.name, utilPct: d.readouts.util ?? null, memFrac: frac(d) })),
    live,
  };
}

/** Whether anything may move: the server said busy, the reading is current. */
export const isMoving = (f: SiliconFrame): boolean => f.live && f.state === 'busy';

/** Cells lit out of `total` for a percentage (null lights none). Any measured activity lights at least one. */
export function litCells(pct: number | null, total: number): number {
  if (pct == null || !(pct > 0)) return 0;
  return Math.max(1, Math.min(total, Math.round((pct / 100) * total)));
}

/** How fast the flow runs, in laps per second: faster for a faster model, within bounds; a speed the server did not give runs at the middle pace. */
export function flowSpeed(tokensPerSecond: number | null): number {
  if (tokensPerSecond == null || !(tokensPerSecond > 0)) return 0.6;
  return Math.max(0.3, Math.min(1.6, 0.3 + tokensPerSecond / 60));
}
