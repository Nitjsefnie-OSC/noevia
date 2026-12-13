import { useLayoutEffect, useMemo, useRef, useState } from 'react';
import { ChevronDown, ChevronLeft, ChevronRight } from 'lucide-react';
import { calendarArrowStep, calendarDays, dayLabel, firstWeekday, monthLabel, shiftDay } from '../../shared/diary-data';
import { Popover, PopoverContent, PopoverTrigger } from '../components/ui/popover';
import { formatShortMonth, formatWeekday } from '../i18n/format';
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
}

export function DiaryCalendar({ month, months, today, days, error, retry, change, select, restore }: Props) {
  const t = useT();
  const first = firstWeekday(t.locale);
  const [focus, setFocus] = useState(restore ?? today);
  const [picker, setPicker] = useState(false);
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

  return (
    <section className="journal-calendar" aria-label={t('diary.cal.calendar')}>
      <div className="journal-toolbar">
        <button type="button" aria-label={t('diary.cal.prev')} disabled={month === '0001-01'} onClick={() => jump(shiftMonth(stop, -1).slice(0, 7))}><ChevronLeft /></button>
        <Popover open={picker} onOpenChange={value => { setPicker(value); setYear(Number(month.slice(0, 4))); }}>
          <PopoverTrigger className="journal-heading">{title}<ChevronDown /></PopoverTrigger>
          <PopoverContent className="journal-picker" aria-label={t('diary.month')} collisionPadding={8}>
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
      </div>
    </section>
  );
}
