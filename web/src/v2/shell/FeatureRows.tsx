import { useCallback, useEffect, useRef, useState } from 'react';
import { Switch } from '../components/ui/switch';
import { FEATURES_CHANGED, fetchFeatureSettings, saveFeature, type FeatureInfo } from '../../shared/features/api';
import { t as classicT, type MessageKey } from '../../shared/i18n';
import { useSession } from '../data/session';
import { plainError } from '../lib/errors';
import { switchesFor, type FeaturePlace } from '../lib/feature-places';
import { Row, Section } from './SettingsPanes';
import '../i18n/common';
import '../i18n/account';
import { useT } from '../i18n';

/** The catalogue's wording for a server id, or the server's English when this build has none. */
const worded = (key: string, fallback: string): string => { const text = classicT(key as MessageKey); return text === key ? fallback : text; };

/** The server's switches that belong on this page (lib/feature-places.ts), for an administrator. Same requests and same stored values as the page
 *  "Features" they come from; for anyone else nothing is asked and nothing is shown. */
export function FeatureRows({ place }: { place: FeaturePlace }) {
  const { user } = useSession();
  return user.role === 'admin' ? <Rows place={place} /> : null;
}

function Rows({ place }: { place: FeaturePlace }) {
  const t = useT();
  const [features, setFeatures] = useState<FeatureInfo[]>([]);
  const [error, setError] = useState('');
  const [busy, setBusy] = useState('');
  const kept = useRef(new Set<string>());
  const asked = useRef(0);

  const load = useCallback(() => {
    const mine = ++asked.current;
    // These rows are an extra on a page of its own: when they can't be read, the page stays as it is.
    fetchFeatureSettings().then((f) => { if (mine === asked.current) setFeatures(f); }).catch(() => undefined);
  }, []);
  useEffect(() => { load(); return () => { asked.current += 1; }; }, [load]);

  const nameOf = (f: FeatureInfo) => worded(`features.item.${f.id ?? f.name}.label`, f.label);
  const toggle = async (f: FeatureInfo) => {
    if (busy) return;
    setBusy(f.name);
    setError('');
    kept.current.add(f.name);
    try {
      const saved = await saveFeature(f.name, !f.enabled);
      setFeatures((list) => list.map((x) => (x.name === saved.name ? saved : x)));
      window.dispatchEvent(new Event(FEATURES_CHANGED));
    } catch (e) {
      setError(plainError(e, t('account.admin.featureChangeFailed', { name: nameOf(f) })));
    } finally { setBusy(''); }
  };

  const shown = switchesFor(place, features, kept.current);
  if (shown.length === 0) return null;
  return (
    <div data-feature-rows={place}>
      <Section title={t('settings.everyone')}>
        {shown.map((f) => {
          const why = f.unavailable ? worded(f.unavailableId === 'decisionSetup' ? 'features.unavailable.decisionSetupModels' : `features.unavailable.${f.unavailableId}`, f.unavailable) : '';
          return (
            <Row key={f.name} label={nameOf(f)} hint={[worded(`features.item.${f.id ?? f.name}.description`, f.description), busy === f.name ? t('common.saving') : why].filter(Boolean).join(' ')}>
              <span className="flex flex-col items-end gap-1">
                <Switch aria-label={nameOf(f)} checked={f.enabled} disabled={!!busy || (!!f.unavailable && !f.enabled)} onCheckedChange={() => void toggle(f)} />
                {f.pendingRestart && <span role="status" className="text-xs text-warning">{t('account.admin.restart')}</span>}
              </span>
            </Row>
          );
        })}
      </Section>
      {error && <p role="alert" className="mt-2 text-xs text-danger">{error}</p>}
    </div>
  );
}
