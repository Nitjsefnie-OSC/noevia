// Pure rules for the Diary's "On this day" cards: what the server's answer must look like to be shown, and how far back a card is.
// No React, no network. The excerpts are the person's own words and are never logged.
import { isDayId } from './diary-model';

/** One card: an entry written on this month and day in an earlier year. `excerpt` is already short plain text. */
export interface OnThisDayEntry { year: number; day: string; excerpt: string }

/** The cards a server answer holds, newest year first. Anything that is not a whole card is dropped; an answer that is not an
 *  object with an `entries` list is unreadable (null), which the screen shows as an error and not as "nothing yet". */
export function readOnThisDay(value: unknown, thisYear: number): OnThisDayEntry[] | null {
  const list = (value as { entries?: unknown } | null)?.entries;
  if (!Array.isArray(list)) return null;
  const cards: OnThisDayEntry[] = [];
  for (const e of list as Partial<OnThisDayEntry>[]) {
    if (!e || typeof e.day !== 'string' || !isDayId(e.day) || typeof e.excerpt !== 'string' || !e.excerpt.trim()) continue;
    const year = Number(e.day.slice(0, 4));
    if (!Number.isInteger(year) || year >= thisYear) continue;
    cards.push({ year, day: e.day, excerpt: e.excerpt.trim() });
  }
  return cards.sort((a, b) => b.day.localeCompare(a.day));
}

/** How many whole years before this one a card is (always at least 1). */
export const yearsAgo = (entry: OnThisDayEntry, thisYear: number): number => Math.max(1, thisYear - entry.year);

/** The browser's own time zone as an IANA id, or undefined when it cannot say (the server then uses UTC). */
export function browserZone(): string | undefined {
  try { return Intl.DateTimeFormat().resolvedOptions().timeZone || undefined; } catch { return undefined; }
}
