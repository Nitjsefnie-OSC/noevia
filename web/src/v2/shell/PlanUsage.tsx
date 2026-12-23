import { useEffect, useState } from 'react';
import { apiFetch } from '../../shared/api';
import type { CliName } from '../../shared/cli-providers-api';
import { Progress } from '../components/ui/progress';
import { useSession } from '../data/session';
import { useT } from '../i18n';
import '../i18n/account';
import '../i18n/settings';
import { formatClock, formatDateTime, formatPct, formatWeekday } from '../i18n/format';
import { nextReset, parsePlanUsage, planAt, USAGE_CLIS, windowLength, type PlanUsageRead } from '../lib/plan-usage';
import { cn } from '../lib/utils';
import { SettingCard } from './settings-ui';

const NAME = { claude: 'ai.accounts.short.claude', agy: 'ai.accounts.short.agy', codex: 'ai.accounts.short.codex', freebuff: 'ai.accounts.short.freebuff' } as const;

const DAY = 86_400_000;
/** "16:18" today, "Thu 04:22" within six days either way, and the full date beyond that. */
function shortTime(at: number, locale: string, now: number): string {
  if (new Date(at).toDateString() === new Date(now).toDateString()) return formatClock(at, locale);
  return Math.abs(at - now) < 6 * DAY ? `${formatWeekday(at, locale)} ${formatClock(at, locale)}` : formatDateTime(at, locale);
}

const LOOK_AGAIN = 5 * 60_000;
export interface PlanUsageNow { read: PlanUsageRead; /** The moment the numbers are drawn for. */ now: number }

/** What the server's usage hub says. Read again when `tick` changes, when a window ends, when the page comes back into view and every five minutes
 *  while it is. Null while it is first read, for a member, and on a server without a hub. */
export function usePlanUsage(tick: number): PlanUsageNow | null {
  const isAdmin = useSession().user.role === 'admin';
  const [state, setState] = useState<PlanUsageNow | null>(null);
  useEffect(() => {
    if (!isAdmin) return undefined;
    let live = true;
    let timer: ReturnType<typeof setTimeout> | undefined;
    let newest = 0;
    let read: PlanUsageRead | null = null;
    const draw = () => {
      if (!live) return;
      const now = Date.now();
      setState(read && { read, now });
      clearTimeout(timer);
      if (!read) return;
      const next = nextReset(read, now);
      timer = setTimeout(() => { draw(); if (document.visibilityState !== 'hidden') void load(); }, Math.min(LOOK_AGAIN, next === null ? LOOK_AGAIN : next - now + 50));
    };
    const load = async () => {
      const mine = ++newest;
      let got: PlanUsageRead | null;
      try {
        const res = await apiFetch('/api/admin/quota-hub');
        got = res.status === 403 || res.status === 404 ? null : res.ok ? parsePlanUsage(await res.json()) : { ok: false };
      } catch { got = { ok: false }; }
      if (!live || mine !== newest) return;
      read = got;
      draw();
    };
    const seen = () => { if (document.visibilityState === 'visible') { draw(); void load(); } };
    void load();
    document.addEventListener('visibilitychange', seen);
    return () => { live = false; clearTimeout(timer); document.removeEventListener('visibilitychange', seen); };
  }, [isAdmin, tick]);
  return state;
}

/** How much of a plan is used and when it starts again: one sign-in's (`cli`), or all three with their names. Draws nothing without a hub. */
export function PlanUsageCard({ usage, cli }: { usage: PlanUsageNow | null; cli?: CliName }) {
  const t = useT();
  const clis = (cli ? [cli] : USAGE_CLIS).filter((c) => USAGE_CLIS.includes(c));
  if (!usage || clis.length === 0) return null;
  const { read, now } = usage;
  const plans = clis.map((c) => ({ c, plan: planAt(read, c, now) }));
  const rows = plans.flatMap(({ c, plan }) => (plan?.windows ?? []).map((w) => ({ c, w })));
  const without = rows.length ? plans.filter(({ plan }) => !plan).map(({ c }) => c) : [];
  const times = plans.flatMap(({ plan }) => (plan?.windows.some((w) => w.used !== null) ? [plan.readAt] : []));
  const readAt = times.length > 0 && !times.includes(null) ? Math.min(...(times as number[])) : null;
  return (
    <div data-plan-usage={cli ?? 'all'} className="flex min-w-0 flex-col gap-2">
      <SettingCard title={t('settings.usage.title')} hint={t('settings.usage.hint')}>
        {rows.length === 0 ? <p data-plan-usage-none="" className="px-4 py-3 text-sm text-fg-muted">{t(!read.ok ? 'settings.usage.failed' : 'settings.usage.none')}</p> : rows.map(({ c, w }) => {
          const length = windowLength(w.minutes, t.locale);
          const span = w.some ? t('settings.usage.someModels', { length }) : length;
          const label = cli ? span : `${t(NAME[c])} · ${span}`;
          // Rounded down: a plan with a little left never reads as 100%.
          const pct = w.used === null ? null : Math.floor(w.used);
          return (
            <div key={`${c}-${w.minutes}-${w.some}`} data-plan-usage-row="" className="flex flex-col gap-1.5 px-4 py-3">
              <span className="flex flex-wrap items-baseline justify-between gap-x-3">
                <span className="text-sm text-fg">{label}</span>
                {pct === null
                  ? <span data-plan-usage-unknown="" className="text-sm text-fg-muted">{t('settings.usage.unknown')}</span>
                  : <span className={cn('text-sm tabular-nums', read.ok && pct >= read.soft ? 'font-medium text-warning' : 'text-fg-muted')}>{t(w.atLeast ? 'settings.usage.atLeast' : 'settings.usage.used', { pct: formatPct(pct, t.locale) })}</span>}
              </span>
              {pct !== null && <Progress value={pct} aria-label={label} />}
              {w.resetsAt && <span className="text-xs text-fg-subtle">{t('settings.usage.resets', { time: shortTime(w.resetsAt, t.locale, now) })}</span>}
            </div>
          );
        })}
        {without.map((c) => (
          <p key={c} data-plan-usage-without={c} className="flex flex-wrap items-baseline justify-between gap-x-3 px-4 py-3 text-sm">
            <span className="text-fg">{t(NAME[c])}</span><span className="text-fg-muted">{t('settings.usage.unknown')}</span>
          </p>
        ))}
      </SettingCard>
      {readAt !== null && <p className="text-xs text-fg-subtle">{t('settings.usage.readAt', { time: shortTime(readAt, t.locale, now) })}</p>}
    </div>
  );
}
