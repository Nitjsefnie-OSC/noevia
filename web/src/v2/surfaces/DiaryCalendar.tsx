import { useLayoutEffect, useMemo, useRef, useState, type ReactNode } from 'react';
import { CalendarDays, ChevronDown, ChevronLeft, ChevronRight } from 'lucide-react';
import { calendarArrowStep, calendarDays, dayLabel, firstWeekday, monthLabel, shiftDay } from '../../shared/diary-data';
import { Popover, PopoverContent, PopoverTrigger } from '../components/ui/popover';
import { Drawer, DrawerContent, DrawerDescription, DrawerTitle } from '../components/ui/drawer';
import { formatMonthDay, formatShortMonth, formatWeekday } from '../i18n/format';
import { useT } from '../i18n';
import { dayBody } from '../lib/diary-model';
import '../i18n/diary';
import '../i18n/common';
import './diary-calendar.css';

export const intensity = (words: number) => words > 70 ? 3 : words > 35 ? 2 : words > 0 ? 1 : 0;

function shiftMonth(day: string, step: number) {
  const date = new Date(day + 'T00:00:00Z');
  const wanted = date.getUTCDate();
  date.setUTCMonth(date.getUTCMonth() + step + 1, 0);
  date.setUTCDate(Math.min(wanted, date.getUTCDate()));
  return date.toISOString().slice(0, 10);
}

export function moveDay(day: string, key: string, first: number, today: string) {
  const offset = (new Date(day + 'T00:00:00Z').getUTCDay() - first + 7) % 7;
  const delta = key === 'Home' ? -offset : key === 'End' ? 6 - offset : calendarArrowStep(key);
  const next = delta !== null ? shiftDay(day, delta)
    : key === 'PageUp' ? shiftMonth(day, -1) : key === 'PageDown' ? shiftMonth(day, 1) : null;
  if (!next) return null;
  return next > today ? today : next < '0001-01-01' ? day : next;
}

/**
 * This month (redesign 1G slice D3): how many days have writing and how many words, and the written days newest first, each opening
 * its own day file. Everything comes from the month the calendar already read: no extra request, and nothing is shown that the
 * month does not hold (no streaks or other years).
 */
function MonthSummary({ month, counts, onPick, headingId }: { month: string; counts: Map<string, number>; onPick: (day: string) => void; headingId?: string }) {
  const t = useT();
  const written = [...counts.entries()].sort((a, b) => b[0].localeCompare(a[0]));
  const words = written.reduce((sum, [, n]) => sum + n, 0);
  return (
    <div className="journal-summary" data-month-summary={month}>
      {written.length ? (
        <>
          <p className="journal-summary-total">{t.plural('diary.month.daysWritten', written.length)} · {t.plural('diary.month.words', words)}</p>
          <ul aria-labelledby={headingId} className="journal-summary-days">
            {written.map(([day, n]) => (
              <li key={day}>
                <button type="button" data-summary-day={day} aria-label={t('diary.month.openDay', { day: dayLabel(day, t.locale) })} onClick={() => onPick(day)}>
                  <span>{formatMonthDay(new Date(day + 'T12:00:00'), t.locale)}</span>
                  <span className="journal-summary-words">{t.plural('diary.month.words', n)}</span>
                </button>
              </li>
            ))}
          </ul>
        </>
      ) : <p className="journal-summary-total">{t('diary.month.empty')}</p>}
    </div>
  );
}

interface Props {
  month: string;
  months: { id: string }[] | null;
  today: string;
  days: [string, string][] | null;
  error: string;
  retry: () => void;
  change: (month: string) => void;
  select: (day: string) => void;
  restore: string | null;
  /** The composer and its neighbours: they sit in the main column under the legend, so the side summary never sets their height. */
  children?: ReactNode;
}

export function DiaryCalendar({ month, months, today, days, error, retry, change, select, restore, children }: Props) {
  const t = useT();
  const first = firstWeekday(t.locale);
  const [focus, setFocus] = useState(restore ?? today);
  const [picker, setPicker] = useState(false);
  const [sheet, setSheet] = useState(false);
  const [year, setYear] = useState(Number(month.slice(0, 4)));
  const grid = useRef<HTMLDivElement>(null);
  const pending = useRef(!!restore);
  const stop = focus.startsWith(month) ? focus : today.startsWith(month) ? today : month + '-01';
  const title = monthLabel(month, t.locale);
  const current = today.slice(0, 7);
  const counts = useMemo(() => {
    const result = new Map<string, number>();
    for (const [day, text] of days ?? []) {
      if (!day.startsWith(month + '-') || day > today) continue;
      const count = dayBody(text, day).match(/\S+/g)?.length ?? 0;
      if (count) result.set(day, count);
    }
    return result;
  }, [days, month, today]);
  const lengths = [t('diary.cal.short'), t('diary.cal.medium'), t('diary.cal.long')];
  useLayoutEffect(() => {
    if (pending.current) {
      pending.current = false;
      grid.current?.querySelector<HTMLButtonElement>('button[tabindex="0"]')?.focus();
    }
  }, [stop]);
  const jump = (id: string) => {
    setPicker(false);
    setFocus(id === current ? today : id + '-01');
    change(id);
  };

  // The summary needs the month's text; while it loads or fails, the status line above the grid says so and the summary stays away.
  const summaryReady = !!days && !error;
  return (
    <section className="journal-calendar" aria-label={t('diary.cal.calendar')}>
      <div className="journal-month">
      <div className="journal-main">
      <div className="journal-toolbar">
        <button type="button" aria-label={t('diary.cal.prev')} disabled={month === '0001-01'} onClick={() => jump(shiftMonth(stop, -1).slice(0, 7))}><ChevronLeft /></button>
        <Popover open={picker} onOpenChange={value => { setPicker(value); setYear(Number(month.slice(0, 4))); }}>
          <PopoverTrigger className="journal-heading">{title}<ChevronDown /></PopoverTrigger>
          {/* A phone held sideways has no room above or below the heading for four rows of months; beside it there is the whole height. */}
          <PopoverContent side={typeof matchMedia === 'function' && matchMedia('(max-height: 30rem)').matches ? 'right' : 'bottom'} className="journal-picker" aria-label={t('diary.month')} collisionPadding={8}>
            <div className="journal-toolbar">
              <button type="button" aria-label={String(year - 1)} disabled={year <= 1} onClick={() => setYear(year - 1)}><ChevronLeft /></button>
              <span aria-live="polite">{year}</span>
              <button type="button" aria-label={String(year + 1)} disabled={year >= Number(today.slice(0, 4))} onClick={() => setYear(year + 1)}><ChevronRight /></button>
            </div>
            <div className="journal-months">
              {Array.from({ length: 12 }, (_, i) => {
                const id = String(year).padStart(4, '0') + '-' + String(i + 1).padStart(2, '0');
                const written = months?.some(m => m.id === id);
                return <button type="button" key={id} disabled={id > current} aria-pressed={id === month}
                  aria-label={monthLabel(id, t.locale) + (written ? ', ' + t('diary.entries') : '')} onClick={() => jump(id)}>
                  {formatShortMonth(new Date(id + '-01T12:00:00'), t.locale)}{written && <span className="journal-dots" aria-hidden="true">•</span>}
                </button>;
              })}
            </div>
          </PopoverContent>
        </Popover>
        <button type="button" aria-label={t('diary.cal.next')} disabled={month >= current} onClick={() => jump(shiftMonth(stop, 1).slice(0, 7))}><ChevronRight /></button>
        <button type="button" className="journal-today" onClick={() => select(today)}>{t('diary.cal.today')}</button>
        {summaryReady && (
          <button type="button" className="journal-month-button" aria-haspopup="dialog" aria-expanded={sheet} onClick={() => setSheet(true)}>
            {/* A phone has no room for the words beside Today; the calendar icon stands for them and they are still read out. */}
            <CalendarDays aria-hidden /><span className="journal-month-words">{t('diary.month.title')}</span>
          </button>
        )}
      </div>
      <div className="journal-status" role="status">
        {error ? <><span title={error}>{error}</span><button type="button" onClick={retry}>{t('common.tryAgain')}</button></>
          : !months ? t('diary.reading') : !days ? t('diary.readingMonth') : counts.size ? t('diary.cal.written', { count: counts.size }) : t('diary.emptyMonth')}
      </div>
      <div ref={grid} className="journal-days" role="group" aria-label={title}>
        {Array.from({ length: 7 }, (_, i) => <span key={i} aria-hidden="true">{formatWeekday(new Date(2023, 0, 1 + first + i, 12), t.locale)}</span>)}
        {calendarDays(month, first).map((day, i) => {
          if (!day) return <span key={'blank' + i} />;
          const count = counts.get(day) ?? 0;
          const level = intensity(count);
          const label = dayLabel(day, t.locale) + (level ? ', ' + lengths[level - 1] + ', ' + t('diary.cal.words', { count }) : '');
          return <button type="button" key={day} data-day={day} data-written={level > 0 || undefined}
            aria-label={label} aria-current={day === today ? 'date' : undefined} disabled={day > today}
            tabIndex={stop === day ? 0 : -1} onFocus={() => setFocus(day)} onClick={() => select(day)}
            onKeyDown={event => {
              if (event.altKey || event.metaKey || event.ctrlKey) return;
              const next = moveDay(day, event.key, first, today);
              if (!next) return;
              event.preventDefault();
              if (next === day) return;
              pending.current = true;
              setFocus(next);
              if (!next.startsWith(month)) change(next.slice(0, 7));
            }}>
            {Number(day.slice(-2))}
            <span className="journal-dots" aria-hidden="true">{'•'.repeat(level)}</span>
          </button>;
        })}
      </div>
      <div className="journal-legend">
        {lengths.map((label, i) => <span key={label}><span aria-hidden="true">{'•'.repeat(i + 1)}</span> {label}</span>)}
        <span className="journal-keys" aria-hidden="true">{t('diary.cal.keys')}</span>
      </div>
      {children && <div className="journal-body">{children}</div>}
      </div>
      {summaryReady && (
        <aside className="journal-aside" aria-labelledby="journal-month-title">
          <h2 id="journal-month-title" className="journal-aside-title">{t('diary.month.title')}</h2>
          <MonthSummary month={month} counts={counts} onPick={select} headingId="journal-month-title" />
        </aside>
      )}
      </div>
      <Drawer open={sheet && summaryReady} onOpenChange={setSheet}>
        <DrawerContent>
          <DrawerTitle>{t('diary.month.title')}</DrawerTitle>
          <DrawerDescription>{title}</DrawerDescription>
          <div className="journal-sheet">
            <MonthSummary month={month} counts={counts} onPick={(day) => { setSheet(false); select(day); }} />
          </div>
        </DrawerContent>
      </Drawer>
    </section>
  );
}
