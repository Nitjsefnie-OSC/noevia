// Plan usage per provider, from `GET /api/admin/quota-hub` (administrators only, 404 while the server has no usage hub). Pure, no React.
// A number the hub does not know stays unknown: it is never drawn as 0.
import type { CliName } from '../../shared/cli-providers-api';

export interface UsageWindow {
  minutes: number;
  /** A limit on only some of the plan's models; the hub does not say which. */
  some: boolean;
  /** Percent of the window used, 0 to 100, or null when it is not known. */
  used: number | null;
  resetsAt: number | null;
}
export interface PlanUsage { windows: UsageWindow[]; /** When the oldest number shown was measured. */ readAt: number | null }
export type PlanUsageRead = { ok: true; /** From this percent on, a plan is nearly used up. */ soft: number; plans: Partial<Record<CliName, PlanUsage>> } | { ok: false };

/** The hub's names for the plans behind the three sign-ins. */
const HUB_NAME: Readonly<Record<string, CliName>> = { claude: 'claude', antigravity: 'agy', codex: 'codex' };
export const USAGE_CLIS: readonly CliName[] = ['claude', 'agy', 'codex'];

type Obj = Record<string, unknown>;
const obj = (v: unknown): Obj => (typeof v === 'object' && v !== null && !Array.isArray(v) ? (v as Obj) : {});
const list = (v: unknown): Obj[] => (Array.isArray(v) ? v.map(obj) : []);
const num = (v: unknown): number | null => (typeof v === 'number' && Number.isFinite(v) ? v : null);

function planOf(meters: Obj[], checkedAt: number | null, now: number): PlanUsage | null {
  const rows: (UsageWindow & { at: number | null })[] = [];
  for (const m of meters) {
    const minutes = num(m.window_minutes);
    if (minutes === null || minutes <= 0) continue;
    const some = m.scope != null;
    const resets = typeof m.resets_at === 'string' ? Date.parse(m.resets_at) : NaN;
    const over = !Number.isNaN(resets) && resets <= now; // the window it was measured in has ended
    const raw = num(m.used_pct);
    const used = raw === null || over || m.state === 'UNKNOWN' ? null : Math.min(100, Math.max(0, raw));
    // A limit on some models matters once something is used; at 0 or unknown it says nothing.
    if (some && !used) continue;
    const age = num(m.age_s);
    const row = { minutes, some, used, resetsAt: Number.isNaN(resets) || over ? null : resets, at: used !== null && age !== null && checkedAt !== null ? checkedAt - age * 1000 : null };
    const same = rows.findIndex((r) => r.minutes === minutes && r.some === some);
    if (same < 0) rows.push(row);
    else if ((used ?? -1) > (rows[same].used ?? -1)) rows[same] = row; // the tightest limit is the one that counts
  }
  if (rows.length === 0) return null;
  rows.sort((a, b) => a.minutes - b.minutes || Number(a.some) - Number(b.some));
  const at = rows.flatMap((r) => (r.at === null ? [] : [r.at]));
  return { windows: rows.map(({ minutes, some, used, resetsAt }) => ({ minutes, some, used, resetsAt })), readAt: at.length ? Math.min(...at) : null };
}

/** The route's answer as the page uses it. */
export function parsePlanUsage(body: unknown, now: number): PlanUsageRead {
  const o = obj(body);
  if (o.available !== true) return { ok: false };
  const checkedAt = num(o.checked_at);
  const soft = num(obj(o.thresholds).soft);
  const plans: Partial<Record<CliName, PlanUsage>> = {};
  for (const p of list(o.providers)) {
    const cli = typeof p.provider === 'string' && Object.hasOwn(HUB_NAME, p.provider) ? HUB_NAME[p.provider] : undefined;
    const plan = cli && planOf(list(p.meters), checkedAt, now);
    if (cli && plan) plans[cli] = plan;
  }
  return { ok: true, soft: soft !== null && soft > 0 && soft <= 1 ? soft * 100 : 80, plans };
}

/** "5 hours", "7 days": the window's length in the interface language. */
export function windowLength(minutes: number, locale: string): string {
  const [value, unit] = minutes % 1440 === 0 ? [minutes / 1440, 'day'] as const : minutes % 60 === 0 ? [minutes / 60, 'hour'] as const : [minutes, 'minute'] as const;
  return new Intl.NumberFormat(locale, { style: 'unit', unit, unitDisplay: 'long' }).format(value);
}
