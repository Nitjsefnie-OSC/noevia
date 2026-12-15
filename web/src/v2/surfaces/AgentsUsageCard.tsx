import { useEffect, useState } from 'react';
import { Button } from '../components/ui/button';
import { Card } from '../components/ui/card';
import { Progress } from '../components/ui/progress';
import { AGENTS_CHANGED, fetchAgentsSettings, type AgentsSettings } from '../data/agents-api';
import { useAgentsAvailable } from '../data/agents-availability';
import { go } from '../shell/routes';
import { useT } from '../i18n';
import { formatCount } from '../i18n/format';
import '../i18n/agents';

/** Agents daily token budget usage card rendered inside Models > Usage. */
export function AgentsUsageTodayCard() {
  const t = useT();
  const available = useAgentsAvailable();
  const [settings, setSettings] = useState<AgentsSettings | null>(null);

  useEffect(() => {
    if (!available) {
      setSettings(null);
      return;
    }
    let live = true;
    const load = () => {
      void fetchAgentsSettings()
        .then((s) => { if (live) setSettings(s); })
        .catch(() => undefined);
    };
    load();
    window.addEventListener(AGENTS_CHANGED, load);
    return () => {
      live = false;
      window.removeEventListener(AGENTS_CHANGED, load);
    };
  }, [available]);

  if (!available || !settings || settings.dailyTokenCap <= 0) return null;
  const pct = Math.min(100, Math.round((settings.usedToday / settings.dailyTokenCap) * 100));
  return (
    <Card data-models-agent-usage="">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="min-w-0">
          <div className="text-xs text-fg-subtle">{t('agents.home.usage')}</div>
          <div className="text-sm font-medium text-fg tabular-nums">
            {t('agents.ctl.tokens', { used: formatCount(settings.usedToday), cap: formatCount(settings.dailyTokenCap) })}
          </div>
        </div>
        <Button type="button" size="sm" variant="ghost" onClick={() => go('agents')}>
          {t('agents.title')}
        </Button>
      </div>
      <Progress value={pct} aria-label={t('agents.home.usage')} />
    </Card>
  );
}
