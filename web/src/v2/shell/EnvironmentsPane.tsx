// Settings > Environments: the machines Noevia runs on (GET /api/models/machines with health, administrators only) as a map (this app on the left,
// each machine on the right, a link line between them) or a list, with online / standby / offline from the server's own health reading.
// Nothing here is guessed: a machine without a health reading reads "Not checked". Members are told the page is for administrators.
import { useEffect, useMemo, useState } from 'react';
import { Laptop, Search, Server } from 'lucide-react';
import { searchText } from '../../shared/sidebar-search';
import { fetchMachines, type Machine, type MachinesView } from '../../shared/machines-api';
import { useSession } from '../data/session';
import { useT, type V2Key } from '../i18n';
import '../i18n/settings';
import { cn } from '../lib/utils';
import { Input } from '../components/ui/input';
import { machineName } from '../lib/engine-machines';
import { SettingCard, SettingRow } from './settings-ui';

export type EnvState = 'online' | 'standby' | 'offline' | 'unknown';
const STATE_KEY: Record<EnvState, V2Key> = { online: 'settings.env.online', standby: 'settings.env.standby', offline: 'settings.env.offline', unknown: 'settings.env.unknown' };

/** The server's machine health word as the state this page shows: up = online, idle = standby, down or unreachable = offline, nothing = not checked. */
export function envState(view: MachinesView | null, m: Machine): EnvState {
  const h = view?.health?.machines[m.id];
  return h === 'up' ? 'online' : h === 'idle' ? 'standby' : h === 'down' || h === 'unreachable' ? 'offline' : 'unknown';
}

const DOT: Record<EnvState, string> = { online: 'bg-success', standby: 'bg-warning', offline: 'bg-danger', unknown: 'bg-fg-subtle' };
const STROKE: Record<EnvState, string> = { online: 'stroke-success', standby: 'stroke-fg-subtle', offline: 'stroke-fg-subtle', unknown: 'stroke-fg-subtle' };

function Role({ m }: { m: Machine }) {
  const t = useT();
  const bits = [m.kind === 'server' ? t('settings.env.webServer') : m.engineHost || m.kind === 'engine' ? t('settings.env.engineHost') : null].filter(Boolean);
  return bits.length ? <span className="truncate text-xs text-fg-subtle">{bits.join(' · ')}</span> : null;
}

function Card({ m, state }: { m: Machine; state: EnvState }) {
  const t = useT();
  const Icon = m.kind === 'server' ? Server : Laptop;
  return (
    <div data-env-machine={m.id} data-env-state={state} className={cn('flex min-w-0 items-center gap-3 rounded-lg bg-elevated px-3 py-2.5', state === 'offline' && 'opacity-70')}>
      <Icon aria-hidden strokeWidth={1.75} className="size-4 shrink-0 text-fg-muted" />
      <span className="flex min-w-0 flex-1 flex-col">
        <span className="truncate text-sm font-medium text-fg">{machineName(m)}</span>
        <span className="flex items-center gap-1.5 text-xs text-fg-muted"><span aria-hidden className={cn('size-2 rounded-full', DOT[state])} />{t(STATE_KEY[state])}</span>
        <Role m={m} />
      </span>
    </div>
  );
}

const ROW = 76;

export function EnvironmentsPane() {
  const t = useT();
  const isAdmin = useSession().user.role === 'admin';
  const [view, setView] = useState<MachinesView | null>(null);
  const [failed, setFailed] = useState(false);
  const [mode, setMode] = useState<'map' | 'list'>('map');
  const [query, setQuery] = useState('');

  useEffect(() => {
    if (!isAdmin) return;
    let live = true;
    void fetchMachines({ health: true }).then((v) => { if (live) { setView(v); setFailed(false); } }).catch(() => { if (live) setFailed(true); });
    return () => { live = false; };
  }, [isAdmin]);

  const all = view?.machines ?? [];
  const shown = useMemo(() => {
    const q = searchText(query.trim());
    return q ? all.filter((m) => searchText([machineName(m), m.address ?? '', m.host ?? '', ...(m.roles ?? [])].join(' ')).includes(q)) : all;
  }, [all, query]);

  if (!isAdmin) return <p data-env-adminonly="" role="status" className="text-sm text-fg-muted">{t('settings.env.adminOnly')}</p>;
  const height = Math.max(shown.length, 1) * ROW;

  return (
    <div data-environments-pane="" className="flex flex-col gap-4">
      <p className="text-sm text-fg-muted">{t('settings.env.hint')}</p>
      <div className="flex flex-wrap items-center gap-2">
        <div role="radiogroup" aria-label={t('settings.env.view')} className="flex gap-1 rounded-lg bg-surface p-1">
          {(['map', 'list'] as const).map((id) => (
            <button key={id} type="button" role="radio" aria-checked={mode === id} data-env-mode={id} onClick={() => setMode(id)}
              className={cn('min-h-8 rounded-md px-3 text-sm text-fg-muted hover:text-fg', mode === id && 'bg-elevated font-medium text-fg shadow-raised')}>
              {t(id === 'map' ? 'settings.env.mapView' : 'settings.env.listView')}
            </button>
          ))}
        </div>
        <div className="relative min-w-40 flex-1 sm:max-w-64">
          <Search aria-hidden className="pointer-events-none absolute left-2.5 top-1/2 size-4 -translate-y-1/2 text-fg-subtle" strokeWidth={1.75} />
          <Input type="search" aria-label={t('settings.env.find')} placeholder={t('settings.env.find')} value={query} className="pl-8" onChange={(e) => setQuery(e.target.value)} />
        </div>
      </div>
      {failed && <p role="status" className="text-sm text-warning">{t('settings.env.loadFailed')}</p>}
      {view && all.length === 0 && <p className="text-sm text-fg-muted">{t('settings.env.none')}</p>}
      {view && all.length > 0 && shown.length === 0 && <p role="status" className="text-sm text-fg-muted">{t('settings.env.noMatch')}</p>}
      {shown.length > 0 && mode === 'map' && (
        <div data-env-map="" className="relative hidden overflow-hidden rounded-lg bg-surface p-4 md:block">
          <div className="flex">
            <div className="flex w-40 shrink-0 items-center" style={{ height }}>
              <div className="rounded-full bg-elevated px-4 py-2 text-sm font-medium text-fg">{t('settings.env.thisApp')}</div>
            </div>
            <svg aria-hidden className="min-w-0 flex-1" style={{ height }} viewBox={`0 0 100 ${height}`} preserveAspectRatio="none">
              {shown.map((m, i) => {
                const y = i * ROW + ROW / 2;
                const s = envState(view, m);
                return <path key={m.id} d={`M0 ${height / 2} C 50 ${height / 2}, 50 ${y}, 100 ${y}`} fill="none" vectorEffect="non-scaling-stroke" strokeWidth={s === 'online' ? 2 : 1.25} strokeDasharray={s === 'offline' ? '4 4' : undefined} className={STROKE[s]} />;
              })}
            </svg>
            <div className="flex w-72 shrink-0 flex-col" style={{ height }}>
              {shown.map((m) => <div key={m.id} className="flex items-center" style={{ height: ROW }}><Card m={m} state={envState(view, m)} /></div>)}
            </div>
          </div>
          <div className="mt-3 flex flex-wrap gap-x-4 gap-y-1 text-xs text-fg-subtle">
            <span className="flex items-center gap-1.5"><span aria-hidden className="h-0.5 w-5 bg-success" />{t('settings.env.legendInUse')}</span>
            <span className="flex items-center gap-1.5"><span aria-hidden className="h-0.5 w-5 bg-fg-subtle" />{t('settings.env.standby')}</span>
            <span className="flex items-center gap-1.5"><span aria-hidden className="h-0.5 w-5 bg-fg-subtle opacity-50" />{t('settings.env.offline')}</span>
          </div>
        </div>
      )}
      {shown.length > 0 && (
        <SettingCard>
          {/* The list is the phone's view of the same machines, and the desktop list view. */}
          <div data-env-list="" className={cn('flex flex-col divide-y divide-border', mode === 'map' && 'md:hidden')}>
            {shown.map((m) => {
              const s = envState(view, m);
              return (
                <SettingRow key={m.id} label={machineName(m)} hint={[m.address, m.roles?.length ? t('settings.env.roles', { roles: m.roles.join(', ') }) : null].filter(Boolean).join(' · ') || undefined}>
                  <span data-env-machine={m.id} data-env-state={s} className="flex items-center gap-1.5 text-xs text-fg-muted"><span aria-hidden className={cn('size-2 rounded-full', DOT[s])} />{t(STATE_KEY[s])}</span>
                </SettingRow>
              );
            })}
          </div>
        </SettingCard>
      )}
      {view && all.length > 0 && <p data-env-count="" className="text-xs text-fg-subtle">{t('settings.env.count', { count: shown.length })}</p>}
    </div>
  );
}
