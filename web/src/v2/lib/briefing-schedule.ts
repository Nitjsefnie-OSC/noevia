// The daily brief's time of day is stored with its own time zone (UTC on the live account). This reads it onto the viewer's clock without ever replacing the stored zone.

export interface StoredSchedule { enabled: boolean; hour: number; minute: number; timezone: string; /** Stored weekdays, 0 = Sunday. Every day when the server sends none. */ days: number[] }

/** Minutes the zone is ahead of UTC at one instant (null when the zone name is not one the browser knows). */
function zoneOffsetMinutes(at: number, timeZone: string): number | null {
  try {
    const parts = new Intl.DateTimeFormat('en-US', {
      timeZone, hourCycle: 'h23', year: 'numeric', month: '2-digit', day: '2-digit', hour: '2-digit', minute: '2-digit', second: '2-digit',
    }).formatToParts(new Date(at));
    const n = (type: string): number => Number(parts.find((p) => p.type === type)?.value ?? 0);
    const wall = Date.UTC(n('year'), n('month') - 1, n('day'), n('hour'), n('minute'), n('second'));
    return Math.round((wall - at) / 60000);
  } catch {
    return null;
  }
}

/** One wall-clock time (as if it were UTC) turned into the real instant it happens in the zone. Two passes settle the offset next to a clock change. */
function instantOfWall(wallAsUtc: number, zone: string): Date | null {
  let at = wallAsUtc;
  for (let i = 0; i < 2; i += 1) {
    const off = zoneOffsetMinutes(at, zone);
    if (off === null) return null;
    at = wallAsUtc - off * 60000;
  }
  return new Date(at);
}

/** The moment today's brief fires: the stored hour and minute read on the clock of the STORED zone, not the browser's. */
export function nextBriefInstant(schedule: Pick<StoredSchedule, 'hour' | 'minute' | 'timezone'>, now: Date = new Date()): Date | null {
  return instantOfWall(Date.UTC(now.getFullYear(), now.getMonth(), now.getDate(), schedule.hour, schedule.minute), schedule.timezone || 'UTC');
}

/** The brief's moment on one stored weekday (0 = Sunday ... 6 = Saturday, counted on the stored zone's calendar) within the coming week, on the viewer's clock. */
export function briefInstantOnDay(schedule: Pick<StoredSchedule, 'hour' | 'minute' | 'timezone'>, day: number, now: Date = new Date()): Date | null {
  for (let k = 0; k < 7; k += 1) {
    const wall = Date.UTC(now.getFullYear(), now.getMonth(), now.getDate() + k, schedule.hour, schedule.minute);
    if (new Date(wall).getUTCDay() === day) return instantOfWall(wall, schedule.timezone || 'UTC');
  }
  return null;
}

export type DaysKind = { kind: 'daily' } | { kind: 'weekdays' } | { kind: 'weekends' } | { kind: 'some'; days: number[] } | { kind: 'none' };

/** How the stored weekday list reads: every day, Monday to Friday, the weekend, or a list. */
export function describeDays(days: readonly number[]): DaysKind {
  const set = [...new Set(days.filter((d) => Number.isInteger(d) && d >= 0 && d <= 6))].sort((a, b) => a - b);
  if (set.length === 0) return { kind: 'none' };
  if (set.length === 7) return { kind: 'daily' };
  if (set.join() === '1,2,3,4,5') return { kind: 'weekdays' };
  if (set.join() === '0,6') return { kind: 'weekends' };
  // Monday first, Sunday last.
  return { kind: 'some', days: [...set].sort((a, b) => ((a + 6) % 7) - ((b + 6) % 7)) };
}
