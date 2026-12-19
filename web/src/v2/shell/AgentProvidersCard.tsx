// Settings > Providers > Coding agents: the coding-agent harnesses this server offers, read from GET /api/code/harnesses (plan
// 2026-12-03-9slot-autorouter §3.1) through the same hook the Agents chooser uses. Read only: each harness signs in through its own
// official tool with the person's own account, and Noevia never sees or stores its tokens (§3.2). Nothing here names a harness, vendor
// or model; labels and versions come from the server. No account, plan or quota is shown because the inventory does not report one.
import { useEffect, useRef } from 'react';
import { Terminal } from 'lucide-react';
import { Button } from '../components/ui/button';
import { HarnessPolicy, harnessReasonText, useHarnesses } from '../surfaces/AgentHarnesses';
import type { Harness, HarnessAuthMode } from '../../shared/harnesses-api';
import { useT } from '../i18n';
import type { V2Key } from '../i18n/keys';
import '../i18n/agents';
import '../i18n/common';
import '../i18n/settings';
import { cn } from '../lib/utils';
import { SettingCard } from './settings-ui';

type Tone = 'ready' | 'attention' | 'off';

/** What a row says about a harness, from the inventory fields only. */
export function harnessStatus(h: Harness): { tone: Tone; key: V2Key; reason: string | null } {
  if (!h.available) return { tone: 'off', key: 'settings.prov.agents.unavailable', reason: h.reason };
  if (h.signedIn) return { tone: 'ready', key: 'agents.harness.signedIn', reason: null };
  if (h.localEndpoint) return { tone: 'ready', key: 'agents.harness.localEndpoint', reason: null };
  return { tone: 'attention', key: 'agents.harness.signedOut', reason: null };
}

/** Sign-in methods in plain words. `local` is left out: the status already says the harness uses this server's models. */
const MODE_KEY: Partial<Record<string, V2Key>> = {
  cli_login: 'settings.prov.agents.mode.cli',
  api_key: 'settings.prov.agents.mode.key',
};

function AgentProviderRow({ h }: { h: Harness }) {
  const t = useT();
  const status = harnessStatus(h);
  const modes = h.authModes.map((m: HarnessAuthMode) => MODE_KEY[m]).filter((k): k is V2Key => !!k).map((k) => t(k));
  const needsTerminal = status.tone === 'attention' && h.authModes.includes('cli_login');
  return (
    <div data-agent-provider={h.id} data-state={status.tone} className="flex min-h-touch items-start gap-3 px-4 py-3">
      <Terminal aria-hidden strokeWidth={1.75} className="mt-0.5 size-4 shrink-0 text-fg-muted" />
      <span className="flex min-w-0 flex-1 flex-col gap-1">
        <span className="flex min-w-0 flex-wrap items-baseline gap-x-2 gap-y-0.5">
          <span data-agent-provider-title="" className="truncate text-sm font-medium text-fg">{h.label}</span>
          {h.version && <code className="shrink-0 text-xs text-fg-subtle">{h.version}</code>}
        </span>
        <span data-agent-provider-status="" className={cn('flex items-center gap-1.5 text-xs', status.tone === 'off' ? 'text-fg-subtle' : 'text-fg-muted')}>
          {status.tone === 'attention' && <span aria-hidden data-status-dot="warning" className="size-2 shrink-0 rounded-full bg-warning" />}
          <span>{t(status.key)}</span>
        </span>
        {status.tone === 'off' && <span data-agent-provider-reason="" className="text-xs text-fg-muted">{harnessReasonText(status.reason)}</span>}
        {needsTerminal && <span className="text-xs text-fg-subtle">{t('agents.harness.signInLater')}</span>}
        {modes.length > 0 && (
          <span data-agent-provider-modes="" className="text-xs text-fg-subtle">{t('settings.prov.agents.signsInWith', { modes: modes.join(' · ') })}</span>
        )}
      </span>
    </div>
  );
}

/** `refresh` changes when the page's own "Check again" runs, so the coding agents are re-read with everything else. */
export function AgentProvidersCard({ refresh, onReady }: { refresh: number; onReady?: (ready: number | null) => void }) {
  const t = useT();
  const [state, retry] = useHarnesses();
  const ready = state.kind === 'ready' ? state.harnesses.filter((h) => harnessStatus(h).tone === 'ready').length : null;
  useEffect(() => { onReady?.(ready); }, [onReady, ready]);
  const first = useRef(true);
  useEffect(() => {
    if (first.current) { first.current = false; return; }
    retry();
    // Only a new refresh value re-reads; retry is a fresh function on every render.
  }, [refresh]); // eslint-disable-line react-hooks/exhaustive-deps
  return (
    <div data-agent-providers={state.kind}>
      <SettingCard title={t('settings.prov.agents.title')} hint={t('settings.prov.agents.hint')}>
        {state.kind === 'loading' && <p role="status" className="px-4 py-3 text-sm text-fg-muted">{t('agents.harness.loading')}</p>}
        {state.kind === 'missing' && <p data-agent-providers-missing="" className="px-4 py-3 text-sm text-fg-muted">{t('agents.harness.missing')}</p>}
        {state.kind === 'error' && (
          <div role="alert" className="flex min-h-touch flex-wrap items-center gap-2 px-4 py-3 text-sm text-fg-muted">
            <span className="flex-1">{t('agents.harness.failed')}</span>
            <Button variant="secondary" size="sm" onClick={retry}>{t('common.tryAgain')}</Button>
          </div>
        )}
        {state.kind === 'ready' && state.harnesses.length === 0 && (
          <p data-agent-providers-empty="" className="px-4 py-3 text-sm text-fg-muted">{t('agents.harness.empty')}</p>
        )}
        {state.kind === 'ready' && state.harnesses.map((h) => <AgentProviderRow key={h.id} h={h} />)}
      </SettingCard>
      {/* #4089: what the coding agents may do without asking. Shown wherever Code mode is on; its own route answers 404 when it is not. */}
      {(state.kind === 'ready' || state.kind === 'error') && (
        <div data-agent-policy="" className="px-1 pt-3"><HarnessPolicy /></div>
      )}
    </div>
  );
}
