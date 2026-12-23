// Plan usage per provider, from `GET /api/admin/quota-hub` (administrators only, 404 while the server has no usage hub). Pure, no React.
// A number the hub does not know stays unknown: it is never drawn as 0.
import type { CliName } from '../../shared/cli-providers-api';

export interface UsageWindow {
  minutes: number;
  /** A limit on only some of the plan's models; the hub does not say which. */
  some: boolean;
  /** Percent of the window used, 0 to 100, or null when it is not known. */
  used: number | null;
  /** Another limit of the same kind is not known, so the plan may be used further than `used` says. */
  atLeast: boolean;
  resetsAt: number | null;
}
export interface PlanUsage { windows: UsageWindow[]; /** When the oldest number shown was measured; null when that is not known for all of them. */ readAt: number | null }
/** One limit as read. `used` is null unless the hub says the number is good. */
interface Meter { minutes: number; some: boolean; used: number | null; resetsAt: number | null; at: number | null }
export type PlanUsageRead = { ok: true; /** From this percent on, a plan is nearly used up. */ soft: number; meters: Partial<Record<CliName, Meter[]>> } | { ok: false };

/** The hub's names for the plans behind the three sign-ins. */
const HUB_NAME: Readonly<Record<string, CliName>> = { claude: 'claude', antigravity: 'agy', codex: 'codex' };
export const USAGE_CLIS: readonly CliName[] = ['claude', 'agy', 'codex'];
const YEAR_MINUTES = 366 * 1440;

type Obj = Record<string, unknown>;
const obj = (v: unknown): Obj => (typeof v === 'object' && v !== null && !Array.isArray(v) ? (v as Obj) : {});
const list = (v: unknown): Obj[] => (Array.isArray(v) ? v.map(obj) : []);
const num = (v: unknown): number | null => (typeof v === 'number' && Number.isFinite(v) ? v : null);

function meterOf(m: Obj, checkedAt: number | null): Meter | null {
  const minutes = num(m.window_minutes);
  if (minutes === null || !Number.isInteger(minutes) || minutes <= 0 || minutes > YEAR_MINUTES) return null;
  const raw = num(m.used_pct);
  const age = num(m.age_s);
  const resets = typeof m.resets_at === 'string' ? Date.parse(m.resets_at) : NaN;
  return {
    minutes, some: m.scope != null,
    used: m.state === 'OK' && raw !== null && raw >= 0 && raw <= 100 ? raw : null,
    resetsAt: Number.isNaN(resets) ? null : resets,
    at: checkedAt !== null && age !== null && age >= 0 && age * 1000 < checkedAt ? checkedAt - age * 1000 : null,
  };
}

/** The route's answer as the page keeps it. What it means at a given moment is `planAt`'s to say. */
export function parsePlanUsage(body: unknown): PlanUsageRead {
  const o = obj(body);
  if (o.available !== true) return { ok: false };
  const checkedAt = num(o.checked_at);
  const soft = num(obj(o.thresholds).soft);
  const meters: Partial<Record<CliName, Meter[]>> = {};
  for (const p of list(o.providers)) {
    const cli = typeof p.provider === 'string' && Object.hasOwn(HUB_NAME, p.provider) ? HUB_NAME[p.provider] : undefined;
    if (cli) meters[cli] = [...(meters[cli] ?? []), ...list(p.meters).flatMap((m) => meterOf(m, checkedAt) ?? [])];
  }
  return { ok: true, soft: soft !== null && soft > 0 && soft <= 1 ? soft * 100 : 80, meters };
}

const ended = (m: Meter, now: number) => m.resetsAt !== null && m.resetsAt <= now;

/** A plan as it stands at `now`: a window that has ended since it was read is not known any more. Null when the hub has no limits for it. */
export function planAt(read: PlanUsageRead, cli: CliName, now: number): PlanUsage | null {
  const meters = (read.ok && read.meters[cli]) || [];
  const windows: UsageWindow[] = [];
  const times: (number | null)[] = [];
  for (const some of [false, true]) for (const minutes of new Set(meters.filter((m) => m.some === some).map((m) => m.minutes))) {
    const same = meters.filter((m) => m.some === some && m.minutes === minutes);
    const known = same.filter((m) => m.used !== null && !ended(m, now)).sort((a, b) => b.used! - a.used!);
    const missing = known.length < same.length;
    const top = known[0]; // the tightest limit is the one that counts
    // Limits on some models are news only once one is used, or when one cannot be read.
    if (some && !missing && !top?.used) continue;
    // "At least 0%" says nothing: with one of them missing, a zero is not an answer.
    const used = top && !(missing && top.used === 0) ? top.used : null;
    const next = used === null ? same.find((m) => !ended(m, now)) : top;
    // A window nobody has used has not started, so it has no end yet (the hub then gives a time that moves on with every reading).
    windows.push({ minutes, some, used, atLeast: used !== null && missing, resetsAt: used === 0 ? null : next?.resetsAt ?? null });
    if (used !== null) times.push(top!.at);
  }
  if (windows.length === 0) return null;
  windows.sort((a, b) => a.minutes - b.minutes || Number(a.some) - Number(b.some));
  return { windows, readAt: times.length > 0 && !times.includes(null) ? Math.min(...(times as number[])) : null };
}

/** When the next window that is still running ends, or null. */
export function nextReset(read: PlanUsageRead | null, now: number): number | null {
  const times = read?.ok ? Object.values(read.meters).flat().flatMap((m) => (m && m.resetsAt !== null && m.resetsAt > now ? [m.resetsAt] : [])) : [];
  return times.length ? Math.min(...times) : null;
}

/** "5 hours", "7 days": the window's length in the interface language. */
export function windowLength(minutes: number, locale: string): string {
  const [value, unit] = minutes % 1440 === 0 ? [minutes / 1440, 'day'] as const : minutes % 60 === 0 ? [minutes / 60, 'hour'] as const : [minutes, 'minute'] as const;
  return new Intl.NumberFormat(locale, { style: 'unit', unit, unitDisplay: 'long' }).format(value);
}
