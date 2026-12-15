import { useEffect, useState } from 'react';
import { apiFetch } from '../../shared/api';
import { useT } from '../i18n';
import { formatClock, formatList, formatWeekday } from '../i18n/format';
import '../i18n/agents';
import { briefInstantOnDay, describeDays, nextBriefInstant, type StoredSchedule } from '../lib/briefing-schedule';

/**
 * One quiet line: "Daily brief · 08:00 your time". It only reads the stored schedule and shows it on the viewer's own clock;
 * it never writes it back, so the stored time zone is never replaced by the browser's. Editing the schedule waits for its own page.
 */
export function BriefingScheduleLine() {
  const t = useT();
  const [schedule, setSchedule] = useState<StoredSchedule | null>(null);

  useEffect(() => {
    let active = true;
    apiFetch('/api/agents/briefing/schedule')
      .then((r) => (r.ok ? r.json() : null))
      .then((data) => {
        const s = data?.schedule;
        if (!active || !s || typeof s.hour !== 'number' || typeof s.minute !== 'number') return;
        setSchedule({ enabled: Boolean(s.enabled), hour: s.hour, minute: s.minute, timezone: typeof s.timezone === 'string' && s.timezone ? s.timezone : 'UTC', days: Array.isArray(s.days) ? s.days.filter((d: unknown): d is number => typeof d === 'number') : [0, 1, 2, 3, 4, 5, 6] });
      })
      .catch(() => undefined);
    return () => { active = false; };
  }, []);

  if (!schedule) return null;
  const when = schedule.enabled ? nextBriefInstant(schedule) : null;
  const days = describeDays(schedule.days);
  // A stored weekday list that is not "every day" is said ("Weekdays · 13:30 your time"), so the line never claims a daily brief that is not daily.
  let label: string | null = null;
  if (days.kind === 'weekdays') label = t('agents.briefing.weekdays');
  else if (days.kind === 'weekends') label = t('agents.briefing.weekends');
  else if (days.kind === 'some') {
    const names = days.days.map((d) => briefInstantOnDay(schedule, d)).filter((x): x is Date => x !== null).map((x) => formatWeekday(x, t.locale));
    label = names.length ? formatList(names, t.locale) : null;
  }
  const text = !schedule.enabled || days.kind === 'none'
    ? t('agents.briefing.lineOff')
    : when
      ? (label ? t('agents.briefing.lineDays', { days: label, time: formatClock(when, t.locale) }) : t('agents.briefing.line', { time: formatClock(when, t.locale) }))
      : null;
  if (!text) return null;
  return <p data-briefing-line="" className="under">{text}</p>;
}
