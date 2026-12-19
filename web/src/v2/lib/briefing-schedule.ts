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

/** The calendar date (year, month, day) an instant shows in a zone: the viewer's own when none is given. */
function calendarDateIn(at: Date, timeZone?: string): { y: number; m: number; d: number } {
  if (!timeZone) return { y: at.getFullYear(), m: at.getMonth(), d: at.getDate() };
  const parts = new Intl.DateTimeFormat('en-US', { timeZone, year: 'numeric', month: '2-digit', day: '2-digit' }).formatToParts(at);
  const n = (type: string): number => Number(parts.find((p) => p.type === type)?.value ?? 0);
  return { y: n('year'), m: n('month') - 1, d: n('day') };
}

/** The moment today's brief fires: the stored hour and minute read on the clock of the STORED zone, not the browser's. "Today" is the viewer's date (their zone when one is named). */
export function nextBriefInstant(schedule: Pick<StoredSchedule, 'hour' | 'minute' | 'timezone'>, now: Date = new Date(), viewerZone?: string): Date | null {
  const { y, m, d } = calendarDateIn(now, viewerZone);
  return instantOfWall(Date.UTC(y, m, d, schedule.hour, schedule.minute), schedule.timezone || 'UTC');
}

/** The weekday (0 = Sunday ... 6) an instant falls on in a time zone: the viewer's own when none is given. Read from Intl, never from an offset sum. */
function weekdayIn(at: Date, timeZone?: string): number {
  const name = new Intl.DateTimeFormat('en-US', { weekday: 'short', ...(timeZone ? { timeZone } : {}) }).format(at);
  return ['Sun', 'Mon', 'Tue', 'Wed', 'Thu', 'Fri', 'Sat'].indexOf(name);
}

/**
 * The stored weekdays as the viewer lives them (a 02:00 UTC brief on Monday is Sunday evening in New York).
 * ONE shift is read from the instant whose time the line shows (today's brief) and applied to every day, so the days and the time always agree
 * and a clock change inside the week cannot move some days by one offset and others by another.
 * `at` is a noon on that weekday, for naming it in the viewer's language.
 */
export function viewerBriefDays(schedule: Pick<StoredSchedule, 'hour' | 'minute' | 'timezone' | 'days'>, now: Date = new Date(), viewerZone?: string): { day: number; at: Date }[] {
  const shown = nextBriefInstant(schedule, now, viewerZone);
  if (!shown) return [];
  const { y, m, d } = calendarDateIn(now, viewerZone);
  const storedWeekday = new Date(Date.UTC(y, m, d)).getUTCDay();
  const shift = (weekdayIn(shown, viewerZone) - storedWeekday + 7) % 7;
  const out: { day: number; at: Date }[] = [];
  for (const stored of new Set(schedule.days.filter((x) => Number.isInteger(x) && x >= 0 && x <= 6))) {
    const day = (stored + shift) % 7;
    out.push({ day, at: new Date(2024, 0, 7 + day, 12) }); // 7 Jan 2024 was a Sunday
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
