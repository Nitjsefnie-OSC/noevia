import { useCallback, useEffect, useRef, useState } from 'react';
import { FEATURES_CHANGED, fetchFeatureSettings, saveFeature, type FeatureInfo } from '../../shared/features/api';
import { plainError } from '../lib/errors';
import { FEATURE_HOMES } from '../lib/feature-places';
import '../i18n/account';
import '../i18n/settings';
import { t as tNow, type V2Key } from '../i18n';

/** The name in his language, or the server's English for a switch this build doesn't know. */
export const switchName = (f: Pick<FeatureInfo, 'name' | 'label'>): string => (Object.hasOwn(FEATURE_HOMES, f.name) ? tNow(`settings.switchName.${f.name}` as V2Key) : f.label);
/** Why a switch can't be used here, for the reasons the server names; any other in its own words. */
const REASONS: readonly string[] = ['browserPlaywright', 'browserChromium', 'notUsed', 'trustProxy', 'codeSandbox', 'decisionUrl', 'decisionSetup', 'decisionUnsupported', 'systemOneUrl'];
export const switchWhy = (f: Pick<FeatureInfo, 'unavailable' | 'unavailableId'>): string =>
  (!f.unavailable ? '' : f.unavailableId && REASONS.includes(f.unavailableId) ? tNow(`settings.switchWhy.${f.unavailableId}` as V2Key) : f.unavailable);

export interface ServerSwitches {
  /** Empty until the server has answered, and for anyone who isn't an administrator. */
  list: readonly FeatureInfo[];
  /** The list could not be read. */
  failed: boolean;
  /** The switch being saved, or ''. */
  busy: string;
  /** The last change that did not save. */
  problem: { name: string; text: string } | null;
  load: () => void;
  toggle: (f: FeatureInfo) => Promise<void>;
}

/** The server's own switches (GET and PUT /api/admin/features), read once for everything on screen that shows some of them.
 *  `active` false (not an administrator) asks the server nothing. */
export function useServerSwitches(active: boolean): ServerSwitches {
  const [list, setList] = useState<readonly FeatureInfo[]>([]);
  const [failed, setFailed] = useState(false);
  const [busy, setBusy] = useState('');
  const [problem, setProblem] = useState<ServerSwitches['problem']>(null);
  const asked = useRef(0);

  const load = useCallback(() => {
    if (!active) return;
    const mine = ++asked.current;
    fetchFeatureSettings()
      .then((f) => { if (mine === asked.current) { setList(Array.isArray(f) ? f : []); setFailed(!Array.isArray(f)); } })
      .catch(() => { if (mine === asked.current) setFailed(true); });
  }, [active]);
  useEffect(() => { load(); return () => { asked.current += 1; }; }, [load]);

  const toggle = async (f: FeatureInfo) => {
    if (busy) return;
    setBusy(f.name);
    setProblem(null);
    try {
      const saved = await saveFeature(f.name, !f.enabled);
      setList((all) => all.map((x) => (x.name === saved.name ? saved : x)));
      window.dispatchEvent(new Event(FEATURES_CHANGED));
    } catch (e) {
      setProblem({ name: f.name, text: plainError(e, tNow('account.admin.featureChangeFailed', { name: switchName(f) })) });
    } finally { setBusy(''); }
  };
  return { list, failed, busy, problem, load, toggle };
}
