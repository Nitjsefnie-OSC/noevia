import { useRef } from 'react';
import { Button } from '../components/ui/button';
import { Switch } from '../components/ui/switch';
import { useSession } from '../data/session';
import { switchName, useServerSwitches, worded, type ServerSwitches } from '../data/server-switches';
import { FEATURE_HOMES, featureHome, fixedFor, switchSection, switchesFor, type FeaturePlace } from '../lib/feature-places';
import { useUnfinishedSetting } from '../lib/unfinished';
import { SettingCard, SettingRow } from './settings-ui';
import '../i18n/common';
import '../i18n/account';
import '../i18n/settings';
import { useT, type V2Key } from '../i18n';

/** The server's switches that belong on this page (lib/feature-places.ts). Same requests and same stored values as the page "Features" they come from.
 *  Settings reads them once and hands them to each of its pages; `from` is empty for anyone who isn't an administrator, so nothing shows. */
export function FeatureRows({ place, from }: { place: FeaturePlace; from: ServerSwitches }) {
  const t = useT();
  const kept = useRef(new Set<string>());
  const shown = switchesFor(place, from.list, kept.current);
  const held = fixedFor(place, from.list);
  if (shown.length === 0 && held.length === 0) return null;
  // Some names end in "(Code mode)", for a list of everything; on the Code page that says nothing.
  const nameOf = (f: (typeof shown)[number]) => (place === 'Code' ? switchName(f).replace(/\s*\([^)]*\)$/, '') : switchName(f));
  const problem = from.problem && shown.some((f) => f.name === from.problem?.name) ? from.problem.text : '';
  return (
    <div data-feature-rows={place} data-settings-section={switchSection(place)}>
      <SettingCard title={t('settings.everyone')}>
        {shown.map((f) => {
          const why = f.unavailable ? worded(f.unavailableId === 'decisionSetup' ? 'features.unavailable.decisionSetupModels' : `features.unavailable.${f.unavailableId}`, f.unavailable) : '';
          // One plain sentence for the switches this build knows; the server's own words for a newer one.
          const says = Object.hasOwn(FEATURE_HOMES, f.name) ? t(`settings.switch.${f.name}` as V2Key) : f.description;
          // An unfinished one that was just switched off is here only until the page is left: said while it can still be switched on again.
          const goes = !f.enabled && !featureHome(f.name).ready ? t('settings.goesAway') : '';
          return (
            <SettingRow key={f.name} label={nameOf(f)} hint={[says, goes, from.busy === f.name ? t('common.saving') : why].filter(Boolean).join(' ')}>
              <span className="flex flex-col items-end gap-1">
                <Switch data-feature-switch={f.name} aria-label={nameOf(f)} checked={f.enabled} disabled={!!from.busy || (!!f.unavailable && !f.enabled)}
                  onCheckedChange={() => { kept.current.add(f.name); void from.toggle(f); }} />
                {goes && <span role="status" className="sr-only">{goes}</span>}
                {f.pendingRestart && <span role="status" className="text-xs text-warning">{t('account.admin.restart')}</span>}
              </span>
            </SettingRow>
          );
        })}
        {/* Nobody can change these here, but what the server may do with your data stays readable. */}
        {held.map((f) => (
          <SettingRow key={f.name} label={nameOf(f)} hint={`${t(`settings.switch.${f.name}` as V2Key)} ${t('settings.fixedOn')}`}><span data-feature-fixed={f.name} /></SettingRow>
        ))}
      </SettingCard>
      {problem && <p role="alert" className="mt-2 text-xs text-danger">{problem}</p>}
    </div>
  );
}

/** Said once on a page that holds switches: without it, a switch that can't be read would just be missing. */
export function FeatureRowsFailed({ from }: { from: ServerSwitches }) {
  const t = useT();
  if (!from.failed) return null;
  return (
    <div data-feature-rows-failed="" className="flex flex-wrap items-center gap-2">
      <p role="status" className="text-xs text-fg-muted">{t('account.admin.featuresFailed')}</p>
      <Button size="sm" variant="secondary" className="max-md:min-h-touch" onClick={from.load}>{t('common.tryAgain')}</Button>
    </div>
  );
}

/** The switches of code tasks, at the end of a project's Code page. */
export function CodeFeatureRows() {
  const from = useServerSwitches(useSession().user.role === 'admin');
  return <FeatureRows place="Code" from={from} />;
}

/** "Show unfinished features" (this browser only): there while it is on, so it can be switched off; it stays until the page is left. */
export function UnfinishedRow() {
  const t = useT();
  const isAdmin = useSession().user.role === 'admin';
  const [on, setOn] = useUnfinishedSetting();
  const seen = useRef(false);
  if (on) seen.current = true;
  if (!isAdmin || !seen.current) return null;
  return (
    <div data-unfinished-row="">
      <SettingCard>
        <SettingRow label={t('settings.unfinished.title')} hint={on ? t('settings.unfinished.hint') : `${t('settings.unfinished.hint')} ${t('settings.unfinished.goesAway')}`}>
          <span className="flex flex-col items-end gap-1">
            <Switch aria-label={t('settings.unfinished.title')} checked={on} onCheckedChange={setOn} />
            {!on && <span role="status" className="sr-only">{t('settings.unfinished.goesAway')}</span>}
          </span>
        </SettingRow>
      </SettingCard>
    </div>
  );
}
