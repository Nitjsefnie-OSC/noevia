// Dates and numbers in the interface language. Every helper reads the active locale when it is called (pass `locale` to override it, e.g. from
// `useT().locale`), so a screen that re-renders on a language change formats in the new language. Pure Intl: nothing here is a translated string.
import { activeLocale } from './index';
import { formatBytes, formatCompact, formatNumber, formatPercent, formatSizeUnit } from '../../shared/number-format';

type When = number | Date | null | undefined;
const asDate = (v: When): Date | null => {
  if (v == null || v === 0) return null;
  const d = v instanceof Date ? v : new Date(v);
  return Number.isNaN(d.getTime()) ? null : d;
};

const cache = new Map<string, Intl.DateTimeFormat>();
function dateFormat(locale: string, options: Intl.DateTimeFormatOptions): Intl.DateTimeFormat {
  const key = `${locale}|${JSON.stringify(options)}`;
  let f = cache.get(key);
  if (!f) {
    try { f = new Intl.DateTimeFormat(locale, options); } catch { f = new Intl.DateTimeFormat(undefined, options); }
    cache.set(key, f);
  }
  return f;
}

/** "29 Nov 2026" / "Nov 29, 2026" / "29. Nov. 2026": a calendar day. Empty text for a missing or invalid time. */
export function formatDay(v: When, locale: string = activeLocale()): string {
  const d = asDate(v); return d ? dateFormat(locale, { dateStyle: 'medium' }).format(d) : '';
}
/** A day with its time. */
export function formatDateTime(v: When, locale: string = activeLocale()): string {
  const d = asDate(v); return d ? dateFormat(locale, { dateStyle: 'medium', timeStyle: 'short' }).format(d) : '';
}
/** A long day: "Sunday 29 November" (or with the year: "Sunday 29 November 2026"). */
export function formatLongDay(v: When, withYear = false, locale: string = activeLocale()): string {
  const d = asDate(v); return d ? dateFormat(locale, withYear ? { weekday: 'long', day: 'numeric', month: 'long', year: 'numeric' } : { weekday: 'long', day: 'numeric', month: 'long' }).format(d) : '';
}
/** A time of day, 24-hour: "09:30". */
export function formatClock(v: When, locale: string = activeLocale()): string {
  const d = asDate(v); return d ? dateFormat(locale, { hour: '2-digit', minute: '2-digit', hour12: false }).format(d) : '';
}
/** A time of day the way the language writes it: "23:42", "11:42 PM". */
export function formatTime(v: When, locale: string = activeLocale()): string {
  const d = asDate(v); return d ? dateFormat(locale, { timeStyle: 'short' }).format(d) : '';
}
/** A time of day with seconds, 24-hour: "09:30:05" (steps of one run, which are often seconds apart). */
export function formatClockSeconds(v: When, locale: string = activeLocale()): string {
  const d = asDate(v); return d ? dateFormat(locale, { hour: '2-digit', minute: '2-digit', second: '2-digit', hour12: false }).format(d) : '';
}
/** Short weekday ("Tue"). */
export function formatWeekday(v: When, locale: string = activeLocale()): string {
  const d = asDate(v); return d ? dateFormat(locale, { weekday: 'short' }).format(d) : '';
}
/** The whole weekday ("Tuesday"). */
export function formatWeekdayLong(v: When, locale: string = activeLocale()): string {
  const d = asDate(v); return d ? dateFormat(locale, { weekday: 'long' }).format(d) : '';
}
export function formatShortMonth(v: When, locale: string = activeLocale()): string {
  const d = asDate(v); return d ? dateFormat(locale, { month: 'short' }).format(d) : '';
}
/** Short month and day ("Nov 20", "20. Nov."). */
export function formatMonthDay(v: When, locale: string = activeLocale()): string {
  const d = asDate(v); return d ? dateFormat(locale, { month: 'short', day: 'numeric' }).format(d) : '';
}

/** A plain number with the locale's separators ("1,234.5" / "1.234,5"). */
export function formatCount(n: number, locale: string = activeLocale(), maxDigits = 1): string {
  return formatNumber(n, locale, { max: maxDigits });
}
/** `pct` is in percent points (27 means 27 %). */
export function formatPct(pct: number, locale: string = activeLocale(), digits = 0): string { return formatPercent(pct, locale, digits); }
/** "1.2K", "1,2 Mio.". */
export function formatShort(n: number, locale: string = activeLocale()): string { return formatCompact(Math.round(n), locale); }
export function formatSize(bytes: number, locale: string = activeLocale()): string { return formatBytes(bytes, locale); }
/** A model's size in GB in the locale's own number format and unit name ("3,3 GB", "3,3 Go"). */
export function formatSizeGB(gb: number, locale: string = activeLocale()): string { return formatSizeUnit(gb, 'GB', locale, { max: 1, min: 1 }); }
/** A number with exactly `digits` decimals in the locale's format (the reply speed line: "41.2", "41,2"). */
export function formatFixed(n: number, digits: number, locale: string = activeLocale()): string { return formatNumber(n, locale, { min: digits, max: digits }); }

/** "A, B and C" in the language: a list of names joined the way that language writes it. */
export function formatList(items: readonly string[], locale: string = activeLocale()): string {
  try { return new Intl.ListFormat(locale, { style: 'long', type: 'conjunction' }).format(items); } catch { return items.join(', '); }
}
/** How long ago, as a whole phrase in the reader's language ("59 min ago", "vor 3 Std."); after a week the day itself. For less than a minute the caller has its own words. */
export function formatAgo(ms: number, now = Date.now(), locale: string = activeLocale()): string {
  const min = Math.max(1, Math.round((now - ms) / 60000));
  if (min >= 7 * 24 * 60) return formatMonthDay(ms, locale);
  const [n, unit] = min < 60 ? [min, 'minute' as const] : min < 24 * 60 ? [Math.round(min / 60), 'hour' as const] : [Math.round(min / 1440), 'day' as const];
  return new Intl.RelativeTimeFormat(locale, { style: 'short', numeric: 'always' }).format(-n, unit);
}
