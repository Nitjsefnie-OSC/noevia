import { useEffect, useState } from 'react';
import { apiFetch } from '../../shared/api';
import { useT } from '../i18n';
import { formatClock, formatList, formatWeekday } from '../i18n/format';
import '../i18n/agents';
import { describeDays, nextBriefInstant, viewerBriefDays, type StoredSchedule } from '../lib/briefing-schedule';

/**
 * One quiet line: "Daily brief · 08:00 your time". It only reads the stored schedule and shows it on the viewer's own clock;
 * it never writes it back, so the stored time zone is never replaced by the browser's. Editing the schedule waits for its own page.
 */
export function BriefingScheduleLine() {
  const t = useT();
  const [schedule, setSchedule] = useState<StoredSchedule | null>(null);

  useEffect(() => {
    let active = true;
    const load = () => {
      apiFetch('/api/agents/briefing/schedule')
        .then((r) => (r.ok ? r.json() : null))
        .then((data) => {
          const s = data?.schedule;
          if (!active || !s || typeof s.hour !== 'number' || typeof s.minute !== 'number') return;
          setSchedule({ enabled: Boolean(s.enabled), hour: s.hour, minute: s.minute, timezone: typeof s.timezone === 'string' && s.timezone ? s.timezone : 'UTC', days: Array.isArray(s.days) ? s.days.filter((d: unknown): d is number => typeof d === 'number') : [0, 1, 2, 3, 4, 5, 6] });
        })
        .catch(() => undefined);
    };
    load();
    window.addEventListener('noevia:agents-changed', load);
    return () => {
      active = false;
      window.removeEventListener('noevia:agents-changed', load);
    };
  }, []);

  if (!schedule) return null;
  const when = schedule.enabled ? nextBriefInstant(schedule) : null;
  // Which days the brief really fires on is judged in the VIEWER's week: 02:00 UTC Monday to Friday is Sunday to Thursday evening in New York.
  const mine = viewerBriefDays(schedule);
  const days = describeDays(mine.map((m) => m.day));
  const nameOf = (day: number): string => {
    const hit = mine.find((m) => m.day === day);
    return hit ? formatWeekday(hit.at, t.locale) : '';
  };
  let label: string | null = null;
  if (days.kind === 'weekdays') label = t('agents.briefing.weekdays');
  else if (days.kind === 'weekends') label = t('agents.briefing.weekends');
  else if (days.kind === 'range') label = `${nameOf(days.first)}–${nameOf(days.last)}`;
  else if (days.kind === 'some') label = formatList(days.days.map(nameOf), t.locale);
  const text = !schedule.enabled || days.kind === 'none'
    ? t('agents.briefing.lineOff')
    : when
      ? (label ? t('agents.briefing.lineDays', { days: label, time: formatClock(when, t.locale) }) : t('agents.briefing.line', { time: formatClock(when, t.locale) }))
      : null;
  if (!text) return null;
  return <p data-briefing-line="" className="under">{text}</p>;
}
