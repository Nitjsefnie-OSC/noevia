/** Daily-briefing times in an IANA zone (the schedule stores the zone; the scheduler fires at wall-clock time there). */

export function isValidZone(zone: string): boolean {
  if (!zone || !zone.trim()) return false;
  try { new Intl.DateTimeFormat('en-US', { timeZone: zone }); return true; } catch { return false; }
}

function wallMinutes(fmt: Intl.DateTimeFormat, t: number): number {
  const parts = fmt.formatToParts(t);
  const get = (k: string) => Number(parts.find((p) => p.type === k)?.value ?? 0);
  const h = get('hour') === 24 ? 0 : get('hour');
  return Date.UTC(get('year'), get('month') - 1, get('day'), h, get('minute')) / 60000;
}

/**
 * The instant at which the wall clock in `zone` first reads y-m-d h:min. At a fall-back repeat that is the first of the two;
 * when the minute does not exist (spring-forward gap) it is the first minute after the gap. Same rule as the scheduler.
 */
export function slotInstant(zone: string, y: number, m: number, d: number, h: number, min: number): number {
  const fmt = new Intl.DateTimeFormat('en-US', { timeZone: zone, hourCycle: 'h23', year: 'numeric', month: 'numeric', day: 'numeric', hour: 'numeric', minute: 'numeric' });
  const naive = Date.UTC(y, m - 1, d, h, min);
  const target = naive / 60000;
  const start = Math.floor(naive / 60000) - 14 * 60;
  for (let t = start; t <= start + 28 * 60; t++) {
    if (wallMinutes(fmt, t * 60000) >= target) return t * 60000;
  }
  return naive;
}

export interface NextBriefing {
  /** Epoch ms of the next firing. */
  instant: number;
  /** "Mon, Mar 15, 8:00 AM EDT" in `locale`, in the schedule's zone. */
  label: string;
  /** True when the requested time does not exist that day (spring-forward gap) and the firing moves to the first minute after it. */
  shifted: boolean;
}

/** The next time a schedule at hour:minute in `zone` fires after `now` (days = 0..6, Sunday 0; empty or missing = every day). */
export function nextBriefing(now: number, zone: string, hour: number, minute: number, days?: number[], locale = 'en-US'): NextBriefing | null {
  if (!isValidZone(zone)) return null;
  const dayFmt = new Intl.DateTimeFormat('en-US', { timeZone: zone, year: 'numeric', month: 'numeric', day: 'numeric' });
  const p = dayFmt.formatToParts(now);
  const get = (k: string) => Number(p.find((x) => x.type === k)?.value ?? 0);
  const [y, m, d] = [get('year'), get('month'), get('day')];
  const label = new Intl.DateTimeFormat(locale, { timeZone: zone, weekday: 'short', month: 'short', day: 'numeric', hour: 'numeric', minute: '2-digit', timeZoneName: 'short' });
  const hm = new Intl.DateTimeFormat('en-US', { timeZone: zone, hourCycle: 'h23', hour: 'numeric', minute: 'numeric' });
  for (let i = 0; i < 9; i++) {
    const day = new Date(Date.UTC(y, m - 1, d + i));
    if (days && days.length && !days.includes(day.getUTCDay())) continue;
    const instant = slotInstant(zone, day.getUTCFullYear(), day.getUTCMonth() + 1, day.getUTCDate(), hour, minute);
    if (instant > now) {
      const back = hm.formatToParts(instant);
      const bh = Number(back.find((x) => x.type === 'hour')?.value ?? 0) % 24;
      const bm = Number(back.find((x) => x.type === 'minute')?.value ?? 0);
      return { instant, label: label.format(instant), shifted: bh !== hour || bm !== minute };
    }
  }
  return null;
}

/** The zones this browser knows, for the picker; a short list of common ones when the browser cannot enumerate. */
export function knownZones(): string[] {
  try {
    const fn = (Intl as unknown as { supportedValuesOf?: (k: string) => string[] }).supportedValuesOf;
    if (fn) return ['UTC', ...fn('timeZone').filter((z) => z !== 'UTC')];
  } catch { /* fall through */ }
  return ['UTC', 'America/New_York', 'America/Chicago', 'America/Denver', 'America/Los_Angeles', 'Europe/London', 'Europe/Paris', 'Europe/Berlin', 'Asia/Tokyo', 'Australia/Sydney'];
}
