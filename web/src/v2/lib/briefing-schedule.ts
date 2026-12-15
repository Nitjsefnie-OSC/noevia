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

/** The weekday (0 = Sunday ... 6) an instant falls on in a time zone: the viewer's own when none is given. Read from Intl, never from an offset sum. */
function weekdayIn(at: Date, timeZone?: string): number {
  const name = new Intl.DateTimeFormat('en-US', { weekday: 'short', ...(timeZone ? { timeZone } : {}) }).format(at);
  return ['Sun', 'Mon', 'Tue', 'Wed', 'Thu', 'Fri', 'Sat'].indexOf(name);
}

/** Each stored weekday turned into the day it really falls on for the viewer (a 02:00 UTC brief on Monday is Sunday evening in New York), with the moment it fires. */
export function viewerBriefDays(schedule: Pick<StoredSchedule, 'hour' | 'minute' | 'timezone' | 'days'>, now: Date = new Date(), viewerZone?: string): { day: number; at: Date }[] {
  const out: { day: number; at: Date }[] = [];
  for (const stored of new Set(schedule.days.filter((d) => Number.isInteger(d) && d >= 0 && d <= 6))) {
    const at = briefInstantOnDay(schedule, stored, now);
    if (at) out.push({ day: weekdayIn(at, viewerZone), at });
  }
  return out;
}

export type DaysKind =
  | { kind: 'daily' } | { kind: 'weekdays' } | { kind: 'weekends' } | { kind: 'none' }
  /** A run of three or more days in a row (Sunday to Thursday): said as "first-last". */
  | { kind: 'range'; first: number; last: number }
  | { kind: 'some'; days: number[] };

/** How a list of weekdays (as the viewer lives them) reads: every day, Monday to Friday, the weekend, one run of days, or a list. Monday first, Sunday last. */
export function describeDays(days: readonly number[]): DaysKind {
  const set = [...new Set(days.filter((d) => Number.isInteger(d) && d >= 0 && d <= 6))].sort((a, b) => a - b);
  if (set.length === 0) return { kind: 'none' };
  if (set.length === 7) return { kind: 'daily' };
  if (set.join() === '1,2,3,4,5') return { kind: 'weekdays' };
  if (set.join() === '0,6') return { kind: 'weekends' };
  const has = new Set(set);
  // One run around the week ends at the day whose next day is missing and starts at the day whose previous day is missing.
  const starts = set.filter((d) => !has.has((d + 6) % 7));
  if (set.length >= 3 && starts.length === 1) {
    const first = starts[0]!;
    return { kind: 'range', first, last: (first + set.length - 1) % 7 };
  }
  return { kind: 'some', days: [...set].sort((a, b) => ((a + 6) % 7) - ((b + 6) % 7)) };
}
