// Settings > Providers: a list of where answers can come from (the caller's own subscription sign-ins and the local engine) with a detail beside it.
// Sign-in rows and their detail are the AI pane's own (surfaces/CliProviders.tsx, the real /api/cli-providers routes), so a sign-in here is the
// same sign-in there. Members see their own accounts; the local engine's machines are shown to administrators only (the machines list is admin-only).
import { useCallback, useEffect, useState } from 'react';
import { RefreshCw, Server } from 'lucide-react';
import { fetchMachines, type Machine, type MachinesView } from '../../shared/machines-api';
import { Button } from '../components/ui/button';
import { CliProviderDetail, CliProviderRows, useCliProviders } from '../surfaces/CliProviders';
import { useSession } from '../data/session';
import { useT } from '../i18n';
import { formatClock } from '../i18n/format';
import '../i18n/common';
import '../i18n/engine';
import '../i18n/settings';
import { cn } from '../lib/utils';
import type { CliName } from '../../shared/cli-providers-api';
import { SettingCard, SettingRow } from './settings-ui';
import { AgentProvidersCard } from './AgentProvidersCard';

type Pick = CliName | 'local';

/** The machines that run models: the ones the server marks as the inference host, else any that serves a service. */
export const engineMachines = (view: MachinesView | null): Machine[] => (view ? view.machines.filter((m) => m.engineHost || m.kind === 'engine' || m.services.length > 0) : []);
export const machineName = (m: Machine) => m.name ?? m.hostname ?? m.id;

export function ProvidersPane() {
  const t = useT();
  const isAdmin = useSession().user.role === 'admin';
  const cli = useCliProviders(true);
  const [view, setView] = useState<MachinesView | null>(null);
  const [machinesFailed, setMachinesFailed] = useState(false);
  const [pick, setPick] = useState<Pick>('local');
  const [checkedAt, setCheckedAt] = useState<number>(() => Date.now());
  const [busy, setBusy] = useState(false);

  const loadMachines = useCallback(async () => {
    if (!isAdmin) return;
    try { setView(await fetchMachines({ health: true })); setMachinesFailed(false); } catch { setMachinesFailed(true); }
  }, [isAdmin]);
  useEffect(() => { void loadMachines(); }, [loadMachines]);

  const recheck = async () => {
    setBusy(true);
    await Promise.all([cli.reload(), loadMachines()]);
    setCheckedAt(Date.now());
    setBusy(false);
  };

  const engines = engineMachines(view);
  const states = engines.map((m) => view?.health?.machines[m.id]);
  const localUp = !view ? null : states.length === 0 ? null : states.some((s) => s === 'up' || s === 'idle');
  const selectedCli = pick !== 'local' ? cli.providers.find((p) => p.cli === pick) ?? null : null;
  const showLocal = pick === 'local' || !selectedCli;
  const seconds = Math.max(0, Math.round((Date.now() - checkedAt) / 1000));
  const when = seconds < 10 ? t('settings.prov.checkedNow') : t('settings.prov.checkedAt', { time: formatClock(checkedAt, t.locale) });

  return (
    <div data-providers-pane="" className="flex flex-col gap-4">
      <p className="text-sm text-fg-muted">{t('settings.prov.hint')}</p>
      <div className="flex items-center justify-end gap-2 text-xs text-fg-subtle">
        <span data-checked="">{when}</span>
        <Button size="sm" variant="ghost" disabled={busy} onClick={() => void recheck()} aria-label={t('settings.prov.recheck')}>
          <RefreshCw strokeWidth={1.75} className={cn(busy && 'animate-spin')} /> {t('settings.prov.recheck')}
        </Button>
      </div>
      {cli.error && <p role="status" className="text-sm text-warning">{t('settings.prov.loadFailed')}</p>}
      <div className="flex flex-col overflow-hidden rounded-lg bg-surface md:flex-row">
        <div role="group" aria-label={t('settings.prov.listAria')} data-provider-list="" className="flex flex-col divide-y divide-border md:w-64 md:shrink-0 md:border-r md:border-border">
          <button
            type="button" data-provider-row="local" aria-pressed={showLocal} onClick={() => setPick('local')}
            className={cn('flex w-full items-start gap-3 px-3 py-3 text-left outline-none transition-colors duration-instant hover:bg-hover focus-visible:bg-hover', showLocal && 'bg-selected')}
          >
            <Server aria-hidden strokeWidth={1.75} className="mt-0.5 size-4 shrink-0 text-fg-muted" />
            <span className="min-w-0 flex-1">
              <span className="block truncate text-sm font-medium text-fg">{t('settings.prov.localEngine')}</span>
              <span className="mt-1 block text-xs text-fg-muted">{localUp === null ? t('settings.prov.localVia') : localUp ? t('settings.prov.localUp') : t('settings.prov.localDown')}</span>
            </span>
          </button>
          <CliProviderRows providers={cli.providers} selected={showLocal ? null : (selectedCli?.cli ?? null)} onSelect={(c) => setPick(c)} />
        </div>
        <div className="min-w-0 flex-1 p-4" data-provider-detail="">
          {selectedCli && !showLocal ? (
            <CliProviderDetail provider={selectedCli} onProvider={cli.update} reload={cli.reload} onGone={() => { cli.hide(); setPick('local'); }} />
          ) : (
            <div className="flex flex-col gap-3">
              <h2 className="text-base font-medium text-fg">{t('settings.prov.localEngine')}</h2>
              <SettingCard>
                <SettingRow label={t('settings.prov.status')}><span className="text-sm text-fg-muted">{localUp === null ? t('settings.prov.localVia') : localUp ? t('settings.prov.localUp') : t('settings.prov.localDown')}</span></SettingRow>
                <SettingRow label={t('settings.prov.environment')} hint={t('settings.prov.environmentHint')}>
                  <span className="text-right text-sm text-fg-muted">{isAdmin ? (engines.length ? engines.map(machineName).join(', ') : t('settings.env.thisServer')) : t('settings.env.thisServer')}</span>
                </SettingRow>
              </SettingCard>
              {!isAdmin && <p data-provider-readonly="" className="text-xs text-fg-subtle">{t('settings.prov.adminNote')}</p>}
              {machinesFailed && <p role="status" className="text-xs text-warning">{t('settings.env.loadFailed')}</p>}
              <Button size="sm" variant="outline" className="self-start" onClick={() => { window.location.hash = '#/ai'; }}>{t('settings.prov.manage')}</Button>
            </div>
          )}
        </div>
      </div>
      <AgentProvidersCard refresh={checkedAt} />
    </div>
  );
}
