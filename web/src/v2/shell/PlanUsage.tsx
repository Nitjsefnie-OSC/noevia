import { useEffect, useState } from 'react';
import { apiFetch } from '../../shared/api';
import type { CliName } from '../../shared/cli-providers-api';
import { Progress } from '../components/ui/progress';
import { useSession } from '../data/session';
import { useT } from '../i18n';
import '../i18n/account';
import '../i18n/settings';
import { formatDateTime, formatPct } from '../i18n/format';
import { parsePlanUsage, USAGE_CLIS, windowLength, type PlanUsageRead } from '../lib/plan-usage';
import { cn } from '../lib/utils';
import { SettingCard, SettingRow } from './settings-ui';

const NAME = { claude: 'ai.accounts.short.claude', agy: 'ai.accounts.short.agy', codex: 'ai.accounts.short.codex', freebuff: 'ai.accounts.short.freebuff' } as const;

/** What the server's usage hub says, read again when `tick` changes. Null while it is being read, for a member, and on a server without a hub. */
export function usePlanUsage(tick: number): PlanUsageRead | null {
  const isAdmin = useSession().user.role === 'admin';
  const [read, setRead] = useState<PlanUsageRead | null>(null);
  useEffect(() => {
    if (!isAdmin) return undefined;
    let live = true;
    const put = (v: PlanUsageRead | null) => { if (live) setRead(v); };
    void (async () => {
      const res = await apiFetch('/api/admin/quota-hub');
      if (res.status === 403 || res.status === 404) return put(null);
      return put(res.ok ? parsePlanUsage(await res.json(), Date.now()) : { ok: false });
    })().catch(() => put({ ok: false }));
    return () => { live = false; };
  }, [isAdmin, tick]);
  return read;
}

/** How much of a plan is used and when it starts again: one sign-in's (`cli`), or all three with their names. Draws nothing without a hub. */
export function PlanUsageCard({ read, cli }: { read: PlanUsageRead | null; cli?: CliName }) {
  const t = useT();
  const clis = (cli ? [cli] : USAGE_CLIS).filter((c) => USAGE_CLIS.includes(c));
  if (!read || clis.length === 0) return null;
  const rows = read.ok ? clis.flatMap((c) => (read.plans[c]?.windows ?? []).map((w) => ({ c, w }))) : [];
  const readAt = read.ok ? clis.flatMap((c) => read.plans[c]?.readAt ?? []) : [];
  return (
    <div data-plan-usage={cli ?? 'all'} className="flex min-w-0 flex-col gap-2">
      <SettingCard title={t('settings.usage.title')} hint={t('settings.usage.hint')}>
        {rows.length === 0 ? <p data-plan-usage-none="" className="px-4 py-3 text-sm text-fg-muted">{t(read.ok ? 'settings.usage.none' : 'settings.usage.failed')}</p> : rows.map(({ c, w }) => {
          const length = windowLength(w.minutes, t.locale);
          const span = w.some ? t('settings.usage.someModels', { length }) : length;
          const label = cli ? span : `${t(NAME[c])} · ${span}`;
          // Rounded down: a plan with a little left never reads as 100%.
          const pct = w.used === null ? null : Math.floor(w.used);
          return (
            <SettingRow key={`${c}-${w.minutes}-${w.some}`} label={label} hint={w.resetsAt ? t('settings.usage.resets', { time: formatDateTime(w.resetsAt, t.locale) }) : undefined}>
              {pct === null ? <span data-plan-usage-unknown="" className="text-sm text-fg-muted">{t('settings.usage.unknown')}</span> : (
                <>
                  <Progress value={pct} aria-label={label} className="w-20 max-sm:w-14" />
                  <span className={cn('text-right text-sm tabular-nums', read.ok && pct >= read.soft ? 'font-medium text-warning' : 'text-fg-muted')}>{t('settings.usage.used', { pct: formatPct(pct, t.locale) })}</span>
                </>
              )}
            </SettingRow>
          );
        })}
      </SettingCard>
      {readAt.length > 0 && <p className="text-xs text-fg-subtle">{t('settings.usage.readAt', { time: formatDateTime(Math.min(...readAt), t.locale) })}</p>}
    </div>
  );
}
