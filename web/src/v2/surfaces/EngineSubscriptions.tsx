// "Your subscriptions" on the Models page: one line per plan the person can sign in with (Claude, Gemini, ChatGPT), its state, and one
// button. Signing in and out stays on Settings > Accounts & AI (CliProviders), so there is one place that runs a sign-in.
import type { ReactNode } from 'react';
import { StatusDot } from '../components/StatusDot';
import { Button } from '../components/ui/button';
import { useT } from '../i18n';
import '../i18n/common';
import '../i18n/engine';
import { CLI_TITLE_KEY, canStartSignIn, cliStatusLine } from '../lib/cli-provider-status';
import { givesLine } from '../lib/sign-in-gives';
import { openSettingsPage } from '../shell/settings-nav';
import { useCliProviders } from './CliProviders';

const PLANS = ['claude', 'agy', 'codex'];

export function Subscriptions({ extra }: { extra?: ReactNode }) {
  const t = useT();
  const cli = useCliProviders(true);
  const rows = cli.providers.filter((p) => PLANS.includes(p.cli));
  return (
    <section data-engine-section="subscriptions" aria-labelledby="v2-engine-subs-h" className="flex scroll-mt-14 flex-col gap-3 border-t border-border pt-6">
      <div>
        <h2 id="v2-engine-subs-h" className="text-base font-semibold text-fg">{t('engine.subs.title')}</h2>
        <p className="text-xs text-fg-subtle">{t('engine.subs.hint')}</p>
      </div>
      {cli.loading && <p className="text-xs text-fg-subtle">{t('common.loading')}</p>}
      {cli.error && (
        <p role="alert" className="flex flex-wrap items-center gap-2 text-xs text-danger">
          {t('ai.cli.loadFailed')}
          <Button size="sm" variant="ghost" className="phone:min-h-touch" data-subscriptions-retry="" onClick={() => void cli.reload()}>{t('common.tryAgain')}</Button>
        </p>
      )}
      {rows.length > 0 && (
        <ul className="divide-y divide-border rounded-lg bg-field">
          {rows.map((p) => {
            const line = cliStatusLine(p);
            const given = cli.gives.of(p);
            const name = t(CLI_TITLE_KEY[p.cli]);
            const signIn = canStartSignIn(p);
            return (
              <li key={p.cli} data-subscription={p.cli} data-state={p.state} className="flex min-w-0 items-center gap-3 px-3 py-2">
                <StatusDot state={given?.verdict === 'gives' ? 'connected' : given?.verdict === 'none' || p.state === 'needs_attention' ? 'waiting' : 'disconnected'} />
                <span className="flex min-w-0 flex-1 flex-col">
                  <span className="text-sm font-medium text-fg">{name}</span>
                  <span className="text-xs text-fg-subtle">{given ? givesLine(t, given) : p.enabled ? t(line.key, line.params) : t('common.off')}</span>
                </span>
                <Button size="sm" variant={signIn ? 'secondary' : 'ghost'} className="shrink-0 phone:min-h-touch" data-subscription-open="" aria-label={t(signIn ? 'ai.cli.signInNamed' : 'engine.subs.manageName', { provider: name })} onClick={() => openSettingsPage('accounts-ai')}>
                  {signIn ? t('ai.cli.signIn') : t('engine.subs.manage')}
                </Button>
              </li>
            );
          })}
        </ul>
      )}
      {!cli.loading && !cli.visible && !extra && <p data-subscriptions-off="" className="text-xs text-fg-subtle">{t('engine.subs.off')}</p>}
      {extra}
    </section>
  );
}
